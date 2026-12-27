//! XIVIG Multiboot USB manager (layout, category matching, queued copy, scan & remove).
//!
//! On-disk structure:
//! - `XIVIG/<Category>/<image.iso|.img|.vhd|.vhdx>`
//! - `XIVIG/Installed.txt` (CRLF `Category\filename` order, rewritten from live drive contents)
//! - `ventoy/ventoy.json` (`VTOY_DEFAULT_MENU_MODE: "1"`, `VTOY_DEFAULT_SEARCH_ROOT: "/XIVIG"`)
//!
//! Safety guarantees:
//! - Hard-blocks system drive roots (`A:\`, `B:\`, `C:\`) and empty/relative paths.
//! - Rejects path traversal, colons, null bytes, and Windows reserved filenames.
//! - Copies via `.copying` temp file + atomic rename so interrupted transfers never pollute scans.
//! - Zero `unsafe` code and zero external crates.

use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Supported bootable image extensions for XIVIG multiboot.
pub const MULTIBOOT_EXTENSIONS: &[&str] = &["iso", "img", "vhd", "vhdx"];

/// Metadata describing one XIVIG multiboot category folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootCategoryInfo {
    pub id: String,
    pub label: String,
    pub color: String,
}

/// Installed bootable image discovered on a multiboot drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootInstalledItem {
    pub category: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub relative_path: String,
}

/// Live summary of a mounted drive's XIVIG / Ventoy multiboot layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootDriveStatus {
    pub drive_root: String,
    pub has_xivig_dir: bool,
    pub has_ventoy_dir: bool,
    pub has_ventoy_json: bool,
    pub installed_count: usize,
    pub total_image_bytes: u64,
    pub items: Vec<MultibootInstalledItem>,
}

/// Live check for Ventoy bootloader binary availability and the USB's `VTOYEFI` boot partition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VentoyBootloaderStatus {
    pub ventoy_exe_path: Option<String>,
    pub has_vtoy_efi_partition: bool,
    pub partition_count: usize,
    pub is_bootable_layout: bool,
}

/// Result returned after preparing a multiboot drive with the real Ventoy bootloader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareMultibootReport {
    pub disk_number: u32,
    pub drive_root: String,
    pub ventoy_exe_used: String,
    pub update_only: bool,
    pub secure_boot_enabled: bool,
    pub filesystem: String,
    pub vtoy_efi_verified: bool,
    pub drive_status: MultibootDriveStatus,
    pub summary: String,
}

/// Canonical, digest-bound Ventoy installation intent shared between the unelevated launcher
/// and the privileged worker (`xivig-os-worker.exe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VentoyInstallRequest {
    pub target_fingerprint: portableos_models::DiskFingerprint,
    pub drive_root: String,
    pub ventoy_exe_path: String,
    pub expected_ventoy_sha256: String,
    pub fs_name: String,
    pub support_secure_boot: bool,
    pub update_only: bool,
}

impl VentoyInstallRequest {
    pub fn plan_id(&self) -> String {
        format!(
            "ventoy-d{}-{}",
            self.target_fingerprint.disk_number,
            if self.update_only { "u" } else { "i" }
        )
    }

    pub fn confirmation_phrase(&self) -> String {
        format!(
            "{} DISK {}",
            if self.update_only {
                "UPDATE VENTOY"
            } else {
                "INSTALL VENTOY"
            },
            self.target_fingerprint.disk_number
        )
    }

    pub fn canonical_json(&self) -> Result<String, PortableOsError> {
        let normalized = Self {
            target_fingerprint: self.target_fingerprint.clone(),
            drive_root: self.drive_root.trim().to_ascii_uppercase(),
            ventoy_exe_path: self.ventoy_exe_path.trim().to_string(),
            expected_ventoy_sha256: self.expected_ventoy_sha256.trim().to_ascii_lowercase(),
            fs_name: self.fs_name.trim().to_ascii_uppercase(),
            support_secure_boot: self.support_secure_boot,
            update_only: self.update_only,
        };
        serde_json::to_string(&normalized)
            .map_err(|e| PortableOsError::ParseError(format!("canonical ventoy json: {e}")))
    }
}

/// Returns `true` when `disk` contains a real Ventoy `VTOYEFI` boot partition
/// (either explicitly labeled `VTOYEFI`, or a 2nd+ letterless non-MSR partition sized ~20–128 MiB).
pub fn has_vtoy_efi_partition(disk: &portableos_models::DiskInfo) -> bool {
    if disk.partitions.len() < 2 {
        return false;
    }
    const MIN_MIB: u64 = 20 * 1024 * 1024;
    const MAX_MIB: u64 = 128 * 1024 * 1024;
    disk.partitions.iter().any(|p| {
        let lbl = p.label.trim().to_ascii_uppercase();
        if lbl.contains("VTOYEFI") || lbl.contains(XIVIG_EFI_VOLUME_LABEL) {
            return true;
        }
        let is_small_boot = p.size_bytes >= MIN_MIB && p.size_bytes <= MAX_MIB;
        let is_unassigned_boot_part = p.index.unwrap_or(0) >= 2
            && p.drive_letter.is_none()
            && p.role != portableos_models::PartitionRole::Msr;
        let is_fat_or_efi = matches!(
            p.filesystem,
            portableos_models::FilesystemType::Fat
                | portableos_models::FilesystemType::Fat32
                | portableos_models::FilesystemType::Unknown
                | portableos_models::FilesystemType::Raw
                | portableos_models::FilesystemType::Unallocated
        ) || p.role == portableos_models::PartitionRole::Efi;
        is_small_boot && is_unassigned_boot_part && is_fat_or_efi
    })
}

/// Pinned SHA-256 of official unmodified Ventoy `1.1.19` `Ventoy2Disk.exe`
/// (verified from `github.com/ventoy/Ventoy/releases/v1.1.19`).
pub const PINNED_VENTOY_EXE_SHA256: &str =
    "aa194a077ff8b57db01ce51cf492201f708e66d89535e80df2748eb13f86b951";

/// Complete SHA-256 manifest of required Ventoy `1.1.19` runtime files
/// (prevents swapping `altexe/`, `boot/`, or `ventoy/` assets next to a pinned `Ventoy2Disk.exe`).
pub const PINNED_VENTOY_1_1_19_MANIFEST: &[(&str, &str)] = &[
    (
        "Ventoy2Disk.exe",
        "aa194a077ff8b57db01ce51cf492201f708e66d89535e80df2748eb13f86b951",
    ),
    (
        "altexe/Ventoy2Disk_ARM.exe",
        "ba01004c0adfc984fc4cd5741b6d8e0bb5ec035b7897726a0f450187094b30d2",
    ),
    (
        "altexe/Ventoy2Disk_ARM64.exe",
        "ea3a20b97ae44a42b4d6b6a79f7999b0ddc8837cfe6e3aa5203c5cd0fa75c8ec",
    ),
    (
        "altexe/Ventoy2Disk_X64.exe",
        "c459f07605e3e727cbaa7829d3118db6a03f035647ec0e6d7aa470ce46497288",
    ),
    (
        "boot/boot.img",
        "b57001cea0d773ecafbb81c6f96d1ff81b5c93da3eb10f1b28f52195a382da2d",
    ),
    (
        "boot/core.img.xz",
        "3c60a84b69b42b9bf2e66a41787eae9e60054a9f444e7a564dd5a4e7476c32af",
    ),
    (
        "ventoy/languages.json",
        "17419a863e2d336c8ad0bac4c81f33492f49d296e02c89cc133a94a1b691eb4c",
    ),
    (
        "ventoy/plugson.tar.xz",
        "bb34b623aa106d7184c5fd1cab211146b1ebc2e892b1b403f6b8d1531e93f3a4",
    ),
    (
        "ventoy/ventoy.disk.img.xz",
        "f05478fa2419bfd6dff63d734a631d0478e336fd037cea085f46b6ffb3d6c783",
    ),
    (
        "ventoy/ventoy_4k.disk.img.xz",
        "3a1b8cb7d7541d10448e48406f2c7a0168d5168e482fd21a1231fff5491bbdf7",
    ),
    (
        "ventoy/version",
        "95e54737b8ae6c1fca5a07bf0abd75d0d9ba08c164eaa6721341c08a93fb62c4",
    ),
];

