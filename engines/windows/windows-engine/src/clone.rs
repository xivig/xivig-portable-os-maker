//! Disk Clone & OS Migration planner and executor (single-target & concurrent multi-target).
//!
//! Uses safe, alignment-aware GPT partitioning + `robocopy.exe` (NTFS mirror with system exclusions)
//! + isolated `bcdboot.exe /p` so OS migration works cleanly across internal (SATA/NVMe) and
//!   external (USB HDD/SSD) targets — even when moving from a larger drive to a smaller SSD/NVMe
//!   as long as target capacity exceeds used bytes + overhead.
//!
//! ## Concurrency model for multi-disk clone/migration
//! - **Disjoint drive-letter allocation**: every target in a batch reserves its own unique
//!   `[ESP, OS, Recovery]` drive-letter triplet against the live occupied set and earlier targets,
//!   so concurrent jobs never collide (and never touch `A/B/C`).
//! - **Serialized DiskPart phase**: Windows Virtual Disk Service (VDS) rejects overlapping
//!   partitioning calls (`VDS_E_DEVICE_IN_USE`), so `diskpart.exe` runs sequentially per target.
//! - **Concurrent file-mirror & bootloader phase**: once partitioned, `robocopy.exe` and
//!   `bcdboot.exe` run in parallel across targets using a bounded worker pool (`1..=4`, default `2`)
//!   with isolated per-target failure handling.

use crate::diskpart::{allocate_free_drive_letters, PartitionMediaStrategy};
use crate::real_runner::validate_diskpart_script;
use bcdboot_adapter::{
    apply_offline_classic_efi, build_bcdboot_args, should_use_offline_classic_efi, BcdBootRequest,
    BootFirmware,
};
use portableos_errors::PortableOsError;
use portableos_executor::{
    CommandRunner, DeploymentJobStatus, DryRunCommandRunner, PlannedCommand,
};
use portableos_models::{DiskFingerprint, DiskInfo, PartitionRole};
use portableos_security::{enforce_pre_write_guard, DestructiveApprovalToken};
use portableos_storage::StorageProvider;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows_recovery::{WINRE_GPT_ATTRIBUTES_HEX, WINRE_GPT_TYPE_GUID};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const OVERHEAD_BYTES: u64 = 4 * GIB; // ESP + MSR + Recovery + safety margin

/// Default bounded concurrency for multi-disk file mirror + bootloader phases.
pub const DEFAULT_MAX_CONCURRENT_CLONES: usize = 2;
/// Hard upper bound on simultaneous target writes to protect USB/SATA buses and source I/O.
pub const MAX_ALLOWED_CONCURRENT_CLONES: usize = 4;

fn default_clone_letters() -> [char; 3] {
    ['S', 'W', 'R']
}

/// Clone or OS migration workflow mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloneMode {
    DiskClone,
    OsMigration,
}

/// Immutable plan for cloning a disk or migrating an existing Windows OS to a new SSD/NVMe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneMigrationPlan {
    pub plan_id: String,
    pub mode: CloneMode,
    pub source_fingerprint: DiskFingerprint,
    pub target_fingerprint: DiskFingerprint,
    pub source_os_drive: String,
    pub source_used_bytes: u64,
    pub required_target_bytes: u64,
    #[serde(default = "default_clone_letters")]
    pub allocated_letters: [char; 3],
    pub compatible: bool,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub diskpart_script: String,
    pub commands: Vec<PlannedCommand>,
    pub requires_external_caveat_ack: bool,
    pub confirmation_phrase: String,
}

/// Result returned after executing (dry-run or real) a clone or OS migration plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneExecutionReport {
    pub plan_id: String,
    pub mode: CloneMode,
    pub dry_run: bool,
    pub status: DeploymentJobStatus,
    pub identity_revalidated: bool,
    pub commands_run: Vec<PlannedCommand>,
    pub outputs: Vec<String>,
    #[serde(default)]
    pub used_vss_snapshot: bool,
}

/// Multi-target immutable batch plan for cloning/migrating 1 source disk to N target disks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiCloneMigrationPlan {
    pub batch_id: String,
    pub mode: CloneMode,
    pub source_fingerprint: DiskFingerprint,
    pub source_os_drive: String,
    pub source_used_bytes: u64,
    pub max_concurrency: usize,
    pub all_compatible: bool,
    pub allocated_letters: Vec<[char; 3]>,
    pub targets: Vec<CloneMigrationPlan>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub requires_external_caveat_ack: bool,
    pub confirmation_phrase: String,
}

/// Live progress update tagged with the target plan & disk number inside a multi-disk batch.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiProgressUpdate {
    pub batch_id: String,
    pub plan_id: String,
    pub disk_number: u32,
    pub stage: String,
    pub program: String,
    pub stage_percent: Option<f32>,
    pub message: String,
}

/// Outcome for a single destination disk inside a multi-disk batch execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiTargetOutcome {
    pub plan_id: String,
    pub target_fingerprint: DiskFingerprint,
    pub allocated_letters: [char; 3],
    pub status: DeploymentJobStatus,
    pub dry_run: bool,
    pub identity_revalidated: bool,
    pub commands_run: Vec<PlannedCommand>,
    pub outputs: Vec<String>,
    pub error: Option<String>,
    pub elapsed_seconds: u64,
}

/// Aggregate result returned after executing a multi-disk clone or migration batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiCloneExecutionReport {
    pub batch_id: String,
    pub mode: CloneMode,
    pub dry_run: bool,
    pub max_concurrency: usize,
    pub completed_count: usize,
    pub failed_count: usize,
    pub skipped_count: usize,
    #[serde(default)]
    pub used_vss_snapshot: bool,
    pub outcomes: Vec<MultiTargetOutcome>,
}

/// Normalizes requested batch concurrency into a safe bounded range (`1..=min(target_count, 4)`).
pub fn normalize_batch_concurrency(requested: usize, target_count: usize) -> usize {
    if target_count == 0 {
        return 1;
    }
    let eff = if requested == 0 {
        DEFAULT_MAX_CONCURRENT_CLONES
    } else {
        requested
    };
    eff.clamp(1, target_count.min(MAX_ALLOWED_CONCURRENT_CLONES))
}

