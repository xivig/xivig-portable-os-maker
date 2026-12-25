//! UEFI/ESP boot independence and target bootloader policy (Phase 5 — Topics 31–32).

use portableos_models::{BusType, DiskInfo};
use serde::{Deserialize, Serialize};

/// Describes how bootloader files must be isolated between internal and external disks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootIndependencePolicy {
    pub is_external_target: bool,
    pub create_dedicated_esp: bool,
    pub preserve_host_boot_order: bool,
    pub require_removable_fallback_efi: bool,
    pub disclaimer: Option<String>,
}

/// Computes the boot isolation strategy for a destination disk.
///
/// Topic 32: External disks MUST carry their own dedicated FAT32 ESP, pass `/p` to `bcdboot.exe`
/// so host NVRAM boot order isn't hijacked, and include `EFI/BOOT/BOOTX64.EFI` fallback notes.
/// Never promises cross-PC Windows To Go portability.
pub fn compute_boot_policy(disk: &DiskInfo) -> BootIndependencePolicy {
    let is_external = disk.is_external || disk.fingerprint.bus_type == BusType::Usb;
    if is_external {
        BootIndependencePolicy {
            is_external_target: true,
            create_dedicated_esp: true,
            preserve_host_boot_order: true,
            require_removable_fallback_efi: true,
            disclaimer: Some(
                "External disk receives its own isolated ESP and preserves host boot order. \
                 Conventional Windows install only — cross-PC Windows To Go portability is not guaranteed."
                    .to_string(),
            ),
        }
    } else {
        BootIndependencePolicy {
            is_external_target: false,
            create_dedicated_esp: true,
            preserve_host_boot_order: false,
            require_removable_fallback_efi: false,
            disclaimer: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{DiskFingerprint, HealthStatus, MediaType, PartitionStyle};

    fn make_disk(bus_type: BusType, is_external: bool) -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number: 2,
                device_id: "\\\\.\\PHYSICALDRIVE2".to_string(),
                model: "Test Disk".to_string(),
                serial: Some("SER-1".to_string()),
                capacity_bytes: 256 * 1024 * 1024 * 1024,
                bus_type,
                unique_id: "uid-test".to_string(),
            },
            media_type: MediaType::Ssd,
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: PartitionStyle::Gpt,
            is_system_disk: false,
            is_boot_disk: false,
            is_external,
            is_removable: is_external,
            is_read_only: false,
            partitions: vec![],
        }
    }

    #[test]
    fn external_usb_disk_enforces_boot_independence() {
        let policy = compute_boot_policy(&make_disk(BusType::Usb, true));
        assert!(policy.is_external_target);
        assert!(policy.create_dedicated_esp);
        assert!(policy.preserve_host_boot_order);
        assert!(policy.require_removable_fallback_efi);
        assert!(policy.disclaimer.is_some());
    }

    #[test]
    fn internal_sata_disk_uses_standard_dedicated_esp() {
        let policy = compute_boot_policy(&make_disk(BusType::Sata, false));
        assert!(!policy.is_external_target);
        assert!(policy.create_dedicated_esp);
        assert!(!policy.preserve_host_boot_order);
    }
}