/// Verifies every file in `PINNED_VENTOY_1_1_19_MANIFEST` exists as a regular non-reparse file
/// under `package_dir` and matches its pinned SHA-256 digest.
pub fn verify_ventoy_package_manifest(package_dir: &Path) -> Result<(), PortableOsError> {
    for (rel, expected_sha) in PINNED_VENTOY_1_1_19_MANIFEST {
        let path = portableos_security::validate_contained_destination(package_dir, rel)?;
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            PortableOsError::SafetyViolation(format!(
                "Missing required Ventoy 1.1.19 asset `{rel}`: {e}"
            ))
        })?;
        if portableos_security::is_reparse_or_symlink(&meta) || !meta.is_file() {
            return Err(PortableOsError::SafetyViolation(format!(
                "Ventoy asset `{rel}` is not a regular file (symlink/reparse rejected)."
            )));
        }
        let actual_sha = portableos_core::sha256_file_hex(&path)?;
        if !portableos_core::constant_time_eq(&actual_sha.to_ascii_lowercase(), expected_sha) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Ventoy asset `{rel}` failed SHA-256 integrity check (got `{actual_sha}`, expected `{expected_sha}`)."
            )));
        }
    }
    Ok(())
}

/// Finds the first existing `Ventoy2Disk.exe` from an ordered candidate list.
pub fn detect_ventoy_exe_in(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

/// Verifies `actual_sha256` against the compiled-in pinned official Ventoy release hash.
///
/// P0 Finding 3: Adjacent user-writable sidecar hash files (`ventoy-sha256.txt`) are no longer
/// automatically trusted. An explicit `trusted_override` is honored ONLY when supplied by
/// an administered/authenticated release configuration.
pub fn verify_ventoy_exe_pin(
    actual_sha256: &str,
    trusted_override: Option<&str>,
) -> Result<(), PortableOsError> {
    let actual = actual_sha256.trim().to_ascii_lowercase();
    if actual.len() != 64 || !actual.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PortableOsError::SafetyViolation(
            "Could not compute a valid 64-hex SHA-256 digest for `Ventoy2Disk.exe`.".to_string(),
        ));
    }
    let expected = trusted_override
        .map(|s| s.trim_start_matches('\u{feff}').trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| PINNED_VENTOY_EXE_SHA256.to_string());
    if !portableos_core::constant_time_eq(&actual, &expected) {
        return Err(PortableOsError::SafetyViolation(format!(
            "Refusing to run untrusted/modified `Ventoy2Disk.exe` (SHA-256 mismatch: got `{actual}`, expected `{expected}`). Download official Ventoy 1.1.19."
        )));
    }
    Ok(())
}

/// Ensures `drive_root` (e.g. `F:\`) actually belongs to one of `disk`'s live partitions.
pub fn verify_drive_root_belongs_to_disk(
    disk: &portableos_models::DiskInfo,
    drive_root: &Path,
) -> Result<(), PortableOsError> {
    let target_letter = drive_root
        .to_string_lossy()
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
        .ok_or_else(|| PortableOsError::InvalidInput("Drive root is empty.".to_string()))?;
    let owned = disk.partitions.iter().any(|p| {
        p.drive_letter
            .as_deref()
            .and_then(|s| s.trim().chars().next())
            .map(|c| c.to_ascii_uppercase())
            == Some(target_letter)
    });
    if !owned {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Drive `{target_letter}:\\` does not belong to Disk {} ({}). Refusing to prepare.",
            disk.fingerprint.disk_number, disk.fingerprint.model
        )));
    }
    Ok(())
}

/// Default volume label applied to the main multiboot ISO/data partition on fresh prepare.
/// Note: The 32 MB internal boot partition **must** remain labeled `VTOYEFI` for official
/// Ventoy 1.1.19 compatibility (boot scripts, `/U` updates, and MOK enrollment).
pub const XIVIG_DATA_VOLUME_LABEL: &str = "XIVIG";
/// Optional Xivig-branded label for the 32 MB FAT boot partition (also recognized alongside
/// upstream `VTOYEFI` so renamed drives keep working with Xivig scanning and filtering).
pub const XIVIG_EFI_VOLUME_LABEL: &str = "EFI_XIVIG";

/// Validates `drive_root` and `label` and builds safe allowlisted arguments for `label.exe`.
/// Hard-blocks system drive letters `A:`–`C:` and enforces FAT32/exFAT-safe labels (1..=11 ASCII
/// alphanumeric/`_`/`-` chars) so exFAT, NTFS, and FAT32 all accept the label consistently.
pub fn build_volume_label_args(
    drive_root: &Path,
    label: &str,
) -> Result<Vec<String>, PortableOsError> {
    let raw = drive_root.to_string_lossy();
    let letter = raw
        .trim()
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| c.is_ascii_uppercase())
        .ok_or_else(|| {
            PortableOsError::InvalidInput("Drive root has no valid drive letter.".to_string())
        })?;
    if matches!(letter, 'A'..='C') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Refusing to relabel protected system/floppy drive `{letter}:`."
        )));
    }
    let clean_label = label.trim();
    if clean_label.is_empty()
        || clean_label.len() > 11
        || !clean_label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(PortableOsError::InvalidInput(format!(
            "Invalid volume label `{label}` (expected 1..=11 ASCII alphanumeric, `_`, or `-`)."
        )));
    }
    Ok(vec![format!("{letter}:"), clean_label.to_string()])
}

/// Parses the volume label from `cmd /c vol X:` output (English/standard Windows format).
pub fn parse_vol_label_output(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(idx) = trimmed.to_ascii_lowercase().find(" is ") {
            let tail = trimmed[idx + 4..].trim();
            if !tail.is_empty() && !tail.to_ascii_lowercase().contains("has no label") {
                return Some(tail.to_string());
            }
        }
    }
    None
}

/// Builds strict allowlisted `Ventoy2Disk.exe` CLI arguments.
/// Defaults to `/NOSB` (Secure Boot support OFF) when `support_secure_boot` is `false`.
pub fn build_ventoy_cli_args(
    disk_number: u32,
    fs_name: &str,
    support_secure_boot: bool,
    update_only: bool,
) -> Result<Vec<String>, PortableOsError> {
    let fs_upper = fs_name.trim().to_ascii_uppercase();
    if !matches!(fs_upper.as_str(), "EXFAT" | "NTFS" | "FAT32") {
        return Err(PortableOsError::InvalidInput(format!(
            "Unsupported Ventoy filesystem `{fs_name}` (expected EXFAT, NTFS, or FAT32)."
        )));
    }
    let mut args = vec![
        "VTOYCLI".to_string(),
        if update_only {
            "/U".to_string()
        } else {
            "/I".to_string()
        },
        format!("/PhyDrive:{disk_number}"),
        "/NOUSBCheck".to_string(),
    ];
    if !support_secure_boot {
        args.push("/NOSB".to_string());
    }
    if !update_only && fs_upper != "EXFAT" {
        args.push(format!("/FS:{fs_upper}"));
    }
    Ok(args)
}

/// Queued source image requested for addition to a multiboot drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootAddRequest {
    pub source_path: String,
    pub category: Option<String>,
}

/// Outcome for a single image inside a multiboot add operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootCopyOutcome {
    pub file_name: String,
    pub category: String,
    pub ok: bool,
    pub skipped: bool,
    pub bytes_copied: u64,
    pub message: String,
}

/// Aggregate result returned after adding one or more images to a multiboot drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootAddReport {
    pub drive_root: String,
    pub dry_run: bool,
    pub added_count: usize,
    pub skipped_count: usize,
    pub failed_count: usize,
    pub outcomes: Vec<MultibootCopyOutcome>,
    pub drive_status: MultibootDriveStatus,
}

/// Live progress update emitted while copying multiboot images.
#[derive(Debug, Clone, PartialEq)]
pub struct MultibootProgress {
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub percent: f32,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub speed_mbps: Option<f32>,
    pub eta_seconds: Option<u64>,
    pub message: String,
}