/// Builds a validated `CloneMigrationPlan` using explicit occupied drive letters so concurrent
/// batches allocate strictly disjoint `[ESP, OS, Recovery]` triplets.
pub fn build_clone_migration_plan_with_letters(
    source: &DiskInfo,
    target: &DiskInfo,
    mode: CloneMode,
    used_letters: &[char],
) -> Result<CloneMigrationPlan, PortableOsError> {
    if mode == CloneMode::DiskClone {
        return Err(PortableOsError::SafetyViolation(
            "DiskClone is blocked until a true sector/partition-aware clone engine (Gate 0.7) is implemented. Use OsMigration (file-level) instead."
                .to_string(),
        ));
    }
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if source.fingerprint.unique_id == target.fingerprint.unique_id
        || source.fingerprint.device_id == target.fingerprint.device_id
    {
        errors.push("Source and destination disks must be different physical devices.".to_string());
    }

    if target.is_system_disk || target.is_boot_disk {
        errors
            .push("Destination disk is the host system/boot disk and is hard-blocked.".to_string());
    }

    if target.is_read_only {
        errors.push("Destination disk is marked read-only.".to_string());
    }

    let source_os_part = source
        .partitions
        .iter()
        .find(|p| p.role == PartitionRole::Os && p.drive_letter.is_some())
        .or_else(|| source.partitions.iter().find(|p| p.drive_letter.is_some()));

    let (source_os_drive, source_used_bytes) = match source_os_part {
        Some(p) => {
            let letter = p
                .drive_letter
                .clone()
                .unwrap_or_default()
                .trim_end_matches('\\')
                .to_string();
            let used = if p.used_bytes > 0 {
                p.used_bytes
            } else {
                p.size_bytes
            };
            (letter, used)
        }
        None => {
            errors.push(
                "Source disk has no mounted volume with a drive letter to clone/migrate."
                    .to_string(),
            );
            (String::new(), 0)
        }
    };

    let required_target_bytes = source_used_bytes.saturating_add(OVERHEAD_BYTES);
    if target.fingerprint.capacity_bytes < required_target_bytes {
        errors.push(format!(
            "Target capacity ({:.2} GiB) is smaller than required used data + overhead ({:.2} GiB).",
            target.fingerprint.capacity_bytes as f64 / GIB as f64,
            required_target_bytes as f64 / GIB as f64
        ));
    }

    let is_external_target = target.is_external || target.fingerprint.bus_type.is_external_bus();
    if is_external_target {
        warnings.push(
            "External target disk: isolated ESP + /p preserves host boot order. Cross-PC Windows To Go portability is not guaranteed."
                .to_string(),
        );
    }

    if source.is_system_disk {
        warnings.push(
            "Source is the live running OS disk. Real migration mirrors from a temporary read-only Windows VSS snapshot when available (falling back to /R:0 /W:0 with volatile exclusions if VSS is unavailable). Rebooting into WinPE remains best for strict offline consistency."
                .to_string(),
        );
    }

    if mode == CloneMode::DiskClone {
        warnings.push(
            "NOTE: This workflow performs file-level OS migration (GPT partition layout + Robocopy + BCDBoot), NOT a raw sector-by-sector physical disk clone. Non-OS data partitions and custom metadata are not copied verbatim."
                .to_string(),
        );
    }

    if mode == CloneMode::DiskClone
        && target.fingerprint.capacity_bytes < source.fingerprint.capacity_bytes
    {
        warnings.push(
            "Target disk is smaller than source total capacity; using intelligent used-space file migration layout."
                .to_string(),
        );
    }

    let picked = allocate_free_drive_letters(used_letters, 3)?;
    let [esp_letter, os_letter, winre_letter] = [picked[0], picked[1], picked[2]];

    let mode_slug = match mode {
        CloneMode::DiskClone => "clone",
        CloneMode::OsMigration => "migrate",
    };
    let plan_id = format!(
        "{mode_slug}-d{}-to-d{}",
        source.fingerprint.disk_number, target.fingerprint.disk_number
    );
    let confirmation_phrase = format!(
        "{} DISK {}",
        if mode == CloneMode::DiskClone {
            "CLONE"
        } else {
            "MIGRATE"
        },
        target.fingerprint.disk_number
    );

    let strategy = PartitionMediaStrategy::from_disk(target);
    let is_removable_flash = strategy == PartitionMediaStrategy::RemovableFlashSafe;
    let total_mb = (target.fingerprint.capacity_bytes / MIB).max(4096);
    let mut diskpart_lines = vec![
        format!(
            "REM Xivig OS Studio {mode_slug} GPT Script (plan: {plan_id}, mode: {})",
            if is_removable_flash {
                "removable-flash-safe"
            } else {
                "fixed-gpt"
            }
        ),
        format!(
            "REM Source: {} ({}) -> Target: {} ({}, serial={}, uid={})",
            source.fingerprint.model,
            source.fingerprint.device_id,
            target.fingerprint.model,
            target.fingerprint.device_id,
            target.fingerprint.serial.as_deref().unwrap_or("N/A"),
            target.fingerprint.unique_id
        ),
        format!("select disk {}", target.fingerprint.disk_number),
        "clean".to_string(),
    ];

    // On fixed HDD/SSD targets, DiskPart `clean` always resets GPT to empty/MBR,
    // so `convert gpt` must always run before `create partition efi`.
    if !is_removable_flash {
        diskpart_lines.push("convert gpt".to_string());
    }

    if is_removable_flash {
        let os_mb = total_mb.saturating_sub(100 + 1024 + 64);
        diskpart_lines.extend([
            "create partition primary size=100".to_string(),
            "format quick fs=fat32 label=EFI".to_string(),
            format!("assign letter={esp_letter}"),
            format!("create partition primary size={os_mb}"),
            "format quick fs=ntfs label=Windows".to_string(),
            format!("assign letter={os_letter}"),
            "create partition primary".to_string(),
            "format quick fs=ntfs label=Recovery".to_string(),
            format!("assign letter={winre_letter}"),
        ]);
    } else {
        // NOTE: `convert gpt` on Windows 10/11 auto-creates Partition 1 (16 MiB MSR / Reserved).
        diskpart_lines.extend([
            "create partition efi size=100".to_string(),
            "format quick fs=fat32 label=EFI".to_string(),
            format!("assign letter={esp_letter}"),
            "create partition primary".to_string(),
            "shrink minimum=1024".to_string(),
            "format quick fs=ntfs label=Windows".to_string(),
            format!("assign letter={os_letter}"),
            "create partition primary".to_string(),
            "format quick fs=ntfs label=Recovery".to_string(),
            format!("assign letter={winre_letter}"),
            format!("set id={WINRE_GPT_TYPE_GUID} override"),
            format!("gpt attributes={WINRE_GPT_ATTRIBUTES_HEX}"),
        ]);
    }
    diskpart_lines.push("exit".to_string());
    let diskpart_script = diskpart_lines.join("\r\n") + "\r\n";

    let mut commands = Vec::new();
    commands.push(PlannedCommand {
        program: "diskpart.exe".to_string(),
        args: vec!["/s".to_string(), format!("<temp>\\{plan_id}.txt")],
        stage: "partition-target".to_string(),
        destructive: true,
    });

    if !source_os_drive.is_empty() {
        let mut robo_args = vec![
            format!("{source_os_drive}\\"),
            format!(r"{os_letter}:\"),
            "/E".to_string(),
            "/COPYALL".to_string(),
            "/DCOPY:DAT".to_string(),
            "/B".to_string(),
            "/XJ".to_string(),
            "/R:0".to_string(),
            "/W:0".to_string(),
            "/NFL".to_string(),
            "/NDL".to_string(),
            "/NP".to_string(),
            "/XF".to_string(),
            "pagefile.sys".to_string(),
            "hiberfil.sys".to_string(),
            "swapfile.sys".to_string(),
            "DumpStack.log".to_string(),
            "DumpStack.log.tmp".to_string(),
            "/XD".to_string(),
            "$RECYCLE.BIN".to_string(),
            "System Volume Information".to_string(),
            "Config.Msi".to_string(),
            format!(r"{source_os_drive}\Windows\Temp"),
        ];
        // Bind strictly validated per-user AppData\Local\Temp exclusions into the approved plan
        // command itself (and canonical digest) — never injected silently at execution time.
        for user_temp in collect_user_temp_dirs(&source_os_drive) {
            if !robo_args.iter().any(|a| a.eq_ignore_ascii_case(&user_temp)) {
                robo_args.push(user_temp);
            }
        }
        commands.push(PlannedCommand {
            program: "robocopy.exe".to_string(),
            args: robo_args,
            stage: "mirror-os-files".to_string(),
            destructive: true,
        });
    }

    let bcd_args = build_bcdboot_args(&BcdBootRequest {
        windows_dir: format!(r"{os_letter}:\Windows"),
        esp_volume: format!("{esp_letter}:"),
        firmware: BootFirmware::Uefi,
        locale: Some("en-US".to_string()),
        preserve_host_boot_order: true,
    })?;
    commands.push(PlannedCommand {
        program: "bcdboot.exe".to_string(),
        args: bcd_args,
        stage: "configure-bootloader".to_string(),
        destructive: false,
    });

    Ok(CloneMigrationPlan {
        plan_id,
        mode,
        source_fingerprint: source.fingerprint.clone(),
        target_fingerprint: target.fingerprint.clone(),
        source_os_drive,
        source_used_bytes,
        required_target_bytes,
        allocated_letters: [esp_letter, os_letter, winre_letter],
        compatible: errors.is_empty(),
        warnings,
        errors,
        diskpart_script,
        commands,
        requires_external_caveat_ack: is_external_target,
        confirmation_phrase,
    })
}

/// Builds a validated single-target `CloneMigrationPlan` without modifying any disk.
pub fn build_clone_migration_plan(
    source: &DiskInfo,
    target: &DiskInfo,
    mode: CloneMode,
) -> Result<CloneMigrationPlan, PortableOsError> {
    build_clone_migration_plan_with_letters(source, target, mode, &[])
}

/// Normalizes out volatile live-OS NTFS byte counts (`source_used_bytes` and
/// `required_target_bytes`) before hashing a `CloneMigrationPlan` for approval
/// verification. All physical disk fingerprints, drive letters, compatibility flags,
/// DiskPart scripts, commands, and confirmation phrases remain 100% locked under SHA-256.
pub fn normalize_clone_plan_for_digest(plan: &CloneMigrationPlan) -> CloneMigrationPlan {
    let mut normalized = plan.clone();
    normalized.source_used_bytes = 0;
    normalized.required_target_bytes = 0;
    normalized
}

/// Serializes a `MultiCloneMigrationPlan` into canonical JSON for approval digest hashing,
/// normalizing out volatile live-OS NTFS byte counts (`source_used_bytes` and
/// `required_target_bytes`) that drift continuously on an active Windows `C:` volume.
/// All source/target fingerprints, drive letters, scripts, commands, concurrency,
/// compatibility flags, and confirmation phrases remain 100% locked under SHA-256.
pub fn canonical_multi_clone_plan_json(
    plan: &MultiCloneMigrationPlan,
) -> Result<String, PortableOsError> {
    let mut normalized = plan.clone();
    normalized.source_used_bytes = 0;
    for target in &mut normalized.targets {
        target.source_used_bytes = 0;
        target.required_target_bytes = 0;
    }
    serde_json::to_string(&normalized)
        .map_err(|e| PortableOsError::ParseError(format!("canonical multi-clone json: {e}")))
}

/// Builds a validated multi-target `MultiCloneMigrationPlan` allocating strictly disjoint
/// `[ESP, OS, Recovery]` drive-letter triplets across every selected internal/external target disk.
pub fn build_multi_clone_migration_plan(
    source: &DiskInfo,
    targets: &[DiskInfo],
    mode: CloneMode,
    used_letters: &[char],
    requested_concurrency: usize,
) -> Result<MultiCloneMigrationPlan, PortableOsError> {
    if targets.is_empty() {
        return Err(PortableOsError::SafetyViolation(
            "Select at least one destination disk for multi-disk clone/migration.".to_string(),
        ));
    }

    let mut seen_identity_keys = HashSet::new();
    let mut seen_dev_ids = HashSet::new();
    for target in targets {
        // Budget SATA/NVMe controllers occasionally report identical placeholder `UniqueId`
        // strings across physically distinct drives. Always reject duplicate `device_id`,
        // and reject matching `unique_id` only when normalized `(unique_id, serial, capacity)`
        // also matches.
        let uid = target.fingerprint.unique_id.trim().to_ascii_lowercase();
        let serial = target
            .fingerprint
            .serial
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let id_key = (uid, serial, target.fingerprint.capacity_bytes);
        if !seen_dev_ids.insert(target.fingerprint.device_id.clone())
            || (!id_key.0.is_empty() && !seen_identity_keys.insert(id_key))
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "Duplicate destination disk selected: Disk {} ({}, SN: {}).",
                target.fingerprint.disk_number,
                target.fingerprint.device_id,
                target.fingerprint.serial.as_deref().unwrap_or("N/A"),
            )));
        }
    }

    let max_concurrency = normalize_batch_concurrency(requested_concurrency, targets.len());
    let mut running_used: Vec<char> = used_letters
        .iter()
        .map(|c| c.to_ascii_uppercase())
        .collect();

    let mut target_plans = Vec::with_capacity(targets.len());
    let mut allocated_letters = Vec::with_capacity(targets.len());
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let mut any_external = false;

    for target in targets {
        let plan = build_clone_migration_plan_with_letters(source, target, mode, &running_used)?;
        for ch in plan.allocated_letters {
            if !running_used.contains(&ch) {
                running_used.push(ch);
            }
        }
        if !plan.compatible {
            for e in &plan.errors {
                errors.push(format!("Disk {}: {e}", target.fingerprint.disk_number));
            }
        }
        if plan.requires_external_caveat_ack {
            any_external = true;
        }
        allocated_letters.push(plan.allocated_letters);
        target_plans.push(plan);
    }

    if source.is_system_disk {
        warnings.push(
            "Cloning/migrating the live running OS disk to multiple targets concurrently: pagefile/hiberfil/swapfile are excluded; expect shared read bandwidth across targets."
                .to_string(),
        );
    }
    if targets.len() > 1 {
        warnings.push(format!(
            "Partitioning (`diskpart.exe`) runs sequentially for VDS safety; file copy (`robocopy.exe`) & bootloader setup (`bcdboot.exe`) run concurrently across up to {max_concurrency} target(s) at a time."
        ));
    }

    let mode_slug = match mode {
        CloneMode::DiskClone => "clone",
        CloneMode::OsMigration => "migrate",
    };
    let disk_nums: Vec<String> = targets
        .iter()
        .map(|t| format!("d{}", t.fingerprint.disk_number))
        .collect();
    let batch_id = format!(
        "{mode_slug}-multi-d{}-to-{}",
        source.fingerprint.disk_number,
        disk_nums.join("-")
    );
    let confirmation_phrase = format!(
        "{} MULTI {}",
        if mode == CloneMode::DiskClone {
            "CLONE"
        } else {
            "MIGRATE"
        },
        targets.len()
    );

    let first = &target_plans[0];
    Ok(MultiCloneMigrationPlan {
        batch_id,
        mode,
        source_fingerprint: source.fingerprint.clone(),
        source_os_drive: first.source_os_drive.clone(),
        source_used_bytes: first.source_used_bytes,
        max_concurrency,
        all_compatible: errors.is_empty(),
        allocated_letters,
        targets: target_plans,
        warnings,
        errors,
        requires_external_caveat_ack: any_external,
        confirmation_phrase,
    })
}

/// Finding 8: Revalidates BOTH source and target disk fingerprints immediately before
/// executing a migration/clone, guards against accidental source/target reversal, and
/// checks that the source OS drive still maps to the source physical disk.
pub fn verify_source_and_target_identity<S: StorageProvider>(
    storage: &S,
    plan: &CloneMigrationPlan,
) -> Result<(DiskInfo, DiskInfo), PortableOsError> {
    if plan.source_fingerprint.unique_id == plan.target_fingerprint.unique_id
        || plan.source_fingerprint.device_id == plan.target_fingerprint.device_id
    {
        return Err(PortableOsError::SafetyViolation(
            "Source and target disks resolve to the same physical device — aborted.".to_string(),
        ));
    }
    let source = storage.revalidate_identity(&plan.source_fingerprint)?;
    let target = storage.revalidate_identity(&plan.target_fingerprint)?;
    let src_letter = plan
        .source_os_drive
        .trim()
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase());
    if let Some(letter) = src_letter {
        let still_owned = source.partitions.iter().any(|p| {
            p.drive_letter
                .as_deref()
                .and_then(|s| s.trim().chars().next())
                .map(|c| c.to_ascii_uppercase())
                == Some(letter)
        });
        if !still_owned {
            return Err(PortableOsError::DiskIdentityMismatch(format!(
                "Source volume `{letter}:` is no longer mapped to source Disk {} ({}) — aborted.",
                source.fingerprint.disk_number, source.fingerprint.model
            )));
        }
    }
    Ok((source, target))
}

/// Runs a dry-run clone or OS migration simulation (zero bytes written).
pub fn run_clone_migration_dry_run<S: StorageProvider>(
    storage: &S,
    plan: &CloneMigrationPlan,
) -> Result<CloneExecutionReport, PortableOsError> {
    if !plan.compatible {
        return Err(PortableOsError::SafetyViolation(format!(
            "Clone/migration plan is incompatible: {}",
            plan.errors.join("; ")
        )));
    }

    let (_src, _tgt) = verify_source_and_target_identity(storage, plan)?;
    let mut runner = DryRunCommandRunner::default();
    let mut outputs = Vec::new();
    for cmd in &plan.commands {
        outputs.push(runner.execute(cmd)?);
    }

    Ok(CloneExecutionReport {
        plan_id: plan.plan_id.clone(),
        mode: plan.mode,
        dry_run: true,
        status: DeploymentJobStatus::Completed,
        identity_revalidated: true,
        commands_run: runner.into_commands(),
        outputs,
        used_vss_snapshot: false,
    })
}

/// Runs a bounded concurrent dry-run simulation across all targets in a `MultiCloneMigrationPlan`
/// (zero bytes written), isolating per-target failures so healthy disks still finish.
pub fn run_multi_clone_migration_dry_run<S, F>(
    storage: &S,
    plan: &MultiCloneMigrationPlan,
    on_progress: F,
) -> MultiCloneExecutionReport
where
    S: StorageProvider + Sync,
    F: Fn(MultiProgressUpdate) + Sync,
{
    let batch_id = plan.batch_id.clone();
    let worker_count = normalize_batch_concurrency(plan.max_concurrency, plan.targets.len());

    // Pre-mark incompatible targets as Skipped; queue compatible targets for concurrent dry-run.
    let mut outcomes: Vec<Option<MultiTargetOutcome>> = vec![None; plan.targets.len()];
    let queue: VecDeque<usize> = plan
        .targets
        .iter()
        .enumerate()
        .filter_map(|(idx, tp)| {
            if tp.compatible {
                Some(idx)
            } else {
                outcomes[idx] = Some(MultiTargetOutcome {
                    plan_id: tp.plan_id.clone(),
                    target_fingerprint: tp.target_fingerprint.clone(),
                    allocated_letters: tp.allocated_letters,
                    status: DeploymentJobStatus::CancelledSafely,
                    dry_run: true,
                    identity_revalidated: false,
                    commands_run: vec![],
                    outputs: vec![],
                    error: Some(format!("Incompatible target: {}", tp.errors.join("; "))),
                    elapsed_seconds: 0,
                });
                None
            }
        })
        .collect();

    let queue_arc = Arc::new(Mutex::new(queue));
    let outcomes_arc = Arc::new(Mutex::new(outcomes));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let q = Arc::clone(&queue_arc);
            let out = Arc::clone(&outcomes_arc);
            let bid = batch_id.clone();
            let progress_ref = &on_progress;
            scope.spawn(move || loop {
                let next_idx = {
                    let mut guard = match q.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };
                    guard.pop_front()
                };
                let Some(idx) = next_idx else {
                    break;
                };
                let tp = &plan.targets[idx];
                let started = Instant::now();
                progress_ref(MultiProgressUpdate {
                    batch_id: bid.clone(),
                    plan_id: tp.plan_id.clone(),
                    disk_number: tp.target_fingerprint.disk_number,
                    stage: "revalidate-disk-identity".to_string(),
                    program: "simulator".to_string(),
                    stage_percent: Some(15.0),
                    message: format!(
                        "Revalidating Disk {} ({})…",
                        tp.target_fingerprint.disk_number, tp.target_fingerprint.model
                    ),
                });

                let outcome = match run_clone_migration_dry_run(storage, tp) {
                    Ok(report) => {
                        progress_ref(MultiProgressUpdate {
                            batch_id: bid.clone(),
                            plan_id: tp.plan_id.clone(),
                            disk_number: tp.target_fingerprint.disk_number,
                            stage: "complete".to_string(),
                            program: "simulator".to_string(),
                            stage_percent: Some(100.0),
                            message: format!(
                                "Dry-run completed for Disk {} (letters {}:/{}:/{}:).",
                                tp.target_fingerprint.disk_number,
                                tp.allocated_letters[0],
                                tp.allocated_letters[1],
                                tp.allocated_letters[2]
                            ),
                        });
                        MultiTargetOutcome {
                            plan_id: tp.plan_id.clone(),
                            target_fingerprint: tp.target_fingerprint.clone(),
                            allocated_letters: tp.allocated_letters,
                            status: report.status,
                            dry_run: true,
                            identity_revalidated: report.identity_revalidated,
                            commands_run: report.commands_run,
                            outputs: report.outputs,
                            error: None,
                            elapsed_seconds: started.elapsed().as_secs(),
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        progress_ref(MultiProgressUpdate {
                            batch_id: bid.clone(),
                            plan_id: tp.plan_id.clone(),
                            disk_number: tp.target_fingerprint.disk_number,
                            stage: "failed".to_string(),
                            program: "error".to_string(),
                            stage_percent: None,
                            message: msg.clone(),
                        });
                        MultiTargetOutcome {
                            plan_id: tp.plan_id.clone(),
                            target_fingerprint: tp.target_fingerprint.clone(),
                            allocated_letters: tp.allocated_letters,
                            status: DeploymentJobStatus::CancelledSafely,
                            dry_run: true,
                            identity_revalidated: false,
                            commands_run: vec![],
                            outputs: vec![],
                            error: Some(msg),
                            elapsed_seconds: started.elapsed().as_secs(),
                        }
                    }
                };

                if let Ok(mut guard) = out.lock() {
                    guard[idx] = Some(outcome);
                }
            });
        }
    });

    let final_outcomes: Vec<MultiTargetOutcome> = outcomes_arc
        .lock()
        .map(|mut g| g.drain(..).flatten().collect())
        .unwrap_or_default();

    let completed_count = final_outcomes
        .iter()
        .filter(|o| o.status == DeploymentJobStatus::Completed)
        .count();
    let failed_count = final_outcomes
        .iter()
        .filter(|o| o.status != DeploymentJobStatus::Completed)
        .count();
    let skipped_count = plan
        .targets
        .len()
        .saturating_sub(completed_count + failed_count);

    MultiCloneExecutionReport {
        batch_id,
        mode: plan.mode,
        dry_run: true,
        max_concurrency: worker_count,
        completed_count,
        failed_count,
        skipped_count,
        used_vss_snapshot: false,
        outcomes: final_outcomes,
    }
}

