//! Safe, allowlisted DiskPart-backed Partition Utility (Phase 2 & 7).
//!
//! Enforces strict safety rules:
//! - Hard-blocks any system, boot, or read-only disk.
//! - Rejects `C:` as an assigned/removed drive letter.
//! - Sanitizes volume labels and generates `REM`-commented CRLF DiskPart scripts.
//! - Uses VDS-safe `primary` partitions on removable USB flash media.
//! - Requires explicit typed confirmation (`CLEAN DISK N` / `MODIFY DISK N`) and
//!   identity revalidation before executing any real write.

use crate::real_runner::{
    validate_diskpart_script, ActiveJobCancel, ProgressUpdate, RealWindowsCommandRunner,
};
use portableos_errors::PortableOsError;
use portableos_executor::PlannedCommand;
use portableos_models::{DiskFingerprint, DiskInfo, PartitionStyle};
use portableos_security::{enforce_pre_write_guard, DestructiveApprovalToken};
use portableos_storage::StorageProvider;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Duration;
use windows_recovery::{WINRE_GPT_ATTRIBUTES_HEX, WINRE_GPT_TYPE_GUID};

/// Windows DiskPart refuses to format FAT32 volumes larger than 32 GiB (32,768 MiB).
const MAX_WINDOWS_DISKPART_FAT32_MIB: u64 = 32_768;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PartitionFs {
    // Windows native (DiskPart format supported)
    Ntfs,
    Fat32,
    Exfat,
    Refs,
    // macOS (detected on Windows; requires macOS diskutil to format)
    Apfs,
    #[serde(rename = "hfs-plus")]
    HfsPlus,
    // Linux (detected on Windows; requires Linux/WSL2 mkfs.* to format)
    Ext2,
    Ext3,
    Ext4,
    Btrfs,
    Xfs,
    Zfs,
    Swap,
    // ARM / Embedded / SBC (detected on Windows; requires Linux mkfs.f2fs / mksquashfs)
    F2fs,
    SquashFs,
}