fn format_eta_short(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Returns all XIVIG multiboot category folders.
pub fn multiboot_categories() -> Vec<MultibootCategoryInfo> {
    let entries = [
        ("Linux-ISOs", "Linux", "#f59e42"),
        ("Tiny-Distros", "Tiny", "#6ee7b7"),
        ("Anonymous-Browsers", "Anon", "#818cf8"),
        ("AntiVirus-Utilities", "Antivirus", "#f87171"),
        ("System-Tools", "System", "#4f8ef7"),
        ("Penetration-Testing", "PenTest", "#e879f9"),
        ("Windows-Installers", "Windows", "#38bdf8"),
        ("Windows-PE", "WinPE", "#fb923c"),
        ("Windows-On-VHD", "VHD", "#a3e635"),
        ("Unlisted ISOs", "Unlisted", "#94a3b8"),
        ("Other-OS", "Other", "#94a3b8"),
    ];
    entries
        .into_iter()
        .map(|(id, label, color)| MultibootCategoryInfo {
            id: id.to_string(),
            label: label.to_string(),
            color: color.to_string(),
        })
        .collect()
}

/// Validates a relative POSIX/Windows path, rejecting traversal, drive colons, null bytes,
/// trailing slashes, and Windows reserved device names (zip-slip safe).
pub fn safe_rel_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let norm = raw.replace('\\', "/");
    let trimmed = norm.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.ends_with('/') || trimmed.contains(':') {
        return None;
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        let stem = seg.split('.').next().unwrap_or(seg).to_ascii_uppercase();
        if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Validates that a user-supplied category matches one of the known XIVIG categories.
pub fn validate_category(category: &str) -> Result<String, PortableOsError> {
    let trimmed = category.trim();
    if let Some(found) = multiboot_categories()
        .into_iter()
        .find(|c| c.id.eq_ignore_ascii_case(trimmed))
    {
        Ok(found.id)
    } else {
        Err(PortableOsError::InvalidInput(format!(
            "Unsupported multiboot category `{category}`."
        )))
    }
}

/// Ensures a target drive root is syntactically valid (`X:\`) and NOT a protected host drive
/// (`A:`, `B:`, `C:`). For live runtime commands, always prefer
/// [`validate_non_system_drive_root_against_disks`] which checks actual Windows storage metadata.
pub fn validate_non_system_drive_root(raw: &str) -> Result<PathBuf, PortableOsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PortableOsError::InvalidInput(
            "Drive root path is required.".to_string(),
        ));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let letter = (bytes[0] as char).to_ascii_uppercase();
        if matches!(letter, 'A'..='C') {
            return Err(PortableOsError::SafetyViolation(format!(
                "Protected host drive `{letter}:\\` cannot be modified by Multiboot or Backup/Restore."
            )));
        }
        let normalized = format!(r"{letter}:\");
        return Ok(PathBuf::from(normalized));
    }
    Err(PortableOsError::InvalidInput(format!(
        "Expected a Windows drive root like `E:\\` (got `{trimmed}`)."
    )))
}

fn drive_letter_of_path(path: &Path) -> Option<char> {
    let s = path.to_string_lossy();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let b = trimmed.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        Some((b[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

/// Finding 5 (P0): Determines protected host volumes dynamically from live storage metadata
/// rather than relying solely on a hardcoded `A–C` drive-letter blacklist.
/// Blocks:
/// - Any volume belonging to a system, boot, or read-only disk.
/// - Any EFI, MSR, or Recovery partition.
/// - The volume hosting `SystemRoot` / `WINDIR` (even if Windows is NOT installed on `C:`).
/// - The volume hosting the running desktop/worker executable.
/// - Unmapped drive letters when `disks` is non-empty (fail closed).
pub fn validate_non_system_drive_root_against_disks(
    raw: &str,
    disks: &[portableos_models::DiskInfo],
    current_exe_path: Option<&Path>,
) -> Result<PathBuf, PortableOsError> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Err(PortableOsError::InvalidInput(format!(
            "Expected a Windows drive root like `E:\\` (got `{trimmed}`)."
        )));
    }
    let letter = (bytes[0] as char).to_ascii_uppercase();
    if matches!(letter, 'A' | 'B') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Legacy removable slot `{letter}:\\` is blocked."
        )));
    }

    // Block whichever drive currently hosts Windows (works even when Windows is on D:/E:/X:!).
    for env_key in ["SystemRoot", "WINDIR"] {
        if let Some(val) = std::env::var_os(env_key) {
            if drive_letter_of_path(Path::new(&val)) == Some(letter) {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Protected host Windows volume `{letter}:\\` (from `{env_key}`) cannot be modified."
                )));
            }
        }
    }

    // Block the volume backing the currently running executable / worker.
    if let Some(exe) = current_exe_path {
        if drive_letter_of_path(exe) == Some(letter) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Volume `{letter}:\\` hosts the running Xivig OS Studio executable and cannot be modified."
            )));
        }
    }

    // Resolve drive letter against live physical disk metadata and fail closed if protected/unmapped.
    let mut matched = None;
    for d in disks {
        for p in &d.partitions {
            let p_letter = p
                .drive_letter
                .as_deref()
                .and_then(|s| s.trim().chars().next())
                .map(|c| c.to_ascii_uppercase());
            if p_letter == Some(letter) {
                matched = Some((d, p));
                break;
            }
        }
        if matched.is_some() {
            break;
        }
    }

    if let Some((disk, part)) = matched {
        if disk.is_system_disk || disk.is_boot_disk || disk.is_read_only {
            return Err(PortableOsError::SafetyViolation(format!(
                "Drive `{letter}:\\` belongs to protected Disk {} ({}, system/boot/read-only) and cannot be modified.",
                disk.fingerprint.disk_number, disk.fingerprint.model
            )));
        }
        if part.is_system
            || part.is_boot
            || matches!(
                part.role,
                portableos_models::PartitionRole::Efi
                    | portableos_models::PartitionRole::Msr
                    | portableos_models::PartitionRole::Recovery
            )
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "Volume `{letter}:\\` is a protected system/boot/EFI/recovery partition on Disk {} and cannot be modified.",
                disk.fingerprint.disk_number
            )));
        }
        return Ok(PathBuf::from(format!(r"{letter}:\")));
    }

    if !disks.is_empty() {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Drive `{letter}:\\` could not be mapped to any live physical disk partition — failing closed."
        )));
    }

    // Fallback only when no disk list was supplied.
    validate_non_system_drive_root(raw)
}

/// Deterministic filename-to-XIVIG-category classifier.
pub fn match_distro_category(file_name: &str) -> String {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".vhd") || lower.ends_with(".vhdx") {
        return "Windows-On-VHD".to_string();
    }
    if lower.contains("winpe")
        || lower.contains("hiren")
        || lower.contains("strelec")
        || lower.contains("hbcd")
        || lower.contains("medic")
    {
        return "Windows-PE".to_string();
    }
    if lower.contains("windows") || lower.contains("win10") || lower.contains("win11") {
        return "Windows-Installers".to_string();
    }
    if lower.contains("kali")
        || lower.contains("parrot")
        || lower.contains("blackarch")
        || lower.contains("pentoo")
        || lower.contains("wifislax")
    {
        return "Penetration-Testing".to_string();
    }
    if lower.contains("tails") || lower.contains("whonix") || lower.contains("kodachi") {
        return "Anonymous-Browsers".to_string();
    }
    if lower.contains("kaspersky")
        || lower.contains("bitdefender")
        || lower.contains("eset")
        || lower.contains("avg")
        || lower.contains("avira")
        || lower.contains("rescue") && lower.contains("virus")
    {
        return "AntiVirus-Utilities".to_string();
    }
    if lower.contains("gparted")
        || lower.contains("clonezilla")
        || lower.contains("systemrescue")
        || lower.contains("rescuezilla")
        || lower.contains("memtest")
        || lower.contains("foxclone")
        || lower.contains("redorescue")
        || lower.contains("shredos")
    {
        return "System-Tools".to_string();
    }
    if lower.contains("puppy")
        || lower.contains("slitaz")
        || lower.contains("tinycore")
        || lower.contains("alpine")
        || lower.contains("antix")
        || lower.contains("slax")
    {
        return "Tiny-Distros".to_string();
    }
    if lower.contains("freedos")
        || lower.contains("haiku")
        || lower.contains("reactos")
        || lower.contains("proxmox")
        || lower.contains("truenas")
    {
        return "Other-OS".to_string();
    }
    "Linux-ISOs".to_string()
}

fn is_supported_image_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with("._") || name.ends_with(".copying") || name.ends_with(".part") {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| MULTIBOOT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn read_installed_order(xivig_dir: &Path) -> HashMap<String, usize> {
    let mut order = HashMap::new();
    let p = xivig_dir.join("Installed.txt");
    if let Ok(raw) = fs::read_to_string(p) {
        for (idx, line) in raw.lines().enumerate() {
            let key = line.trim().replace('/', "\\").to_ascii_lowercase();
            if !key.is_empty() {
                order.entry(key).or_insert(idx);
            }
        }
    }
    order
}

fn write_installed_txt(
    xivig_dir: &Path,
    items: &[MultibootInstalledItem],
) -> Result<(), PortableOsError> {
    fs::create_dir_all(xivig_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to create XIVIG folder: {e}"))
    })?;
    let mut content = String::new();
    for item in items {
        content.push_str(&format!("{}\\{}\r\n", item.category, item.file_name));
    }
    let path = xivig_dir.join("Installed.txt");
    fs::write(&path, content.as_bytes()).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to write Installed.txt: {e}"))
    })
}