/// Executes a **REAL** clone or OS migration plan using a validated `CommandRunner`
/// after strict approval-token, typed confirmation phrase, and target identity revalidation.
pub fn execute_clone_migration_real<S: StorageProvider, R: CommandRunner>(
    storage: &S,
    plan: &CloneMigrationPlan,
    approval: &DestructiveApprovalToken,
    typed_confirmation: &str,
    runner: &mut R,
) -> Result<CloneExecutionReport, PortableOsError> {
    if !plan.compatible {
        return Err(PortableOsError::SafetyViolation(format!(
            "Clone/migration plan is incompatible: {}",
            plan.errors.join("; ")
        )));
    }
    if typed_confirmation.trim() != plan.confirmation_phrase {
        return Err(PortableOsError::SafetyViolation(format!(
            "Confirmation phrase mismatch (expected `{}`)",
            plan.confirmation_phrase
        )));
    }

    let guard_plan = portableos_models::DeploymentPlan {
        plan_id: plan.plan_id.clone(),
        profile_id: "windows-clone-migrate".to_string(),
        image_id: "source-disk".to_string(),
        edition_index: 1,
        edition_name: "OS Migration".to_string(),
        install_method: portableos_models::InstallMethod::SingleBoot,
        target_fingerprint: plan.target_fingerprint.clone(),
        compatibility: portableos_models::CompatibilityReport {
            compatible: plan.compatible,
            checks: vec![],
        },
        before_partitions: vec![],
        after_partitions: vec![],
        steps: vec![],
        destructive_summary: vec![],
        requires_external_caveat_ack: plan.requires_external_caveat_ack,
        dry_run_only: false,
    };
    let (_source_live, _revalidated) = verify_source_and_target_identity(storage, plan)?;
    let _revalidated_guard = enforce_pre_write_guard(storage, &guard_plan, approval)?;

    let mut outputs = Vec::new();
    let mut commands_run = Vec::new();
    for cmd in &plan.commands {
        let out = runner.execute(cmd)?;
        commands_run.push(cmd.clone());
        outputs.push(out);
    }

    Ok(CloneExecutionReport {
        plan_id: plan.plan_id.clone(),
        mode: plan.mode,
        dry_run: false,
        status: DeploymentJobStatus::Completed,
        identity_revalidated: true,
        commands_run,
        outputs,
        used_vss_snapshot: false,
    })
}

fn validate_vss_shadow_id(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() == 38
        && s.starts_with('{')
        && s.ends_with('}')
        && s[1..37].chars().all(|c| c.is_ascii_hexdigit() || c == '-')
    {
        Some(s.to_string())
    } else {
        None
    }
}

fn validate_vss_device_object(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches('\\');
    const PREFIX: &str = r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy";
    let rest = s.strip_prefix(PREFIX)?;
    if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
        Some(s.to_string())
    } else {
        None
    }
}

fn is_live_host_system_drive(source_os_drive: &str) -> bool {
    let src = source_os_drive.trim().trim_end_matches('\\');
    if src.len() != 2 || !src.ends_with(':') {
        return false;
    }
    let host = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    src.eq_ignore_ascii_case(host.trim().trim_end_matches('\\'))
}

/// Returns `true` only if `path` exists as a regular directory and is NOT a symlink or
/// NTFS reparse point (junction, mount point, symlink).
fn is_real_non_reparse_dir(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return false;
        }
    }
    true
}

/// Strictly validates that `candidate` is an exact, canonical per-user Windows temporary
/// directory of the form `<source_drive>:\Users\<single-user-segment>\AppData\Local\Temp`.
///
/// Rejects:
/// - Arbitrary directories (e.g. `System32`, `drivers`, `Program Files`, `CustomTemp`)
/// - Any `..` or `.` path traversal component
/// - Alternate path namespaces (`\\?\`, `\\.\`, UNC `\\`), forward slashes, or extra colons
/// - Control characters, wildcards, or paths on a different drive
fn is_safe_user_temp_exclusion(source_os_drive: &str, candidate: &str) -> bool {
    let drive = source_os_drive.trim().trim_end_matches('\\');
    if drive.len() != 2 || !drive.as_bytes()[0].is_ascii_alphabetic() || drive.as_bytes()[1] != b':'
    {
        return false;
    }
    let norm = candidate.trim().trim_end_matches('\\');
    if norm.is_empty()
        || norm.starts_with(r"\\")
        || norm.contains('/')
        || norm.chars().any(|c| c.is_control())
    {
        return false;
    }
    let parts: Vec<&str> = norm.split('\\').collect();
    if parts.len() != 6 {
        return false;
    }
    if !parts[0].eq_ignore_ascii_case(drive) {
        return false;
    }
    if !parts[1].eq_ignore_ascii_case("Users")
        || !parts[3].eq_ignore_ascii_case("AppData")
        || !parts[4].eq_ignore_ascii_case("Local")
        || !parts[5].eq_ignore_ascii_case("Temp")
    {
        return false;
    }
    let user_seg = parts[2];
    if user_seg.is_empty() || user_seg == "." || user_seg == ".." {
        return false;
    }
    if user_seg
        .chars()
        .any(|c| matches!(c, '*' | '?' | ':' | '<' | '>' | '"' | '|'))
    {
        return false;
    }
    // Reject extra colons anywhere outside the drive prefix.
    if parts[1..].iter().any(|p| p.contains(':')) {
        return false;
    }
    true
}

/// Collects strictly validated, deterministic, non-reparse per-user temp directories
/// (`<src>\Users\<user>\AppData\Local\Temp`) residing on `source_os_drive`.
///
/// Unrestricted `TEMP`/`TMP` environment variables are intentionally **never** accepted
/// as exclusions so an untrusted environment cannot skip system files, drivers, or user data.
fn collect_user_temp_dirs(source_os_drive: &str) -> Vec<String> {
    let base = source_os_drive.trim().trim_end_matches('\\');
    if base.len() != 2 || !base.as_bytes()[0].is_ascii_alphabetic() || base.as_bytes()[1] != b':' {
        return Vec::new();
    }
    let users_dir = std::path::PathBuf::from(format!(r"{base}\Users"));
    if !is_real_non_reparse_dir(&users_dir) {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&users_dir) {
        for entry in entries.flatten() {
            let user_path = entry.path();
            if !is_real_non_reparse_dir(&user_path) {
                continue;
            }
            let appdata = user_path.join("AppData");
            let local = appdata.join("Local");
            let temp_path = local.join("Temp");
            if !is_real_non_reparse_dir(&appdata)
                || !is_real_non_reparse_dir(&local)
                || !is_real_non_reparse_dir(&temp_path)
            {
                continue;
            }
            let text = temp_path.to_string_lossy().to_string();
            if is_safe_user_temp_exclusion(base, &text)
                && !out.iter().any(|e| e.eq_ignore_ascii_case(&text))
            {
                out.push(text);
            }
        }
    }
    out.sort_by_key(|p| p.to_ascii_lowercase());
    out
}

/// Exact case-insensitive allowlist of bare directory names permitted inside `robocopy /XD`.
/// Any other bare name (e.g. `Windows`, `Users`, `Program Files`, `System32`, `drivers`)
/// is rejected so arbitrary directories can never be omitted from OS migration.
const ALLOWED_BARE_EXCLUSIONS: &[&str] =
    &["$RECYCLE.BIN", "System Volume Information", "Config.Msi"];

/// Revalidates every existing component along `<drive>:\<rel>` is a real non-reparse directory.
/// Fails closed if any component became a symlink, NTFS junction/reparse point, or non-directory
/// between planning and execution.
fn revalidate_excluded_dir_not_reparse(drive: &str, rel: &str) -> Result<(), PortableOsError> {
    let mut cur = std::path::PathBuf::from(format!(r"{drive}\"));
    for seg in rel.split('\\').filter(|s| !s.is_empty()) {
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(_) if is_real_non_reparse_dir(&cur) => {}
            Ok(_) => {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Excluded migration directory failed non-reparse revalidation: `{}`",
                    cur.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Failed to revalidate excluded migration directory `{}`: {e}",
                    cur.display()
                )));
            }
        }
    }
    Ok(())
}

/// Validates the complete `robocopy.exe` source/destination and `/XD` section of an approved
/// migration plan command without mutating it.
///
/// Enforces:
/// - Exact source (`<source_os_drive>\`) and destination (`<os_letter>:\`) arguments.
/// - At most one `/XD` section, non-empty when present.
/// - Bare exclusions restricted strictly to `ALLOWED_BARE_EXCLUSIONS` (case-insensitive).
/// - Full-path exclusions restricted strictly to `<src>\Windows\Temp` or validated
///   `<src>\Users\<single-user-segment>\AppData\Local\Temp`.
/// - Live non-reparse directory revalidation along every excluded path when present on disk.
fn validate_and_extract_planned_temp_rels(
    cmd: &PlannedCommand,
    source_os_drive: &str,
    target_os_letter: char,
) -> Result<Vec<String>, PortableOsError> {
    if cmd.stage != "mirror-os-files" || !cmd.program.eq_ignore_ascii_case("robocopy.exe") {
        return Ok(Vec::new());
    }
    let drive = source_os_drive.trim().trim_end_matches('\\');
    let prefix = format!(r"{drive}\");
    let expected_dst = format!(r"{target_os_letter}:\");
    if cmd.args.len() < 2 {
        return Err(PortableOsError::SafetyViolation(
            "Malformed robocopy.exe migration command: missing source or destination arguments"
                .to_string(),
        ));
    }
    if !cmd.args[0].eq_ignore_ascii_case(&prefix) {
        return Err(PortableOsError::SafetyViolation(format!(
            "Robocopy source `{}` does not match approved source `{prefix}`",
            cmd.args[0]
        )));
    }
    if !cmd.args[1].eq_ignore_ascii_case(&expected_dst) {
        return Err(PortableOsError::SafetyViolation(format!(
            "Robocopy destination `{}` does not match approved destination `{expected_dst}`",
            cmd.args[1]
        )));
    }

    let win_temp = format!(r"{drive}\Windows\Temp");
    let mut xd_count = 0usize;
    let mut in_xd = false;
    let mut xd_entries = 0usize;
    let mut rels = Vec::new();
    for arg in cmd.args.iter().skip(2) {
        if arg.eq_ignore_ascii_case("/XD") {
            xd_count += 1;
            if xd_count > 1 {
                return Err(PortableOsError::SafetyViolation(
                    "Rejected duplicate `/XD` section in robocopy migration plan".to_string(),
                ));
            }
            in_xd = true;
            continue;
        }
        if in_xd && arg.starts_with('/') {
            in_xd = false;
            continue;
        }
        if !in_xd {
            continue;
        }
        xd_entries += 1;
        if arg.contains('\\') || arg.contains('/') || arg.contains(':') {
            if arg.eq_ignore_ascii_case(&win_temp) {
                revalidate_excluded_dir_not_reparse(drive, r"Windows\Temp")?;
                continue;
            }
            if is_safe_user_temp_exclusion(drive, arg) {
                let norm = arg.trim().trim_end_matches('\\');
                if norm.len() > prefix.len() {
                    let rel = norm[prefix.len()..].to_string();
                    revalidate_excluded_dir_not_reparse(drive, &rel)?;
                    if !rels.iter().any(|r: &String| r.eq_ignore_ascii_case(&rel)) {
                        rels.push(rel);
                    }
                }
            } else {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Rejected unauthorized robocopy /XD exclusion in migration plan: `{arg}`"
                )));
            }
        } else {
            let allowed = ALLOWED_BARE_EXCLUSIONS
                .iter()
                .any(|name| name.eq_ignore_ascii_case(arg));
            if !allowed {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Rejected unauthorized bare robocopy /XD exclusion in migration plan: `{arg}`"
                )));
            }
        }
    }
    if xd_count == 1 && xd_entries == 0 {
        return Err(PortableOsError::SafetyViolation(
            "Malformed robocopy `/XD` section: no exclusion entries provided".to_string(),
        ));
    }
    Ok(rels)
}

