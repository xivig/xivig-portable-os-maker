//! Deployment profiles, compatibility validator, and immutable two-phase `DeploymentPlan` builder
//! (Phase 3 — Topics 20–22).

use portableos_errors::PortableOsError;
use portableos_models::{
    CheckSeverity, CompatibilityCheck, CompatibilityReport, DeploymentPlan, DeploymentProfile,
    DiskEligibility, DiskInfo, ExecutionStep, ExecutionStepKind, FilesystemType, ImageEdition,
    ImageMetadata, InstallMethod, OsFamily, PartitionInfo, PartitionRole, PartitionStyle,
};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// Standard built-in deployment profiles for conventional Windows and native Linux installs.
pub fn builtin_profiles() -> Vec<DeploymentProfile> {
    vec![
        DeploymentProfile {
            id: "windows-uefi-gpt".to_string(),
            name: "Conventional Windows (UEFI / GPT)".to_string(),
            os_family: OsFamily::Windows,
            min_disk_bytes: 32 * GIB,
            target_partition_style: PartitionStyle::Gpt,
            efi_size_bytes: 100 * MIB,
            msr_size_bytes: 16 * MIB,
            recovery_size_bytes: 1024 * MIB,
            root_filesystem: FilesystemType::Ntfs,
            allow_external_disk: true,
        },
        DeploymentProfile {
            id: "linux-uefi-gpt".to_string(),
            name: "Native Linux (UEFI / GPT / ext4)".to_string(),
            os_family: OsFamily::Linux,
            min_disk_bytes: 32 * GIB,
            target_partition_style: PartitionStyle::Gpt,
            efi_size_bytes: 512 * MIB,
            msr_size_bytes: 0,
            recovery_size_bytes: 0,
            root_filesystem: FilesystemType::Ext4,
            allow_external_disk: true,
        },
    ]
}

