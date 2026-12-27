//! Typed Tauri event channels for real-time progress, logs, and verification updates.

use serde::Serialize;

/// Event name emitted to the frontend during dry-run or real deployment/clone operations.
pub const PROGRESS_EVENT: &str = "deployment-progress";

/// Event name emitted per destination disk during concurrent multi-disk clone/migration batches.
pub const MULTI_CLONE_PROGRESS_EVENT: &str = "multi-clone-progress";

/// Event name emitted while copying ISO/IMG/VHD(x) images into a XIVIG multiboot USB.
pub const MULTIBOOT_PROGRESS_EVENT: &str = "multiboot-progress";

/// Event name emitted during fast `.zip` backup creation or restore.
pub const BACKUP_PROGRESS_EVENT: &str = "backup-progress";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootProgressEvent {
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub percent: f32,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub speed_mbps: Option<f32>,
    pub eta_seconds: Option<u64>,
    pub message: String,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProgressEvent {
    pub stage: String,
    pub percent: f32,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub speed_mbps: Option<f32>,
    pub eta_seconds: Option<u64>,
    pub message: String,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentProgressEvent {
    pub job_id: String,
    pub stage: String,
    pub stage_label: String,
    pub percent: f32,
    pub active_program: String,
    pub message: String,
    pub elapsed_seconds: u64,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiCloneProgressEvent {
    pub batch_id: String,
    pub plan_id: String,
    pub disk_number: u32,
    pub stage: String,
    pub stage_label: String,
    pub percent: f32,
    pub active_program: String,
    pub message: String,
    pub elapsed_seconds: u64,
    pub done: bool,
    pub error: Option<String>,
}

/// Maps individual stage names + per-stage percentage into an overall `0..=100` bar.
pub fn map_overall_percent(stage: &str, stage_percent: Option<f32>) -> (f32, &'static str) {
    let p = stage_percent.unwrap_or(0.0).clamp(0.0, 100.0);
    match stage {
        "revalidate-disk-identity" | "revalidate" => (2.0 + p * 0.03, "Revalidating Disk Identity"),
        "clean-target" => (5.0 + p * 0.05, "Cleaning Target Disk"),
        "raw-copy" => (10.0 + p * 0.60, "Cloning Raw Sectors"),
        "verify-readback" => (70.0 + p * 0.25, "Verifying Target SHA-256"),
        "gpt-relocate" => (95.0 + p * 0.04, "Relocating Backup GPT"),
        "partition-layout" | "partition-target" => (5.0 + p * 0.10, "Partitioning & Formatting"),
        "apply-image" => (15.0 + p * 0.75, "Applying Windows Image (DISM)"),
        "mirror-os-files" => (15.0 + p * 0.75, "Mirroring OS Files (Robocopy)"),
        "configure-bootloader" => (90.0 + p * 0.06, "Configuring UEFI Bootloader"),
        "configure-recovery" => (96.0 + p * 0.03, "Registering WinRE"),
        "complete" => (100.0, "Completed"),
        _ => (p, "Working"),
    }
}
