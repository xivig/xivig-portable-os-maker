//! Interrupted deployment checkpoint tracking and recovery classification
//! (Phase 5 — Topics 35–36, Safety Rule 9).

use portableos_errors::PortableOsError;
use portableos_models::DiskFingerprint;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

/// Typed operation-specific checkpoint stages (P1 Finding 9) so restore, Ventoy, partition,
/// and migration jobs never overload OS deployment stage names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationCheckpointKind {
    OperationApproved,
    PreWriteCheckpoint,
    ExecutionStarted,
    BackupScanning,
    BackupArchiveWritten,
    BackupVerified,
    RestoreStaging,
    RestoreCommitStarted,
    RestoreCommitted,
    RestoreRecovered,
    VentoyStaged,
    VentoyBootloaderWriting,
    VentoyVerified,
    PartitioningStarted,
    PartitionLayoutChanged,
    PartitionVerified,
    MigrationPartitioningStarted,
    MigrationPartitioningCompleted,
    MigrationFileCopyCompleted,
    MigrationVerified,
    RawCloneStarted,
    RawCloneCopyCompleted,
    RawCloneVerified,
    BootVerificationFailed,
    OperationFailed,
}

impl OperationCheckpointKind {
    pub fn disk_may_be_modified(self) -> bool {
        !matches!(
            self,
            Self::OperationApproved
                | Self::PreWriteCheckpoint
                | Self::BackupScanning
                | Self::BackupArchiveWritten
                | Self::BackupVerified
                | Self::RestoreStaging
                | Self::RestoreRecovered
                | Self::VentoyStaged
                | Self::VentoyVerified
                | Self::PartitioningStarted
                | Self::PartitionVerified
                | Self::MigrationPartitioningStarted
                | Self::MigrationVerified
                | Self::RawCloneStarted
                | Self::RawCloneVerified
        )
    }
}

/// Generic operation-specific recovery record (P1 Finding 8) so backup, restore, Ventoy,
/// partition, and migration jobs never overload `DeploymentCheckpoint`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationCheckpoint {
    pub operation_id: String,
    pub operation_type: String,
    pub source_fingerprint: Option<DiskFingerprint>,
    pub target_fingerprint: DiskFingerprint,
    pub stage: OperationCheckpointKind,
    pub disk_may_be_modified: bool,
    pub error_summary: Option<String>,
    pub recovery_hint: String,
    pub timestamp_utc: String,
}

/// Appends and fsyncs a durable `OperationCheckpoint` record to `path` (JSONL).
pub fn record_operation_checkpoint(
    path: &Path,
    checkpoint: &OperationCheckpoint,
) -> Result<(), PortableOsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed to create op checkpoint dir `{}`: {e}",
                parent.display()
            ))
        })?;
    }
    let mut line = serde_json::to_string(checkpoint).map_err(|e| {
        PortableOsError::ParseError(format!("serialize operation checkpoint failed: {e}"))
    })?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed to open op checkpoint log `{}`: {e}",
                path.display()
            ))
        })?;
    file.write_all(line.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| {
            PortableOsError::StorageReadError(format!("failed to flush op checkpoint record: {e}"))
        })
}

/// Structured post-operation verification evidence (P1 Finding 10) linking the approved
/// plan digest to a SHA-256 digest of the refreshed live post-operation disk inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationVerificationRecord {
    pub operation_id: String,
    pub target_fingerprint: DiskFingerprint,
    pub expected_plan_digest: String,
    pub actual_inventory_digest: String,
    pub verified: bool,
    pub mismatches: Vec<String>,
    pub timestamp_utc: String,
}

/// Appends and fsyncs a structured post-operation `OperationVerificationRecord` (JSONL).
pub fn record_verification_record(
    path: &Path,
    record: &OperationVerificationRecord,
) -> Result<(), PortableOsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed to create verification dir `{}`: {e}",
                parent.display()
            ))
        })?;
    }
    let mut line = serde_json::to_string(record).map_err(|e| {
        PortableOsError::ParseError(format!("serialize verification record failed: {e}"))
    })?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed to open verification log `{}`: {e}",
                path.display()
            ))
        })?;
    file.write_all(line.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| {
            PortableOsError::StorageReadError(format!("failed to flush verification record: {e}"))
        })
}

