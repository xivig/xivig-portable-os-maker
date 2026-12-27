//! Separated OS Migration & Disk Clone domain plans + WinPE environment detection
//! (Workstream E — Gates 0.6 & 0.7).
//!
//! Enforces strict product honesty:
//! - **OS Migration** (`OsMigrationPlan`) represents the file-level Robocopy + BCDBoot workflow
//!   and records whether the source is running inside an offline WinPE environment or a live OS.
//! - **Disk Clone** (`DiskClonePlan`) represents true partition/sector-level cloning preflight
//!   and fails closed (`engine_available = false`) rather than silently substituting Robocopy.

use portableos_errors::PortableOsError;
use portableos_models::{DiskFingerprint, DiskInfo, FilesystemType, OperationRisk, PartitionRole};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Detected execution environment governing snapshot consistency guarantees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WinPeEnvironmentStatus {
    pub is_winpe: bool,
    pub consistency_tier: String,
    pub warning: Option<String>,
}

/// Inspects the running Windows environment to distinguish offline WinPE from a live host OS.
pub fn detect_winpe_environment() -> WinPeEnvironmentStatus {
    #[cfg(windows)]
    {
        let system_root = std::env::var("SystemRoot").unwrap_or_default();
        let is_x_drive = system_root.to_ascii_uppercase().starts_with(r"X:\");
        let has_wpeinit = Path::new(r"X:\Windows\System32\wpeinit.exe").is_file();
        if is_x_drive && has_wpeinit {
            return WinPeEnvironmentStatus {
                is_winpe: true,
                consistency_tier: "offline-winpe".to_string(),
                warning: None,
            };
        }
        WinPeEnvironmentStatus {
            is_winpe: false,
            consistency_tier: "live-host-best-effort".to_string(),
            warning: Some(
                "Running on a live Windows host. File-level copy without VSS snapshot/WinPE \
                 cannot guarantee consistent registry hives or locked application files."
                    .to_string(),
            ),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = Path::new("");
        WinPeEnvironmentStatus {
            is_winpe: false,
            consistency_tier: "non-windows".to_string(),
            warning: Some("WinPE detection is only available on Windows hosts.".to_string()),
        }
    }
}

/// Explicit file-level Windows OS Migration plan (NOT a raw sector-by-sector disk clone).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsMigrationPlan {
    pub plan_id: String,
    pub source_fingerprint: DiskFingerprint,
    pub target_fingerprint: DiskFingerprint,
    pub source_os_drive: String,
    pub risk: OperationRisk,
    pub environment: WinPeEnvironmentStatus,
    pub requires_live_os_ack: bool,
    pub requires_external_caveat_ack: bool,
    pub boot_verification_required: bool,
    pub warnings: Vec<String>,
}

/// Scope for a true partition-aware or whole-disk clone preflight request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskCloneScope {
    WholeDisk,
    SelectedPartitions,
}

/// Explicit preflight plan for true physical disk/partition cloning (Gate 0.7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskClonePlan {
    pub plan_id: String,
    pub scope: DiskCloneScope,
    pub source_fingerprint: DiskFingerprint,
    pub target_fingerprint: DiskFingerprint,
    pub source_partition_count: usize,
    pub source_capacity_bytes: u64,
    pub target_capacity_bytes: u64,
    pub risk: OperationRisk,
    pub preflight_compatible: bool,
    /// Explicitly `false` until a verified sector/partition-aware block clone engine lands.
    pub engine_available: bool,
    pub unsupported_filesystems: Vec<String>,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

