use crate::events::{
    map_overall_percent, BackupProgressEvent, DeploymentProgressEvent, MultiCloneProgressEvent,
    MultibootProgressEvent, BACKUP_PROGRESS_EVENT, MULTIBOOT_PROGRESS_EVENT,
    MULTI_CLONE_PROGRESS_EVENT, PROGRESS_EVENT,
};
use crate::worker_client::{
    inspect_worker_diagnostics, run_elevated_worker_cancellable, WorkerDiagnostics,
    WorkerOperationPayload,
};
use linux_engine::{run_linux_deployment_dry_run, LinuxDistro};
use portableos_database::{
    append_job_record, load_job_records, verify_audit_chain, AuditChainStatus, JobHistoryRecord,
};
use portableos_errors::PortableOsError;
use portableos_executor::DryRunExecutionReport;
use portableos_iso::simulated_images;
use portableos_models::{
    AppInfo, BackendMode, BusType, DeploymentPlan, DiskFingerprint, DiskInfo, ImageFormat,
    ImageMetadata, InstallMethod,
};
use portableos_planner::build_deployment_plan;
use portableos_recovery::{
    diagnose_interruption, load_latest_checkpoints, record_checkpoint, record_operation_checkpoint,
    DeploymentCheckpoint, DeploymentStage, OperationCheckpoint, OperationCheckpointKind,
    RecoveryDiagnosis,
};
use portableos_security::{canonical_deployment_plan_json, ApprovalStore, IssuedApproval};
use portableos_storage::StorageProvider;
use portableos_win_storage::{
    cleanup_stale_mounts, compute_file_sha256, dismount_local_image, inspect_local_image,
    pick_local_image_file, sample_system_telemetry, verify_sha256_match, StaleMountCleanupReport,
    SystemTelemetry, WindowsReadOnlyStorageBackend,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Instant;
use tauri::Emitter;
#[cfg(feature = "partition-utility-real")]
use windows_engine::execute_partition_operation_streaming;
#[cfg(feature = "partition-utility-real")]
use windows_engine::PartitionOperationResult;
use windows_engine::{
    add_multiboot_images_root_with_oobe, build_clone_migration_plan,
    build_multi_clone_migration_plan, build_os_migration_descriptor,
    build_partition_operation_plan, build_raw_disk_clone_plan, canonical_multi_clone_plan_json,
    clone_drive_files_root, collect_used_drive_letters, create_drive_backup_root,
    detect_ventoy_exe_in, detect_winpe_environment, has_vtoy_efi_partition,
    init_multiboot_layout_root, inspect_restore_transaction, inspect_zip_backup,
    multiboot_categories, normalize_clone_plan_for_digest, preview_restore_conflicts,
    read_restore_tx_metadata, recover_restore_transaction, remove_multiboot_image_root,
    restore_drive_backup_root_with_two_phase_anchor, run_multi_clone_migration_dry_run,
    run_raw_disk_clone_dry_run, run_windows_deployment_dry_run,
    scan_incomplete_restore_transactions, scan_multiboot_root,
    validate_non_system_drive_root_against_disks, verify_drive_root_belongs_to_disk,
    verify_restore_tx_disk_binding, verify_ventoy_exe_pin, ActiveJobCancel, BackupArchiveSummary,
    BackupCreateReport, BackupRestoreReport, CloneMigrationPlan, CloneMode, FastCloneReport,
    MultiCloneExecutionReport, MultiCloneMigrationPlan, MultibootAddReport, MultibootAddRequest,
    MultibootCategoryInfo, MultibootDriveStatus, PartitionAction, PartitionOperationPlan,
    PrepareMultibootReport, RawDiskClonePlan, RawDiskCloneReport, RestoreConflictReport,
    RestoreTxMetadata, VentoyBootloaderStatus, VentoyInstallRequest, WindowsOobeOptions,
};
#[cfg(any(
    feature = "os-migration-real",
    feature = "experimental-destructive-tools"
))]
use windows_engine::{run_clone_migration_dry_run, CloneExecutionReport};

fn ensure_not_simulated_image(meta: &ImageMetadata) -> Result<(), PortableOsError> {
    if meta.id.starts_with("img-")
        || meta.sha256.eq_ignore_ascii_case("simulated")
        || meta.display_name.to_ascii_lowercase().contains("simulated")
    {
        return Err(PortableOsError::SafetyViolation(format!(
            "Simulated fixture image `{}` cannot be used for real destructive deployment. Inspect a real local ISO/WIM/ESD/SWM first.",
            meta.id
        )));
    }
    Ok(())
}

fn audit_log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio").join("jobs.jsonl")
}

fn checkpoints_log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio").join("checkpoints.jsonl")
}

fn image_catalog_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio").join("images.json")
}

fn load_local_image_catalog() -> Vec<ImageMetadata> {
    let path = image_catalog_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<ImageMetadata>>(&s).ok())
        .unwrap_or_default()
}

fn save_local_image_to_catalog(meta: &ImageMetadata) {
    let path = image_catalog_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut items = load_local_image_catalog();
    items.retain(|existing| existing.id != meta.id);
    items.insert(0, meta.clone());
    items.truncate(24);
    if let Ok(json) = serde_json::to_string_pretty(&items) {
        let _ = std::fs::write(&path, json);
    }
}

fn operation_checkpoints_log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio")
        .join("operation-checkpoints.jsonl")
}

/// P1 Findings 5 & 8: Typed, operation-specific mandatory checkpoint persistence that fails
/// closed if durable recovery state cannot be flushed before a destructive operation starts.
fn persist_operation_checkpoint_required(
    operation_id: &str,
    operation_type: &str,
    source_fp: Option<DiskFingerprint>,
    target_fp: &DiskFingerprint,
    stage: OperationCheckpointKind,
    recovery_hint: &str,
    error_summary: Option<String>,
) -> Result<(), PortableOsError> {
    let cp = OperationCheckpoint {
        operation_id: operation_id.to_string(),
        operation_type: operation_type.to_string(),
        source_fingerprint: source_fp,
        target_fingerprint: target_fp.clone(),
        stage,
        disk_may_be_modified: stage.disk_may_be_modified(),
        error_summary,
        recovery_hint: recovery_hint.to_string(),
        timestamp_utc: sample_timestamp_utc(),
    };
    record_operation_checkpoint(&operation_checkpoints_log_path(), &cp).map_err(|err| {
        PortableOsError::SafetyViolation(format!(
            "Refusing to begin `{operation_type}` (`{operation_id}`): mandatory operation checkpoint failed ({err})"
        ))
    })
}

fn persist_checkpoint(
    job_id: &str,
    plan_id: &str,
    fp: &DiskFingerprint,
    stage: DeploymentStage,
    error_summary: Option<String>,
) {
    let cp = DeploymentCheckpoint {
        job_id: job_id.to_string(),
        plan_id: plan_id.to_string(),
        target_fingerprint: fp.clone(),
        last_stage: stage,
        disk_may_be_modified: !matches!(
            stage,
            DeploymentStage::IdentityRevalidated | DeploymentStage::VerifiedComplete
        ),
        error_summary,
        timestamp_utc: sample_timestamp_utc(),
    };
    if let Err(err) = record_checkpoint(&checkpoints_log_path(), &cp) {
        tracing::error!(job_id, error = %err, "Failed to persist durable deployment checkpoint");
    }
}

fn stage_from_progress(stage: &str) -> Option<DeploymentStage> {
    match stage {
        "partition-layout" => Some(DeploymentStage::PartitionsFormatted),
        "apply-image" => Some(DeploymentStage::ImageApplied),
        "configure-bootloader" => Some(DeploymentStage::BootloaderConfigured),
        "configure-recovery" => Some(DeploymentStage::RecoveryConfigured),
        _ => None,
    }
}

fn fast_scratch_dir() -> Option<String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("XivigOSStudio").join("scratch");
    if std::fs::create_dir_all(&dir).is_ok() {
        Some(dir.to_string_lossy().to_string())
    } else {
        None
    }
}

fn log_audit_record(rec: &JobHistoryRecord) {
    if let Err(err) = append_job_record(&audit_log_path(), rec) {
        tracing::error!(job_id = %rec.job_id, error = %err, "Failed to persist tamper-evident audit record");
    }
}

fn canonical_json<T: Serialize>(value: &T) -> Result<String, PortableOsError> {
    serde_json::to_string(value)
        .map_err(|e| PortableOsError::ParseError(format!("canonical plan json failed: {e}")))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalImageInspection {
    pub metadata: ImageMetadata,
    pub source_image_path: String,
    pub mounted_iso_path: Option<String>,
}

/// Strictly structured approval request — caller NEVER supplies `expected_phrase` or `plan_id`!
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ApprovalPlanRequest {
    WindowsDeploy {
        local_image: ImageMetadata,
        edition_index: u32,
        device_id: String,
        install_method: InstallMethod,
    },
    CloneMigrate {
        source_device_id: String,
        target_device_id: String,
        mode: CloneMode,
    },
    MultiCloneMigrate {
        source_device_id: String,
        target_device_ids: Vec<String>,
        mode: CloneMode,
        max_concurrency: usize,
    },
    RawDiskClone {
        source_device_id: String,
        target_device_id: String,
        verify_readback: bool,
        live_os_ack: bool,
    },
    PartitionOp {
        device_id: String,
        action: PartitionAction,
    },
}

#[tauri::command]
pub fn get_app_info() -> AppInfo {
    tracing::debug!("IPC call: get_app_info");
    AppInfo::current(BackendMode::WindowsNative, true)
}

#[tauri::command]
pub fn is_experimental_tools_enabled() -> bool {
    cfg!(feature = "experimental-destructive-tools")
}

#[tauri::command]
pub fn is_os_migration_real_enabled() -> bool {
    cfg!(any(
        feature = "os-migration-real",
        feature = "experimental-destructive-tools"
    ))
}

#[tauri::command]
pub fn is_partition_utility_real_enabled() -> bool {
    cfg!(feature = "partition-utility-real")
}

#[tauri::command]
pub async fn get_worker_diagnostics(
    app: tauri::AppHandle,
) -> Result<WorkerDiagnostics, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || inspect_worker_diagnostics(&app))
        .await
        .map_err(|err| PortableOsError::StorageReadError(format!("worker diag task failed: {err}")))
}

#[tauri::command]
pub async fn get_system_telemetry() -> Result<SystemTelemetry, PortableOsError> {
    tauri::async_runtime::spawn_blocking(sample_system_telemetry)
        .await
        .map_err(|err| PortableOsError::StorageReadError(format!("telemetry task failed: {err}")))?
}

#[tauri::command]
pub async fn list_disks() -> Result<Vec<DiskInfo>, PortableOsError> {
    tracing::debug!("IPC call: list_disks (real read-only Windows backend)");
    tauri::async_runtime::spawn_blocking(|| WindowsReadOnlyStorageBackend.list_disks())
        .await
        .map_err(|err| PortableOsError::StorageReadError(format!("disk scan task failed: {err}")))?
}

#[tauri::command]
pub async fn inspect_disk(device_id: String) -> Result<DiskInfo, PortableOsError> {
    tracing::debug!(%device_id, "IPC call: inspect_disk (real read-only Windows backend)");
    tauri::async_runtime::spawn_blocking(move || {
        WindowsReadOnlyStorageBackend.inspect_disk(&device_id)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("disk inspect task failed: {err}")))?
}

#[tauri::command]
pub fn list_images() -> Result<Vec<ImageMetadata>, PortableOsError> {
    tracing::debug!("IPC call: list_images (persisted local images only in production)");
    #[cfg(feature = "demo-fixtures")]
    {
        let mut catalog = load_local_image_catalog();
        catalog.extend(simulated_images());
        return Ok(catalog);
    }
    #[cfg(not(feature = "demo-fixtures"))]
    {
        Ok(load_local_image_catalog())
    }
}

#[tauri::command]
pub async fn pick_iso_file() -> Result<Option<String>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(pick_local_image_file)
        .await
        .map_err(|err| {
            PortableOsError::StorageReadError(format!("file picker task failed: {err}"))
        })?
}

#[tauri::command]
pub async fn inspect_iso_file(path: String) -> Result<LocalImageInspection, PortableOsError> {
    let original = path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (metadata, source_image_path) = inspect_local_image(&path)?;
        save_local_image_to_catalog(&metadata);
        let mounted_iso_path = if original.to_ascii_lowercase().ends_with(".iso") {
            Some(original)
        } else {
            None
        };
        Ok(LocalImageInspection {
            metadata,
            source_image_path,
            mounted_iso_path,
        })
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("image inspect task failed: {err}")))?
}

#[tauri::command]
pub async fn compute_image_sha256(path: String) -> Result<String, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || compute_file_sha256(&path))
        .await
        .map_err(|err| PortableOsError::StorageReadError(format!("sha256 task failed: {err}")))?
}

#[tauri::command]
pub async fn dismount_iso(path: String) -> Result<(), PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || dismount_local_image(&path))
        .await
        .map_err(|err| PortableOsError::StorageReadError(format!("dismount task failed: {err}")))?
}

/// Safely removes stale/ghost drive letters (like leftover `S:`/`W:`/`R:` from interrupted
/// deploys or unmounted ISOs) from Explorer `MountPoints2` and runs `mountvol /R`.
#[tauri::command]
pub async fn cleanup_stale_drive_mounts() -> Result<StaleMountCleanupReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(|| {
        let storage = WindowsReadOnlyStorageBackend;
        let mut live = Vec::new();
        if let Ok(disks) = storage.list_disks() {
            for d in disks {
                for p in d.partitions {
                    if let Some(ch) = p
                        .drive_letter
                        .as_deref()
                        .and_then(|s| s.trim().chars().next())
                    {
                        live.push(ch.to_ascii_uppercase());
                    }
                }
            }
        }
        Ok(cleanup_stale_mounts(&live))
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("stale mount cleanup task failed: {err}"))
    })?
}

#[tauri::command]
pub async fn generate_deployment_plan(
    image_id: String,
    edition_index: u32,
    device_id: String,
    install_method: InstallMethod,
) -> Result<DeploymentPlan, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(feature = "demo-fixtures")]
        let image = load_local_image_catalog()
            .into_iter()
            .chain(simulated_images())
            .find(|img| img.id == image_id)
            .ok_or_else(|| PortableOsError::InvalidInput(format!("Image not found: {image_id}")))?;
        #[cfg(not(feature = "demo-fixtures"))]
        let image = load_local_image_catalog()
            .into_iter()
            .find(|img| img.id == image_id)
            .ok_or_else(|| PortableOsError::InvalidInput(format!("Image not found: {image_id}")))?;
        let disk = WindowsReadOnlyStorageBackend.inspect_disk(&device_id)?;
        build_deployment_plan(&image, edition_index, &disk, install_method)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("planner task failed: {err}")))?
}

