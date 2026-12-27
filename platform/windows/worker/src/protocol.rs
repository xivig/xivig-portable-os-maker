use portableos_models::{DiskFingerprint, ImageMetadata, InstallMethod};
use portableos_security::{DestructiveApprovalToken, WorkerAuthEnvelope};
use serde::{Deserialize, Serialize};
#[cfg(any(
    feature = "os-migration-real",
    feature = "experimental-destructive-tools"
))]
use windows_engine::CloneMode;
#[cfg(feature = "partition-utility-real")]
use windows_engine::PartitionAction;
use windows_engine::WindowsOobeOptions;

/// Strictly minimal, untrusted intent payloads accepted by `xivig-os-worker.exe`.
///
/// Strict 1.0 scope: `CloneMigrate` and `PartitionOp` are compiled out unless
/// `--features experimental-destructive-tools` is explicitly enabled.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WorkerOperation {
    WindowsDeploy {
        target_fingerprint: DiskFingerprint,
        image_metadata: ImageMetadata,
        edition_index: u32,
        source_image_path: String,
        expected_sha256: Option<String>,
        install_method: InstallMethod,
        compact_os: bool,
        scratch_dir: Option<String>,
        #[serde(default)]
        oobe_options: Option<WindowsOobeOptions>,
        typed_confirmation: String,
    },
    VentoyInstall {
        target_fingerprint: DiskFingerprint,
        drive_root: String,
        ventoy_exe_path: String,
        expected_ventoy_sha256: String,
        fs_name: String,
        support_secure_boot: bool,
        update_only: bool,
    },
    #[cfg(any(
        feature = "os-migration-real",
        feature = "experimental-destructive-tools"
    ))]
    CloneMigrate {
        source_fingerprint: DiskFingerprint,
        target_fingerprint: DiskFingerprint,
        mode: CloneMode,
        typed_confirmation: String,
    },
    #[cfg(any(
        feature = "os-migration-real",
        feature = "experimental-destructive-tools"
    ))]
    MultiCloneMigrate {
        source_fingerprint: DiskFingerprint,
        target_fingerprints: Vec<DiskFingerprint>,
        mode: CloneMode,
        max_concurrency: usize,
        typed_confirmation: String,
    },
    #[cfg(feature = "experimental-destructive-tools")]
    RawDiskClone {
        source_fingerprint: DiskFingerprint,
        target_fingerprint: DiskFingerprint,
        verify_readback: bool,
        live_os_ack: bool,
        typed_confirmation: String,
    },
    #[cfg(feature = "partition-utility-real")]
    PartitionOp {
        target_fingerprint: DiskFingerprint,
        action: PartitionAction,
        typed_confirmation: String,
    },
}

impl WorkerOperation {
    pub fn kind_name(&self) -> &'static str {
        match self {
            WorkerOperation::WindowsDeploy { .. } => "windows-deploy",
            WorkerOperation::VentoyInstall { .. } => "ventoy-install",
            #[cfg(any(
                feature = "os-migration-real",
                feature = "experimental-destructive-tools"
            ))]
            WorkerOperation::CloneMigrate { .. } => "clone-migrate",
            #[cfg(any(
                feature = "os-migration-real",
                feature = "experimental-destructive-tools"
            ))]
            WorkerOperation::MultiCloneMigrate { .. } => "multi-clone-migrate",
            #[cfg(feature = "experimental-destructive-tools")]
            WorkerOperation::RawDiskClone { .. } => "raw-disk-clone",
            #[cfg(feature = "partition-utility-real")]
            WorkerOperation::PartitionOp { .. } => "partition-op",
        }
    }
}

/// Request written into the ACL-restricted worker directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerJobRequest {
    pub request_id: String,
    pub approval_token: DestructiveApprovalToken,
    pub expected_plan_digest: String,
    pub auth_envelope: WorkerAuthEnvelope,
    pub operation: WorkerOperation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerProgressLine {
    pub stage: String,
    pub program: String,
    pub stage_percent: Option<f32>,
    pub message: String,
    pub mac_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerJobResult {
    pub request_id: String,
    pub ok: bool,
    pub output_json: Option<String>,
    pub error: Option<String>,
    pub result_mac_hex: String,
}

/// Framed message sent from `xivig-os-worker.exe` back to the launcher over the
/// Admin/SYSTEM-only bidirectional Named Pipe — zero progress or result files on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "kebab-case")]
pub enum WorkerPipeMessage {
    Progress(WorkerProgressLine),
    Result(WorkerJobResult),
}