/// Scans an arbitrary directory root (used both by drive commands and tempdir unit tests).
pub fn scan_multiboot_root(root: &Path) -> Result<MultibootDriveStatus, PortableOsError> {
    let xivig_dir = root.join("XIVIG");
    let ventoy_dir = root.join("ventoy");
    let ventoy_json = ventoy_dir.join("ventoy.json");

    let mut items = Vec::new();
    if xivig_dir.is_dir() {
        let order = read_installed_order(&xivig_dir);
        if let Ok(cat_entries) = fs::read_dir(&xivig_dir) {
            for cat_entry in cat_entries.flatten() {
                let cat_path = cat_entry.path();
                if !cat_path.is_dir() {
                    continue;
                }
                let Some(cat_name) = cat_path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if let Ok(file_entries) = fs::read_dir(&cat_path) {
                    for fentry in file_entries.flatten() {
                        let fpath = fentry.path();
                        if !fpath.is_file() || !is_supported_image_file(&fpath) {
                            continue;
                        }
                        let Some(file_name) = fpath.file_name().and_then(|n| n.to_str()) else {
                            continue;
                        };
                        let size_bytes = fs::metadata(&fpath).map(|m| m.len()).unwrap_or(0);
                        items.push(MultibootInstalledItem {
                            category: cat_name.to_string(),
                            file_name: file_name.to_string(),
                            size_bytes,
                            relative_path: format!("{cat_name}\\{file_name}"),
                        });
                    }
                }
            }
        }
        items.sort_by(|a, b| {
            let ka = a.relative_path.to_ascii_lowercase();
            let kb = b.relative_path.to_ascii_lowercase();
            match (order.get(&ka), order.get(&kb)) {
                (Some(ia), Some(ib)) => ia.cmp(ib),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => ka.cmp(&kb),
            }
        });
    }

    let total_image_bytes = items.iter().map(|i| i.size_bytes).sum();
    Ok(MultibootDriveStatus {
        drive_root: root.to_string_lossy().to_string(),
        has_xivig_dir: xivig_dir.is_dir(),
        has_ventoy_dir: ventoy_dir.is_dir(),
        has_ventoy_json: ventoy_json.is_file(),
        installed_count: items.len(),
        total_image_bytes,
        items,
    })
}

/// Finding 12: Validates and merges required XIVIG control entries into an existing
/// `ventoy/ventoy.json` document without destroying unrelated user customization.
pub fn merge_xivig_ventoy_json(existing_raw: &str) -> Result<String, PortableOsError> {
    let mut doc: serde_json::Value = serde_json::from_str(existing_raw).map_err(|e| {
        PortableOsError::ParseError(format!(
            "Existing `ventoy/ventoy.json` is invalid JSON and was NOT overwritten: {e}"
        ))
    })?;
    let obj = doc.as_object_mut().ok_or_else(|| {
        PortableOsError::ParseError(
            "Existing `ventoy/ventoy.json` must be a JSON object.".to_string(),
        )
    })?;

    let control_val = obj
        .entry("control")
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    let control = control_val.as_array_mut().ok_or_else(|| {
        PortableOsError::ParseError(
            "`ventoy.json` field `control` must be a JSON array.".to_string(),
        )
    })?;

    let ensure_kv = |arr: &mut Vec<serde_json::Value>, key: &str, val: &str| {
        for item in arr.iter_mut() {
            if let Some(m) = item.as_object_mut() {
                if m.contains_key(key) {
                    m.insert(key.to_string(), serde_json::Value::String(val.to_string()));
                    return;
                }
            }
        }
        let mut entry = serde_json::Map::new();
        entry.insert(key.to_string(), serde_json::Value::String(val.to_string()));
        arr.push(serde_json::Value::Object(entry));
    };

    ensure_kv(control, "VTOY_DEFAULT_MENU_MODE", "1");
    ensure_kv(control, "VTOY_DEFAULT_SEARCH_ROOT", "/XIVIG");

    // Set XIVIG boot menu theme (including background.png + icons/dock/hwinfo) when unset
    // OR when migrating from legacy `/ventoy/theme/YUMI/theme.txt`. Preserve custom user themes.
    let theme_val = obj
        .entry("theme")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if let Some(theme_obj) = theme_val.as_object_mut() {
        let is_legacy_yumi = theme_obj
            .get("file")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("/ventoy/theme/YUMI/theme.txt"));
        let is_xivig_theme = is_legacy_yumi
            || !theme_obj.contains_key("file")
            || theme_obj
                .get("file")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("/ventoy/theme/XIVIG/theme.txt"));
        if !theme_obj.contains_key("file") || is_legacy_yumi {
            theme_obj.insert(
                "file".to_string(),
                serde_json::Value::String("/ventoy/theme/XIVIG/theme.txt".to_string()),
            );
        }
        if is_xivig_theme
            && (!theme_obj.contains_key("gfxmode")
                || theme_obj
                    .get("gfxmode")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case("max")))
        {
            theme_obj.insert(
                "gfxmode".to_string(),
                serde_json::Value::String(
                    "1920x1080,1600x900,1366x768,1280x720,1024x768".to_string(),
                ),
            );
        }
        if is_xivig_theme && !theme_obj.contains_key("display_mode") {
            theme_obj.insert(
                "display_mode".to_string(),
                serde_json::Value::String("GUI".to_string()),
            );
        }
        if !theme_obj.contains_key("ventoy_color") || is_legacy_yumi {
            theme_obj.insert(
                "ventoy_color".to_string(),
                serde_json::Value::String("#38bdf8".to_string()),
            );
        }
    }

    serde_json::to_string_pretty(&doc)
        .map(|s| format!("{s}\n"))
        .map_err(|e| PortableOsError::ParseError(format!("ventoy.json encode: {e}")))
}

fn install_xivig_theme_assets(ventoy_dir: &Path) -> Result<(), PortableOsError> {
    let theme_dir = ventoy_dir.join("theme").join("XIVIG");
    if !theme_dir.is_dir() {
        fs::create_dir_all(&theme_dir).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed creating XIVIG theme directory `{}`: {e}",
                theme_dir.display()
            ))
        })?;
    }
    for (rel, bytes) in crate::xivig_theme_assets::EMBEDDED_XIVIG_THEME_FILES {
        let dest = theme_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        // Skip unchanged assets (same byte length) so adding ISOs to a prepared USB stays instant.
        if fs::metadata(&dest)
            .ok()
            .is_some_and(|m| m.is_file() && m.len() == bytes.len() as u64)
        {
            continue;
        }
        if let Some(parent) = dest.parent() {
            if !parent.is_dir() {
                fs::create_dir_all(parent).map_err(|e| {
                    PortableOsError::StorageReadError(format!(
                        "Failed creating XIVIG theme subdir `{}`: {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        fs::write(&dest, bytes).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed writing XIVIG theme asset `{rel}` to `{}`: {e}",
                dest.display()
            ))
        })?;
    }
    Ok(())
}

/// Creates the XIVIG/Ventoy multiboot directory layout and creates or safely validates/merges
/// `ventoy/ventoy.json` (preserving unrelated user customization).
pub fn init_multiboot_layout_root(root: &Path) -> Result<MultibootDriveStatus, PortableOsError> {
    if !root.is_dir() {
        return Err(PortableOsError::InvalidInput(format!(
            "Target directory is not accessible: `{}`",
            root.display()
        )));
    }
    let xivig_dir = root.join("XIVIG");
    fs::create_dir_all(&xivig_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to create XIVIG directory: {e}"))
    })?;
    for cat in multiboot_categories() {
        fs::create_dir_all(xivig_dir.join(&cat.id)).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed to create category directory `{}`: {e}",
                cat.id
            ))
        })?;
    }

    let ventoy_dir = root.join("ventoy");
    fs::create_dir_all(&ventoy_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to create ventoy directory: {e}"))
    })?;
    install_xivig_theme_assets(&ventoy_dir)?;
    let vjson_path = ventoy_dir.join("ventoy.json");
    if vjson_path.is_file() {
        let existing = fs::read_to_string(&vjson_path).map_err(|e| {
            PortableOsError::StorageReadError(format!("Failed reading existing ventoy.json: {e}"))
        })?;
        let merged = merge_xivig_ventoy_json(&existing)?;
        fs::write(&vjson_path, merged).map_err(|e| {
            PortableOsError::StorageReadError(format!("Failed updating ventoy.json: {e}"))
        })?;
    } else {
        let default_json = serde_json::json!({
            "control": [
                { "VTOY_DEFAULT_MENU_MODE": "1" },
                { "VTOY_DEFAULT_SEARCH_ROOT": "/XIVIG" }
            ],
            "theme": {
                "file": "/ventoy/theme/XIVIG/theme.txt",
                "gfxmode": "1920x1080,1600x900,1366x768,1280x720,1024x768",
                "display_mode": "GUI",
                "ventoy_color": "#38bdf8"
            },
            "persistence": []
        });
        let text = serde_json::to_string_pretty(&default_json)
            .map_err(|e| PortableOsError::ParseError(format!("ventoy.json encode: {e}")))?;
        fs::write(&vjson_path, format!("{text}\n")).map_err(|e| {
            PortableOsError::StorageReadError(format!("Failed to write ventoy.json: {e}"))
        })?;
    }

    let status = scan_multiboot_root(root)?;
    write_installed_txt(&xivig_dir, &status.items)?;
    scan_multiboot_root(root)
}

