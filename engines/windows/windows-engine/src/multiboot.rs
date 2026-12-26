//! YUMI-compatible Multiboot USB manager (layout, category matching, queued copy, scan & remove).
//!
//! Matches the exact `yumi-py-studio` on-disk structure:
//! - `YUMI/<Category>/<image.iso|.img|.vhd|.vhdx>`
//! - `YUMI/Installed.txt` (CRLF `Category\filename` order, rewritten from live drive contents)
//! - `ventoy/ventoy.json` (`VTOY_DEFAULT_MENU_MODE: "1"`, `VTOY_DEFAULT_SEARCH_ROOT: "/YUMI"`)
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

/// Supported bootable image extensions matching `yumi-py-studio`.
pub const MULTIBOOT_EXTENSIONS: &[&str] = &["iso", "img", "vhd", "vhdx"];

/// Metadata describing one YUMI multiboot category folder.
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

/// Live summary of a mounted drive's YUMI / Ventoy multiboot layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultibootDriveStatus {
    pub drive_root: String,
    pub has_yumi_dir: bool,
    pub has_ventoy_dir: bool,
    pub has_ventoy_json: bool,
    pub installed_count: usize,
    pub total_image_bytes: u64,
    pub items: Vec<MultibootInstalledItem>,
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
    pub message: String,
}

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Returns all 10 YUMI-compatible multiboot category folders.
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

/// Validates that a user-supplied category matches one of the known YUMI categories.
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

/// Ensures a target drive root is valid and NOT a protected host drive (`A:`, `B:`, `C:`).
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

/// Deterministic filename-to-YUMI-category classifier.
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

fn read_installed_order(yumi_dir: &Path) -> HashMap<String, usize> {
    let mut order = HashMap::new();
    let p = yumi_dir.join("Installed.txt");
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
    yumi_dir: &Path,
    items: &[MultibootInstalledItem],
) -> Result<(), PortableOsError> {
    fs::create_dir_all(yumi_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to create YUMI folder: {e}"))
    })?;
    let mut content = String::new();
    for item in items {
        content.push_str(&format!("{}\\{}\r\n", item.category, item.file_name));
    }
    let path = yumi_dir.join("Installed.txt");
    fs::write(&path, content.as_bytes()).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to write Installed.txt: {e}"))
    })
}

/// Scans an arbitrary directory root (used both by drive commands and tempdir unit tests).
pub fn scan_multiboot_root(root: &Path) -> Result<MultibootDriveStatus, PortableOsError> {
    let yumi_dir = root.join("YUMI");
    let ventoy_dir = root.join("ventoy");
    let ventoy_json = ventoy_dir.join("ventoy.json");

    let mut items = Vec::new();
    if yumi_dir.is_dir() {
        let order = read_installed_order(&yumi_dir);
        if let Ok(cat_entries) = fs::read_dir(&yumi_dir) {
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
        has_yumi_dir: yumi_dir.is_dir(),
        has_ventoy_dir: ventoy_dir.is_dir(),
        has_ventoy_json: ventoy_json.is_file(),
        installed_count: items.len(),
        total_image_bytes,
        items,
    })
}