/// Independently reconstructs the requested plan on the backend, derives the expected
/// confirmation phrase & canonical full-plan SHA-256 digest, and issues a single-use approval.
#[tauri::command]
pub async fn issue_destructive_approval(
    approvals: tauri::State<'_, ApprovalStore>,
    plan_request: ApprovalPlanRequest,
    typed_confirmation: String,
    external_caveat_ack: bool,
) -> Result<IssuedApproval, PortableOsError> {
    let store = approvals.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let storage = WindowsReadOnlyStorageBackend;
        match plan_request {
            ApprovalPlanRequest::WindowsDeploy {
                local_image,
                edition_index,
                device_id,
                install_method,
            } => {
                ensure_not_simulated_image(&local_image)?;
                let disk = storage.inspect_disk(&device_id)?;
                if !disk.is_selectable_target() {
                    return Err(PortableOsError::SafetyViolation(
                        "Target disk is protected or read-only".to_string(),
                    ));
                }
                let plan =
                    build_deployment_plan(&local_image, edition_index, &disk, install_method)?;
                let expected = format!("ERASE DISK {}", disk.fingerprint.disk_number);
                let json = canonical_deployment_plan_json(&plan)?;
                store.issue(
                    "windows-deploy",
                    &plan.plan_id,
                    &plan.target_fingerprint,
                    &expected,
                    &typed_confirmation,
                    &json,
                    plan.requires_external_caveat_ack,
                    external_caveat_ack,
                )
            }
            ApprovalPlanRequest::CloneMigrate {
                source_device_id,
                target_device_id,
                mode,
            } => {
                if mode == CloneMode::DiskClone {
                    return Err(PortableOsError::SafetyViolation(
                        "DiskClone is blocked until a true sector/partition-aware clone engine (Gate 0.7) is implemented. Use OS Migration (file-level) instead."
                            .to_string(),
                    ));
                }
                let source = storage.inspect_disk(&source_device_id)?;
                let target = storage.inspect_disk(&target_device_id)?;
                let plan = build_clone_migration_plan(&source, &target, mode)?;
                let env = detect_winpe_environment();
                let descriptor =
                    build_os_migration_descriptor(&source, &target, &plan.source_os_drive, env)?;
                let normalized_plan = normalize_clone_plan_for_digest(&plan);
                let json = canonical_json(&(&normalized_plan, &descriptor))?;
                store.issue(
                    "clone-migrate",
                    &plan.plan_id,
                    &plan.target_fingerprint,
                    &plan.confirmation_phrase,
                    &typed_confirmation,
                    &json,
                    plan.requires_external_caveat_ack,
                    external_caveat_ack,
                )
            }
            ApprovalPlanRequest::MultiCloneMigrate {
                source_device_id,
                target_device_ids,
                mode,
                max_concurrency,
            } => {
                let source = storage.inspect_disk(&source_device_id)?;
                let mut targets = Vec::with_capacity(target_device_ids.len());
                for id in &target_device_ids {
                    targets.push(storage.inspect_disk(id)?);
                }
                let used_letters = collect_used_drive_letters(&storage);
                let plan = build_multi_clone_migration_plan(
                    &source,
                    &targets,
                    mode,
                    &used_letters,
                    max_concurrency,
                )?;
                let first_fp = plan
                    .targets
                    .first()
                    .map(|t| &t.target_fingerprint)
                    .ok_or_else(|| {
                        PortableOsError::SafetyViolation("Empty multi-clone batch".to_string())
                    })?;
                let json = canonical_multi_clone_plan_json(&plan)?;
                store.issue(
                    "multi-clone-migrate",
                    &plan.batch_id,
                    first_fp,
                    &plan.confirmation_phrase,
                    &typed_confirmation,
                    &json,
                    plan.requires_external_caveat_ack,
                    external_caveat_ack,
                )
            }
            ApprovalPlanRequest::RawDiskClone {
                source_device_id,
                target_device_id,
                verify_readback,
                live_os_ack,
            } => {
                let source = storage.inspect_disk(&source_device_id)?;
                let target = storage.inspect_disk(&target_device_id)?;
                let env = detect_winpe_environment();
                let plan = build_raw_disk_clone_plan(&source, &target, env, verify_readback)?;
                if !plan.compatible {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Raw disk clone plan failed compatibility checks: {}",
                        plan.errors.join("; ")
                    )));
                }
                if plan.requires_live_os_ack && !live_os_ack {
                    return Err(PortableOsError::SafetyViolation(
                        "Live-host/live-OS raw disk clone requires explicit best-effort acknowledgement (use WinPE for offline snapshot consistency)."
                            .to_string(),
                    ));
                }
                let json = canonical_json(&plan)?;
                store.issue(
                    "raw-disk-clone",
                    &plan.plan_id,
                    &plan.target_fingerprint,
                    &plan.confirmation_phrase,
                    &typed_confirmation,
                    &json,
                    plan.requires_external_caveat_ack,
                    external_caveat_ack,
                )
            }
            ApprovalPlanRequest::PartitionOp { device_id, action } => {
                let disk = storage.inspect_disk(&device_id)?;
                let plan = build_partition_operation_plan(&disk, &action)?;
                let json = canonical_json(&plan)?;
                store.issue(
                    "partition-op",
                    &plan.plan_id,
                    &plan.target_fingerprint,
                    &plan.confirmation_phrase,
                    &typed_confirmation,
                    &json,
                    false,
                    true,
                )
            }
        }
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("approval task failed: {err}")))?
}

#[tauri::command]
pub async fn run_windows_dry_run(
    image_id: String,
    edition_index: u32,
    device_id: String,
    install_method: InstallMethod,
    local_image: Option<ImageMetadata>,
    source_image_path: Option<String>,
) -> Result<DryRunExecutionReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = WindowsReadOnlyStorageBackend;
        let image = match local_image {
            Some(img) => img,
            None => simulated_images()
                .into_iter()
                .find(|img| img.id == image_id)
                .ok_or_else(|| {
                    PortableOsError::InvalidInput(format!("Image not found: {image_id}"))
                })?,
        };
        let disk = storage.inspect_disk(&device_id)?;
        let plan = build_deployment_plan(&image, edition_index, &disk, install_method)?;

        let src = source_image_path.unwrap_or_else(|| {
            match image.format {
                ImageFormat::Wim => r"M:\sources\install.wim",
                ImageFormat::Esd => r"M:\sources\install.esd",
                ImageFormat::Swm => r"M:\sources\install.swm",
                ImageFormat::Iso => r"M:\sources\install.wim",
            }
            .to_string()
        });

        let report = run_windows_deployment_dry_run(&storage, &plan, image.format, &src)?;
        let rec = JobHistoryRecord::from_fingerprint(
            &format!("job-win-{}", plan.plan_id),
            &plan.plan_id,
            &plan.target_fingerprint,
            &plan.edition_name,
            "completed",
            true,
            &sample_timestamp_utc(),
            "Windows dry-run validated against live disk identity; zero bytes written.",
        );
        log_audit_record(&rec);
        Ok(report)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("dry-run task failed: {err}")))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_windows_real(
    app: tauri::AppHandle,
    cancel_state: tauri::State<'_, ActiveJobCancel>,
    approvals: tauri::State<'_, ApprovalStore>,
    local_image: ImageMetadata,
    source_image_path: String,
    expected_sha256: Option<String>,
    mounted_iso_path: Option<String>,
    edition_index: u32,
    device_id: String,
    install_method: InstallMethod,
    typed_confirmation: String,
    approval_id: String,
    compact_os: Option<bool>,
    oobe_options: Option<WindowsOobeOptions>,
) -> Result<DryRunExecutionReport, PortableOsError> {
    let cancel = cancel_state.inner().clone();
    let store = approvals.inner().clone();
    cancel.reset();
    tauri::async_runtime::spawn_blocking(move || {
        ensure_not_simulated_image(&local_image)?;
        if let Some(ref opts) = oobe_options {
            let _ = opts.validated_username()?;
        }
        let started = Instant::now();
        let storage = WindowsReadOnlyStorageBackend;

        // Acceptance Criterion #9: Re-hash source image immediately before any write if supplied.
        if let Some(ref exp_hash) = expected_sha256 {
            let trimmed = exp_hash.trim();
            if !trimmed.is_empty() {
                let actual_hash = compute_file_sha256(&source_image_path)?;
                verify_sha256_match(trimmed, &actual_hash)?;
            }
        }

        let disk = storage.inspect_disk(&device_id)?;
        let plan = build_deployment_plan(&local_image, edition_index, &disk, install_method)?;
        let expected_phrase = format!("ERASE DISK {}", plan.target_fingerprint.disk_number);
        let plan_json = canonical_deployment_plan_json(&plan)?;
        let (approval, plan_digest) = store.consume(
            &approval_id,
            "windows-deploy",
            &plan.plan_id,
            &plan.target_fingerprint,
            &expected_phrase,
            &plan_json,
        )?;

        let job_id = format!("job-real-{}", plan.plan_id);
        let use_compact = compact_os.unwrap_or(false);
        let scratch = fast_scratch_dir();
        let mut last_percent = 1.0_f32;
        let mut last_stage = DeploymentStage::IdentityRevalidated;
        persist_checkpoint(
            &job_id,
            &plan.plan_id,
            &plan.target_fingerprint,
            last_stage,
            None,
        );
        let _ = &cancel;

        // CRITICAL-02: Every real disk write executes STRICTLY through the scoped
        // privileged worker binary (`xivig-os-worker.exe`) — never directly in-process.
        let result = run_elevated_worker_cancellable(
            Some(&app),
            "win-deploy",
            &approval,
            &plan_digest,
            WorkerOperationPayload::WindowsDeploy {
                target_fingerprint: disk.fingerprint.clone(),
                image_metadata: local_image,
                edition_index,
                source_image_path,
                expected_sha256,
                install_method,
                compact_os: use_compact,
                scratch_dir: scratch,
                oobe_options,
                typed_confirmation,
            },
            Some(&cancel),
            |u| {
                if u.stage_percent == Some(100.0) {
                    if let Some(st) = stage_from_progress(&u.stage) {
                        last_stage = st;
                        persist_checkpoint(
                            &job_id,
                            &plan.plan_id,
                            &plan.target_fingerprint,
                            st,
                            None,
                        );
                    }
                }
                let (mapped, label) = map_overall_percent(&u.stage, u.stage_percent);
                last_percent = last_percent.max(mapped);
                let _ = app.emit(
                    PROGRESS_EVENT,
                    DeploymentProgressEvent {
                        job_id: job_id.clone(),
                        stage: u.stage,
                        stage_label: label.to_string(),
                        percent: last_percent.clamp(0.0, 99.0),
                        active_program: u.program,
                        message: u.message,
                        elapsed_seconds: started.elapsed().as_secs(),
                        done: false,
                        error: None,
                    },
                );
            },
        )
        .and_then(|json| {
            serde_json::from_str::<DryRunExecutionReport>(&json).map_err(|e| {
                PortableOsError::ParseError(format!("invalid worker report JSON: {e}"))
            })
        });

        // HIGH-03: Always dismount managed ISO after completion, cancellation, or failure.
        if let Some(iso_path) = mounted_iso_path.as_deref() {
            if let Err(err) = dismount_local_image(iso_path) {
                tracing::warn!(%iso_path, error = %err, "Failed to dismount ISO after deploy");
            }
        }

        let (status, summary) = match &result {
            Ok(_) => {
                persist_checkpoint(
                    &job_id,
                    &plan.plan_id,
                    &plan.target_fingerprint,
                    DeploymentStage::VerifiedComplete,
                    None,
                );
                let _ = app.emit(
                    PROGRESS_EVENT,
                    DeploymentProgressEvent {
                        job_id: job_id.clone(),
                        stage: "complete".to_string(),
                        stage_label: "Completed".to_string(),
                        percent: 100.0,
                        active_program: "verifier".to_string(),
                        message: "Windows deployment completed successfully!".to_string(),
                        elapsed_seconds: started.elapsed().as_secs(),
                        done: true,
                        error: None,
                    },
                );
                (
                    "completed",
                    "REAL Windows deployment executed successfully.".to_string(),
                )
            }
            Err(err) => {
                let msg = err.to_string();
                persist_checkpoint(
                    &job_id,
                    &plan.plan_id,
                    &plan.target_fingerprint,
                    last_stage,
                    Some(msg.clone()),
                );
                let _ = app.emit(
                    PROGRESS_EVENT,
                    DeploymentProgressEvent {
                        job_id: job_id.clone(),
                        stage: "failed".to_string(),
                        stage_label: "Failed".to_string(),
                        percent: last_percent,
                        active_program: "error".to_string(),
                        message: msg.clone(),
                        elapsed_seconds: started.elapsed().as_secs(),
                        done: true,
                        error: Some(msg.clone()),
                    },
                );
                ("recovery-required", msg)
            }
        };
        let rec = JobHistoryRecord::from_fingerprint(
            &job_id,
            &plan.plan_id,
            &plan.target_fingerprint,
            &plan.edition_name,
            status,
            false,
            &sample_timestamp_utc(),
            &summary,
        );
        log_audit_record(&rec);
        result
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("real deploy task failed: {err}")))?
}

#[tauri::command]
pub async fn run_linux_dry_run(
    image_id: String,
    edition_index: u32,
    device_id: String,
    install_method: InstallMethod,
) -> Result<DryRunExecutionReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = WindowsReadOnlyStorageBackend;
        #[cfg(feature = "demo-fixtures")]
        let candidates = load_local_image_catalog()
            .into_iter()
            .chain(simulated_images())
            .collect::<Vec<_>>();
        #[cfg(not(feature = "demo-fixtures"))]
        let candidates = load_local_image_catalog();
        let image = candidates
            .into_iter()
            .find(|img| img.id == image_id)
            .ok_or_else(|| PortableOsError::InvalidInput(format!("Image not found: {image_id}")))?;
        let disk = storage.inspect_disk(&device_id)?;
        let plan = build_deployment_plan(&image, edition_index, &disk, install_method)?;
        let distro = if image.id.contains("debian") {
            LinuxDistro::Debian
        } else if image.id.contains("fedora") {
            LinuxDistro::Fedora
        } else {
            LinuxDistro::Ubuntu
        };
        let report = run_linux_deployment_dry_run(&storage, &plan, distro)?;
        let rec = JobHistoryRecord::from_fingerprint(
            &format!("job-lin-{}", plan.plan_id),
            &plan.plan_id,
            &plan.target_fingerprint,
            &plan.edition_name,
            "completed",
            true,
            &sample_timestamp_utc(),
            "Linux dry-run validated against live disk identity; zero bytes written.",
        );
        log_audit_record(&rec);
        Ok(report)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("dry-run task failed: {err}")))?
}