/// Validates and constructs an honest `OsMigrationPlan` reflecting live-OS vs WinPE consistency.
pub fn build_os_migration_descriptor(
    source: &DiskInfo,
    target: &DiskInfo,
    source_os_drive: &str,
    env: WinPeEnvironmentStatus,
) -> Result<OsMigrationPlan, PortableOsError> {
    if source.fingerprint.unique_id == target.fingerprint.unique_id
        || source
            .fingerprint
            .device_id
            .eq_ignore_ascii_case(&target.fingerprint.device_id)
    {
        return Err(PortableOsError::SafetyViolation(
            "Source and target disks cannot be the same physical device.".to_string(),
        ));
    }
    if !target.is_selectable_target() {
        return Err(PortableOsError::SafetyViolation(format!(
            "Target Disk {} ({}) is protected (system/boot/read-only) and cannot be overwritten.",
            target.fingerprint.disk_number, target.fingerprint.model
        )));
    }
    let mut warnings = Vec::new();
    if let Some(ref w) = env.warning {
        warnings.push(w.clone());
    }
    if target.is_external || target.fingerprint.bus_type.is_external_bus() {
        warnings.push(
            "External target OS migration is NOT Windows To Go and does not guarantee booting on arbitrary PCs."
                .to_string(),
        );
    }
    Ok(OsMigrationPlan {
        plan_id: format!(
            "osmig-d{}-to-d{}",
            source.fingerprint.disk_number, target.fingerprint.disk_number
        ),
        source_fingerprint: source.fingerprint.clone(),
        target_fingerprint: target.fingerprint.clone(),
        source_os_drive: source_os_drive.trim().to_string(),
        risk: OperationRisk::DataDestructive,
        requires_live_os_ack: !env.is_winpe,
        environment: env,
        requires_external_caveat_ack: target.is_external
            || target.fingerprint.bus_type.is_external_bus(),
        boot_verification_required: true,
        warnings,
    })
}

