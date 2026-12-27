#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
//! Narrowly scoped privileged worker for Xivig PortableOS (strict 1.0 security boundary).
//!
//! Security layers (zero `unsafe`):
//! - Refuses execution unless running elevated as Administrator.
//! - Accepts ONLY `--request-id <strict-alnum-id> --key-pipe xivig-key-<id>`.
//! - Receives BOTH the ephemeral 256-bit CSPRNG HMAC key AND the complete signed request JSON
//!   strictly in memory over a single-instance, Admin/SYSTEM-only bidirectional Windows Named Pipe
//!   (`\\.\pipe\xivig-key-<id>`), and streams HMAC-signed `progress` (`xv-prog-v1`) and `result`
//!   (`xv-result-v1`) frames back over the exact same handle — ZERO IPC files on disk.
//! - Locks source WIM/ESD/SWM read-only (`FILE_SHARE_READ`) across SHA-256 verification and DISM.
//! - Verifies `xv-auth-v2` HMAC-SHA256 over `(approval_token, operation)` (60s TTL, constant-time).
//! - Independently verifies live target disk, live image edition/format, AND optional
//!   streaming `expected_sha256` immediately before DISM runs.
//! - Reconstructs canonical plan, verifies full SHA-256 digest, validates DiskPart script,
//!   and displays an elevated `TopMost` confirmation dialog with live hardware identity.
//! - Compiles out `CloneMigrate` and `PartitionOp` in the default 1.0 build.

mod protocol;

use portableos_core::{constant_time_eq, hmac_sha256_hex, sha256_str};
use portableos_errors::PortableOsError;
use portableos_planner::build_deployment_plan;
use portableos_recovery::{
    record_operation_checkpoint, record_verification_record, OperationCheckpoint,
    OperationCheckpointKind, OperationVerificationRecord,
};
use portableos_security::{
    canonical_deployment_plan_json, compute_canonical_plan_digest, compute_progress_mac_hex,
    compute_result_mac_hex, validate_safe_input_path,
};
use portableos_storage::StorageProvider;
use portableos_win_storage::{
    check_v1_target_media_policy, classify_image_provenance, compute_file_sha256,
    inspect_local_image, sample_system_telemetry, verify_sha256_match, ImageProvenanceStatus,
    WindowsReadOnlyStorageBackend,
};
use protocol::{
    WorkerJobRequest, WorkerJobResult, WorkerOperation, WorkerPipeMessage, WorkerProgressLine,
};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(all(windows, feature = "worker-native-confirm"))]
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(any(
    feature = "os-migration-real",
    feature = "experimental-destructive-tools"
))]
use windows_engine::{
    build_clone_migration_plan, build_multi_clone_migration_plan, build_os_migration_descriptor,
    canonical_multi_clone_plan_json, detect_winpe_environment,
    execute_clone_migration_real_streaming, execute_multi_clone_migration_real_streaming,
    normalize_clone_plan_for_digest, CloneMode,
};
#[cfg(feature = "partition-utility-real")]
use windows_engine::{
    build_partition_operation_plan, execute_partition_operation_streaming, validate_diskpart_script,
};
#[cfg(feature = "experimental-destructive-tools")]
use windows_engine::{build_raw_disk_clone_plan, execute_raw_disk_clone_real};
use windows_engine::{
    build_ventoy_cli_args, build_volume_label_args, collect_used_drive_letters,
    execute_windows_deployment_real_streaming, generate_gpt_diskpart_script_for_disk_with_letters,
    has_vtoy_efi_partition, init_multiboot_layout_root, parse_vol_label_output,
    validate_non_system_drive_root_against_disks, validate_windows_deploy_script_against_plan,
    verify_drive_root_belongs_to_disk, verify_ventoy_exe_pin, ActiveJobCancel,
    PrepareMultibootReport, ProgressUpdate, RealWindowsCommandRunner, VentoyInstallRequest,
    XIVIG_DATA_VOLUME_LABEL, XIVIG_EFI_VOLUME_LABEL,
};

#[cfg(all(windows, feature = "worker-native-confirm"))]
use std::os::windows::process::CommandExt;

#[cfg(all(windows, feature = "worker-native-confirm"))]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn validate_request_id(id: &str) -> Result<&str, PortableOsError> {
    if id.len() < 8
        || id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(PortableOsError::SafetyViolation(
            "Rejected invalid worker request_id".to_string(),
        ));
    }
    Ok(id)
}

fn ensure_elevated() -> Result<(), PortableOsError> {
    let t = sample_system_telemetry()?;
    if !t.is_elevated {
        return Err(PortableOsError::SafetyViolation(
            "xivig-os-worker.exe must run elevated (refusing direct unelevated invocation)"
                .to_string(),
        ));
    }
    Ok(())
}

#[cfg(all(windows, feature = "worker-native-confirm"))]
fn confirm_elevated_destructive_op(title: &str, details: &str) -> Result<(), PortableOsError> {
    let t = title.replace('\'', "''");
    let d = details.replace('\'', "''");
    let script = format!(
        r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object System.Windows.Forms.Form
$form.TopMost = $true
$res = [System.Windows.Forms.MessageBox]::Show($form, '{d}', '{t}', [System.Windows.Forms.MessageBoxButtons]::YesNo, [System.Windows.Forms.MessageBoxIcon]::Warning, [System.Windows.Forms.MessageBoxDefaultButton]::Button2)
if ($res -eq [System.Windows.Forms.DialogResult]::Yes) {{ exit 0 }} else {{ exit 1 }}
"#
    );
    let mut cmd = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let status = cmd.status().map_err(|e| {
        PortableOsError::SafetyViolation(format!("failed to show elevated confirmation: {e}"))
    })?;
    if !status.success() {
        return Err(PortableOsError::SafetyViolation(
            "Destructive operation cancelled at elevated worker confirmation dialog.".to_string(),
        ));
    }
    Ok(())
}

#[cfg(not(all(windows, feature = "worker-native-confirm")))]
fn confirm_elevated_destructive_op(_title: &str, _details: &str) -> Result<(), PortableOsError> {
    Ok(())
}

fn send_pipe_frame(pipe: &mut File, msg: &WorkerPipeMessage) {
    if let Ok(mut json) = serde_json::to_string(msg) {
        json.push('\n');
        let _ = pipe.write_all(json.as_bytes());
        let _ = pipe.flush();
    }
}

fn send_signed_progress(
    pipe: &mut File,
    key: &[u8],
    request_id: &str,
    plan_digest: &str,
    u: &ProgressUpdate,
) {
    let mac_hex = compute_progress_mac_hex(
        key,
        request_id,
        plan_digest,
        &u.stage,
        &u.program,
        u.stage_percent,
        &u.message,
    );
    send_pipe_frame(
        pipe,
        &WorkerPipeMessage::Progress(WorkerProgressLine {
            stage: u.stage.clone(),
            program: u.program.clone(),
            stage_percent: u.stage_percent,
            message: u.message.clone(),
            mac_hex,
        }),
    );
}

fn worker_checkpoints_log_path() -> std::path::PathBuf {
    let base = std::env::var_os("ProgramData")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio")
        .join("worker-operation-checkpoints.jsonl")
}

/// Authoritative worker-owned durable checkpoint writer (P1 Finding 10).
/// Survives desktop UI crashes or disconnects.
fn worker_persist_checkpoint(
    operation_id: &str,
    operation_type: &str,
    source_fp: Option<&portableos_models::DiskFingerprint>,
    target_fp: &portableos_models::DiskFingerprint,
    stage: OperationCheckpointKind,
    recovery_hint: &str,
    error_summary: Option<String>,
) -> Result<(), PortableOsError> {
    let cp = OperationCheckpoint {
        operation_id: operation_id.to_string(),
        operation_type: operation_type.to_string(),
        source_fingerprint: source_fp.cloned(),
        target_fingerprint: target_fp.clone(),
        stage,
        disk_may_be_modified: stage.disk_may_be_modified(),
        error_summary,
        recovery_hint: recovery_hint.to_string(),
        timestamp_utc: now_unix_secs().to_string(),
    };
    record_operation_checkpoint(&worker_checkpoints_log_path(), &cp)
}