#[tauri::command]
pub async fn plan_raw_disk_clone(
    source_device_id: String,
    target_device_id: String,
    verify_readback: bool,
) -> Result<RawDiskClonePlan, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = WindowsReadOnlyStorageBackend;
        let source = storage.inspect_disk(&source_device_id)?;
        let target = storage.inspect_disk(&target_device_id)?;
        let env = detect_winpe_environment();
        build_raw_disk_clone_plan(&source, &target, env, verify_readback)
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("raw disk clone plan task failed: {err}"))
    })?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_raw_disk_clone(
    app: tauri::AppHandle,
    cancel_state: tauri::State<'_, ActiveJobCancel>,
    approvals: tauri::State<'_, ApprovalStore>,
    source_device_id: String,
    target_device_id: String,
    verify_readback: bool,
    live_os_ack: bool,
    dry_run: bool,
    typed_confirmation: String,
    approval_id: Option<String>,
) -> Result<RawDiskCloneReport, PortableOsError> {
    let cancel = cancel_state.inner().clone();
    let store = approvals.inner().clone();
    cancel.reset();
    tauri::async_runtime::spawn_blocking(move || {
        let started = Instant::now();
        let storage = WindowsReadOnlyStorageBackend;
        let source = storage.inspect_disk(&source_device_id)?;
        let target = storage.inspect_disk(&target_device_id)?;
        let env = detect_winpe_environment();
        let plan = build_raw_disk_clone_plan(&source, &target, env, verify_readback)?;
        let job_id = format!(
            "job-{}-{}",
            if dry_run { "sim" } else { "real" },
            plan.plan_id
        );

        let report = if dry_run {
            run_raw_disk_clone_dry_run(&storage, &plan, |u| {
                let (mapped, label) = map_overall_percent(&u.stage, Some(u.stage_percent));
                let _ = app.emit(
                    PROGRESS_EVENT,
                    DeploymentProgressEvent {
                        job_id: job_id.clone(),
                        stage: u.stage,
                        stage_label: label.to_string(),
                        percent: mapped.clamp(0.0, 100.0),
                        active_program: u.program,
                        message: u.message,
                        elapsed_seconds: started.elapsed().as_secs(),
                        done: true,
                        error: None,
                    },
                );
            })?
        } else {
            #[cfg(not(feature = "experimental-destructive-tools"))]
            {
                let _ = (
                    &store,
                    &cancel,
                    &typed_confirmation,
                    &approval_id,
                    live_os_ack,
                );
                return Err(PortableOsError::SafetyViolation(
                    "Real True Physical Disk Clone execution is disabled in standard v1.0 builds. Rebuild with `-IncludeExperimentalClone` (`--features experimental-destructive-tools`) to enable."
                        .to_string(),
                ));
            }
            #[cfg(feature = "experimental-destructive-tools")]
            {
                let aid = approval_id.as_deref().ok_or_else(|| {
                    PortableOsError::SafetyViolation(
                        "Backend approval token is required for real physical disk clone"
                            .to_string(),
                    )
                })?;
                if plan.requires_live_os_ack && !live_os_ack {
                    return Err(PortableOsError::SafetyViolation(
                        "Live-host/live-OS raw disk clone requires explicit best-effort acknowledgement (use WinPE for offline snapshot consistency)."
                            .to_string(),
                    ));
                }
                if typed_confirmation.trim() != plan.confirmation_phrase {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Confirmation phrase mismatch (expected `{}`)",
                        plan.confirmation_phrase
                    )));
                }
                let plan_json = canonical_json(&plan)?;
                let (approval, plan_digest) = store.consume(
                    aid,
                    "raw-disk-clone",
                    &plan.plan_id,
                    &plan.target_fingerprint,
                    &plan.confirmation_phrase,
                    &plan_json,
                )?;
                persist_operation_checkpoint_required(
                    &job_id,
                    "raw-disk-clone",
                    Some(source.fingerprint.clone()),
                    &target.fingerprint,
                    OperationCheckpointKind::PreWriteCheckpoint,
                    "Raw disk clone approved; handing off to elevated worker.",
                    None,
                )?;
                let out_json = run_elevated_worker_cancellable(
                    Some(&app),
                    "rawclone",
                    &approval,
                    &plan_digest,
                    WorkerOperationPayload::RawDiskClone {
                        source_fingerprint: source.fingerprint.clone(),
                        target_fingerprint: target.fingerprint.clone(),
                        verify_readback,
                        live_os_ack,
                        typed_confirmation,
                    },
                    Some(&cancel),
                    |u| {
                        let (mapped, label) = map_overall_percent(&u.stage, u.stage_percent);
                        let _ = app.emit(
                            PROGRESS_EVENT,
                            DeploymentProgressEvent {
                                job_id: job_id.clone(),
                                stage: u.stage,
                                stage_label: label.to_string(),
                                percent: mapped.clamp(0.0, 100.0),
                                active_program: u.program,
                                message: u.message,
                                elapsed_seconds: started.elapsed().as_secs(),
                                done: false,
                                error: None,
                            },
                        );
                    },
                )?;
                let res: RawDiskCloneReport = serde_json::from_str(&out_json).map_err(|e| {
                    PortableOsError::ParseError(format!("parse raw clone worker report: {e}"))
                })?;
                let _ = app.emit(
                    PROGRESS_EVENT,
                    DeploymentProgressEvent {
                        job_id: job_id.clone(),
                        stage: "complete".to_string(),
                        stage_label: "Raw Disk Clone Complete".to_string(),
                        percent: 100.0,
                        active_program: "raw-clone".to_string(),
                        message: format!(
                            "Cloned {:.2} GiB (SHA-256 verified: {}).",
                            res.bytes_copied as f64 / (1024.0 * 1024.0 * 1024.0),
                            if res.verification_passed { "YES" } else { "NO" }
                        ),
                        elapsed_seconds: started.elapsed().as_secs(),
                        done: true,
                        error: None,
                    },
                );
                res
            }
        };

        let _ = append_job_record(
            &audit_log_path(),
            &JobHistoryRecord {
                job_id: job_id.clone(),
                plan_id: plan.plan_id.clone(),
                target_device_id: target.fingerprint.device_id.clone(),
                target_model: target.fingerprint.model.clone(),
                target_serial: target.fingerprint.serial.clone(),
                edition_name: if plan.requires_gpt_relocation {
                    "Raw Disk Clone (GPT Relocated)".to_string()
                } else {
                    format!("Raw Disk Clone ({:?} 1:1)", plan.source_partition_style)
                },
                dry_run,
                status: if report.copy_verified && report.layout_verified {
                    "completed".to_string()
                } else if dry_run {
                    "dry-run-ok".to_string()
                } else {
                    "recovery-required".to_string()
                },
                timestamp_utc: sample_timestamp_utc(),
                summary: format!(
                    "Copied {} bytes, verified {} bytes (copy_verified={}, layout_verified={}).",
                    report.bytes_copied,
                    report.bytes_verified,
                    report.copy_verified,
                    report.layout_verified
                ),
                prev_hash: String::new(),
                record_hash: String::new(),
            },
        );
        Ok(report)
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("raw disk clone task failed: {err}"))
    })?
}

#[tauri::command]
pub async fn plan_clone_migration(
    source_device_id: String,
    target_device_id: String,
    mode: CloneMode,
) -> Result<CloneMigrationPlan, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        if mode == CloneMode::DiskClone {
            return Err(PortableOsError::SafetyViolation(
                "DiskClone is blocked until a true sector/partition-aware clone engine (Gate 0.7) is implemented. Select OS Migration (file-level) instead."
                    .to_string(),
            ));
        }
        let storage = WindowsReadOnlyStorageBackend;
        let source = storage.inspect_disk(&source_device_id)?;
        let target = storage.inspect_disk(&target_device_id)?;
        build_clone_migration_plan(&source, &target, mode)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("clone plan task failed: {err}")))?
}

#[cfg(any(
    feature = "os-migration-real",
    feature = "experimental-destructive-tools"
))]
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_clone_migration(
    app: tauri::AppHandle,
    cancel_state: tauri::State<'_, ActiveJobCancel>,
    approvals: tauri::State<'_, ApprovalStore>,
    source_device_id: String,
    target_device_id: String,
    mode: CloneMode,
    dry_run: bool,
    typed_confirmation: String,
    approval_id: Option<String>,
) -> Result<CloneExecutionReport, PortableOsError> {
    let cancel = cancel_state.inner().clone();
    let store = approvals.inner().clone();
    cancel.reset();
    tauri::async_runtime::spawn_blocking(move || {
        if mode == CloneMode::DiskClone {
            return Err(PortableOsError::SafetyViolation(
                "DiskClone is blocked until a true sector/partition-aware clone engine (Gate 0.7) is implemented. Select OS Migration (file-level) instead."
                    .to_string(),
            ));
        }
        let started = Instant::now();
        let storage = WindowsReadOnlyStorageBackend;
        let source = storage.inspect_disk(&source_device_id)?;
        let target = storage.inspect_disk(&target_device_id)?;
        let plan = build_clone_migration_plan(&source, &target, mode)?;
        let op_label = match mode {
            CloneMode::DiskClone => "Disk Clone",
            CloneMode::OsMigration => "OS Migration",
        };
        let job_id = format!(
            "job-{}-{}",
            if dry_run { "sim" } else { "real" },
            plan.plan_id
        );

        let report = if dry_run {
            let res = run_clone_migration_dry_run(&storage, &plan)?;
            let _ = app.emit(
                PROGRESS_EVENT,
                DeploymentProgressEvent {
                    job_id: job_id.clone(),
                    stage: "complete".to_string(),
                    stage_label: "Dry-Run Completed".to_string(),
                    percent: 100.0,
                    active_program: "simulator".to_string(),
                    message: "Clone/migration dry-run verified — zero bytes written.".to_string(),
                    elapsed_seconds: started.elapsed().as_secs(),
                    done: true,
                    error: None,
                },
            );
            res
        } else {
            #[cfg(not(any(feature = "os-migration-real", feature = "experimental-destructive-tools")))]
            {
                let _ = (&store, &source, &target, &typed_confirmation, &approval_id);
                return Err(PortableOsError::SafetyViolation(
                    "Real OS Migration execution is disabled in this build. Rebuild with `--features os-migration-real` (default) to enable."
                        .to_string(),
                ));
            }
            #[cfg(any(feature = "os-migration-real", feature = "experimental-destructive-tools"))]
            {
            let aid = approval_id.as_deref().ok_or_else(|| {
                PortableOsError::SafetyViolation(
                    "Backend approval token is required for real clone/migration".to_string(),
                )
            })?;
            let env = detect_winpe_environment();
            let descriptor =
                build_os_migration_descriptor(&source, &target, &plan.source_os_drive, env)?;
            let normalized_plan = normalize_clone_plan_for_digest(&plan);
            let plan_json = canonical_json(&(&normalized_plan, &descriptor))?;
            let (approval, plan_digest) = store.consume(
                aid,
                "clone-migrate",
                &plan.plan_id,
                &plan.target_fingerprint,
                &plan.confirmation_phrase,
                &plan_json,
            )?;

            persist_operation_checkpoint_required(
                &job_id,
                "os-migration",
                Some(source.fingerprint.clone()),
                &target.fingerprint,
                OperationCheckpointKind::PreWriteCheckpoint,
                "Desktop pre-write checkpoint saved before launching worker; worker records authoritative start and completion stages.",
                None,
            )?;
            let mut last_percent = 1.0_f32;
            let res = run_elevated_worker_cancellable(
                Some(&app),
                "clone-migrate",
                &approval,
                &plan_digest,
                WorkerOperationPayload::CloneMigrate {
                    source_fingerprint: source.fingerprint,
                    target_fingerprint: target.fingerprint,
                    mode,
                    typed_confirmation,
                },
                Some(&cancel),
                |u| {
                    let (mapped, label) = map_overall_percent(&u.stage, u.stage_percent);
                    last_percent = last_percent.max(mapped);
                    let _ = app.emit(
                        PROGRESS_EVENT,
                        DeploymentProgressEvent {
                            job_id: job_id.clone(),
                            stage: u.stage,
                            stage_label: label.to_string(),
                            percent: last_percent.clamp(0.0, 99.0),
                            active_program: u.program,
                            message: u.message,
                            elapsed_seconds: started.elapsed().as_secs(),
                            done: false,
                            error: None,
                        },
                    );
                },
            )
            .and_then(|json| {
                serde_json::from_str::<CloneExecutionReport>(&json).map_err(|e| {
                    PortableOsError::ParseError(format!("invalid worker clone JSON: {e}"))
                })
            });

            match &res {
                Ok(_) => {
                    let _ = app.emit(
                        PROGRESS_EVENT,
                        DeploymentProgressEvent {
                            job_id: job_id.clone(),
                            stage: "complete".to_string(),
                            stage_label: "Completed".to_string(),
                            percent: 100.0,
                            active_program: "verifier".to_string(),
                            message: "Clone/migration completed successfully!".to_string(),
                            elapsed_seconds: started.elapsed().as_secs(),
                            done: true,
                            error: None,
                        },
                    );
                }
                Err(err) => {
                    let msg = err.to_string();
                    let _ = app.emit(
                        PROGRESS_EVENT,
                        DeploymentProgressEvent {
                            job_id: job_id.clone(),
                            stage: "failed".to_string(),
                            stage_label: "Failed".to_string(),
                            percent: last_percent,
                            active_program: "error".to_string(),
                            message: msg.clone(),
                            elapsed_seconds: started.elapsed().as_secs(),
                            done: true,
                            error: Some(msg),
                        },
                    );
                }
            }
            res?
            }
        };

        let rec = JobHistoryRecord::from_fingerprint(
            &job_id,
            &plan.plan_id,
            &plan.target_fingerprint,
            op_label,
            "completed",
            dry_run,
            &sample_timestamp_utc(),
            if dry_run {
                "Clone/migration dry-run validated; zero bytes written."
            } else {
                "REAL clone/migration executed successfully."
            },
        );
        log_audit_record(&rec);
        Ok(report)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("clone task failed: {err}")))?
}

#[tauri::command]
pub async fn plan_multi_clone_migration(
    source_device_id: String,
    target_device_ids: Vec<String>,
    mode: CloneMode,
    max_concurrency: usize,
) -> Result<MultiCloneMigrationPlan, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = WindowsReadOnlyStorageBackend;
        let source = storage.inspect_disk(&source_device_id)?;
        let mut targets = Vec::with_capacity(target_device_ids.len());
        for id in &target_device_ids {
            targets.push(storage.inspect_disk(id)?);
        }
        let used_letters = collect_used_drive_letters(&storage);
        build_multi_clone_migration_plan(&source, &targets, mode, &used_letters, max_concurrency)
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("multi-clone plan task failed: {err}"))
    })?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_multi_clone_migration(
    app: tauri::AppHandle,
    cancel_state: tauri::State<'_, ActiveJobCancel>,
    approvals: tauri::State<'_, ApprovalStore>,
    source_device_id: String,
    target_device_ids: Vec<String>,
    mode: CloneMode,
    max_concurrency: usize,
    dry_run: bool,
    typed_confirmation: String,
    approval_id: Option<String>,
) -> Result<MultiCloneExecutionReport, PortableOsError> {
    let cancel = cancel_state.inner().clone();
    let store = approvals.inner().clone();
    cancel.reset();
    tauri::async_runtime::spawn_blocking(move || {
        let started = Instant::now();
        let storage = WindowsReadOnlyStorageBackend;
        let source = storage.inspect_disk(&source_device_id)?;
        let mut targets = Vec::with_capacity(target_device_ids.len());
        for id in &target_device_ids {
            targets.push(storage.inspect_disk(id)?);
        }
        let used_letters = collect_used_drive_letters(&storage);
        let plan = build_multi_clone_migration_plan(
            &source,
            &targets,
            mode,
            &used_letters,
            max_concurrency,
        )?;
        let job_id = format!(
            "job-{}-{}",
            if dry_run { "sim" } else { "real" },
            plan.batch_id
        );
        let op_label = match mode {
            CloneMode::DiskClone => "Multi-Disk Clone",
            CloneMode::OsMigration => "Multi-Disk OS Migration",
        };

        let report = if dry_run {
            let res = run_multi_clone_migration_dry_run(&storage, &plan, |u| {
                let (mapped, label) = map_overall_percent(&u.stage, u.stage_percent);
                let _ = app.emit(
                    MULTI_CLONE_PROGRESS_EVENT,
                    MultiCloneProgressEvent {
                        batch_id: u.batch_id,
                        plan_id: u.plan_id,
                        disk_number: u.disk_number,
                        done: u.stage == "complete" || u.stage == "failed",
                        error: if u.stage == "failed" {
                            Some(u.message.clone())
                        } else {
                            None
                        },
                        stage: u.stage,
                        stage_label: label.to_string(),
                        percent: mapped.clamp(0.0, 100.0),
                        active_program: u.program,
                        message: u.message,
                        elapsed_seconds: started.elapsed().as_secs(),
                    },
                );
            });
            let _ = app.emit(
                PROGRESS_EVENT,
                DeploymentProgressEvent {
                    job_id: job_id.clone(),
                    stage: "complete".to_string(),
                    stage_label: "Multi Dry-Run Completed".to_string(),
                    percent: 100.0,
                    active_program: "simulator".to_string(),
                    message: format!(
                        "Multi-disk dry-run finished: {} completed, {} failed.",
                        res.completed_count, res.failed_count
                    ),
                    elapsed_seconds: started.elapsed().as_secs(),
                    done: true,
                    error: if res.failed_count > 0 {
                        Some(format!("{} target(s) failed validation.", res.failed_count))
                    } else {
                        None
                    },
                },
            );
            res
        } else {
            #[cfg(not(any(feature = "os-migration-real", feature = "experimental-destructive-tools")))]
            {
                let _ = (&store, &typed_confirmation, &approval_id);
                return Err(PortableOsError::SafetyViolation(
                    "Real Multi-Disk OS Migration execution is disabled in this build. Rebuild with `--features os-migration-real` (default) to enable."
                        .to_string(),
                ));
            }
            #[cfg(any(feature = "os-migration-real", feature = "experimental-destructive-tools"))]
            {
                let aid = approval_id.as_deref().ok_or_else(|| {
                    PortableOsError::SafetyViolation(
                        "Backend approval token is required for real multi-disk clone/migration"
                            .to_string(),
                    )
                })?;
                let first_fp = plan
                    .targets
                    .first()
                    .map(|t| &t.target_fingerprint)
                    .ok_or_else(|| {
                        PortableOsError::SafetyViolation("Empty multi-clone batch".to_string())
                    })?;
                let plan_json = canonical_multi_clone_plan_json(&plan)?;
                let (approval, plan_digest) = store.consume(
                    aid,
                    "multi-clone-migrate",
                    &plan.batch_id,
                    first_fp,
                    &plan.confirmation_phrase,
                    &plan_json,
                )?;
                let target_fps = plan
                    .targets
                    .iter()
                    .map(|t| t.target_fingerprint.clone())
                    .collect();
                let batch_id_for_cb = plan.batch_id.clone();
                if !plan.targets.is_empty() {
                    for tp in &plan.targets {
                        let _ = app.emit(
                            MULTI_CLONE_PROGRESS_EVENT,
                            MultiCloneProgressEvent {
                                batch_id: batch_id_for_cb.clone(),
                                plan_id: tp.plan_id.clone(),
                                disk_number: tp.target_fingerprint.disk_number,
                                done: false,
                                error: None,
                                stage: "launching".to_string(),
                                stage_label: "Launching Worker".to_string(),
                                percent: 4.0,
                                active_program: "worker".to_string(),
                                message: "Verifying worker signature & awaiting UAC elevation…"
                                    .to_string(),
                                elapsed_seconds: started.elapsed().as_secs(),
                            },
                        );
                    }
                }

                let json = run_elevated_worker_cancellable(
                    Some(&app),
                    "multi-clone-migrate",
                    &approval,
                    &plan_digest,
                    WorkerOperationPayload::MultiCloneMigrate {
                        source_fingerprint: source.fingerprint,
                        target_fingerprints: target_fps,
                        mode,
                        max_concurrency: plan.max_concurrency,
                        typed_confirmation,
                    },
                    Some(&cancel),
                    |u| {
                        let mut parts = u.stage.splitn(3, '|');
                        let (disk_num, plan_id, raw_stage) = match (
                            parts.next().and_then(|s| s.parse::<u32>().ok()),
                            parts.next(),
                            parts.next(),
                        ) {
                            (Some(n), Some(pid), Some(st)) => (n, pid.to_string(), st.to_string()),
                            _ => (0, batch_id_for_cb.clone(), u.stage.clone()),
                        };
                        let (mapped, label) = map_overall_percent(&raw_stage, u.stage_percent);
                        let _ = app.emit(
                            MULTI_CLONE_PROGRESS_EVENT,
                            MultiCloneProgressEvent {
                                batch_id: batch_id_for_cb.clone(),
                                plan_id,
                                disk_number: disk_num,
                                done: raw_stage == "complete" || raw_stage == "failed",
                                error: if raw_stage == "failed" {
                                    Some(u.message.clone())
                                } else {
                                    None
                                },
                                stage: raw_stage,
                                stage_label: label.to_string(),
                                percent: mapped.clamp(0.0, 100.0),
                                active_program: u.program,
                                message: u.message,
                                elapsed_seconds: started.elapsed().as_secs(),
                            },
                        );
                    },
                )?;
                serde_json::from_str::<MultiCloneExecutionReport>(&json).map_err(|e| {
                    PortableOsError::ParseError(format!("invalid worker multi-clone JSON: {e}"))
                })?
            }
        };

        if let Some(first) = plan.targets.first() {
            let rec = JobHistoryRecord::from_fingerprint(
                &job_id,
                &plan.batch_id,
                &first.target_fingerprint,
                op_label,
                if report.failed_count == 0 {
                    "completed"
                } else {
                    "failed"
                },
                dry_run,
                &sample_timestamp_utc(),
                &format!(
                    "{} completed, {} failed across {} target(s) (concurrency {}).",
                    report.completed_count,
                    report.failed_count,
                    plan.targets.len(),
                    report.max_concurrency
                ),
            );
            log_audit_record(&rec);
        }
        Ok(report)
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("multi-clone task failed: {err}"))
    })?
}