fn check_free_space_bytes(root: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let letter = drive_letter_of_path(root)?;
        let ps = PathBuf::from(
            std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()),
        )
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
        let out = std::process::Command::new(ps)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!("(Get-PSDrive -Name '{letter}' -ErrorAction SilentlyContinue).Free"),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .ok()
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        None
    }
}

/// Copies one or more ISO/IMG/VHD(x) images into `XIVIG/<Category>/` with free-space check,
/// source-immutability check, atomic `.copying` staging, SHA-256 verification, live speed/ETA,
/// and automatic `Installed.txt` regeneration.
pub fn add_multiboot_images_root<F>(
    root: &Path,
    requests: &[MultibootAddRequest],
    dry_run: bool,
    on_progress: F,
) -> Result<MultibootAddReport, PortableOsError>
where
    F: FnMut(MultibootProgress),
{
    add_multiboot_images_root_with_oobe(root, requests, dry_run, None, on_progress)
}

/// Variant of `add_multiboot_images_root` that also writes Rufus-style Windows 11 OOBE
/// `unattend.xml` templates under `ventoy/unattend/` and merges `auto_install` entries into
/// `ventoy/ventoy.json` for added `Windows-Installers` ISOs.
pub fn add_multiboot_images_root_with_oobe<F>(
    root: &Path,
    requests: &[MultibootAddRequest],
    dry_run: bool,
    oobe_options: Option<&crate::oobe_unattend::WindowsOobeOptions>,
    mut on_progress: F,
) -> Result<MultibootAddReport, PortableOsError>
where
    F: FnMut(MultibootProgress),
{
    if requests.is_empty() {
        return Err(PortableOsError::InvalidInput(
            "Select at least one ISO/IMG/VHD(x) file to add.".to_string(),
        ));
    }
    let active_oobe_xml = match oobe_options.filter(|o| o.is_active()) {
        Some(opts) => crate::oobe_unattend::generate_oobe_unattend_xml(opts)?,
        None => None,
    };
    if !dry_run {
        on_progress(MultibootProgress {
            file_name: String::new(),
            file_index: 0,
            total_files: requests.len(),
            percent: 0.0,
            bytes_done: 0,
            total_bytes: 0,
            speed_mbps: None,
            eta_seconds: None,
            message: "Checking XIVIG folders, theme assets & ventoy.json…".to_string(),
        });
        let _ = init_multiboot_layout_root(root)?;
    }

    let mut outcomes = Vec::with_capacity(requests.len());
    let mut added_count = 0usize;
    let mut skipped_count = 0usize;
    let mut failed_count = 0usize;
    let total_files = requests.len();
    let xivig_dir = root.join("XIVIG");

    for (idx, req) in requests.iter().enumerate() {
        let src = PathBuf::from(req.source_path.trim());
        let file_name = match src.file_name().and_then(|n| n.to_str()) {
            Some(n) if safe_rel_path(n).is_some() => n.to_string(),
            _ => {
                failed_count += 1;
                outcomes.push(MultibootCopyOutcome {
                    file_name: req.source_path.clone(),
                    category: String::new(),
                    ok: false,
                    skipped: false,
                    bytes_copied: 0,
                    message: "Invalid or unsafe source filename.".to_string(),
                });
                continue;
            }
        };

        if !src.is_file() || !is_supported_image_file(&src) {
            failed_count += 1;
            outcomes.push(MultibootCopyOutcome {
                file_name,
                category: String::new(),
                ok: false,
                skipped: false,
                bytes_copied: 0,
                message: "File does not exist or is not .iso/.img/.vhd/.vhdx.".to_string(),
            });
            continue;
        }

        let category = match req.category.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(explicit) => match validate_category(explicit) {
                Ok(c) => c,
                Err(err) => {
                    failed_count += 1;
                    outcomes.push(MultibootCopyOutcome {
                        file_name,
                        category: explicit.to_string(),
                        ok: false,
                        skipped: false,
                        bytes_copied: 0,
                        message: err.to_string(),
                    });
                    continue;
                }
            },
            None => match_distro_category(&file_name),
        };

        let dst_dir = xivig_dir.join(&category);
        let dst = dst_dir.join(&file_name);
        if dst.exists() {
            skipped_count += 1;
            outcomes.push(MultibootCopyOutcome {
                file_name,
                category,
                ok: true,
                skipped: true,
                bytes_copied: 0,
                message: "Already on drive — skipped (remove first to replace).".to_string(),
            });
            continue;
        }

        let src_meta_before = match fs::metadata(&src) {
            Ok(m) => m,
            Err(err) => {
                failed_count += 1;
                outcomes.push(MultibootCopyOutcome {
                    file_name,
                    category,
                    ok: false,
                    skipped: false,
                    bytes_copied: 0,
                    message: format!("Cannot read source metadata: {err}"),
                });
                continue;
            }
        };
        let file_size = src_meta_before.len();
        let src_mtime_before = src_meta_before.modified().ok();
        if let Some(free) = check_free_space_bytes(root) {
            if free < file_size.saturating_add(4 * 1024 * 1024) {
                failed_count += 1;
                outcomes.push(MultibootCopyOutcome {
                    file_name,
                    category,
                    ok: false,
                    skipped: false,
                    bytes_copied: 0,
                    message: format!(
                        "Insufficient free space ({:.1} MiB free, need {:.1} MiB).",
                        free as f64 / (1024.0 * 1024.0),
                        file_size as f64 / (1024.0 * 1024.0)
                    ),
                });
                continue;
            }
        }
        if dry_run {
            added_count += 1;
            on_progress(MultibootProgress {
                file_name: file_name.clone(),
                file_index: idx + 1,
                total_files,
                percent: ((idx + 1) as f32 / total_files as f32) * 100.0,
                bytes_done: file_size,
                total_bytes: file_size,
                speed_mbps: None,
                eta_seconds: Some(0),
                message: format!("[DRY RUN] Would copy {file_name} → XIVIG\\{category}\\"),
            });
            outcomes.push(MultibootCopyOutcome {
                file_name,
                category,
                ok: true,
                skipped: false,
                bytes_copied: file_size,
                message: "Validated (dry-run — zero bytes written).".to_string(),
            });
            continue;
        }

        if let Err(err) = fs::create_dir_all(&dst_dir) {
            failed_count += 1;
            outcomes.push(MultibootCopyOutcome {
                file_name,
                category,
                ok: false,
                skipped: false,
                bytes_copied: 0,
                message: format!("Failed to create category directory: {err}"),
            });
            continue;
        }

        let stage = dst_dir.join(format!("{file_name}.copying"));
        // Remove any stale staging file left behind by an interrupted previous copy.
        let _ = fs::remove_file(&stage);
        on_progress(MultibootProgress {
            file_name: file_name.clone(),
            file_index: idx + 1,
            total_files,
            percent: 0.0,
            bytes_done: 0,
            total_bytes: file_size,
            speed_mbps: None,
            eta_seconds: None,
            message: format!(
                "Starting copy of {file_name} ({:.1} MiB) → XIVIG\\{category}\\",
                file_size as f64 / (1024.0 * 1024.0)
            ),
        });
        let copy_res = (|| -> Result<(u64, String), std::io::Error> {
            let mut reader = File::open(&src)?;
            let mut writer = File::create(&stage)?;
            let mut buf = vec![0u8; 4 * 1024 * 1024];
            let mut src_hasher = portableos_core::Sha256::new();
            let mut written = 0u64;
            let started = std::time::Instant::now();
            let mut last_emit = std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or(started);
            let mut ema_bps = 0.0_f64;
            let mut prev_t = started;
            let mut prev_b = 0u64;

            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                let chunk = &buf[..n];
                writer.write_all(chunk)?;
                src_hasher.update(chunk);
                written += n as u64;
                let now = std::time::Instant::now();
                let dt_sample = now.duration_since(prev_t).as_secs_f64();
                if dt_sample >= 0.25 {
                    let inst = (written - prev_b) as f64 / dt_sample;
                    ema_bps = if ema_bps == 0.0 {
                        inst
                    } else {
                        0.35 * inst + 0.65 * ema_bps
                    };
                    prev_t = now;
                    prev_b = written;
                }
                let is_done = file_size > 0 && written >= file_size;
                if is_done || now.duration_since(last_emit).as_millis() >= 200 {
                    last_emit = now;
                    let pct = if file_size > 0 {
                        ((written as f64 / file_size as f64) * 100.0).min(100.0) as f32
                    } else {
                        100.0
                    };
                    let total_elapsed = now.duration_since(started).as_secs_f64();
                    let rate_bps = if ema_bps > 0.0 {
                        ema_bps
                    } else if total_elapsed > 0.05 {
                        written as f64 / total_elapsed
                    } else {
                        0.0
                    };
                    let speed_mbps = if rate_bps > 0.0 {
                        Some((rate_bps / (1024.0 * 1024.0)) as f32)
                    } else {
                        None
                    };
                    let eta_seconds = if rate_bps > 0.0 && file_size > written {
                        Some(((file_size - written) as f64 / rate_bps).ceil() as u64)
                    } else if is_done {
                        Some(0)
                    } else {
                        None
                    };
                    let rate_str = match (speed_mbps, eta_seconds) {
                        (Some(s), Some(e)) if e > 0 => {
                            format!(" · {s:.1} MB/s · ETA {}", format_eta_short(e))
                        }
                        (Some(s), _) => format!(" · {s:.1} MB/s"),
                        _ => String::new(),
                    };
                    on_progress(MultibootProgress {
                        file_name: file_name.clone(),
                        file_index: idx + 1,
                        total_files,
                        percent: pct,
                        bytes_done: written,
                        total_bytes: file_size,
                        speed_mbps,
                        eta_seconds,
                        message: format!(
                            "Copying {file_name} ({:.1} / {:.1} MiB){rate_str} → XIVIG\\{category}\\",
                            written as f64 / (1024.0 * 1024.0),
                            file_size as f64 / (1024.0 * 1024.0)
                        ),
                    });
                }
            }
            writer.flush()?;
            let _ = writer.sync_all();
            drop(writer);
            if written != file_size {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    format!("Copied byte count mismatch ({written} != {file_size})"),
                ));
            }
            let digest = src_hasher.finalize();
            let mut src_hex = String::with_capacity(64);
            for b in digest {
                src_hex.push_str(&format!("{b:02x}"));
            }
            Ok((written, src_hex))
        })();

        // Finding 11: Verify source did not change mid-copy and staged payload SHA-256 matches
        // (source hash was computed in-flight during copy; stage hash streams live progress).
        let verified_res: Result<u64, PortableOsError> = match copy_res {
            Err(err) => Err(PortableOsError::StorageReadError(format!(
                "Copy failed: {err}"
            ))),
            Ok((bytes_copied, src_hash)) => {
                let src_meta_after = fs::metadata(&src).map_err(|e| {
                    PortableOsError::StorageReadError(format!("Source disappeared mid-copy: {e}"))
                })?;
                if src_meta_after.len() != file_size
                    || src_meta_after.modified().ok() != src_mtime_before
                {
                    Err(PortableOsError::SafetyViolation(
                        "Source image changed during copy — aborted and cleaned staging file."
                            .to_string(),
                    ))
                } else {
                    let dst_hash = (|| -> Result<String, PortableOsError> {
                        let mut f = File::open(&stage).map_err(|e| {
                            PortableOsError::StorageReadError(format!(
                                "Failed opening staged file for SHA-256 verify: {e}"
                            ))
                        })?;
                        let mut hasher = portableos_core::Sha256::new();
                        let mut buf = vec![0u8; 4 * 1024 * 1024];
                        let mut hashed = 0u64;
                        let v_start = std::time::Instant::now();
                        let mut last_emit = v_start
                            .checked_sub(std::time::Duration::from_secs(1))
                            .unwrap_or(v_start);
                        loop {
                            let n = f.read(&mut buf).map_err(|e| {
                                PortableOsError::StorageReadError(format!(
                                    "Failed reading staged file for SHA-256 verify: {e}"
                                ))
                            })?;
                            if n == 0 {
                                break;
                            }
                            hasher.update(&buf[..n]);
                            hashed += n as u64;
                            let now = std::time::Instant::now();
                            if hashed >= file_size
                                || now.duration_since(last_emit).as_millis() >= 250
                            {
                                last_emit = now;
                                let elapsed = now.duration_since(v_start).as_secs_f64().max(0.001);
                                let bps = hashed as f64 / elapsed;
                                let speed_mbps = Some((bps / (1024.0 * 1024.0)) as f32);
                                let eta = if bps > 0.0 && file_size > hashed {
                                    Some(((file_size - hashed) as f64 / bps).ceil() as u64)
                                } else {
                                    Some(0)
                                };
                                let pct = if file_size > 0 {
                                    ((hashed as f64 / file_size as f64) * 100.0).min(100.0) as f32
                                } else {
                                    100.0
                                };
                                on_progress(MultibootProgress {
                                    file_name: file_name.clone(),
                                    file_index: idx + 1,
                                    total_files,
                                    percent: pct,
                                    bytes_done: hashed,
                                    total_bytes: file_size,
                                    speed_mbps,
                                    eta_seconds: eta,
                                    message: format!(
                                        "Verifying SHA-256 on drive: {file_name} ({:.1} / {:.1} MiB · {:.1} MB/s)",
                                        hashed as f64 / (1024.0 * 1024.0),
                                        file_size as f64 / (1024.0 * 1024.0),
                                        bps / (1024.0 * 1024.0)
                                    ),
                                });
                            }
                        }
                        let d = hasher.finalize();
                        let mut hex = String::with_capacity(64);
                        for b in d {
                            hex.push_str(&format!("{b:02x}"));
                        }
                        Ok(hex)
                    })()?;
                    if !portableos_core::constant_time_eq(&src_hash, &dst_hash) {
                        Err(PortableOsError::SafetyViolation(format!(
                            "Copied image SHA-256 mismatch (src={src_hash}, dst={dst_hash})."
                        )))
                    } else {
                        fs::rename(&stage, &dst).map_err(|e| {
                            PortableOsError::StorageReadError(format!(
                                "Failed finalizing copied image: {e}"
                            ))
                        })?;
                        Ok(bytes_copied)
                    }
                }
            }
        };

        match verified_res {
            Ok(bytes_copied) => {
                added_count += 1;
                let mut outcome_msg =
                    "Copied, SHA-256 verified against source, and registered in Installed.txt (boot compatibility not pre-tested)."
                        .to_string();
                if let Some(ref xml) = active_oobe_xml {
                    if category.eq_ignore_ascii_case("Windows-Installers")
                        && file_name.to_ascii_lowercase().ends_with(".iso")
                    {
                        let unattend_dir = root.join("ventoy").join("unattend");
                        let tpl_name = crate::oobe_unattend::safe_unattend_filename(&file_name);
                        let tpl_path = unattend_dir.join(&tpl_name);
                        let vjson_path = root.join("ventoy").join("ventoy.json");
                        let iso_rel = format!("/XIVIG/{category}/{file_name}");
                        let tpl_rel = format!("/ventoy/unattend/{tpl_name}");
                        let write_oobe = (|| -> Result<(), PortableOsError> {
                            fs::create_dir_all(&unattend_dir).map_err(|e| {
                                PortableOsError::StorageReadError(format!(
                                    "Failed creating ventoy/unattend dir: {e}"
                                ))
                            })?;
                            let stage_xml = unattend_dir.join(format!("{tpl_name}.xivig-tmp"));
                            fs::write(&stage_xml, xml.as_bytes()).map_err(|e| {
                                PortableOsError::StorageReadError(format!(
                                    "Failed writing staged unattend XML: {e}"
                                ))
                            })?;
                            fs::rename(&stage_xml, &tpl_path).map_err(|e| {
                                let _ = fs::remove_file(&stage_xml);
                                PortableOsError::StorageReadError(format!(
                                    "Failed committing unattend XML: {e}"
                                ))
                            })?;
                            let existing = fs::read_to_string(&vjson_path).unwrap_or_default();
                            let merged = crate::oobe_unattend::merge_ventoy_auto_install_json(
                                &existing, &iso_rel, &tpl_rel,
                            )?;
                            let stage_json = root.join("ventoy").join("ventoy.json.xivig-tmp");
                            fs::write(&stage_json, merged.as_bytes()).map_err(|e| {
                                PortableOsError::StorageReadError(format!(
                                    "Failed writing staged ventoy.json: {e}"
                                ))
                            })?;
                            fs::rename(&stage_json, &vjson_path).map_err(|e| {
                                let _ = fs::remove_file(&stage_json);
                                PortableOsError::StorageReadError(format!(
                                    "Failed committing ventoy.json: {e}"
                                ))
                            })?;
                            Ok(())
                        })();
                        match write_oobe {
                            Ok(()) => {
                                outcome_msg.push_str(&format!(
                                    " Auto-install OOBE unattend registered ({tpl_rel})."
                                ));
                            }
                            Err(e) => {
                                outcome_msg.push_str(&format!(
                                    " WARNING: ISO copied, but OOBE auto_install config failed: {e}"
                                ));
                            }
                        }
                    }
                }
                outcomes.push(MultibootCopyOutcome {
                    file_name,
                    category,
                    ok: true,
                    skipped: false,
                    bytes_copied,
                    message: outcome_msg,
                });
            }
            Err(err) => {
                let _ = fs::remove_file(&stage);
                failed_count += 1;
                outcomes.push(MultibootCopyOutcome {
                    file_name,
                    category,
                    ok: false,
                    skipped: false,
                    bytes_copied: 0,
                    message: err.to_string(),
                });
            }
        }
    }

    let status = if dry_run {
        scan_multiboot_root(root)?
    } else {
        let cur = scan_multiboot_root(root)?;
        write_installed_txt(&xivig_dir, &cur.items)?;
        scan_multiboot_root(root)?
    };

    Ok(MultibootAddReport {
        drive_root: root.to_string_lossy().to_string(),
        dry_run,
        added_count,
        skipped_count,
        failed_count,
        outcomes,
        drive_status: status,
    })
}

