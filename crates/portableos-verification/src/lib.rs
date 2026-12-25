//! Post-deployment verification suite (Phase 4 — Topic 30).

use portableos_models::{DiskInfo, FilesystemType, PartitionRole, PartitionStyle};
use serde::{Deserialize, Serialize};

/// Expected artifacts observed on the target disk after deployment completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentArtifactsSnapshot {
    pub has_efi_boot_mgr_efi: bool,
    pub has_bcd_store: bool,
    pub has_windows_system32: bool,
    pub has_winre_wim: bool,
}

/// Individual post-install verification check result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationCheck {
    pub id: String,
    pub label: String,
    pub passed: bool,
    pub detail: String,
}

/// Final post-deployment verification report deciding `Completed` vs `RecoveryRequired`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationReport {
    pub all_passed: bool,
    pub checks: Vec<VerificationCheck>,
}

/// Verifies a conventional Windows UEFI/GPT installation on `target_disk`.
pub fn verify_windows_uefi_deployment(
    target_disk: &DiskInfo,
    artifacts: &DeploymentArtifactsSnapshot,
) -> VerificationReport {
    let has_gpt = target_disk.partition_style == PartitionStyle::Gpt;
    let has_valid_esp = target_disk
        .partitions
        .iter()
        .any(|p| p.role == PartitionRole::Efi && p.filesystem == FilesystemType::Fat32);
    let has_os_ntfs = target_disk
        .partitions
        .iter()
        .any(|p| p.role == PartitionRole::Os && p.filesystem == FilesystemType::Ntfs);

    let checks = vec![
        VerificationCheck {
            id: "gpt-table".to_string(),
            label: "GPT partition table".to_string(),
            passed: has_gpt,
            detail: format!("Observed table style: {:?}", target_disk.partition_style),
        },
        VerificationCheck {
            id: "esp-fat32".to_string(),
            label: "EFI System Partition (FAT32)".to_string(),
            passed: has_valid_esp,
            detail: if has_valid_esp {
                "FAT32 ESP detected on target disk.".to_string()
            } else {
                "Missing FAT32 EFI System Partition.".to_string()
            },
        },
        VerificationCheck {
            id: "os-ntfs".to_string(),
            label: "Windows OS partition (NTFS)".to_string(),
            passed: has_os_ntfs,
            detail: if has_os_ntfs {
                "NTFS OS partition detected on target disk.".to_string()
            } else {
                "Missing NTFS OS partition.".to_string()
            },
        },
        VerificationCheck {
            id: "efi-bootmgfw".to_string(),
            label: "UEFI bootmgfw.efi present".to_string(),
            passed: artifacts.has_efi_boot_mgr_efi,
            detail: if artifacts.has_efi_boot_mgr_efi {
                "EFI/Microsoft/Boot/bootmgfw.efi found.".to_string()
            } else {
                "bootmgfw.efi missing from target ESP.".to_string()
            },
        },
        VerificationCheck {
            id: "bcd-store".to_string(),
            label: "BCD store present".to_string(),
            passed: artifacts.has_bcd_store,
            detail: if artifacts.has_bcd_store {
                "EFI/Microsoft/Boot/BCD store verified.".to_string()
            } else {
                "BCD store missing from target ESP.".to_string()
            },
        },
        VerificationCheck {
            id: "windows-system32".to_string(),
            label: "Windows System32 directory".to_string(),
            passed: artifacts.has_windows_system32,
            detail: if artifacts.has_windows_system32 {
                "Target Windows\\System32 directory verified.".to_string()
            } else {
                "Target Windows\\System32 missing.".to_string()
            },
        },
        VerificationCheck {
            id: "winre-wim".to_string(),
            label: "WinRE recovery image".to_string(),
            passed: artifacts.has_winre_wim,
            detail: if artifacts.has_winre_wim {
                "WinRE recovery image registered.".to_string()
            } else {
                "WinRE image not detected — recovery partition needs registration.".to_string()
            },
        },
    ];

    let all_passed = checks.iter().all(|c| c.passed);
    VerificationReport { all_passed, checks }
}

/// Expected artifacts observed after a native Linux UEFI/GPT deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinuxArtifactsSnapshot {
    pub has_efi_grub_binary: bool,
    pub has_uuid_fstab: bool,
    pub has_initramfs: bool,
    pub has_kernel_image: bool,
}