#[tauri::command]
pub fn cancel_active_job(cancel_state: tauri::State<'_, ActiveJobCancel>) {
    tracing::warn!("IPC call: cancel_active_job");
    cancel_state.cancel();
}

#[tauri::command]
pub async fn plan_partition_action(
    device_id: String,
    action: PartitionAction,
) -> Result<PartitionOperationPlan, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = WindowsReadOnlyStorageBackend;
        let disk = storage.inspect_disk(&device_id)?;
        let mut plan = build_partition_operation_plan(&disk, &action)?;
        let requested_letter = match &action {
            PartitionAction::CreatePartition { drive_letter, .. } => *drive_letter,
            PartitionAction::AssignDriveLetter { drive_letter, .. } => Some(*drive_letter),
            _ => None,
        };
        if let Some(ch) = requested_letter.map(|c| c.to_ascii_uppercase()) {
            let used = collect_used_drive_letters(&storage);
            if used.contains(&ch) {
                plan.warnings.push(format!(
                    "Drive letter {ch}: is currently assigned or reserved in Windows. Pick another free letter to avoid a DiskPart conflict."
                ));
            }
        }
        Ok(plan)
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("partition plan task failed: {err}"))
    })?
}

#[cfg(feature = "partition-utility-real")]
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn execute_partition_action(
    app: tauri::AppHandle,
    cancel_state: tauri::State<'_, ActiveJobCancel>,
    approvals: tauri::State<'_, ApprovalStore>,
    device_id: String,
    action: PartitionAction,
    dry_run: bool,
    typed_confirmation: String,
    approval_id: Option<String>,
) -> Result<PartitionOperationResult, PortableOsError> {
    let cancel = cancel_state.inner().clone();
    let store = approvals.inner().clone();
    cancel.reset();
    tauri::async_runtime::spawn_blocking(move || {
        let started = Instant::now();
        let storage = WindowsReadOnlyStorageBackend;
        let disk = storage.inspect_disk(&device_id)?;
        let plan = build_partition_operation_plan(&disk, &action)?;
        let job_id = format!(
            "job-{}-{}",
            if dry_run { "sim" } else { "part" },
            plan.plan_id
        );

        let result = if dry_run {
            execute_partition_operation_streaming(
                &storage,
                &plan,
                true,
                None,
                &typed_confirmation,
                Some(&cancel),
                |u| {
                    let _ = app.emit(
                        PROGRESS_EVENT,
                        DeploymentProgressEvent {
                            job_id: job_id.clone(),
                            stage: u.stage,
                            stage_label: "Partition Utility".to_string(),
                            percent: u.stage_percent.unwrap_or(50.0).clamp(0.0, 99.0),
                            active_program: u.program,
                            message: u.message,
                            elapsed_seconds: started.elapsed().as_secs(),
                            done: false,
                            error: None,
                        },
                    );
                },
            )
        } else {
            #[cfg(not(feature = "partition-utility-real"))]
            {
                let _ = (&store, &action, &typed_confirmation, &approval_id);
                return Err(PortableOsError::SafetyViolation(
                    "Real standalone partition execution is disabled in this build. Rebuild with `--features partition-utility-real` to enable."
                        .to_string(),
                ));
            }
            #[cfg(feature = "partition-utility-real")]
            {
            let aid = approval_id.as_deref().ok_or_else(|| {
                PortableOsError::SafetyViolation(
                    "Backend approval token is required for real partition operations".to_string(),
                )
            })?;
            let plan_json = canonical_json(&plan)?;
            let (approval, plan_digest) = store.consume(
                aid,
                "partition-op",
                &plan.plan_id,
                &plan.target_fingerprint,
                &plan.confirmation_phrase,
                &plan_json,
            )?;

            persist_operation_checkpoint_required(
                &job_id,
                "partition-op",
                None,
                &disk.fingerprint,
                OperationCheckpointKind::PreWriteCheckpoint,
                "Desktop pre-write checkpoint saved before launching worker; worker records authoritative start and post-op verification stages.",
                None,
            )?;
            run_elevated_worker_cancellable(
                Some(&app),
                "part-op",
                &approval,
                &plan_digest,
                WorkerOperationPayload::PartitionOp {
                    target_fingerprint: disk.fingerprint,
                    action,
                    typed_confirmation,
                },
                Some(&cancel),
                |u| {
                    let _ = app.emit(
                        PROGRESS_EVENT,
                        DeploymentProgressEvent {
                            job_id: job_id.clone(),
                            stage: u.stage,
                            stage_label: "Partition Utility".to_string(),
                            percent: u.stage_percent.unwrap_or(50.0).clamp(0.0, 99.0),
                            active_program: u.program,
                            message: u.message,
                            elapsed_seconds: started.elapsed().as_secs(),
                            done: false,
                            error: None,
                        },
                    );
                },
            )
            .and_then(|json| {
                serde_json::from_str::<PartitionOperationResult>(&json).map_err(|e| {
                    PortableOsError::ParseError(format!("invalid worker partition JSON: {e}"))
                })
            })
            }
        };

        let (status, summary) = match &result {
            Ok(r) => {
                let _ = app.emit(
                    PROGRESS_EVENT,
                    DeploymentProgressEvent {
                        job_id: job_id.clone(),
                        stage: "complete".to_string(),
                        stage_label: "Completed".to_string(),
                        percent: 100.0,
                        active_program: "diskpart.exe".to_string(),
                        message: r.summary.clone(),
                        elapsed_seconds: started.elapsed().as_secs(),
                        done: true,
                        error: None,
                    },
                );
                ("completed", r.summary.clone())
            }
            Err(err) => {
                let msg = err.to_string();
                let _ = app.emit(
                    PROGRESS_EVENT,
                    DeploymentProgressEvent {
                        job_id: job_id.clone(),
                        stage: "failed".to_string(),
                        stage_label: "Failed".to_string(),
                        percent: 0.0,
                        active_program: "error".to_string(),
                        message: msg.clone(),
                        elapsed_seconds: started.elapsed().as_secs(),
                        done: true,
                        error: Some(msg.clone()),
                    },
                );
                ("recovery-required", msg)
            }
        };

        let rec = JobHistoryRecord::from_fingerprint(
            &job_id,
            &plan.plan_id,
            &plan.target_fingerprint,
            "Partition Utility",
            status,
            dry_run,
            &sample_timestamp_utc(),
            &summary,
        );
        log_audit_record(&rec);
        result
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("partition exec task failed: {err}"))
    })?
}

/// Surfaces read/parse errors explicitly instead of hiding them behind empty arrays.
#[tauri::command]
pub fn get_job_history() -> Result<Vec<JobHistoryRecord>, PortableOsError> {
    load_job_records(&audit_log_path())
}

#[tauri::command]
pub fn get_audit_chain_status() -> Result<AuditChainStatus, PortableOsError> {
    verify_audit_chain(&audit_log_path())
}

/// Returns recovery diagnoses preferring durable `checkpoints.jsonl` stage records,
/// cross-checked read-only against live disk state when the target is attached.
/// Runs inside `spawn_blocking` so CIM disk enumeration NEVER freezes the Tauri UI thread.
#[tauri::command]
pub async fn get_recovery_diagnoses() -> Result<Vec<RecoveryDiagnosis>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = WindowsReadOnlyStorageBackend;
        let live_disks = storage.list_disks().unwrap_or_default();
        let mut seen_ids = std::collections::HashSet::new();
        let mut out = Vec::new();

        for cp in load_latest_checkpoints(&checkpoints_log_path())? {
            if cp.last_stage == DeploymentStage::VerifiedComplete {
                seen_ids.insert(cp.job_id);
                continue;
            }
            seen_ids.insert(cp.job_id.clone());
            let mut diag = diagnose_interruption(&cp);
            let live_note = match live_disks
                .iter()
                .find(|d| d.fingerprint.device_id == cp.target_fingerprint.device_id)
            {
                Some(d) => format!(
                    " Live disk check: attached ({:?}, {} partition(s), unique_id match={}).",
                    d.partition_style,
                    d.partitions.len(),
                    !cp.target_fingerprint.unique_id.is_empty()
                        && d.fingerprint.unique_id == cp.target_fingerprint.unique_id
                ),
                None => " Live disk check: target device currently disconnected.".to_string(),
            };
            diag.explanation.push_str(&live_note);
            out.push(diag);
        }

        let records = load_job_records(&audit_log_path())?;
        for rec in records {
            if rec.dry_run || seen_ids.contains(&rec.job_id) {
                continue;
            }
            let lower = rec.status.to_ascii_lowercase();
            if !lower.contains("recovery") && !lower.contains("fail") {
                continue;
            }
            let stage = if rec.summary.contains("dism.exe") {
                DeploymentStage::PartitionsFormatted
            } else if rec.summary.contains("bcdboot.exe") {
                DeploymentStage::ImageApplied
            } else if rec.summary.contains("reagentc.exe") {
                DeploymentStage::BootloaderConfigured
            } else if rec.summary.contains("diskpart.exe") {
                DeploymentStage::PartitionTableModified
            } else {
                DeploymentStage::IdentityRevalidated
            };
            let cp = DeploymentCheckpoint {
                job_id: rec.job_id,
                plan_id: rec.plan_id,
                target_fingerprint: DiskFingerprint {
                    disk_number: 0,
                    device_id: rec.target_device_id,
                    model: rec.target_model,
                    serial: rec.target_serial,
                    capacity_bytes: 0,
                    bus_type: BusType::Unknown,
                    unique_id: String::new(),
                },
                last_stage: stage,
                disk_may_be_modified: stage != DeploymentStage::IdentityRevalidated,
                error_summary: Some(rec.summary),
                timestamp_utc: rec.timestamp_utc,
            };
            out.push(diagnose_interruption(&cp));
        }
        Ok(out)
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("recovery diagnosis task failed: {err}"))
    })?
}

fn sample_timestamp_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

fn run_winforms_dialog_ps(script: &str, label: &str) -> Result<String, PortableOsError> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let ps = PathBuf::from(
            std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()),
        )
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
        let out = Command::new(ps)
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| {
                PortableOsError::StorageReadError(format!("{label} dialog failed to launch: {e}"))
            })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(PortableOsError::StorageReadError(format!(
                "{label} dialog exited with {}: {}",
                out.status.code().unwrap_or(-1),
                err.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = script;
        Err(PortableOsError::InvalidInput(format!(
            "{label} file dialog is only available on Windows."
        )))
    }
}

fn multiboot_audit_record(
    plan_id: &str,
    drive_root: &str,
    label: &str,
    status: &str,
    dry_run: bool,
    summary: &str,
) {
    let rec = JobHistoryRecord {
        job_id: format!("job-mb-{}", plan_id),
        plan_id: plan_id.to_string(),
        target_model: format!("Multiboot Drive {drive_root}"),
        target_device_id: drive_root.to_string(),
        target_serial: None,
        edition_name: label.to_string(),
        status: status.to_string(),
        dry_run,
        timestamp_utc: sample_timestamp_utc(),
        summary: summary.to_string(),
        prev_hash: String::new(),
        record_hash: String::new(),
    };
    log_audit_record(&rec);
}

#[tauri::command]
pub fn get_multiboot_categories() -> Vec<MultibootCategoryInfo> {
    multiboot_categories()
}

#[tauri::command]
pub async fn pick_multiboot_images() -> Result<Vec<String>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(|| {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = 'Select Bootable ISO / IMG / VHD(x) Images for Multiboot USB'
$dlg.Filter = 'Bootable Images (*.iso;*.img;*.vhd;*.vhdx)|*.iso;*.img;*.vhd;*.vhdx|All files (*.*)|*.*'
$dlg.Multiselect = $true
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.Write(($dlg.FileNames -join "`n"))
}
"#;
        let out = run_winforms_dialog_ps(script, "multiboot-picker")?;
        Ok(out
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect())
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("multiboot picker failed: {err}")))?
}

fn ventoy_saved_path_file() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio").join("ventoy-path.txt")
}

fn find_ventoy_exe(app: &tauri::AppHandle) -> Option<PathBuf> {
    use tauri::Manager;
    let mut candidates = Vec::new();
    if let Ok(saved) = std::fs::read_to_string(ventoy_saved_path_file()) {
        let trimmed = saved.trim_start_matches('\u{feff}').trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("ventoy").join("Ventoy2Disk.exe"));
            candidates.push(dir.join("resources").join("ventoy").join("Ventoy2Disk.exe"));
            candidates.push(dir.join("Ventoy2Disk.exe"));
            for anc in dir.ancestors().skip(1).take(4) {
                candidates.push(anc.join("resources").join("ventoy").join("Ventoy2Disk.exe"));
            }
        }
    }
    if let Ok(res_dir) = app.path().resource_dir() {
        candidates.push(res_dir.join("ventoy").join("Ventoy2Disk.exe"));
        candidates.push(res_dir.join("Ventoy2Disk.exe"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local)
                .join("XivigOSStudio")
                .join("ventoy")
                .join("Ventoy2Disk.exe"),
        );
    }
    candidates.push(PathBuf::from(r"resources\ventoy\Ventoy2Disk.exe"));
    detect_ventoy_exe_in(&candidates)
}