impl PartitionFs {
    fn as_diskpart(self) -> Result<&'static str, PortableOsError> {
        match self {
            PartitionFs::Ntfs => Ok("ntfs"),
            PartitionFs::Fat32 => Ok("fat32"),
            PartitionFs::Exfat => Ok("exfat"),
            PartitionFs::Refs => Ok("refs"),
            other => Err(PortableOsError::InvalidInput(format!(
                "Windows DiskPart cannot natively format {} (`{}`). {}; for universal read/write across Windows, macOS, Linux, and ARM, choose exFAT or FAT32.",
                other.display_name(),
                other.display_name().to_ascii_lowercase(),
                other.native_tool_hint()
            ))),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            PartitionFs::Ntfs => "NTFS",
            PartitionFs::Fat32 => "FAT32",
            PartitionFs::Exfat => "exFAT",
            PartitionFs::Refs => "ReFS",
            PartitionFs::Apfs => "APFS",
            PartitionFs::HfsPlus => "HFS+",
            PartitionFs::Ext2 => "ext2",
            PartitionFs::Ext3 => "ext3",
            PartitionFs::Ext4 => "ext4",
            PartitionFs::Btrfs => "Btrfs",
            PartitionFs::Xfs => "XFS",
            PartitionFs::Zfs => "ZFS",
            PartitionFs::Swap => "Linux Swap",
            PartitionFs::F2fs => "F2FS",
            PartitionFs::SquashFs => "SquashFS",
        }
    }

    pub fn native_tool_hint(self) -> &'static str {
        match self {
            PartitionFs::Ntfs | PartitionFs::Fat32 | PartitionFs::Exfat | PartitionFs::Refs => {
                "Supported natively on Windows via DiskPart"
            }
            PartitionFs::Apfs => "Use macOS Disk Utility or `diskutil apfs create`",
            PartitionFs::HfsPlus => "Use macOS Disk Utility or `diskutil eraseVolume JHFS+`",
            PartitionFs::Ext2 => "Use Linux/WSL2 `mkfs.ext2`",
            PartitionFs::Ext3 => "Use Linux/WSL2 `mkfs.ext3`",
            PartitionFs::Ext4 => "Use Linux/WSL2 `mkfs.ext4`",
            PartitionFs::Btrfs => "Use Linux/WSL2 `mkfs.btrfs`",
            PartitionFs::Xfs => "Use Linux/WSL2 `mkfs.xfs`",
            PartitionFs::Zfs => "Use OpenZFS (`zpool create` / `zfs create`)",
            PartitionFs::Swap => "Use Linux/WSL2 `mkswap`",
            PartitionFs::F2fs => "Use Linux/WSL2 `mkfs.f2fs` (common on ARM/Android/SBC flash)",
            PartitionFs::SquashFs => {
                "Use Linux/WSL2 `mksquashfs` (read-only ARM/embedded image FS)"
            }
        }
    }

    fn to_filesystem_type(self) -> portableos_models::FilesystemType {
        match self {
            PartitionFs::Ntfs => portableos_models::FilesystemType::Ntfs,
            PartitionFs::Fat32 => portableos_models::FilesystemType::Fat32,
            PartitionFs::Exfat => portableos_models::FilesystemType::ExFat,
            PartitionFs::Refs => portableos_models::FilesystemType::Refs,
            PartitionFs::Apfs => portableos_models::FilesystemType::Apfs,
            PartitionFs::HfsPlus => portableos_models::FilesystemType::HfsPlus,
            PartitionFs::Ext2 => portableos_models::FilesystemType::Ext2,
            PartitionFs::Ext3 => portableos_models::FilesystemType::Ext3,
            PartitionFs::Ext4 => portableos_models::FilesystemType::Ext4,
            PartitionFs::Btrfs => portableos_models::FilesystemType::Btrfs,
            PartitionFs::Xfs => portableos_models::FilesystemType::Xfs,
            PartitionFs::Zfs => portableos_models::FilesystemType::Zfs,
            PartitionFs::Swap => portableos_models::FilesystemType::Swap,
            PartitionFs::F2fs => portableos_models::FilesystemType::F2fs,
            PartitionFs::SquashFs => portableos_models::FilesystemType::SquashFs,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PartitionCreateKind {
    Primary,
    Efi,
    Msr,
    Recovery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum PartitionAction {
    ConvertStyle {
        style: PartitionStyle,
    },
    CleanDisk,
    CreatePartition {
        kind: PartitionCreateKind,
        size_mb: Option<u64>,
        filesystem: Option<PartitionFs>,
        label: Option<String>,
        drive_letter: Option<char>,
    },
    FormatPartition {
        partition_number: u32,
        filesystem: PartitionFs,
        label: Option<String>,
        quick: bool,
    },
    DeletePartition {
        partition_number: u32,
    },
    ResizePartition {
        partition_number: u32,
        shrink_mb: Option<u64>,
        extend: bool,
    },
    AssignDriveLetter {
        partition_number: u32,
        drive_letter: char,
    },
    RemoveDriveLetter {
        partition_number: u32,
        drive_letter: char,
    },
}

/// Finding 13 (P1): Explicit risk tier separating reversible metadata edits from
/// structural partition changes and data-destructive actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartitionRiskLevel {
    ReadOnly,
    ReversibleConfig,
    StructuralModification,
    #[default]
    DataDestructive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartitionOperationPlan {
    pub plan_id: String,
    pub target_fingerprint: DiskFingerprint,
    pub summary: String,
    pub destructive: bool,
    #[serde(default)]
    pub risk_level: PartitionRiskLevel,
    pub confirmation_phrase: String,
    pub warnings: Vec<String>,
    pub diskpart_script: String,
    pub command: PlannedCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartitionOperationResult {
    pub plan_id: String,
    pub dry_run: bool,
    pub summary: String,
    pub output: String,
    pub diskpart_script: String,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub verification_note: String,
}

fn sanitize_label(
    raw: Option<&str>,
    fs: Option<PartitionFs>,
) -> Result<Option<String>, PortableOsError> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let (max_len, fs_name) = match fs {
        Some(PartitionFs::Fat32) => (11usize, "FAT32"),
        Some(PartitionFs::Exfat) => (11usize, "exFAT"),
        Some(PartitionFs::Refs) => (32usize, "ReFS"),
        Some(PartitionFs::Ntfs) | Some(_) | None => (32usize, "NTFS"),
    };
    if text.len() > max_len
        || !text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(PortableOsError::InvalidInput(format!(
            "Volume label for {fs_name} must be 1–{max_len} ASCII letters, digits, '-' or '_' (no spaces or quotes)."
        )));
    }
    Ok(Some(text.to_string()))
}

fn validate_drive_letter(letter: char) -> Result<char, PortableOsError> {
    let upper = letter.to_ascii_uppercase();
    if !upper.is_ascii_uppercase() || upper == 'A' || upper == 'B' || upper == 'C' {
        return Err(PortableOsError::SafetyViolation(format!(
            "Drive letter `{letter}:` is protected or invalid (allowed: D–Z)."
        )));
    }
    Ok(upper)
}

fn validate_partition_number(disk: &DiskInfo, num: u32) -> Result<(), PortableOsError> {
    if num == 0 {
        return Err(PortableOsError::InvalidInput(
            "Partition number must be >= 1.".to_string(),
        ));
    }
    if !disk.partitions.is_empty() && !disk.partitions.iter().any(|p| p.index == Some(num)) {
        return Err(PortableOsError::InvalidInput(format!(
            "Partition {num} does not exist on Disk {} ({}).",
            disk.fingerprint.disk_number, disk.fingerprint.model
        )));
    }
    Ok(())
}

/// Generates a validated, safe DiskPart script plan for a single partition utility action.
pub fn build_partition_operation_plan(
    disk: &DiskInfo,
    action: &PartitionAction,
) -> Result<PartitionOperationPlan, PortableOsError> {
    if disk.is_system_disk || disk.is_boot_disk || disk.is_read_only {
        return Err(PortableOsError::SafetyViolation(format!(
            "Disk {} ({}) is protected (system/boot/read-only) and cannot be modified.",
            disk.fingerprint.disk_number, disk.fingerprint.model
        )));
    }

    let disk_num = disk.fingerprint.disk_number;
    let is_removable = disk.is_removable;
    let mut warnings = Vec::new();
    let mut lines = vec![
        format!("REM Xivig OS Studio Partition Utility (Disk {disk_num})"),
        format!(
            "REM Verified Target: {} | serial={} | unique_id={}",
            disk.fingerprint.model,
            disk.fingerprint.serial.as_deref().unwrap_or("N/A"),
            disk.fingerprint.unique_id
        ),
        format!("select disk {disk_num}"),
    ];

    let (summary, destructive, confirm_verb, op_tag) = match action {
        PartitionAction::ConvertStyle { style } => match style {
            PartitionStyle::Gpt | PartitionStyle::Mbr => {
                let target_label = if *style == PartitionStyle::Gpt {
                    "GPT"
                } else {
                    "MBR"
                };
                if disk.partition_style == *style {
                    return Err(PortableOsError::InvalidInput(format!(
                        "Disk {disk_num} ({}) is already {target_label}. No conversion is needed.",
                        disk.fingerprint.model
                    )));
                }
                if !disk.partitions.is_empty() {
                    return Err(PortableOsError::InvalidInput(format!(
                        "Disk {disk_num} ({}) still has {} partition(s). Windows DiskPart cannot convert non-empty disks — run 'Clean Disk' first (erases all data), then convert to {target_label}.",
                        disk.fingerprint.model,
                        disk.partitions.len()
                    )));
                }
                if is_removable {
                    warnings.push(
                        "Removable USB flash drive: some USB controllers reject DiskPart GPT/MBR conversion (`not convertible`) even when empty."
                            .to_string(),
                    );
                }
                lines.push(if *style == PartitionStyle::Gpt {
                    "convert gpt".to_string()
                } else {
                    "convert mbr".to_string()
                });
                (
                    format!("Convert Disk {disk_num} partition table to {target_label}"),
                    true,
                    "MODIFY",
                    if *style == PartitionStyle::Gpt {
                        "convert-gpt"
                    } else {
                        "convert-mbr"
                    },
                )
            }
            _ => {
                return Err(PortableOsError::InvalidInput(
                    "Target partition style must be GPT or MBR.".to_string(),
                ));
            }
        },
        PartitionAction::CleanDisk => {
            warnings.push(
                "ALL partitions and data on this disk will be permanently erased.".to_string(),
            );
            lines.push("clean".to_string());
            (
                format!(
                    "Erase all partitions on Disk {disk_num} ({})",
                    disk.fingerprint.model
                ),
                true,
                "CLEAN",
                "clean",
            )
        }
        PartitionAction::CreatePartition {
            kind,
            size_mb,
            filesystem,
            label,
            drive_letter,
        } => {
            let safe_label = sanitize_label(label.as_deref(), *filesystem)?;
            let safe_letter = drive_letter.map(validate_drive_letter).transpose()?;
            let mut effective_kind = *kind;
            if is_removable
                && matches!(
                    effective_kind,
                    PartitionCreateKind::Efi | PartitionCreateKind::Msr
                )
            {
                warnings.push(
                    "Removable USB media: Windows VDS rejects EFI/MSR types, so using VDS-safe `primary`."
                        .to_string(),
                );
                effective_kind = PartitionCreateKind::Primary;
            }
            let type_kw = match effective_kind {
                PartitionCreateKind::Primary | PartitionCreateKind::Recovery => "primary",
                PartitionCreateKind::Efi => "efi",
                PartitionCreateKind::Msr => "msr",
            };
            if let Some(mb) = size_mb {
                if *mb < 16 {
                    return Err(PortableOsError::InvalidInput(
                        "Partition size must be at least 16 MiB.".to_string(),
                    ));
                }
                lines.push(format!("create partition {type_kw} size={mb}"));
            } else {
                lines.push(format!("create partition {type_kw}"));
            }

            if effective_kind != PartitionCreateKind::Msr {
                if *filesystem == Some(PartitionFs::Fat32) {
                    let used_bytes: u64 = disk.partitions.iter().map(|p| p.size_bytes).sum();
                    let est_mb = size_mb.unwrap_or_else(|| {
                        disk.fingerprint.capacity_bytes.saturating_sub(used_bytes) / MIB
                    });
                    if est_mb > MAX_WINDOWS_DISKPART_FAT32_MIB {
                        return Err(PortableOsError::InvalidInput(format!(
                            "Windows DiskPart cannot format FAT32 partitions larger than 32 GiB (estimated {:.1} GiB). Choose exFAT or NTFS, or set a size <= 32768 MiB.",
                            est_mb as f64 / 1024.0
                        )));
                    }
                }
                if let Some(fs) = filesystem {
                    let dp_fs = fs.as_diskpart()?;
                    let mut fmt_line = format!("format quick fs={dp_fs}");
                    if let Some(lbl) = &safe_label {
                        fmt_line.push_str(&format!(" label={lbl}"));
                    }
                    lines.push(fmt_line);
                }
                if let Some(ch) = safe_letter {
                    lines.push(format!("assign letter={ch}"));
                }
                if *kind == PartitionCreateKind::Recovery {
                    if is_removable {
                        warnings.push(
                            "Removable USB media: omitting Recovery GPT type GUID and hidden attributes."
                                .to_string(),
                        );
                    } else if disk.partition_style == PartitionStyle::Gpt {
                        lines.push(format!("set id={WINRE_GPT_TYPE_GUID} override"));
                        lines.push(format!("gpt attributes={WINRE_GPT_ATTRIBUTES_HEX}"));
                    }
                }
            }
            (
                format!(
                    "Create {} partition on Disk {disk_num} ({})",
                    type_kw.to_uppercase(),
                    size_mb
                        .map(|m| format!("{m} MiB"))
                        .unwrap_or_else(|| "max remaining".to_string())
                ),
                true,
                "MODIFY",
                "create-part",
            )
        }
        PartitionAction::FormatPartition {
            partition_number,
            filesystem,
            label,
            quick,
        } => {
            validate_partition_number(disk, *partition_number)?;
            if *filesystem == PartitionFs::Fat32 {
                if let Some(part) = disk
                    .partitions
                    .iter()
                    .find(|p| p.index == Some(*partition_number))
                {
                    let size_mb = part.size_bytes / MIB;
                    if size_mb > MAX_WINDOWS_DISKPART_FAT32_MIB {
                        return Err(PortableOsError::InvalidInput(format!(
                            "Windows DiskPart cannot format FAT32 partitions larger than 32 GiB (Partition {partition_number} is {:.1} GiB). Choose exFAT or NTFS.",
                            size_mb as f64 / 1024.0
                        )));
                    }
                }
            }
            let dp_fs = filesystem.as_diskpart()?;
            let safe_label = sanitize_label(label.as_deref(), Some(*filesystem))?;
            lines.push(format!("select partition {partition_number}"));
            let mut fmt_line = if *quick {
                format!("format quick fs={dp_fs}")
            } else {
                format!("format fs={dp_fs}")
            };
            if let Some(lbl) = &safe_label {
                fmt_line.push_str(&format!(" label={lbl}"));
            }
            lines.push(fmt_line);
            warnings.push(format!(
                "All files on Disk {disk_num}, Partition {partition_number} will be erased."
            ));
            (
                format!(
                    "Format Disk {disk_num} Partition {partition_number} as {}",
                    dp_fs.to_uppercase()
                ),
                true,
                "MODIFY",
                "format-part",
            )
        }
        PartitionAction::DeletePartition { partition_number } => {
            validate_partition_number(disk, *partition_number)?;
            lines.push(format!("select partition {partition_number}"));
            lines.push("delete partition override".to_string());
            warnings.push(format!(
                "Disk {disk_num}, Partition {partition_number} will be deleted permanently."
            ));
            (
                format!("Delete Disk {disk_num} Partition {partition_number}"),
                true,
                "MODIFY",
                "delete-part",
            )
        }
        PartitionAction::ResizePartition {
            partition_number,
            shrink_mb,
            extend,
        } => {
            validate_partition_number(disk, *partition_number)?;
            lines.push(format!("select partition {partition_number}"));
            if *extend {
                lines.push("extend".to_string());
                (
                    format!("Extend Disk {disk_num} Partition {partition_number} into adjacent free space"),
                    false,
                    "MODIFY",
                    "extend-part",
                )
            } else if let Some(mb) = shrink_mb {
                if *mb < 16 {
                    return Err(PortableOsError::InvalidInput(
                        "Shrink amount must be at least 16 MiB.".to_string(),
                    ));
                }
                lines.push(format!("shrink desired={mb}"));
                (
                    format!("Shrink Disk {disk_num} Partition {partition_number} by {mb} MiB"),
                    false,
                    "MODIFY",
                    "shrink-part",
                )
            } else {
                return Err(PortableOsError::InvalidInput(
                    "Specify either `shrink_mb` or `extend = true`.".to_string(),
                ));
            }
        }
        PartitionAction::AssignDriveLetter {
            partition_number,
            drive_letter,
        } => {
            validate_partition_number(disk, *partition_number)?;
            let ch = validate_drive_letter(*drive_letter)?;
            lines.push(format!("select partition {partition_number}"));
            lines.push(format!("assign letter={ch}"));
            (
                format!(
                    "Assign drive letter {ch}: to Disk {disk_num} Partition {partition_number}"
                ),
                false,
                "MODIFY",
                "assign-letter",
            )
        }
        PartitionAction::RemoveDriveLetter {
            partition_number,
            drive_letter,
        } => {
            validate_partition_number(disk, *partition_number)?;
            let ch = validate_drive_letter(*drive_letter)?;
            lines.push(format!("select partition {partition_number}"));
            lines.push(format!("remove letter={ch}"));
            (
                format!(
                    "Remove drive letter {ch}: from Disk {disk_num} Partition {partition_number}"
                ),
                false,
                "MODIFY",
                "remove-letter",
            )
        }
    };

    let risk_level = match action {
        PartitionAction::CleanDisk
        | PartitionAction::DeletePartition { .. }
        | PartitionAction::FormatPartition { .. }
        | PartitionAction::ConvertStyle { .. } => PartitionRiskLevel::DataDestructive,
        PartitionAction::CreatePartition { .. } | PartitionAction::ResizePartition { .. } => {
            PartitionRiskLevel::StructuralModification
        }
        PartitionAction::AssignDriveLetter { .. } | PartitionAction::RemoveDriveLetter { .. } => {
            PartitionRiskLevel::ReversibleConfig
        }
    };
    // Finding 13: Treat resize/shrink/extend as destructive-guarded too, because interruption
    // during partition resizing can corrupt filesystem metadata or user data.
    let destructive_flag = destructive || matches!(action, PartitionAction::ResizePartition { .. });

    lines.push("exit".to_string());
    let plan_id = format!("part-d{disk_num}-{op_tag}");
    let diskpart_script = lines.join("\r\n") + "\r\n";
    let command = PlannedCommand {
        program: "diskpart.exe".to_string(),
        args: vec!["/s".to_string(), format!("<temp>\\{plan_id}.txt")],
        stage: "partition-utility".to_string(),
        destructive: destructive_flag,
    };

    Ok(PartitionOperationPlan {
        plan_id,
        target_fingerprint: disk.fingerprint.clone(),
        summary,
        destructive: destructive_flag,
        risk_level,
        confirmation_phrase: format!("{confirm_verb} DISK {disk_num}"),
        warnings,
        diskpart_script,
        command,
    })
}

/// Builds a follow-up DiskPart script that explicitly selects a newly created partition
/// and replays its `format` / `assign` / `set id` / `gpt attributes` lines.
/// Used when Windows VDS on removable USB media returns `There is no volume selected`
/// immediately after `create partition primary`.
fn build_format_followup_script(
    original_script: &str,
    disk_number: u32,
    new_partition_number: u32,
) -> Option<String> {
    let mut tail_ops = Vec::new();
    let mut seen_create = false;
    for raw in original_script.replace("\r\n", "\n").lines() {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("create partition ") {
            seen_create = true;
            continue;
        }
        if !seen_create || lower.is_empty() || lower == "exit" || lower.starts_with("rem") {
            continue;
        }
        if lower.starts_with("format ")
            || lower.starts_with("assign letter=")
            || lower.starts_with("set id=")
            || lower.starts_with("gpt attributes=0x")
        {
            tail_ops.push(trimmed.to_string());
        }
    }
    if tail_ops.is_empty() {
        return None;
    }
    let mut lines = vec![
        format!("REM Xivig OS Studio Partition Utility Follow-up (Disk {disk_number})"),
        format!("select disk {disk_number}"),
        format!("select partition {new_partition_number}"),
    ];
    lines.extend(tail_ops);
    lines.push("exit".to_string());
    Some(lines.join("\r\n") + "\r\n")
}

/// Finding 14 (P1): Compares the refreshed live partition table against the expected outcome
/// of a `PartitionAction` instead of trusting a DiskPart exit code alone.
/// Canonical expected state for a target partition after an approved operation (P0 Finding 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedPartitionState {
    pub disk_fingerprint: DiskFingerprint,
    pub partition_number: Option<u32>,
    pub offset_bytes: Option<u64>,
    pub size_bytes: Option<u64>,
    pub partition_type: Option<String>,
    pub filesystem: Option<portableos_models::FilesystemType>,
    pub drive_letter: Option<char>,
}

/// Computes a strict alignment tolerance:
/// - Small operations (`< 256 MiB`): `min(4 MiB, max(1 MiB, 2% of target_bytes))`
/// - Larger operations (`>= 256 MiB`): `min(64 MiB, max(4 MiB, 1% of target_bytes))`
fn proportional_size_tolerance(target_bytes: u64) -> u64 {
    if target_bytes < 256 * MIB {
        (target_bytes / 50).clamp(MIB, 4 * MIB)
    } else {
        (target_bytes / 100).clamp(4 * MIB, 64 * MIB)
    }
}

/// Computes the largest contiguous unallocated byte extent `(start, len)` from pre-operation
/// partition geometry, respecting 1 MiB GPT start/end alignment margins (P0 Finding 5).
pub fn largest_contiguous_free_extent(disk: &DiskInfo) -> Option<(u64, u64)> {
    let cap = disk.fingerprint.capacity_bytes;
    let margin = MIB;
    if cap <= 2 * margin {
        return None;
    }
    let usable_start = margin;
    let usable_end = cap.saturating_sub(margin);
    let mut intervals: Vec<(u64, u64)> = disk
        .partitions
        .iter()
        .filter(|p| p.size_bytes > 0)
        .map(|p| (p.offset_bytes, p.offset_bytes.saturating_add(p.size_bytes)))
        .collect();
    intervals.sort_by_key(|(s, _)| *s);
    let mut cursor = usable_start;
    let mut best: Option<(u64, u64)> = None;
    for (start, end) in intervals {
        let clamped_s = start.max(usable_start);
        if clamped_s > cursor {
            let gap = clamped_s - cursor;
            if best.is_none_or(|(_, bl)| gap > bl) {
                best = Some((cursor, gap));
            }
        }
        cursor = cursor.max(end);
    }
    if usable_end > cursor {
        let gap = usable_end - cursor;
        if best.is_none_or(|(_, bl)| gap > bl) {
            best = Some((cursor, gap));
        }
    }
    best
}

/// Checks whether a created partition's observed `role` / `partition_guid` matches `kind`.
fn created_partition_matches_kind(
    created: &portableos_models::PartitionInfo,
    kind: &PartitionCreateKind,
) -> bool {
    let guid_upper = created
        .partition_guid
        .as_deref()
        .map(|g| g.trim().trim_matches(['{', '}']).to_ascii_uppercase());
    match kind {
        PartitionCreateKind::Efi => {
            created.role == portableos_models::PartitionRole::Efi
                || guid_upper.as_deref() == Some("C12A7328-F81F-11D2-BA4B-00A0C93EC93B")
        }
        PartitionCreateKind::Msr => {
            created.role == portableos_models::PartitionRole::Msr
                || guid_upper.as_deref() == Some("E3C9E316-0B5C-4DB8-817D-F92DF00215AE")
        }
        PartitionCreateKind::Recovery => {
            created.role == portableos_models::PartitionRole::Recovery
                || guid_upper.as_deref() == Some("DE94BBA4-06D1-4D40-A16A-BFD50179D6AC")
        }
        PartitionCreateKind::Primary => {
            matches!(
                created.role,
                portableos_models::PartitionRole::Data | portableos_models::PartitionRole::Os
            ) || guid_upper.as_deref() == Some("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7")
        }
    }
}

fn assert_unrelated_partitions_unchanged(
    pre_disk: &DiskInfo,
    post_disk: &DiskInfo,
    excluded_index: Option<u32>,
    op_label: &str,
) -> Option<String> {
    for pre_p in &pre_disk.partitions {
        let Some(idx) = pre_p.index else {
            continue;
        };
        if Some(idx) == excluded_index {
            continue;
        }
        let Some(post_p) = post_disk.partitions.iter().find(|p| p.index == Some(idx)) else {
            return Some(format!(
                "Post-op mismatch: unrelated Partition {idx} vanished during {op_label}."
            ));
        };
        if post_p.offset_bytes != pre_p.offset_bytes || post_p.size_bytes != pre_p.size_bytes {
            return Some(format!(
                "Post-op mismatch: unrelated Partition {idx} geometry changed during {op_label} (before offset={} size={}, after offset={} size={}).",
                pre_p.offset_bytes, pre_p.size_bytes, post_p.offset_bytes, post_p.size_bytes
            ));
        }
        if post_p.filesystem != pre_p.filesystem {
            return Some(format!(
                "Post-op mismatch: unrelated Partition {idx} filesystem changed during {op_label} ({:?} -> {:?}).",
                pre_p.filesystem, post_p.filesystem
            ));
        }
        let pre_letter = pre_p
            .drive_letter
            .as_deref()
            .and_then(|s| s.trim().chars().next())
            .map(|c| c.to_ascii_uppercase());
        let post_letter = post_p
            .drive_letter
            .as_deref()
            .and_then(|s| s.trim().chars().next())
            .map(|c| c.to_ascii_uppercase());
        if post_letter != pre_letter {
            return Some(format!(
                "Post-op mismatch: unrelated Partition {idx} drive letter changed during {op_label} ({pre_letter:?} -> {post_letter:?})."
            ));
        }
    }
    None
}

/// Verifies a refreshed post-operation disk against the FULL pre-operation partition inventory
/// and the approved `PartitionAction` (P0 Finding 5).
pub fn verify_partition_operation_against_pre(
    pre_disk: &DiskInfo,
    post_disk: &DiskInfo,
    action: &PartitionAction,
) -> (bool, String) {
    match action {
        PartitionAction::CreatePartition {
            kind,
            size_mb,
            filesystem,
            drive_letter,
            ..
        } => {
            let pre_indices: HashSet<u32> =
                pre_disk.partitions.iter().filter_map(|p| p.index).collect();
            let new_parts: Vec<_> = post_disk
                .partitions
                .iter()
                .filter(|p| p.index.is_some_and(|i| !pre_indices.contains(&i)))
                .collect();
            if post_disk.partitions.len() != pre_disk.partitions.len() + 1 || new_parts.len() != 1 {
                return (
                    false,
                    format!(
                        "Post-op mismatch: expected exactly 1 new partition (before={}, after={}, new={}).",
                        pre_disk.partitions.len(),
                        post_disk.partitions.len(),
                        new_parts.len()
                    ),
                );
            }
            if let Some(msg) =
                assert_unrelated_partitions_unchanged(pre_disk, post_disk, None, "CreatePartition")
            {
                return (false, msg);
            }
            let created = new_parts[0];
            // P1 Finding 5: Verify actual partition role / GPT type GUID against requested kind!
            if !created_partition_matches_kind(created, kind) {
                return (
                    false,
                    format!(
                        "Post-op mismatch: new Partition {:?} role={:?} guid={:?} does not match requested kind {:?}.",
                        created.index, created.role, created.partition_guid, kind
                    ),
                );
            }
            // P0 Finding 5: Derive expected extent from actual contiguous free-extent map
            // instead of naive summed partition-size subtraction!
            let free_extent = largest_contiguous_free_extent(pre_disk);
            let free_pre = free_extent.map(|(_, len)| len).unwrap_or(0);
            let derived_size_bytes = size_mb.map(|m| m.saturating_mul(MIB)).unwrap_or(free_pre);
            let expected = ExpectedPartitionState {
                disk_fingerprint: pre_disk.fingerprint.clone(),
                partition_number: created.index,
                offset_bytes: if size_mb.is_none() {
                    free_extent.map(|(s, _)| s)
                } else {
                    None
                },
                size_bytes: Some(derived_size_bytes),
                partition_type: Some(format!("{kind:?}")),
                filesystem: filesystem.map(|fs_req| fs_req.to_filesystem_type()),
                drive_letter: *drive_letter,
            };
            // Reject overlapping byte ranges against pre-existing partitions.
            let c_start = created.offset_bytes;
            let c_end = created.offset_bytes.saturating_add(created.size_bytes);
            for pre_p in &pre_disk.partitions {
                let p_start = pre_p.offset_bytes;
                let p_end = pre_p.offset_bytes.saturating_add(pre_p.size_bytes);
                if c_start < p_end && p_start < c_end {
                    return (
                        false,
                        format!(
                            "Post-op mismatch: new Partition {:?} ({c_start}..{c_end}) overlaps existing Partition {:?} ({p_start}..{p_end}).",
                            created.index, pre_p.index
                        ),
                    );
                }
            }
            // Enforce 1 MiB offset alignment for partitions >= 64 MiB when offset is reported.
            if created.offset_bytes > 0
                && created.size_bytes >= 64 * MIB
                && created.offset_bytes % MIB != 0
            {
                return (
                    false,
                    format!(
                        "Post-op mismatch: new Partition {:?} offset {} bytes is not 1 MiB aligned.",
                        created.index, created.offset_bytes
                    ),
                );
            }
            if let Some(ch) = expected.drive_letter {
                let got = created
                    .drive_letter
                    .as_deref()
                    .and_then(|s| s.trim().chars().next())
                    .map(|c| c.to_ascii_uppercase());
                if got != Some(ch.to_ascii_uppercase()) {
                    return (
                        false,
                        format!(
                            "Post-op mismatch: new Partition {:?} drive letter is {got:?} (expected {ch}:).",
                            created.index
                        ),
                    );
                }
            }
            if let Some(expected_fs) = expected.filesystem {
                if created.filesystem != expected_fs {
                    return (
                        false,
                        format!(
                            "Post-op mismatch: new Partition {:?} filesystem is {:?} (expected {:?}).",
                            created.index, created.filesystem, expected_fs
                        ),
                    );
                }
            }
            if let Some(mb) = size_mb {
                let target_bytes = mb.saturating_mul(MIB);
                let tol = proportional_size_tolerance(target_bytes);
                let diff = created.size_bytes.abs_diff(target_bytes);
                if diff > tol {
                    return (
                        false,
                        format!(
                            "Post-op mismatch: new Partition {:?} size is {} MiB (expected {mb} MiB, diff={} MiB > tol={} MiB).",
                            created.index,
                            created.size_bytes / MIB,
                            diff / MIB,
                            tol / MIB
                        ),
                    );
                }
            } else if free_pre > 0 && created.size_bytes > free_pre.saturating_add(4 * MIB) {
                return (
                    false,
                    format!(
                        "Post-op mismatch: new Partition {:?} size {} MiB exceeded pre-op free extent {} MiB.",
                        created.index,
                        created.size_bytes / MIB,
                        free_pre / MIB
                    ),
                );
            }
            (
                true,
                format!(
                    "Verified new Partition {:?} ({} MiB, offset={} MiB, {:?}, type={:?}, letter={:?}); {} existing partition(s) unchanged.",
                    created.index,
                    created.size_bytes / MIB,
                    created.offset_bytes / MIB,
                    created.filesystem,
                    expected.partition_type,
                    created.drive_letter,
                    pre_disk.partitions.len()
                ),
            )
        }
        PartitionAction::DeletePartition { partition_number } => {
            // P1 Finding 6: Verify deleted partition is absent AND every surviving partition
            // matches pre-op geometry/filesystem/drive-letter even if Windows renumbered indices!
            let expected_count = pre_disk.partitions.len().saturating_sub(1);
            if post_disk.partitions.len() != expected_count {
                return (
                    false,
                    format!(
                        "Post-op mismatch: DeletePartition({partition_number}) expected {expected_count} partition(s), found {}.",
                        post_disk.partitions.len()
                    ),
                );
            }
            let Some(pre_target) = pre_disk
                .partitions
                .iter()
                .find(|p| p.index == Some(*partition_number))
            else {
                return (
                    false,
                    format!("Pre-op Partition {partition_number} not found in snapshot."),
                );
            };
            // Target's exact byte extent must NOT survive in post_disk!
            if post_disk.partitions.iter().any(|p| {
                p.offset_bytes == pre_target.offset_bytes && p.size_bytes == pre_target.size_bytes
            }) {
                return (
                    false,
                    format!(
                        "Post-op mismatch: deleted Partition {partition_number} extent (offset={}, size={}) is still present.",
                        pre_target.offset_bytes, pre_target.size_bytes
                    ),
                );
            }
            for pre_p in &pre_disk.partitions {
                if pre_p.index == Some(*partition_number) {
                    continue;
                }
                let pre_letter = pre_p
                    .drive_letter
                    .as_deref()
                    .and_then(|s| s.trim().chars().next())
                    .map(|c| c.to_ascii_uppercase());
                let pre_guid = pre_p
                    .partition_guid
                    .as_deref()
                    .map(|g| g.trim().trim_matches(['{', '}']).to_ascii_uppercase())
                    .filter(|g| !g.is_empty());
                let matches: Vec<_> = post_disk
                    .partitions
                    .iter()
                    .filter(|post_p| {
                        let post_letter = post_p
                            .drive_letter
                            .as_deref()
                            .and_then(|s| s.trim().chars().next())
                            .map(|c| c.to_ascii_uppercase());
                        let post_guid = post_p
                            .partition_guid
                            .as_deref()
                            .map(|g| g.trim().trim_matches(['{', '}']).to_ascii_uppercase())
                            .filter(|g| !g.is_empty());
                        let guid_ok = match (&pre_guid, &post_guid) {
                            (Some(pg), Some(qg)) => pg == qg,
                            (Some(_), None) => false,
                            _ => true,
                        };
                        post_p.offset_bytes == pre_p.offset_bytes
                            && post_p.size_bytes == pre_p.size_bytes
                            && post_p.filesystem == pre_p.filesystem
                            && post_p.role == pre_p.role
                            && post_letter == pre_letter
                            && guid_ok
                    })
                    .collect();
                if matches.len() != 1 {
                    return (
                        false,
                        format!(
                            "Post-op mismatch: surviving Partition {:?} (offset={}, size={}, {:?}, role={:?}, guid={pre_guid:?}, letter={pre_letter:?}) matched {} post-op partition(s) (expected exactly 1).",
                            pre_p.index,
                            pre_p.offset_bytes,
                            pre_p.size_bytes,
                            pre_p.filesystem,
                            pre_p.role,
                            matches.len()
                        ),
                    );
                }
            }
            (
                true,
                format!(
                    "Verified Partition {partition_number} deleted and all {} surviving partition(s) match pre-op identity & geometry.",
                    post_disk.partitions.len()
                ),
            )
        }
        PartitionAction::RemoveDriveLetter {
            partition_number,
            drive_letter,
        } => {
            if let Some(msg) = assert_unrelated_partitions_unchanged(
                pre_disk,
                post_disk,
                Some(*partition_number),
                &format!("RemoveDriveLetter({partition_number})"),
            ) {
                return (false, msg);
            }
            let ch = drive_letter.to_ascii_uppercase();
            match post_disk
                .partitions
                .iter()
                .find(|p| p.index == Some(*partition_number))
            {
                Some(p) => {
                    let still_has = p
                        .drive_letter
                        .as_deref()
                        .and_then(|s| s.trim().chars().next())
                        .map(|c| c.to_ascii_uppercase())
                        == Some(ch);
                    (
                        !still_has,
                        format!(
                            "Post-op Partition {partition_number} still exists; drive letter {ch}: removed={}.",
                            !still_has
                        ),
                    )
                }
                None => (
                    false,
                    format!(
                        "Post-op mismatch: Partition {partition_number} disappeared during RemoveDriveLetter {ch}:."
                    ),
                ),
            }
        }
        PartitionAction::ResizePartition {
            partition_number,
            shrink_mb,
            extend,
        } => {
            if let Some(msg) = assert_unrelated_partitions_unchanged(
                pre_disk,
                post_disk,
                Some(*partition_number),
                &format!("ResizePartition({partition_number})"),
            ) {
                return (false, msg);
            }
            let Some(pre_p) = pre_disk
                .partitions
                .iter()
                .find(|p| p.index == Some(*partition_number))
            else {
                return (
                    false,
                    format!("Pre-op Partition {partition_number} not found in snapshot."),
                );
            };
            let Some(post_p) = post_disk
                .partitions
                .iter()
                .find(|p| p.index == Some(*partition_number))
            else {
                return (
                    false,
                    format!("Post-op mismatch: Partition {partition_number} missing after resize."),
                );
            };
            if post_p.offset_bytes != pre_p.offset_bytes {
                return (
                    false,
                    format!(
                        "Post-op mismatch: Partition {partition_number} offset shifted during resize ({} -> {}).",
                        pre_p.offset_bytes, post_p.offset_bytes
                    ),
                );
            }
            if let Some(mb) = shrink_mb {
                let shrink_bytes = mb.saturating_mul(MIB);
                let expected = pre_p.size_bytes.saturating_sub(shrink_bytes);
                let diff = post_p.size_bytes.abs_diff(expected);
                let tol = proportional_size_tolerance(shrink_bytes);
                let shrank = post_p.size_bytes < pre_p.size_bytes;
                let within_tol = diff <= tol;
                (
                    shrank && within_tol,
                    format!(
                        "Post-op Partition {partition_number} shrink: before={} MiB, after={} MiB, expected={} MiB (delta={} MiB, tol={} MiB).",
                        pre_p.size_bytes / MIB,
                        post_p.size_bytes / MIB,
                        expected / MIB,
                        diff / MIB,
                        tol / MIB
                    ),
                )
            } else if *extend {
                let grew = post_p.size_bytes > pre_p.size_bytes;
                (
                    grew,
                    format!(
                        "Post-op Partition {partition_number} extend: before={} MiB, after={} MiB (grew={grew}).",
                        pre_p.size_bytes / MIB,
                        post_p.size_bytes / MIB
                    ),
                )
            } else {
                (
                    false,
                    "Resize action specified neither shrink_mb nor extend.".to_string(),
                )
            }
        }
        PartitionAction::FormatPartition {
            partition_number, ..
        } => {
            if let Some(msg) = assert_unrelated_partitions_unchanged(
                pre_disk,
                post_disk,
                Some(*partition_number),
                &format!("FormatPartition({partition_number})"),
            ) {
                return (false, msg);
            }
            verify_partition_operation_result(post_disk, action, pre_disk.partitions.len())
        }
        PartitionAction::AssignDriveLetter {
            partition_number, ..
        } => {
            if let Some(msg) = assert_unrelated_partitions_unchanged(
                pre_disk,
                post_disk,
                Some(*partition_number),
                &format!("AssignDriveLetter({partition_number})"),
            ) {
                return (false, msg);
            }
            verify_partition_operation_result(post_disk, action, pre_disk.partitions.len())
        }
        _ => verify_partition_operation_result(post_disk, action, pre_disk.partitions.len()),
    }
}

pub fn verify_partition_operation_result(
    disk: &DiskInfo,
    action: &PartitionAction,
    pre_partition_count: usize,
) -> (bool, String) {
    match action {
        PartitionAction::CleanDisk => {
            if disk.partitions.is_empty() {
                (
                    true,
                    "Verified live disk state: 0 partitions remain.".to_string(),
                )
            } else {
                (
                    false,
                    format!(
                        "Post-op mismatch: expected 0 partitions after clean, found {}.",
                        disk.partitions.len()
                    ),
                )
            }
        }
        PartitionAction::ConvertStyle { style } => {
            let ok = disk.partition_style == *style;
            (
                ok,
                format!(
                    "Post-op partition style is {:?} (expected {:?}).",
                    disk.partition_style, style
                ),
            )
        }
        PartitionAction::CreatePartition { drive_letter, .. } => {
            let count_ok = disk.partitions.len() > pre_partition_count;
            let letter_ok = match drive_letter {
                Some(ch) => disk.partitions.iter().any(|p| {
                    p.drive_letter
                        .as_deref()
                        .and_then(|s| s.trim().chars().next())
                        .map(|c| c.to_ascii_uppercase())
                        == Some(ch.to_ascii_uppercase())
                }),
                None => true,
            };
            (
                count_ok && letter_ok,
                format!(
                    "Post-op partitions: {} (was {}), requested letter present={letter_ok}.",
                    disk.partitions.len(),
                    pre_partition_count
                ),
            )
        }
        PartitionAction::DeletePartition { partition_number } => {
            let still_exists = disk
                .partitions
                .iter()
                .any(|p| p.index == Some(*partition_number));
            let count_decreased = disk.partitions.len() < pre_partition_count;
            let ok = !still_exists && count_decreased;
            (
                ok,
                format!(
                    "Post-op Partition {partition_number} removed={}, partitions: {} (was {}).",
                    !still_exists,
                    disk.partitions.len(),
                    pre_partition_count
                ),
            )
        }
        PartitionAction::AssignDriveLetter {
            partition_number,
            drive_letter,
        } => {
            let ch = drive_letter.to_ascii_uppercase();
            let ok = disk.partitions.iter().any(|p| {
                p.index == Some(*partition_number)
                    && p.drive_letter
                        .as_deref()
                        .and_then(|s| s.trim().chars().next())
                        .map(|c| c.to_ascii_uppercase())
                        == Some(ch)
            });
            (
                ok,
                format!("Post-op Partition {partition_number} drive letter {ch}: present={ok}."),
            )
        }
        PartitionAction::RemoveDriveLetter {
            partition_number,
            drive_letter,
        } => {
            let ch = drive_letter.to_ascii_uppercase();
            let still_has = disk.partitions.iter().any(|p| {
                p.index == Some(*partition_number)
                    && p.drive_letter
                        .as_deref()
                        .and_then(|s| s.trim().chars().next())
                        .map(|c| c.to_ascii_uppercase())
                        == Some(ch)
            });
            (
                !still_has,
                format!(
                    "Post-op Partition {partition_number} drive letter {ch}: removed={}.",
                    !still_has
                ),
            )
        }
        PartitionAction::FormatPartition {
            partition_number,
            filesystem,
            ..
        } => {
            let expected_fs = filesystem.to_filesystem_type();
            match disk
                .partitions
                .iter()
                .find(|p| p.index == Some(*partition_number))
            {
                Some(p) if p.filesystem == expected_fs => (
                    true,
                    format!(
                        "Post-op Partition {partition_number} verified filesystem {:?} (expected {:?}).",
                        p.filesystem, expected_fs
                    ),
                ),
                Some(p) => (
                    false,
                    format!(
                        "Post-op mismatch: Partition {partition_number} filesystem is {:?} (expected {:?}).",
                        p.filesystem, expected_fs
                    ),
                ),
                None => (
                    false,
                    format!(
                        "Post-op mismatch: Partition {partition_number} missing after format."
                    ),
                ),
            }
        }
        PartitionAction::ResizePartition {
            partition_number,
            shrink_mb,
            extend,
        } => {
            match disk
                .partitions
                .iter()
                .find(|p| p.index == Some(*partition_number))
            {
                Some(p) => (
                    true,
                    format!(
                        "Post-op Partition {partition_number} present at {} MiB (requested shrink={shrink_mb:?}, extend={extend}). Confirm exact delta against pre-op snapshot.",
                        p.size_bytes / MIB
                    ),
                ),
                None => (
                    false,
                    format!(
                        "Post-op mismatch: Partition {partition_number} missing after resize."
                    ),
                ),
            }
        }
    }
}
/// identity revalidation, and cancellation.
#[allow(clippy::too_many_arguments)]
pub fn execute_partition_operation_streaming<S, F>(
    storage: &S,
    plan: &PartitionOperationPlan,
    dry_run: bool,
    approval: Option<&DestructiveApprovalToken>,
    typed_confirmation: &str,
    cancel: Option<&ActiveJobCancel>,
    mut on_progress: F,
) -> Result<PartitionOperationResult, PortableOsError>
where
    S: StorageProvider,
    F: FnMut(ProgressUpdate),
{
    if dry_run {
        let _ = storage.revalidate_identity(&plan.target_fingerprint)?;
        on_progress(ProgressUpdate {
            stage: "partition-utility".to_string(),
            program: "simulator".to_string(),
            stage_percent: Some(100.0),
            message: "Dry-run validated — zero bytes written.".to_string(),
        });
        return Ok(PartitionOperationResult {
            plan_id: plan.plan_id.clone(),
            dry_run: true,
            summary: plan.summary.clone(),
            output:
                "Dry-run complete. Inspect the exact DiskPart script before enabling Real Mode."
                    .to_string(),
            diskpart_script: plan.diskpart_script.clone(),
            verified: true,
            verification_note: "Dry-run validated against live disk fingerprint.".to_string(),
        });
    }

    if typed_confirmation.trim() != plan.confirmation_phrase {
        return Err(PortableOsError::SafetyViolation(format!(
            "Confirmation phrase mismatch (expected `{}`)",
            plan.confirmation_phrase
        )));
    }

    let verified_token = approval.ok_or_else(|| {
        PortableOsError::SafetyViolation(
            "Verified backend approval token is required for real partition operations".to_string(),
        )
    })?;
    let _ = enforce_pre_write_guard(
        storage,
        &portableos_models::DeploymentPlan {
            plan_id: plan.plan_id.clone(),
            profile_id: "partition-utility".to_string(),
            image_id: "partition-utility".to_string(),
            edition_index: 1,
            edition_name: plan.summary.clone(),
            install_method: portableos_models::InstallMethod::ManualPartition,
            target_fingerprint: plan.target_fingerprint.clone(),
            compatibility: portableos_models::CompatibilityReport {
                compatible: true,
                checks: vec![],
            },
            before_partitions: vec![],
            after_partitions: vec![],
            steps: vec![],
            destructive_summary: vec![plan.summary.clone()],
            requires_external_caveat_ack: false,
            dry_run_only: false,
        },
        verified_token,
    )?;

    let pre_part_indices: HashSet<u32> = storage
        .inspect_disk(&plan.target_fingerprint.device_id)
        .map(|d| d.partitions.iter().filter_map(|p| p.index).collect())
        .unwrap_or_default();

    let mut runner = RealWindowsCommandRunner::new(&plan.plan_id, &plan.diskpart_script)?;
    let output = match runner.execute_streaming_cancellable(&plan.command, cancel, &mut on_progress)
    {
        Ok(out) => out,
        Err(err) => {
            let err_text = err.to_string();
            let err_lower = err_text.to_ascii_lowercase();
            if err_lower.contains("not convertible") {
                return Err(PortableOsError::StorageReadError(format!(
                    "Disk {} ({}) could not be converted by Windows DiskPart (`VDS_E_NOT_CONVERTIBLE`). Run 'Clean Disk' first if any partition metadata remains, or note that some removable USB flash controllers do not support DiskPart GPT/MBR conversion. Original error: {err_text}",
                    plan.target_fingerprint.disk_number, plan.target_fingerprint.model
                )));
            }
            if err_lower.contains("the disk you specified is not valid") {
                return Err(PortableOsError::StorageReadError(format!(
                    "Disk {} ({}) was no longer accessible to Windows DiskPart (`The disk you specified is not valid`). If this is a USB drive whose controller reset after a failed format, unplug and replug it, click 'Refresh Disks', and re-preview the script. Original error: {err_text}",
                    plan.target_fingerprint.disk_number, plan.target_fingerprint.model
                )));
            }
            if err_lower.contains("non-empty removable disk") {
                if plan.plan_id.ends_with("-clean")
                    && plan.risk_level == PartitionRiskLevel::DataDestructive
                {
                    storage.revalidate_identity(&plan.target_fingerprint)?;
                    on_progress(ProgressUpdate {
                        stage: "partition-utility".to_string(),
                        program: "powershell.exe".to_string(),
                        stage_percent: Some(60.0),
                        message: "Windows VDS blocked DiskPart clean on removable MBR/logical layout — clearing via identity-verified Storage WMI (Clear-Disk)…"
                            .to_string(),
                    });
                    clear_disk_via_storage_wmi(&plan.target_fingerprint)?;
                    return finish_clean_fallback(storage, plan, on_progress);
                }
                return Err(PortableOsError::StorageReadError(format!(
                    "Disk {} ({}) is a removable drive with existing partitions (`VDS_E_DISK_NOT_EMPTY_REMOVABLE`). Windows blocks this operation until the drive is empty — run 'Clean Disk' on Disk {} first (erases all data on that drive), click 'Refresh Disks', then retry. Original error: {err_text}",
                    plan.target_fingerprint.disk_number,
                    plan.target_fingerprint.model,
                    plan.target_fingerprint.disk_number
                )));
            }
            if err_lower.contains("the label is illegal") {
                return Err(PortableOsError::InvalidInput(format!(
                    "Windows DiskPart rejected the volume label (`The label is illegal`). Use 1–11 ASCII letters/digits for FAT32/exFAT (up to 32 for NTFS) with no spaces or symbols. Original error: {err_text}"
                )));
            }
            let is_no_vol = plan.plan_id.ends_with("-create-part")
                && err_lower.contains("there is no volume selected");
            if !is_no_vol {
                return Err(err);
            }
            on_progress(ProgressUpdate {
                stage: "partition-utility".to_string(),
                program: "diskpart.exe".to_string(),
                stage_percent: Some(60.0),
                message:
                    "USB volume was not auto-selected by Windows VDS; waiting and selecting the newly created partition…"
                        .to_string(),
            });
            std::thread::sleep(Duration::from_millis(1500));
            let refreshed = storage.inspect_disk(&plan.target_fingerprint.device_id)?;
            let new_part_num = refreshed
                .partitions
                .iter()
                .filter_map(|p| p.index)
                .find(|idx| !pre_part_indices.contains(idx))
                .or_else(|| refreshed.partitions.iter().filter_map(|p| p.index).max());
            let Some(part_num) = new_part_num else {
                return Err(err);
            };
            let Some(followup) = build_format_followup_script(
                &plan.diskpart_script,
                plan.target_fingerprint.disk_number,
                part_num,
            ) else {
                return Err(err);
            };
            validate_diskpart_script(&followup, Some(plan.target_fingerprint.disk_number))?;
            let followup_cmd = PlannedCommand {
                program: "diskpart.exe".to_string(),
                args: vec![
                    "/s".to_string(),
                    format!("<temp>\\{}-fmt.txt", plan.plan_id),
                ],
                stage: "partition-utility".to_string(),
                destructive: plan.destructive,
            };
            let mut followup_runner =
                RealWindowsCommandRunner::new(&format!("{}-fmt", plan.plan_id), &followup)?;
            followup_runner.execute_streaming_cancellable(
                &followup_cmd,
                cancel,
                &mut on_progress,
            )?
        }
    };

    let (verified, verification_note) = match storage.revalidate_identity(&plan.target_fingerprint)
    {
        Ok(post_disk) => {
            let is_clean = plan.plan_id.ends_with("-clean");
            let count_ok = if is_clean {
                post_disk.partitions.is_empty()
            } else {
                true
            };
            (
                count_ok,
                format!(
                    "Post-op disk re-verified (style={:?}, {} partition(s), was {}).",
                    post_disk.partition_style,
                    post_disk.partitions.len(),
                    pre_part_indices.len()
                ),
            )
        }
        Err(e) => (false, format!("Post-op disk re-inspection warning: {e}")),
    };

    Ok(PartitionOperationResult {
        plan_id: plan.plan_id.clone(),
        dry_run: false,
        summary: plan.summary.clone(),
        output,
        diskpart_script: plan.diskpart_script.clone(),
        verified,
        verification_note,
    })
}

/// Clears a removable disk via Windows Storage WMI (`Clear-Disk`) when legacy `diskpart.exe`
/// rejects `clean` with `VDS_E_DISK_NOT_EMPTY_REMOVABLE` (`0x8004255B`, common on removable MBR
/// flash drives carrying Logical partitions).
///
/// Target fields are passed strictly via environment variables (no script interpolation) and
/// re-verified against live `Get-Disk` state (`Number`, `FriendlyName`, `Size`, `SerialNumber`,
/// `!IsSystem`, `!IsBoot`) before clearing a single byte.
fn clear_disk_via_storage_wmi(fp: &DiskFingerprint) -> Result<(), PortableOsError> {
    #[cfg(not(windows))]
    {
        let _ = fp;
        Err(PortableOsError::SafetyViolation(
            "Storage WMI Clear-Disk fallback is supported only on Windows.".to_string(),
        ))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ps_script = r#"
$ErrorActionPreference = 'Stop'
$n = [uint32]$env:XIVIG_CLEAR_DISK_NUM
$expectedModel = $env:XIVIG_CLEAR_MODEL.Trim()
$expectedSerial = $env:XIVIG_CLEAR_SERIAL.Trim()
$expectedSize = [uint64]$env:XIVIG_CLEAR_SIZE
$d = Get-Disk -Number $n
if ($d.IsSystem -or $d.IsBoot) {
    throw "Refusing Clear-Disk on system/boot disk $n"
}
if ($d.FriendlyName.Trim() -ne $expectedModel) {
    throw "Disk model mismatch on Disk $n (expected '$expectedModel', got '$($d.FriendlyName)')"
}
if ([uint64]$d.Size -ne $expectedSize) {
    throw "Disk capacity mismatch on Disk $n (expected $expectedSize, got $($d.Size))"
}
if ($expectedSerial -ne '' -and $d.SerialNumber.Trim() -ne $expectedSerial) {
    throw "Disk serial mismatch on Disk $n (expected '$expectedSerial', got '$($d.SerialNumber)')"
}
Clear-Disk -Number $n -RemoveData -RemoveOEM -Confirm:$false
"#;
        let serial_val = fp.serial.as_deref().unwrap_or("");
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
            .env("XIVIG_CLEAR_DISK_NUM", fp.disk_number.to_string())
            .env("XIVIG_CLEAR_MODEL", &fp.model)
            .env("XIVIG_CLEAR_SERIAL", serial_val)
            .env("XIVIG_CLEAR_SIZE", fp.capacity_bytes.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Failed launching PowerShell for Storage WMI Clear-Disk fallback: {e}"
                ))
            })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(PortableOsError::StorageReadError(format!(
                "Storage WMI Clear-Disk fallback failed on Disk {} (exit {}): {err}",
                fp.disk_number,
                out.status.code().unwrap_or(-1)
            )));
        }
        Ok(())
    }
}