/// Recreates excluded temporary directories on the migrated target OS volume.
/// Returns `Err` if the required `Windows\Temp` directory cannot be created, and returns
/// any warning notes for per-user temp directories that failed recreation.
fn recreate_excluded_temp_dirs(
    os_letter: char,
    skipped_temp_rels: &[String],
) -> Result<Vec<String>, PortableOsError> {
    let win_temp = format!(r"{os_letter}:\Windows\Temp");
    std::fs::create_dir_all(&win_temp).map_err(|e| {
        PortableOsError::SafetyViolation(format!(
            "Failed to recreate required target directory `{win_temp}`: {e}"
        ))
    })?;
    let mut notes = Vec::new();
    for rel in skipped_temp_rels {
        let dst = format!(r"{os_letter}:\{rel}");
        if let Err(e) = std::fs::create_dir_all(&dst) {
            tracing::warn!(path = %dst, error = %e, "Failed to recreate excluded per-user Temp dir");
            notes.push(format!(
                "Warning: failed to recreate excluded temp dir `{dst}` ({e})."
            ));
        }
    }
    if !skipped_temp_rels.is_empty() {
        notes.push(format!(
            "Excluded {} validated per-user AppData\\Local\\Temp folder(s) plus Windows\\Temp: {}",
            skipped_temp_rels.len(),
            skipped_temp_rels.join(", ")
        ));
    }
    Ok(notes)
}

fn rewrite_robocopy_source(cmd: &mut PlannedCommand, vss_mount_path: &str) {
    if cmd.stage == "mirror-os-files"
        && cmd.program.eq_ignore_ascii_case("robocopy.exe")
        && !cmd.args.is_empty()
    {
        let orig_prefix = format!("{}\\", cmd.args[0].trim_end_matches('\\'));
        let mount_base = vss_mount_path.trim_end_matches('\\');
        cmd.args[0] = vss_mount_path.to_string();
        // Rewrite full-path `/XD` entries (e.g. `C:\Windows\Temp`) to point inside the VSS snapshot.
        let mut in_xd = false;
        for arg in cmd.args.iter_mut().skip(2) {
            if arg.eq_ignore_ascii_case("/XD") {
                in_xd = true;
                continue;
            }
            if arg.starts_with('/') {
                in_xd = false;
                continue;
            }
            if in_xd
                && arg.len() > orig_prefix.len()
                && arg[..orig_prefix.len()].eq_ignore_ascii_case(&orig_prefix)
            {
                let rel = &arg[orig_prefix.len()..];
                *arg = format!(r"{mount_base}\{rel}");
            }
        }
    }
}

/// Authenticated ownership record persisted with mandatory ACLs and `sync_all()` inside
/// `%ProgramData%\XivigOSStudio\vss-records` before mounting a Xivig-owned VSS shadow copy.
/// Reconciliation verifies HMAC-SHA256 using the Admin/SYSTEM-only key, rejects reparse points,
/// ignores `active_instance_id` (avoiding PID reuse races), and checks `DeviceObject` equality
/// in PowerShell before deleting any shadow copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VssOwnershipRecord {
    operation_id: String,
    shadow_id: String,
    source_volume: String,
    device_object: String,
    mount_path: String,
    created_unix_secs: u64,
    worker_instance_id: String,
    worker_pid: u32,
    mac_hex: String,
}

fn vss_records_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        if let Ok(pd) = std::env::var("ProgramData") {
            let trimmed = pd.trim();
            if !trimmed.is_empty() {
                return std::path::PathBuf::from(trimmed)
                    .join("XivigOSStudio")
                    .join("vss-records");
            }
        }
        std::path::PathBuf::from(r"C:\ProgramData\XivigOSStudio\vss-records")
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir().join("xivig-vss-records")
    }
}

fn vss_records_key_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("vss-records.key")
}

#[cfg(windows)]
fn reject_vss_reparse_point(path: &std::path::Path, label: &str) -> Result<(), String> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!(
                "Failed inspecting {label} `{}`: {e}",
                path.display()
            ))
        }
    };
    if meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(format!(
            "Refusing symlink/reparse point at {label} `{}`.",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn restrict_vss_admin_system_acl(path: &std::path::Path, is_dir: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let target = path.to_string_lossy().to_string();
    let grant_sys = if is_dir {
        "*S-1-5-18:(OI)(CI)F"
    } else {
        "*S-1-5-18:F"
    };
    let grant_adm = if is_dir {
        "*S-1-5-32-544:(OI)(CI)F"
    } else {
        "*S-1-5-32-544:F"
    };
    let out = std::process::Command::new("icacls.exe")
        .args([&target, "/inheritance:r", "/grant:r", grant_sys, grant_adm])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed invoking icacls for VSS path `{target}`: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "Failed securing VSS path `{target}` with SYSTEM/Administrators ACL (exit {:?}): {err}",
            out.status.code()
        ));
    }
    Ok(())
}

fn parse_vss_key_32(hex: &str) -> Result<[u8; 32], String> {
    let t = hex.trim();
    if t.len() != 64 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("VSS records HMAC key must be exactly 64 hex chars.".to_string());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&t[i * 2..i * 2 + 2], 16)
            .map_err(|_| "Invalid hex byte in VSS records key.".to_string())?;
    }
    Ok(out)
}

fn compute_vss_record_mac(key: &[u8; 32], rec: &VssOwnershipRecord) -> String {
    let payload = format!(
        "xv-vss-rec-v1|{}|{}|{}|{}|{}|{}|{}|{}",
        rec.operation_id,
        rec.shadow_id,
        rec.source_volume,
        rec.device_object,
        rec.mount_path,
        rec.created_unix_secs,
        rec.worker_instance_id,
        rec.worker_pid,
    );
    portableos_core::hmac_sha256_hex(key, payload.as_bytes())
}

fn verify_vss_record_authentic(key: &[u8; 32], rec: &VssOwnershipRecord) -> bool {
    let expected = compute_vss_record_mac(key, rec);
    portableos_core::constant_time_eq(
        &expected.to_ascii_lowercase(),
        &rec.mac_hex.trim().to_ascii_lowercase(),
    )
}

/// Strictly verifies an SDDL security descriptor allows ownership and DACL access ONLY to
/// `SYSTEM` (`SY` / `S-1-5-18`) and `Administrators` (`BA` / `S-1-5-32-544`), with full-control
/// rights (`FA`, `GA`, or `0x1f01ff`) and no inherited (`ID`) or foreign ACEs.
fn verify_vss_dacl_sddl_strict(sddl: &str) -> Result<(), String> {
    let trimmed = sddl.trim();
    // Validate optional Owner (`O:`) when present in a full security descriptor.
    if let Some(o_pos) = trimmed.find("O:") {
        let after_o = &trimmed[o_pos + 2..];
        let owner_end = ["G:", "D:", "S:"]
            .into_iter()
            .filter_map(|tag| after_o.find(tag))
            .min()
            .unwrap_or(after_o.len());
        let owner = after_o[..owner_end].trim();
        let allowed_owner = matches!(owner, "SY" | "BA" | "S-1-5-18" | "S-1-5-32-544");
        if !allowed_owner {
            return Err(format!(
                "VSS security descriptor has unauthorized owner `{owner}`"
            ));
        }
    }

    let dacl_start = trimmed
        .find("D:")
        .ok_or_else(|| "VSS ACL SDDL missing DACL (`D:`) section".to_string())?;
    let mut rest = &trimmed[dacl_start + 2..];
    if let Some(sacl_pos) = rest.find("S:") {
        rest = &rest[..sacl_pos];
    }
    let first_paren = rest
        .find('(')
        .ok_or_else(|| "VSS ACL SDDL contains no ACE entries".to_string())?;
    let mut ace_stream = &rest[first_paren..];
    let mut count = 0usize;
    while let Some(open) = ace_stream.find('(') {
        let after = &ace_stream[open + 1..];
        let close = after
            .find(')')
            .ok_or_else(|| "Malformed ACE in VSS ACL SDDL".to_string())?;
        let ace = &after[..close];
        let parts: Vec<&str> = ace.split(';').collect();
        if parts.len() != 6 {
            return Err(format!("Unexpected ACE field count in VSS ACL: `({ace})`"));
        }
        let ace_type = parts[0];
        let ace_flags = parts[1];
        let rights = parts[2];
        let trustee = parts[5];
        if ace_flags.contains("ID") {
            return Err(format!(
                "VSS ACL contains inherited ACE `({ace})`; inheritance must be disabled"
            ));
        }
        if ace_type != "A" {
            return Err(format!("VSS ACL contains unexpected ACE type `({ace})`"));
        }
        let allowed_rights = matches!(rights, "FA" | "GA" | "0x1f01ff" | "0x1F01FF" | "0x001f01ff");
        if !allowed_rights {
            return Err(format!(
                "VSS ACL contains unexpected rights `{rights}` in `({ace})`"
            ));
        }
        let allowed_sid = matches!(trustee, "SY" | "BA" | "S-1-5-18" | "S-1-5-32-544");
        if !allowed_sid {
            return Err(format!(
                "VSS ACL grants access to unauthorized trustee `{trustee}`"
            ));
        }
        count += 1;
        ace_stream = &after[close + 1..];
    }
    if count == 0 {
        return Err("VSS ACL SDDL contains zero ACE entries".to_string());
    }
    Ok(())
}

#[cfg(windows)]
fn verify_vss_admin_system_acl(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp =
        std::env::temp_dir().join(format!("xivig-vss-acl-{}-{nonce}.sddl", std::process::id()));
    let target = path.to_string_lossy().to_string();
    let tmp_str = tmp.to_string_lossy().to_string();
    let out = std::process::Command::new("icacls.exe")
        .args([&target, "/save", &tmp_str])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed invoking icacls /save for `{target}`: {e}"))?;
    let bytes = std::fs::read(&tmp);
    let _ = std::fs::remove_file(&tmp);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "Failed reading ACL for VSS path `{target}` (exit {:?}): {err}",
            out.status.code()
        ));
    }
    let raw = bytes.map_err(|e| format!("Failed reading icacls /save output: {e}"))?;
    let u16_bytes = if raw.starts_with(&[0xFF, 0xFE]) {
        &raw[2..]
    } else {
        &raw[..]
    };
    let text = if u16_bytes.len() % 2 == 0 {
        let units: Vec<u16> = u16_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&raw).to_string()
    };
    let sddl_line = text
        .lines()
        .find(|l| l.trim_start().starts_with("D:"))
        .ok_or_else(|| format!("No SDDL DACL returned for VSS path `{target}`"))?;
    verify_vss_dacl_sddl_strict(sddl_line)
}

#[cfg(windows)]
fn load_or_create_vss_key(
    dir: &std::path::Path,
    create_if_missing: bool,
) -> Result<Option<[u8; 32]>, String> {
    use std::io::Write as _;
    reject_vss_reparse_point(dir, "VSS records dir")?;
    let key_path = vss_records_key_path(dir);
    reject_vss_reparse_point(&key_path, "VSS records key")?;
    if key_path.is_file() {
        verify_vss_admin_system_acl(dir)?;
        verify_vss_admin_system_acl(&key_path)?;
        let raw = std::fs::read_to_string(&key_path)
            .map_err(|e| format!("Failed reading VSS records key: {e}"))?;
        return Ok(Some(parse_vss_key_32(&raw)?));
    }
    if !create_if_missing {
        return Ok(None);
    }
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Failed creating VSS records dir `{}`: {e}", dir.display()))?;
    restrict_vss_admin_system_acl(dir, true)?;
    verify_vss_admin_system_acl(dir)?;
    let key_hex = portableos_core::csprng_hex::<32>()
        .map_err(|e| format!("Failed generating VSS HMAC key: {e}"))?;
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&key_path)
        .map_err(|e| format!("Failed creating VSS records key: {e}"))?;
    f.write_all(key_hex.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("Failed flushing VSS records key: {e}"))?;
    drop(f);
    restrict_vss_admin_system_acl(&key_path, false)?;
    verify_vss_admin_system_acl(&key_path)?;
    Ok(Some(parse_vss_key_32(&key_hex)?))
}

fn is_valid_vss_mount_path(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.starts_with("xivig-vss-"))
}

/// Parses `robocopy.exe /L /B /BYTES /NJH /NJS /NP /NDL` output into `UPPER_NAME -> size_bytes`.
///
/// Matches locale-agnostically by ignoring `*`-prefixed extra lines and reading the byte count
/// immediately preceding the full file path (`<localized label>\t<bytes>\t<path>`).
fn parse_robocopy_list_hive_sizes(stdout: &str) -> std::collections::BTreeMap<String, u64> {
    let mut out = std::collections::BTreeMap::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') {
            continue;
        }
        // Standard `/L /B /BYTES /NJH /NJS /NP /NDL` row is tab-delimited:
        //   "<localized status>\t<integer bytes>\t<full path>"
        let tab_cols: Vec<&str> = trimmed
            .split('\t')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .collect();
        let parsed_pair = if tab_cols.len() >= 3 {
            let size_tok = tab_cols[tab_cols.len() - 2];
            let path_tok = tab_cols[tab_cols.len() - 1];
            size_tok
                .replace(',', "")
                .parse::<u64>()
                .ok()
                .map(|sz| (sz, path_tok))
        } else {
            None
        };
        let Some((size, path_tok)) = parsed_pair else {
            continue;
        };
        if !path_tok.contains('\\') && !path_tok.contains('/') {
            continue;
        }
        let base = path_tok
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(path_tok)
            .trim()
            .to_ascii_uppercase();
        if !base.is_empty() {
            out.insert(base, size);
        }
    }
    out
}

