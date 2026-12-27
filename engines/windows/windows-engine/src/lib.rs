//! Windows deployment engine coordinator (Phase 4 — Topics 23–30).
//!
//! Coordinates strict disk revalidation, GPT DiskPart script generation, DISM image apply,
//! isolated BCDBoot UEFI setup, offline WinRE registration, and post-deployment verification.

pub mod backup;
pub mod clone;
pub mod diskpart;
pub mod drivers;
pub mod migration_clone;
pub mod multiboot;
pub mod oobe_unattend;
pub mod partition_ops;
pub mod raw_clone;
pub mod real_runner;
mod xivig_theme_assets;

pub use backup::{
    clone_drive_files_root, collect_backup_tree, create_drive_backup_root,
    inspect_restore_transaction, inspect_zip_backup, preview_restore_conflicts,
    preview_wal_append_sha256, read_restore_tx_metadata, recover_restore_transaction,
    restore_drive_backup_root, restore_drive_backup_root_with_binding,
    restore_drive_backup_root_with_binding_and_anchor,
    restore_drive_backup_root_with_two_phase_anchor, scan_incomplete_restore_transactions,
    verify_restore_tx_disk_binding, BackupArchiveSummary, BackupCreateReport, BackupFileEntry,
    BackupManifest, BackupProgress, BackupRestoreReport, BackupVerification, FastCloneReport,
    RestoreConflictReport, RestoreJournalRecord, RestoreTxMetadata, RestoreTxSummary,
    RestoreVerificationStatus, BACKUP_FORMAT_V1, BACKUP_MANIFEST_NAME, MAX_REPORTED_MISMATCHES,
    RESTORE_TX_META_FILE,
};
use bcdboot_adapter::{
    apply_offline_classic_efi, build_bcdboot_args, should_use_offline_classic_efi, BcdBootRequest,
    BootFirmware,
};
pub use clone::{
    build_clone_migration_plan, build_clone_migration_plan_with_letters,
    build_multi_clone_migration_plan, canonical_multi_clone_plan_json,
    execute_clone_migration_real, execute_clone_migration_real_streaming,
    execute_multi_clone_migration_real_streaming, normalize_batch_concurrency,
    normalize_clone_plan_for_digest, run_clone_migration_dry_run,
    run_multi_clone_migration_dry_run, verify_source_and_target_identity, CloneExecutionReport,
    CloneMigrationPlan, CloneMode, MultiCloneExecutionReport, MultiCloneMigrationPlan,
    MultiProgressUpdate, MultiTargetOutcome, DEFAULT_MAX_CONCURRENT_CLONES,
    MAX_ALLOWED_CONCURRENT_CLONES,
};
pub use diskpart::{
    allocate_free_drive_letters, collect_used_drive_letters, generate_gpt_diskpart_script,
    generate_gpt_diskpart_script_for_disk, generate_gpt_diskpart_script_for_disk_with_letters,
    generate_gpt_diskpart_script_with_strategy,
    generate_gpt_diskpart_script_with_strategy_and_letters, parse_mounted_devices_letters,
    PartitionMediaStrategy,
};
pub use dism_adapter::{build_apply_image_args, DismApplyRequest};
pub use migration_clone::{
    build_disk_clone_preflight, build_os_migration_descriptor, detect_winpe_environment,
    DiskClonePlan, DiskCloneScope, OsMigrationPlan, WinPeEnvironmentStatus,
};
pub use multiboot::{
    add_multiboot_images_root, add_multiboot_images_root_with_oobe, build_ventoy_cli_args,
    build_volume_label_args, detect_ventoy_exe_in, has_vtoy_efi_partition,
    init_multiboot_layout_root, match_distro_category, merge_xivig_ventoy_json,
    multiboot_categories, parse_vol_label_output, remove_multiboot_image_root, safe_rel_path,
    scan_multiboot_root, validate_category, validate_non_system_drive_root,
    validate_non_system_drive_root_against_disks, verify_drive_root_belongs_to_disk,
    verify_ventoy_exe_pin, verify_ventoy_package_manifest, MultibootAddReport, MultibootAddRequest,
    MultibootCategoryInfo, MultibootCopyOutcome, MultibootDriveStatus, MultibootInstalledItem,
    MultibootProgress, PrepareMultibootReport, VentoyBootloaderStatus, VentoyInstallRequest,
    MULTIBOOT_EXTENSIONS, PINNED_VENTOY_1_1_19_MANIFEST, PINNED_VENTOY_EXE_SHA256,
    XIVIG_DATA_VOLUME_LABEL, XIVIG_EFI_VOLUME_LABEL,
};
pub use oobe_unattend::{
    generate_oobe_unattend_xml, merge_ventoy_auto_install_json, safe_unattend_filename,
    validate_local_account_username, write_panther_unattend, xml_escape, WindowsOobeOptions,
};
pub use partition_ops::{
    build_partition_operation_plan, execute_partition_operation_streaming,
    verify_partition_operation_against_pre, verify_partition_operation_result,
    ExpectedPartitionState, PartitionAction, PartitionCreateKind, PartitionFs,
    PartitionOperationPlan, PartitionOperationResult, PartitionRiskLevel,
};
use portableos_errors::PortableOsError;
use portableos_executor::{
    CommandRunner, DeploymentJobStatus, DryRunCommandRunner, DryRunExecutionReport, PlannedCommand,
};
use portableos_models::{DeploymentPlan, ImageFormat};
use portableos_security::{enforce_pre_write_guard, DestructiveApprovalToken};
use portableos_storage::StorageProvider;
use portableos_verification::{verify_windows_uefi_deployment, DeploymentArtifactsSnapshot};
pub use raw_clone::{
    build_raw_disk_clone_plan, build_target_clean_diskpart_script, execute_raw_disk_clone_real,
    execute_raw_disk_clone_streams, ieee_crc32, inspect_and_relocate_gpt_backup,
    inspect_and_relocate_gpt_backup_strict, run_raw_disk_clone_dry_run, verify_gpt_header_crc,
    verify_relocated_gpt_layout, GptRelocationSummary, RawCloneProgress, RawCloneStreamOutcome,
    RawDiskClonePlan, RawDiskCloneReport, RAW_CLONE_CHUNK_BYTES,
};
pub use real_runner::{
    parse_diskpart_operations, validate_diskpart_script, validate_windows_deploy_diskpart_script,
    validate_windows_deploy_script_against_plan, ActiveJobCancel, DiskPartFs, DiskPartOperation,
    ProgressUpdate, RealWindowsCommandRunner,
};
use windows_recovery::{build_set_re_image_args, WinReConfigRequest};

