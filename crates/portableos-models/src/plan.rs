//! Deployment profiles, execution steps, and immutable `DeploymentPlan` models (Phase 3 — Topics 21–22).

use serde::{Deserialize, Serialize};

use crate::{
    CompatibilityReport, DiskFingerprint, FilesystemType, OsFamily, PartitionInfo, PartitionRole,
    PartitionStyle,
};

/// Partitioning and installation mode chosen by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    SingleBoot,
    DualBoot,
    ManualPartition,
}

/// Reusable deployment profile defining layout and minimum hardware requirements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentProfile {
    pub id: String,
    pub name: String,
    pub os_family: OsFamily,
    pub min_disk_bytes: u64,
    pub target_partition_style: PartitionStyle,
    pub efi_size_bytes: u64,
    pub msr_size_bytes: u64,
    pub recovery_size_bytes: u64,
    pub root_filesystem: FilesystemType,
    pub allow_external_disk: bool,
}

/// High-level typed operation within an immutable deployment plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionStepKind {
    RevalidateDiskIdentity,
    ConvertPartitionTable,
    DeletePartitions,
    CreatePartition,
    FormatPartition,
    ApplyImage,
    ConfigureBootloader,
    ConfigureRecovery,
    VerifyInstallation,
}

/// Single deterministic step displayed to the user for approval before execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionStep {
    pub order: u32,
    pub kind: ExecutionStepKind,
    pub description: String,
    pub destructive: bool,
    pub target_role: Option<PartitionRole>,
}

/// Immutable two-phase deployment plan bound strictly to one disk fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentPlan {
    pub plan_id: String,
    pub profile_id: String,
    pub image_id: String,
    pub edition_index: u32,
    pub edition_name: String,
    pub install_method: InstallMethod,
    pub target_fingerprint: DiskFingerprint,
    pub compatibility: CompatibilityReport,
    pub before_partitions: Vec<PartitionInfo>,
    pub after_partitions: Vec<PartitionInfo>,
    pub steps: Vec<ExecutionStep>,
    pub destructive_summary: Vec<String>,
    pub requires_external_caveat_ack: bool,
    pub dry_run_only: bool,
}

/// High-level operation category bound into approvals, recovery records, and audit logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationType {
    WindowsDeploy,
    LinuxDeploy,
    OsMigration,
    DiskClone,
    PartitionOp,
    VentoyInstall,
    BackupCreate,
    BackupRestore,
}

/// Explicit risk tier for storage operations (Workstreams A & D).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationRisk {
    ReadOnly,
    ConfigurationChange,
    StructuralModification,
    DataDestructive,
}

/// Common operation identity context passed through approval, worker, verification, and recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationContext {
    pub operation_id: String,
    pub operation_type: OperationType,
    pub source: Option<DiskFingerprint>,
    pub target: DiskFingerprint,
    pub plan_digest: String,
    pub approval_id: String,
}