/// Last durable stage reached before a deployment finished or was interrupted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeploymentStage {
    IdentityRevalidated,
    PartitionTableModified,
    PartitionsFormatted,
    ImageApplied,
    BootloaderConfigured,
    RecoveryConfigured,
    VerifiedComplete,
}

/// End-to-end operation state machine required across Workstream F destructive jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationLifecycleState {
    Draft,
    Inspecting,
    Planned,
    AwaitingApproval,
    Approved,
    Revalidating,
    Executing,
    Verifying,
    Completed,
    RecoveryRequired,
}

impl OperationLifecycleState {
    /// Returns `true` only for legal forward transitions (or interruption/mismatch to `RecoveryRequired`).
    pub fn can_transition_to(self, next: Self) -> bool {
        use OperationLifecycleState::*;
        matches!(
            (self, next),
            (Draft, Inspecting)
                | (Inspecting, Planned)
                | (Planned, AwaitingApproval)
                | (AwaitingApproval, Approved)
                | (Approved, Revalidating)
                | (Revalidating, Executing)
                | (Executing, Verifying)
                | (Verifying, Completed)
                | (Executing, RecoveryRequired)
                | (Verifying, RecoveryRequired)
        )
    }

    /// Cancellation is safe only before writes begin; during `Executing`/`Verifying` callers must
    /// stop only at a safe checkpoint and record `RecoveryRequired` if state may be modified.
    pub fn can_cancel_safely(self) -> bool {
        use OperationLifecycleState::*;
        matches!(
            self,
            Draft | Inspecting | Planned | AwaitingApproval | Approved | Revalidating
        )
    }
}

/// Safe recommended action when resuming after an interrupted deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecoveryAction {
    SafeToRestartCleanly,
    MustReapplyImage,
    RepairBootloaderOnly,
    NoRecoveryNeeded,
}

/// Durable checkpoint persisted during deployment for crash/unplug recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentCheckpoint {
    pub job_id: String,
    pub plan_id: String,
    pub target_fingerprint: DiskFingerprint,
    pub last_stage: DeploymentStage,
    pub disk_may_be_modified: bool,
    pub error_summary: Option<String>,
    pub timestamp_utc: String,
}

/// Actionable diagnosis generated from an interrupted checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryDiagnosis {
    pub job_id: String,
    pub target_model: String,
    pub disk_may_be_modified: bool,
    pub recommended_action: RecoveryAction,
    pub explanation: String,
}

/// Safety Rule 9: classifies any interruption after `PartitionTableModified` as partially modified.
pub fn diagnose_interruption(checkpoint: &DeploymentCheckpoint) -> RecoveryDiagnosis {
    let (action, explanation, disk_may_be_modified) = match checkpoint.last_stage {
        DeploymentStage::IdentityRevalidated => (
            RecoveryAction::SafeToRestartCleanly,
            "Interrupted before any partition write occurred. Target disk was not modified."
                .to_string(),
            false,
        ),
        DeploymentStage::PartitionTableModified | DeploymentStage::PartitionsFormatted => (
            RecoveryAction::MustReapplyImage,
            "Target disk partition table or filesystems were modified before image apply completed. \
             Treat disk as partially modified and restart from a verified clean plan."
                .to_string(),
            true,
        ),
        DeploymentStage::ImageApplied => (
            RecoveryAction::RepairBootloaderOnly,
            "OS image was applied, but bootloader/WinRE configuration did not finish. \
             Verify OS files and re-run isolated BCDBoot + WinRE steps."
                .to_string(),
            true,
        ),
        DeploymentStage::BootloaderConfigured | DeploymentStage::RecoveryConfigured => (
            RecoveryAction::RepairBootloaderOnly,
            "Deployment stopped before final verification completed. Run full post-install verification."
                .to_string(),
            true,
        ),
        DeploymentStage::VerifiedComplete => (
            RecoveryAction::NoRecoveryNeeded,
            "Deployment completed and passed all verification checks.".to_string(),
            false,
        ),
    };

    RecoveryDiagnosis {
        job_id: checkpoint.job_id.clone(),
        target_model: checkpoint.target_fingerprint.model.clone(),
        disk_may_be_modified,
        recommended_action: action,
        explanation,
    }
}