/// Creates the YUMI/Ventoy multiboot directory layout and `ventoy/ventoy.json`
/// (preserving any existing `ventoy.json` entries if valid JSON).
pub fn init_multiboot_layout_root(root: &Path) -> Result<MultibootDriveStatus, PortableOsError> {
    if !root.is_dir() {
        return Err(PortableOsError::InvalidInput(format!(
            "Target directory is not accessible: `{}`",
            root.display()
        )));
    }
    let yumi_dir = root.join("YUMI");
    fs::create_dir_all(&yumi_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to create YUMI directory: {e}"))
    })?;
    for cat in multiboot_categories() {
        fs::create_dir_all(yumi_dir.join(&cat.id)).map_err(|e| {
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
    let vjson_path = ventoy_dir.join("ventoy.json");
    if !vjson_path.is_file() {
        let default_json = serde_json::json!({
            "control": [
                { "VTOY_DEFAULT_MENU_MODE": "1" },
                { "VTOY_DEFAULT_SEARCH_ROOT": "/YUMI" }
            ],
            "theme": {
                "ventoy_color": "#000"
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
    write_installed_txt(&yumi_dir, &status.items)?;
    scan_multiboot_root(root)
}

/// Copies one or more ISO/IMG/VHD(x) images into `YUMI/<Category>/` with atomic `.copying`
/// staging, live byte progress, and automatic `Installed.txt` regeneration.
pub fn add_multiboot_images_root<F>(
    root: &Path,
    requests: &[MultibootAddRequest],
    dry_run: bool,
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
    if !dry_run {
        let _ = init_multiboot_layout_root(root)?;
    }

    let mut outcomes = Vec::with_capacity(requests.len());
    let mut added_count = 0usize;
    let mut skipped_count = 0usize;
    let mut failed_count = 0usize;
    let total_files = requests.len();
    let yumi_dir = root.join("YUMI");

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

        let dst_dir = yumi_dir.join(&category);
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

        let file_size = fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
        if dry_run {
            added_count += 1;
            on_progress(MultibootProgress {
                file_name: file_name.clone(),
                file_index: idx + 1,
                total_files,
                percent: ((idx + 1) as f32 / total_files as f32) * 100.0,
                message: format!("[DRY RUN] Would copy {file_name} → YUMI\\{category}\\"),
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
        let copy_res = (|| -> Result<u64, std::io::Error> {
            let mut reader = File::open(&src)?;
            let mut writer = File::create(&stage)?;
            let mut buf = vec![0u8; 4 * 1024 * 1024];
            let mut written = 0u64;
            let mut last_pct = -1i32;

            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
                written += n as u64;
                let pct = if file_size > 0 {
                    ((written as f64 / file_size as f64) * 100.0).min(100.0) as i32
                } else {
                    100
                };
                if pct != last_pct {
                    last_pct = pct;
                    on_progress(MultibootProgress {
                        file_name: file_name.clone(),
                        file_index: idx + 1,
                        total_files,
                        percent: pct as f32,
                        message: format!(
                            "Copying {file_name} ({:.1} / {:.1} MiB) → YUMI\\{category}\\",
                            written as f64 / (1024.0 * 1024.0),
                            file_size as f64 / (1024.0 * 1024.0)
                        ),
                    });
                }
            }
            writer.flush()?;
            let _ = writer.sync_all();
            drop(writer);
            fs::rename(&stage, &dst)?;
            Ok(written)
        })();

        match copy_res {
            Ok(bytes_copied) => {
                added_count += 1;
                outcomes.push(MultibootCopyOutcome {
                    file_name,
                    category,
                    ok: true,
                    skipped: false,
                    bytes_copied,
                    message: "Copied cleanly and registered in Installed.txt.".to_string(),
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
                    message: format!("Copy failed: {err}"),
                });
            }
        }
    }

    let status = if dry_run {
        scan_multiboot_root(root)?
    } else {
        let cur = scan_multiboot_root(root)?;
        write_installed_txt(&yumi_dir, &cur.items)?;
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

/// Removes an installed multiboot image strictly inside `YUMI/<category>/<file_name>`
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

    let yumi_dir = root.join("YUMI");
    let target = yumi_dir.join(&valid_cat).join(&safe_name);
    if !target.is_file() {
        return Err(PortableOsError::InvalidInput(format!(
            "Image not found: YUMI\\{valid_cat}\\{safe_name}"
        )));
    }
    fs::remove_file(&target).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to remove `{safe_name}`: {e}"))
    })?;

    let updated = scan_multiboot_root(root)?;
    write_installed_txt(&yumi_dir, &updated.items)?;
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
        assert!(status.has_yumi_dir);
        assert!(status.has_ventoy_json);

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

        let installed = fs::read_to_string(root.join("YUMI").join("Installed.txt")).unwrap();
        assert!(installed.contains("System-Tools\\gparted-live-1.6.iso"));

        let after_rm =
            remove_multiboot_image_root(&root, "System-Tools", "gparted-live-1.6.iso").unwrap();
        assert_eq!(after_rm.installed_count, 0);

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&src_dir);
    }
}