/// Verifies a native Linux UEFI/GPT installation (Phase 6 — Topic 44).
pub fn verify_linux_uefi_deployment(
    target_disk: &DiskInfo,
    artifacts: &LinuxArtifactsSnapshot,
) -> VerificationReport {
    let has_gpt = target_disk.partition_style == PartitionStyle::Gpt;
    let has_esp = target_disk
        .partitions
        .iter()
        .any(|p| p.role == PartitionRole::Efi && p.filesystem == FilesystemType::Fat32);
    let has_root_fs = target_disk.partitions.iter().any(|p| {
        p.role == PartitionRole::Os
            && matches!(p.filesystem, FilesystemType::Ext4 | FilesystemType::Btrfs)
    });

    let checks = vec![
        VerificationCheck {
            id: "linux-gpt-table".to_string(),
            label: "GPT partition table".to_string(),
            passed: has_gpt,
            detail: format!("Observed table style: {:?}", target_disk.partition_style),
        },
        VerificationCheck {
            id: "linux-esp-fat32".to_string(),
            label: "EFI System Partition (FAT32)".to_string(),
            passed: has_esp,
            detail: if has_esp {
                "FAT32 ESP detected.".to_string()
            } else {
                "Missing FAT32 ESP.".to_string()
            },
        },
        VerificationCheck {
            id: "linux-root-fs".to_string(),
            label: "Linux root filesystem (ext4/btrfs)".to_string(),
            passed: has_root_fs,
            detail: if has_root_fs {
                "Root filesystem present.".to_string()
            } else {
                "Missing ext4/btrfs root partition.".to_string()
            },
        },
        VerificationCheck {
            id: "linux-grub-efi".to_string(),
            label: "GRUB EFI binary present".to_string(),
            passed: artifacts.has_efi_grub_binary,
            detail: if artifacts.has_efi_grub_binary {
                "GRUB UEFI binary verified.".to_string()
            } else {
                "GRUB EFI binary missing.".to_string()
            },
        },
        VerificationCheck {
            id: "linux-uuid-fstab".to_string(),
            label: "UUID-based /etc/fstab".to_string(),
            passed: artifacts.has_uuid_fstab,
            detail: if artifacts.has_uuid_fstab {
                "/etc/fstab uses persistent UUIDs.".to_string()
            } else {
                "/etc/fstab missing or contains volatile device names.".to_string()
            },
        },
        VerificationCheck {
            id: "linux-initramfs".to_string(),
            label: "initramfs generated".to_string(),
            passed: artifacts.has_initramfs,
            detail: if artifacts.has_initramfs {
                "initramfs image verified.".to_string()
            } else {
                "initramfs image missing.".to_string()
            },
        },
        VerificationCheck {
            id: "linux-kernel".to_string(),
            label: "Kernel image (vmlinuz)".to_string(),
            passed: artifacts.has_kernel_image,
            detail: if artifacts.has_kernel_image {
                "Bootable kernel image verified.".to_string()
            } else {
                "Kernel image missing.".to_string()
            },
        },
    ];

    let all_passed = checks.iter().all(|c| c.passed);
    VerificationReport { all_passed, checks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{BusType, DiskFingerprint, HealthStatus, MediaType, PartitionInfo};

    fn sample_deployed_disk() -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number: 1,
                device_id: "\\\\.\\PHYSICALDRIVE1".to_string(),
                model: "Target SSD".to_string(),
                serial: Some("SIM123".to_string()),
                capacity_bytes: 256 * 1024 * 1024 * 1024,
                bus_type: BusType::Sata,
                unique_id: "uid-1".to_string(),
            },
            media_type: MediaType::Ssd,
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: PartitionStyle::Gpt,
            is_system_disk: false,
            is_boot_disk: false,
            is_external: false,
            is_removable: false,
            is_read_only: false,
            partitions: vec![
                PartitionInfo {
                    id: "esp".to_string(),
                    index: Some(1),
                    label: "EFI".to_string(),
                    filesystem: FilesystemType::Fat32,
                    role: PartitionRole::Efi,
                    offset_bytes: 1_048_576,
                    size_bytes: 100 * 1024 * 1024,
                    used_bytes: 0,
                    drive_letter: None,
                    partition_guid: None,
                    is_boot: false,
                    is_system: true,
                },
                PartitionInfo {
                    id: "os".to_string(),
                    index: Some(2),
                    label: "Windows".to_string(),
                    filesystem: FilesystemType::Ntfs,
                    role: PartitionRole::Os,
                    offset_bytes: 280 * 1024 * 1024,
                    size_bytes: 200 * 1024 * 1024 * 1024,
                    used_bytes: 0,
                    drive_letter: Some("W:".to_string()),
                    partition_guid: None,
                    is_boot: true,
                    is_system: false,
                },
            ],
        }
    }

    #[test]
    fn passes_when_all_artifacts_and_partitions_exist() {
        let report = verify_windows_uefi_deployment(
            &sample_deployed_disk(),
            &DeploymentArtifactsSnapshot {
                has_efi_boot_mgr_efi: true,
                has_bcd_store: true,
                has_windows_system32: true,
                has_winre_wim: true,
            },
        );
        assert!(report.all_passed);
    }

    #[test]
    fn fails_when_bcd_store_is_missing() {
        let report = verify_windows_uefi_deployment(
            &sample_deployed_disk(),
            &DeploymentArtifactsSnapshot {
                has_efi_boot_mgr_efi: true,
                has_bcd_store: false,
                has_windows_system32: true,
                has_winre_wim: true,
            },
        );
        assert!(!report.all_passed);
        assert!(report
            .checks
            .iter()
            .any(|c| c.id == "bcd-store" && !c.passed));
    }
}