#[tauri::command]
pub async fn check_ventoy_status(
    app: tauri::AppHandle,
    device_id: String,
) -> Result<VentoyBootloaderStatus, PortableOsError> {
    let exe_path = find_ventoy_exe(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let disk = WindowsReadOnlyStorageBackend.inspect_disk(&device_id)?;
        let has_vtoy = has_vtoy_efi_partition(&disk);
        let partition_count = disk.partitions.len();
        Ok(VentoyBootloaderStatus {
            ventoy_exe_path: exe_path.map(|p| p.to_string_lossy().to_string()),
            has_vtoy_efi_partition: has_vtoy,
            partition_count,
            is_bootable_layout: has_vtoy,
        })
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("ventoy status check failed: {err}"))
    })?
}

#[tauri::command]
pub async fn pick_and_save_ventoy_exe() -> Result<Option<String>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(|| {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = 'Locate Official Ventoy2Disk.exe'
$dlg.Filter = 'Ventoy2Disk (Ventoy2Disk.exe)|Ventoy2Disk.exe'
$dlg.Multiselect = $false
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.Write($dlg.FileName)
}
"#;
        let out = run_winforms_dialog_ps(script, "ventoy-picker")?;
        if out.is_empty() {
            return Ok(None);
        }
        let path = PathBuf::from(&out);
        let is_expected = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("Ventoy2Disk.exe"));
        if !path.is_file() || !is_expected {
            return Err(PortableOsError::SafetyViolation(
                "Selected file must be an existing `Ventoy2Disk.exe` binary.".to_string(),
            ));
        }
        let cfg = ventoy_saved_path_file();
        if let Some(parent) = cfg.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&cfg, out.as_bytes()).map_err(|e| {
            PortableOsError::StorageReadError(format!("Failed saving Ventoy path: {e}"))
        })?;
        Ok(Some(out))
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("ventoy picker failed: {err}")))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn prepare_multiboot_drive(
    app: tauri::AppHandle,
    cancel_state: tauri::State<'_, ActiveJobCancel>,
    approvals: tauri::State<'_, ApprovalStore>,
    device_id: String,
    drive_root: String,
    fs_name: String,
    support_secure_boot: bool,
    update_only: bool,
) -> Result<PrepareMultibootReport, PortableOsError> {
    let ventoy_exe = find_ventoy_exe(&app).ok_or_else(|| {
        PortableOsError::InvalidInput(
            "Ventoy bootloader (`Ventoy2Disk.exe`) was not found. Click 'Locate Ventoy2Disk.exe…' (download official Ventoy from https://www.ventoy.net/en/download.html and extract it) so Xivig can install the real MBR/EFI bootloader (`VTOYEFI`).".to_string(),
        )
    })?;
    let cancel = cancel_state.inner().clone();
    let store = approvals.inner().clone();
    cancel.reset();

    tauri::async_runtime::spawn_blocking(move || {
        let emit_mb = |percent: f32, message: String, done: bool, error: Option<String>| {
            let _ = app.emit(
                MULTIBOOT_PROGRESS_EVENT,
                MultibootProgressEvent {
                    file_name: "Ventoy2Disk.exe".to_string(),
                    file_index: 1,
                    total_files: 1,
                    percent,
                    bytes_done: 0,
                    total_bytes: 0,
                    speed_mbps: None,
                    eta_seconds: None,
                    message,
                    done,
                    error,
                },
            );
        };

        let storage = WindowsReadOnlyStorageBackend;
        emit_mb(
            5.0,
            "Revalidating target disk identity…".to_string(),
            false,
            None,
        );
        let disk = storage.inspect_disk(&device_id)?;
        if !disk.is_selectable_target() {
            let msg =
                "Host system, boot, or read-only disk is hard-blocked from multiboot preparation."
                    .to_string();
            emit_mb(0.0, msg.clone(), true, Some(msg.clone()));
            return Err(PortableOsError::SafetyViolation(msg));
        }
        let live_disks = storage.list_disks()?;
        let exe_path = std::env::current_exe().ok();
        let root_path = validate_non_system_drive_root_against_disks(
            &drive_root,
            &live_disks,
            exe_path.as_deref(),
        )
        .inspect_err(|e| {
            let msg = e.to_string();
            emit_mb(0.0, msg.clone(), true, Some(msg));
        })?;
        verify_drive_root_belongs_to_disk(&disk, &root_path)?;

        emit_mb(
            8.0,
            "Verifying Ventoy2Disk.exe SHA-256 integrity pin…".to_string(),
            false,
            None,
        );
        let ventoy_sha256 = portableos_core::sha256_file_hex(&ventoy_exe).map_err(|e| {
            let msg = format!("Failed hashing Ventoy2Disk.exe: {e}");
            emit_mb(0.0, msg.clone(), true, Some(msg.clone()));
            PortableOsError::SafetyViolation(msg)
        })?;
        // P0 Finding 3: Never trust an adjacent user-writable `ventoy-sha256.txt` sidecar;
        // enforce the compiled-in official Ventoy release SHA-256 pin strictly.
        verify_ventoy_exe_pin(&ventoy_sha256, None).inspect_err(|e| {
            let msg = e.to_string();
            emit_mb(0.0, msg.clone(), true, Some(msg));
        })?;

        let v_req = VentoyInstallRequest {
            target_fingerprint: disk.fingerprint.clone(),
            drive_root: root_path.to_string_lossy().to_string(),
            ventoy_exe_path: ventoy_exe.to_string_lossy().to_string(),
            expected_ventoy_sha256: ventoy_sha256.clone(),
            fs_name: fs_name.trim().to_ascii_uppercase(),
            support_secure_boot,
            update_only,
        };
        let canonical = v_req.canonical_json()?;
        let phrase = v_req.confirmation_phrase();
        let issued = store.issue(
            "ventoy-install",
            &v_req.plan_id(),
            &disk.fingerprint,
            &phrase,
            &phrase,
            &canonical,
            false,
            true,
        )?;
        let (approval, plan_digest) = store.consume(
            &issued.approval_id,
            "ventoy-install",
            &v_req.plan_id(),
            &disk.fingerprint,
            &phrase,
            &canonical,
        )?;

        emit_mb(
            15.0,
            format!(
                "Launching signed privileged worker for Ventoy on Disk {}…",
                disk.fingerprint.disk_number
            ),
            false,
            None,
        );

        let vtoy_job_id = format!("vtoy-{}", sample_timestamp_utc().replace(':', "-"));
        persist_operation_checkpoint_required(
            &vtoy_job_id,
            "ventoy-install",
            None,
            &disk.fingerprint,
            OperationCheckpointKind::OperationApproved,
            "Desktop recorded user approval before launching worker; worker records Ventoy bootloader write and verification stages.",
            None,
        )?;
        let report_json = run_elevated_worker_cancellable(
            Some(&app),
            "ventoy-install",
            &approval,
            &plan_digest,
            WorkerOperationPayload::VentoyInstall {
                target_fingerprint: disk.fingerprint.clone(),
                drive_root: v_req.drive_root.clone(),
                ventoy_exe_path: v_req.ventoy_exe_path.clone(),
                expected_ventoy_sha256: v_req.expected_ventoy_sha256.clone(),
                fs_name: v_req.fs_name.clone(),
                support_secure_boot,
                update_only,
            },
            Some(&cancel),
            |u| {
                emit_mb(
                    u.stage_percent.unwrap_or(50.0).clamp(0.0, 99.0),
                    u.message,
                    false,
                    None,
                );
            },
        )
        .inspect_err(|e| {
            let msg = e.to_string();
            emit_mb(0.0, msg.clone(), true, Some(msg));
        })?;

        let report: PrepareMultibootReport = serde_json::from_str(&report_json).map_err(|e| {
            let msg = format!("Failed decoding worker Ventoy report: {e}");
            emit_mb(0.0, msg.clone(), true, Some(msg.clone()));
            PortableOsError::ParseError(msg)
        })?;

        emit_mb(100.0, report.summary.clone(), true, None);
        multiboot_audit_record(
            &format!("vtoy-{}", sample_timestamp_utc().replace(':', "-")),
            &report.drive_root,
            if update_only {
                "Update Ventoy Bootloader"
            } else {
                "Install Ventoy Bootloader"
            },
            "completed",
            false,
            &report.summary,
        );
        Ok(report)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("ventoy prepare failed: {err}")))?
}

fn validate_live_non_system_root(raw: &str) -> Result<PathBuf, PortableOsError> {
    let disks = WindowsReadOnlyStorageBackend.list_disks()?;
    let exe = std::env::current_exe().ok();
    validate_non_system_drive_root_against_disks(raw, &disks, exe.as_deref())
}

#[tauri::command]
pub async fn scan_multiboot_drive(
    drive_root: String,
) -> Result<MultibootDriveStatus, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = validate_live_non_system_root(&drive_root)?;
        scan_multiboot_root(&root)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("multiboot scan failed: {err}")))?
}

#[tauri::command]
pub async fn init_multiboot_layout(
    drive_root: String,
) -> Result<MultibootDriveStatus, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = validate_live_non_system_root(&drive_root)?;
        let status = init_multiboot_layout_root(&root)?;
        multiboot_audit_record(
            &format!("init-{}", sample_timestamp_utc().replace(':', "-")),
            &status.drive_root,
            "Init XIVIG Layout",
            "completed",
            false,
            "Created XIVIG category folders, ventoy/ventoy.json (preserving existing), and Installed.txt.",
        );
        Ok(status)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("multiboot init failed: {err}")))?
}

#[tauri::command]
pub async fn add_multiboot_images(
    app: tauri::AppHandle,
    drive_root: String,
    requests: Vec<MultibootAddRequest>,
    dry_run: bool,
    oobe_options: Option<WindowsOobeOptions>,
) -> Result<MultibootAddReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = validate_live_non_system_root(&drive_root)?;
        let result = add_multiboot_images_root_with_oobe(
            &root,
            &requests,
            dry_run,
            oobe_options.as_ref(),
            |p| {
                let _ = app.emit(
                    MULTIBOOT_PROGRESS_EVENT,
                    MultibootProgressEvent {
                        file_name: p.file_name,
                        file_index: p.file_index,
                        total_files: p.total_files,
                        percent: p.percent,
                        bytes_done: p.bytes_done,
                        total_bytes: p.total_bytes,
                        speed_mbps: p.speed_mbps,
                        eta_seconds: p.eta_seconds,
                        message: p.message,
                        done: false,
                        error: None,
                    },
                );
            },
        );
        match &result {
            Ok(report) => {
                let msg = format!(
                    "Multiboot add complete: {} added, {} skipped, {} failed.",
                    report.added_count, report.skipped_count, report.failed_count
                );
                let _ = app.emit(
                    MULTIBOOT_PROGRESS_EVENT,
                    MultibootProgressEvent {
                        file_name: String::new(),
                        file_index: requests.len(),
                        total_files: requests.len(),
                        percent: 100.0,
                        bytes_done: 0,
                        total_bytes: 0,
                        speed_mbps: None,
                        eta_seconds: Some(0),
                        message: msg.clone(),
                        done: true,
                        error: None,
                    },
                );
                multiboot_audit_record(
                    &format!("add-{}", sample_timestamp_utc().replace(':', "-")),
                    &report.drive_root,
                    "Add Multiboot Images",
                    if report.failed_count == 0 {
                        "completed"
                    } else {
                        "recovery-required"
                    },
                    dry_run,
                    &msg,
                );
            }
            Err(err) => {
                let msg = err.to_string();
                let _ = app.emit(
                    MULTIBOOT_PROGRESS_EVENT,
                    MultibootProgressEvent {
                        file_name: String::new(),
                        file_index: 0,
                        total_files: requests.len(),
                        percent: 0.0,
                        bytes_done: 0,
                        total_bytes: 0,
                        speed_mbps: None,
                        eta_seconds: None,
                        message: msg.clone(),
                        done: true,
                        error: Some(msg),
                    },
                );
            }
        }
        result
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("multiboot add failed: {err}")))?
}

#[tauri::command]
pub async fn remove_multiboot_image(
    drive_root: String,
    category: String,
    file_name: String,
) -> Result<MultibootDriveStatus, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = validate_live_non_system_root(&drive_root)?;
        let status = remove_multiboot_image_root(&root, &category, &file_name)?;
        multiboot_audit_record(
            &format!("rm-{}", sample_timestamp_utc().replace(':', "-")),
            &status.drive_root,
            "Remove Multiboot Image",
            "completed",
            false,
            &format!("Removed XIVIG\\{category}\\{file_name} and regenerated Installed.txt."),
        );
        Ok(status)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("multiboot remove failed: {err}")))?
}

#[tauri::command]
pub async fn pick_backup_save_zip(
    default_name: Option<String>,
) -> Result<Option<String>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let fname: String = default_name
            .unwrap_or_else(|| "xivig-usb-backup.zip".to_string())
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
            .collect();
        let fname = if fname.trim().is_empty() {
            "xivig-usb-backup.zip".to_string()
        } else {
            fname.trim().to_string()
        };
        let script = format!(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.SaveFileDialog
$dlg.Title = 'Save Multiboot USB Backup Archive'
$dlg.Filter = 'ZIP Backup (*.zip)|*.zip'
$dlg.FileName = '{fname}'
$dlg.OverwritePrompt = $true
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{
  [Console]::Out.Write($dlg.FileName)
}}
"#
        );
        let out = run_winforms_dialog_ps(&script, "backup-save")?;
        if out.is_empty() {
            Ok(None)
        } else {
            Ok(Some(out))
        }
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("backup save dialog failed: {err}")))?
}

#[tauri::command]
pub async fn pick_backup_open_zip() -> Result<Option<String>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(|| {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = 'Select USB Backup Archive (.zip)'
$dlg.Filter = 'ZIP Backup (*.zip)|*.zip|All files (*.*)|*.*'
$dlg.Multiselect = $false
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.Write($dlg.FileName)
}
"#;
        let out = run_winforms_dialog_ps(script, "backup-open")?;
        if out.is_empty() {
            Ok(None)
        } else {
            Ok(Some(out))
        }
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("backup open dialog failed: {err}")))?
}

#[tauri::command]
pub async fn pick_restore_image_or_zip() -> Result<Option<String>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(|| {
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = 'Select Backup Archive or Disk Image (.zip / .iso / .img)'
$dlg.Filter = 'Backups & Images (*.zip;*.iso;*.img)|*.zip;*.iso;*.img|ZIP Backups (*.zip)|*.zip|All files (*.*)|*.*'
$dlg.Multiselect = $false
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.Write($dlg.FileName)
}
"#;
        let out = run_winforms_dialog_ps(script, "restore-picker")?;
        if out.is_empty() {
            Ok(None)
        } else {
            Ok(Some(out))
        }
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("restore picker failed: {err}")))?
}

