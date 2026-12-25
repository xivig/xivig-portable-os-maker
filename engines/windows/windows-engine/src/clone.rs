//! Disk Clone & OS Migration planner and executor (Windows real & dry-run modes).
//!
//! Uses safe, alignment-aware GPT partitioning + `robocopy.exe` (NTFS mirror with system exclusions)
//! + isolated `bcdboot.exe` + WinRE registration so OS migration works cleanly even when moving
//!   from a larger drive to a smaller SSD/NVMe as long as target capacity exceeds used bytes + overhead.

use bcdboot_adapter::{build_bcdboot_args, BcdBootRequest, BootFirmware};
use portableos_errors::PortableOsError;
use portableos_executor::{
    CommandRunner, DeploymentJobStatus, DryRunCommandRunner, PlannedCommand,
};
use portableos_models::{DiskFingerprint, DiskInfo, PartitionRole};
use portableos_security::{enforce_pre_write_guard, DestructiveApprovalToken};
use portableos_storage::StorageProvider;
use serde::{Deserialize, Serialize};
use windows_recovery::{WINRE_GPT_ATTRIBUTES_HEX, WINRE_GPT_TYPE_GUID};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const OVERHEAD_BYTES: u64 = 4 * GIB; // ESP + MSR + WinRE + safety margin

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
}

/// Builds a validated `CloneMigrationPlan` without modifying any disk.
pub fn build_clone_migration_plan(
    source: &DiskInfo,
    target: &DiskInfo,
    mode: CloneMode,
) -> Result<CloneMigrationPlan, PortableOsError> {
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
            "Source is the live running OS disk. Robocopy excludes pagefile/hiberfil/swapfile; rebooting into WinPE is recommended for guaranteed VSS consistency."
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

    let total_mb = (target.fingerprint.capacity_bytes / MIB).max(4096);
    let mut diskpart_lines = vec![
        format!(
            "REM Xivig PortableOS {mode_slug} GPT Script (plan: {plan_id}, mode: {})",
            if is_external_target {
                "removable-usb-safe"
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

    if target.partition_style != portableos_models::PartitionStyle::Gpt {
        diskpart_lines.push("convert gpt".to_string());
    }

    if is_external_target {
        let os_mb = total_mb.saturating_sub(100 + 1024 + 64);
        diskpart_lines.extend([
            "create partition primary size=100".to_string(),
            "format quick fs=fat32 label=System".to_string(),
            "assign letter=S".to_string(),
            format!("create partition primary size={os_mb}"),
            "format quick fs=ntfs label=Windows".to_string(),
            "assign letter=W".to_string(),
            "create partition primary".to_string(),
            "format quick fs=ntfs label=WinRE".to_string(),
            "assign letter=R".to_string(),
        ]);
    } else {
        diskpart_lines.extend([
            "create partition efi size=100".to_string(),
            "format quick fs=fat32 label=System".to_string(),
            "assign letter=S".to_string(),
            "create partition msr size=16".to_string(),
            "create partition primary".to_string(),
            "shrink minimum=1024".to_string(),
            "format quick fs=ntfs label=Windows".to_string(),
            "assign letter=W".to_string(),
            "create partition primary".to_string(),
            "format quick fs=ntfs label=WinRE".to_string(),
            "assign letter=R".to_string(),
            format!("set id={WINRE_GPT_TYPE_GUID}"),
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
        commands.push(PlannedCommand {
            program: "robocopy.exe".to_string(),
            args: vec![
                format!("{source_os_drive}\\"),
                r"W:\".to_string(),
                "/E".to_string(),
                "/COPYALL".to_string(),
                "/DCOPY:DAT".to_string(),
                "/B".to_string(),
                "/XJ".to_string(),
                "/R:1".to_string(),
                "/W:1".to_string(),
                "/NFL".to_string(),
                "/NDL".to_string(),
                "/NP".to_string(),
                "/XF".to_string(),
                "pagefile.sys".to_string(),
                "hiberfil.sys".to_string(),
                "swapfile.sys".to_string(),
                "/XD".to_string(),
                "$RECYCLE.BIN".to_string(),
                "System Volume Information".to_string(),
            ],
            stage: "mirror-os-files".to_string(),
            destructive: true,
        });
    }

    let bcd_args = build_bcdboot_args(&BcdBootRequest {
        windows_dir: r"W:\Windows".to_string(),
        esp_volume: "S:".to_string(),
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
        compatible: errors.is_empty(),
        warnings,
        errors,
        diskpart_script,
        commands,
        requires_external_caveat_ack: is_external_target,
        confirmation_phrase,
    })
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

    let _revalidated = storage.revalidate_identity(&plan.target_fingerprint)?;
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
    })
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

    // Wrap into a minimal DeploymentPlan check to reuse `enforce_pre_write_guard`.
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
    let _revalidated = enforce_pre_write_guard(storage, &guard_plan, approval)?;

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
    })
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
    let _revalidated = enforce_pre_write_guard(storage, &guard_plan, approval)?;

    let mut outputs = Vec::new();
    let mut commands_run = Vec::new();
    for cmd in &plan.commands {
        let out = runner.execute_streaming(cmd, &mut on_progress)?;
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_storage::SimulatedStorageBackend;

    #[test]
    fn blocks_cloning_onto_system_disk_or_self() {
        let disks = SimulatedStorageBackend::default_fixtures();
        let sys = &disks[0];
        let plan_sys = build_clone_migration_plan(&disks[1], sys, CloneMode::DiskClone).unwrap();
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

        let report = run_clone_migration_dry_run(&storage, &plan).unwrap();
        assert_eq!(report.status, DeploymentJobStatus::Completed);
        assert!(report.dry_run);
        assert_eq!(report.commands_run.len(), 3);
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
}