/// Evaluates whether the selected image, edition, and target disk are safe and compatible.
pub fn check_compatibility(
    image: &ImageMetadata,
    edition: &ImageEdition,
    disk: &DiskInfo,
    profile: &DeploymentProfile,
) -> CompatibilityReport {
    let mut checks = Vec::new();
    let mut compatible = true;

    if image.os_family != profile.os_family {
        compatible = false;
        checks.push(CompatibilityCheck {
            code: "os-profile-mismatch".to_string(),
            severity: CheckSeverity::Error,
            message: format!(
                "Image OS ({:?}) does not match deployment profile ({:?}).",
                image.os_family, profile.os_family
            ),
        });
    }

    if image.sha256_verified {
        checks.push(CompatibilityCheck {
            code: "image-integrity".to_string(),
            severity: CheckSeverity::Pass,
            message: "Image SHA-256 checksum verified.".to_string(),
        });
    } else if image.sha256.trim().eq_ignore_ascii_case("not-checked") {
        checks.push(CompatibilityCheck {
            code: "image-integrity".to_string(),
            severity: CheckSeverity::Warning,
            message: "Image SHA-256 has not been checked against a known checksum — integrity and origin are unverified. Optionally supply an expected SHA-256 before Real Deploy.".to_string(),
        });
    } else {
        compatible = false;
        checks.push(CompatibilityCheck {
            code: "image-integrity".to_string(),
            severity: CheckSeverity::Error,
            message: "Image SHA-256 checksum is unverified or mismatched.".to_string(),
        });
    }

    if image.has_efi_boot_loader {
        checks.push(CompatibilityCheck {
            code: "efi-bootloader".to_string(),
            severity: CheckSeverity::Pass,
            message: "UEFI bootloader present in installation media.".to_string(),
        });
    } else {
        compatible = false;
        checks.push(CompatibilityCheck {
            code: "efi-bootloader".to_string(),
            severity: CheckSeverity::Error,
            message: "Missing UEFI bootloader (bootx64.efi) in installation media.".to_string(),
        });
    }

    match disk.eligibility() {
        DiskEligibility::BlockedSystemDisk | DiskEligibility::BlockedBootDisk => {
            compatible = false;
            checks.push(CompatibilityCheck {
                code: "disk-protected".to_string(),
                severity: CheckSeverity::Error,
                message: "Host system/boot disk is hard-blocked from deployment.".to_string(),
            });
        }
        DiskEligibility::BlockedReadOnly => {
            compatible = false;
            checks.push(CompatibilityCheck {
                code: "disk-readonly".to_string(),
                severity: CheckSeverity::Error,
                message: "Target disk is marked read-only.".to_string(),
            });
        }
        DiskEligibility::EligibleExternalCaveat => {
            if !profile.allow_external_disk {
                compatible = false;
                checks.push(CompatibilityCheck {
                    code: "external-disallowed".to_string(),
                    severity: CheckSeverity::Error,
                    message: "Selected profile disallows external USB disks.".to_string(),
                });
            } else {
                checks.push(CompatibilityCheck {
                    code: "external-caveat".to_string(),
                    severity: CheckSeverity::Warning,
                    message: "External disk target: conventional OS install only; cross-PC portability is not guaranteed."
                        .to_string(),
                });
            }
        }
        DiskEligibility::Eligible => {
            checks.push(CompatibilityCheck {
                code: "disk-eligible".to_string(),
                severity: CheckSeverity::Pass,
                message: "Target disk is eligible for deployment.".to_string(),
            });
        }
    }

    let recommended_bytes = if profile.os_family == OsFamily::Windows {
        64 * GIB
    } else {
        profile.min_disk_bytes
    };
    let required_bytes = profile
        .min_disk_bytes
        .max(edition.expanded_size_bytes.saturating_add(8 * GIB));
    if disk.fingerprint.capacity_bytes >= recommended_bytes {
        checks.push(CompatibilityCheck {
            code: "disk-capacity".to_string(),
            severity: CheckSeverity::Pass,
            message: format!(
                "Target capacity ({:.2} GiB) meets recommended requirement ({:.0} GiB).",
                disk.fingerprint.capacity_bytes as f64 / GIB as f64,
                recommended_bytes as f64 / GIB as f64
            ),
        });
    } else if disk.fingerprint.capacity_bytes >= required_bytes {
        checks.push(CompatibilityCheck {
            code: "disk-capacity-tight".to_string(),
            severity: CheckSeverity::Warning,
            message: format!(
                "Target capacity ({:.2} GiB) meets install minimum ({:.1} GiB) but is below the recommended {:.0} GiB.",
                disk.fingerprint.capacity_bytes as f64 / GIB as f64,
                required_bytes as f64 / GIB as f64,
                recommended_bytes as f64 / GIB as f64
            ),
        });
    } else {
        compatible = false;
        checks.push(CompatibilityCheck {
            code: "disk-capacity".to_string(),
            severity: CheckSeverity::Error,
            message: format!(
                "Target capacity ({:.2} GiB) is below required minimum ({:.1} GiB).",
                disk.fingerprint.capacity_bytes as f64 / GIB as f64,
                required_bytes as f64 / GIB as f64
            ),
        });
    }

    if disk.partition_style == PartitionStyle::Mbr {
        checks.push(CompatibilityCheck {
            code: "mbr-to-gpt".to_string(),
            severity: CheckSeverity::Warning,
            message:
                "Target disk uses MBR; UEFI deployment requires converting to GPT (destructive)."
                    .to_string(),
        });
    }

    CompatibilityReport { compatible, checks }
}

fn align_up_mib(bytes: u64) -> u64 {
    let rem = bytes % MIB;
    if rem == 0 {
        bytes
    } else {
        bytes + (MIB - rem)
    }
}

