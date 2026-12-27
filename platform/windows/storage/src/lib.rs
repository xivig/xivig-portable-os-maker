//! Read-only Windows physical disk storage backend, media inspector, and live telemetry.

pub mod media;
pub mod ps;
pub mod telemetry;

pub use media::{
    classify_image_provenance, cleanup_abandoned_iso_mounts, cleanup_stale_mounts,
    compute_file_sha256, dismount_local_image, inspect_local_image, parse_stale_mountpoint_letters,
    pick_local_image_file, verify_sha256_match, ImageProvenanceStatus, StaleMountCleanupReport,
};
use portableos_errors::PortableOsError;
use portableos_models::DiskInfo;
use portableos_storage::StorageProvider;
pub use portableos_win_device_enum::{
    check_v1_target_media_policy, classify_is_removable, parse_cim_disks_json,
    READ_ONLY_ENUM_SCRIPT,
};
use ps::run_readonly_powershell;
pub use telemetry::{parse_telemetry_json, sample_system_telemetry, SystemTelemetry};

/// Strictly read-only Windows storage inspector backed by Storage PowerShell CIM cmdlets.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsReadOnlyStorageBackend;

impl StorageProvider for WindowsReadOnlyStorageBackend {
    fn list_disks(&self) -> Result<Vec<DiskInfo>, PortableOsError> {
        let stdout = run_readonly_powershell(READ_ONLY_ENUM_SCRIPT, "read-only disk")?;
        parse_cim_disks_json(&stdout)
    }

    fn inspect_disk(&self, device_id: &str) -> Result<DiskInfo, PortableOsError> {
        let disks = self.list_disks()?;
        disks
            .into_iter()
            .find(|d| d.fingerprint.device_id == device_id)
            .ok_or_else(|| PortableOsError::DiskNotFound(device_id.to_string()))
    }
}