fn worker_verifications_log_path() -> std::path::PathBuf {
    let base = std::env::var_os("ProgramData")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio")
        .join("worker-verification-records.jsonl")
}

/// Persists a structured post-operation verification record containing a SHA-256 digest of the
/// refreshed live disk partition inventory (P1 Finding 10). Fails closed on persistence error.
fn worker_persist_verification_record(
    operation_id: &str,
    disk: &portableos_models::DiskInfo,
    expected_plan_digest: &str,
    verified: bool,
    mismatches: Vec<String>,
) -> Result<(), PortableOsError> {
    let inv_json = serde_json::to_string(&disk.partitions)
        .map_err(|e| PortableOsError::ParseError(format!("serialize inventory digest: {e}")))?;
    let actual_inventory_digest = sha256_str(&inv_json);
    let rec = OperationVerificationRecord {
        operation_id: operation_id.to_string(),
        target_fingerprint: disk.fingerprint.clone(),
        expected_plan_digest: expected_plan_digest.to_string(),
        actual_inventory_digest,
        verified,
        mismatches,
        timestamp_utc: now_unix_secs().to_string(),
    };
    record_verification_record(&worker_verifications_log_path(), &rec)
}

fn build_signed_result(
    key: &[u8],
    request_id: String,
    plan_digest: &str,
    ok: bool,
    output_json: Option<String>,
    error: Option<String>,
) -> WorkerJobResult {
    let result_mac_hex = compute_result_mac_hex(
        key,
        &request_id,
        plan_digest,
        ok,
        output_json.as_deref(),
        error.as_deref(),
    );
    WorkerJobResult {
        request_id,
        ok,
        output_json,
        error,
        result_mac_hex,
    }
}

fn load_trusted_checksums() -> Vec<String> {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return Vec::new();
    };
    let path = std::path::PathBuf::from(base)
        .join("XivigOSStudio")
        .join("trusted-checksums.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            item.as_str()
                .or_else(|| item.get("sha256").and_then(|s| s.as_str()))
        })
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .collect()
}

fn verify_digest(expected: &str, actual: &str) -> Result<(), PortableOsError> {
    if expected.is_empty() || !portableos_core::constant_time_eq(expected, actual) {
        let e_pref = &expected[..expected.len().min(12)];
        let a_pref = &actual[..actual.len().min(12)];
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Worker-reconstructed canonical plan digest does not match approved digest (expected={e_pref}…, actual={a_pref}…)"
        )));
    }
    Ok(())
}

