//! Deterministic simulated storage backend for safe development, CI, and tests (Topic 15).

use portableos_errors::PortableOsError;
use portableos_models::{
    BusType, DiskFingerprint, DiskInfo, FilesystemType, HealthStatus, MediaType, PartitionInfo,
    PartitionRole, PartitionStyle,
};

use crate::StorageProvider;

/// Read-only in-memory storage backend populated with realistic desktop & USB fixtures.
#[derive(Debug, Clone)]
pub struct SimulatedStorageBackend {
    disks: Vec<DiskInfo>,
}

impl SimulatedStorageBackend {
    pub fn with_disks(disks: Vec<DiskInfo>) -> Self {
        Self { disks }
    }

    pub fn empty() -> Self {
        Self { disks: Vec::new() }
    }

    /// Simulates a hardware/USB replug identity drift for negative safety testing.
    pub fn with_serial_override(mut self, device_id: &str, new_serial: Option<String>) -> Self {
        if let Some(disk) = self
            .disks
            .iter_mut()
            .find(|d| d.fingerprint.device_id == device_id)
        {
            disk.fingerprint.serial = new_serial;
        }
        self
    }

    pub fn default_fixtures() -> Vec<DiskInfo> {
        vec![
            DiskInfo {
                fingerprint: DiskFingerprint {
                    disk_number: 0,
                    device_id: "\\\\.\\PHYSICALDRIVE0".to_string(),
                    model: "WD Blue SN580 1TB".to_string(),
                    serial: Some("WDS100T3B0E-SIM001".to_string()),
                    capacity_bytes: 1_000_204_886_016,
                    bus_type: BusType::Nvme,
                    unique_id: "e8f2c104-9c12-4a8e-a101-000000000000".to_string(),
                },
                media_type: MediaType::Ssd,
                health_status: HealthStatus::Healthy,
                temp_celsius: Some(36),
                wear_percent: Some(2),
                partition_style: PartitionStyle::Gpt,
                is_system_disk: true,
                is_boot_disk: true,
                is_external: false,
                is_removable: false,
                is_read_only: false,
                partitions: vec![
                    PartitionInfo {
                        id: "p0-1".to_string(),
                        index: Some(1),
                        label: "EFI System".to_string(),
                        filesystem: FilesystemType::Fat32,
                        role: PartitionRole::Efi,
                        offset_bytes: 1_048_576,
                        size_bytes: 272_629_760,
                        used_bytes: 52_428_800,
                        drive_letter: None,
                        partition_guid: Some("c12a7328-f81f-11d2-ba4b-00a0c93ec93b".to_string()),
                        is_boot: false,
                        is_system: true,
                    },
                    PartitionInfo {
                        id: "p0-2".to_string(),
                        index: Some(2),
                        label: "MSR".to_string(),
                        filesystem: FilesystemType::Raw,
                        role: PartitionRole::Msr,
                        offset_bytes: 273_678_336,
                        size_bytes: 16_777_216,
                        used_bytes: 16_777_216,
                        drive_letter: None,
                        partition_guid: Some("e3c9e316-0b5c-4db8-817d-f92df00215ae".to_string()),
                        is_boot: false,
                        is_system: false,
                    },
                    PartitionInfo {
                        id: "p0-3".to_string(),
                        index: Some(3),
                        label: "Windows Host".to_string(),
                        filesystem: FilesystemType::Ntfs,
                        role: PartitionRole::Os,
                        offset_bytes: 290_455_552,
                        size_bytes: 998_800_000_000,
                        used_bytes: 335_400_000_000,
                        drive_letter: Some("C:".to_string()),
                        partition_guid: Some("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7".to_string()),
                        is_boot: true,
                        is_system: false,
                    },
                    PartitionInfo {
                        id: "p0-4".to_string(),
                        index: Some(4),
                        label: "WinRE".to_string(),
                        filesystem: FilesystemType::Ntfs,
                        role: PartitionRole::Recovery,
                        offset_bytes: 999_090_455_552,
                        size_bytes: 1_095_000_000,
                        used_bytes: 730_000_000,
                        drive_letter: None,
                        partition_guid: Some("de94bba4-06d1-4d40-a16a-bfd50179d6ac".to_string()),
                        is_boot: false,
                        is_system: false,
                    },
                ],
            },
            DiskInfo {
                fingerprint: DiskFingerprint {
                    disk_number: 1,
                    device_id: "\\\\.\\PHYSICALDRIVE1".to_string(),
                    model: "Samsung SSD 850 EVO".to_string(),
                    serial: Some("S2R6NX0H-SIM240".to_string()),
                    capacity_bytes: 257_762_459_648,
                    bus_type: BusType::Sata,
                    unique_id: "e8f2c104-9c12-4a8e-a101-000000000001".to_string(),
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
                partitions: vec![
                    PartitionInfo {
                        id: "p1-1".to_string(),
                        index: Some(1),
                        label: "EFI".to_string(),
                        filesystem: FilesystemType::Fat32,
                        role: PartitionRole::Efi,
                        offset_bytes: 1_048_576,
                        size_bytes: 536_870_912,
                        used_bytes: 42_949_672,
                        drive_letter: None,
                        partition_guid: Some("c12a7328-f81f-11d2-ba4b-00a0c93ec93b".to_string()),
                        is_boot: false,
                        is_system: false,
                    },
                    PartitionInfo {
                        id: "p1-2".to_string(),
                        index: None,
                        label: "Unallocated".to_string(),
                        filesystem: FilesystemType::Unallocated,
                        role: PartitionRole::Unallocated,
                        offset_bytes: 537_919_488,
                        size_bytes: 257_224_540_160,
                        used_bytes: 0,
                        drive_letter: None,
                        partition_guid: None,
                        is_boot: false,
                        is_system: false,
                    },
                ],
            },
            DiskInfo {
                fingerprint: DiskFingerprint {
                    disk_number: 2,
                    device_id: "\\\\.\\PHYSICALDRIVE2".to_string(),
                    model: "Crucial X9 Pro Portable".to_string(),
                    serial: Some("CT500X9P-SIM500".to_string()),
                    capacity_bytes: 536_870_912_000,
                    bus_type: BusType::Usb,
                    unique_id: "e8f2c104-9c12-4a8e-a101-000000000002".to_string(),
                },
                media_type: MediaType::Ssd,
                health_status: HealthStatus::Healthy,
                temp_celsius: Some(39),
                wear_percent: Some(1),
                partition_style: PartitionStyle::Gpt,
                is_system_disk: false,
                is_boot_disk: false,
                is_external: true,
                is_removable: true,
                is_read_only: false,
                partitions: vec![
                    PartitionInfo {
                        id: "p2-1".to_string(),
                        index: Some(1),
                        label: "EFI".to_string(),
                        filesystem: FilesystemType::Fat32,
                        role: PartitionRole::Efi,
                        offset_bytes: 1_048_576,
                        size_bytes: 1_073_741_824,
                        used_bytes: 64_424_509,
                        drive_letter: None,
                        partition_guid: Some("c12a7328-f81f-11d2-ba4b-00a0c93ec93b".to_string()),
                        is_boot: false,
                        is_system: false,
                    },
                    PartitionInfo {
                        id: "p2-2".to_string(),
                        index: Some(2),
                        label: "OS Target".to_string(),
                        filesystem: FilesystemType::Ntfs,
                        role: PartitionRole::Os,
                        offset_bytes: 1_074_790_400,
                        size_bytes: 535_796_121_600,
                        used_bytes: 0,
                        drive_letter: Some("E:".to_string()),
                        partition_guid: Some("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7".to_string()),
                        is_boot: false,
                        is_system: false,
                    },
                ],
            },
            DiskInfo {
                fingerprint: DiskFingerprint {
                    disk_number: 3,
                    device_id: "\\\\.\\PHYSICALDRIVE3".to_string(),
                    model: "WD Elements USB HDD".to_string(),
                    serial: Some("WDE1000-SIMMBR".to_string()),
                    capacity_bytes: 1_000_204_886_016,
                    bus_type: BusType::Usb,
                    unique_id: "e8f2c104-9c12-4a8e-a101-000000000003".to_string(),
                },
                media_type: MediaType::Hdd,
                health_status: HealthStatus::Healthy,
                temp_celsius: Some(34),
                wear_percent: None,
                partition_style: PartitionStyle::Mbr,
                is_system_disk: false,
                is_boot_disk: false,
                is_external: true,
                is_removable: true,
                is_read_only: false,
                partitions: vec![PartitionInfo {
                    id: "p3-1".to_string(),
                    index: Some(1),
                    label: "LEGACY_DATA".to_string(),
                    filesystem: FilesystemType::Fat32,
                    role: PartitionRole::Data,
                    offset_bytes: 1_048_576,
                    size_bytes: 1_000_203_837_440,
                    used_bytes: 120_000_000_000,
                    drive_letter: Some("F:".to_string()),
                    partition_guid: None,
                    is_boot: false,
                    is_system: false,
                }],
            },
        ]
    }
}

impl Default for SimulatedStorageBackend {
    fn default() -> Self {
        Self::with_disks(Self::default_fixtures())
    }
}

impl StorageProvider for SimulatedStorageBackend {
    fn list_disks(&self) -> Result<Vec<DiskInfo>, PortableOsError> {
        Ok(self.disks.clone())
    }