fn finish_clean_fallback<S: StorageProvider, F: FnMut(ProgressUpdate)>(
    storage: &S,
    plan: &PartitionOperationPlan,
    mut on_progress: F,
) -> Result<PartitionOperationResult, PortableOsError> {
    let (verified, verification_note) =
        match storage.inspect_disk(&plan.target_fingerprint.device_id) {
            Ok(post_disk) if post_disk.partitions.is_empty() => (
                true,
                "Verified live disk state after Storage WMI Clear-Disk: 0 partitions remain."
                    .to_string(),
            ),
            Ok(post_disk) => (
                false,
                format!(
                    "Post-op mismatch after Clear-Disk: expected 0 partitions, found {}.",
                    post_disk.partitions.len()
                ),
            ),
            Err(e) => (false, format!("Post-op disk re-inspection warning: {e}")),
        };
    on_progress(ProgressUpdate {
        stage: "complete".to_string(),
        program: "powershell.exe".to_string(),
        stage_percent: Some(100.0),
        message: verification_note.clone(),
    });
    Ok(PartitionOperationResult {
        plan_id: plan.plan_id.clone(),
        dry_run: false,
        summary: plan.summary.clone(),
        output: format!(
            "DiskPart returned VDS_E_DISK_NOT_EMPTY_REMOVABLE (0x8004255B); cleared via identity-verified Storage WMI Clear-Disk. {verification_note}"
        ),
        diskpart_script: plan.diskpart_script.clone(),
        verified,
        verification_note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{
        BusType, FilesystemType, HealthStatus, MediaType, PartitionInfo, PartitionRole,
    };

    fn sample_usb() -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number: 6,
                device_id: r"\\.\PHYSICALDRIVE6".to_string(),
                model: "USB DISK 2.0".to_string(),
                serial: Some("ABC123".to_string()),
                capacity_bytes: 64 * 1024 * 1024 * 1024,
                bus_type: BusType::Usb,
                unique_id: "usb-6".to_string(),
            },
            media_type: MediaType::Unknown,
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: PartitionStyle::Gpt,
            is_system_disk: false,
            is_boot_disk: false,
            is_external: true,
            is_removable: true,
            is_read_only: false,
            partitions: vec![PartitionInfo {
                id: "p1".to_string(),
                index: Some(1),
                label: "Data".to_string(),
                filesystem: FilesystemType::Ntfs,
                role: PartitionRole::Data,
                offset_bytes: 1024 * 1024,
                size_bytes: 10 * 1024 * 1024 * 1024,
                used_bytes: 0,
                drive_letter: Some("W:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            }],
        }
    }

    #[test]
    fn blocks_system_disk_and_c_drive_letter() {
        let mut sys = sample_usb();
        sys.is_system_disk = true;
        assert!(build_partition_operation_plan(&sys, &PartitionAction::CleanDisk).is_err());

        let usb = sample_usb();
        let bad_letter = build_partition_operation_plan(
            &usb,
            &PartitionAction::AssignDriveLetter {
                partition_number: 1,
                drive_letter: 'C',
            },
        );
        assert!(bad_letter.is_err());
    }

    #[test]
    fn uses_vds_safe_primary_on_removable_usb() {
        let usb = sample_usb();
        let plan = build_partition_operation_plan(
            &usb,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Efi,
                size_mb: Some(100),
                filesystem: Some(PartitionFs::Fat32),
                label: Some("System".to_string()),
                drive_letter: Some('S'),
            },
        )
        .expect("plan should build");

        assert!(plan
            .diskpart_script
            .contains("create partition primary size=100"));
        assert!(plan
            .diskpart_script
            .contains("format quick fs=fat32 label=System"));
        assert!(plan.diskpart_script.contains("assign letter=S"));
        assert!(!plan.diskpart_script.contains('#'));
        assert!(plan.diskpart_script.contains("\r\n"));
        assert_eq!(plan.confirmation_phrase, "MODIFY DISK 6");
    }

    #[test]
    fn builds_clean_and_format_scripts() {
        let usb = sample_usb();
        let clean = build_partition_operation_plan(&usb, &PartitionAction::CleanDisk).unwrap();
        assert_eq!(clean.confirmation_phrase, "CLEAN DISK 6");
        assert!(clean.diskpart_script.contains("clean\r\n"));

        let fmt = build_partition_operation_plan(
            &usb,
            &PartitionAction::FormatPartition {
                partition_number: 1,
                filesystem: PartitionFs::Exfat,
                label: Some("FastUSB".to_string()),
                quick: true,
            },
        )
        .unwrap();
        assert!(fmt.diskpart_script.contains("select partition 1"));
        assert!(fmt
            .diskpart_script
            .contains("format quick fs=exfat label=FastUSB"));
    }

    #[test]
    fn sets_winre_guid_with_override_for_recovery_on_fixed_gpt() {
        let mut fixed = sample_usb();
        fixed.is_removable = false;
        let plan = build_partition_operation_plan(
            &fixed,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Recovery,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Ntfs),
                label: Some("Recovery".to_string()),
                drive_letter: Some('R'),
            },
        )
        .unwrap();
        assert!(plan.diskpart_script.contains("assign letter=R\r\n"));
        assert!(plan
            .diskpart_script
            .contains("set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override\r\n"));
        assert!(plan
            .diskpart_script
            .contains("gpt attributes=0x8000000000000001\r\n"));
    }

    #[test]
    fn builds_resize_delete_convert_and_letter_scripts() {
        let usb = sample_usb();
        let shrink = build_partition_operation_plan(
            &usb,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: Some(2048),
                extend: false,
            },
        )
        .unwrap();
        assert!(shrink.diskpart_script.contains("shrink desired=2048\r\n"));

        let extend = build_partition_operation_plan(
            &usb,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: None,
                extend: true,
            },
        )
        .unwrap();
        assert!(extend.diskpart_script.contains("extend\r\n"));

        let del = build_partition_operation_plan(
            &usb,
            &PartitionAction::DeletePartition {
                partition_number: 1,
            },
        )
        .unwrap();
        assert!(del
            .diskpart_script
            .contains("delete partition override\r\n"));

        let mut empty_usb = sample_usb();
        empty_usb.partitions.clear();
        let mbr = build_partition_operation_plan(
            &empty_usb,
            &PartitionAction::ConvertStyle {
                style: PartitionStyle::Mbr,
            },
        )
        .unwrap();
        assert!(mbr.diskpart_script.contains("convert mbr\r\n"));

        // Non-empty disk and same-style conversion must be rejected upfront before UAC.
        assert!(build_partition_operation_plan(
            &usb,
            &PartitionAction::ConvertStyle {
                style: PartitionStyle::Mbr,
            },
        )
        .is_err());
        assert!(build_partition_operation_plan(
            &empty_usb,
            &PartitionAction::ConvertStyle {
                style: PartitionStyle::Gpt,
            },
        )
        .is_err());

        let rem = build_partition_operation_plan(
            &usb,
            &PartitionAction::RemoveDriveLetter {
                partition_number: 1,
                drive_letter: 'W',
            },
        )
        .unwrap();
        assert!(rem.diskpart_script.contains("remove letter=W\r\n"));
    }

    #[test]
    fn rejects_fat32_above_32gib_and_builds_usb_followup_script() {
        let mut big_usb = sample_usb();
        big_usb.fingerprint.capacity_bytes = 60 * 1024 * 1024 * 1024;
        big_usb.partitions.clear();
        let err = build_partition_operation_plan(
            &big_usb,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: None,
                filesystem: Some(PartitionFs::Fat32),
                label: Some("Data".to_string()),
                drive_letter: Some('P'),
            },
        );
        assert!(err.is_err());

        let exfat = build_partition_operation_plan(
            &big_usb,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: None,
                filesystem: Some(PartitionFs::Exfat),
                label: Some("Data".to_string()),
                drive_letter: Some('P'),
            },
        )
        .unwrap();
        let followup = build_format_followup_script(&exfat.diskpart_script, 6, 1).unwrap();
        assert!(followup.contains("select disk 6\r\n"));
        assert!(followup.contains("select partition 1\r\n"));
        assert!(followup.contains("format quick fs=exfat label=Data\r\n"));
        assert!(followup.contains("assign letter=P\r\n"));
        assert!(validate_diskpart_script(&followup, Some(6)).is_ok());
    }

    #[test]
    fn enforces_filesystem_specific_label_length_limits() {
        let mut usb = sample_usb();
        usb.partitions.clear();
        // 12-char label must be rejected for exFAT and FAT32 (Windows DiskPart max = 11 chars).
        assert!(build_partition_operation_plan(
            &usb,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Exfat),
                label: Some("TwelveChars1".to_string()),
                drive_letter: Some('P'),
            },
        )
        .is_err());
        assert!(build_partition_operation_plan(
            &usb,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Fat32),
                label: Some("TwelveChars1".to_string()),
                drive_letter: Some('P'),
            },
        )
        .is_err());
        // 11-char exFAT label and 32-char NTFS label must succeed.
        assert!(build_partition_operation_plan(
            &usb,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Exfat),
                label: Some("ElevenChars".to_string()),
                drive_letter: Some('P'),
            },
        )
        .is_ok());
        assert!(build_partition_operation_plan(
            &usb,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Ntfs),
                label: Some("A".repeat(32)),
                drive_letter: Some('P'),
            },
        )
        .is_ok());
    }

    #[test]
    fn post_op_verify_rejects_wrong_filesystem_and_wrong_deleted_partition() {
        let mut disk = sample_usb();
        disk.partitions = vec![portableos_models::PartitionInfo {
            id: "p1".to_string(),
            index: Some(1),
            label: "DATA".to_string(),
            filesystem: portableos_models::FilesystemType::Fat32,
            role: portableos_models::PartitionRole::Data,
            offset_bytes: 1_048_576,
            size_bytes: 1024 * MIB,
            used_bytes: 0,
            drive_letter: Some("F:".to_string()),
            partition_guid: None,
            is_boot: false,
            is_system: false,
        }];
        let (ok_fmt_wrong, _) = verify_partition_operation_result(
            &disk,
            &PartitionAction::FormatPartition {
                partition_number: 1,
                filesystem: PartitionFs::Ntfs,
                label: None,
                quick: true,
            },
            1,
        );
        assert!(!ok_fmt_wrong);
        let (ok_fmt_match, _) = verify_partition_operation_result(
            &disk,
            &PartitionAction::FormatPartition {
                partition_number: 1,
                filesystem: PartitionFs::Fat32,
                label: None,
                quick: true,
            },
            1,
        );
        assert!(ok_fmt_match);

        // Even though count dropped (2 -> 1), partition 1 still exists so DeletePartition(1) MUST fail.
        let (ok_del_wrong, _) = verify_partition_operation_result(
            &disk,
            &PartitionAction::DeletePartition {
                partition_number: 1,
            },
            2,
        );
        assert!(!ok_del_wrong);
        let (ok_del_right, _) = verify_partition_operation_result(
            &disk,
            &PartitionAction::DeletePartition {
                partition_number: 2,
            },
            2,
        );
        assert!(ok_del_right);

        // P0 Finding 3: ResizePartition MUST reject unchanged size / wrong direction!
        let mut pre = disk.clone();
        pre.partitions[0].size_bytes = 10_240 * MIB;
        let mut unchanged = pre.clone();
        let (ok_shrink_noop, _) = verify_partition_operation_against_pre(
            &pre,
            &unchanged,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: Some(2048),
                extend: false,
            },
        );
        assert!(!ok_shrink_noop);
        unchanged.partitions[0].size_bytes = 8_192 * MIB;
        let (ok_shrink_ok, _) = verify_partition_operation_against_pre(
            &pre,
            &unchanged,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: Some(2048),
                extend: false,
            },
        );
        assert!(ok_shrink_ok);
        // Shrink off by 200 MiB (outside 64 MiB alignment tolerance) MUST fail!
        let mut wrong_shrink = pre.clone();
        wrong_shrink.partitions[0].size_bytes = 8_392 * MIB;
        let (ok_shrink_drift, _) = verify_partition_operation_against_pre(
            &pre,
            &wrong_shrink,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: Some(2048),
                extend: false,
            },
        );
        assert!(!ok_shrink_drift);
        let (ok_extend_noop, _) = verify_partition_operation_against_pre(
            &pre,
            &pre,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: None,
                extend: true,
            },
        );
        assert!(!ok_extend_noop);

        // RemoveDriveLetter MUST fail if partition vanished!
        let mut empty = pre.clone();
        empty.partitions.clear();
        let (ok_rm_missing, _) = verify_partition_operation_against_pre(
            &pre,
            &empty,
            &PartitionAction::RemoveDriveLetter {
                partition_number: 1,
                drive_letter: 'F',
            },
        );
        assert!(!ok_rm_missing);

        // CreatePartition MUST require the requested letter on a NEW partition index!
        let mut post_wrong_letter = pre.clone();
        post_wrong_letter
            .partitions
            .push(portableos_models::PartitionInfo {
                id: "p2".to_string(),
                index: Some(2),
                label: "NEW".to_string(),
                filesystem: portableos_models::FilesystemType::Ntfs,
                role: portableos_models::PartitionRole::Data,
                offset_bytes: 11_000 * MIB,
                size_bytes: 1024 * MIB,
                used_bytes: 0,
                drive_letter: Some("G:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            });
        let (ok_create_wrong, _) = verify_partition_operation_against_pre(
            &pre,
            &post_wrong_letter,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Ntfs),
                label: None,
                drive_letter: Some('F'),
            },
        );
        assert!(!ok_create_wrong);

        // CreatePartition MUST reject mismatched size or filesystem!
        let mut post_wrong_size = pre.clone();
        post_wrong_size
            .partitions
            .push(portableos_models::PartitionInfo {
                id: "p2".to_string(),
                index: Some(2),
                label: "NEW".to_string(),
                filesystem: portableos_models::FilesystemType::Fat32,
                role: portableos_models::PartitionRole::Data,
                offset_bytes: 11_000 * MIB,
                size_bytes: 512 * MIB,
                used_bytes: 0,
                drive_letter: Some("G:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            });
        let (ok_create_sz, _) = verify_partition_operation_against_pre(
            &pre,
            &post_wrong_size,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Ntfs),
                label: None,
                drive_letter: Some('G'),
            },
        );
        assert!(!ok_create_sz);

        // DeletePartition MUST reject if an unrelated partition vanished!
        let mut pre2 = post_wrong_size.clone();
        pre2.partitions[1].index = Some(2);
        let mut collateral = pre2.clone();
        collateral.partitions.clear();
        let (ok_del_coll, _) = verify_partition_operation_against_pre(
            &pre2,
            &collateral,
            &PartitionAction::DeletePartition {
                partition_number: 2,
            },
        );
        assert!(!ok_del_coll);

        // DeletePartition MUST reject if an unrelated partition changed filesystem or size!
        let mut mutated_neighbor = pre2.clone();
        mutated_neighbor.partitions.remove(1);
        mutated_neighbor.partitions[0].filesystem =
            if pre2.partitions[0].filesystem == portableos_models::FilesystemType::ExFat {
                portableos_models::FilesystemType::Ntfs
            } else {
                portableos_models::FilesystemType::ExFat
            };
        let (ok_del_mut, _) = verify_partition_operation_against_pre(
            &pre2,
            &mutated_neighbor,
            &PartitionAction::DeletePartition {
                partition_number: 2,
            },
        );
        assert!(!ok_del_mut);

        // CreatePartition MUST reject overlapping offset range and unaligned offset!
        let mut post_overlap = pre.clone();
        post_overlap
            .partitions
            .push(portableos_models::PartitionInfo {
                id: "p2".to_string(),
                index: Some(2),
                label: "OVLP".to_string(),
                filesystem: portableos_models::FilesystemType::Ntfs,
                role: portableos_models::PartitionRole::Data,
                offset_bytes: pre.partitions[0].offset_bytes + 100 * MIB,
                size_bytes: 1024 * MIB,
                used_bytes: 0,
                drive_letter: Some("G:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            });
        let (ok_overlap, _) = verify_partition_operation_against_pre(
            &pre,
            &post_overlap,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Primary,
                size_mb: Some(1024),
                filesystem: Some(PartitionFs::Ntfs),
                label: None,
                drive_letter: Some('G'),
            },
        );
        assert!(!ok_overlap);

        // ResizePartition MUST reject shifted offset!
        let mut shifted_resize = pre.clone();
        shifted_resize.partitions[0].offset_bytes += MIB;
        shifted_resize.partitions[0].size_bytes -= 2048 * MIB;
        let (ok_shift, _) = verify_partition_operation_against_pre(
            &pre,
            &shifted_resize,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: Some(2048),
                extend: false,
            },
        );
        assert!(!ok_shift);

        // Small resize tolerance MUST reject an 8 MiB error on a 16 MiB shrink (tol is 1 MiB)!
        let mut sloppy_small_shrink = pre.clone();
        sloppy_small_shrink.partitions[0].size_bytes -= 8 * MIB;
        let (ok_small_slop, _) = verify_partition_operation_against_pre(
            &pre,
            &sloppy_small_shrink,
            &PartitionAction::ResizePartition {
                partition_number: 1,
                shrink_mb: Some(16),
                extend: false,
            },
        );
        assert!(!ok_small_slop);

        // CreatePartition MUST reject mismatched partition role/GPT type!
        let mut post_wrong_role = pre.clone();
        post_wrong_role
            .partitions
            .push(portableos_models::PartitionInfo {
                id: "p2".to_string(),
                index: Some(2),
                label: "BADTYPE".to_string(),
                filesystem: portableos_models::FilesystemType::Fat32,
                role: portableos_models::PartitionRole::Data,
                offset_bytes: 11_000 * MIB,
                size_bytes: 256 * MIB,
                used_bytes: 0,
                drive_letter: None,
                partition_guid: None,
                is_boot: false,
                is_system: false,
            });
        let (ok_role, _) = verify_partition_operation_against_pre(
            &pre,
            &post_wrong_role,
            &PartitionAction::CreatePartition {
                kind: PartitionCreateKind::Efi,
                size_mb: Some(256),
                filesystem: Some(PartitionFs::Fat32),
                label: None,
                drive_letter: None,
            },
        );
        assert!(!ok_role);

        // Largest contiguous free extent MUST find the biggest gap, not sum of disconnected gaps!
        let mut gap_disk = sample_usb();
        gap_disk.fingerprint.capacity_bytes = 20_000 * MIB;
        gap_disk.partitions = vec![
            portableos_models::PartitionInfo {
                id: "p1".to_string(),
                index: Some(1),
                label: "A".to_string(),
                filesystem: portableos_models::FilesystemType::Ntfs,
                role: portableos_models::PartitionRole::Data,
                offset_bytes: 1001 * MIB,
                size_bytes: 2000 * MIB,
                used_bytes: 0,
                drive_letter: Some("F:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            },
            portableos_models::PartitionInfo {
                id: "p2".to_string(),
                index: Some(2),
                label: "B".to_string(),
                filesystem: portableos_models::FilesystemType::ExFat,
                role: portableos_models::PartitionRole::Data,
                offset_bytes: 10_001 * MIB,
                size_bytes: 5000 * MIB,
                used_bytes: 0,
                drive_letter: Some("G:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            },
        ];
        // Gaps: [1..1001]=1000 MiB, [3001..10001]=7000 MiB, [15001..19999]=4998 MiB -> largest is 7000 MiB!
        assert_eq!(
            largest_contiguous_free_extent(&gap_disk),
            Some((3001 * MIB, 7000 * MIB))
        );

        // DeletePartition MUST pass when Windows renumbers surviving Partition 2 -> Partition 1 cleanly!
        let mut post_renum = gap_disk.clone();
        post_renum.partitions.remove(0);
        post_renum.partitions[0].index = Some(1);
        let (ok_renum, _) = verify_partition_operation_against_pre(
            &gap_disk,
            &post_renum,
            &PartitionAction::DeletePartition {
                partition_number: 1,
            },
        );
        assert!(ok_renum);
    }

    #[test]
    fn supports_refs_natively_and_refuses_non_windows_format_explicitly() {
        let usb = sample_usb();
        let refs_plan = build_partition_operation_plan(
            &usb,
            &PartitionAction::FormatPartition {
                partition_number: 1,
                filesystem: PartitionFs::Refs,
                label: Some("Resilient".to_string()),
                quick: true,
            },
        )
        .unwrap();
        assert!(refs_plan
            .diskpart_script
            .contains("format quick fs=refs label=Resilient"));

        for foreign in [
            PartitionFs::Apfs,
            PartitionFs::HfsPlus,
            PartitionFs::Ext2,
            PartitionFs::Ext3,
            PartitionFs::Ext4,
            PartitionFs::Btrfs,
            PartitionFs::Xfs,
            PartitionFs::Zfs,
            PartitionFs::Swap,
            PartitionFs::F2fs,
            PartitionFs::SquashFs,
        ] {
            let err = build_partition_operation_plan(
                &usb,
                &PartitionAction::FormatPartition {
                    partition_number: 1,
                    filesystem: foreign,
                    label: None,
                    quick: true,
                },
            )
            .unwrap_err();
            let text = err.to_string();
            assert!(
                text.contains("cannot natively format") && text.contains("exFAT"),
                "expected honest refusal for {foreign:?}, got: {text}"
            );
        }
    }
}