fn spawn_cancel_listener(request_id: &str, key: [u8; 32], cancel: std::sync::Arc<ActiveJobCancel>) {
    let pipe_path = format!(r"\\.\pipe\xivig-cancel-{request_id}");
    let expected_mac = hmac_sha256_hex(&key, format!("xv-cancel-v1|{request_id}").as_bytes());
    let _ = std::thread::Builder::new()
        .name("xv-worker-cancel".to_string())
        .spawn(move || {
            for _ in 0..20 {
                if let Ok(mut file) = OpenOptions::new().read(true).open(&pipe_path) {
                    let mut buf = [0u8; 128];
                    if let Ok(n) = file.read(&mut buf) {
                        if n > 0 {
                            let line = String::from_utf8_lossy(&buf[..n]).trim().to_string();
                            if constant_time_eq(&line, &expected_mac) {
                                cancel.cancel();
                            }
                        }
                    }
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
}

fn run_request(
    req: WorkerJobRequest,
    pipe: &mut File,
    key: &[u8],
    request_id: &str,
    plan_digest: &str,
    cancel: &ActiveJobCancel,
) -> Result<String, PortableOsError> {
    let storage = WindowsReadOnlyStorageBackend;

    match req.operation {
        WorkerOperation::WindowsDeploy {
            target_fingerprint,
            image_metadata,
            edition_index,
            source_image_path,
            expected_sha256,
            install_method,
            compact_os,
            scratch_dir,
            oobe_options,
            typed_confirmation,
        } => {
            if image_metadata.id.starts_with("img-")
                || image_metadata.sha256.eq_ignore_ascii_case("simulated")
                || image_metadata
                    .display_name
                    .to_ascii_lowercase()
                    .contains("simulated")
            {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Worker refused simulated fixture image `{}` for real deployment",
                    image_metadata.id
                )));
            }
            let _ = validate_safe_input_path(&source_image_path)?;
            if !std::path::Path::new(&source_image_path).is_file() {
                return Err(PortableOsError::InvalidInput(format!(
                    "Source image path does not exist or is not a file: `{source_image_path}`"
                )));
            }
            if let Some(ref s) = scratch_dir {
                let _ = validate_safe_input_path(s)?;
            }

            // HIGH-06: Hold a read-only share lock (`FILE_SHARE_READ` only — denies write/delete)
            // on the source image file from pre-write SHA-256 check through DISM completion so
            // no other process can modify, replace, or delete it mid-deployment.
            #[cfg(windows)]
            let _source_lock = {
                use std::os::windows::fs::OpenOptionsExt;
                const FILE_SHARE_READ: u32 = 0x0000_0001;
                OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ)
                    .open(&source_image_path)
                    .map_err(|e| {
                        PortableOsError::SafetyViolation(format!(
                            "Failed to acquire read-only lock on source image `{source_image_path}`: {e}"
                        ))
                    })?
            };

            // Re-verify expected SHA-256 and optional local trusted-checksums.json directly on the
            // live locked source image before ANY disk write!
            let trusted_checksums = load_trusted_checksums();
            let trimmed_expected = expected_sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (provenance_status, verified_actual_hash) = if trimmed_expected.is_some()
                || !trusted_checksums.is_empty()
            {
                let actual_hash = compute_file_sha256(&source_image_path)?;
                if let Some(exp_hash) = trimmed_expected {
                    verify_sha256_match(exp_hash, &actual_hash)?;
                }
                let status =
                    classify_image_provenance(&actual_hash, trimmed_expected, &trusted_checksums);
                if status == ImageProvenanceStatus::Mismatch {
                    return Err(PortableOsError::SafetyViolation(
                        "Source image SHA-256 mismatch against expected checksum".to_string(),
                    ));
                }
                (status, Some(actual_hash))
            } else {
                (ImageProvenanceStatus::UnverifiedOrigin, None)
            };

            let disk = storage.revalidate_identity(&target_fingerprint)?;

            // CRITICAL-02 (v1.0 support matrix): Conservative multi-signal media check
            // (bus type + removable flag + media type + flash/card-reader model signatures).
            check_v1_target_media_policy(&disk)?;

            let verified_image = if source_image_path.to_ascii_lowercase().ends_with(".wim")
                || source_image_path.to_ascii_lowercase().ends_with(".esd")
                || source_image_path.to_ascii_lowercase().ends_with(".swm")
            {
                let (mut live_meta, _) = inspect_local_image(&source_image_path)?;
                if live_meta.format != image_metadata.format {
                    return Err(PortableOsError::SafetyViolation(
                        "Live image format does not match approved image metadata".to_string(),
                    ));
                }
                if live_meta.os_family != image_metadata.os_family {
                    return Err(PortableOsError::SafetyViolation(
                        "Live image OS family does not match approved image metadata".to_string(),
                    ));
                }
                let live_ed = live_meta
                    .editions
                    .iter()
                    .find(|e| e.index == edition_index)
                    .ok_or_else(|| {
                        PortableOsError::InvalidInput(format!(
                            "Edition index {edition_index} does not exist in live image `{source_image_path}`"
                        ))
                    })?;
                let approved_ed = image_metadata
                    .editions
                    .iter()
                    .find(|e| e.index == edition_index)
                    .ok_or_else(|| {
                        PortableOsError::SafetyViolation(
                            "Approved image metadata is missing the selected edition index"
                                .to_string(),
                        )
                    })?;
                if live_ed.name != approved_ed.name
                    || live_ed.architecture != approved_ed.architecture
                {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Live image edition mismatch (live='{}'/{:?}, approved='{}'/{:?})",
                        live_ed.name,
                        live_ed.architecture,
                        approved_ed.name,
                        approved_ed.architecture
                    )));
                }
                // HIGH-03: Authoritatively use live_meta (editions, format, os_family, size_bytes)
                // while retaining approved container-level attributes not visible inside a standalone WIM/ESD.
                live_meta.id = image_metadata.id;
                live_meta.file_name = image_metadata.file_name;
                live_meta.display_name = image_metadata.display_name;
                live_meta.has_efi_boot_loader = image_metadata.has_efi_boot_loader;
                live_meta.has_boot_wim = image_metadata.has_boot_wim;
                live_meta.split_part_count = image_metadata.split_part_count;
                live_meta.sha256_verified = image_metadata.sha256_verified;
                live_meta.sha256 = image_metadata.sha256;
                live_meta
            } else {
                image_metadata
            };

            let plan =
                build_deployment_plan(&verified_image, edition_index, &disk, install_method)?;
            let expected_phrase = format!("ERASE DISK {}", disk.fingerprint.disk_number);
            let canonical = canonical_deployment_plan_json(&plan)?;
            let actual_digest = compute_canonical_plan_digest(
                "windows-deploy",
                &plan.plan_id,
                &disk.fingerprint,
                &expected_phrase,
                &canonical,
            );
            verify_digest(&req.expected_plan_digest, &actual_digest)?;

            let used_letters = collect_used_drive_letters(&storage);
            let (script, [esp_l, os_l, winre_l]) =
                generate_gpt_diskpart_script_for_disk_with_letters(&plan, &disk, &used_letters)?;
            validate_windows_deploy_script_against_plan(
                &script,
                &plan,
                [esp_l, os_l, winre_l],
                disk.is_removable,
            )?;

            let hash_prefix = verified_actual_hash
                .as_deref()
                .map(|h| &h[..h.len().min(16)])
                .unwrap_or("");
            let sha_status_line = match provenance_status {
                ImageProvenanceStatus::TrustedCatalogMatched => format!(
                    "TRUSTED CATALOG MATCH ({hash_prefix}…) — matched local trusted-checksums.json"
                ),
                ImageProvenanceStatus::UserChecksumMatched => format!(
                    "MATCHES SUPPLIED CHECKSUM ({hash_prefix}…) — origin NOT verified as Microsoft/trusted catalog"
                ),
                ImageProvenanceStatus::UnverifiedOrigin => {
                    "NOT CHECKED — no expected or trusted catalog checksum matched (integrity/origin unverified)"
                        .to_string()
                }
                ImageProvenanceStatus::Mismatch => {
                    return Err(PortableOsError::SafetyViolation(
                        "Source image provenance check reported mismatch".to_string(),
                    ));
                }
            };
            let details = format!(
                "Xivig OS Studio Privileged Worker\n\nERASE ALL DATA on:\n• Disk {}: {}\n• Serial: {}\n• Capacity: {:.2} GiB\n• Source: {}\n• SHA-256: {sha_status_line}\n• Edition: {}\n• Temp Drive Letters: ESP={esp_l}:, OS={os_l}:, WinRE={winre_l}:\n\nProceed with real disk write?",
                disk.fingerprint.disk_number,
                disk.fingerprint.model,
                disk.fingerprint.serial.as_deref().unwrap_or("N/A"),
                disk.fingerprint.capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                source_image_path,
                plan.edition_name
            );
            confirm_elevated_destructive_op("Confirm Real Windows Deployment", &details)?;
            worker_persist_checkpoint(
                request_id,
                "windows-deploy",
                None,
                &disk.fingerprint,
                OperationCheckpointKind::ExecutionStarted,
                "Worker confirmed target identity and began Windows deployment.",
                None,
            )?;

            let mut runner = RealWindowsCommandRunner::new(&plan.plan_id, &script)?;
            let report = execute_windows_deployment_real_streaming(
                &storage,
                &plan,
                &req.approval_token,
                &typed_confirmation,
                verified_image.format,
                &source_image_path,
                compact_os,
                scratch_dir.as_deref(),
                oobe_options.as_ref(),
                Some(cancel),
                &mut runner,
                |u| send_signed_progress(pipe, key, request_id, plan_digest, &u),
            )
            .inspect_err(|err| {
                if let Err(cp_err) = worker_persist_checkpoint(
                    request_id,
                    "windows-deploy",
                    None,
                    &disk.fingerprint,
                    OperationCheckpointKind::OperationFailed,
                    "Inspect target disk before retrying Windows deployment.",
                    Some(err.to_string()),
                ) {
                    eprintln!("worker-checkpoint-failure [windows-deploy/{request_id}]: {cp_err}");
                }
            })?;
            serde_json::to_string(&report)
                .map_err(|e| PortableOsError::ParseError(format!("serialize report: {e}")))
        }
        WorkerOperation::VentoyInstall {
            target_fingerprint,
            drive_root,
            ventoy_exe_path,
            expected_ventoy_sha256,
            fs_name,
            support_secure_boot,
            update_only,
        } => {
            let _ = validate_safe_input_path(&ventoy_exe_path)?;
            let ventoy_exe = std::path::PathBuf::from(ventoy_exe_path.trim());
            let file_name_ok = ventoy_exe
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Ventoy2Disk.exe"));
            if !file_name_ok || !ventoy_exe.is_file() {
                return Err(PortableOsError::SafetyViolation(
                    "Worker refused invalid or missing `Ventoy2Disk.exe` path.".to_string(),
                ));
            }
            let disk = storage.revalidate_identity(&target_fingerprint)?;
            if !disk.is_selectable_target() {
                return Err(PortableOsError::SafetyViolation(
                    "Host system, boot, or read-only disk is hard-blocked from multiboot preparation."
                        .to_string(),
                ));
            }
            let live_disks = storage.list_disks()?;
            let exe_path = std::env::current_exe().ok();
            let root_path = validate_non_system_drive_root_against_disks(
                &drive_root,
                &live_disks,
                exe_path.as_deref(),
            )?;
            verify_drive_root_belongs_to_disk(&disk, &root_path)?;

            send_signed_progress(
                pipe,
                key,
                request_id,
                plan_digest,
                &ProgressUpdate {
                    stage: "verify-ventoy".to_string(),
                    program: "security-guard".to_string(),
                    stage_percent: Some(12.0),
                    message: "Re-verifying Ventoy2Disk.exe SHA-256 pin inside elevated worker…"
                        .to_string(),
                },
            );
            let actual_sha = portableos_core::sha256_file_hex(&ventoy_exe)?;
            if !constant_time_eq(
                &actual_sha.to_ascii_lowercase(),
                &expected_ventoy_sha256.trim().to_ascii_lowercase(),
            ) {
                return Err(PortableOsError::SafetyViolation(
                    "Ventoy2Disk.exe changed between UI check and elevated worker execution (TOCTOU blocked)."
                        .to_string(),
                ));
            }
            // P0 Finding 3: NEVER trust an adjacent user-writable `ventoy-sha256.txt` sidecar!
            // Pin strictly to the compiled-in official Ventoy release SHA-256.
            verify_ventoy_exe_pin(&actual_sha, None)?;

            let v_req = VentoyInstallRequest {
                target_fingerprint: disk.fingerprint.clone(),
                drive_root: root_path.to_string_lossy().to_string(),
                ventoy_exe_path: ventoy_exe.to_string_lossy().to_string(),
                expected_ventoy_sha256: actual_sha.clone(),
                fs_name: fs_name.clone(),
                support_secure_boot,
                update_only,
            };
            let canonical = v_req.canonical_json()?;
            let actual_digest = compute_canonical_plan_digest(
                "ventoy-install",
                &v_req.plan_id(),
                &disk.fingerprint,
                &v_req.confirmation_phrase(),
                &canonical,
            );
            verify_digest(&req.expected_plan_digest, &actual_digest)?;

            let disk_num = disk.fingerprint.disk_number;
            let args = build_ventoy_cli_args(disk_num, &fs_name, support_secure_boot, update_only)?;
            let details = format!(
                "Xivig OS Studio Privileged Worker\n\n{} Ventoy bootloader on:\n• Disk {disk_num}: {}\n• Serial: {}\n• Capacity: {:.2} GiB\n• Filesystem: {}\n• Secure Boot: {}\n• Ventoy SHA-256: {}…\n\nProceed?",
                if update_only { "UPDATE" } else { "ERASE & INSTALL" },
                disk.fingerprint.model,
                disk.fingerprint.serial.as_deref().unwrap_or("N/A"),
                disk.fingerprint.capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                fs_name.trim().to_ascii_uppercase(),
                if support_secure_boot { "ON" } else { "OFF (/NOSB)" },
                &actual_sha[..16]
            );
            confirm_elevated_destructive_op("Confirm Ventoy Bootloader Operation", &details)?;

            send_signed_progress(
                pipe,
                key,
                request_id,
                plan_digest,
                &ProgressUpdate {
                    stage: "ventoy-install".to_string(),
                    program: "Ventoy2Disk.exe".to_string(),
                    stage_percent: Some(30.0),
                    message: format!("Running verified Ventoy2Disk.exe on Disk {disk_num}…"),
                },
            );

            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // P0 Findings 3 & 4: Stage ONLY the allowlisted official Ventoy 1.1.19 runtime
                // package files into an Admin/SYSTEM-only directory, fail closed on ANY missing
                // file, symlink/reparse point, or copy error, and SHA-256 verify EVERY staged
                // file before launching `stage_exe`!
                let stage_dir =
                    std::env::temp_dir().join(format!("xivig-ventoy-stage-{request_id}"));
                let _ = std::fs::remove_dir_all(&stage_dir);
                portableos_security::ensure_admin_only_dir(&stage_dir)?;
                let src_dir = ventoy_exe.parent().ok_or_else(|| {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    PortableOsError::SafetyViolation(
                        "Cannot determine Ventoy package directory.".to_string(),
                    )
                })?;
                for (rel, _) in windows_engine::PINNED_VENTOY_1_1_19_MANIFEST {
                    let src_path =
                        portableos_security::validate_contained_destination(src_dir, rel)
                            .inspect_err(|_| {
                                let _ = std::fs::remove_dir_all(&stage_dir);
                            })?;
                    let meta = std::fs::symlink_metadata(&src_path).map_err(|e| {
                        let _ = std::fs::remove_dir_all(&stage_dir);
                        PortableOsError::SafetyViolation(format!(
                            "Missing required Ventoy 1.1.19 file `{rel}`: {e}"
                        ))
                    })?;
                    if portableos_security::is_reparse_or_symlink(&meta) || !meta.is_file() {
                        let _ = std::fs::remove_dir_all(&stage_dir);
                        return Err(PortableOsError::SafetyViolation(format!(
                            "Refusing non-regular/reparse Ventoy asset `{rel}`."
                        )));
                    }
                    let dst_path =
                        portableos_security::validate_contained_destination(&stage_dir, rel)
                            .inspect_err(|_| {
                                let _ = std::fs::remove_dir_all(&stage_dir);
                            })?;
                    if let Some(parent) = dst_path.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| {
                            let _ = std::fs::remove_dir_all(&stage_dir);
                            PortableOsError::SafetyViolation(format!(
                                "Failed creating staged Ventoy subdir for `{rel}`: {e}"
                            ))
                        })?;
                    }
                    std::fs::copy(&src_path, &dst_path).map_err(|e| {
                        let _ = std::fs::remove_dir_all(&stage_dir);
                        PortableOsError::SafetyViolation(format!(
                            "Failed staging Ventoy asset `{rel}`: {e}"
                        ))
                    })?;
                }
                if let Err(e) = windows_engine::verify_ventoy_package_manifest(&stage_dir) {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    return Err(e);
                }
                worker_persist_checkpoint(
                    request_id,
                    "ventoy-install",
                    None,
                    &disk.fingerprint,
                    OperationCheckpointKind::VentoyBootloaderWriting,
                    "Staged Ventoy 1.1.19 verified; launching bootloader installer.",
                    None,
                )?;
                let stage_exe = stage_dir.join("Ventoy2Disk.exe");
                let mut cmd = std::process::Command::new(&stage_exe);
                cmd.current_dir(&stage_dir);
                let out = cmd
                    .args(&args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .creation_flags(0x0800_0000)
                    .output()
                    .map_err(|e| {
                        let _ = std::fs::remove_dir_all(&stage_dir);
                        PortableOsError::StorageReadError(format!(
                            "Failed executing staged Ventoy2Disk.exe inside worker: {e}"
                        ))
                    })?;
                let _ = std::fs::remove_dir_all(&stage_dir);
                if !out.status.success() {
                    let err = String::from_utf8_lossy(&out.stderr);
                    return Err(PortableOsError::StorageReadError(format!(
                        "Ventoy2Disk.exe failed (exit {}): {}",
                        out.status.code().unwrap_or(-1),
                        err.trim()
                    )));
                }
            }
            #[cfg(not(windows))]
            {
                let _ = args;
                return Err(PortableOsError::InvalidInput(
                    "Ventoy2Disk.exe installation is only supported on Windows.".to_string(),
                ));
            }

            send_signed_progress(
                pipe,
                key,
                request_id,
                plan_digest,
                &ProgressUpdate {
                    stage: "verify-vtoyefi".to_string(),
                    program: "storage-verifier".to_string(),
                    stage_percent: Some(72.0),
                    message: format!("Verifying `VTOYEFI` boot partition on Disk {disk_num}…"),
                },
            );

            let mut verified_post_disk = None;
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if let Ok(pd) = storage.inspect_disk(&disk.fingerprint.device_id) {
                    if pd.fingerprint.unique_id != disk.fingerprint.unique_id
                        || pd.fingerprint.serial != disk.fingerprint.serial
                        || pd.fingerprint.capacity_bytes != disk.fingerprint.capacity_bytes
                    {
                        return Err(PortableOsError::DiskIdentityMismatch(format!(
                            "Target disk identity drifted after Ventoy2Disk.exe on Disk {disk_num}."
                        )));
                    }
                    if has_vtoy_efi_partition(&pd) {
                        verified_post_disk = Some(pd);
                        break;
                    }
                }
            }
            let post_disk = verified_post_disk.ok_or_else(|| {
                PortableOsError::SafetyViolation(format!(
                    "Ventoy2Disk.exe exited cleanly, but Disk {disk_num} still has no verified 32 MB `VTOYEFI` boot partition."
                ))
            })?;

            let final_root = post_disk
                .partitions
                .iter()
                .filter(|p| {
                    let lbl = p.label.to_ascii_uppercase();
                    !lbl.contains("VTOYEFI") && !lbl.contains(XIVIG_EFI_VOLUME_LABEL)
                })
                .find_map(|p| {
                    p.drive_letter.as_deref().and_then(|s| {
                        let ch = s.trim().chars().next()?.to_ascii_uppercase();
                        if ch.is_ascii_uppercase() {
                            Some(std::path::PathBuf::from(format!(r"{ch}:\")))
                        } else {
                            None
                        }
                    })
                })
                .ok_or_else(|| {
                    PortableOsError::DiskIdentityMismatch(format!(
                        "Ventoy bootloader verified on Disk {disk_num}, but no mounted data partition letter was reported yet. Re-plug or refresh Disk Management, then click 'Init XIVIG Folders Only'."
                    ))
                })?;

            let mut label_note = String::new();
            #[cfg(windows)]
            if !update_only {
                send_signed_progress(
                    pipe,
                    key,
                    request_id,
                    plan_digest,
                    &ProgressUpdate {
                        stage: "label-volume".to_string(),
                        program: "label.exe".to_string(),
                        stage_percent: Some(82.0),
                        message: format!(
                            "Labeling data partition {} as `{XIVIG_DATA_VOLUME_LABEL}` (keeping boot partition `VTOYEFI`)…",
                            final_root.display()
                        ),
                    },
                );
                let relabel_letter = final_root
                    .to_string_lossy()
                    .chars()
                    .next()
                    .map(|c| c.to_ascii_uppercase())
                    .unwrap_or(' ');
                let label_args = build_volume_label_args(&final_root, XIVIG_DATA_VOLUME_LABEL)?;
                let mut relabeled = false;
                let system_root =
                    std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
                let label_exe = std::path::PathBuf::from(&system_root)
                    .join("System32")
                    .join("label.exe");
                let cmd_exe = std::path::PathBuf::from(&system_root)
                    .join("System32")
                    .join("cmd.exe");
                let ps_exe = std::path::PathBuf::from(&system_root)
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe");
                for attempt in 0..3 {
                    if attempt > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(450));
                    }
                    use std::os::windows::process::CommandExt;
                    const NO_WIN: u32 = 0x0800_0000;
                    let ok_label = std::process::Command::new(&label_exe)
                        .args(&label_args)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .creation_flags(NO_WIN)
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false);
                    if !ok_label {
                        let ps_script = format!(
                            "Set-Volume -DriveLetter '{relabel_letter}' -NewFileSystemLabel '{XIVIG_DATA_VOLUME_LABEL}' -ErrorAction Stop"
                        );
                        let _ = std::process::Command::new(&ps_exe)
                            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_script])
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .creation_flags(NO_WIN)
                            .status();
                    }
                    if let Ok(out) = std::process::Command::new(&cmd_exe)
                        .args(["/d", "/c", "vol", &format!("{relabel_letter}:")])
                        .stdin(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .creation_flags(NO_WIN)
                        .output()
                    {
                        let text = String::from_utf8_lossy(&out.stdout);
                        if parse_vol_label_output(&text)
                            .is_some_and(|l| l.eq_ignore_ascii_case(XIVIG_DATA_VOLUME_LABEL))
                        {
                            relabeled = true;
                            break;
                        }
                    }
                }
                if relabeled {
                    label_note = format!(", volume labeled `{XIVIG_DATA_VOLUME_LABEL}`");
                } else {
                    label_note = format!(
                        ", warning: could not verify volume label `{XIVIG_DATA_VOLUME_LABEL}`"
                    );
                }
            }
            #[cfg(not(windows))]
            let _ = &mut label_note;

            send_signed_progress(
                pipe,
                key,
                request_id,
                plan_digest,
                &ProgressUpdate {
                    stage: "init-layout".to_string(),
                    program: "multiboot-engine".to_string(),
                    stage_percent: Some(90.0),
                    message: format!("Initializing XIVIG layout on {}…", final_root.display()),
                },
            );
            let drive_status = init_multiboot_layout_root(&final_root)?;
            // P1 Findings 9 & 10: Mandatory completion checkpoint + inventory verification record!
            worker_persist_verification_record(
                request_id,
                &post_disk,
                plan_digest,
                true,
                Vec::new(),
            )
            .map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Ventoy succeeded on Disk {disk_num}, but mandatory verification record persistence failed: {e}"
                ))
            })?;
            worker_persist_checkpoint(
                request_id,
                "ventoy-install",
                None,
                &post_disk.fingerprint,
                OperationCheckpointKind::VentoyVerified,
                "Ventoy VTOYEFI and target identity verified post-op.",
                None,
            )
            .map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Ventoy succeeded on Disk {disk_num}, but mandatory final checkpoint persistence failed: {e}"
                ))
            })?;
            let summary = format!(
                "Installed & verified Ventoy bootloader (`VTOYEFI`) via privileged worker on Disk {disk_num} ({}{label_note}) — Secure Boot {}, sha256={}…, XIVIG layout ready.",
                final_root.display(),
                if support_secure_boot { "ON" } else { "OFF (/NOSB)" },
                &actual_sha[..12]
            );
            let report = PrepareMultibootReport {
                disk_number: disk_num,
                drive_root: final_root.to_string_lossy().to_string(),
                ventoy_exe_used: ventoy_exe.to_string_lossy().to_string(),
                update_only,
                secure_boot_enabled: support_secure_boot,
                filesystem: fs_name.trim().to_ascii_uppercase(),
                vtoy_efi_verified: true,
                drive_status,
                summary,
            };
            serde_json::to_string(&report)
                .map_err(|e| PortableOsError::ParseError(format!("serialize report: {e}")))
        }
        #[cfg(any(
            feature = "os-migration-real",
            feature = "experimental-destructive-tools"
        ))]
        WorkerOperation::CloneMigrate {
            source_fingerprint,
            target_fingerprint,
            mode,
            typed_confirmation,
        } => {
            if mode == CloneMode::DiskClone {
                return Err(PortableOsError::SafetyViolation(
                    "Worker rejected DiskClone: true sector/partition-aware Disk Clone (Gate 0.7) is not yet available. Use OsMigration (file-level) instead."
                        .to_string(),
                ));
            }
            let source = storage.revalidate_identity(&source_fingerprint)?;
            let target = storage.revalidate_identity(&target_fingerprint)?;
            let plan = build_clone_migration_plan(&source, &target, mode)?;
            let env = detect_winpe_environment();
            let descriptor =
                build_os_migration_descriptor(&source, &target, &plan.source_os_drive, env)?;
            // P1 Finding 6: Enforce explicit external-target caveat & live-OS acknowledgements!
            if descriptor.requires_external_caveat_ack
                && !req.approval_token.external_caveat_acknowledged
            {
                return Err(PortableOsError::SafetyViolation(
                    "External target OS migration requires explicit external-caveat acknowledgement (not Windows To Go)."
                        .to_string(),
                ));
            }
            if descriptor.requires_live_os_ack && !req.approval_token.confirmed_destructive {
                return Err(PortableOsError::SafetyViolation(
                    "Live-host OS migration requires explicit acknowledgement of best-effort consistency limits (use WinPE for offline consistency)."
                        .to_string(),
                ));
            }
            let normalized_plan = normalize_clone_plan_for_digest(&plan);
            let canonical = serde_json::to_string(&(&normalized_plan, &descriptor))
                .map_err(|e| PortableOsError::ParseError(format!("canonical clone json: {e}")))?;
            let actual_digest = compute_canonical_plan_digest(
                "clone-migrate",
                &plan.plan_id,
                &target.fingerprint,
                &plan.confirmation_phrase,
                &canonical,
            );
            verify_digest(&req.expected_plan_digest, &actual_digest)?;
            validate_diskpart_script(&plan.diskpart_script, Some(target.fingerprint.disk_number))?;

            let details = format!(
                "Xivig OS Studio Privileged Worker\n\nERASE ALL DATA on target:\n• Disk {}: {}\n• Serial: {}\n• Capacity: {:.2} GiB\n• Operation: {:?} (consistency: {})\n\nProceed with real OS migration?",
                target.fingerprint.disk_number,
                target.fingerprint.model,
                target.fingerprint.serial.as_deref().unwrap_or("N/A"),
                target.fingerprint.capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                mode,
                descriptor.environment.consistency_tier
            );
            confirm_elevated_destructive_op("Confirm Real OS Migration", &details)?;
            worker_persist_checkpoint(
                request_id,
                "os-migration",
                Some(&source.fingerprint),
                &target.fingerprint,
                OperationCheckpointKind::MigrationPartitioningStarted,
                "Worker revalidated source and target; beginning OS migration.",
                None,
            )?;

            let mut runner = RealWindowsCommandRunner::new(&plan.plan_id, &plan.diskpart_script)?;
            let report = execute_clone_migration_real_streaming(
                &storage,
                &plan,
                &req.approval_token,
                &typed_confirmation,
                &mut runner,
                |u| send_signed_progress(pipe, key, request_id, plan_digest, &u),
            )
            .inspect_err(|err| {
                if let Err(cp_err) = worker_persist_checkpoint(
                    request_id,
                    "os-migration",
                    Some(&source.fingerprint),
                    &target.fingerprint,
                    OperationCheckpointKind::OperationFailed,
                    "Target may be partially modified; inspect before retrying OS migration.",
                    Some(err.to_string()),
                ) {
                    eprintln!("worker-checkpoint-failure [os-migration/{request_id}]: {cp_err}");
                }
            })?;
            worker_persist_checkpoint(
                request_id,
                "os-migration",
                Some(&source.fingerprint),
                &target.fingerprint,
                OperationCheckpointKind::MigrationVerified,
                "OS migration completed inside worker.",
                None,
            )
            .map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "OS migration finished, but mandatory final checkpoint persistence failed: {e}"
                ))
            })?;
            serde_json::to_string(&report)
                .map_err(|e| PortableOsError::ParseError(format!("serialize report: {e}")))
        }
        #[cfg(any(
            feature = "os-migration-real",
            feature = "experimental-destructive-tools"
        ))]
        WorkerOperation::MultiCloneMigrate {
            source_fingerprint,
            target_fingerprints,
            mode,
            max_concurrency,
            typed_confirmation,
        } => {
            if mode == CloneMode::DiskClone {
                return Err(PortableOsError::SafetyViolation(
                    "Worker rejected multi-target DiskClone: true sector/partition-aware Disk Clone (Gate 0.7) is not yet available. Use OsMigration (file-level) instead."
                        .to_string(),
                ));
            }
            let source = storage.revalidate_identity(&source_fingerprint)?;
            let mut targets = Vec::with_capacity(target_fingerprints.len());
            for fp in &target_fingerprints {
                targets.push(storage.revalidate_identity(fp)?);
            }
            let used_letters = collect_used_drive_letters(&storage);
            let plan = build_multi_clone_migration_plan(
                &source,
                &targets,
                mode,
                &used_letters,
                max_concurrency,
            )?;
            let canonical = canonical_multi_clone_plan_json(&plan)?;
            let first_fp = plan
                .targets
                .first()
                .map(|t| &t.target_fingerprint)
                .ok_or_else(|| {
                    PortableOsError::SafetyViolation("Empty multi-clone batch".to_string())
                })?;
            let actual_digest = compute_canonical_plan_digest(
                "multi-clone-migrate",
                &plan.batch_id,
                first_fp,
                &plan.confirmation_phrase,
                &canonical,
            );
            verify_digest(&req.expected_plan_digest, &actual_digest)?;

            let mut target_lines = Vec::new();
            for tp in &plan.targets {
                target_lines.push(format!(
                    "• Disk {}: {} (Serial: {}, {:.2} GiB, letters {}:/{}:/{}:)",
                    tp.target_fingerprint.disk_number,
                    tp.target_fingerprint.model,
                    tp.target_fingerprint.serial.as_deref().unwrap_or("N/A"),
                    tp.target_fingerprint.capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                    tp.allocated_letters[0],
                    tp.allocated_letters[1],
                    tp.allocated_letters[2]
                ));
            }
            let details = format!(
                "Xivig OS Studio Privileged Worker\n\nERASE ALL DATA on {} target disk(s):\n{}\n\nOperation: {:?} (max concurrency: {})\nProceed with multi-disk real clone/migration?",
                plan.targets.len(),
                target_lines.join("\n"),
                mode,
                plan.max_concurrency
            );
            confirm_elevated_destructive_op("Confirm Multi-Disk Real Clone / Migration", &details)?;

            let pipe_lock = std::sync::Mutex::new(&mut *pipe);
            let report = execute_multi_clone_migration_real_streaming(
                &storage,
                &plan,
                &req.approval_token,
                &typed_confirmation,
                Some(cancel),
                |u| {
                    let wrapped = ProgressUpdate {
                        stage: format!("{}|{}|{}", u.disk_number, u.plan_id, u.stage),
                        program: u.program,
                        stage_percent: u.stage_percent,
                        message: u.message,
                    };
                    if let Ok(mut guard) = pipe_lock.lock() {
                        send_signed_progress(*guard, key, request_id, plan_digest, &wrapped);
                    }
                },
            )?;
            serde_json::to_string(&report)
                .map_err(|e| PortableOsError::ParseError(format!("serialize report: {e}")))
        }
        #[cfg(feature = "experimental-destructive-tools")]
        WorkerOperation::RawDiskClone {
            source_fingerprint,
            target_fingerprint,
            verify_readback,
            live_os_ack,
            typed_confirmation,
        } => {
            let source = storage.revalidate_identity(&source_fingerprint)?;
            let target = storage.revalidate_identity(&target_fingerprint)?;
            let env = detect_winpe_environment();
            let plan = build_raw_disk_clone_plan(&source, &target, env, verify_readback)?;
            if !plan.compatible {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Raw disk clone plan rejected by worker: {}",
                    plan.errors.join("; ")
                )));
            }
            if plan.requires_external_caveat_ack && !req.approval_token.external_caveat_acknowledged
            {
                return Err(PortableOsError::SafetyViolation(
                    "External target raw clone requires explicit external-caveat acknowledgement."
                        .to_string(),
                ));
            }
            if plan.requires_live_os_ack && !live_os_ack {
                return Err(PortableOsError::SafetyViolation(
                    "Live-host/live-OS raw disk clone requires explicit best-effort acknowledgement (use WinPE for offline snapshot consistency)."
                        .to_string(),
                ));
            }
            let canonical = serde_json::to_string(&plan).map_err(|e| {
                PortableOsError::ParseError(format!("canonical raw clone json: {e}"))
            })?;
            let actual_digest = compute_canonical_plan_digest(
                "raw-disk-clone",
                &plan.plan_id,
                &target.fingerprint,
                &plan.confirmation_phrase,
                &canonical,
            );
            verify_digest(&req.expected_plan_digest, &actual_digest)?;
            validate_diskpart_script(
                &plan.cleanup_diskpart_script,
                Some(target.fingerprint.disk_number),
            )?;

            let details = format!(
                "Xivig OS Studio Privileged Worker\n\nERASE ALL SECTORS on target:\n• Target Disk {}: {}\n• Target Serial: {}\n• Target Capacity: {:.2} GiB\n• Source Disk {}: {} ({:.2} GiB)\n• Operation: True Physical Disk Clone (raw sector-by-sector)\n• Consistency: {}\n• Read-Back SHA-256 Verify: {}\n\nProceed with raw sector-by-sector clone?",
                target.fingerprint.disk_number,
                target.fingerprint.model,
                target.fingerprint.serial.as_deref().unwrap_or("N/A"),
                target.fingerprint.capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                source.fingerprint.disk_number,
                source.fingerprint.model,
                source.fingerprint.capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                plan.environment.consistency_tier,
                if verify_readback { "YES" } else { "NO" }
            );
            confirm_elevated_destructive_op("Confirm True Physical Disk Clone", &details)?;
            worker_persist_checkpoint(
                request_id,
                "raw-disk-clone",
                Some(&source.fingerprint),
                &target.fingerprint,
                OperationCheckpointKind::RawCloneStarted,
                "Worker revalidated source and target; beginning raw sector-by-sector clone.",
                None,
            )?;

            let report = execute_raw_disk_clone_real(
                &storage,
                &plan,
                &typed_confirmation,
                req.approval_token.external_caveat_acknowledged,
                live_os_ack,
                Some(cancel),
                |u| {
                    send_signed_progress(
                        pipe,
                        key,
                        request_id,
                        plan_digest,
                        &ProgressUpdate {
                            stage: u.stage,
                            program: u.program,
                            stage_percent: Some(u.stage_percent),
                            message: u.message,
                        },
                    );
                },
            )
            .map_err(|err| {
                let mut msg = err.to_string();
                if let Err(cp_err) = worker_persist_checkpoint(
                    request_id,
                    "raw-disk-clone",
                    Some(&source.fingerprint),
                    &target.fingerprint,
                    OperationCheckpointKind::OperationFailed,
                    "RecoveryRequired: target may be partially overwritten; re-clone or wipe target before reuse.",
                    Some(msg.clone()),
                ) {
                    eprintln!("worker-checkpoint-failure [raw-disk-clone/{request_id}]: {cp_err}");
                    msg.push_str(&format!(" | checkpoint-persist-failed: {cp_err}"));
                }
                PortableOsError::SafetyViolation(msg)
            })?;
            worker_persist_checkpoint(
                request_id,
                "raw-disk-clone",
                Some(&source.fingerprint),
                &target.fingerprint,
                OperationCheckpointKind::RawCloneVerified,
                "Raw sector-by-sector disk clone completed inside worker.",
                None,
            )
            .map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Raw disk clone finished, but mandatory final checkpoint persistence failed: {e}"
                ))
            })?;
            serde_json::to_string(&report)
                .map_err(|e| PortableOsError::ParseError(format!("serialize report: {e}")))
        }
        #[cfg(feature = "partition-utility-real")]
        WorkerOperation::PartitionOp {
            target_fingerprint,
            action,
            typed_confirmation,
        } => {
            let disk = storage.revalidate_identity(&target_fingerprint)?;
            // Note: Partition Utility intentionally permits removable USB flash/SD media
            // (unlike OS Deployment), while still hard-blocking system/boot/read-only disks
            // and A:/B:/C: inside `build_partition_operation_plan`.
            let plan = build_partition_operation_plan(&disk, &action)?;
            let canonical = serde_json::to_string(&plan).map_err(|e| {
                PortableOsError::ParseError(format!("canonical partition json: {e}"))
            })?;
            let actual_digest = compute_canonical_plan_digest(
                "partition-op",
                &plan.plan_id,
                &disk.fingerprint,
                &plan.confirmation_phrase,
                &canonical,
            );
            verify_digest(&req.expected_plan_digest, &actual_digest)?;
            validate_diskpart_script(&plan.diskpart_script, Some(disk.fingerprint.disk_number))?;

            let details = format!(
                "Xivig OS Studio Privileged Worker\n\n{}\n• Disk {}: {}\n• Serial: {}\n• Capacity: {:.2} GiB\n\nProceed with real partition change?",
                plan.summary,
                disk.fingerprint.disk_number,
                disk.fingerprint.model,
                disk.fingerprint.serial.as_deref().unwrap_or("N/A"),
                disk.fingerprint.capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            );
            confirm_elevated_destructive_op("Confirm Real Partition Operation", &details)?;
            worker_persist_checkpoint(
                request_id,
                "partition-op",
                None,
                &disk.fingerprint,
                OperationCheckpointKind::PartitioningStarted,
                "Worker revalidated disk identity; executing approved DiskPart plan.",
                None,
            )?;

            let mut report = execute_partition_operation_streaming(
                &storage,
                &plan,
                false,
                Some(&req.approval_token),
                &typed_confirmation,
                Some(cancel),
                |u| send_signed_progress(pipe, key, request_id, plan_digest, &u),
            )
            .inspect_err(|err| {
                if let Err(cp_err) = worker_persist_checkpoint(
                    request_id,
                    "partition-op",
                    None,
                    &disk.fingerprint,
                    OperationCheckpointKind::OperationFailed,
                    "Inspect disk layout before retrying partition operation.",
                    Some(err.to_string()),
                ) {
                    eprintln!("worker-checkpoint-failure [partition-op/{request_id}]: {cp_err}");
                }
            })?;
            match storage.revalidate_identity(&disk.fingerprint) {
                Ok(post_disk) => {
                    let (ok, note) = windows_engine::verify_partition_operation_against_pre(
                        &disk, &post_disk, &action,
                    );
                    report.verified = ok;
                    report.verification_note = note;
                    worker_persist_verification_record(
                        request_id,
                        &post_disk,
                        plan_digest,
                        ok,
                        if ok {
                            Vec::new()
                        } else {
                            vec![report.verification_note.clone()]
                        },
                    )
                    .map_err(|e| {
                        PortableOsError::StorageReadError(format!(
                            "Partition operation finished, but mandatory verification record persistence failed: {e}"
                        ))
                    })?;
                    worker_persist_checkpoint(
                        request_id,
                        "partition-op",
                        None,
                        &post_disk.fingerprint,
                        if ok {
                            OperationCheckpointKind::PartitionVerified
                        } else {
                            OperationCheckpointKind::PartitionLayoutChanged
                        },
                        if ok {
                            "Post-op partition layout matched approved plan."
                        } else {
                            "Post-op partition verification mismatch; inspect disk before proceeding."
                        },
                        if ok {
                            None
                        } else {
                            Some(report.verification_note.clone())
                        },
                    )
                    .map_err(|e| {
                        PortableOsError::StorageReadError(format!(
                            "Partition operation finished, but mandatory final checkpoint persistence failed: {e}"
                        ))
                    })?;
                }
                Err(err) => {
                    report.verified = false;
                    report.verification_note = format!(
                        "Post-operation identity revalidation failed (RecoveryRequired): {err}"
                    );
                    if let Err(cp_err) = worker_persist_checkpoint(
                        request_id,
                        "partition-op",
                        None,
                        &disk.fingerprint,
                        OperationCheckpointKind::OperationFailed,
                        "Post-op disk identity revalidation failed; manual inspection required.",
                        Some(report.verification_note.clone()),
                    ) {
                        eprintln!(
                            "worker-checkpoint-failure [partition-op-reval/{request_id}]: {cp_err}"
                        );
                        report.verification_note.push_str(&format!(
                            " (Additionally failed persisting failure checkpoint: {cp_err})"
                        ));
                    }
                    return Err(PortableOsError::DiskIdentityMismatch(
                        report.verification_note,
                    ));
                }
            }
            serde_json::to_string(&report)
                .map_err(|e| PortableOsError::ParseError(format!("serialize report: {e}")))
        }
    }
}