#[tauri::command]
pub async fn fast_clone_drive_files(
    app: tauri::AppHandle,
    src_drive_root: String,
    dst_drive_root: String,
    verify: bool,
    dry_run: bool,
) -> Result<FastCloneReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = validate_live_non_system_root(&src_drive_root)?;
        let dst = validate_live_non_system_root(&dst_drive_root)?;
        let result = clone_drive_files_root(&src, &dst, verify, dry_run, |p| {
            let _ = app.emit(
                BACKUP_PROGRESS_EVENT,
                BackupProgressEvent {
                    stage: p.stage,
                    percent: p.percent,
                    bytes_done: p.bytes_done,
                    total_bytes: p.total_bytes,
                    speed_mbps: p.speed_mbps,
                    eta_seconds: p.eta_seconds,
                    message: p.message,
                    done: false,
                    error: None,
                },
            );
        });
        match &result {
            Ok(report) => {
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: "complete".to_string(),
                        percent: 100.0,
                        bytes_done: report.total_bytes,
                        total_bytes: report.total_bytes,
                        speed_mbps: None,
                        eta_seconds: Some(0),
                        message: report.summary.clone(),
                        done: true,
                        error: None,
                    },
                );
                multiboot_audit_record(
                    &format!("fcl-{}", sample_timestamp_utc().replace(':', "-")),
                    &dst.to_string_lossy(),
                    "Fast File Clone",
                    if report.mismatched_files.is_empty() {
                        "completed"
                    } else {
                        "recovery-required"
                    },
                    dry_run,
                    &report.summary,
                );
            }
            Err(err) => {
                let msg = err.to_string();
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: "failed".to_string(),
                        percent: 0.0,
                        bytes_done: 0,
                        total_bytes: 0,
                        speed_mbps: None,
                        eta_seconds: None,
                        message: msg.clone(),
                        done: true,
                        error: Some(msg),
                    },
                );
            }
        }
        result
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("fast clone failed: {err}")))?
}

#[tauri::command]
pub async fn inspect_backup_zip(zip_path: String) -> Result<BackupArchiveSummary, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let (summary, _) = inspect_zip_backup(std::path::Path::new(zip_path.trim()))?;
        Ok(summary)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("backup inspect failed: {err}")))?
}

#[tauri::command]
pub async fn preview_backup_restore_conflicts(
    zip_path: String,
    dst_drive_root: String,
) -> Result<RestoreConflictReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = validate_live_non_system_root(&dst_drive_root)?;
        preview_restore_conflicts(std::path::Path::new(zip_path.trim()), &root)
    })
    .await
    .map_err(|err| {
        PortableOsError::StorageReadError(format!("restore conflict preview failed: {err}"))
    })?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn create_drive_backup(
    app: tauri::AppHandle,
    src_drive_root: String,
    dest_zip: String,
    label: String,
    fs_name: String,
    verify: bool,
    dry_run: bool,
) -> Result<BackupCreateReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = validate_live_non_system_root(&src_drive_root)?;
        if !dry_run {
            let disks = WindowsReadOnlyStorageBackend
                .list_disks()
                .unwrap_or_default();
            let ch = root
                .to_string_lossy()
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase());
            if let Some(d) = disks.iter().find(|dk| {
                dk.partitions.iter().any(|p| {
                    p.drive_letter
                        .as_deref()
                        .and_then(|s| s.trim().chars().next())
                        .map(|c| c.to_ascii_uppercase())
                        == ch
                })
            }) {
                persist_operation_checkpoint_required(
                    &format!("bk-{}", sample_timestamp_utc().replace(':', "-")),
                    "backup-create",
                    Some(d.fingerprint.clone()),
                    &d.fingerprint,
                    OperationCheckpointKind::BackupScanning,
                    "Read-only source scan; safe to retry backup.",
                    None,
                )?;
            }
        }
        let result = create_drive_backup_root(
            &root,
            std::path::Path::new(dest_zip.trim()),
            &label,
            &fs_name,
            verify,
            dry_run,
            |p| {
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: p.stage,
                        percent: p.percent,
                        bytes_done: p.bytes_done,
                        total_bytes: p.total_bytes,
                        speed_mbps: p.speed_mbps,
                        eta_seconds: p.eta_seconds,
                        message: p.message,
                        done: false,
                        error: None,
                    },
                );
            },
        );
        match &result {
            Ok(report) => {
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: "complete".to_string(),
                        percent: 100.0,
                        bytes_done: report.archive_size_bytes,
                        total_bytes: report.archive_size_bytes,
                        speed_mbps: None,
                        eta_seconds: Some(0),
                        message: report.summary.clone(),
                        done: true,
                        error: None,
                    },
                );
                multiboot_audit_record(
                    &format!("bk-{}", sample_timestamp_utc().replace(':', "-")),
                    &root.to_string_lossy(),
                    "USB Backup",
                    "completed",
                    dry_run,
                    &report.summary,
                );
            }
            Err(err) => {
                let msg = err.to_string();
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: "failed".to_string(),
                        percent: 0.0,
                        bytes_done: 0,
                        total_bytes: 0,
                        speed_mbps: None,
                        eta_seconds: None,
                        message: msg.clone(),
                        done: true,
                        error: Some(msg),
                    },
                );
            }
        }
        result
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("backup create failed: {err}")))?
}

fn restore_tx_anchors_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio")
}

fn restore_tx_anchors_path() -> PathBuf {
    restore_tx_anchors_dir().join("restore-tx-anchors.jsonl")
}

fn restore_tx_anchor_key_path() -> PathBuf {
    restore_tx_anchors_dir().join("restore-tx-anchor.key")
}

#[cfg(windows)]
fn restrict_anchor_acl(target: &std::path::Path) -> Result<(), PortableOsError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let user = std::env::var("USERNAME").unwrap_or_default();
    if user.trim().is_empty() {
        return Ok(());
    }
    let grant_user = format!("{user}:F");
    let status = std::process::Command::new(r"C:\Windows\System32\icacls.exe")
        .args([
            target.to_string_lossy().as_ref(),
            "/inheritance:r",
            "/grant:r",
            &grant_user,
            "SYSTEM:F",
            "Administrators:F",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            PortableOsError::SafetyViolation(format!(
                "Failed invoking icacls to restrict anchor ACL on `{}`: {e}",
                target.display()
            ))
        })?;
    if !status.status.success() {
        return Err(PortableOsError::SafetyViolation(format!(
            "icacls failed restricting anchor ACL on `{}` (exit {:?}).",
            target.display(),
            status.status.code()
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
fn restrict_anchor_acl(_target: &std::path::Path) -> Result<(), PortableOsError> {
    Ok(())
}

fn reject_reparse_path(path: &std::path::Path, label: &str) -> Result<(), PortableOsError> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if portableos_security::is_reparse_or_symlink(&meta) {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: refusing symlink/junction/reparse {label} `{}`.",
                path.display()
            )));
        }
    }
    Ok(())
}

const DPAPI_KEY_PREFIX: &str = "dpapi-v1:";

fn parse_hex_key_32(raw: &str) -> Result<[u8; 32], PortableOsError> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PortableOsError::SafetyViolation(
            "RecoveryRequired: malformed off-volume anchor key.".to_string(),
        ));
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16).map_err(|_| {
            PortableOsError::SafetyViolation("Invalid hex byte in anchor key.".to_string())
        })?;
    }
    Ok(out)
}

#[cfg(windows)]
fn dpapi_protect_current_user(plaintext: &str) -> Result<String, PortableOsError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ps = "Add-Type -AssemblyName System.Security; \
              $bytes = [System.Text.Encoding]::UTF8.GetBytes($env:XV_DPAPI_IN); \
              $enc = [System.Security.Cryptography.ProtectedData]::Protect($bytes, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser); \
              [Console]::Out.Write([Convert]::ToBase64String($enc))";
    let out =
        std::process::Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps])
            .env("XV_DPAPI_IN", plaintext)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| PortableOsError::SafetyViolation(format!("DPAPI protect failed: {e}")))?;
    if !out.status.success() {
        return Err(PortableOsError::SafetyViolation(format!(
            "DPAPI protect exited with {:?}.",
            out.status.code()
        )));
    }
    let b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if b64.is_empty() {
        return Err(PortableOsError::SafetyViolation(
            "DPAPI protect returned empty payload.".to_string(),
        ));
    }
    Ok(format!("{DPAPI_KEY_PREFIX}{b64}"))
}

#[cfg(windows)]
fn dpapi_unprotect_current_user(sealed: &str) -> Result<String, PortableOsError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let b64 = sealed.strip_prefix(DPAPI_KEY_PREFIX).ok_or_else(|| {
        PortableOsError::SafetyViolation("Invalid DPAPI anchor key prefix.".to_string())
    })?;
    let ps = "Add-Type -AssemblyName System.Security; \
              $enc = [Convert]::FromBase64String($env:XV_DPAPI_IN); \
              $bytes = [System.Security.Cryptography.ProtectedData]::Unprotect($enc, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser); \
              [Console]::Out.Write([System.Text.Encoding]::UTF8.GetString($bytes))";
    let out =
        std::process::Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps])
            .env("XV_DPAPI_IN", b64.trim())
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| {
                PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: DPAPI unprotect failed: {e}"
                ))
            })?;
    if !out.status.success() {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: DPAPI unprotect rejected anchor key (exit {:?}).",
            out.status.code()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn load_or_create_anchor_key() -> Result<[u8; 32], PortableOsError> {
    use std::io::Write as _;
    let path = restore_tx_anchor_key_path();
    reject_reparse_path(&path, "anchor key")?;
    if let Some(parent) = path.parent() {
        reject_reparse_path(parent, "anchor directory")?;
    }
    if path.is_file() {
        let raw = std::fs::read_to_string(&path).map_err(|e| {
            PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: cannot read anchor key `{}` ({e}).",
                path.display()
            ))
        })?;
        let trimmed = raw.trim();
        if trimmed.starts_with(DPAPI_KEY_PREFIX) {
            #[cfg(windows)]
            {
                let hex = dpapi_unprotect_current_user(trimmed)?;
                return parse_hex_key_32(&hex);
            }
            #[cfg(not(windows))]
            {
                return Err(PortableOsError::SafetyViolation(
                    "DPAPI-sealed anchor key requires Windows.".to_string(),
                ));
            }
        }
        // Non-breaking legacy upgrade: re-seal existing 64-hex key atomically with DPAPI
        // and fail closed if sealing, atomic replacement, or ACL restriction fails.
        let key = parse_hex_key_32(trimmed)?;
        #[cfg(windows)]
        {
            let sealed = dpapi_protect_current_user(trimmed).map_err(|e| {
                PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: failed migrating legacy plaintext anchor key to DPAPI ({e})."
                ))
            })?;
            let tmp = path.with_extension("key.dpapi-tmp");
            let mut f = std::fs::File::create(&tmp).map_err(|e| {
                PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: failed creating temporary DPAPI anchor key ({e})."
                ))
            })?;
            if let Err(e) = f.write_all(sealed.as_bytes()).and_then(|_| f.sync_all()) {
                drop(f);
                let _ = std::fs::remove_file(&tmp);
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: failed flushing temporary DPAPI anchor key ({e})."
                )));
            }
            drop(f);
            if let Err(e) = std::fs::rename(&tmp, &path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: failed atomically replacing legacy anchor key ({e})."
                )));
            }
            restrict_anchor_acl(&path).map_err(|e| {
                PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: failed restricting ACL on migrated DPAPI anchor key ({e})."
                ))
            })?;
        }
        return Ok(key);
    }
    let key_hex = portableos_core::csprng_hex::<32>()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!("anchor key dir create failed: {e}"))
        })?;
        restrict_anchor_acl(parent)?;
    }
    #[cfg(windows)]
    let stored = dpapi_protect_current_user(&key_hex)?;
    #[cfg(not(windows))]
    let stored = key_hex.clone();
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|e| PortableOsError::StorageReadError(format!("anchor key create failed: {e}")))?;
    f.write_all(stored.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|e| PortableOsError::StorageReadError(format!("anchor key flush failed: {e}")))?;
    drop(f);
    restrict_anchor_acl(&path)?;
    parse_hex_key_32(&key_hex)
}

fn compute_anchor_mac(key: &[u8; 32], anchor: &RestoreTxAnchor) -> String {
    let payload = match anchor.pending_journal_sha256.as_deref() {
        Some(pending) => format!(
            "xv-rst-anchor-v3|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            anchor.operation_id,
            anchor.tx_dir_name,
            anchor.seq,
            anchor.state,
            anchor.target_root,
            anchor.disk_unique_id,
            anchor.meta_sha256.to_ascii_lowercase(),
            anchor.journal_sha256.to_ascii_lowercase(),
            pending.to_ascii_lowercase(),
            anchor.created_utc
        ),
        None => format!(
            "xv-rst-anchor-v2|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            anchor.operation_id,
            anchor.tx_dir_name,
            anchor.seq,
            anchor.state,
            anchor.target_root,
            anchor.disk_unique_id,
            anchor.meta_sha256.to_ascii_lowercase(),
            anchor.journal_sha256.to_ascii_lowercase(),
            anchor.created_utc
        ),
    };
    portableos_core::hmac_sha256_hex(key, payload.as_bytes())
}

/// Outcome of verifying a restore transaction against its HMAC-authenticated off-volume anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorVerifyOutcome {
    /// Live `journal.jsonl` matched the anchor's committed `journal_sha256`.
    Committed,
    /// Crash occurred between WAL flush (Phase B) and anchor commit (Phase C): live
    /// `journal.jsonl` matched the anchor's HMAC-authenticated `pending_journal_sha256`.
    PendingReconciled,
}

/// HMAC-authenticated off-volume anchor binding `tx-meta.json`, `journal.jsonl`, optional
/// two-phase `pending_journal_sha256`, `tx_dir_name`, and monotonic lifecycle `seq`/`state`
/// outside the destination volume (P0-1, P0-2, P1-11, Rev 12 two-phase protocol).
///
/// NOTE: Pure safe Rust (`unsafe_code = "forbid"`) enforces explicit Windows ACLs via `icacls`
/// and rejects symlinks/reparse points. Full machine/worker-isolated DPAPI key sealing requires
/// elevating anchor custody into a `SYSTEM`-only privileged Windows Service boundary.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreTxAnchor {
    operation_id: String,
    #[serde(default)]
    tx_dir_name: String,
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    state: String,
    target_root: String,
    disk_unique_id: String,
    meta_sha256: String,
    journal_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_journal_sha256: Option<String>,
    created_utc: String,
    mac_hex: String,
}

fn is_valid_anchor_transition(prev_state: &str, next_state: &str) -> bool {
    matches!(
        (prev_state, next_state),
        ("active", "active")
            | ("active", "recovery-required")
            | ("active", "completed")
            | ("recovery-required", "recovery-required")
            | ("recovery-required", "completed")
            | ("recovery-required", "retired")
            | ("completed", "retired")
    )
}

fn validate_anchor_lifecycle_append(
    existing: &[RestoreTxAnchor],
    next: &RestoreTxAnchor,
) -> Result<(), PortableOsError> {
    if !matches!(
        next.state.as_str(),
        "active" | "recovery-required" | "completed" | "retired"
    ) {
        return Err(PortableOsError::SafetyViolation(format!(
            "Invalid restore anchor lifecycle state `{}`.",
            next.state
        )));
    }
    let mut last: Option<&RestoreTxAnchor> = None;
    for prev in existing
        .iter()
        .filter(|a| a.operation_id == next.operation_id)
    {
        if prev.tx_dir_name != next.tx_dir_name
            || !prev.target_root.eq_ignore_ascii_case(&next.target_root)
            || prev.disk_unique_id != next.disk_unique_id
            || !prev.meta_sha256.eq_ignore_ascii_case(&next.meta_sha256)
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "Conflicting anchor identity detected for operation `{}` (refusing duplicate/rebound record).",
                next.operation_id
            )));
        }
        last = Some(prev);
    }
    if let Some(prev) = last {
        if prev.state == "retired" {
            return Err(PortableOsError::SafetyViolation(format!(
                "Cannot append anchor for already-retired operation `{}`.",
                next.operation_id
            )));
        }
        if !is_valid_anchor_transition(&prev.state, &next.state) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Illegal restore anchor state transition for `{}`: `{}` -> `{}`.",
                next.operation_id, prev.state, next.state
            )));
        }
        if next.seq <= prev.seq {
            return Err(PortableOsError::SafetyViolation(format!(
                "Non-monotonic anchor seq for `{}` ({} <= {}).",
                next.operation_id, next.seq, prev.seq
            )));
        }
    } else if !matches!(next.state.as_str(), "active" | "recovery-required") {
        return Err(PortableOsError::SafetyViolation(format!(
            "Initial restore anchor for `{}` must start in `active` or `recovery-required` (got `{}`).",
            next.operation_id, next.state
        )));
    }
    Ok(())
}