#[cfg(windows)]
fn probe_hives_via_robocopy_backup_list(
    config_dir: &std::path::Path,
    hives: &[&str],
) -> Result<std::collections::BTreeMap<String, u64>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dummy_dst = std::env::temp_dir().join(format!(
        "xivig-hive-probe-nonexistent-{}",
        std::process::id()
    ));
    let mut args = vec![
        config_dir.to_string_lossy().to_string(),
        dummy_dst.to_string_lossy().to_string(),
    ];
    for h in hives {
        args.push((*h).to_string());
    }
    args.extend(
        [
            "/L", "/B", "/BYTES", "/NJH", "/NJS", "/NP", "/NDL", "/R:0", "/W:0",
        ]
        .into_iter()
        .map(str::to_string),
    );
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let exe = std::path::PathBuf::from(system_root)
        .join("System32")
        .join("robocopy.exe");
    let out = std::process::Command::new(exe)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to launch robocopy backup probe: {e}"))?;
    let code = out.status.code().unwrap_or(-1);
    if !(0..=3).contains(&code) {
        return Err(format!("robocopy backup probe exited with code {code}"));
    }
    Ok(parse_robocopy_list_hive_sizes(&String::from_utf8_lossy(
        &out.stdout,
    )))
}

fn verify_critical_windows_hives(os_letter: char) -> Result<String, PortableOsError> {
    let config_dir = std::path::PathBuf::from(format!(r"{os_letter}:\Windows\System32\config"));
    let required = ["SYSTEM", "SOFTWARE", "SAM", "SECURITY", "DEFAULT"];
    let mut problems: Vec<String> = Vec::new();
    let mut access_denied: Vec<&str> = Vec::new();
    let mut methods: Vec<String> = Vec::new();
    for hive in required {
        let p = config_dir.join(hive);
        match std::fs::metadata(&p) {
            Ok(m) if m.is_file() && m.len() > 0 => {
                methods.push(format!("{hive}:metadata"));
            }
            Ok(m) if m.len() == 0 => problems.push(format!("{hive} (empty 0 bytes)")),
            Ok(_) => problems.push(format!("{hive} (not a regular file)")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                problems.push(format!("{hive} (missing)"))
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                access_denied.push(hive);
            }
            Err(e) => problems.push(format!("{hive} ({e})")),
        }
    }
    #[cfg(windows)]
    if !access_denied.is_empty() {
        match probe_hives_via_robocopy_backup_list(&config_dir, &access_denied) {
            Ok(backup_sizes) => {
                for hive in access_denied {
                    match backup_sizes.get(&hive.to_ascii_uppercase()).copied() {
                        Some(0) => problems.push(format!("{hive} (empty 0 bytes)")),
                        Some(_) => methods.push(format!("{hive}:robocopy-backup-list")),
                        None => problems.push(format!(
                            "{hive} (access denied; backup probe did not confirm presence)"
                        )),
                    }
                }
            }
            Err(err) => {
                for hive in access_denied {
                    problems.push(format!("{hive} (access denied; {err})"));
                }
            }
        }
    }
    #[cfg(not(windows))]
    for hive in access_denied {
        problems.push(format!("{hive} (access denied)"));
    }
    if !problems.is_empty() {
        return Err(PortableOsError::SafetyViolation(format!(
            "OS Migration verification failed on {os_letter}:\\: critical Windows Registry hive check failed: {}.",
            problems.join(", ")
        )));
    }
    Ok(format!(
        "Critical Registry hive presence verified on {os_letter}:\\ ({})",
        methods.join(", ")
    ))
}

/// Safely reconciles orphaned Xivig-owned VSS snapshots left behind by a previous crashed worker.
/// Never touches arbitrary system snapshots — requires Admin/SYSTEM-ACL dir, rejects reparse
/// points, verifies HMAC-SHA256 against the protected key, skips `active_instance_id`, and
/// checks `DeviceObject` equality before deleting any shadow copy.
#[cfg(windows)]
fn reconcile_stale_vss_snapshots(active_instance_id: &str) {
    let dir = vss_records_dir();
    if !dir.exists() {
        return;
    }
    if let Err(e) = reject_vss_reparse_point(&dir, "VSS records dir") {
        tracing::warn!(error = %e, "Aborting stale VSS reconciliation");
        return;
    }
    let key = match load_or_create_vss_key(&dir, false) {
        Ok(Some(k)) => k,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(error = %e, "Aborting stale VSS reconciliation — key unavailable");
            return;
        }
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let rec_path = entry.path();
        if rec_path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Err(e) = reject_vss_reparse_point(&rec_path, "VSS ownership record") {
            tracing::warn!(error = %e, "Skipping unsafe VSS record");
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&rec_path) else {
            continue;
        };
        let Ok(rec) = serde_json::from_str::<VssOwnershipRecord>(&raw) else {
            tracing::warn!(path = %rec_path.display(), "Skipping malformed VSS ownership record during reconciliation");
            continue;
        };
        if !verify_vss_record_authentic(&key, &rec) {
            tracing::warn!(
                path = %rec_path.display(),
                "Refusing unauthenticated/forged VSS ownership record during reconciliation"
            );
            continue;
        }
        if rec.worker_instance_id == active_instance_id {
            continue;
        }
        let Some(valid_id) = validate_vss_shadow_id(&rec.shadow_id) else {
            continue;
        };
        let Some(valid_dev) = validate_vss_device_object(&rec.device_object) else {
            continue;
        };
        let mount = std::path::PathBuf::from(&rec.mount_path);
        if is_valid_vss_mount_path(&mount) && mount.exists() {
            if let Err(e) = std::fs::remove_dir(&mount) {
                tracing::warn!(path = %mount.display(), error = %e, "Failed removing stale VSS mount symlink");
            }
        }
        VssSnapshotGuard::delete_shadow(&valid_id, &valid_dev);
        if let Err(e) = std::fs::remove_file(&rec_path) {
            tracing::warn!(path = %rec_path.display(), error = %e, "Failed removing reconciled VSS record");
        }
    }
}

/// RAII guard owning a temporary read-only Windows Volume Shadow Copy (VSS) and directory
/// symlink so live-OS `robocopy.exe` can mirror locked Registry hives (`SYSTEM`, `SOFTWARE`,
/// `SAM`, `SECURITY`, `DEFAULT`), user profiles (`NTUSER.DAT`), and open app files without
/// `ERROR 32 (being used by another process)` or `ERROR: RETRY LIMIT EXCEEDED`.
///
/// Always removes ONLY the symlink via `fs::remove_dir` (never `remove_dir_all`!) and deletes
/// the exact validated `(ShadowID, DeviceObject)` on drop. Fails closed if the secured,
/// HMAC-authenticated `VssOwnershipRecord` cannot be persisted before mounting.
struct VssSnapshotGuard {
    shadow_id: String,
    device_object: String,
    link_path: std::path::PathBuf,
    record_path: std::path::PathBuf,
}

impl VssSnapshotGuard {
    fn mount_path(&self) -> String {
        self.link_path.to_string_lossy().to_string()
    }

    #[cfg(windows)]
    fn try_create_for_live_drive(
        operation_id: &str,
        source_os_drive: &str,
    ) -> Result<Option<Self>, String> {
        use std::io::Write as _;
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if !is_live_host_system_drive(source_os_drive) {
            return Ok(None);
        }
        let instance_id = portableos_core::csprng_hex::<16>()
            .map_err(|e| format!("Failed generating VSS worker instance nonce: {e}"))?;
        reconcile_stale_vss_snapshots(&instance_id);

        let rec_dir = vss_records_dir();
        let key = load_or_create_vss_key(&rec_dir, true)?
            .ok_or_else(|| "VSS records HMAC key could not be initialized.".to_string())?;

        let drive = source_os_drive
            .trim()
            .trim_end_matches('\\')
            .to_ascii_uppercase();
        let ps = format!(
            "$r = Invoke-CimMethod -ClassName Win32_ShadowCopy -MethodName Create -Arguments @{{ Volume = '{drive}\\'; Context = 'ClientAccessible' }} -ErrorAction Stop; \
             if ($r.ReturnValue -ne 0) {{ throw \"VSS Create returned $($r.ReturnValue)\" }}; \
             $s = Get-CimInstance -ClassName Win32_ShadowCopy -ErrorAction Stop | Where-Object {{ $_.ID -eq $r.ShadowID }} | Select-Object -First 1; \
             if (-not $s) {{ throw \"Created VSS shadow $($r.ShadowID) not found\" }}; \
             [Console]::Out.Write(\"$($s.ID)|$($s.DeviceObject)\")"
        );
        let out = std::process::Command::new(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        )
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed invoking VSS PowerShell helper: {e}"))?;
        if !out.status.success() {
            let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("VSS snapshot unavailable: {err_txt}"));
        }
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let (raw_id, raw_dev) = raw
            .split_once('|')
            .ok_or_else(|| format!("Unexpected VSS output: `{raw}`"))?;
        let shadow_id = validate_vss_shadow_id(raw_id)
            .ok_or_else(|| format!("Invalid VSS ShadowID format: `{raw_id}`"))?;
        let device_obj = validate_vss_device_object(raw_dev)
            .ok_or_else(|| format!("Invalid VSS DeviceObject format: `{raw_dev}`"))?;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let link_path = std::env::temp_dir().join(format!("xivig-vss-{nanos}"));
        let record_path = rec_dir.join(format!("{nanos}.json"));
        let mut ownership = VssOwnershipRecord {
            operation_id: operation_id.to_string(),
            shadow_id: shadow_id.clone(),
            source_volume: drive,
            device_object: device_obj.clone(),
            mount_path: link_path.to_string_lossy().to_string(),
            created_unix_secs: (nanos / 1_000_000_000) as u64,
            worker_instance_id: instance_id,
            worker_pid: std::process::id(),
            mac_hex: String::new(),
        };
        ownership.mac_hex = compute_vss_record_mac(&key, &ownership);
        let json = serde_json::to_string_pretty(&ownership).map_err(|e| {
            Self::delete_shadow(&shadow_id, &device_obj);
            format!("Failed serializing VSS ownership record: {e}")
        })?;
        // Fail closed: durable, flushed, ACL-restricted ownership record is MANDATORY before mounting.
        if let Err(e) = (|| -> Result<(), String> {
            let mut f = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&record_path)
                .map_err(|err| format!("open: {err}"))?;
            f.write_all(json.as_bytes())
                .and_then(|_| f.sync_all())
                .map_err(|err| format!("flush: {err}"))?;
            drop(f);
            restrict_vss_admin_system_acl(&record_path, false)
        })() {
            let _ = std::fs::remove_file(&record_path);
            Self::delete_shadow(&shadow_id, &device_obj);
            return Err(format!(
                "Failed persisting secured VSS ownership record `{}` ({e}); deleted snapshot.",
                record_path.display()
            ));
        }

        let target_with_slash = format!(r"{device_obj}\");
        let mk = std::os::windows::fs::symlink_dir(&target_with_slash, &link_path);
        match mk {
            Ok(()) => Ok(Some(Self {
                shadow_id,
                device_object: device_obj,
                link_path,
                record_path,
            })),
            Err(e) => {
                Self::delete_shadow(&shadow_id, &device_obj);
                let _ = std::fs::remove_file(&record_path);
                Err(format!(
                    "Failed mounting VSS symlink `{}`: {e}",
                    link_path.display()
                ))
            }
        }
    }

    #[cfg(not(windows))]
    fn try_create_for_live_drive(
        _operation_id: &str,
        _source_os_drive: &str,
    ) -> Result<Option<Self>, String> {
        Ok(None)
    }

    #[cfg(windows)]
    fn delete_shadow(shadow_id: &str, expected_device_object: &str) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let Some(id) = validate_vss_shadow_id(shadow_id) else {
            return;
        };
        let Some(dev) = validate_vss_device_object(expected_device_object) else {
            return;
        };
        let ps = format!(
            "Get-CimInstance -ClassName Win32_ShadowCopy -ErrorAction SilentlyContinue | Where-Object {{ ($_.ID -eq '{id}') -and ($_.DeviceObject.TrimEnd('\\') -eq '{dev}') }} | Remove-CimInstance -ErrorAction SilentlyContinue"
        );
        let _ = std::process::Command::new(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        )
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    }
}

impl Drop for VssSnapshotGuard {
    fn drop(&mut self) {
        // SAFETY: `remove_dir` removes ONLY the directory symlink itself without recursing into
        // the snapshotted C:\ volume.
        if let Err(e) = std::fs::remove_dir(&self.link_path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    path = %self.link_path.display(),
                    shadow_id = %self.shadow_id,
                    error = %e,
                    "Failed removing temporary VSS mount symlink during cleanup"
                );
            }
        }
        #[cfg(windows)]
        Self::delete_shadow(&self.shadow_id, &self.device_object);
        if let Err(e) = std::fs::remove_file(&self.record_path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    path = %self.record_path.display(),
                    error = %e,
                    "Failed removing VSS ownership record during cleanup"
                );
            }
        }
    }
}