/// Appends a durable deployment checkpoint record to `path` (one JSON object per line).
pub fn record_checkpoint(
    path: &Path,
    checkpoint: &DeploymentCheckpoint,
) -> Result<(), PortableOsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed to create checkpoint dir `{}`: {e}",
                parent.display()
            ))
        })?;
    }
    let mut line = serde_json::to_string(checkpoint)
        .map_err(|e| PortableOsError::ParseError(format!("serialize checkpoint failed: {e}")))?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed to open checkpoint log `{}`: {e}",
                path.display()
            ))
        })?;
    file.write_all(line.as_bytes()).map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to write checkpoint record: {e}"))
    })?;
    file.flush().map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to flush checkpoint record: {e}"))
    })
}

/// Loads the latest durable checkpoint for each `job_id` from `path`.
pub fn load_latest_checkpoints(path: &Path) -> Result<Vec<DeploymentCheckpoint>, PortableOsError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(path).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "failed to read checkpoint log `{}`: {e}",
            path.display()
        ))
    })?;
    let mut latest: HashMap<String, DeploymentCheckpoint> = HashMap::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cp: DeploymentCheckpoint = serde_json::from_str(trimmed).map_err(|e| {
            PortableOsError::ParseError(format!(
                "corrupt checkpoint record at line {}: {e}",
                idx + 1
            ))
        })?;
        latest.insert(cp.job_id.clone(), cp);
    }
    let mut out: Vec<DeploymentCheckpoint> = latest.into_values().collect();
    out.sort_by(|a, b| b.timestamp_utc.cmp(&a.timestamp_utc));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::BusType;

    fn sample_checkpoint(stage: DeploymentStage) -> DeploymentCheckpoint {
        DeploymentCheckpoint {
            job_id: "job-001".to_string(),
            plan_id: "plan-d1-img-win11-idx6".to_string(),
            target_fingerprint: DiskFingerprint {
                disk_number: 1,
                device_id: "\\\\.\\PHYSICALDRIVE1".to_string(),
                model: "Samsung SSD 850 EVO".to_string(),
                serial: Some("S2R6NX0H-SIM240".to_string()),
                capacity_bytes: 257_762_459_648,
                bus_type: BusType::Sata,
                unique_id: "uid-1".to_string(),
            },
            last_stage: stage,
            disk_may_be_modified: stage != DeploymentStage::IdentityRevalidated,
            error_summary: Some("Simulated USB disconnect".to_string()),
            timestamp_utc: "2026-12-25T02:45:00Z".to_string(),
        }
    }

    #[test]
    fn flags_partition_interruption_as_partially_modified() {
        let diag = diagnose_interruption(&sample_checkpoint(DeploymentStage::PartitionsFormatted));
        assert!(diag.disk_may_be_modified);
        assert_eq!(diag.recommended_action, RecoveryAction::MustReapplyImage);
    }

    #[test]
    fn recommends_bootloader_only_after_image_apply() {
        let diag = diagnose_interruption(&sample_checkpoint(DeploymentStage::ImageApplied));
        assert!(diag.disk_may_be_modified);
        assert_eq!(
            diag.recommended_action,
            RecoveryAction::RepairBootloaderOnly
        );
    }

    #[test]
    fn pre_write_interruption_is_clean() {
        let diag = diagnose_interruption(&sample_checkpoint(DeploymentStage::IdentityRevalidated));
        assert!(!diag.disk_may_be_modified);
        assert_eq!(
            diag.recommended_action,
            RecoveryAction::SafeToRestartCleanly
        );
    }

    #[test]
    fn persists_and_loads_latest_durable_checkpoint_per_job() {
        let dir = std::env::temp_dir().join(format!("xivig-cp-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("checkpoints.jsonl");

        record_checkpoint(
            &path,
            &sample_checkpoint(DeploymentStage::IdentityRevalidated),
        )
        .expect("first checkpoint");
        record_checkpoint(&path, &sample_checkpoint(DeploymentStage::ImageApplied))
            .expect("second checkpoint");

        let loaded = load_latest_checkpoints(&path).expect("load checkpoints");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].last_stage, DeploymentStage::ImageApplied);
        let diag = diagnose_interruption(&loaded[0]);
        assert_eq!(
            diag.recommended_action,
            RecoveryAction::RepairBootloaderOnly
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lifecycle_state_machine_enforces_transitions_and_safe_cancel() {
        use OperationLifecycleState::*;
        assert!(Draft.can_transition_to(Inspecting));
        assert!(Inspecting.can_transition_to(Planned));
        assert!(Planned.can_transition_to(AwaitingApproval));
        assert!(AwaitingApproval.can_transition_to(Approved));
        assert!(Approved.can_transition_to(Revalidating));
        assert!(Revalidating.can_transition_to(Executing));
        assert!(Executing.can_transition_to(Verifying));
        assert!(Verifying.can_transition_to(Completed));
        assert!(Executing.can_transition_to(RecoveryRequired));
        assert!(Verifying.can_transition_to(RecoveryRequired));

        // Illegal skips (e.g. Executing -> Completed without Verifying!) MUST fail.
        assert!(!Executing.can_transition_to(Completed));
        assert!(!Draft.can_transition_to(Executing));
        assert!(!Approved.can_transition_to(Executing));
        assert!(!RecoveryRequired.can_transition_to(Completed));

        assert!(Draft.can_cancel_safely());
        assert!(Revalidating.can_cancel_safely());
        assert!(!Executing.can_cancel_safely());
        assert!(!Verifying.can_cancel_safely());
    }

    #[test]
    fn typed_operation_checkpoints_classify_modification_state() {
        assert!(!OperationCheckpointKind::RestoreStaging.disk_may_be_modified());
        assert!(OperationCheckpointKind::RestoreCommitStarted.disk_may_be_modified());
        assert!(!OperationCheckpointKind::VentoyStaged.disk_may_be_modified());
        assert!(OperationCheckpointKind::VentoyBootloaderWriting.disk_may_be_modified());
        assert!(OperationCheckpointKind::PartitionLayoutChanged.disk_may_be_modified());
        assert!(OperationCheckpointKind::BootVerificationFailed.disk_may_be_modified());

        let dir = std::env::temp_dir().join(format!("xivig-opcp-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("op-checkpoints.jsonl");
        let rec = OperationCheckpoint {
            operation_id: "vtoy-1".to_string(),
            operation_type: "ventoy-install".to_string(),
            source_fingerprint: None,
            target_fingerprint: sample_checkpoint(DeploymentStage::IdentityRevalidated)
                .target_fingerprint,
            stage: OperationCheckpointKind::VentoyStaged,
            disk_may_be_modified: OperationCheckpointKind::VentoyStaged.disk_may_be_modified(),
            error_summary: None,
            recovery_hint: "Safe to retry before bootloader write.".to_string(),
            timestamp_utc: "2026-12-27T00:00:00Z".to_string(),
        };
        record_operation_checkpoint(&path, &rec).expect("op checkpoint flushed");
        assert!(path.is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verification_record_persists_and_checkpoint_fails_closed_on_invalid_path() {
        let dir = std::env::temp_dir().join(format!(
            "xivig-ver-rec-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let fp = sample_checkpoint(DeploymentStage::IdentityRevalidated).target_fingerprint;
        let ok_path = dir.join("ver.jsonl");
        let rec = OperationVerificationRecord {
            operation_id: "op-1".to_string(),
            target_fingerprint: fp.clone(),
            expected_plan_digest: "aaa".to_string(),
            actual_inventory_digest: "bbb".to_string(),
            verified: true,
            mismatches: Vec::new(),
            timestamp_utc: "2026-12-27T00:00:00Z".to_string(),
        };
        record_verification_record(&ok_path, &rec).unwrap();
        assert!(ok_path.is_file());

        // Passing an existing directory as the log file path MUST return Err (fail closed).
        let fail_cp = OperationCheckpoint {
            operation_id: "op-fail".to_string(),
            operation_type: "ventoy-install".to_string(),
            source_fingerprint: None,
            target_fingerprint: fp,
            stage: OperationCheckpointKind::VentoyVerified,
            disk_may_be_modified: false,
            error_summary: None,
            recovery_hint: "none".to_string(),
            timestamp_utc: "2026-12-27T00:00:00Z".to_string(),
        };
        assert!(record_operation_checkpoint(&dir, &fail_cp).is_err());
        assert!(record_verification_record(&dir, &rec).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