/// Removes an installed multiboot image strictly inside `XIVIG/<category>/<file_name>`
/// and rewrites `Installed.txt` from the live drive state.
pub fn remove_multiboot_image_root(
    root: &Path,
    category: &str,
    file_name: &str,
) -> Result<MultibootDriveStatus, PortableOsError> {
    let valid_cat = validate_category(category)?;
    let safe_name = safe_rel_path(file_name)
        .filter(|s| !s.contains('/'))
        .ok_or_else(|| PortableOsError::SafetyViolation("Unsafe image filename.".to_string()))?;

    let xivig_dir = root.join("XIVIG");
    let target = xivig_dir.join(&valid_cat).join(&safe_name);
    if !target.is_file() {
        return Err(PortableOsError::InvalidInput(format!(
            "Image not found: XIVIG\\{valid_cat}\\{safe_name}"
        )));
    }
    fs::remove_file(&target).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to remove `{safe_name}`: {e}"))
    })?;

    let updated = scan_multiboot_root(root)?;
    write_installed_txt(&xivig_dir, &updated.items)?;
    scan_multiboot_root(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "xivig-mb-test-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn classifies_common_isos_and_blocks_unsafe_paths() {
        assert_eq!(
            match_distro_category("ubuntu-24.04-desktop.iso"),
            "Linux-ISOs"
        );
        assert_eq!(
            match_distro_category("kali-linux-2024.iso"),
            "Penetration-Testing"
        );
        assert_eq!(match_distro_category("HBCD_PE_x64.iso"), "Windows-PE");
        assert_eq!(match_distro_category("gparted-live.iso"), "System-Tools");
        assert_eq!(match_distro_category("win11_pro.iso"), "Windows-Installers");
        assert_eq!(match_distro_category("windows.vhdx"), "Windows-On-VHD");
        assert_eq!(
            match_distro_category("tails-amd64.iso"),
            "Anonymous-Browsers"
        );

        assert!(safe_rel_path("../evil.iso").is_none());
        assert!(safe_rel_path("C:\\evil.iso").is_none());
        assert!(safe_rel_path("CON.iso").is_none());
        assert_eq!(
            safe_rel_path("Linux-ISOs/ubuntu.iso").as_deref(),
            Some("Linux-ISOs/ubuntu.iso")
        );

        assert!(validate_non_system_drive_root("C:\\").is_err());
        assert!(validate_non_system_drive_root("A:").is_err());
        assert!(validate_non_system_drive_root("E:").is_ok());
    }

    #[test]
    fn init_add_scan_and_remove_round_trip_in_temp_dir() {
        let root = temp_test_dir("roundtrip");
        let src_dir = temp_test_dir("src");
        let iso_path = src_dir.join("gparted-live-1.6.iso");
        fs::write(&iso_path, b"FAKE-ISO-PAYLOAD-1234").unwrap();

        let status = init_multiboot_layout_root(&root).unwrap();
        assert!(status.has_xivig_dir);
        assert!(status.has_ventoy_json);
        assert!(root.join("ventoy/theme/XIVIG/background.png").is_file());
        assert!(root.join("ventoy/theme/XIVIG/theme.txt").is_file());
        assert!(root.join("ventoy/theme/XIVIG/icons/ubuntu.png").is_file());
        assert!(root.join("ventoy/theme/XIVIG/dock/boot.png").is_file());
        assert!(root.join("ventoy/theme/XIVIG/hwinfo/cpu.txt").is_file());
        assert!(root.join("ventoy/theme/XIVIG/fm.txt").is_file());
        let vjson_text = fs::read_to_string(root.join("ventoy/ventoy.json")).unwrap();
        assert!(vjson_text.contains("/ventoy/theme/XIVIG/theme.txt"));

        let report = add_multiboot_images_root(
            &root,
            &[MultibootAddRequest {
                source_path: iso_path.to_string_lossy().to_string(),
                category: None,
            }],
            false,
            |_| {},
        )
        .unwrap();
        assert_eq!(report.added_count, 1);
        assert_eq!(report.drive_status.installed_count, 1);
        assert_eq!(report.drive_status.items[0].category, "System-Tools");

        // Re-adding skips cleanly
        let dup = add_multiboot_images_root(
            &root,
            &[MultibootAddRequest {
                source_path: iso_path.to_string_lossy().to_string(),
                category: None,
            }],
            false,
            |_| {},
        )
        .unwrap();
        assert_eq!(dup.skipped_count, 1);

        let installed = fs::read_to_string(root.join("XIVIG").join("Installed.txt")).unwrap();
        assert!(installed.contains("System-Tools\\gparted-live-1.6.iso"));

        let after_rm =
            remove_multiboot_image_root(&root, "System-Tools", "gparted-live-1.6.iso").unwrap();
        assert_eq!(after_rm.installed_count, 0);

        // Windows ISO with OOBE options writes ventoy/unattend/<stem>.xml and merges auto_install
        let win_iso = src_dir.join("Win11_24H2_x64.iso");
        fs::write(&win_iso, b"fake-win11-iso-content").unwrap();
        let oobe = crate::oobe_unattend::WindowsOobeOptions {
            bypass_online_account: true,
            local_account_username: Some("XivigUser".to_string()),
            local_account_password: Some("TestPass!1".to_string()),
            account_is_admin: Some(true),
            allow_blank_password: false,
        };
        let win_report = add_multiboot_images_root_with_oobe(
            &root,
            &[MultibootAddRequest {
                source_path: win_iso.to_string_lossy().to_string(),
                category: Some("Windows-Installers".to_string()),
            }],
            false,
            Some(&oobe),
            |_| {},
        )
        .unwrap();
        assert_eq!(win_report.added_count, 1);
        let xml_path = root.join("ventoy/unattend/Win11_24H2_x64.xml");
        assert!(xml_path.is_file());
        let xml_text = fs::read_to_string(&xml_path).unwrap();
        assert!(xml_text.contains("<Name>XivigUser</Name>"));
        assert!(xml_text.contains("BypassNRO"));
        let vjson_after = fs::read_to_string(root.join("ventoy/ventoy.json")).unwrap();
        assert!(vjson_after.contains("/ventoy/theme/XIVIG/theme.txt"));
        assert!(vjson_after.contains("\"/XIVIG/Windows-Installers/Win11_24H2_x64.iso\""));
        assert!(vjson_after.contains("\"/ventoy/unattend/Win11_24H2_x64.xml\""));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&src_dir);
    }

    #[test]
    fn ventoy_cli_args_default_nosb_and_vtoyefi_detection_rejects_single_partition() {
        let install_args = build_ventoy_cli_args(6, "EXFAT", false, false).unwrap();
        assert_eq!(
            install_args,
            vec!["VTOYCLI", "/I", "/PhyDrive:6", "/NOUSBCheck", "/NOSB"]
        );

        let ntfs_sb = build_ventoy_cli_args(6, "NTFS", true, false).unwrap();
        assert_eq!(
            ntfs_sb,
            vec!["VTOYCLI", "/I", "/PhyDrive:6", "/NOUSBCheck", "/FS:NTFS"]
        );

        let update_args = build_ventoy_cli_args(6, "NTFS", false, true).unwrap();
        assert_eq!(
            update_args,
            vec!["VTOYCLI", "/U", "/PhyDrive:6", "/NOUSBCheck", "/NOSB"]
        );
        assert!(build_ventoy_cli_args(6, "EXT4", false, false).is_err());

        let mut disk = portableos_storage::SimulatedStorageBackend::default_fixtures()[3].clone();
        assert!(!has_vtoy_efi_partition(&disk));

        disk.partitions.push(portableos_models::PartitionInfo {
            id: "vtoyefi".to_string(),
            index: Some(2),
            label: "VTOYEFI".to_string(),
            filesystem: portableos_models::FilesystemType::Fat32,
            role: portableos_models::PartitionRole::Efi,
            offset_bytes: 0,
            size_bytes: 32 * 1024 * 1024,
            used_bytes: 16 * 1024 * 1024,
            drive_letter: None,
            partition_guid: None,
            is_boot: false,
            is_system: false,
        });
        assert!(has_vtoy_efi_partition(&disk));

        // Also recognize Xivig-renamed 32 MiB EFI boot partition (`EFI_XIVIG`, FAT).
        let mut renamed =
            portableos_storage::SimulatedStorageBackend::default_fixtures()[3].clone();
        renamed.partitions.push(portableos_models::PartitionInfo {
            id: "efi-xivig".to_string(),
            index: Some(2),
            label: XIVIG_EFI_VOLUME_LABEL.to_string(),
            filesystem: portableos_models::FilesystemType::Fat,
            role: portableos_models::PartitionRole::Data,
            offset_bytes: 0,
            size_bytes: 32 * 1024 * 1024,
            used_bytes: 24 * 1024 * 1024,
            drive_letter: Some("J:".to_string()),
            partition_guid: None,
            is_boot: false,
            is_system: false,
        });
        assert!(has_vtoy_efi_partition(&renamed));

        // Also match Windows DiskInfo where VTOYEFI has no drive letter (label empty, fs=Unallocated).
        let mut letterless =
            portableos_storage::SimulatedStorageBackend::default_fixtures()[3].clone();
        letterless
            .partitions
            .push(portableos_models::PartitionInfo {
                id: "vtoyefi-raw".to_string(),
                index: Some(2),
                label: String::new(),
                filesystem: portableos_models::FilesystemType::Unallocated,
                role: portableos_models::PartitionRole::Data,
                offset_bytes: 0,
                size_bytes: 32 * 1024 * 1024,
                used_bytes: 0,
                drive_letter: None,
                partition_guid: None,
                is_boot: false,
                is_system: false,
            });
        assert!(has_vtoy_efi_partition(&letterless));
    }

    #[test]
    fn enforces_ventoy_sha256_pin_and_drive_root_binding() {
        assert!(verify_ventoy_exe_pin(PINNED_VENTOY_EXE_SHA256, None).is_ok());
        assert!(verify_ventoy_exe_pin(
            "0000000000000000000000000000000000000000000000000000000000000000",
            None
        )
        .is_err());
        let custom = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(verify_ventoy_exe_pin(custom, Some(custom)).is_ok());

        let disk = portableos_storage::SimulatedStorageBackend::default_fixtures()[3].clone();
        assert!(verify_drive_root_belongs_to_disk(&disk, Path::new(r"F:\")).is_ok());
        assert!(verify_drive_root_belongs_to_disk(&disk, Path::new(r"C:\")).is_err());
    }

    #[test]
    fn protects_non_c_windows_volume_and_merges_ventoy_json() {
        let disks = portableos_storage::SimulatedStorageBackend::default_fixtures();
        // Simulated Disk 0 has OS on C:, Disk 2 has data on E:.
        assert!(validate_non_system_drive_root_against_disks(r"C:\", &disks, None).is_err());
        assert!(validate_non_system_drive_root_against_disks(
            r"E:\",
            &disks,
            Some(Path::new(r"E:\Xivig\xivig-os-studio-desktop.exe"))
        )
        .is_err());
        assert!(validate_non_system_drive_root_against_disks(
            r"E:\",
            &disks,
            Some(Path::new(
                r"C:\Program Files\Xivig\xivig-os-studio-desktop.exe"
            ))
        )
        .is_ok());
        // Unmapped letter fails closed when disk list is present.
        assert!(validate_non_system_drive_root_against_disks(r"Z:\", &disks, None).is_err());

        // ventoy.json validation & non-destructive merge.
        assert!(merge_xivig_ventoy_json("{not valid json").is_err());
        let merged = merge_xivig_ventoy_json(
            r#"{"control":[{"VTOY_MENU_TIMEOUT":"10"},{"VTOY_DEFAULT_SEARCH_ROOT":"/OLD"}],"theme":{"custom":true},"persistence":[{"a":"b"}]}"#,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["theme"]["custom"], true);
        assert_eq!(v["persistence"].as_array().unwrap().len(), 1);
        let ctrl = v["control"].as_array().unwrap();
        assert!(ctrl
            .iter()
            .any(|x| x["VTOY_DEFAULT_SEARCH_ROOT"] == "/XIVIG"));
        assert!(ctrl.iter().any(|x| x["VTOY_DEFAULT_MENU_MODE"] == "1"));
        assert!(ctrl.iter().any(|x| x["VTOY_MENU_TIMEOUT"] == "10"));

        // Legacy YUMI theme path MUST auto-migrate to XIVIG theme!
        let migrated = merge_xivig_ventoy_json(
            r##"{"control":[],"theme":{"file":"/ventoy/theme/YUMI/theme.txt","ventoy_color":"#000"}}"##,
        )
        .unwrap();
        let mv: serde_json::Value = serde_json::from_str(&migrated).unwrap();
        assert_eq!(mv["theme"]["file"], "/ventoy/theme/XIVIG/theme.txt");
        assert_eq!(
            mv["theme"]["gfxmode"],
            "1920x1080,1600x900,1366x768,1280x720,1024x768"
        );
        assert_eq!(mv["theme"]["display_mode"], "GUI");
        assert_eq!(mv["theme"]["ventoy_color"], "#38bdf8");
    }

    #[test]
    fn rejects_tampered_or_missing_ventoy_support_asset() {
        let dir = std::env::temp_dir().join(format!(
            "xivig-vtoy-manifest-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Missing assets MUST fail closed.
        assert!(verify_ventoy_package_manifest(&dir).is_err());

        // Populate every pinned path with dummy bytes -> tampered asset MUST fail closed.
        for (rel, _) in PINNED_VENTOY_1_1_19_MANIFEST {
            let p = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&p, b"tampered-asset").unwrap();
        }
        let err = verify_ventoy_package_manifest(&dir).unwrap_err();
        assert!(err.to_string().contains("SHA-256 integrity check"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn genuine_pinned_ventoy_1_1_19_stages_and_verifies_when_present() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ventoy_src = manifest_dir.join("../../../resources/ventoy");
        if !ventoy_src.join("Ventoy2Disk.exe").is_file() {
            // Absent on clean CI clones (resources/ventoy is gitignored); skip cleanly.
            return;
        }
        let stage = std::env::temp_dir().join(format!(
            "xivig-vtoy-genuine-stage-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(&stage).unwrap();
        for (rel, _) in PINNED_VENTOY_1_1_19_MANIFEST {
            let src_file = ventoy_src.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            let dst_file = stage.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Some(parent) = dst_file.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::copy(&src_file, &dst_file)
                .unwrap_or_else(|e| panic!("failed staging genuine Ventoy asset `{rel}`: {e}"));
        }
        verify_ventoy_package_manifest(&stage)
            .expect("genuine pinned Ventoy 1.1.19 staged allowlist must verify cleanly");
        let _ = fs::remove_dir_all(&stage);
    }

    #[test]
    fn validates_xivig_volume_label_args_and_blocks_system_drives() {
        assert_eq!(
            build_volume_label_args(Path::new(r"F:\"), XIVIG_DATA_VOLUME_LABEL).unwrap(),
            vec!["F:".to_string(), "XIVIG".to_string()]
        );
        assert_eq!(
            build_volume_label_args(Path::new("e:"), "XIVIG").unwrap(),
            vec!["E:".to_string(), "XIVIG".to_string()]
        );
        assert!(build_volume_label_args(Path::new(r"C:\"), "XIVIG").is_err());
        assert!(build_volume_label_args(Path::new(r"A:\"), "XIVIG").is_err());
        assert!(build_volume_label_args(Path::new(r"B:\"), "XIVIG").is_err());
        assert!(build_volume_label_args(Path::new(r"F:\"), "TOO_LONG_LABEL_12").is_err());
        assert!(build_volume_label_args(Path::new(r"F:\"), "BAD;INJECT").is_err());
        assert!(build_volume_label_args(Path::new(r"F:\"), "").is_err());

        assert_eq!(
            parse_vol_label_output(
                " Volume in drive F is XIVIG\r\n Volume Serial Number is 1234-5678"
            ),
            Some("XIVIG".to_string())
        );
        assert_eq!(
            parse_vol_label_output(" Volume in drive F has no label.\r\n"),
            None
        );
    }
}