fn build_after_partitions(
    disk: &DiskInfo,
    profile: &DeploymentProfile,
) -> Result<Vec<PartitionInfo>, PortableOsError> {
    let total = disk.fingerprint.capacity_bytes;
    let overhead =
        MIB + profile.efi_size_bytes + profile.msr_size_bytes + profile.recovery_size_bytes + MIB;
    if total <= overhead {
        return Err(PortableOsError::InvalidInput(
            "Target disk is too small for the requested partition layout".to_string(),
        ));
    }

    let mut out = Vec::new();
    let mut cursor = MIB;
    let mut next_index = 1u32;

    if profile.msr_size_bytes > 0 {
        out.push(PartitionInfo {
            id: "plan-msr".to_string(),
            index: Some(next_index),
            label: "MSR".to_string(),
            filesystem: FilesystemType::Raw,
            role: PartitionRole::Msr,
            offset_bytes: cursor,
            size_bytes: profile.msr_size_bytes,
            used_bytes: 0,
            drive_letter: None,
            partition_guid: None,
            is_boot: false,
            is_system: false,
        });
        cursor = align_up_mib(cursor + profile.msr_size_bytes);
        next_index += 1;
    }

    out.push(PartitionInfo {
        id: "plan-efi".to_string(),
        index: Some(next_index),
        label: "System".to_string(),
        filesystem: FilesystemType::Fat32,
        role: PartitionRole::Efi,
        offset_bytes: cursor,
        size_bytes: profile.efi_size_bytes,
        used_bytes: 0,
        drive_letter: None,
        partition_guid: None,
        is_boot: false,
        is_system: true,
    });
    cursor = align_up_mib(cursor + profile.efi_size_bytes);
    next_index += 1;

    let reserved_tail = if profile.recovery_size_bytes > 0 {
        profile.recovery_size_bytes + MIB
    } else {
        MIB
    };
    let os_size = total.saturating_sub(cursor + reserved_tail);

    out.push(PartitionInfo {
        id: "plan-os".to_string(),
        index: Some(next_index),
        label: match profile.os_family {
            OsFamily::Windows => "Windows OS".to_string(),
            OsFamily::Linux => "Linux Root (/)".to_string(),
        },
        filesystem: profile.root_filesystem,
        role: PartitionRole::Os,
        offset_bytes: cursor,
        size_bytes: os_size,
        used_bytes: 0,
        drive_letter: if profile.os_family == OsFamily::Windows {
            Some("W:".to_string())
        } else {
            None
        },
        partition_guid: None,
        is_boot: true,
        is_system: false,
    });
    cursor = align_up_mib(cursor + os_size);
    next_index += 1;

    if profile.recovery_size_bytes > 0 {
        out.push(PartitionInfo {
            id: "plan-recovery".to_string(),
            index: Some(next_index),
            label: "Recovery".to_string(),
            filesystem: FilesystemType::Ntfs,
            role: PartitionRole::Recovery,
            offset_bytes: cursor,
            size_bytes: profile.recovery_size_bytes,
            used_bytes: 0,
            drive_letter: None,
            partition_guid: None,
            is_boot: false,
            is_system: false,
        });
    }

    Ok(out)
}