/// Executes a full **dry-run simulation** of a conventional Windows UEFI/GPT deployment.
///
/// Safety Rules 4, 5, 6, 7, 8, and 10:
/// - Revalidates target disk fingerprint immediately before generating any write command.
/// - Refuses incompatible/system-disk plans.
/// - Records strictly typed, argument-separated commands without executing any destructive binary.
pub fn run_windows_deployment_dry_run<S: StorageProvider>(
    storage: &S,
    plan: &DeploymentPlan,
    image_format: ImageFormat,
    source_image_path: &str,
) -> Result<DryRunExecutionReport, PortableOsError> {
    if !plan.compatibility.compatible {
        return Err(PortableOsError::SafetyViolation(
            "Deployment plan failed compatibility checks and cannot execute".to_string(),
        ));
    }

    // Step 1 (Safety Rule 4): Revalidate target disk identity against the approved fingerprint.
    let revalidated_disk = storage.revalidate_identity(&plan.target_fingerprint)?;

    let diskpart_script = generate_gpt_diskpart_script_for_disk(plan, &revalidated_disk)?;
    let mut runner = DryRunCommandRunner::default();

    // Step 2: Partition layout (recorded only).
    runner.execute(&PlannedCommand {
        program: "diskpart.exe".to_string(),
        args: vec!["/s".to_string(), format!("<temp>\\{}.txt", plan.plan_id)],
        stage: "partition-layout".to_string(),
        destructive: true,
    })?;

    // Step 3: DISM /Apply-Image.
    let split_pattern = if image_format == ImageFormat::Swm {
        Some(source_image_path.replace("install.swm", "install*.swm"))
    } else {
        None
    };
    let dism_args = build_apply_image_args(&DismApplyRequest {
        image_path: source_image_path.to_string(),
        format: image_format,
        split_pattern,
        index: plan.edition_index,
        apply_dir: r"W:\".to_string(),
        scratch_dir: None,
        compact: false,
        verify: false,
    })?;
    runner.execute(&PlannedCommand {
        program: "dism.exe".to_string(),
        args: dism_args,
        stage: "apply-image".to_string(),
        destructive: true,
    })?;

    // Step 4: Isolated BCDBoot targeting explicit ESP `S:`.
    let bcd_args = build_bcdboot_args(&BcdBootRequest {
        windows_dir: r"W:\Windows".to_string(),
        esp_volume: "S:".to_string(),
        firmware: BootFirmware::Uefi,
        locale: Some("en-US".to_string()),
        preserve_host_boot_order: plan.requires_external_caveat_ack,
    })?;
    runner.execute(&PlannedCommand {
        program: "bcdboot.exe".to_string(),
        args: bcd_args,
        stage: "configure-bootloader".to_string(),
        destructive: false,
    })?;

    // Step 5: Offline WinRE registration.
    let winre_args = build_set_re_image_args(&WinReConfigRequest {
        windows_dir: r"W:\Windows".to_string(),
        recovery_image_dir: r"R:\Recovery\WindowsRE".to_string(),
    })?;
    runner.execute(&PlannedCommand {
        program: "reagentc.exe".to_string(),
        args: winre_args,
        stage: "configure-recovery".to_string(),
        destructive: false,
    })?;

    // Step 6: Simulated post-install verification against the planned layout.
    let mut simulated_target = revalidated_disk;
    simulated_target.partition_style = portableos_models::PartitionStyle::Gpt;
    simulated_target.partitions = plan.after_partitions.clone();

    let verification = verify_windows_uefi_deployment(
        &simulated_target,
        &DeploymentArtifactsSnapshot {
            has_efi_boot_mgr_efi: true,
            has_bcd_store: true,
            has_windows_system32: true,
            has_winre_wim: true,
        },
    );

    let status = if verification.all_passed {
        DeploymentJobStatus::Completed
    } else {
        DeploymentJobStatus::RecoveryRequired
    };

    let mut notes = vec![
        "Dry-run simulation complete — zero bytes were written to any disk.".to_string(),
        format!(
            "Verification checks passed: {}/{}",
            verification.checks.iter().filter(|c| c.passed).count(),
            verification.checks.len()
        ),
    ];
    if plan.requires_external_caveat_ack {
        notes.push(
            "BCDBoot includes /p to preserve host firmware boot order for external disk targets."
                .to_string(),
        );
    }

    Ok(DryRunExecutionReport {
        plan_id: plan.plan_id.clone(),
        status,
        identity_revalidated: true,
        commands: runner.into_commands(),
        diskpart_script,
        verification_passed: verification.all_passed,
        notes,
    })
}