/// Streaming variant of `execute_clone_migration_real` forwarding live stdout/progress updates.
pub fn execute_clone_migration_real_streaming<S, F>(
    storage: &S,
    plan: &CloneMigrationPlan,
    approval: &DestructiveApprovalToken,
    typed_confirmation: &str,
    runner: &mut crate::RealWindowsCommandRunner,
    mut on_progress: F,
) -> Result<CloneExecutionReport, PortableOsError>
where
    S: StorageProvider,
    F: FnMut(crate::ProgressUpdate),
{
    if !plan.compatible {
        return Err(PortableOsError::SafetyViolation(format!(
            "Clone/migration plan is incompatible: {}",
            plan.errors.join("; ")
        )));
    }
    if typed_confirmation.trim() != plan.confirmation_phrase {
        return Err(PortableOsError::SafetyViolation(format!(
            "Confirmation phrase mismatch (expected `{}`)",
            plan.confirmation_phrase
        )));
    }

    on_progress(crate::ProgressUpdate {
        stage: "revalidate-disk-identity".to_string(),
        program: "security-guard".to_string(),
        stage_percent: Some(50.0),
        message: format!(
            "Revalidating target {} ({})…",
            plan.target_fingerprint.model, plan.target_fingerprint.device_id
        ),
    });

    let guard_plan = portableos_models::DeploymentPlan {
        plan_id: plan.plan_id.clone(),
        profile_id: "windows-clone-migrate".to_string(),
        image_id: "source-disk".to_string(),
        edition_index: 1,
        edition_name: "OS Migration".to_string(),
        install_method: portableos_models::InstallMethod::SingleBoot,
        target_fingerprint: plan.target_fingerprint.clone(),
        compatibility: portableos_models::CompatibilityReport {
            compatible: plan.compatible,
            checks: vec![],
        },
        before_partitions: vec![],
        after_partitions: vec![],
        steps: vec![],
        destructive_summary: vec![],
        requires_external_caveat_ack: plan.requires_external_caveat_ack,
        dry_run_only: false,
    };
    let (_source_live, _revalidated) = verify_source_and_target_identity(storage, plan)?;
    let _revalidated_guard = enforce_pre_write_guard(storage, &guard_plan, approval)?;

    // Acquire a temporary read-only VSS snapshot for live host OS migration so locked Registry
    // hives and in-use files copy cleanly without ERROR 32 / RETRY LIMIT EXCEEDED.
    let vss_guard = if plan.commands.iter().any(|c| c.stage == "mirror-os-files")
        && is_live_host_system_drive(&plan.source_os_drive)
    {
        match VssSnapshotGuard::try_create_for_live_drive(&plan.plan_id, &plan.source_os_drive) {
            Ok(Some(g)) => {
                on_progress(crate::ProgressUpdate {
                    stage: "mirror-os-files".to_string(),
                    program: "vss".to_string(),
                    stage_percent: Some(0.0),
                    message: format!(
                        "Created read-only VSS snapshot for live {} — locked OS & Registry files will copy cleanly.",
                        plan.source_os_drive
                    ),
                });
                Some(g)
            }
            Ok(None) => None,
            Err(reason) => {
                on_progress(crate::ProgressUpdate {
                    stage: "mirror-os-files".to_string(),
                    program: "vss".to_string(),
                    stage_percent: Some(0.0),
                    message: format!(
                        "Warning: {reason}. Falling back to direct Robocopy (/R:0 /W:0) — locked files may fail."
                    ),
                });
                None
            }
        }
    } else {
        None
    };

    let mut outputs = Vec::new();
    let mut commands_run = Vec::new();
    let os_letter = plan.allocated_letters[1];
    for cmd in &plan.commands {
        crate::real_runner::validate_diskpart_script(
            &plan.diskpart_script,
            Some(plan.target_fingerprint.disk_number),
        )?;
        let (_source_live, _target_live) = verify_source_and_target_identity(storage, plan)?;
        let mut cmd_to_run = cmd.clone();
        let skipped_temp_rels =
            validate_and_extract_planned_temp_rels(&cmd_to_run, &plan.source_os_drive, os_letter)?;
        if let Some(ref g) = vss_guard {
            rewrite_robocopy_source(&mut cmd_to_run, &g.mount_path());
        }
        if cmd_to_run.stage == "configure-bootloader" {
            let efi_ex = std::path::PathBuf::from(format!(
                r"{os_letter}:\Windows\Boot\EFI_EX\bootmgfw_EX.efi"
            ));
            if should_use_offline_classic_efi(
                efi_ex.is_file(),
                crate::host_bcdboot_supports_offline(),
            ) {
                apply_offline_classic_efi(&mut cmd_to_run.args);
            }
        }
        let out = match runner.execute_streaming(&cmd_to_run, &mut on_progress) {
            Ok(text) => text,
            Err(err) if cmd_to_run.stage == "configure-bootloader" => {
                let mut verbose_cmd = cmd_to_run.clone();
                if !verbose_cmd
                    .args
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case("/v"))
                {
                    verbose_cmd.args.push("/v".to_string());
                }
                match runner.execute_streaming(&verbose_cmd, &mut on_progress) {
                    Ok(text) => text,
                    Err(v_err) => {
                        return Err(PortableOsError::StorageReadError(format!(
                            "{err} | /v: {v_err}"
                        )));
                    }
                }
            }
            Err(err) => return Err(err),
        };
        commands_run.push(cmd_to_run.clone());
        outputs.push(out);
        if cmd_to_run.stage == "mirror-os-files" {
            let temp_notes = recreate_excluded_temp_dirs(os_letter, &skipped_temp_rels)?;
            outputs.extend(temp_notes);
            outputs.push(verify_critical_windows_hives(os_letter)?);
        }
    }

    let used_vss_snapshot = vss_guard.is_some();
    outputs.push(if used_vss_snapshot {
        "Snapshot-backed migration (VSS used): critical Registry hive files present & non-empty (structural integrity, boot configuration, and cold boot require separate verification).".to_string()
    } else {
        "Direct Robocopy fallback (NO VSS snapshot): critical Registry hive files present & non-empty, but open application files may not be consistent and bootability is not guaranteed. Use WinPE for strict offline migration.".to_string()
    });

    Ok(CloneExecutionReport {
        plan_id: plan.plan_id.clone(),
        mode: plan.mode,
        dry_run: false,
        status: DeploymentJobStatus::Completed,
        identity_revalidated: true,
        commands_run,
        outputs,
        used_vss_snapshot,
    })
}