const MAX_PIPE_REQUEST_BYTES: usize = 1_048_576;

fn open_and_read_key_and_request(
    request_id: &str,
    pipe_name: &str,
) -> Result<(File, [u8; 32], String), PortableOsError> {
    let expected = format!("xivig-key-{request_id}");
    if pipe_name != expected {
        return Err(PortableOsError::SafetyViolation(
            "Rejected unexpected worker key pipe name".to_string(),
        ));
    }
    let pipe_path = format!(r"\\.\pipe\{pipe_name}");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_path)
        .map_err(|e| {
            PortableOsError::SafetyViolation(format!(
                "Failed to connect to protected IPC pipe `{pipe_path}`: {e}"
            ))
        })?;
    let mut key = [0u8; 32];
    file.read_exact(&mut key).map_err(|e| {
        PortableOsError::SafetyViolation(format!("Failed to read 32-byte key from pipe: {e}"))
    })?;
    let mut len_buf = [0u8; 4];
    file.read_exact(&mut len_buf).map_err(|e| {
        PortableOsError::SafetyViolation(format!("Failed to read request length from pipe: {e}"))
    })?;
    let req_len = u32::from_le_bytes(len_buf) as usize;
    if req_len == 0 || req_len > MAX_PIPE_REQUEST_BYTES {
        return Err(PortableOsError::SafetyViolation(format!(
            "Invalid pipe request length: {req_len}"
        )));
    }
    let mut req_bytes = vec![0u8; req_len];
    file.read_exact(&mut req_bytes).map_err(|e| {
        PortableOsError::SafetyViolation(format!("Failed to read request JSON from pipe: {e}"))
    })?;
    let raw = String::from_utf8(req_bytes).map_err(|e| {
        PortableOsError::ParseError(format!("Worker pipe request is not valid UTF-8: {e}"))
    })?;
    Ok((file, key, raw))
}