    fn inspect_disk(&self, device_id: &str) -> Result<DiskInfo, PortableOsError> {
        self.disks
            .iter()
            .find(|d| d.fingerprint.device_id == device_id)
            .cloned()
            .ok_or_else(|| PortableOsError::DiskNotFound(device_id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::DiskEligibility;

    #[test]
    fn lists_all_fixture_disks_including_system_usb_and_mbr() {
        let backend = SimulatedStorageBackend::default();
        let disks = backend.list_disks().expect("list_disks must succeed");
        assert_eq!(disks.len(), 4);
        assert_eq!(disks[0].eligibility(), DiskEligibility::BlockedSystemDisk);
        assert_eq!(disks[1].eligibility(), DiskEligibility::Eligible);
        assert_eq!(
            disks[2].eligibility(),
            DiskEligibility::EligibleExternalCaveat
        );
        assert_eq!(disks[3].partition_style, PartitionStyle::Mbr);
    }

    #[test]
    fn revalidate_identity_rejects_drifted_serial() {
        let original = SimulatedStorageBackend::default();
        let approved = original
            .inspect_disk("\\\\.\\PHYSICALDRIVE2")
            .expect("disk 2 exists")
            .fingerprint;

        let drifted = original.with_serial_override(
            "\\\\.\\PHYSICALDRIVE2",
            Some("REPLACED-USB-SERIAL".to_string()),
        );
        let result = drifted.revalidate_identity(&approved);
        assert!(matches!(
            result,
            Err(PortableOsError::DiskIdentityMismatch(_))
        ));
    }
}
