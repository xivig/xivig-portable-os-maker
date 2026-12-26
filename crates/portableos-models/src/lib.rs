//! Shared immutable domain models for Xivig PortableOS.

pub mod image;
pub mod plan;
pub mod storage;

pub use image::{
    CheckSeverity, CompatibilityCheck, CompatibilityReport, CpuArchitecture, ImageEdition,
    ImageFormat, ImageMetadata,
};
pub use plan::{
    DeploymentPlan, DeploymentProfile, ExecutionStep, ExecutionStepKind, InstallMethod,
    OperationContext, OperationRisk, OperationType,
};
use serde::{Deserialize, Serialize};
pub use storage::{
    BusType, DiskEligibility, DiskFingerprint, DiskInfo, FilesystemType, HealthStatus, MediaType,
    PartitionInfo, PartitionRole, PartitionStyle,
};

/// Operating mode for storage inspection and deployment.
/// Development, automated tests, and CI default to `Mock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendMode {
    Mock,
    WindowsNative,
}

/// Target operating system family supported by Xivig PortableOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OsFamily {
    Windows,
    Linux,
}

/// Application metadata returned across Tauri IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub backend_mode: BackendMode,
    pub platform: String,
    pub tauri_available: bool,
}

impl AppInfo {
    pub fn current(backend_mode: BackendMode, tauri_available: bool) -> Self {
        Self {
            name: "Xivig OS Studio".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            backend_mode,
            platform: std::env::consts::OS.to_string(),
            tauri_available,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_uses_requested_backend_mode() {
        let info = AppInfo::current(BackendMode::Mock, true);
        assert_eq!(info.name, "Xivig OS Studio");
        assert_eq!(info.backend_mode, BackendMode::Mock);
        assert!(info.tauri_available);
    }
}