fn main() {
    if let Err(e) = ensure_elevated() {
        eprintln!("{e}");
        std::process::exit(5);
    }

    let args: Vec<String> = std::env::args().collect();
    if args.len() != 5 || args[1] != "--request-id" || args[3] != "--key-pipe" {
        eprintln!("Usage: xivig-os-worker.exe --request-id <alnum-id> --key-pipe xivig-key-<id>");
        std::process::exit(2);
    }

    let request_id = match validate_request_id(&args[2]) {
        Ok(id) => id.to_string(),
        Err(e) => {
            eprintln!("Rejected request id: {e}");
            std::process::exit(2);
        }
    };

    let (mut pipe, key, raw) = match open_and_read_key_and_request(&request_id, &args[4]) {
        Ok(triple) => triple,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(3);
        }
    };

    let req: WorkerJobRequest = match serde_json::from_str(&raw) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Invalid worker request JSON: {e}");
            std::process::exit(4);
        }
    };

    if req.request_id != request_id {
        eprintln!("Request ID mismatch inside payload");
        std::process::exit(4);
    }

    let canonical_body = match serde_json::to_string(&(&req.approval_token, &req.operation)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to canonicalize worker request body: {e}");
            std::process::exit(4);
        }
    };
    let actual_body_digest = sha256_str(&canonical_body);

    let expected_plan_digest = req.expected_plan_digest.clone();
    if let Err(err) = req.auth_envelope.verify(
        &key,
        &request_id,
        req.operation.kind_name(),
        &expected_plan_digest,
        &actual_body_digest,
        now_unix_secs(),
    ) {
        send_pipe_frame(
            &mut pipe,
            &WorkerPipeMessage::Result(build_signed_result(
                &key,
                request_id,
                &expected_plan_digest,
                false,
                None,
                Some(err.to_string()),
            )),
        );
        std::process::exit(4);
    }

    let worker_cancel = std::sync::Arc::new(ActiveJobCancel::default());
    spawn_cancel_listener(&request_id, key, std::sync::Arc::clone(&worker_cancel));

    match run_request(
        req,
        &mut pipe,
        &key,
        &request_id,
        &expected_plan_digest,
        &worker_cancel,
    ) {
        Ok(output_json) => {
            send_pipe_frame(
                &mut pipe,
                &WorkerPipeMessage::Result(build_signed_result(
                    &key,
                    request_id,
                    &expected_plan_digest,
                    true,
                    Some(output_json),
                    None,
                )),
            );
        }
        Err(err) => {
            send_pipe_frame(
                &mut pipe,
                &WorkerPipeMessage::Result(build_signed_result(
                    &key,
                    request_id,
                    &expected_plan_digest,
                    false,
                    None,
                    Some(err.to_string()),
                )),
            );
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{
        BusType, DiskFingerprint, DiskInfo, HealthStatus, MediaType, PartitionStyle,
    };

    fn disk(bus: BusType, media: MediaType, removable: bool, model: &str) -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number: 6,
                device_id: r"\\.\PHYSICALDRIVE6".to_string(),
                model: model.to_string(),
                serial: Some("SER123".to_string()),
                capacity_bytes: 512 * 1024 * 1024 * 1024,
                bus_type: bus,
                unique_id: "uid-6".to_string(),
            },
            media_type: media,
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: PartitionStyle::Gpt,
            is_system_disk: false,
            is_boot_disk: false,
            is_external: bus == BusType::Usb,
            is_removable: removable,
            is_read_only: false,
            partitions: vec![],
        }
    }

    #[test]
    fn conservative_media_policy_blocks_flash_and_allows_hdd_ssd() {
        assert!(check_v1_target_media_policy(&disk(
            BusType::Usb,
            MediaType::Unknown,
            true,
            "SanDisk"
        ))
        .is_err());
        // Flash drive masquerading as fixed disk (is_removable = false)
        assert!(check_v1_target_media_policy(&disk(
            BusType::Usb,
            MediaType::Ssd,
            false,
            "USB DISK 2.0"
        ))
        .is_err());
        // Unknown media with USBSTOR\ and missing/zero serial must be rejected even at large capacity.
        let mut usbstor_no_serial = disk(BusType::Usb, MediaType::Unknown, false, "Generic Bridge");
        usbstor_no_serial.fingerprint.unique_id = r"USBSTOR\DISK&VEN_GEN\1234".to_string();
        usbstor_no_serial.fingerprint.serial = Some("000000000000".to_string());
        assert!(check_v1_target_media_policy(&usbstor_no_serial).is_err());
        // Verified 256 GB USBSTOR external SSD enclosure (External hard disk media + valid serial) passes.
        let mut usbstor_ssd = disk(BusType::Usb, MediaType::Unknown, false, "Generic External");
        usbstor_ssd.fingerprint.capacity_bytes = 256_060_513_792;
        usbstor_ssd.fingerprint.serial = Some("GXG256VC29H609547".to_string());
        usbstor_ssd.fingerprint.unique_id =
            r"USBSTOR\DISK&VEN_GENERIC&PROD_EXTERNAL&REV_1.14\475847323536564332394836&0:ABC"
                .to_string();
        assert!(check_v1_target_media_policy(&usbstor_ssd).is_ok());
        // Unknown media with SMALL capacity (< 100 GiB) must be rejected.
        let mut small_unknown = disk(BusType::Usb, MediaType::Unknown, false, "Generic Bridge");
        small_unknown.fingerprint.capacity_bytes = 64 * 1024 * 1024 * 1024;
        assert!(check_v1_target_media_policy(&small_unknown).is_err());

        // Real 500 GB USB-UAS external HDD whose bridge strips MediaType to Unknown passes.
        let mut wd_uasp = disk(
            BusType::Usb,
            MediaType::Unknown,
            false,
            "WDC WD50 00LPCX-21VHAT0",
        );
        wd_uasp.fingerprint.capacity_bytes = 500_107_862_016;
        wd_uasp.fingerprint.serial = Some("235678C218CA".to_string());
        wd_uasp.fingerprint.unique_id = "3023567832183100".to_string();
        assert!(check_v1_target_media_policy(&wd_uasp).is_ok());
        // Realistic USBSTOR flash drive (fixed-reporting) must be rejected.
        let mut usbstor_flash = disk(BusType::Usb, MediaType::Ssd, false, "SanDisk Ultra Fit");
        usbstor_flash.fingerprint.unique_id =
            r"USBSTOR\DISK&VEN_SANDISK&PROD_ULTRA_FIT\1234".to_string();
        assert!(check_v1_target_media_policy(&usbstor_flash).is_err());

        // Realistic USBSTOR external SSD with valid serial + SSD media must be accepted.
        let mut usbstor_ssd = disk(
            BusType::Usb,
            MediaType::Ssd,
            false,
            "Samsung PSSD T7 Shield",
        );
        usbstor_ssd.fingerprint.unique_id =
            r"USBSTOR\DISK&VEN_SAMSUNG&PROD_PSSD_T7_SHIELD\S6P0NS0T12345".to_string();
        usbstor_ssd.fingerprint.serial = Some("S6P0NS0T12345".to_string());
        assert!(check_v1_target_media_policy(&usbstor_ssd).is_ok());

        // USBSTOR without a valid serial fails closed as ambiguous.
        let mut usbstor_no_serial = disk(BusType::Usb, MediaType::Hdd, false, "WD Elements 2621");
        usbstor_no_serial.fingerprint.unique_id =
            r"USBSTOR\DISK&VEN_WD&PROD_ELEMENTS_2621\0000".to_string();
        usbstor_no_serial.fingerprint.serial = Some("000000000000".to_string());
        assert!(check_v1_target_media_policy(&usbstor_no_serial).is_err());

        // Legitimate HDD/SSD destinations allowed
        assert!(check_v1_target_media_policy(&disk(
            BusType::Usb,
            MediaType::Ssd,
            false,
            "Samsung T7 Shield"
        ))
        .is_ok());
        assert!(check_v1_target_media_policy(&disk(
            BusType::Usb,
            MediaType::Hdd,
            false,
            "WD Elements"
        ))
        .is_ok());
        assert!(check_v1_target_media_policy(&disk(
            BusType::Nvme,
            MediaType::Ssd,
            false,
            "Samsung 990 Pro"
        ))
        .is_ok());
    }
}