fn load_anchor_records(path: &std::path::Path) -> Result<Vec<RestoreTxAnchor>, PortableOsError> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    reject_reparse_path(path, "anchor log")?;
    let content = std::fs::read_to_string(path).map_err(|e| {
        PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: off-volume restore anchor log unreadable ({e})."
        ))
    })?;
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let anchor: RestoreTxAnchor = serde_json::from_str(trimmed).map_err(|e| {
            PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: malformed off-volume anchor line ({e})."
            ))
        })?;
        out.push(anchor);
    }
    Ok(out)
}

fn persist_restore_tx_anchor(mut anchor: RestoreTxAnchor) -> Result<(), PortableOsError> {
    use std::io::Write as _;
    let key = load_or_create_anchor_key()?;
    let path = restore_tx_anchors_path();
    let existing = load_anchor_records(&path)?;
    if anchor.seq == 0 {
        let next_seq = existing
            .iter()
            .filter(|a| a.operation_id == anchor.operation_id)
            .map(|a| a.seq)
            .max()
            .map(|s| s + 1)
            .unwrap_or(1);
        anchor.seq = next_seq;
    }
    validate_anchor_lifecycle_append(&existing, &anchor)?;
    anchor.mac_hex = compute_anchor_mac(&key, &anchor);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!("anchor dir create failed: {e}"))
        })?;
    }
    let mut line = serde_json::to_string(&anchor)
        .map_err(|e| PortableOsError::ParseError(format!("anchor serialize failed: {e}")))?;
    line.push('\n');
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| PortableOsError::StorageReadError(format!("anchor open failed: {e}")))?;
    f.write_all(line.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|e| PortableOsError::StorageReadError(format!("anchor flush failed: {e}")))?;
    drop(f);
    restrict_anchor_acl(&path)?;
    Ok(())
}

fn verify_anchor_records(
    key: &[u8; 32],
    records: &[RestoreTxAnchor],
    operation_id: &str,
    tx_dir_name: &str,
    live_meta_sha256: &str,
    live_journal_sha256: &str,
) -> Result<AnchorVerifyOutcome, PortableOsError> {
    if records.is_empty() {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: off-volume restore anchor log missing/empty for `{operation_id}`."
        )));
    }
    let matching: Vec<&RestoreTxAnchor> = records
        .iter()
        .filter(|a| a.operation_id == operation_id)
        .collect();
    if matching.is_empty() {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: no authenticated off-volume anchor record found for restore operation `{operation_id}`."
        )));
    }
    let first = matching[0];
    let mut prev_seq = 0u64;
    let mut prev_state: Option<&str> = None;
    for anchor in &matching {
        let expected_mac = compute_anchor_mac(key, anchor);
        if !portableos_core::constant_time_eq(
            &expected_mac.to_ascii_lowercase(),
            &anchor.mac_hex.trim().to_ascii_lowercase(),
        ) {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: off-volume anchor HMAC verification FAILED for `{operation_id}` (tampered anchor)."
            )));
        }
        if anchor.tx_dir_name != tx_dir_name {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: anchor for `{operation_id}` belongs to `{}` (not `{tx_dir_name}`).",
                anchor.tx_dir_name
            )));
        }
        if anchor.tx_dir_name != first.tx_dir_name
            || !anchor.target_root.eq_ignore_ascii_case(&first.target_root)
            || anchor.disk_unique_id != first.disk_unique_id
            || !anchor.meta_sha256.eq_ignore_ascii_case(&first.meta_sha256)
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: conflicting anchor records detected for `{operation_id}`."
            )));
        }
        if anchor.seq <= prev_seq {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: non-monotonic anchor sequence detected for `{operation_id}`."
            )));
        }
        if let Some(ps) = prev_state {
            if !is_valid_anchor_transition(ps, &anchor.state) {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: illegal anchor transition `{ps}` -> `{}` for `{operation_id}`.",
                    anchor.state
                )));
            }
        }
        prev_seq = anchor.seq;
        prev_state = Some(&anchor.state);
    }
    let latest = matching[matching.len() - 1];
    if latest.state == "retired" {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: restore transaction `{operation_id}` is already RETIRED — refusing resurrection of a stale/replayed transaction directory."
        )));
    }
    if latest.state == "completed" && latest.pending_journal_sha256.is_some() {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: completed restore anchor for `{operation_id}` must not carry a dangling pending journal digest."
        )));
    }
    if !portableos_core::constant_time_eq(
        &latest.meta_sha256.to_ascii_lowercase(),
        &live_meta_sha256.to_ascii_lowercase(),
    ) {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: `tx-meta.json` SHA-256 does not match authenticated anchor for `{operation_id}`."
        )));
    }
    let live_j = live_journal_sha256.to_ascii_lowercase();
    if portableos_core::constant_time_eq(&latest.journal_sha256.to_ascii_lowercase(), &live_j) {
        return Ok(AnchorVerifyOutcome::Committed);
    }
    if let Some(pending) = latest.pending_journal_sha256.as_deref() {
        if portableos_core::constant_time_eq(&pending.to_ascii_lowercase(), &live_j) {
            return Ok(AnchorVerifyOutcome::PendingReconciled);
        }
    }
    Err(PortableOsError::SafetyViolation(format!(
        "RecoveryRequired: `journal.jsonl` SHA-256 does not match authenticated anchor (or pre-authorized two-phase pending digest) for `{operation_id}` (journal tampering detected)."
    )))
}

fn verify_restore_tx_anchor(
    operation_id: &str,
    tx_dir_name: &str,
    live_meta_sha256: &str,
    live_journal_sha256: &str,
) -> Result<AnchorVerifyOutcome, PortableOsError> {
    let key_path = restore_tx_anchor_key_path();
    reject_reparse_path(&key_path, "anchor key")?;
    if !key_path.is_file() {
        return Err(PortableOsError::SafetyViolation(
            "RecoveryRequired: off-volume anchor key missing — refusing unauthenticated recovery."
                .to_string(),
        ));
    }
    let key = load_or_create_anchor_key()?;
    let path = restore_tx_anchors_path();
    let records = load_anchor_records(&path)?;
    verify_anchor_records(
        &key,
        &records,
        operation_id,
        tx_dir_name,
        live_meta_sha256,
        live_journal_sha256,
    )
}

/// Discovered incomplete restore transaction surfaced to the UI on startup.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncompleteRestoreTx {
    pub tx_dir_name: String,
    pub target_root: String,
    pub disk_number: Option<u32>,
    pub disk_model: Option<String>,
    pub record_count: usize,
    pub affected_files: usize,
    pub tx_completed: bool,
    pub journal_valid: bool,
    pub meta_sha256: Option<String>,
    pub journal_sha256: Option<String>,
    pub status_summary: String,
}

/// Resolves a mounted drive root to a single unambiguous physical disk (fails closed on 0 or >1 matches).
fn resolve_unambiguous_disk_for_root(
    disks: &[DiskInfo],
    root: &std::path::Path,
) -> Result<DiskInfo, PortableOsError> {
    let ch = root
        .to_string_lossy()
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
        .ok_or_else(|| {
            PortableOsError::InvalidInput(format!("Invalid drive root `{}`.", root.display()))
        })?;
    let matches: Vec<&DiskInfo> = disks
        .iter()
        .filter(|dk| {
            dk.partitions.iter().any(|p| {
                p.drive_letter
                    .as_deref()
                    .and_then(|s| s.trim().chars().next())
                    .map(|c| c.to_ascii_uppercase())
                    == Some(ch)
            })
        })
        .collect();
    match matches.as_slice() {
        [single] => Ok((*single).clone()),
        [] => Err(PortableOsError::DiskIdentityMismatch(format!(
            "Refusing restore operation: destination `{}` could not be mapped to a verified physical disk.",
            root.display()
        ))),
        _ => Err(PortableOsError::DiskIdentityMismatch(format!(
            "Refusing restore operation: destination `{}` matched {} physical disks (ambiguous identity).",
            root.display(),
            matches.len()
        ))),
    }
}

/// Scans all mounted non-system drive roots for incomplete `.xivig-restore-tx-*` WAL journals.
#[tauri::command]
pub async fn scan_incomplete_restore_txs() -> Result<Vec<IncompleteRestoreTx>, PortableOsError> {
    tauri::async_runtime::spawn_blocking(|| {
        let disks = WindowsReadOnlyStorageBackend.list_disks()?;
        let mut found = Vec::new();
        for disk in &disks {
            if !disk.is_selectable_target() {
                continue;
            }
            for part in &disk.partitions {
                let Some(ref raw_letter) = part.drive_letter else {
                    continue;
                };
                let Some(ch) = raw_letter.trim().chars().next() else {
                    continue;
                };
                let root_str = format!(r"{}:\", ch.to_ascii_uppercase());
                let Ok(root) = validate_live_non_system_root(&root_str) else {
                    continue;
                };
                let tx_dirs = scan_incomplete_restore_transactions(&root)?;
                for tx_dir in tx_dirs {
                    let sum = inspect_restore_transaction(&root, &tx_dir);
                    let meta_sha256 =
                        portableos_core::sha256_file_hex(&tx_dir.join("tx-meta.json")).ok();
                    let journal_sha256 =
                        portableos_core::sha256_file_hex(&tx_dir.join("journal.jsonl")).ok();
                    found.push(IncompleteRestoreTx {
                        tx_dir_name: sum.tx_dir_name,
                        target_root: sum.target_root,
                        disk_number: Some(disk.fingerprint.disk_number),
                        disk_model: Some(disk.fingerprint.model.clone()),
                        record_count: sum.record_count,
                        affected_files: sum.affected_files,
                        tx_completed: sum.tx_completed,
                        journal_valid: sum.journal_valid,
                        meta_sha256,
                        journal_sha256,
                        status_summary: sum.status_summary,
                    });
                }
            }
        }
        Ok(found)
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("restore tx scan failed: {err}")))?
}

/// Reconciles and recovers a single incomplete `.xivig-restore-tx-*` journal on `dst_drive_root`.
/// Both scan-time digests (`expected_meta_sha256`, `expected_journal_sha256`) and the
/// HMAC-authenticated off-volume anchor are MANDATORY (Rev 7 P0-1, P0-2, P0-3).
#[tauri::command]
pub async fn recover_restore_tx(
    dst_drive_root: String,
    tx_dir_name: String,
    expected_meta_sha256: String,
    expected_journal_sha256: String,
) -> Result<String, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        if !tx_dir_name.starts_with(".xivig-restore-tx-")
            || tx_dir_name.contains(['/', '\\'])
            || tx_dir_name.contains("..")
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "Invalid restore transaction directory name `{tx_dir_name}`."
            )));
        }
        let root = validate_live_non_system_root(&dst_drive_root)?;
        let disks = WindowsReadOnlyStorageBackend.list_disks()?;
        let target_disk = resolve_unambiguous_disk_for_root(&disks, &root)?;
        let tx_dir = root.join(&tx_dir_name);
        let tx_meta_fs = std::fs::symlink_metadata(&tx_dir).map_err(|e| {
            PortableOsError::InvalidInput(format!(
                "Restore transaction directory not found or unreadable: `{}` ({e}).",
                tx_dir.display()
            ))
        })?;
        if portableos_security::is_reparse_or_symlink(&tx_meta_fs) || !tx_meta_fs.is_dir() {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: refusing symlink/junction/reparse restore tx dir `{}`.",
                tx_dir.display()
            )));
        }
        // P0 Findings 1, 3 & P1 Finding 7: Mandatory tx-meta.json, exact disk+partition+root binding,
        // off-volume anchor check, AND scan-to-recover TOCTOU SHA-256 verification!
        let meta = read_restore_tx_metadata(&tx_dir)?.ok_or_else(|| {
            PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: `{}` is missing mandatory `tx-meta.json` identity metadata.",
                tx_dir.display()
            ))
        })?;
        let exp_m = expected_meta_sha256.trim();
        let exp_j = expected_journal_sha256.trim();
        if exp_m.len() != 64 || !exp_m.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(PortableOsError::SafetyViolation(
                "RecoveryRequired: missing or malformed mandatory `expected_meta_sha256` from recovery scan."
                    .to_string(),
            ));
        }
        if exp_j.len() != 64 || !exp_j.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(PortableOsError::SafetyViolation(
                "RecoveryRequired: missing or malformed mandatory `expected_journal_sha256` from recovery scan."
                    .to_string(),
            ));
        }
        let live_meta_sha = portableos_core::sha256_file_hex(&tx_dir.join("tx-meta.json"))?;
        let live_journal_sha = portableos_core::sha256_file_hex(&tx_dir.join("journal.jsonl"))?;
        if !portableos_core::constant_time_eq(
            &live_meta_sha.to_ascii_lowercase(),
            &exp_m.to_ascii_lowercase(),
        ) {
            return Err(PortableOsError::SafetyViolation(
                "RecoveryRequired: `tx-meta.json` changed since recovery scan; rescan before recovering."
                    .to_string(),
            ));
        }
        if !portableos_core::constant_time_eq(
            &live_journal_sha.to_ascii_lowercase(),
            &exp_j.to_ascii_lowercase(),
        ) {
            return Err(PortableOsError::SafetyViolation(
                "RecoveryRequired: `journal.jsonl` changed since recovery scan; rescan before recovering."
                    .to_string(),
            ));
        }
        let ch = root
            .to_string_lossy()
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase());
        let live_part_guid = target_disk.partitions.iter().find_map(|p| {
            let pl = p
                .drive_letter
                .as_deref()
                .and_then(|s| s.trim().chars().next())
                .map(|c| c.to_ascii_uppercase());
            if pl == ch {
                p.partition_guid.as_deref()
            } else {
                None
            }
        });
        verify_restore_tx_disk_binding(
            &meta,
            &target_disk.fingerprint.unique_id,
            target_disk.fingerprint.serial.as_deref(),
            target_disk.fingerprint.capacity_bytes,
            live_part_guid,
            Some(&root.to_string_lossy()),
        )?;
        // Rev 7 P0-1 & P0-3: Off-volume HMAC-authenticated anchor is ALWAYS mandatory (fail closed)!
        verify_restore_tx_anchor(
            &meta.operation_id,
            &tx_dir_name,
            &live_meta_sha,
            &live_journal_sha,
        )?;
        let op_id = format!("rst-rec-{}", sample_timestamp_utc().replace(':', "-"));
        persist_operation_checkpoint_required(
            &op_id,
            "restore-recovery",
            None,
            &target_disk.fingerprint,
            OperationCheckpointKind::RestoreCommitStarted,
            "Reconciling incomplete restore WAL journal against destination filesystem.",
            None,
        )?;
        match recover_restore_transaction(&root, &tx_dir) {
            Ok(recovered) => {
                if let Err(cp_err) = persist_operation_checkpoint_required(
                    &op_id,
                    "restore-recovery",
                    None,
                    &target_disk.fingerprint,
                    OperationCheckpointKind::RestoreRecovered,
                    "Restore WAL reconciled and transaction cleaned up.",
                    None,
                ) {
                    let warn_msg = format!(
                        "Filesystem recovered {recovered} file(s) on `{}`, but mandatory completion checkpoint failed: {cp_err}",
                        root.display()
                    );
                    multiboot_audit_record(
                        &op_id,
                        &root.to_string_lossy(),
                        "Restore Recovery",
                        "recovery-completed-checkpoint-failed",
                        false,
                        &warn_msg,
                    );
                    return Err(PortableOsError::StorageReadError(warn_msg));
                }
                let msg = format!(
                    "Recovered {recovered} file(s) and cleaned up `{tx_dir_name}` on `{}`.",
                    root.display()
                );
                multiboot_audit_record(
                    &op_id,
                    &root.to_string_lossy(),
                    "Restore Recovery",
                    "completed",
                    false,
                    &msg,
                );
                Ok(msg)
            }
            Err(err) => {
                let mut msg = err.to_string();
                if let Err(cp_err) = persist_operation_checkpoint_required(
                    &op_id,
                    "restore-recovery",
                    None,
                    &target_disk.fingerprint,
                    OperationCheckpointKind::OperationFailed,
                    "Transaction directory retained for manual recovery.",
                    Some(msg.clone()),
                ) {
                    msg = format!("{msg} | checkpoint error: {cp_err}");
                }
                multiboot_audit_record(
                    &op_id,
                    &root.to_string_lossy(),
                    "Restore Recovery",
                    "recovery-required",
                    false,
                    &msg,
                );
                Err(err)
            }
        }
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("restore recovery failed: {err}")))?
}

