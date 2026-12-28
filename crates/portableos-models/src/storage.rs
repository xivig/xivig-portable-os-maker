//! Shared immutable storage domain models (Phase 2 — Topics 8–15).

use serde::{Deserialize, Serialize};

/// Physical or logical storage interconnect bus type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BusType {
    Nvme,
    Sata,
    Usb,
    Sas,
    Scsi,
    Virtual,
    Unknown,
}

impl BusType {
    pub fn from_windows_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "nvme" => Self::Nvme,
            "sata" | "ata" => Self::Sata,
            "usb" => Self::Usb,
            "sas" => Self::Sas,
            "scsi" => Self::Scsi,
            "file backed virtual" | "spaces" | "virtual" => Self::Virtual,
            _ => Self::Unknown,
        }
    }

    pub fn is_external_bus(&self) -> bool {
        matches!(self, Self::Usb)
    }
}

/// Underlying storage media technology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaType {
    Ssd,
    Hdd,
    Virtual,
    Unknown,
}

/// Reported device health status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HealthStatus {
    Healthy,
    Warning,
    Unhealthy,
    Unknown,
}

/// Partition table scheme on a physical disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PartitionStyle {
    Gpt,
    Mbr,
    Uninitialized,
    Unknown,
}

/// Detected filesystem format on a partition across Windows, macOS, Linux, and ARM/embedded media.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum FilesystemType {
    Fat,
    Fat32,
    Ntfs,
    ExFat,
    Refs,
    Apfs,
    #[serde(rename = "HFS_PLUS")]
    HfsPlus,
    Ext2,
    Ext3,
    Ext4,
    Btrfs,
    Xfs,
    Zfs,
    Swap,
    F2fs,
    SquashFs,
    Raw,
    Unallocated,
    Unknown,
}

/// Logical role of a partition within an OS layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartitionRole {
    Efi,
    Msr,
    Os,
    Recovery,
    Data,
    Swap,
    Unallocated,
}

/// Strong identity fingerprint for a physical disk.
/// Safety Rule 2: never identify a disk by drive letter or `/dev/sdX` alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskFingerprint {
    pub disk_number: u32,
    pub device_id: String,
    pub model: String,
    pub serial: Option<String>,
    pub capacity_bytes: u64,
    pub bus_type: BusType,
    pub unique_id: String,
}

impl DiskFingerprint {
    /// Strict identity match used immediately before any destructive operation (Safety Rule 4).
    pub fn matches_strictly(&self, actual: &Self) -> bool {
        self.disk_number == actual.disk_number
            && self.device_id == actual.device_id
            && self.model == actual.model
            && self.serial == actual.serial
            && self.capacity_bytes == actual.capacity_bytes
            && self.bus_type == actual.bus_type
            && self.unique_id == actual.unique_id
    }
}

/// Read-only metadata describing a single partition or unallocated region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartitionInfo {
    pub id: String,
    pub index: Option<u32>,
    pub label: String,
    pub filesystem: FilesystemType,
    pub role: PartitionRole,
    pub offset_bytes: u64,
    pub size_bytes: u64,
    pub used_bytes: u64,
    pub drive_letter: Option<String>,
    pub partition_guid: Option<String>,
    pub is_boot: bool,
    pub is_system: bool,
}

/// Computed safety policy result for selecting a disk as a deployment target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskEligibility {
    Eligible,
    EligibleExternalCaveat,
    BlockedSystemDisk,
    BlockedBootDisk,
    BlockedReadOnly,
}

/// Complete read-only snapshot of a physical disk and its partitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskInfo {
    pub fingerprint: DiskFingerprint,
    pub media_type: MediaType,
    pub health_status: HealthStatus,
    pub temp_celsius: Option<i16>,
    pub wear_percent: Option<u8>,
    pub partition_style: PartitionStyle,
    pub is_system_disk: bool,
    pub is_boot_disk: bool,
    pub is_external: bool,
    pub is_removable: bool,
    pub is_read_only: bool,
    pub partitions: Vec<PartitionInfo>,
}

impl DiskInfo {
    /// Evaluates whether this disk may be selected as a deployment target (Safety Rule 6).
    pub fn eligibility(&self) -> DiskEligibility {
        if self.is_system_disk {
            DiskEligibility::BlockedSystemDisk
        } else if self.is_boot_disk {
            DiskEligibility::BlockedBootDisk
        } else if self.is_read_only {
            DiskEligibility::BlockedReadOnly
        } else if self.is_external || self.fingerprint.bus_type.is_external_bus() {
            DiskEligibility::EligibleExternalCaveat
        } else {
            DiskEligibility::Eligible
        }
    }

    pub fn is_selectable_target(&self) -> bool {
        matches!(
            self.eligibility(),
            DiskEligibility::Eligible | DiskEligibility::EligibleExternalCaveat
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_disk() -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number: 1,
                device_id: "\\\\.\\PHYSICALDRIVE1".to_string(),
                model: "Samsung SSD 850 EVO".to_string(),
                serial: Some("S2R6NX0H-SIM240".to_string()),
                capacity_bytes: 240_057_409_536,
                bus_type: BusType::Sata,
                unique_id: "uid-001".to_string(),
            },
            media_type: MediaType::Ssd,
            health_status: HealthStatus::Healthy,
            temp_celsius: Some(32),
            wear_percent: Some(8),
            partition_style: PartitionStyle::Gpt,
            is_system_disk: false,
            is_boot_disk: false,
            is_external: false,
            is_removable: false,
            is_read_only: false,
            partitions: vec![],
        }
    }

    #[test]
    fn fingerprint_detects_serial_drift() {
        let expected = sample_disk().fingerprint;
        let mut drifted = expected.clone();
        drifted.serial = Some("DIFFERENT-SERIAL".to_string());
        assert!(!expected.matches_strictly(&drifted));
        assert!(expected.matches_strictly(&expected));
    }

    #[test]
    fn system_disk_is_blocked() {
        let mut disk = sample_disk();
        disk.is_system_disk = true;
        assert_eq!(disk.eligibility(), DiskEligibility::BlockedSystemDisk);
        assert!(!disk.is_selectable_target());
    }

    #[test]
    fn usb_disk_requires_external_caveat() {
        let mut disk = sample_disk();
        disk.fingerprint.bus_type = BusType::Usb;
        disk.is_external = true;
        assert_eq!(disk.eligibility(), DiskEligibility::EligibleExternalCaveat);
        assert!(disk.is_selectable_target());
    }
}