/// Evaluates whether a target disk satisfies strict physical disk-clone prerequisites.
/// Uses the pure-Rust raw sector-by-sector engine (`raw_clone.rs`) for `WholeDisk` clones;
/// `SelectedPartitions` stays blocked until partition-granular imaging is implemented.
pub fn build_disk_clone_preflight(
    source: &DiskInfo,
    target: &DiskInfo,
    scope: DiskCloneScope,
) -> Result<DiskClonePlan, PortableOsError> {
    if source.fingerprint.unique_id == target.fingerprint.unique_id
        || source
            .fingerprint
            .device_id
            .eq_ignore_ascii_case(&target.fingerprint.device_id)
    {
        return Err(PortableOsError::SafetyViolation(
            "Source and target disks cannot be the same physical device.".to_string(),
        ));
    }
    if !target.is_selectable_target() {
        return Err(PortableOsError::SafetyViolation(format!(
            "Target Disk {} ({}) is protected (system/boot/read-only) and cannot be cloned onto.",
            target.fingerprint.disk_number, target.fingerprint.model
        )));
    }

    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let mut unsupported_filesystems = Vec::new();

    if target.fingerprint.capacity_bytes < source.fingerprint.capacity_bytes {
        blockers.push(format!(
            "Destination capacity ({} bytes) is smaller than source capacity ({} bytes). Raw sector cloning requires destination >= source; use OS Migration or a filesystem-aware resizer.",
            target.fingerprint.capacity_bytes, source.fingerprint.capacity_bytes
        ));
    }

    for part in &source.partitions {
        if part.role == PartitionRole::Msr || part.role == PartitionRole::Unallocated {
            continue;
        }
        if !matches!(
            part.filesystem,
            FilesystemType::Ntfs | FilesystemType::Fat32 | FilesystemType::ExFat
        ) {
            let label = format!("partition {:?} ({:?})", part.index, part.filesystem);
            if !unsupported_filesystems.contains(&label) {
                unsupported_filesystems.push(label);
            }
        }
    }
    if !unsupported_filesystems.is_empty() {
        warnings.push(format!(
            "Source contains non-Windows filesystems requiring raw block-level copy: {}.",
            unsupported_filesystems.join(", ")
        ));
    }
    let engine_available = scope == DiskCloneScope::WholeDisk;
    if !engine_available {
        blockers.push(
            "Selected-partition raw cloning is not yet supported. Choose Whole Disk raw clone or OS Migration (File-Level)."
                .to_string(),
        );
    }

    Ok(DiskClonePlan {
        plan_id: format!(
            "clone-preflight-d{}-to-d{}",
            source.fingerprint.disk_number, target.fingerprint.disk_number
        ),
        scope,
        source_fingerprint: source.fingerprint.clone(),
        target_fingerprint: target.fingerprint.clone(),
        source_partition_count: source.partitions.len(),
        source_capacity_bytes: source.fingerprint.capacity_bytes,
        target_capacity_bytes: target.fingerprint.capacity_bytes,
        risk: OperationRisk::DataDestructive,
        preflight_compatible: target.fingerprint.capacity_bytes
            >= source.fingerprint.capacity_bytes
            && unsupported_filesystems.is_empty(),
        engine_available,
        unsupported_filesystems,
        blockers,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{BusType, HealthStatus, MediaType, PartitionInfo, PartitionStyle};

    fn make_disk(num: u32, uid: &str, cap_gib: u64, is_sys: bool, is_usb: bool) -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number: num,
                device_id: format!(r"\\.\PHYSICALDRIVE{num}"),
                model: format!("Test Disk {num}"),
                serial: Some(format!("SER-{num}")),
                capacity_bytes: cap_gib * 1024 * 1024 * 1024,
                bus_type: if is_usb { BusType::Usb } else { BusType::Nvme },
                unique_id: uid.to_string(),
            },
            media_type: MediaType::Ssd,
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: PartitionStyle::Gpt,
            is_system_disk: is_sys,
            is_boot_disk: is_sys,
            is_external: is_usb,
            is_removable: false,
            is_read_only: false,
            partitions: vec![PartitionInfo {
                id: format!("d{num}-p1"),
                index: Some(1),
                label: "Windows".to_string(),
                filesystem: FilesystemType::Ntfs,
                role: PartitionRole::Os,
                offset_bytes: 1024 * 1024,
                size_bytes: (cap_gib - 1) * 1024 * 1024 * 1024,
                used_bytes: 20 * 1024 * 1024 * 1024,
                drive_letter: Some("C:".to_string()),
                partition_guid: None,
                is_boot: is_sys,
                is_system: is_sys,
            }],
        }
    }

    #[test]
    fn rejects_same_disk_and_protected_target() {
        let sys = make_disk(0, "uid-0", 256, true, false);
        assert!(build_disk_clone_preflight(&sys, &sys, DiskCloneScope::WholeDisk).is_err());
        let other = make_disk(1, "uid-1", 512, false, false);
        assert!(build_disk_clone_preflight(&other, &sys, DiskCloneScope::WholeDisk).is_err());
        assert!(build_os_migration_descriptor(
            &other,
            &sys,
            r"D:\",
            WinPeEnvironmentStatus {
                is_winpe: true,
                consistency_tier: "offline-winpe".to_string(),
                warning: None,
            }
        )
        .is_err());
    }

    #[test]
    fn rejects_smaller_target_and_never_fakes_engine_availability() {
        let src = make_disk(0, "uid-0", 512, true, false);
        let small = make_disk(1, "uid-1", 256, false, true);
        let plan = build_disk_clone_preflight(&src, &small, DiskCloneScope::WholeDisk).unwrap();
        assert!(!plan.preflight_compatible);
        assert!(plan.engine_available);
        assert!(plan.blockers.iter().any(|b| b.contains("smaller")));

        let large = make_disk(2, "uid-2", 512, false, false);
        let ok_preflight =
            build_disk_clone_preflight(&src, &large, DiskCloneScope::WholeDisk).unwrap();
        assert!(ok_preflight.preflight_compatible);
        assert!(ok_preflight.engine_available);
        let partial_preflight =
            build_disk_clone_preflight(&src, &large, DiskCloneScope::SelectedPartitions).unwrap();
        assert!(!partial_preflight.engine_available);
    }

    #[test]
    fn flags_live_host_os_migration_and_clears_ack_in_winpe() {
        let src = make_disk(0, "uid-0", 256, true, false);
        let dst = make_disk(1, "uid-1", 256, false, true);
        let live = build_os_migration_descriptor(
            &src,
            &dst,
            r"C:\",
            WinPeEnvironmentStatus {
                is_winpe: false,
                consistency_tier: "live-host-best-effort".to_string(),
                warning: Some("live host".to_string()),
            },
        )
        .unwrap();
        assert!(live.requires_live_os_ack);
        assert!(live.requires_external_caveat_ack);
        assert!(live.boot_verification_required);

        let pe = build_os_migration_descriptor(
            &src,
            &dst,
            r"C:\",
            WinPeEnvironmentStatus {
                is_winpe: true,
                consistency_tier: "offline-winpe".to_string(),
                warning: None,
            },
        )
        .unwrap();
        assert!(!pe.requires_live_os_ack);
    }
}