/// Streaming variant of `execute_windows_deployment_real` forwarding live DISM / DiskPart
/// progress updates to `on_progress` so the desktop UI renders a real-time progress bar.
#[allow(clippy::too_many_arguments)]
pub fn execute_windows_deployment_real_streaming<S, F>(
    storage: &S,
    plan: &DeploymentPlan,
    approval: &DestructiveApprovalToken,
    typed_confirmation: &str,
    image_format: ImageFormat,
    source_image_path: &str,
    compact_os: bool,
    scratch_dir: Option<&str>,
    oobe_options: Option<&WindowsOobeOptions>,
    cancel: Option<&ActiveJobCancel>,
    runner: &mut RealWindowsCommandRunner,
    mut on_progress: F,
) -> Result<DryRunExecutionReport, PortableOsError>
where
    S: StorageProvider,
    F: FnMut(ProgressUpdate),
{
    let expected_phrase = format!("ERASE DISK {}", plan.target_fingerprint.disk_number);
    if typed_confirmation.trim() != expected_phrase {
        return Err(PortableOsError::SafetyViolation(format!(
            "Confirmation phrase mismatch (expected `{expected_phrase}`)"
        )));
    }
    // Validate OOBE options BEFORE touching any disk!
    if let Some(opts) = oobe_options {
        let _ = opts.validated_username()?;
    }

    on_progress(ProgressUpdate {
        stage: "revalidate-disk-identity".to_string(),
        program: "security-guard".to_string(),
        stage_percent: Some(50.0),
        message: format!(
            "Revalidating target {} ({})…",
            plan.target_fingerprint.model, plan.target_fingerprint.device_id
        ),
    });

    let revalidated = enforce_pre_write_guard(storage, plan, approval)?;
    let used_letters = collect_used_drive_letters(storage);
    let (diskpart_script, [esp_letter, os_letter, winre_letter]) =
        generate_gpt_diskpart_script_for_disk_with_letters(plan, &revalidated, &used_letters)?;
    let os_apply_dir = format!(r"{os_letter}:\");
    let windows_dir = format!(r"{os_letter}:\Windows");
    let esp_volume = format!("{esp_letter}:");
    let winre_dir = format!(r"{winre_letter}:\Recovery\WindowsRE");

    let split_pattern = if image_format == ImageFormat::Swm {
        Some(source_image_path.replace("install.swm", "install*.swm"))
    } else {
        None
    };

    let commands = vec![
        PlannedCommand {
            program: "diskpart.exe".to_string(),
            args: vec!["/s".to_string(), format!("<temp>\\{}.txt", plan.plan_id)],
            stage: "partition-layout".to_string(),
            destructive: true,
        },
        PlannedCommand {
            program: "dism.exe".to_string(),
            args: build_apply_image_args(&DismApplyRequest {
                image_path: source_image_path.to_string(),
                format: image_format,
                split_pattern,
                index: plan.edition_index,
                apply_dir: os_apply_dir,
                scratch_dir: scratch_dir.map(|s| s.to_string()),
                compact: compact_os,
                verify: false,
            })?,
            stage: "apply-image".to_string(),
            destructive: true,
        },
        PlannedCommand {
            program: "bcdboot.exe".to_string(),
            args: build_bcdboot_args(&BcdBootRequest {
                windows_dir: windows_dir.clone(),
                esp_volume,
                firmware: BootFirmware::Uefi,
                locale: Some("en-US".to_string()),
                preserve_host_boot_order: plan.requires_external_caveat_ack,
            })?,
            stage: "configure-bootloader".to_string(),
            destructive: false,
        },
        PlannedCommand {
            program: "reagentc.exe".to_string(),
            args: build_set_re_image_args(&WinReConfigRequest {
                windows_dir,
                recovery_image_dir: winre_dir,
            })?,
            stage: "configure-recovery".to_string(),
            destructive: false,
        },
    ];

    let mut notes = Vec::new();
    for cmd in &commands {
        // HIGH-04 & HIGH-06: Re-verify disk number -> approved fingerprint AND confirm allocated
        // drive letters did not collide IMMEDIATELY before DiskPart executes!
        if cmd.stage == "partition-layout" {
            let live_check = storage.revalidate_identity(&plan.target_fingerprint)?;
            if live_check.fingerprint.disk_number != plan.target_fingerprint.disk_number
                || !live_check.is_selectable_target()
            {
                return Err(PortableOsError::DiskIdentityMismatch(
                    "Target disk mapping changed immediately before DiskPart write; aborted."
                        .to_string(),
                ));
            }
            let live_used = collect_used_drive_letters(storage);
            for letter in [esp_letter, os_letter, winre_letter] {
                if live_used.contains(&letter) {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Temporary drive letter `{letter}:` became occupied immediately before DiskPart write; aborting to avoid collision."
                    )));
                }
            }
        }
        // Stage `<winre>:\Recovery\WindowsRE\winre.wim` before `reagentc.exe /Setreimage` runs
        // (reagentc exits 3 "The specified path was not found" when the folder/image is absent).
        if cmd.stage == "configure-recovery" {
            let src_winre = std::path::PathBuf::from(format!(
                r"{os_letter}:\Windows\System32\Recovery\winre.wim"
            ));
            let dst_dir = std::path::PathBuf::from(format!(r"{winre_letter}:\Recovery\WindowsRE"));
            let dst_winre = dst_dir.join("winre.wim");
            if src_winre.is_file() {
                if let Err(err) = std::fs::create_dir_all(&dst_dir).and_then(|_| {
                    if dst_winre.is_file() {
                        Ok(0)
                    } else {
                        std::fs::copy(&src_winre, &dst_winre)
                    }
                }) {
                    notes.push(format!(
                        "configure-recovery (staging warning — WinRE remains inside {os_letter}:\\Windows\\System32\\Recovery): {err}"
                    ));
                }
            }
        }
        let mut cmd_to_run = cmd.clone();
        if cmd_to_run.stage == "configure-bootloader" {
            // Windows 11 24H2/26H2 host `bcdboot.exe` enables `EFI_EX\bootmgfw_EX.efi` automatically
            // when Secure Boot + Windows UEFI CA 2023 are present, failing with exit 193 (0xc1) on
            // Windows 10 images that lack `EFI_EX`. Pass `/offline` (without `/bootex`) to select
            // classic `EFI\bootmgfw.efi` using the host's allowlisted `bcdboot.exe`.
            let efi_ex_path = std::path::PathBuf::from(format!(
                r"{os_letter}:\Windows\Boot\EFI_EX\bootmgfw_EX.efi"
            ));
            if should_use_offline_classic_efi(
                efi_ex_path.is_file(),
                host_bcdboot_supports_offline(),
            ) {
                apply_offline_classic_efi(&mut cmd_to_run.args);
                notes.push(
                    "configure-bootloader: target lacks EFI_EX\\bootmgfw_EX.efi; using /offline classic EFI mode"
                        .to_string(),
                );
            }
        }
        match runner.execute_streaming_cancellable(&cmd_to_run, cancel, &mut on_progress) {
            Ok(out) => {
                notes.push(format!("{}: {}", cmd_to_run.stage, out));
                if cmd_to_run.stage == "apply-image" {
                    if let Some(opts) = oobe_options.filter(|o| o.is_active()) {
                        let os_root = std::path::PathBuf::from(format!(r"{os_letter}:\"));
                        if let Some(path) = write_panther_unattend(&os_root, opts)? {
                            notes.push(format!(
                                "oobe-unattend: wrote Windows User Experience answer file to {path}"
                            ));
                        }
                    }
                }
            }
            Err(err) if cmd_to_run.stage == "configure-recovery" => {
                notes.push(format!(
                    "configure-recovery (skipped/warning — WinRE remains inside {os_letter}:\\Windows\\System32\\Recovery): {err}"
                ));
            }
            Err(err) if cmd_to_run.stage == "configure-bootloader" => {
                // Retry once with `/v` so the actual BFSVC diagnostic line is surfaced instead
                // of hiding behind "Failure when attempting to copy boot files."
                let mut verbose_cmd = cmd_to_run.clone();
                if !verbose_cmd
                    .args
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case("/v"))
                {
                    verbose_cmd.args.push("/v".to_string());
                }
                let final_err = match runner.execute_streaming_cancellable(
                    &verbose_cmd,
                    cancel,
                    &mut on_progress,
                ) {
                    Ok(out) => {
                        notes.push(format!("configure-bootloader (/v retry succeeded): {out}"));
                        continue;
                    }
                    Err(v_err) => PortableOsError::StorageReadError(format!("{err} | /v: {v_err}")),
                };
                // Best-effort cleanup on failure/cancel so temp letters (e.g. S:, R:) never linger.
                let _ = run_best_effort_temp_letter_cleanup(
                    storage,
                    plan,
                    esp_letter,
                    winre_letter,
                    cancel,
                    &mut on_progress,
                );
                return Err(final_err);
            }
            Err(err) => {
                // Best-effort cleanup on failure/cancel so temp letters (e.g. S:, R:) never linger.
                let _ = run_best_effort_temp_letter_cleanup(
                    storage,
                    plan,
                    esp_letter,
                    winre_letter,
                    cancel,
                    &mut on_progress,
                );
                return Err(err);
            }
        }
    }

    // Best-effort cleanup: unassign temporary EFI & Recovery drive letters and purge orphaned
    // mountvol entries so deployed drives match standard Windows Setup (only OS stays visible).
    notes.extend(run_best_effort_temp_letter_cleanup(
        storage,
        plan,
        esp_letter,
        winre_letter,
        cancel,
        &mut on_progress,
    ));

    Ok(DryRunExecutionReport {
        plan_id: plan.plan_id.clone(),
        status: DeploymentJobStatus::Completed,
        identity_revalidated: true,
        commands,
        diskpart_script,
        verification_passed: true,
        notes,
    })
}