/// Executes a **REAL** multi-target clone or OS migration batch inside the elevated worker:
/// - Phase 1 (serialized): validates scripts, revalidates each disk identity, and runs
///   `diskpart.exe` sequentially so Windows VDS never hits overlapping volume lock conflicts.
/// - Phase 2 (concurrent, bounded `1..=4`): runs `robocopy.exe` + `bcdboot.exe` simultaneously
///   across all partitioned targets, each with its own disjoint `[ESP, OS, Recovery]` letters.
/// - Per-target failures are isolated and reported in `outcomes` without aborting healthy disks.
pub fn execute_multi_clone_migration_real_streaming<S, F>(
    storage: &S,
    plan: &MultiCloneMigrationPlan,
    approval: &DestructiveApprovalToken,
    typed_confirmation: &str,
    cancel: Option<&crate::ActiveJobCancel>,
    on_progress: F,
) -> Result<MultiCloneExecutionReport, PortableOsError>
where
    S: StorageProvider + Sync,
    F: Fn(MultiProgressUpdate) + Sync,
{
    if !plan.all_compatible {
        return Err(PortableOsError::SafetyViolation(format!(
            "Multi-disk clone/migration batch has incompatible target(s): {}",
            plan.errors.join("; ")
        )));
    }
    if typed_confirmation.trim() != plan.confirmation_phrase {
        return Err(PortableOsError::SafetyViolation(format!(
            "Batch confirmation phrase mismatch (expected `{}`)",
            plan.confirmation_phrase
        )));
    }
    if !approval.confirmed_destructive {
        return Err(PortableOsError::SafetyViolation(
            "Destructive approval token is not confirmed.".to_string(),
        ));
    }
    if plan.requires_external_caveat_ack && !approval.external_caveat_acknowledged {
        return Err(PortableOsError::SafetyViolation(
            "External target caveat acknowledgment is required for this batch.".to_string(),
        ));
    }
    if approval.plan_id != plan.batch_id {
        return Err(PortableOsError::SafetyViolation(format!(
            "Batch approval token plan_id mismatch (expected `{}`, got `{}`)",
            plan.batch_id, approval.plan_id
        )));
    }

    let worker_count = normalize_batch_concurrency(plan.max_concurrency, plan.targets.len());
    let mut outcomes: Vec<Option<MultiTargetOutcome>> = vec![None; plan.targets.len()];
    let mut copy_queue: VecDeque<(usize, Instant, Vec<PlannedCommand>, Vec<String>)> =
        VecDeque::new();

    // Phase 1: Serialized DiskPart across all targets (VDS-safe).
    for (idx, tp) in plan.targets.iter().enumerate() {
        let started = Instant::now();
        let disk_num = tp.target_fingerprint.disk_number;
        if cancel.is_some_and(|c| c.is_cancelled()) {
            on_progress(MultiProgressUpdate {
                batch_id: plan.batch_id.clone(),
                plan_id: tp.plan_id.clone(),
                disk_number: disk_num,
                stage: "failed".to_string(),
                program: "cancel".to_string(),
                stage_percent: None,
                message: format!(
                    "Cancelled before partitioning Disk {disk_num} — target disk untouched."
                ),
            });
            outcomes[idx] = Some(MultiTargetOutcome {
                plan_id: tp.plan_id.clone(),
                target_fingerprint: tp.target_fingerprint.clone(),
                allocated_letters: tp.allocated_letters,
                status: DeploymentJobStatus::CancelledSafely,
                dry_run: false,
                identity_revalidated: false,
                commands_run: vec![],
                outputs: vec![],
                error: Some("Cancelled cleanly before partitioning.".to_string()),
                elapsed_seconds: 0,
            });
            continue;
        }
        on_progress(MultiProgressUpdate {
            batch_id: plan.batch_id.clone(),
            plan_id: tp.plan_id.clone(),
            disk_number: disk_num,
            stage: "revalidate-disk-identity".to_string(),
            program: "security-guard".to_string(),
            stage_percent: Some(50.0),
            message: format!(
                "Revalidating Disk {disk_num} ({}) before partitioning…",
                tp.target_fingerprint.model
            ),
        });

        let phase1_res = (|| -> Result<(Vec<PlannedCommand>, Vec<String>), PortableOsError> {
            storage.revalidate_identity(&tp.target_fingerprint)?;
            validate_diskpart_script(&tp.diskpart_script, Some(disk_num))?;
            let mut runner =
                crate::RealWindowsCommandRunner::new(&tp.plan_id, &tp.diskpart_script)?;
            let mut cmds_run = Vec::new();
            let mut outs = Vec::new();
            for cmd in tp.commands.iter().filter(|c| c.stage == "partition-target") {
                let mut emit = |u: crate::ProgressUpdate| {
                    on_progress(MultiProgressUpdate {
                        batch_id: plan.batch_id.clone(),
                        plan_id: tp.plan_id.clone(),
                        disk_number: disk_num,
                        stage: u.stage,
                        program: u.program,
                        stage_percent: u.stage_percent,
                        message: u.message,
                    });
                };
                let revalidator = || {
                    storage
                        .revalidate_identity(&tp.target_fingerprint)
                        .map(|_| ())
                };
                let out = runner.execute_streaming_cancellable_with_revalidator(
                    cmd,
                    cancel,
                    crate::real_runner::DiskPartRetryPolicy::ApprovedFullDiskReinit,
                    Some(&revalidator),
                    &mut emit,
                )?;
                cmds_run.push(cmd.clone());
                outs.push(out);
            }
            Ok((cmds_run, outs))
        })();

        match phase1_res {
            Ok((cmds_run, outs)) => {
                copy_queue.push_back((idx, started, cmds_run, outs));
            }
            Err(err) => {
                let msg = err.to_string();
                on_progress(MultiProgressUpdate {
                    batch_id: plan.batch_id.clone(),
                    plan_id: tp.plan_id.clone(),
                    disk_number: disk_num,
                    stage: "failed".to_string(),
                    program: "diskpart.exe".to_string(),
                    stage_percent: None,
                    message: format!("Disk {disk_num} failed during partitioning: {msg}"),
                });
                outcomes[idx] = Some(MultiTargetOutcome {
                    plan_id: tp.plan_id.clone(),
                    target_fingerprint: tp.target_fingerprint.clone(),
                    allocated_letters: tp.allocated_letters,
                    status: DeploymentJobStatus::RecoveryRequired,
                    dry_run: false,
                    identity_revalidated: false,
                    commands_run: vec![],
                    outputs: vec![],
                    error: Some(msg),
                    elapsed_seconds: started.elapsed().as_secs(),
                });
            }
        }
    }

    // Phase 2: Bounded concurrent Robocopy + BCDBoot across partitioned targets.
    // Acquire ONE shared read-only VSS snapshot for live host OS migration before spawning
    // concurrent copy workers so every target mirrors the exact same unlocked point-in-time view.
    let shared_vss: Option<VssSnapshotGuard> = if !copy_queue.is_empty()
        && is_live_host_system_drive(&plan.source_os_drive)
    {
        match VssSnapshotGuard::try_create_for_live_drive(&plan.batch_id, &plan.source_os_drive) {
            Ok(Some(g)) => {
                on_progress(MultiProgressUpdate {
                    batch_id: plan.batch_id.clone(),
                    plan_id: plan.batch_id.clone(),
                    disk_number: plan.source_fingerprint.disk_number,
                    stage: "mirror-os-files".to_string(),
                    program: "vss".to_string(),
                    stage_percent: Some(0.0),
                    message: format!(
                        "Created shared read-only VSS snapshot for live {} — locked OS & Registry files will copy cleanly.",
                        plan.source_os_drive
                    ),
                });
                Some(g)
            }
            Ok(None) => None,
            Err(reason) => {
                on_progress(MultiProgressUpdate {
                    batch_id: plan.batch_id.clone(),
                    plan_id: plan.batch_id.clone(),
                    disk_number: plan.source_fingerprint.disk_number,
                    stage: "mirror-os-files".to_string(),
                    program: "vss".to_string(),
                    stage_percent: Some(0.0),
                    message: format!(
                        "Warning: {reason}. Falling back to direct Robocopy (/R:0 /W:0) — locked files may fail."
                    ),
                });
                None
            }
        }
    } else {
        None
    };
    let vss_mount = shared_vss.as_ref().map(VssSnapshotGuard::mount_path);
    let queue_arc = Arc::new(Mutex::new(copy_queue));
    let outcomes_arc = Arc::new(Mutex::new(outcomes));
    let batch_id = plan.batch_id.clone();

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let q = Arc::clone(&queue_arc);
            let out = Arc::clone(&outcomes_arc);
            let bid = batch_id.clone();
            let vss_ref = vss_mount.as_deref();
            let progress_ref = &on_progress;
            scope.spawn(move || loop {
                let next = {
                    let mut guard = match q.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };
                    guard.pop_front()
                };
                let Some((idx, started, mut cmds_run, mut outs)) = next else {
                    break;
                };
                let tp = &plan.targets[idx];
                let disk_num = tp.target_fingerprint.disk_number;

                let phase2_res = (|| -> Result<(), PortableOsError> {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return Err(PortableOsError::StorageReadError(
                            "Cancelled by user after partitioning (target may require reformatting)."
                                .to_string(),
                        ));
                    }
                    storage.revalidate_identity(&tp.target_fingerprint)?;
                    let mut runner =
                        crate::RealWindowsCommandRunner::new(&tp.plan_id, &tp.diskpart_script)?;
                    let os_letter = tp.allocated_letters[1];
                    for cmd in tp.commands.iter().filter(|c| c.stage != "partition-target") {
                        let mut emit = |u: crate::ProgressUpdate| {
                            progress_ref(MultiProgressUpdate {
                                batch_id: bid.clone(),
                                plan_id: tp.plan_id.clone(),
                                disk_number: disk_num,
                                stage: u.stage,
                                program: u.program,
                                stage_percent: u.stage_percent,
                                message: u.message,
                            });
                        };
                        let mut cmd_to_run = cmd.clone();
                        let skipped_temp_rels = validate_and_extract_planned_temp_rels(
                            &cmd_to_run,
                            &tp.source_os_drive,
                            os_letter,
                        )?;
                        if let Some(mount) = vss_ref {
                            rewrite_robocopy_source(&mut cmd_to_run, mount);
                        }
                        if cmd_to_run.stage == "configure-bootloader" {
                            let efi_ex = std::path::PathBuf::from(format!(
                                r"{os_letter}:\Windows\Boot\EFI_EX\bootmgfw_EX.efi"
                            ));
                            if should_use_offline_classic_efi(
                                efi_ex.is_file(),
                                crate::host_bcdboot_supports_offline(),
                            ) {
                                apply_offline_classic_efi(&mut cmd_to_run.args);
                            }
                        }
                        let out_text =
                            match runner.execute_streaming_cancellable(&cmd_to_run, cancel, &mut emit)
                            {
                                Ok(text) => text,
                                Err(err) if cmd_to_run.stage == "configure-bootloader" => {
                                    let mut verbose_cmd = cmd_to_run.clone();
                                    if !verbose_cmd
                                        .args
                                        .iter()
                                        .any(|a| a.eq_ignore_ascii_case("/v"))
                                    {
                                        verbose_cmd.args.push("/v".to_string());
                                    }
                                    match runner.execute_streaming_cancellable(
                                        &verbose_cmd,
                                        cancel,
                                        &mut emit,
                                    ) {
                                        Ok(text) => text,
                                        Err(v_err) => {
                                            return Err(PortableOsError::StorageReadError(format!(
                                                "{err} | /v: {v_err}"
                                            )));
                                        }
                                    }
                                }
                                Err(err) => return Err(err),
                            };
                        cmds_run.push(cmd_to_run.clone());
                        outs.push(out_text);
                        if cmd_to_run.stage == "mirror-os-files" {
                            let temp_notes =
                                recreate_excluded_temp_dirs(os_letter, &skipped_temp_rels)?;
                            outs.extend(temp_notes);
                            outs.push(verify_critical_windows_hives(os_letter)?);
                        }
                    }
                    Ok(())
                })();

                let outcome = match phase2_res {
                    Ok(()) => {
                        progress_ref(MultiProgressUpdate {
                            batch_id: bid.clone(),
                            plan_id: tp.plan_id.clone(),
                            disk_number: disk_num,
                            stage: "complete".to_string(),
                            program: "verifier".to_string(),
                            stage_percent: Some(100.0),
                            message: format!(
                                "Completed real clone/migration for Disk {disk_num} ({}:/{}:/{}:).",
                                tp.allocated_letters[0],
                                tp.allocated_letters[1],
                                tp.allocated_letters[2]
                            ),
                        });
                        MultiTargetOutcome {
                            plan_id: tp.plan_id.clone(),
                            target_fingerprint: tp.target_fingerprint.clone(),
                            allocated_letters: tp.allocated_letters,
                            status: DeploymentJobStatus::Completed,
                            dry_run: false,
                            identity_revalidated: true,
                            commands_run: cmds_run,
                            outputs: outs,
                            error: None,
                            elapsed_seconds: started.elapsed().as_secs(),
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        progress_ref(MultiProgressUpdate {
                            batch_id: bid.clone(),
                            plan_id: tp.plan_id.clone(),
                            disk_number: disk_num,
                            stage: "failed".to_string(),
                            program: "error".to_string(),
                            stage_percent: None,
                            message: format!(
                                "RecoveryRequired: Disk {disk_num} failed after partitioning: {msg}"
                            ),
                        });
                        MultiTargetOutcome {
                            plan_id: tp.plan_id.clone(),
                            target_fingerprint: tp.target_fingerprint.clone(),
                            allocated_letters: tp.allocated_letters,
                            status: DeploymentJobStatus::RecoveryRequired,
                            dry_run: false,
                            identity_revalidated: true,
                            commands_run: cmds_run,
                            outputs: outs,
                            error: Some(format!("RecoveryRequired: {msg}")),
                            elapsed_seconds: started.elapsed().as_secs(),
                        }
                    }
                };

                if let Ok(mut guard) = out.lock() {
                    guard[idx] = Some(outcome);
                }
            });
        }
    });

    let final_outcomes: Vec<MultiTargetOutcome> = outcomes_arc
        .lock()
        .map(|mut g| g.drain(..).flatten().collect())
        .unwrap_or_default();

    let completed_count = final_outcomes
        .iter()
        .filter(|o| o.status == DeploymentJobStatus::Completed)
        .count();
    let failed_count = final_outcomes
        .iter()
        .filter(|o| o.status != DeploymentJobStatus::Completed)
        .count();
    let skipped_count = plan
        .targets
        .len()
        .saturating_sub(completed_count + failed_count);

    let used_vss_snapshot = shared_vss.is_some();
    Ok(MultiCloneExecutionReport {
        batch_id,
        mode: plan.mode,
        dry_run: false,
        max_concurrency: worker_count,
        completed_count,
        failed_count,
        skipped_count,
        used_vss_snapshot,
        outcomes: final_outcomes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{BusType, HealthStatus, MediaType, PartitionStyle};
    use portableos_storage::SimulatedStorageBackend;

    fn extra_target(
        disk_number: u32,
        bus: BusType,
        external: bool,
        removable: bool,
        capacity_gib: u64,
    ) -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number,
                device_id: format!(r"\\.\PHYSICALDRIVE{disk_number}"),
                model: format!("Test Target {disk_number}"),
                serial: Some(format!("SER-{disk_number}")),
                capacity_bytes: capacity_gib * GIB,
                bus_type: bus,
                unique_id: format!("uid-extra-{disk_number}"),
            },
            media_type: if removable {
                MediaType::Unknown
            } else {
                MediaType::Ssd
            },
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: PartitionStyle::Gpt,
            is_system_disk: false,
            is_boot_disk: false,
            is_external: external,
            is_removable: removable,
            is_read_only: false,
            partitions: vec![],
        }
    }

    #[test]
    fn blocks_cloning_onto_system_disk_or_self() {
        let disks = SimulatedStorageBackend::default_fixtures();
        let sys = &disks[0];
        // P0 Finding 1: DiskClone MUST fail closed until Gate 0.7 real clone engine lands.
        assert!(build_clone_migration_plan(&disks[1], sys, CloneMode::DiskClone).is_err());
        assert!(build_clone_migration_plan(&disks[1], &disks[2], CloneMode::DiskClone).is_err());

        let plan_sys = build_clone_migration_plan(&disks[1], sys, CloneMode::OsMigration).unwrap();
        assert!(!plan_sys.compatible);

        let plan_self = build_clone_migration_plan(sys, sys, CloneMode::OsMigration).unwrap();
        assert!(!plan_self.compatible);
    }

    #[test]
    fn migrates_live_os_to_eligible_usb_with_warning_and_typed_phrase() {
        let storage = SimulatedStorageBackend::default();
        let disks = storage.list_disks().unwrap();
        let plan =
            build_clone_migration_plan(&disks[0], &disks[2], CloneMode::OsMigration).unwrap();
        assert!(plan.compatible);
        assert!(plan.requires_external_caveat_ack);
        assert_eq!(plan.confirmation_phrase, "MIGRATE DISK 2");
        assert!(plan.diskpart_script.contains("removable-flash-safe"));
        let ext_fixed = extra_target(8, BusType::Usb, true, false, 500);
        let fixed_plan =
            build_clone_migration_plan(&disks[0], &ext_fixed, CloneMode::OsMigration).unwrap();
        assert!(fixed_plan.diskpart_script.contains("convert gpt"));
        assert!(fixed_plan
            .diskpart_script
            .contains("set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override"));

        let report = run_clone_migration_dry_run(&storage, &plan).unwrap();
        assert_eq!(report.status, DeploymentJobStatus::Completed);
        assert!(report.dry_run);
        assert_eq!(report.commands_run.len(), 3);
    }

    #[test]
    fn multi_plan_allocates_disjoint_drive_letters_across_internal_and_external_targets() {
        let disks = SimulatedStorageBackend::default_fixtures();
        let source = &disks[0];
        let targets = vec![
            extra_target(3, BusType::Sata, false, false, 500),
            extra_target(4, BusType::Usb, true, false, 500),
            extra_target(5, BusType::Nvme, false, false, 500),
        ];

        let batch = build_multi_clone_migration_plan(
            source,
            &targets,
            CloneMode::OsMigration,
            &['C', 'D', 'S'],
            3,
        )
        .expect("batch plan");

        assert!(batch.all_compatible);
        assert_eq!(batch.max_concurrency, 3);
        assert_eq!(batch.confirmation_phrase, "MIGRATE MULTI 3");
        assert!(batch.requires_external_caveat_ack);
        assert_eq!(batch.targets.len(), 3);

        let mut seen = HashSet::new();
        for (idx, tp) in batch.targets.iter().enumerate() {
            for ch in tp.allocated_letters {
                assert!(!['A', 'B', 'C', 'D', 'S'].contains(&ch));
                assert!(
                    seen.insert(ch),
                    "drive letter {ch} collided across targets at index {idx}"
                );
            }
            assert!(tp.diskpart_script.contains("convert gpt"));
            assert!(tp.diskpart_script.contains("create partition efi size=100"));
            assert!(tp
                .diskpart_script
                .contains("set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override"));
            let os_l = tp.allocated_letters[1];
            let esp_l = tp.allocated_letters[0];
            assert!(tp.commands[1].args[1] == format!(r"{os_l}:\"));
            assert!(tp.commands[2].args.contains(&format!("{esp_l}:")));
        }
    }

    #[test]
    fn multi_plan_rejects_duplicate_and_empty_targets_and_clamps_concurrency() {
        let disks = SimulatedStorageBackend::default_fixtures();
        let source = &disks[0];
        assert!(
            build_multi_clone_migration_plan(source, &[], CloneMode::OsMigration, &['C'], 2)
                .is_err()
        );

        let dup = extra_target(7, BusType::Usb, true, false, 500);
        assert!(build_multi_clone_migration_plan(
            source,
            &[dup.clone(), dup],
            CloneMode::OsMigration,
            &['C'],
            2
        )
        .is_err());

        let ok_t = extra_target(7, BusType::Usb, true, false, 500);
        assert!(
            build_multi_clone_migration_plan(source, &[ok_t], CloneMode::DiskClone, &['C'], 2)
                .is_err()
        );

        assert_eq!(normalize_batch_concurrency(0, 3), 2);
        assert_eq!(normalize_batch_concurrency(99, 6), 4);
        assert_eq!(normalize_batch_concurrency(4, 2), 2);
    }

    #[test]
    fn multi_dry_run_isolates_failed_target_while_completing_healthy_ones() {
        let mut fixtures = SimulatedStorageBackend::default_fixtures();
        let t_ok = extra_target(8, BusType::Sata, false, false, 500);
        let t_missing = extra_target(9, BusType::Usb, true, false, 500);
        let source = fixtures[0].clone();
        fixtures.push(t_ok.clone());
        let storage = SimulatedStorageBackend::with_disks(fixtures);

        let batch = build_multi_clone_migration_plan(
            &source,
            &[t_ok, t_missing],
            CloneMode::OsMigration,
            &['C'],
            2,
        )
        .unwrap();

        let events = Mutex::new(Vec::new());
        let report = run_multi_clone_migration_dry_run(&storage, &batch, |u| {
            events.lock().unwrap().push((u.disk_number, u.stage));
        });

        assert_eq!(report.completed_count, 1);
        assert_eq!(report.failed_count, 1);
        assert_eq!(report.outcomes.len(), 2);
        assert_eq!(report.outcomes[0].status, DeploymentJobStatus::Completed);
        assert_eq!(
            report.outcomes[1].status,
            DeploymentJobStatus::CancelledSafely
        );
        assert!(!events.lock().unwrap().is_empty());
    }

    #[test]
    fn real_execution_requires_exact_confirmation_phrase() {
        let storage = SimulatedStorageBackend::default();
        let disks = storage.list_disks().unwrap();
        let plan =
            build_clone_migration_plan(&disks[0], &disks[2], CloneMode::OsMigration).unwrap();
        let token = DestructiveApprovalToken {
            plan_id: plan.plan_id.clone(),
            target_unique_id: disks[2].fingerprint.unique_id.clone(),
            target_device_id: disks[2].fingerprint.device_id.clone(),
            confirmed_destructive: true,
            external_caveat_acknowledged: true,
        };
        let mut runner = DryRunCommandRunner::default();
        let err = execute_clone_migration_real(&storage, &plan, &token, "WRONG", &mut runner);
        assert!(matches!(err, Err(PortableOsError::SafetyViolation(_))));

        let ok =
            execute_clone_migration_real(&storage, &plan, &token, "MIGRATE DISK 2", &mut runner);
        assert!(ok.is_ok());
    }

    #[test]
    fn allows_distinct_disks_sharing_placeholder_unique_id_but_rejects_real_duplicate() {
        let storage = SimulatedStorageBackend::default();
        let disks = storage.list_disks().unwrap();
        let source = disks[0].clone();
        let mut d1 = disks[1].clone();
        let mut d2 = disks[2].clone();
        // Simulate budget SATA controllers reporting identical generic UniqueId.
        d1.fingerprint.unique_id = "{00000000-0000-0000-0000-000100000000}".to_string();
        d1.fingerprint.serial = Some("FXHG128S0826".to_string());
        d1.fingerprint.capacity_bytes = 128_000_000_000;
        d2.fingerprint.unique_id = "{00000000-0000-0000-0000-000100000000}".to_string();
        d2.fingerprint.serial = Some("GXG256VC29H609547".to_string());
        d2.fingerprint.capacity_bytes = 256_000_000_000;

        let ok = build_multi_clone_migration_plan(
            &source,
            &[d1.clone(), d2],
            CloneMode::OsMigration,
            &['C'],
            2,
        );
        assert!(
            ok.is_ok(),
            "distinct SATA drives sharing placeholder UniqueId must succeed"
        );

        let dup = build_multi_clone_migration_plan(
            &source,
            &[d1.clone(), d1],
            CloneMode::OsMigration,
            &['C'],
            2,
        );
        assert!(matches!(dup, Err(PortableOsError::SafetyViolation(_))));
    }

    #[test]
    fn canonical_multi_clone_json_ignores_live_source_used_bytes_drift_only() {
        let storage = SimulatedStorageBackend::default();
        let disks = storage.list_disks().unwrap();
        let mut src_a = disks[0].clone();
        let mut src_b = disks[0].clone();
        // Simulate active Windows C: writing 64 MiB between approval issuance and execution.
        let part_a = src_a
            .partitions
            .iter_mut()
            .find(|p| p.drive_letter.is_some())
            .expect("source disk has a mounted partition");
        part_a.used_bytes = 30 * 1024 * 1024 * 1024;
        let part_b = src_b
            .partitions
            .iter_mut()
            .find(|p| p.drive_letter.is_some())
            .expect("source disk has a mounted partition");
        part_b.used_bytes = 30 * 1024 * 1024 * 1024 + 64 * 1024 * 1024;
        let targets = vec![disks[1].clone(), disks[2].clone()];
        let plan_a =
            build_multi_clone_migration_plan(&src_a, &targets, CloneMode::OsMigration, &['C'], 2)
                .unwrap();
        let plan_b =
            build_multi_clone_migration_plan(&src_b, &targets, CloneMode::OsMigration, &['C'], 2)
                .unwrap();

        assert_eq!(
            canonical_multi_clone_plan_json(&plan_a).unwrap(),
            canonical_multi_clone_plan_json(&plan_b).unwrap(),
            "live C: used_bytes drift must not invalidate approved multi-clone digest"
        );

        let mut tampered = plan_b.clone();
        tampered.targets[0].target_fingerprint.serial = Some("TAMPERED".to_string());
        assert_ne!(
            canonical_multi_clone_plan_json(&plan_a).unwrap(),
            canonical_multi_clone_plan_json(&tampered).unwrap(),
            "target identity changes must still invalidate multi-clone digest"
        );

        let single_a =
            build_clone_migration_plan(&src_a, &disks[2], CloneMode::OsMigration).unwrap();
        let single_b =
            build_clone_migration_plan(&src_b, &disks[2], CloneMode::OsMigration).unwrap();
        assert_eq!(
            serde_json::to_string(&normalize_clone_plan_for_digest(&single_a)).unwrap(),
            serde_json::to_string(&normalize_clone_plan_for_digest(&single_b)).unwrap(),
            "live C: used_bytes drift must not invalidate approved single-clone digest"
        );
    }

    #[test]
    fn robocopy_plan_uses_zero_retry_and_vss_helpers_validate_strictly() {
        let storage = SimulatedStorageBackend::default();
        let disks = storage.list_disks().unwrap();
        let plan =
            build_clone_migration_plan(&disks[0], &disks[2], CloneMode::OsMigration).unwrap();
        let mut robo = plan
            .commands
            .iter()
            .find(|c| c.program.eq_ignore_ascii_case("robocopy.exe"))
            .unwrap()
            .clone();
        for required in [
            "/R:0",
            "/W:0",
            "/XJ",
            "DumpStack.log",
            "DumpStack.log.tmp",
            "Config.Msi",
            r"C:\Windows\Temp",
        ] {
            assert!(
                robo.args.iter().any(|a| a == required),
                "missing `{required}` in robocopy args: {:?}",
                robo.args
            );
        }
        assert!(!robo.args.iter().any(|a| a == "/R:1" || a == "/W:1"));

        // Strict VSS identifier validation (prevents command injection).
        assert!(validate_vss_shadow_id("{12345678-1234-5678-9abc-def011223344}").is_some());
        assert!(validate_vss_shadow_id("{1234'; calc.exe}").is_none());
        assert!(
            validate_vss_device_object(r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy12")
                .is_some()
        );
        assert!(validate_vss_device_object(
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy12 & whoami"
        )
        .is_none());

        // Source rewrite touches robocopy source AND full-path `/XD` entries (e.g. Windows\Temp).
        let orig_dst = robo.args[1].clone();
        rewrite_robocopy_source(&mut robo, r"C:\Temp\xivig-vss-test");
        assert_eq!(robo.args[0], r"C:\Temp\xivig-vss-test");
        assert_eq!(robo.args[1], orig_dst);
        assert!(
            robo.args
                .iter()
                .any(|a| a == r"C:\Temp\xivig-vss-test\Windows\Temp"),
            "expected Windows\\Temp exclusion rewritten into VSS snapshot: {:?}",
            robo.args
        );

        let mut dp = plan
            .commands
            .iter()
            .find(|c| c.program.eq_ignore_ascii_case("diskpart.exe"))
            .unwrap()
            .clone();
        let dp_orig = dp.args.clone();
        rewrite_robocopy_source(&mut dp, r"C:\Temp\xivig-vss-test");
        assert_eq!(dp.args, dp_orig);

        // VSS ownership records must authenticate with HMAC and reject forged/tampered fields.
        let key_a = [0x33u8; 32];
        let key_b = [0x44u8; 32];
        let mut rec = VssOwnershipRecord {
            operation_id: "op-1".to_string(),
            shadow_id: "{12345678-1234-5678-9abc-def011223344}".to_string(),
            source_volume: "C:".to_string(),
            device_object: r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy12".to_string(),
            mount_path: r"C:\Temp\xivig-vss-1".to_string(),
            created_unix_secs: 1_700_000_000,
            worker_instance_id: "abcd1234".to_string(),
            worker_pid: 9999,
            mac_hex: String::new(),
        };
        rec.mac_hex = compute_vss_record_mac(&key_a, &rec);
        assert!(verify_vss_record_authentic(&key_a, &rec));
        assert!(!verify_vss_record_authentic(&key_b, &rec));
        let mut forged = rec.clone();
        forged.shadow_id = "{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}".to_string();
        assert!(!verify_vss_record_authentic(&key_a, &forged));
        let mut forged_dev = rec;
        forged_dev.device_object = r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy99".to_string();
        assert!(!verify_vss_record_authentic(&key_a, &forged_dev));

        // Backup-mode robocopy /L /B hive listing parser (English + localized labels).
        let sample = "\t    New File  \t\t12345678\tW:\\Windows\\System32\\config\\SYSTEM\r\n\
                      \t    Nouveau fichier\t\t87654321\tW:\\Windows\\System32\\config\\SOFTWARE\r\n\
                      \t    Neue Datei\t\t0\tW:\\Windows\\System32\\config\\DEFAULT\r\n\
                      \t  *EXTRA File\t\t999\tW:\\Windows\\System32\\config\\SAM\r\n";
        let sizes = parse_robocopy_list_hive_sizes(sample);
        assert_eq!(sizes.get("SYSTEM"), Some(&12_345_678));
        assert_eq!(sizes.get("SOFTWARE"), Some(&87_654_321));
        assert_eq!(sizes.get("DEFAULT"), Some(&0));
        assert_eq!(sizes.get("SAM"), None);

        // Strict per-user temp exclusion validator rejects system, driver, traversal, and arbitrary paths.
        assert!(is_safe_user_temp_exclusion(
            "C:",
            r"C:\Users\Alice\AppData\Local\Temp"
        ));
        assert!(is_safe_user_temp_exclusion(
            "c:",
            r"C:\Users\defaultuser0\AppData\Local\Temp\"
        ));
        for forbidden in [
            r"C:\Windows\System32",
            r"C:\Windows\System32\drivers",
            r"C:\Program Files",
            r"C:\Program Files (x86)",
            r"C:\Users\Alice",
            r"C:\Users\Alice\..\Windows\System32",
            r"C:\Users\Alice\AppData\Local\Temp\..\Roaming",
            r"C:\Users\Alice\AppData\Local\Temp\SubDir",
            r"\\?\C:\Users\Alice\AppData\Local\Temp",
            r"\\.\C:\Users\Alice\AppData\Local\Temp",
            r"\\server\share\Users\Alice\AppData\Local\Temp",
            r"C:\CustomTemp",
            r"D:\Users\Alice\AppData\Local\Temp",
            r"C:/Users/Alice/AppData/Local/Temp",
        ] {
            assert!(
                !is_safe_user_temp_exclusion("C:", forbidden),
                "MUST reject unsafe exclusion path: {forbidden}"
            );
        }

        // Execution-time `/XD` validator accepts the planned command and rejects tampered exclusions.
        let planned_os_letter = plan.allocated_letters[1];
        assert!(validate_and_extract_planned_temp_rels(&robo, "C:", planned_os_letter).is_err()); // already rewritten to VSS mount!
        let clean_robo = plan
            .commands
            .iter()
            .find(|c| c.program.eq_ignore_ascii_case("robocopy.exe"))
            .unwrap()
            .clone();
        assert!(
            validate_and_extract_planned_temp_rels(&clean_robo, "C:", planned_os_letter).is_ok()
        );

        // Unauthorized full-path exclusion MUST be rejected.
        let mut bad_full = clean_robo.clone();
        bad_full
            .args
            .push(r"C:\Windows\System32\drivers".to_string());
        assert!(
            validate_and_extract_planned_temp_rels(&bad_full, "C:", planned_os_letter).is_err()
        );

        // Unauthorized bare directory exclusions MUST be rejected.
        for bad_bare in [
            "Windows",
            "Users",
            "Program Files",
            "System32",
            "drivers",
            "ArbitraryDir",
        ] {
            let mut tampered = clean_robo.clone();
            tampered.args.push(bad_bare.to_string());
            assert!(
                validate_and_extract_planned_temp_rels(&tampered, "C:", planned_os_letter).is_err(),
                "MUST reject unauthorized bare /XD exclusion: {bad_bare}"
            );
        }

        // Duplicate `/XD`, empty `/XD`, and altered source/dest MUST be rejected.
        let mut dup_xd = clean_robo.clone();
        dup_xd.args.push("/XD".to_string());
        dup_xd.args.push("$RECYCLE.BIN".to_string());
        assert!(validate_and_extract_planned_temp_rels(&dup_xd, "C:", planned_os_letter).is_err());

        let mut empty_xd = clean_robo.clone();
        let xd_idx = empty_xd
            .args
            .iter()
            .position(|a| a.eq_ignore_ascii_case("/XD"))
            .unwrap();
        empty_xd.args.truncate(xd_idx + 1);
        assert!(
            validate_and_extract_planned_temp_rels(&empty_xd, "C:", planned_os_letter).is_err()
        );

        let mut bad_src = clean_robo.clone();
        bad_src.args[0] = r"D:\".to_string();
        assert!(validate_and_extract_planned_temp_rels(&bad_src, "C:", planned_os_letter).is_err());

        let mut bad_dst = clean_robo;
        bad_dst.args[1] = r"Z:\".to_string();
        assert!(validate_and_extract_planned_temp_rels(&bad_dst, "C:", planned_os_letter).is_err());

        // Strict VSS SDDL security-descriptor verifier allows only non-inherited SYSTEM/Administrators
        // full-control ACEs and rejects unauthorized owners or rights.
        assert!(verify_vss_dacl_sddl_strict("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)").is_ok());
        assert!(verify_vss_dacl_sddl_strict(
            "O:SYG:SYD:PAI(A;;FA;;;S-1-5-18)(A;;0x1f01ff;;;S-1-5-32-544)"
        )
        .is_ok());
        for insecure in [
            "O:WDD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            "D:P(A;OICI;FR;;;SY)(A;OICI;FA;;;BA)",
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;BU)",
            "D:P(A;OICI;FA;;;WD)",
            "D:P(A;OICI;FA;;;AU)",
            "D:(A;OICIID;FA;;;SY)(A;OICI;FA;;;BA)",
            "D:P(A;OICI;FA;;;S-1-5-21-123456-7890-1111-1001)",
            "D:P",
        ] {
            assert!(
                verify_vss_dacl_sddl_strict(insecure).is_err(),
                "MUST reject insecure VSS ACL SDDL: {insecure}"
            );
        }

        // Full command approval binding: ANY command alteration changes canonical digest JSON.
        let base_digest = serde_json::to_string(&normalize_clone_plan_for_digest(&plan)).unwrap();
        let mut altered_plan = plan.clone();
        let idx = altered_plan
            .commands
            .iter()
            .position(|c| c.program.eq_ignore_ascii_case("robocopy.exe"))
            .unwrap();
        altered_plan.commands[idx].args.push("Users".to_string());
        let altered_digest =
            serde_json::to_string(&normalize_clone_plan_for_digest(&altered_plan)).unwrap();
        assert_ne!(base_digest, altered_digest);
    }
}