#[tauri::command]
pub async fn restore_drive_backup(
    app: tauri::AppHandle,
    zip_path: String,
    dst_drive_root: String,
    verify: bool,
    dry_run: bool,
) -> Result<BackupRestoreReport, PortableOsError> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = validate_live_non_system_root(&dst_drive_root)?;
        let op_id = format!("rst-{}", sample_timestamp_utc().replace(':', "-"));
        let target_fp = if !dry_run {
            // Finding 8 & P1: Fail closed on missing OR ambiguous physical disk mapping for restore!
            let disks = WindowsReadOnlyStorageBackend.list_disks()?;
            let target_disk = resolve_unambiguous_disk_for_root(&disks, &root)?;
            persist_operation_checkpoint_required(
                &op_id,
                "backup-restore",
                None,
                &target_disk.fingerprint,
                OperationCheckpointKind::OperationApproved,
                "If interrupted during commit, replay `.xivig-restore-tx-*/journal.jsonl`.",
                None,
            )?;
            Some(target_disk.fingerprint)
        } else {
            None
        };
        let tx_binding = target_fp.as_ref().map(|fp| {
            let archive_sha =
                portableos_core::sha256_file_hex(std::path::Path::new(zip_path.trim())).ok();
            let part_guid = root
                .to_string_lossy()
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase())
                .and_then(|ch| {
                    WindowsReadOnlyStorageBackend
                        .list_disks()
                        .ok()
                        .and_then(|list| {
                            list.into_iter()
                                .find(|d| d.fingerprint.unique_id == fp.unique_id)
                                .and_then(|d| {
                                    d.partitions.into_iter().find_map(|p| {
                                        let pl = p
                                            .drive_letter
                                            .as_deref()
                                            .and_then(|s| s.trim().chars().next())
                                            .map(|c| c.to_ascii_uppercase());
                                        if pl == Some(ch) {
                                            p.partition_guid
                                        } else {
                                            None
                                        }
                                    })
                                })
                        })
                });
            RestoreTxMetadata {
                operation_id: op_id.clone(),
                target_root: root.to_string_lossy().to_string(),
                disk_unique_id: fp.unique_id.clone(),
                disk_serial: fp.serial.clone(),
                disk_capacity_bytes: fp.capacity_bytes,
                partition_guid: part_guid,
                archive_sha256: archive_sha,
                expected_files: Vec::new(),
                original_hashes: std::collections::BTreeMap::new(),
                replacement_hashes: std::collections::BTreeMap::new(),
                created_utc: sample_timestamp_utc(),
            }
        });
        let mut last_anchor: Option<(RestoreTxMetadata, String, String, String)> = None;
        let mut anchor_hook = |meta: &RestoreTxMetadata,
                               tx_dir_name: &str,
                               meta_sha: &str,
                               journal_sha: &str,
                               pending_journal_sha: Option<&str>,
                               state: &str|
         -> Result<(), PortableOsError> {
            persist_restore_tx_anchor(RestoreTxAnchor {
                operation_id: meta.operation_id.clone(),
                tx_dir_name: tx_dir_name.to_string(),
                seq: 0,
                state: state.to_string(),
                target_root: meta.target_root.clone(),
                disk_unique_id: meta.disk_unique_id.clone(),
                meta_sha256: meta_sha.to_string(),
                journal_sha256: journal_sha.to_string(),
                pending_journal_sha256: pending_journal_sha.map(str::to_string),
                created_utc: sample_timestamp_utc(),
                mac_hex: String::new(),
            })?;
            last_anchor = Some((
                meta.clone(),
                tx_dir_name.to_string(),
                meta_sha.to_string(),
                journal_sha.to_string(),
            ));
            Ok(())
        };
        let result = restore_drive_backup_root_with_two_phase_anchor(
            std::path::Path::new(zip_path.trim()),
            &root,
            verify,
            dry_run,
            tx_binding.as_ref(),
            &mut anchor_hook,
            |p| {
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: p.stage,
                        percent: p.percent,
                        bytes_done: p.bytes_done,
                        total_bytes: p.total_bytes,
                        speed_mbps: p.speed_mbps,
                        eta_seconds: p.eta_seconds,
                        message: p.message,
                        done: false,
                        error: None,
                    },
                );
            },
        );
        match &result {
            Ok(report) => {
                if let Some((meta, tx_dir_name, meta_sha, journal_sha)) = last_anchor.take() {
                    if !dry_run && !root.join(&tx_dir_name).exists() {
                        persist_restore_tx_anchor(RestoreTxAnchor {
                            operation_id: meta.operation_id,
                            tx_dir_name,
                            seq: 0,
                            state: "retired".to_string(),
                            target_root: meta.target_root,
                            disk_unique_id: meta.disk_unique_id,
                            meta_sha256: meta_sha,
                            journal_sha256: journal_sha,
                            pending_journal_sha256: None,
                            created_utc: sample_timestamp_utc(),
                            mac_hex: String::new(),
                        })?;
                    }
                }
                if let Some(ref fp) = target_fp {
                    if let Err(cp_err) = persist_operation_checkpoint_required(
                        &op_id,
                        "backup-restore",
                        None,
                        fp,
                        OperationCheckpointKind::RestoreCommitted,
                        "Restore completed and WAL transaction finalized.",
                        None,
                    ) {
                        let warn_msg = format!(
                            "Restore completed on `{}`, but mandatory final checkpoint failed: {cp_err}",
                            root.display()
                        );
                        multiboot_audit_record(
                            &op_id,
                            &root.to_string_lossy(),
                            "USB Restore",
                            "restore-completed-checkpoint-failed",
                            dry_run,
                            &warn_msg,
                        );
                        return Err(PortableOsError::StorageReadError(warn_msg));
                    }
                }
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: "complete".to_string(),
                        percent: 100.0,
                        bytes_done: report.total_bytes,
                        total_bytes: report.total_bytes,
                        speed_mbps: None,
                        eta_seconds: Some(0),
                        message: report.summary.clone(),
                        done: true,
                        error: None,
                    },
                );
                multiboot_audit_record(
                    &op_id,
                    &root.to_string_lossy(),
                    "USB Restore",
                    if report.mismatched_files.is_empty() {
                        "completed"
                    } else {
                        "recovery-required"
                    },
                    dry_run,
                    &report.summary,
                );
            }
            Err(err) => {
                let mut msg = err.to_string();
                if let Some(ref fp) = target_fp {
                    if let Err(cp_err) = persist_operation_checkpoint_required(
                        &op_id,
                        "backup-restore",
                        None,
                        fp,
                        OperationCheckpointKind::OperationFailed,
                        "Check for `.xivig-restore-tx-*` journal and run Restore Recovery.",
                        Some(msg.clone()),
                    ) {
                        msg = format!("{msg} | checkpoint error: {cp_err}");
                    }
                }
                let _ = app.emit(
                    BACKUP_PROGRESS_EVENT,
                    BackupProgressEvent {
                        stage: "failed".to_string(),
                        percent: 0.0,
                        bytes_done: 0,
                        total_bytes: 0,
                        speed_mbps: None,
                        eta_seconds: None,
                        message: msg.clone(),
                        done: true,
                        error: Some(msg),
                    },
                );
            }
        }
        result
    })
    .await
    .map_err(|err| PortableOsError::StorageReadError(format!("backup restore failed: {err}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_simulated_fixture_images_from_real_deployment() {
        for fixture in simulated_images() {
            assert!(
                ensure_not_simulated_image(&fixture).is_err(),
                "fixture `{}` must be blocked from real execution",
                fixture.id
            );
        }
    }

    #[test]
    fn anchor_mac_detects_tampered_meta_or_journal_and_wrong_key() {
        let key_a = [0x11u8; 32];
        let key_b = [0x22u8; 32];
        let mut anchor = RestoreTxAnchor {
            operation_id: "rst-1".to_string(),
            tx_dir_name: ".xivig-restore-tx-1".to_string(),
            seq: 1,
            state: "active".to_string(),
            target_root: r"E:\".to_string(),
            disk_unique_id: "UID-1".to_string(),
            meta_sha256: "a".repeat(64),
            journal_sha256: "b".repeat(64),
            pending_journal_sha256: None,
            created_utc: "unix:1700000000".to_string(),
            mac_hex: String::new(),
        };
        anchor.mac_hex = compute_anchor_mac(&key_a, &anchor);
        assert_eq!(anchor.mac_hex, compute_anchor_mac(&key_a, &anchor));
        assert_ne!(anchor.mac_hex, compute_anchor_mac(&key_b, &anchor));

        let mut tampered_j = anchor.clone();
        tampered_j.journal_sha256 = "c".repeat(64);
        assert_ne!(anchor.mac_hex, compute_anchor_mac(&key_a, &tampered_j));

        let mut tampered_m = anchor.clone();
        tampered_m.meta_sha256 = "d".repeat(64);
        assert_ne!(anchor.mac_hex, compute_anchor_mac(&key_a, &tampered_m));

        let mut advance = anchor.clone();
        advance.seq = 2;
        advance.journal_sha256 = "e".repeat(64);
        assert!(validate_anchor_lifecycle_append(&[anchor.clone()], &advance).is_ok());

        let mut wrong_dir = advance.clone();
        wrong_dir.tx_dir_name = ".xivig-restore-tx-2".to_string();
        assert!(validate_anchor_lifecycle_append(&[anchor.clone()], &wrong_dir).is_err());

        let mut non_mono = advance.clone();
        non_mono.seq = 1;
        assert!(validate_anchor_lifecycle_append(&[anchor.clone()], &non_mono).is_err());

        let mut retired = advance.clone();
        retired.state = "retired".to_string();
        let mut resurrect = retired.clone();
        resurrect.seq = 3;
        resurrect.state = "active".to_string();
        assert!(validate_anchor_lifecycle_append(&[anchor.clone(), retired], &resurrect).is_err());

        // Strict transition matrix: completed -> retired allowed; completed -> active/completed rejected.
        let mut completed = anchor.clone();
        completed.seq = 2;
        completed.state = "completed".to_string();
        assert!(validate_anchor_lifecycle_append(&[anchor.clone()], &completed).is_ok());

        let mut back_to_active = completed.clone();
        back_to_active.seq = 3;
        back_to_active.state = "active".to_string();
        assert!(validate_anchor_lifecycle_append(
            &[anchor.clone(), completed.clone()],
            &back_to_active
        )
        .is_err());

        let mut dup_completed = completed.clone();
        dup_completed.seq = 3;
        assert!(validate_anchor_lifecycle_append(
            &[anchor.clone(), completed.clone()],
            &dup_completed
        )
        .is_err());

        let mut retire_after_done = completed.clone();
        retire_after_done.seq = 3;
        retire_after_done.state = "retired".to_string();
        assert!(
            validate_anchor_lifecycle_append(&[anchor.clone(), completed], &retire_after_done)
                .is_ok()
        );

        // Initial record cannot jump straight to completed.
        let mut init_completed = anchor.clone();
        init_completed.state = "completed".to_string();
        assert!(validate_anchor_lifecycle_append(&[], &init_completed).is_err());

        // active -> recovery-required -> completed -> retired is valid.
        let mut rec_req = anchor.clone();
        rec_req.seq = 2;
        rec_req.state = "recovery-required".to_string();
        assert!(validate_anchor_lifecycle_append(&[anchor], &rec_req).is_ok());
    }

    #[test]
    fn two_phase_anchor_reconciles_exact_wal_crash_window_and_blocks_tamper() {
        let key = [0x42u8; 32];
        let meta_sha = "a".repeat(64);
        let j_prev = "1".repeat(64);
        let j_next = "2".repeat(64);
        let j_tampered = "f".repeat(64);

        // Phase A (prepare): commits prev digest while HMAC-authorizing exact pending digest.
        let mut prepared = RestoreTxAnchor {
            operation_id: "rst-2p".to_string(),
            tx_dir_name: ".xivig-restore-tx-2p".to_string(),
            seq: 1,
            state: "active".to_string(),
            target_root: r"E:\".to_string(),
            disk_unique_id: "UID-2P".to_string(),
            meta_sha256: meta_sha.clone(),
            journal_sha256: j_prev.clone(),
            pending_journal_sha256: Some(j_next.clone()),
            created_utc: "unix:1700000100".to_string(),
            mac_hex: String::new(),
        };
        prepared.mac_hex = compute_anchor_mac(&key, &prepared);

        // Crash before Phase B WAL flush -> matches committed `j_prev`.
        assert_eq!(
            verify_anchor_records(
                &key,
                &[prepared.clone()],
                "rst-2p",
                ".xivig-restore-tx-2p",
                &meta_sha,
                &j_prev
            )
            .unwrap(),
            AnchorVerifyOutcome::Committed
        );

        // Crash AFTER Phase B WAL flush, BEFORE Phase C anchor commit -> matches pending `j_next`.
        assert_eq!(
            verify_anchor_records(
                &key,
                &[prepared.clone()],
                "rst-2p",
                ".xivig-restore-tx-2p",
                &meta_sha,
                &j_next
            )
            .unwrap(),
            AnchorVerifyOutcome::PendingReconciled
        );

        // Any tampered / truncated / inserted WAL digest MUST fail closed.
        assert!(verify_anchor_records(
            &key,
            &[prepared.clone()],
            "rst-2p",
            ".xivig-restore-tx-2p",
            &meta_sha,
            &j_tampered
        )
        .is_err());

        // Tampering pending_journal_sha256 without key MUST break v3 HMAC.
        let mut forged_pending = prepared.clone();
        forged_pending.pending_journal_sha256 = Some(j_tampered.clone());
        assert!(verify_anchor_records(
            &key,
            &[forged_pending],
            "rst-2p",
            ".xivig-restore-tx-2p",
            &meta_sha,
            &j_tampered
        )
        .is_err());

        // Phase C (commit): advances journal_sha256 to j_next and clears pending.
        let mut committed = prepared.clone();
        committed.seq = 2;
        committed.journal_sha256 = j_next.clone();
        committed.pending_journal_sha256 = None;
        committed.mac_hex = compute_anchor_mac(&key, &committed);
        assert_eq!(
            verify_anchor_records(
                &key,
                &[prepared.clone(), committed.clone()],
                "rst-2p",
                ".xivig-restore-tx-2p",
                &meta_sha,
                &j_next
            )
            .unwrap(),
            AnchorVerifyOutcome::Committed
        );
        // Rolling journal back to `j_prev` after Phase C MUST fail closed!
        assert!(verify_anchor_records(
            &key,
            &[prepared.clone(), committed.clone()],
            "rst-2p",
            ".xivig-restore-tx-2p",
            &meta_sha,
            &j_prev
        )
        .is_err());

        // Terminal `completed` state MUST NOT carry a dangling pending_journal_sha256!
        let mut bad_completed = committed;
        bad_completed.seq = 3;
        bad_completed.state = "completed".to_string();
        bad_completed.pending_journal_sha256 = Some(j_tampered.clone());
        bad_completed.mac_hex = compute_anchor_mac(&key, &bad_completed);
        assert!(verify_anchor_records(
            &key,
            &[prepared, bad_completed],
            "rst-2p",
            ".xivig-restore-tx-2p",
            &meta_sha,
            &j_tampered
        )
        .is_err());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_seals_and_unseals_anchor_key_and_rejects_tamper() {
        let key_hex = portableos_core::csprng_hex::<32>().unwrap();
        let sealed = dpapi_protect_current_user(&key_hex).unwrap();
        assert!(sealed.starts_with(DPAPI_KEY_PREFIX));
        assert!(!sealed.contains(&key_hex));
        let opened = dpapi_unprotect_current_user(&sealed).unwrap();
        assert_eq!(opened, key_hex);
        assert_eq!(parse_hex_key_32(&opened).unwrap().len(), 32);

        // Tampered ciphertext must fail closed.
        let mut bad = sealed;
        bad.push('A');
        assert!(dpapi_unprotect_current_user(&bad).is_err());
    }
}