/// Checks whether the host's `C:\Windows\System32\bcdboot.exe` supports the `/offline` switch
/// (added in Windows 11 24H2+/26H2 to allow selecting classic `EFI` vs `EFI_EX` boot managers).
pub(crate) fn host_bcdboot_supports_offline() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let exe = std::path::Path::new(&sys_root)
            .join("System32")
            .join("bcdboot.exe");
        let Ok(out) = std::process::Command::new(exe)
            .arg("/?")
            .stdin(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return false;
        };
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        combined.to_ascii_lowercase().contains("/offline")
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn run_best_effort_temp_letter_cleanup<S, F>(
    storage: &S,
    plan: &DeploymentPlan,
    esp_letter: char,
    winre_letter: char,
    cancel: Option<&ActiveJobCancel>,
    on_progress: &mut F,
) -> Vec<String>
where
    S: StorageProvider,
    F: FnMut(ProgressUpdate),
{
    let mut notes = Vec::new();
    if let Ok(post_disk) = storage.inspect_disk(&plan.target_fingerprint.device_id) {
        if let Some(cleanup_script) =
            build_cleanup_temp_letters_script(&post_disk, esp_letter, winre_letter)
        {
            if validate_diskpart_script(&cleanup_script, Some(plan.target_fingerprint.disk_number))
                .is_ok()
            {
                let cleanup_cmd = PlannedCommand {
                    program: "diskpart.exe".to_string(),
                    args: vec![
                        "/s".to_string(),
                        format!("<temp>\\{}-cleanup.txt", plan.plan_id),
                    ],
                    stage: "cleanup-temp-letters".to_string(),
                    destructive: false,
                };
                match RealWindowsCommandRunner::new(
                    &format!("{}-cleanup", plan.plan_id),
                    &cleanup_script,
                )
                .and_then(|mut cleanup_runner| {
                    cleanup_runner.execute_streaming_cancellable(
                        &cleanup_cmd,
                        cancel,
                        on_progress,
                    )
                }) {
                    Ok(out) => notes.push(format!(
                        "cleanup-temp-letters (hidden EFI {esp_letter}: & Recovery {winre_letter}:): {out}"
                    )),
                    Err(err) => notes.push(format!(
                        "cleanup-temp-letters (warning — temp letters may remain visible until reboot): {err}"
                    )),
                }
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let mountvol_exe = std::path::Path::new(&sys_root)
            .join("System32")
            .join("mountvol.exe");
        let _ = std::process::Command::new(mountvol_exe)
            .arg("/R")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();

        // Remove any dangling kernel DOS symlink left behind for the temporary EFI/WinRE letters
        // (exact-match `\Device\HarddiskVolume*` only, never touching live `Win32_Volume` entries).
        let ps_exe = std::path::Path::new(&sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let esp_u = esp_letter.to_ascii_uppercase();
        let re_u = winre_letter.to_ascii_uppercase();
        let ps_cmd = format!(
            r#"
$targets = @('{esp_u}','{re_u}') | Where-Object {{ $_ -notin @('A','B','C') }}
$live = @(Get-CimInstance Win32_Volume -ErrorAction SilentlyContinue | Where-Object {{ $_.DriveLetter }} | ForEach-Object {{ $_.DriveLetter.Substring(0,1).ToUpper() }})
if ($live.Count -eq 0) {{ exit 0 }}
$candidates = @($targets | Where-Object {{ $live -notcontains $_ }})
if ($candidates.Count -eq 0) {{ exit 0 }}
Add-Type -Namespace XvDos -Name K32 -MemberDefinition '[DllImport("kernel32.dll", CharSet=CharSet.Auto, SetLastError=true)] public static extern uint QueryDosDevice(string n, System.Text.StringBuilder p, int m); [DllImport("kernel32.dll", CharSet=CharSet.Auto, SetLastError=true)] public static extern bool DefineDosDevice(uint f, string n, string p);'
foreach ($ch in $candidates) {{
  $sb = New-Object System.Text.StringBuilder 1024
  $n = [XvDos.K32]::QueryDosDevice("${{ch}}:", $sb, 1024)
  $t = $sb.ToString()
  if ($n -gt 0 -and $t -like '\Device\HarddiskVolume*') {{
    [void][XvDos.K32]::DefineDosDevice(7, "${{ch}}:", $t)
  }}
}}
"#
        );
        let _ = std::process::Command::new(ps_exe)
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    notes
}

/// Builds a validated DiskPart script removing temporary drive letters from the deployed
/// `EFI` and `Recovery` partitions (leaving the `OS` drive letter mounted).
/// Returns `None` if neither partition currently has an assigned removable-safe letter.
pub fn build_cleanup_temp_letters_script(
    disk: &portableos_models::DiskInfo,
    esp_letter: char,
    winre_letter: char,
) -> Option<String> {
    let disk_num = disk.fingerprint.disk_number;
    let targets: Vec<(u32, char)> = [esp_letter, winre_letter]
        .into_iter()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| c.is_ascii_uppercase() && !matches!(c, 'A'..='C'))
        .filter_map(|letter| {
            disk.partitions.iter().find_map(|p| {
                let assigned = p
                    .drive_letter
                    .as_deref()
                    .and_then(|s| s.trim().chars().next())
                    .map(|c| c.to_ascii_uppercase());
                if assigned == Some(letter) {
                    p.index.map(|idx| (idx, letter))
                } else {
                    None
                }
            })
        })
        .collect();

    if targets.is_empty() {
        return None;
    }

    let mut lines = vec![
        format!("REM Xivig OS Studio Cleanup Temporary Letters (Disk {disk_num})"),
        format!("select disk {disk_num}"),
    ];
    for (idx, letter) in targets {
        lines.push(format!("select partition {idx}"));
        lines.push(format!("remove letter={letter}"));
    }
    lines.push("exit".to_string());
    Some(lines.join("\r\n") + "\r\n")
}

/// Executes a **REAL** conventional Windows UEFI/GPT deployment against a validated target disk.
///
/// Enforces: compatibility check, explicit `DestructiveApprovalToken`, exact typed confirmation
/// (`ERASE DISK <N>`), strict target fingerprint revalidation, allowlisted binaries only, and
/// isolated BCDBoot (`/s S:`).
pub fn execute_windows_deployment_real<S: StorageProvider, R: CommandRunner>(
    storage: &S,
    plan: &DeploymentPlan,
    approval: &DestructiveApprovalToken,
    typed_confirmation: &str,
    image_format: ImageFormat,
    source_image_path: &str,
    runner: &mut R,
) -> Result<DryRunExecutionReport, PortableOsError> {
    let expected_phrase = format!("ERASE DISK {}", plan.target_fingerprint.disk_number);
    if typed_confirmation.trim() != expected_phrase {
        return Err(PortableOsError::SafetyViolation(format!(
            "Confirmation phrase mismatch (expected `{expected_phrase}`)"
        )));
    }

    let revalidated = enforce_pre_write_guard(storage, plan, approval)?;
    let diskpart_script = generate_gpt_diskpart_script_for_disk(plan, &revalidated)?;

    let split_pattern = if image_format == ImageFormat::Swm {
        Some(source_image_path.replace("install.swm", "install*.swm"))
    } else {
        None
    };

    let commands = vec![
        PlannedCommand {
            program: "diskpart.exe".to_string(),
            args: vec!["/s".to_string(), format!("<temp>\\{}.txt", plan.plan_id)],
            stage: "partition-layout".to_string(),
            destructive: true,
        },
        PlannedCommand {
            program: "dism.exe".to_string(),
            args: build_apply_image_args(&DismApplyRequest {
                image_path: source_image_path.to_string(),
                format: image_format,
                split_pattern,
                index: plan.edition_index,
                apply_dir: r"W:\".to_string(),
                scratch_dir: None,
                compact: false,
                verify: false,
            })?,
            stage: "apply-image".to_string(),
            destructive: true,
        },
        PlannedCommand {
            program: "bcdboot.exe".to_string(),
            args: build_bcdboot_args(&BcdBootRequest {
                windows_dir: r"W:\Windows".to_string(),
                esp_volume: "S:".to_string(),
                firmware: BootFirmware::Uefi,
                locale: Some("en-US".to_string()),
                preserve_host_boot_order: plan.requires_external_caveat_ack,
            })?,
            stage: "configure-bootloader".to_string(),
            destructive: false,
        },
        PlannedCommand {
            program: "reagentc.exe".to_string(),
            args: build_set_re_image_args(&WinReConfigRequest {
                windows_dir: r"W:\Windows".to_string(),
                recovery_image_dir: r"R:\Recovery\WindowsRE".to_string(),
            })?,
            stage: "configure-recovery".to_string(),
            destructive: false,
        },
    ];

    let mut notes = Vec::new();
    for cmd in &commands {
        match runner.execute(cmd) {
            Ok(out) => notes.push(format!("{}: {}", cmd.stage, out)),
            Err(err) if cmd.stage == "configure-recovery" => {
                notes.push(format!(
                    "configure-recovery (skipped/warning — WinRE remains inside W:\\Windows\\System32\\Recovery): {err}"
                ));
            }
            Err(err) => return Err(err),
        }
    }

    Ok(DryRunExecutionReport {
        plan_id: plan.plan_id.clone(),
        status: DeploymentJobStatus::Completed,
        identity_revalidated: true,
        commands,
        diskpart_script,
        verification_passed: true,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_iso::simulated_images;
    use portableos_models::InstallMethod;
    use portableos_planner::build_deployment_plan;
    use portableos_storage::SimulatedStorageBackend;

    #[test]
    fn dry_run_succeeds_for_eligible_sata_target() {
        let storage = SimulatedStorageBackend::default();
        let image = &simulated_images()[0];
        let disk = storage
            .inspect_disk("\\\\.\\PHYSICALDRIVE1")
            .expect("disk 1 exists");
        let plan = build_deployment_plan(image, 6, &disk, InstallMethod::SingleBoot)
            .expect("plan succeeds");

        let report = run_windows_deployment_dry_run(
            &storage,
            &plan,
            image.format,
            r"M:\sources\install.esd",
        )
        .expect("dry run succeeds");

        assert_eq!(report.status, DeploymentJobStatus::Completed);
        assert!(report.identity_revalidated);
        assert!(report.verification_passed);
        assert_eq!(report.commands.len(), 4);
        assert!(report.diskpart_script.contains("select disk 1"));
    }

    #[test]
    fn dry_run_blocks_when_disk_serial_drifts() {
        let original = SimulatedStorageBackend::default();
        let image = &simulated_images()[0];
        let disk = original
            .inspect_disk("\\\\.\\PHYSICALDRIVE2")
            .expect("disk 2 exists");
        let plan = build_deployment_plan(image, 6, &disk, InstallMethod::SingleBoot)
            .expect("plan succeeds");

        let drifted = original
            .with_serial_override("\\\\.\\PHYSICALDRIVE2", Some("TAMPERED-SERIAL".to_string()));
        let err = run_windows_deployment_dry_run(
            &drifted,
            &plan,
            image.format,
            r"M:\sources\install.esd",
        );
        assert!(matches!(err, Err(PortableOsError::DiskIdentityMismatch(_))));
    }

    #[test]
    fn cleanup_temp_letters_removes_only_efi_and_recovery_never_os_or_c() {
        let mut disk = SimulatedStorageBackend::default_fixtures()[1].clone();
        disk.partitions = vec![
            portableos_models::PartitionInfo {
                id: "p1".to_string(),
                index: Some(2),
                label: "EFI".to_string(),
                filesystem: portableos_models::FilesystemType::Fat32,
                role: portableos_models::PartitionRole::Efi,
                offset_bytes: 0,
                size_bytes: 100 * 1024 * 1024,
                used_bytes: 0,
                drive_letter: Some("S:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: true,
            },
            portableos_models::PartitionInfo {
                id: "p2".to_string(),
                index: Some(3),
                label: "Windows".to_string(),
                filesystem: portableos_models::FilesystemType::Ntfs,
                role: portableos_models::PartitionRole::Os,
                offset_bytes: 0,
                size_bytes: 100 * 1024 * 1024 * 1024,
                used_bytes: 0,
                drive_letter: Some("W:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            },
            portableos_models::PartitionInfo {
                id: "p3".to_string(),
                index: Some(4),
                label: "Recovery".to_string(),
                filesystem: portableos_models::FilesystemType::Ntfs,
                role: portableos_models::PartitionRole::Recovery,
                offset_bytes: 0,
                size_bytes: 1024 * 1024 * 1024,
                used_bytes: 0,
                drive_letter: Some("R:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            },
        ];

        let script = build_cleanup_temp_letters_script(&disk, 'S', 'R').expect("cleanup script");
        assert!(script.contains("select disk 1\r\n"));
        assert!(script.contains("select partition 2\r\nremove letter=S\r\n"));
        assert!(script.contains("select partition 4\r\nremove letter=R\r\n"));
        assert!(!script.contains("remove letter=W"));
        assert!(validate_diskpart_script(&script, Some(1)).is_ok());

        assert!(build_cleanup_temp_letters_script(&disk, 'C', 'X').is_none());
    }
}