/// Generates an immutable two-phase `DeploymentPlan` bound to `disk.fingerprint`.
/// Always marks `dry_run_only = true` until execution phases are enabled and approved.
pub fn build_deployment_plan(
    image: &ImageMetadata,
    edition_index: u32,
    disk: &DiskInfo,
    install_method: InstallMethod,
) -> Result<DeploymentPlan, PortableOsError> {
    let edition = image
        .editions
        .iter()
        .find(|e| e.index == edition_index)
        .ok_or_else(|| {
            PortableOsError::InvalidInput(format!(
                "Edition index {edition_index} not found in image {}",
                image.file_name
            ))
        })?;

    let profile = builtin_profiles()
        .into_iter()
        .find(|p| p.os_family == image.os_family)
        .ok_or_else(|| {
            PortableOsError::InvalidInput("No deployment profile for OS family".to_string())
        })?;

    let compatibility = check_compatibility(image, edition, disk, &profile);
    let after_partitions = build_after_partitions(disk, &profile)?;

    let mut steps = Vec::new();
    let mut destructive_summary = Vec::new();
    let mut order = 1u32;

    steps.push(ExecutionStep {
        order,
        kind: ExecutionStepKind::RevalidateDiskIdentity,
        description: format!(
            "Revalidate target identity: {} ({}, serial={}, unique_id={})",
            disk.fingerprint.model,
            disk.fingerprint.device_id,
            disk.fingerprint.serial.as_deref().unwrap_or("N/A"),
            disk.fingerprint.unique_id
        ),
        destructive: false,
        target_role: None,
    });
    order += 1;

    if install_method == InstallMethod::SingleBoot || disk.partition_style == PartitionStyle::Mbr {
        destructive_summary.push(format!(
            "Erase existing partition table on {} ({})",
            disk.fingerprint.model, disk.fingerprint.device_id
        ));
        steps.push(ExecutionStep {
            order,
            kind: ExecutionStepKind::DeletePartitions,
            description: format!("Remove existing partitions on {}", disk.fingerprint.model),
            destructive: true,
            target_role: None,
        });
        order += 1;
    }

    if disk.partition_style != profile.target_partition_style {
        destructive_summary.push(format!(
            "Convert partition style from {:?} to GPT",
            disk.partition_style
        ));
        steps.push(ExecutionStep {
            order,
            kind: ExecutionStepKind::ConvertPartitionTable,
            description: "Convert target disk partition table to GPT".to_string(),
            destructive: true,
            target_role: None,
        });
        order += 1;
    }

    for part in &after_partitions {
        steps.push(ExecutionStep {
            order,
            kind: ExecutionStepKind::CreatePartition,
            description: format!(
                "Create {} partition ({:.2} GiB)",
                part.label,
                part.size_bytes as f64 / GIB as f64
            ),
            destructive: true,
            target_role: Some(part.role),
        });
        order += 1;

        if part.filesystem != FilesystemType::Raw {
            destructive_summary.push(format!(
                "Format {} partition as {:?}",
                part.label, part.filesystem
            ));
            steps.push(ExecutionStep {
                order,
                kind: ExecutionStepKind::FormatPartition,
                description: format!("Format {} as {:?}", part.label, part.filesystem),
                destructive: true,
                target_role: Some(part.role),
            });
            order += 1;
        }
    }

    steps.push(ExecutionStep {
        order,
        kind: ExecutionStepKind::ApplyImage,
        description: format!(
            "Apply {} (index {}) from {}",
            edition.name, edition.index, image.file_name
        ),
        destructive: true,
        target_role: Some(PartitionRole::Os),
    });
    order += 1;

    steps.push(ExecutionStep {
        order,
        kind: ExecutionStepKind::ConfigureBootloader,
        description: match image.os_family {
            OsFamily::Windows => "Install UEFI boot files to target ESP via BCDBoot".to_string(),
            OsFamily::Linux => "Configure GRUB EFI bootloader and filesystem UUIDs".to_string(),
        },
        destructive: false,
        target_role: Some(PartitionRole::Efi),
    });
    order += 1;

    if profile.recovery_size_bytes > 0 {
        steps.push(ExecutionStep {
            order,
            kind: ExecutionStepKind::ConfigureRecovery,
            description: "Register Windows Recovery Environment (WinRE) partition".to_string(),
            destructive: false,
            target_role: Some(PartitionRole::Recovery),
        });
        order += 1;
    }

    steps.push(ExecutionStep {
        order,
        kind: ExecutionStepKind::VerifyInstallation,
        description: "Verify partition layout, EFI boot files, and OS directory integrity"
            .to_string(),
        destructive: false,
        target_role: None,
    });

    Ok(DeploymentPlan {
        plan_id: format!(
            "plan-d{}-{}-idx{}",
            disk.fingerprint.disk_number, image.id, edition.index
        ),
        profile_id: profile.id,
        image_id: image.id.clone(),
        edition_index: edition.index,
        edition_name: edition.name.clone(),
        install_method,
        target_fingerprint: disk.fingerprint.clone(),
        compatibility,
        before_partitions: disk.partitions.clone(),
        after_partitions,
        steps,
        destructive_summary,
        requires_external_caveat_ack: disk.is_external
            || disk.fingerprint.bus_type.is_external_bus(),
        dry_run_only: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_iso::simulated_images;
    use portableos_storage::SimulatedStorageBackend;

    #[test]
    fn blocks_host_system_disk_in_compatibility_report() {
        let images = simulated_images();
        let disks = SimulatedStorageBackend::default_fixtures();
        let plan = build_deployment_plan(&images[0], 6, &disks[0], InstallMethod::SingleBoot)
            .expect("plan builds with compatibility error");
        assert!(!plan.compatibility.compatible);
        assert!(plan
            .compatibility
            .checks
            .iter()
            .any(|c| c.code == "disk-protected" && c.severity == CheckSeverity::Error));
    }

    #[test]
    fn builds_valid_windows_gpt_plan_for_sata_target() {
        let images = simulated_images();
        let disks = SimulatedStorageBackend::default_fixtures();
        let plan = build_deployment_plan(&images[0], 6, &disks[1], InstallMethod::SingleBoot)
            .expect("plan succeeds");
        assert!(plan.compatibility.compatible);
        assert!(plan.dry_run_only);
        assert_eq!(plan.after_partitions.len(), 4);
        assert_eq!(plan.after_partitions[0].role, PartitionRole::Msr);
        assert_eq!(plan.after_partitions[1].role, PartitionRole::Efi);
        assert_eq!(plan.after_partitions[2].role, PartitionRole::Os);
        assert_eq!(plan.after_partitions[3].role, PartitionRole::Recovery);
        assert_eq!(
            plan.steps[0].kind,
            ExecutionStepKind::RevalidateDiskIdentity
        );
    }

    #[test]
    fn flags_external_usb_mbr_disk_with_both_caveat_and_conversion() {
        let images = simulated_images();
        let disks = SimulatedStorageBackend::default_fixtures();
        let plan = build_deployment_plan(&images[0], 6, &disks[3], InstallMethod::ManualPartition)
            .expect("plan succeeds");
        assert!(plan.compatibility.compatible);
        assert!(plan.requires_external_caveat_ack);
        assert!(plan
            .steps
            .iter()
            .any(|s| s.kind == ExecutionStepKind::ConvertPartitionTable));
    }

    #[test]
    fn warns_on_unchecked_sha256_and_blocks_failed_checksum() {
        let disks = SimulatedStorageBackend::default_fixtures();
        let mut unchecked = simulated_images()[0].clone();
        unchecked.sha256 = "not-checked".to_string();
        unchecked.sha256_verified = false;
        let warn_plan = build_deployment_plan(&unchecked, 6, &disks[1], InstallMethod::SingleBoot)
            .expect("plan builds");
        assert!(warn_plan.compatibility.compatible);
        assert!(warn_plan
            .compatibility
            .checks
            .iter()
            .any(|c| c.code == "image-integrity" && c.severity == CheckSeverity::Warning));

        let mut mismatch = unchecked;
        mismatch.sha256 = "deadbeef".to_string();
        let err_plan = build_deployment_plan(&mismatch, 6, &disks[1], InstallMethod::SingleBoot)
            .expect("plan builds with error");
        assert!(!err_plan.compatibility.compatible);
        assert!(err_plan
            .compatibility
            .checks
            .iter()
            .any(|c| c.code == "image-integrity" && c.severity == CheckSeverity::Error));
    }

    #[test]
    fn allows_nominal_64gb_usb_with_warning_and_blocks_16gb() {
        let images = simulated_images();
        let mut disk = SimulatedStorageBackend::default_fixtures()[2].clone();

        // 58.59 GiB nominal 64GB USB drive -> compatible with warning
        disk.fingerprint.capacity_bytes = 62_914_560_000;
        let ok_plan = build_deployment_plan(&images[0], 6, &disk, InstallMethod::SingleBoot)
            .expect("plan builds");
        assert!(ok_plan.compatibility.compatible);
        assert!(ok_plan
            .compatibility
            .checks
            .iter()
            .any(|c| c.code == "disk-capacity-tight" && c.severity == CheckSeverity::Warning));

        // 16 GiB drive -> blocked
        disk.fingerprint.capacity_bytes = 16 * GIB;
        let bad_plan = build_deployment_plan(&images[0], 6, &disk, InstallMethod::SingleBoot)
            .expect("plan builds with error check");
        assert!(!bad_plan.compatibility.compatible);
    }
}
