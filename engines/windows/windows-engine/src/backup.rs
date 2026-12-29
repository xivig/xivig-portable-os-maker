//! XIVIG fast file Backup & Restore engine (`xivig-file-backup-v1`).
//!
//! Uses Windows' built-in `tar.exe` (`bsdtar`) to create and extract `.zip` archives
//! containing `__xivig_backup_manifest__.json` with per-file SHA-256 hashes — zero extra
//! Rust crates and zero `unsafe` code.
//!
//! Safety guarantees:
//! - Hard-blocks system drive roots (`A:\`, `B:\`, `C:\`) on restore.
//! - Validates EVERY archive entry via `safe_rel_path()` before extraction (zip-slip safe).
//! - Stages backup archives to `<dest>.part` and atomically renames on completion.
//! - Optional post-backup & post-restore SHA-256 verification against the manifest.

use crate::multiboot::safe_rel_path;
use portableos_core::sha256_file_hex;
use portableos_errors::PortableOsError;
use portableos_security::{is_reparse_or_symlink, validate_contained_destination};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_BACKUP_NONCE: AtomicU64 = AtomicU64::new(1);

fn unique_backup_nonce() -> String {
    let seq = NEXT_BACKUP_NONCE.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}-{seq}", std::process::id())
}

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Manifest filename stored inside XIVIG backup `.zip` archives.
pub const BACKUP_MANIFEST_NAME: &str = "__xivig_backup_manifest__.json";

/// Manifest format identifier for XIVIG fast file backups.
pub const BACKUP_FORMAT_V1: &str = "xivig-file-backup-v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFileEntry {
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format: String,
    pub label: String,
    pub fs: String,
    pub has_ventoy: bool,
    pub has_xivig: bool,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: BTreeMap<String, BackupFileEntry>,
}

/// Summary returned when inspecting a `.zip` backup archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupArchiveSummary {
    pub archive_path: String,
    pub format: String,
    pub label: String,
    pub fs: String,
    pub has_ventoy: bool,
    pub has_xivig: bool,
    pub file_count: usize,
    pub total_bytes: u64,
    pub archive_size_bytes: u64,
    pub manifest_entries: usize,
}

/// Maximum number of mismatched or conflicting paths retained in memory/reports.
pub const MAX_REPORTED_MISMATCHES: usize = 50;

/// Structured verification outcome so backups never report a misleading boolean status.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum BackupVerification {
    #[default]
    NotRequested,
    Pending,
    Verified {
        files_checked: u64,
        bytes_checked: u64,
    },
    Failed {
        mismatched_paths: Vec<String>,
        total_mismatches: usize,
    },
}

/// Summary of destination files that would be overwritten by restoring an archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreConflictReport {
    pub archive_path: String,
    pub target_root: String,
    pub total_archive_files: usize,
    pub conflicting_count: usize,
    pub conflicting_paths: Vec<String>,
    pub truncated: bool,
}

/// Result returned after creating a fast file backup `.zip`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupCreateReport {
    pub archive_path: String,
    pub dry_run: bool,
    pub file_count: usize,
    pub total_bytes: u64,
    pub archive_size_bytes: u64,
    pub verified: bool,
    #[serde(default)]
    pub verification: BackupVerification,
    pub has_ventoy: bool,
    pub has_xivig: bool,
    pub summary: String,
}

/// Explicit verification outcome for backup restore (never claims verified with zero hashes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreVerificationStatus {
    Verified,
    #[default]
    NotRequested,
    NotVerifiable,
    Failed,
}

/// Result returned after restoring a `.zip` backup onto a target drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRestoreReport {
    pub archive_path: String,
    pub target_root: String,
    pub dry_run: bool,
    pub restored_files: usize,
    pub verified_files: usize,
    #[serde(default)]
    pub verification_status: RestoreVerificationStatus,
    pub mismatched_files: Vec<String>,
    pub total_bytes: u64,
    pub summary: String,
}

/// Live progress update emitted during backup creation, restore, or fast cloning.
#[derive(Debug, Clone, PartialEq)]
pub struct BackupProgress {
    pub stage: String,
    pub percent: f32,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub speed_mbps: Option<f32>,
    pub eta_seconds: Option<u64>,
    pub message: String,
}

impl BackupProgress {
    fn basic(stage: &str, percent: f32, message: String) -> Self {
        Self {
            stage: stage.to_string(),
            percent,
            bytes_done: 0,
            total_bytes: 0,
            speed_mbps: None,
            eta_seconds: None,
            message,
        }
    }
}

fn calc_speed_eta(
    bytes_done: u64,
    total_bytes: u64,
    elapsed_secs: f64,
) -> (Option<f32>, Option<u64>) {
    if elapsed_secs < 0.05 || bytes_done == 0 {
        return (None, None);
    }
    let bps = bytes_done as f64 / elapsed_secs;
    let mbps = (bps / (1024.0 * 1024.0)) as f32;
    let eta = if total_bytes > bytes_done {
        Some(((total_bytes - bytes_done) as f64 / bps).ceil() as u64)
    } else {
        Some(0)
    };
    (Some(mbps), eta)
}

fn format_rate_suffix(speed_mbps: Option<f32>, eta_seconds: Option<u64>) -> String {
    match (speed_mbps, eta_seconds) {
        (Some(s), Some(e)) if e > 0 => {
            let eta_txt = if e < 60 {
                format!("{e}s")
            } else {
                format!("{}m {:02}s", e / 60, e % 60)
            };
            format!(" · {s:.1} MB/s · ETA {eta_txt}")
        }
        (Some(s), _) => format!(" · {s:.1} MB/s"),
        _ => String::new(),
    }
}

fn bsdtar_exe() -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let p = PathBuf::from(root).join("System32").join("tar.exe");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("tar")
}

fn compute_sha256_hex(path: &Path) -> Result<String, PortableOsError> {
    sha256_file_hex(path)
}

fn should_skip_root_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "system volume information" | "$recycle.bin" | "$winreagent"
    )
}

/// Safety limits guarding archive inspection & extraction against zip bombs.
pub const MAX_BACKUP_ENTRIES: usize = 50_000;
pub const MAX_SINGLE_FILE_BYTES: u64 = 64 * 1024 * 1024 * 1024;
pub const MAX_TOTAL_EXPANDED_BYTES: u64 = 256 * 1024 * 1024 * 1024;
pub const MAX_COMPRESSION_RATIO: u64 = 200;

fn collect_tree_recursive(
    base: &Path,
    cur: &Path,
    out: &mut Vec<(String, u64)>,
) -> Result<(), PortableOsError> {
    let entries = fs::read_dir(cur).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to read `{}`: {e}", cur.display()))
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed reading directory entry in `{}`: {e}",
                cur.display()
            ))
        })?;
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            return Err(PortableOsError::StorageReadError(format!(
                "Encountered non-UTF8 filename in `{}` — refusing incomplete backup.",
                cur.display()
            )));
        };
        if cur == base && should_skip_root_dir(name) {
            continue;
        }
        if name == BACKUP_MANIFEST_NAME || name.ends_with(".copying") || name.ends_with(".part") {
            continue;
        }
        // P0 Finding 2: Use symlink_metadata and hard-reject symlinks, junctions & reparse points.
        let meta = fs::symlink_metadata(&p).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed inspecting metadata for `{}`: {e}",
                p.display()
            ))
        })?;
        if is_reparse_or_symlink(&meta) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Refusing to traverse symlink/junction/reparse point during backup: `{}`",
                p.display()
            )));
        }
        if meta.is_dir() {
            collect_tree_recursive(base, &p, out)?;
        } else if meta.is_file() {
            let rel = p.strip_prefix(base).map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Failed computing relative path for `{}`: {e}",
                    p.display()
                ))
            })?;
            let rel_posix = rel.to_string_lossy().replace('\\', "/");
            let safe = safe_rel_path(&rel_posix).ok_or_else(|| {
                PortableOsError::SafetyViolation(format!(
                    "Refusing unsafe filename during backup scan: `{rel_posix}`"
                ))
            })?;
            out.push((safe, meta.len()));
        } else {
            return Err(PortableOsError::SafetyViolation(format!(
                "Refusing special non-regular filesystem entry during backup: `{}`",
                p.display()
            )));
        }
    }
    Ok(())
}

/// Collects all safe, readable regular files relative to `src_root`, rejecting reparse points
/// and failing loudly on any directory/metadata error.
pub fn collect_backup_tree(src_root: &Path) -> Result<(u64, Vec<(String, u64)>), PortableOsError> {
    let root_meta = fs::symlink_metadata(src_root).map_err(|e| {
        PortableOsError::InvalidInput(format!(
            "Source directory is not accessible: `{}` ({e})",
            src_root.display()
        ))
    })?;
    if is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
        return Err(PortableOsError::SafetyViolation(format!(
            "Source root must be a real directory (not a symlink/reparse point): `{}`",
            src_root.display()
        )));
    }
    let mut files = Vec::new();
    collect_tree_recursive(src_root, src_root, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let total = files.iter().map(|(_, sz)| *sz).sum();
    Ok((total, files))
}

fn run_tar(args: &[String]) -> Result<Vec<u8>, PortableOsError> {
    let mut cmd = Command::new(bsdtar_exe());
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to execute `tar.exe`: {e}"))
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(PortableOsError::StorageReadError(format!(
            "`tar.exe` failed (exit {}): {}",
            out.status.code().unwrap_or(-1),
            stderr.trim()
        )));
    }
    Ok(out.stdout)
}

/// Parses one `bsdtar -tvf` line into `(mode_char, size_bytes, entry_name)`.
/// Format: `<mode> <links> <uid> <gid> <size> <mon> <day> <time/year> <name...>`
fn parse_bsdtar_verbose_line(line: &str) -> Result<(char, u64, String), PortableOsError> {
    let mut rest = line.trim_start();
    let mut cols = Vec::with_capacity(8);
    for _ in 0..8 {
        let Some(pos) = rest.find(char::is_whitespace) else {
            return Err(PortableOsError::SafetyViolation(format!(
                "Unrecognized archive listing line rejected: `{line}`"
            )));
        };
        cols.push(&rest[..pos]);
        rest = rest[pos..].trim_start();
    }
    let mode_char = cols[0].chars().next().unwrap_or('?');
    let size = cols[4].parse::<u64>().map_err(|_| {
        PortableOsError::SafetyViolation(format!(
            "Invalid archive member size in listing: `{line}`"
        ))
    })?;
    Ok((mode_char, size, rest.trim_end().to_string()))
}

/// Inspects a `.zip` backup archive for Xivig OS Studio.
/// Enforces entry-type allowlist (regular files & directories ONLY — rejects symlinks,
/// hard links, device nodes, FIFOs), zip-bomb limits, duplicate detection, path-traversal
/// checks, and strict manifest ↔ archive member consistency.
pub fn inspect_zip_backup(
    zip_path: &Path,
) -> Result<(BackupArchiveSummary, Option<BackupManifest>), PortableOsError> {
    use std::collections::HashSet;
    if !zip_path.is_file() {
        return Err(PortableOsError::InvalidInput(format!(
            "Backup archive not found: `{}`",
            zip_path.display()
        )));
    }
    let zip_str = zip_path.to_string_lossy().to_string();
    let archive_size_bytes = fs::metadata(zip_path)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed inspecting archive metadata `{}`: {e}",
                zip_path.display()
            ))
        })?
        .len();
    // P0 Finding 3: Use `-tvf` so EVERY entry's POSIX type byte & size are validated!
    let list_bytes = run_tar(&["-tvf".to_string(), zip_str.clone()])?;
    let list_text = String::from_utf8_lossy(&list_bytes);

    let mut has_manifest = false;
    let mut entry_count = 0usize;
    let mut total_expanded = 0u64;
    let mut has_ventoy = false;
    let mut has_xivig = false;
    let mut seen_paths = HashSet::<String>::new();
    let mut member_sizes = BTreeMap::<String, u64>::new();

    for raw_line in list_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        entry_count += 1;
        if entry_count > MAX_BACKUP_ENTRIES {
            return Err(PortableOsError::SafetyViolation(format!(
                "Archive exceeds maximum allowed entry count ({MAX_BACKUP_ENTRIES})."
            )));
        }
        let (mode_char, size, name) = parse_bsdtar_verbose_line(line)?;
        if !matches!(mode_char, '-' | 'd') || name.contains(" -> ") || name.contains(" link to ") {
            return Err(PortableOsError::SafetyViolation(format!(
                "Unsafe archive entry type (`{mode_char}`) rejected: `{name}`"
            )));
        }
        if size > MAX_SINGLE_FILE_BYTES {
            return Err(PortableOsError::SafetyViolation(format!(
                "Archive entry `{name}` exceeds max single-file limit ({MAX_SINGLE_FILE_BYTES} bytes)."
            )));
        }
        if mode_char == 'd' || name.ends_with('/') {
            continue;
        }
        let clean = name.strip_prefix("./").unwrap_or(&name);
        if clean == BACKUP_MANIFEST_NAME {
            has_manifest = true;
            continue;
        }
        let Some(safe) = safe_rel_path(clean) else {
            return Err(PortableOsError::SafetyViolation(format!(
                "Unsafe entry path rejected inside backup archive: `{name}`"
            )));
        };
        let lower = safe.to_ascii_lowercase();
        if !seen_paths.insert(lower.clone()) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Duplicate normalized archive entry rejected: `{safe}`"
            )));
        }
        total_expanded = total_expanded.saturating_add(size);
        if total_expanded > MAX_TOTAL_EXPANDED_BYTES {
            return Err(PortableOsError::SafetyViolation(format!(
                "Archive exceeds maximum total expanded size ({MAX_TOTAL_EXPANDED_BYTES} bytes)."
            )));
        }
        if lower.starts_with("ventoy/") {
            has_ventoy = true;
        }
        if lower.starts_with("xivig/") {
            has_xivig = true;
        }
        member_sizes.insert(safe, size);
    }

    if archive_size_bytes > 0
        && total_expanded > 16 * 1024 * 1024
        && (total_expanded / archive_size_bytes) > MAX_COMPRESSION_RATIO
    {
        return Err(PortableOsError::SafetyViolation(format!(
            "Archive compression ratio exceeds safety limit ({MAX_COMPRESSION_RATIO}:1 — possible zip bomb)."
        )));
    }

    let manifest = if has_manifest {
        let raw_manifest = run_tar(&[
            "-xOf".to_string(),
            zip_str.clone(),
            BACKUP_MANIFEST_NAME.to_string(),
        ])?;
        let parsed: BackupManifest = serde_json::from_slice(&raw_manifest).map_err(|e| {
            PortableOsError::SafetyViolation(format!("Corrupt backup manifest JSON: {e}"))
        })?;
        if parsed.format != BACKUP_FORMAT_V1 {
            return Err(PortableOsError::SafetyViolation(format!(
                "Unsupported backup manifest format `{}` (expected `{BACKUP_FORMAT_V1}`).",
                parsed.format
            )));
        }
        // Strict manifest ↔ archive member consistency check.
        if parsed.files.len() != member_sizes.len() {
            return Err(PortableOsError::SafetyViolation(format!(
                "Archive member count ({}) does not match manifest entries ({}).",
                member_sizes.len(),
                parsed.files.len()
            )));
        }
        for (rel, entry) in &parsed.files {
            let Some(&actual_sz) = member_sizes.get(rel) else {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Archive is missing file listed in manifest: `{rel}`"
                )));
            };
            if actual_sz != entry.size {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Archive size mismatch for `{rel}` (archive={actual_sz}, manifest={}).",
                    entry.size
                )));
            }
        }
        Some(parsed)
    } else {
        None
    };

    let summary = if let Some(ref m) = manifest {
        BackupArchiveSummary {
            archive_path: zip_str,
            format: m.format.clone(),
            label: m.label.clone(),
            fs: m.fs.clone(),
            has_ventoy: m.has_ventoy,
            has_xivig: m.has_xivig,
            file_count: m.file_count,
            total_bytes: m.total_bytes,
            archive_size_bytes,
            manifest_entries: m.files.len(),
        }
    } else {
        BackupArchiveSummary {
            archive_path: zip_str,
            format: "plain-zip".to_string(),
            label: "USB".to_string(),
            fs: "EXFAT".to_string(),
            has_ventoy,
            has_xivig,
            file_count: member_sizes.len(),
            total_bytes: total_expanded,
            archive_size_bytes,
            manifest_entries: 0,
        }
    };

    Ok((summary, manifest))
}

/// Creates a XIVIG `.zip` fast file backup with `__xivig_backup_manifest__.json`
/// and optional per-file SHA-256 checksums. Stages output to `<dest>.part` before renaming.
#[allow(clippy::too_many_arguments)]
pub fn create_drive_backup_root<F>(
    src_root: &Path,
    dest_zip: &Path,
    label: &str,
    fs_name: &str,
    verify: bool,
    dry_run: bool,
    mut on_progress: F,
) -> Result<BackupCreateReport, PortableOsError>
where
    F: FnMut(BackupProgress),
{
    let dest_str = dest_zip.to_string_lossy();
    if !dest_str.to_ascii_lowercase().ends_with(".zip") {
        return Err(PortableOsError::InvalidInput(
            "Backup destination must end with `.zip`.".to_string(),
        ));
    }

    on_progress(BackupProgress::basic(
        "scan",
        5.0,
        format!("Scanning files on `{}`…", src_root.display()),
    ));
    let (total_bytes, files) = collect_backup_tree(src_root)?;
    let has_ventoy = src_root.join("ventoy").is_dir();
    let has_xivig = src_root.join("XIVIG").is_dir();

    if dry_run {
        on_progress(BackupProgress::basic(
            "complete",
            100.0,
            format!(
                "[DRY RUN] Would archive {} file(s) ({:.2} MiB) to `{}`.",
                files.len(),
                total_bytes as f64 / (1024.0 * 1024.0),
                dest_zip.display()
            ),
        ));
        return Ok(BackupCreateReport {
            archive_path: dest_str.to_string(),
            dry_run: true,
            file_count: files.len(),
            total_bytes,
            archive_size_bytes: 0,
            verified: false,
            verification: if verify {
                BackupVerification::Pending
            } else {
                BackupVerification::NotRequested
            },
            has_ventoy,
            has_xivig,
            summary: format!(
                "Dry-run OK: {} file(s), {:.2} MiB used data ready to back up.",
                files.len(),
                total_bytes as f64 / (1024.0 * 1024.0)
            ),
        });
    }

    if let Some(parent) = dest_zip.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!("Failed to create destination folder: {e}"))
        })?;
    }

    // Build manifest (with SHA-256 per file when verify=true) with live read speed.
    let mut manifest_files = BTreeMap::new();
    let hash_started = std::time::Instant::now();
    let mut hashed_bytes = 0u64;
    for (idx, (rel, sz)) in files.iter().enumerate() {
        let sha256 = if verify {
            let full = src_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            let (speed_mbps, eta_seconds) = calc_speed_eta(
                hashed_bytes,
                total_bytes,
                hash_started.elapsed().as_secs_f64(),
            );
            on_progress(BackupProgress {
                stage: "hash".to_string(),
                percent: 10.0 + ((idx + 1) as f32 / files.len().max(1) as f32) * 35.0,
                bytes_done: hashed_bytes,
                total_bytes,
                speed_mbps,
                eta_seconds,
                message: format!(
                    "Hashing ({}/{}) {rel}{}",
                    idx + 1,
                    files.len(),
                    format_rate_suffix(speed_mbps, eta_seconds)
                ),
            });
            let digest = compute_sha256_hex(&full)?;
            hashed_bytes += *sz;
            digest
        } else {
            String::new()
        };
        manifest_files.insert(rel.clone(), BackupFileEntry { size: *sz, sha256 });
    }

    let manifest = BackupManifest {
        format: BACKUP_FORMAT_V1.to_string(),
        label: if label.trim().is_empty() {
            "USB".to_string()
        } else {
            label.trim().to_string()
        },
        fs: if fs_name.trim().is_empty() {
            "EXFAT".to_string()
        } else {
            fs_name.trim().to_ascii_uppercase()
        },
        has_ventoy,
        has_xivig,
        file_count: files.len(),
        total_bytes,
        files: manifest_files,
    };

    let manifest_json = serde_json::to_string_pretty(&manifest).map_err(|e| {
        PortableOsError::ParseError(format!("Failed encoding backup manifest: {e}"))
    })?;

    // Write manifest and a bsdtar `-T` list file using embedded `-C` lines so
    // archives work for unlimited file counts and filenames with spaces without
    // hitting bsdtar 3.8.9's `-C ... -T ...` ordering bug on Windows.
    let tmp_dir = std::env::temp_dir().join(format!("xivig-bk-{}", unique_backup_nonce()));
    fs::create_dir_all(&tmp_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed to create temp dir: {e}"))
    })?;
    let manifest_path = tmp_dir.join(BACKUP_MANIFEST_NAME);
    fs::write(&manifest_path, manifest_json.as_bytes()).map_err(|e| {
        let _ = fs::remove_dir_all(&tmp_dir);
        PortableOsError::StorageReadError(format!("Failed to write temp manifest: {e}"))
    })?;
    let list_path = tmp_dir.join("files.txt");
    let mut list_lines = vec![
        "-C".to_string(),
        tmp_dir.to_string_lossy().to_string(),
        BACKUP_MANIFEST_NAME.to_string(),
    ];
    if !files.is_empty() {
        list_lines.push("-C".to_string());
        list_lines.push(src_root.to_string_lossy().to_string());
        for (rel, _) in &files {
            list_lines.push(rel.clone());
        }
    }
    let file_list_text = list_lines.join("\n");
    fs::write(&list_path, file_list_text.as_bytes()).map_err(|e| {
        let _ = fs::remove_dir_all(&tmp_dir);
        PortableOsError::StorageReadError(format!("Failed to write temp file list: {e}"))
    })?;

    let stage_zip = PathBuf::from(format!("{}.part", dest_zip.display()));
    let _ = fs::remove_file(&stage_zip);

    let tar_args = vec![
        "--format=zip".to_string(),
        "-cf".to_string(),
        stage_zip.to_string_lossy().to_string(),
        "-T".to_string(),
        list_path.to_string_lossy().to_string(),
    ];

    let archive_started = std::time::Instant::now();
    on_progress(BackupProgress {
        stage: "archive".to_string(),
        percent: 48.0,
        bytes_done: 0,
        total_bytes,
        speed_mbps: None,
        eta_seconds: None,
        message: format!("Archiving {} file(s) with bsdtar…", files.len()),
    });

    let tar_stage = stage_zip.clone();
    let tar_handle = std::thread::spawn(move || run_tar(&tar_args));
    while !tar_handle.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let cur_sz = fs::metadata(&tar_stage).map(|m| m.len()).unwrap_or(0);
        let (speed_mbps, eta_seconds) =
            calc_speed_eta(cur_sz, total_bytes, archive_started.elapsed().as_secs_f64());
        let frac = if total_bytes > 0 {
            (cur_sz as f32 / total_bytes as f32).clamp(0.0, 1.0)
        } else {
            0.5
        };
        on_progress(BackupProgress {
            stage: "archive".to_string(),
            percent: 48.0 + frac * 40.0,
            bytes_done: cur_sz,
            total_bytes,
            speed_mbps,
            eta_seconds,
            message: format!(
                "Writing archive ({:.1} MiB){}",
                cur_sz as f64 / (1024.0 * 1024.0),
                format_rate_suffix(speed_mbps, eta_seconds)
            ),
        });
    }
    let tar_res = tar_handle.join().unwrap_or_else(|_| {
        Err(PortableOsError::StorageReadError(
            "bsdtar worker thread panicked".to_string(),
        ))
    });
    let _ = fs::remove_dir_all(&tmp_dir);
    if let Err(err) = tar_res {
        let _ = fs::remove_file(&stage_zip);
        return Err(err);
    }

    let verification = if verify {
        on_progress(BackupProgress::basic(
            "verify",
            88.0,
            "Verifying archive members & extracting payload to confirm every SHA-256…".to_string(),
        ));
        let (_, verified_manifest) = inspect_zip_backup(&stage_zip).inspect_err(|_| {
            let _ = fs::remove_file(&stage_zip);
        })?;
        let Some(m) = verified_manifest else {
            let _ = fs::remove_file(&stage_zip);
            return Err(PortableOsError::SafetyViolation(
                "Backup verification failed: manifest missing from generated archive.".to_string(),
            ));
        };
        // P0 Finding 4: Actually extract archive payload into a temp directory and verify
        // EVERY file's SHA-256 hash against the manifest before renaming stage_zip -> dest_zip!
        let verify_dir =
            std::env::temp_dir().join(format!("xivig-bk-verify-{}", unique_backup_nonce()));
        fs::create_dir_all(&verify_dir).map_err(|e| {
            let _ = fs::remove_file(&stage_zip);
            PortableOsError::StorageReadError(format!(
                "Failed creating temp verification directory: {e}"
            ))
        })?;
        let ext_res = run_tar(&[
            "-xf".to_string(),
            stage_zip.to_string_lossy().to_string(),
            "-C".to_string(),
            verify_dir.to_string_lossy().to_string(),
        ]);
        if let Err(err) = ext_res {
            let _ = fs::remove_dir_all(&verify_dir);
            let _ = fs::remove_file(&stage_zip);
            return Err(err);
        }
        let ver_started = std::time::Instant::now();
        let mut ver_bytes = 0u64;
        let mut checked_files = 0u64;
        let total_m = m.files.len().max(1);
        for (idx, (rel, entry)) in m.files.iter().enumerate() {
            let full = match validate_contained_destination(&verify_dir, rel) {
                Ok(p) => p,
                Err(err) => {
                    let _ = fs::remove_dir_all(&verify_dir);
                    let _ = fs::remove_file(&stage_zip);
                    return Err(err);
                }
            };
            let meta = match fs::symlink_metadata(&full) {
                Ok(mt) if !is_reparse_or_symlink(&mt) && mt.is_file() => mt,
                _ => {
                    let _ = fs::remove_dir_all(&verify_dir);
                    let _ = fs::remove_file(&stage_zip);
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Backup payload verification failed: missing or invalid `{rel}`."
                    )));
                }
            };
            if meta.len() != entry.size {
                let _ = fs::remove_dir_all(&verify_dir);
                let _ = fs::remove_file(&stage_zip);
                return Err(PortableOsError::SafetyViolation(format!(
                    "Backup payload size mismatch for `{rel}` (extracted={}, manifest={}).",
                    meta.len(),
                    entry.size
                )));
            }
            let (speed_mbps, eta_seconds) =
                calc_speed_eta(ver_bytes, total_bytes, ver_started.elapsed().as_secs_f64());
            on_progress(BackupProgress {
                stage: "verify".to_string(),
                percent: 88.0 + ((idx + 1) as f32 / total_m as f32) * 11.0,
                bytes_done: ver_bytes,
                total_bytes,
                speed_mbps,
                eta_seconds,
                message: format!(
                    "Verifying payload ({}/{}) {rel}{}",
                    idx + 1,
                    m.files.len(),
                    format_rate_suffix(speed_mbps, eta_seconds)
                ),
            });
            let actual = match compute_sha256_hex(&full) {
                Ok(h) => h,
                Err(err) => {
                    let _ = fs::remove_dir_all(&verify_dir);
                    let _ = fs::remove_file(&stage_zip);
                    return Err(err);
                }
            };
            if !actual.eq_ignore_ascii_case(&entry.sha256) {
                let _ = fs::remove_dir_all(&verify_dir);
                let _ = fs::remove_file(&stage_zip);
                return Err(PortableOsError::SafetyViolation(format!(
                    "Backup payload SHA-256 mismatch for `{rel}` (archive={actual}, manifest={}).",
                    entry.sha256
                )));
            }
            ver_bytes += entry.size;
            checked_files += 1;
        }
        let _ = fs::remove_dir_all(&verify_dir);
        BackupVerification::Verified {
            files_checked: checked_files,
            bytes_checked: ver_bytes,
        }
    } else {
        BackupVerification::NotRequested
    };

    let _ = fs::remove_file(dest_zip);
    fs::rename(&stage_zip, dest_zip).map_err(|e| {
        let _ = fs::remove_file(&stage_zip);
        PortableOsError::StorageReadError(format!("Failed finalizing backup archive: {e}"))
    })?;

    let archive_size_bytes = fs::metadata(dest_zip).map(|m| m.len()).unwrap_or(0);
    let (avg_mbps, _) = calc_speed_eta(
        archive_size_bytes,
        archive_size_bytes,
        archive_started.elapsed().as_secs_f64(),
    );
    on_progress(BackupProgress {
        stage: "complete".to_string(),
        percent: 100.0,
        bytes_done: archive_size_bytes,
        total_bytes: archive_size_bytes,
        speed_mbps: avg_mbps,
        eta_seconds: Some(0),
        message: format!(
            "Backup saved ({:.2} MiB archive, {} file(s)){}.",
            archive_size_bytes as f64 / (1024.0 * 1024.0),
            files.len(),
            format_rate_suffix(avg_mbps, None)
        ),
    });

    Ok(BackupCreateReport {
        archive_path: dest_str.to_string(),
        dry_run: false,
        file_count: files.len(),
        total_bytes,
        archive_size_bytes,
        verified: matches!(verification, BackupVerification::Verified { .. }),
        verification,
        has_ventoy,
        has_xivig,
        summary: format!(
            "Backed up {} file(s) ({:.2} MiB data → {:.2} MiB .zip){}.",
            files.len(),
            total_bytes as f64 / (1024.0 * 1024.0),
            archive_size_bytes as f64 / (1024.0 * 1024.0),
            if verify { " — SHA-256 verified" } else { "" }
        ),
    })
}

/// Previews which existing files in `dst_root` would be overwritten by restoring `zip_path`.
/// Returns a bounded list (up to `MAX_REPORTED_MISMATCHES`) so huge archives stay memory-safe.
pub fn preview_restore_conflicts(
    zip_path: &Path,
    dst_root: &Path,
) -> Result<RestoreConflictReport, PortableOsError> {
    let (summary, manifest) = inspect_zip_backup(zip_path)?;
    let archive_paths: Vec<String> = if let Some(m) = manifest {
        m.files.into_keys().collect()
    } else {
        let list_bytes = run_tar(&["-tvf".to_string(), zip_path.to_string_lossy().to_string()])?;
        let mut names = Vec::new();
        for raw_line in String::from_utf8_lossy(&list_bytes).lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            let (mode_char, _, name) = parse_bsdtar_verbose_line(line)?;
            if mode_char == 'd' || name.ends_with('/') {
                continue;
            }
            let clean = name.strip_prefix("./").unwrap_or(&name);
            if clean == BACKUP_MANIFEST_NAME {
                continue;
            }
            if let Some(safe) = safe_rel_path(clean) {
                names.push(safe);
            }
        }
        names
    };

    let mut conflicting_count = 0usize;
    let mut conflicting_paths = Vec::new();
    for rel in &archive_paths {
        let target = validate_contained_destination(dst_root, rel)?;
        if target.exists() {
            conflicting_count += 1;
            if conflicting_paths.len() < MAX_REPORTED_MISMATCHES {
                conflicting_paths.push(rel.clone());
            }
        }
    }

    Ok(RestoreConflictReport {
        archive_path: summary.archive_path,
        target_root: dst_root.to_string_lossy().to_string(),
        total_archive_files: archive_paths.len(),
        conflicting_count,
        truncated: conflicting_count > conflicting_paths.len(),
        conflicting_paths,
    })
}

/// Record written ahead-of-time (WAL) into `.xivig-restore-tx-*/journal.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreJournalRecord {
    pub seq: u64,
    pub rel_path: String,
    pub had_existing: bool,
    pub state: String,
    pub detail: Option<String>,
}

/// Durable transaction metadata written & fsynced to `tx-meta.json` BEFORE any file moves.
/// Binds every restore WAL to a specific physical disk/volume and preserves pre-restore
/// original SHA-256 hashes (Findings 1, 2 & 4).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreTxMetadata {
    pub operation_id: String,
    pub target_root: String,
    pub disk_unique_id: String,
    pub disk_serial: Option<String>,
    pub disk_capacity_bytes: u64,
    pub partition_guid: Option<String>,
    pub archive_sha256: Option<String>,
    pub expected_files: Vec<String>,
    #[serde(default)]
    pub original_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub replacement_hashes: BTreeMap<String, String>,
    pub created_utc: String,
}

pub const RESTORE_TX_META_FILE: &str = "tx-meta.json";

/// Reads `tx-meta.json` from `tx_dir` if present (validating it is not a symlink/reparse point).
pub fn read_restore_tx_metadata(
    tx_dir: &Path,
) -> Result<Option<RestoreTxMetadata>, PortableOsError> {
    let meta_path = tx_dir.join(RESTORE_TX_META_FILE);
    match fs::symlink_metadata(&meta_path) {
        Ok(m) => {
            if is_reparse_or_symlink(&m) || !m.is_file() {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: `{}` is not a regular file (reparse/symlink rejected).",
                    meta_path.display()
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(PortableOsError::StorageReadError(format!(
                "Failed inspecting `{}`: {e}",
                meta_path.display()
            )));
        }
    }
    let raw = fs::read_to_string(&meta_path).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed reading `{}`: {e}", meta_path.display()))
    })?;
    let parsed: RestoreTxMetadata = serde_json::from_str(&raw).map_err(|e| {
        PortableOsError::ParseError(format!(
            "RecoveryRequired: corrupt `{}`: {e}",
            meta_path.display()
        ))
    })?;
    Ok(Some(parsed))
}

fn write_restore_tx_metadata(
    tx_dir: &Path,
    meta: &RestoreTxMetadata,
) -> Result<(), PortableOsError> {
    use std::io::Write as _;
    let path = tx_dir.join(RESTORE_TX_META_FILE);
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|e| PortableOsError::ParseError(format!("serialize tx-meta: {e}")))?;
    let mut f = fs::File::create(&path).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed creating `{}`: {e}", path.display()))
    })?;
    f.write_all(&bytes).and_then(|_| f.sync_all()).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed flushing `{}`: {e}", path.display()))
    })
}

/// Validates that `tx_dir` is a direct child real directory (never a symlink/junction) under `dst_root`.
fn validate_tx_dir_non_reparse(dst_root: &Path, tx_dir: &Path) -> Result<(), PortableOsError> {
    let tx_name = tx_dir.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        PortableOsError::SafetyViolation("Invalid restore transaction directory name.".to_string())
    })?;
    if !tx_name.starts_with(".xivig-restore-tx-")
        || tx_name.contains(['/', '\\'])
        || tx_name.contains("..")
    {
        return Err(PortableOsError::SafetyViolation(format!(
            "Rejected invalid restore transaction directory name `{tx_name}`."
        )));
    }
    if tx_dir.parent() != Some(dst_root) {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: transaction dir `{}` is not a direct child of `{}`.",
            tx_dir.display(),
            dst_root.display()
        )));
    }
    let meta = fs::symlink_metadata(tx_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "Failed inspecting restore transaction dir `{}`: {e}",
            tx_dir.display()
        ))
    })?;
    if is_reparse_or_symlink(&meta) || !meta.is_dir() {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: refusing symlink/junction/reparse restore tx dir `{}`.",
            tx_dir.display()
        )));
    }
    Ok(())
}

/// Scans `dst_root` for incomplete `.xivig-restore-tx-*` directories left by a crash/interruption.
/// Uses `symlink_metadata()` and hard-rejects junctions/symlinks (P0 Finding 11).
pub fn scan_incomplete_restore_transactions(
    dst_root: &Path,
) -> Result<Vec<PathBuf>, PortableOsError> {
    let root_meta = match fs::symlink_metadata(dst_root) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(PortableOsError::StorageReadError(format!(
                "Failed inspecting `{}` for restore transactions: {e}",
                dst_root.display()
            )));
        }
    };
    if is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
        return Err(PortableOsError::SafetyViolation(format!(
            "Refusing to scan symlink/junction/reparse destination root `{}`.",
            dst_root.display()
        )));
    }
    let mut found = Vec::new();
    let entries = fs::read_dir(dst_root).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "Failed scanning `{}` for incomplete restore transactions: {e}",
            dst_root.display()
        ))
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed reading directory entry in `{}`: {e}",
                dst_root.display()
            ))
        })?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with(".xivig-restore-tx-") {
            continue;
        }
        let p = entry.path();
        let meta = fs::symlink_metadata(&p).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed inspecting restore tx entry `{}`: {e}",
                p.display()
            ))
        })?;
        if is_reparse_or_symlink(&meta) {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: refusing symlink/junction restore tx entry `{}`.",
                p.display()
            )));
        }
        if meta.is_dir() {
            found.push(p);
        }
    }
    found.sort();
    Ok(found)
}

/// Valid WAL states enforced by strict sequence/state validation (Findings 1, 2 & 9).
const VALID_WAL_STATES: &[&str] = &[
    "intent",
    "preserved",
    "committed",
    "rollback-intent",
    "replacement-removed",
    "original-restored",
    "rollback-complete",
    "tx-complete",
];

/// Summary of an incomplete `.xivig-restore-tx-*` transaction discovered during startup scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreTxSummary {
    pub tx_dir_name: String,
    pub target_root: String,
    pub record_count: usize,
    pub affected_files: usize,
    pub tx_completed: bool,
    pub journal_valid: bool,
    pub status_summary: String,
}

/// Strict per-file state-machine transition validator (P0 Finding 3).
fn is_valid_wal_transition(had_existing: bool, prev: Option<&str>, next: &str) -> bool {
    match (had_existing, prev, next) {
        // Every file MUST start with `intent`.
        (_, None, "intent") => true,
        // Existing file transitions:
        (true, Some("intent"), "preserved" | "rollback-intent" | "rollback-complete") => true,
        (true, Some("preserved"), "committed" | "rollback-intent") => true,
        (true, Some("committed"), "rollback-intent") => true,
        (
            true,
            Some("rollback-intent"),
            "replacement-removed" | "original-restored" | "rollback-complete",
        ) => true,
        (true, Some("replacement-removed"), "original-restored") => true,
        (true, Some("original-restored"), "rollback-complete") => true,
        // New file transitions:
        (false, Some("intent"), "committed" | "rollback-intent" | "rollback-complete") => true,
        (false, Some("committed"), "rollback-intent") => true,
        (false, Some("rollback-intent"), "replacement-removed" | "rollback-complete") => true,
        (false, Some("replacement-removed"), "rollback-complete") => true,
        _ => false,
    }
}

/// Validates strict monotonic sequence numbers, allowlisted state names, consistent
/// `had_existing` flags, strict per-file transition order (P0 Finding 3), and proves EVERY
/// file reached `committed` with zero rollback states before accepting `tx-complete` (P0 Finding 1).
fn validate_wal_records(records: &[RestoreJournalRecord]) -> Result<bool, PortableOsError> {
    let mut prev_seq = 0u64;
    let mut seen_complete_at: Option<usize> = None;
    let mut had_existing_by_path: BTreeMap<&str, bool> = BTreeMap::new();
    let mut last_state_by_path: BTreeMap<&str, &str> = BTreeMap::new();
    let mut any_rollback = false;
    for (idx, rec) in records.iter().enumerate() {
        if !VALID_WAL_STATES.contains(&rec.state.as_str()) {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: unknown WAL state `{}` at line {}",
                rec.state,
                idx + 1
            )));
        }
        if rec.seq <= prev_seq {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: non-monotonic WAL seq {} after {prev_seq} at line {}",
                rec.seq,
                idx + 1
            )));
        }
        prev_seq = rec.seq;
        if rec.state == "tx-complete" {
            if !rec.rel_path.is_empty() {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: tx-complete record must have empty rel_path at line {}",
                    idx + 1
                )));
            }
            if any_rollback {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: tx-complete rejected because rollback records exist (line {})",
                    idx + 1
                )));
            }
            for (rel, st) in &last_state_by_path {
                if *st != "committed" {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "RecoveryRequired: tx-complete rejected because `{rel}` ended in `{st}` (expected `committed`)"
                    )));
                }
            }
            seen_complete_at = Some(idx);
        } else {
            if seen_complete_at.is_some() {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: unexpected WAL record `{}` after tx-complete at line {}",
                    rec.state,
                    idx + 1
                )));
            }
            if rec.rel_path.is_empty() || safe_rel_path(&rec.rel_path).is_none() {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: invalid or empty rel_path `{}` for WAL state `{}` at line {}",
                    rec.rel_path,
                    rec.state,
                    idx + 1
                )));
            }
            if let Some(&prev_had) = had_existing_by_path.get(rec.rel_path.as_str()) {
                if prev_had != rec.had_existing {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "RecoveryRequired: contradictory had_existing flag for `{}` at line {}",
                        rec.rel_path,
                        idx + 1
                    )));
                }
            } else {
                had_existing_by_path.insert(rec.rel_path.as_str(), rec.had_existing);
            }
            let prev_state = last_state_by_path.get(rec.rel_path.as_str()).copied();
            if !is_valid_wal_transition(rec.had_existing, prev_state, rec.state.as_str()) {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: illegal WAL transition for `{}` (had_existing={}): {:?} -> `{}` at line {}",
                    rec.rel_path,
                    rec.had_existing,
                    prev_state,
                    rec.state,
                    idx + 1
                )));
            }
            if matches!(
                rec.state.as_str(),
                "rollback-intent"
                    | "replacement-removed"
                    | "original-restored"
                    | "rollback-complete"
            ) {
                any_rollback = true;
            }
            last_state_by_path.insert(rec.rel_path.as_str(), rec.state.as_str());
        }
    }
    Ok(seen_complete_at.is_some())
}

/// Safely inspects a `.xivig-restore-tx-*` directory without modifying disk.
pub fn inspect_restore_transaction(dst_root: &Path, tx_dir: &Path) -> RestoreTxSummary {
    let tx_dir_name = tx_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();
    let target_root = dst_root.to_string_lossy().to_string();
    let journal_path = tx_dir.join("journal.jsonl");
    let content = match fs::read_to_string(&journal_path) {
        Ok(c) => c,
        Err(e) => {
            return RestoreTxSummary {
                tx_dir_name,
                target_root,
                record_count: 0,
                affected_files: 0,
                tx_completed: false,
                journal_valid: false,
                status_summary: format!("Unreadable journal.jsonl: {e}"),
            };
        }
    };
    let mut records = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<RestoreJournalRecord>(trimmed) {
            Ok(rec) => records.push(rec),
            Err(e) => {
                return RestoreTxSummary {
                    tx_dir_name,
                    target_root,
                    record_count: records.len(),
                    affected_files: 0,
                    tx_completed: false,
                    journal_valid: false,
                    status_summary: format!("Corrupt WAL line {}: {e}", idx + 1),
                };
            }
        }
    }
    let affected_files = records
        .iter()
        .filter(|r| !r.rel_path.is_empty())
        .map(|r| r.rel_path.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    match validate_wal_records(&records) {
        Ok(tx_completed) => RestoreTxSummary {
            tx_dir_name,
            target_root,
            record_count: records.len(),
            affected_files,
            tx_completed,
            journal_valid: true,
            status_summary: if tx_completed {
                format!("Committed ({affected_files} file(s)); cleanup pending.")
            } else {
                format!("Incomplete ({affected_files} file(s), {} WAL record(s)); originals ready to reconcile.", records.len())
            },
        },
        Err(e) => RestoreTxSummary {
            tx_dir_name,
            target_root,
            record_count: records.len(),
            affected_files,
            tx_completed: false,
            journal_valid: false,
            status_summary: e.to_string(),
        },
    }
}

/// Replays an incomplete `.xivig-restore-tx-*` write-ahead journal (`journal.jsonl`) in reverse
/// order, **reconciling every entry against the actual destination & backup filesystem state**
/// so crashes right after `rename(orig, bak)` (before `preserved` flushes) or mid-rollback
/// recover safely without ever guessing or ignoring errors (P0 Findings 1, 2, 4 & 9).
pub fn recover_restore_transaction(
    dst_root: &Path,
    tx_dir: &Path,
) -> Result<usize, PortableOsError> {
    // P0 Finding 11: Reject symlinks/junctions & non-direct-child tx dirs immediately!
    validate_tx_dir_non_reparse(dst_root, tx_dir)?;
    let journal_path = tx_dir.join("journal.jsonl");
    let jm = fs::symlink_metadata(&journal_path).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "RecoveryRequired: cannot inspect restore WAL `{}`: {e}",
            journal_path.display()
        ))
    })?;
    if is_reparse_or_symlink(&jm) || !jm.is_file() {
        return Err(PortableOsError::SafetyViolation(format!(
            "RecoveryRequired: restore WAL `{}` is not a regular file.",
            journal_path.display()
        )));
    }
    let tx_backup_dir = tx_dir.join("backup");
    if let Ok(bm) = fs::symlink_metadata(&tx_backup_dir) {
        if is_reparse_or_symlink(&bm) || !bm.is_dir() {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: restore backup dir `{}` is not a regular directory.",
                tx_backup_dir.display()
            )));
        }
    }
    let tx_meta = read_restore_tx_metadata(tx_dir)?;
    let content = fs::read_to_string(&journal_path).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "RecoveryRequired: cannot read restore WAL `{}`: {e}",
            journal_path.display()
        ))
    })?;
    let mut records = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: RestoreJournalRecord = serde_json::from_str(trimmed).map_err(|e| {
            PortableOsError::ParseError(format!(
                "RecoveryRequired: corrupt WAL line {} in `{}`: {e}",
                idx + 1,
                journal_path.display()
            ))
        })?;
        records.push(rec);
    }
    let tx_completed = validate_wal_records(&records)?;
    if tx_completed {
        // P0 Finding 2: Require exact normalized set equality ExpectedFiles == CommittedFiles,
        // reject duplicate normalized committed paths, and require a valid 64-hex replacement
        // SHA-256 for EVERY committed file matching disk before cleaning up tx_dir!
        let meta = tx_meta.as_ref().ok_or_else(|| {
            PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: tx-complete lacks mandatory `{RESTORE_TX_META_FILE}`; retaining `{}`.",
                tx_dir.display()
            ))
        })?;
        let mut committed_norm = std::collections::BTreeSet::<String>::new();
        let mut committed_raw = Vec::<&str>::new();
        for rec in records.iter().filter(|r| r.state == "committed") {
            let norm = rec.rel_path.replace('\\', "/").to_ascii_lowercase();
            if !committed_norm.insert(norm) {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: duplicate normalized committed path `{}` in WAL; retaining `{}`.",
                    rec.rel_path,
                    tx_dir.display()
                )));
            }
            committed_raw.push(rec.rel_path.as_str());
        }
        let mut expected_norm = std::collections::BTreeSet::<String>::new();
        for exp in &meta.expected_files {
            let norm = exp.replace('\\', "/").to_ascii_lowercase();
            if !expected_norm.insert(norm) {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: duplicate normalized expected path `{exp}` in `{RESTORE_TX_META_FILE}`; retaining `{}`.",
                    tx_dir.display()
                )));
            }
        }
        if expected_norm != committed_norm {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: tx-complete committed set ({} file(s)) does not match expected_files ({} file(s)); retaining `{}`.",
                committed_norm.len(),
                expected_norm.len(),
                tx_dir.display()
            )));
        }
        for rel in &committed_raw {
            let dst = validate_contained_destination(dst_root, rel)?;
            let dm = fs::symlink_metadata(&dst).map_err(|e| {
                PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: tx-complete file `{rel}` missing on disk ({e}); retaining `{}`.",
                    tx_dir.display()
                ))
            })?;
            if is_reparse_or_symlink(&dm) || !dm.is_file() {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: tx-complete file `{rel}` is not a regular file; retaining `{}`.",
                    tx_dir.display()
                )));
            }
            let expected_hash = meta.replacement_hashes.get(*rel).ok_or_else(|| {
                PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: tx-complete missing mandatory replacement SHA-256 for `{rel}`; retaining `{}`.",
                    tx_dir.display()
                ))
            })?;
            if expected_hash.len() != 64 || !expected_hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: tx-complete malformed replacement SHA-256 for `{rel}`; retaining `{}`.",
                    tx_dir.display()
                )));
            }
            let actual = compute_sha256_hex(&dst)?;
            if !actual.eq_ignore_ascii_case(expected_hash) {
                return Err(PortableOsError::SafetyViolation(format!(
                    "RecoveryRequired: tx-complete file `{rel}` hash mismatch; retaining `{}`.",
                    tx_dir.display()
                )));
            }
        }
        fs::remove_dir_all(tx_dir).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed cleaning already-completed restore tx dir `{}`: {e}",
                tx_dir.display()
            ))
        })?;
        return Ok(0);
    }

    // Track per-file WAL facts: (had_existing, committed, rollback_intent, replacement_removed, original_restored, rollback_complete)
    #[derive(Default)]
    struct EntryWalState {
        had_existing: bool,
        preserved: bool,
        committed: bool,
        rollback_intent: bool,
        replacement_removed: bool,
        original_restored: bool,
        rollback_complete: bool,
    }
    let mut order: Vec<String> = Vec::new();
    let mut state_map: BTreeMap<String, EntryWalState> = BTreeMap::new();
    for rec in &records {
        if rec.rel_path.is_empty() {
            continue;
        }
        let entry = state_map.entry(rec.rel_path.clone()).or_insert_with(|| {
            order.push(rec.rel_path.clone());
            EntryWalState::default()
        });
        entry.had_existing = entry.had_existing || rec.had_existing;
        match rec.state.as_str() {
            "preserved" => entry.preserved = true,
            "committed" => entry.committed = true,
            "rollback-intent" => entry.rollback_intent = true,
            "replacement-removed" => entry.replacement_removed = true,
            "original-restored" => entry.original_restored = true,
            "rollback-complete" => entry.rollback_complete = true,
            _ => {}
        }
    }

    let mut next_seq = records.last().map(|r| r.seq).unwrap_or(0);
    let mut errors = Vec::new();
    let mut recovered_count = 0usize;
    for rel in order.iter().rev() {
        let st = &state_map[rel];
        if st.rollback_complete {
            continue;
        }
        let dst = match validate_contained_destination(dst_root, rel) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{rel} (dst validate): {e}"));
                continue;
            }
        };
        let bak = match validate_contained_destination(&tx_backup_dir, rel) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{rel} (bak validate): {e}"));
                continue;
            }
        };
        let dst_exists = dst.exists();
        let bak_exists = bak.exists();

        if st.had_existing {
            // Reconcile actual filesystem state with WAL!
            if bak_exists && !dst_exists {
                // Covers crash right after rename(orig, bak) BEFORE `preserved` flushed (P0 Finding 1)!
                if !st.preserved {
                    next_seq += 1;
                    if let Err(e) = append_wal_record(
                        &journal_path,
                        &RestoreJournalRecord {
                            seq: next_seq,
                            rel_path: rel.clone(),
                            had_existing: true,
                            state: "preserved".to_string(),
                            detail: Some("reconciled backup/ presence".to_string()),
                        },
                    ) {
                        errors.push(format!("{rel} (wal preserved): {e}"));
                        continue;
                    }
                }
                if !st.rollback_intent {
                    next_seq += 1;
                    if let Err(e) = append_wal_record(
                        &journal_path,
                        &RestoreJournalRecord {
                            seq: next_seq,
                            rel_path: rel.clone(),
                            had_existing: true,
                            state: "rollback-intent".to_string(),
                            detail: Some("reconciling backup/".to_string()),
                        },
                    ) {
                        errors.push(format!("{rel} (wal rollback-intent): {e}"));
                        continue;
                    }
                }
                if let Some(parent) = dst.parent() {
                    if let Err(e) = fs::create_dir_all(parent) {
                        errors.push(format!("{rel} (mkdir parent): {e}"));
                        continue;
                    }
                }
                if let Err(e) = fs::rename(&bak, &dst) {
                    errors.push(format!("{rel} (restore original): {e}"));
                    continue;
                }
                next_seq += 1;
                if let Err(e) = append_wal_record(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: next_seq,
                        rel_path: rel.clone(),
                        had_existing: true,
                        state: "original-restored".to_string(),
                        detail: Some("reconciled from backup/".to_string()),
                    },
                ) {
                    errors.push(format!("{rel} (wal original-restored): {e}"));
                    continue;
                }
                next_seq += 1;
                if let Err(e) = append_wal_record(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: next_seq,
                        rel_path: rel.clone(),
                        had_existing: true,
                        state: "rollback-complete".to_string(),
                        detail: None,
                    },
                ) {
                    errors.push(format!("{rel} (wal rollback-complete): {e}"));
                    continue;
                }
                recovered_count += 1;
            } else if bak_exists && dst_exists {
                if !(st.committed || st.rollback_intent || st.replacement_removed) {
                    errors.push(format!(
                        "{rel} (contradictory state: both dst and backup exist with no commit/rollback record)"
                    ));
                    continue;
                }
                if !st.rollback_intent {
                    next_seq += 1;
                    if let Err(e) = append_wal_record(
                        &journal_path,
                        &RestoreJournalRecord {
                            seq: next_seq,
                            rel_path: rel.clone(),
                            had_existing: true,
                            state: "rollback-intent".to_string(),
                            detail: None,
                        },
                    ) {
                        errors.push(format!("{rel} (wal rollback-intent): {e}"));
                        continue;
                    }
                }
                if let Err(e) = fs::remove_file(&dst) {
                    errors.push(format!("{rel} (remove replacement): {e}"));
                    continue;
                }
                next_seq += 1;
                if let Err(e) = append_wal_record(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: next_seq,
                        rel_path: rel.clone(),
                        had_existing: true,
                        state: "replacement-removed".to_string(),
                        detail: None,
                    },
                ) {
                    errors.push(format!("{rel} (wal replacement-removed): {e}"));
                    continue;
                }
                if let Err(e) = fs::rename(&bak, &dst) {
                    errors.push(format!("{rel} (restore original): {e}"));
                    continue;
                }
                next_seq += 1;
                if let Err(e) = append_wal_record(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: next_seq,
                        rel_path: rel.clone(),
                        had_existing: true,
                        state: "original-restored".to_string(),
                        detail: None,
                    },
                ) {
                    errors.push(format!("{rel} (wal original-restored): {e}"));
                    continue;
                }
                next_seq += 1;
                if let Err(e) = append_wal_record(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: next_seq,
                        rel_path: rel.clone(),
                        had_existing: true,
                        state: "rollback-complete".to_string(),
                        detail: None,
                    },
                ) {
                    errors.push(format!("{rel} (wal rollback-complete): {e}"));
                    continue;
                }
                recovered_count += 1;
            } else if !bak_exists && !dst_exists {
                errors.push(format!(
                    "{rel} (missing both destination and backup — manual recovery required)"
                ));
                continue;
            } else if st.original_restored || !st.preserved {
                // Either already restored before crash, or original was never moved out of dst.
                next_seq += 1;
                if let Err(e) = append_wal_record(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: next_seq,
                        rel_path: rel.clone(),
                        had_existing: true,
                        state: "rollback-complete".to_string(),
                        detail: Some("verified dst intact".to_string()),
                    },
                ) {
                    errors.push(format!("{rel} (wal rollback-complete): {e}"));
                    continue;
                }
            } else {
                // P1 Finding 2: preserved=true, !original_restored, !bak_exists, dst_exists.
                // Reconcile via pre-transaction original_sha256 in tx-meta.json!
                let orig_hash = tx_meta.as_ref().and_then(|m| m.original_hashes.get(rel));
                if let Some(expected_orig) = orig_hash {
                    match compute_sha256_hex(&dst) {
                        Ok(actual) if actual.eq_ignore_ascii_case(expected_orig) => {
                            if !st.rollback_intent {
                                next_seq += 1;
                                if let Err(e) = append_wal_record(
                                    &journal_path,
                                    &RestoreJournalRecord {
                                        seq: next_seq,
                                        rel_path: rel.clone(),
                                        had_existing: true,
                                        state: "rollback-intent".to_string(),
                                        detail: Some("reconciling restored original".to_string()),
                                    },
                                ) {
                                    errors.push(format!("{rel} (wal rollback-intent): {e}"));
                                    continue;
                                }
                            }
                            if st.committed && !st.replacement_removed {
                                next_seq += 1;
                                if let Err(e) = append_wal_record(
                                    &journal_path,
                                    &RestoreJournalRecord {
                                        seq: next_seq,
                                        rel_path: rel.clone(),
                                        had_existing: true,
                                        state: "replacement-removed".to_string(),
                                        detail: Some("verified original hash at dst".to_string()),
                                    },
                                ) {
                                    errors.push(format!("{rel} (wal replacement-removed): {e}"));
                                    continue;
                                }
                            }
                            next_seq += 1;
                            if let Err(e) = append_wal_record(
                                &journal_path,
                                &RestoreJournalRecord {
                                    seq: next_seq,
                                    rel_path: rel.clone(),
                                    had_existing: true,
                                    state: "original-restored".to_string(),
                                    detail: Some("verified by original_sha256".to_string()),
                                },
                            ) {
                                errors.push(format!("{rel} (wal original-restored): {e}"));
                                continue;
                            }
                            next_seq += 1;
                            if let Err(e) = append_wal_record(
                                &journal_path,
                                &RestoreJournalRecord {
                                    seq: next_seq,
                                    rel_path: rel.clone(),
                                    had_existing: true,
                                    state: "rollback-complete".to_string(),
                                    detail: None,
                                },
                            ) {
                                errors.push(format!("{rel} (wal rollback-complete): {e}"));
                                continue;
                            }
                            recovered_count += 1;
                            continue;
                        }
                        Ok(_) => {
                            errors.push(format!(
                                "{rel} (RecoveryRequired: dst SHA-256 does not match pre-restore original hash)"
                            ));
                            continue;
                        }
                        Err(e) => {
                            errors.push(format!("{rel} (hash check failed): {e}"));
                            continue;
                        }
                    }
                }
                errors.push(format!(
                    "{rel} (contradictory state: original was preserved, backup missing, and original-restored not recorded)"
                ));
                continue;
            }
        } else if dst_exists {
            // Covers both committed new files AND crash right after rename(stage, dst) before `committed` flushed!
            if !st.rollback_intent {
                next_seq += 1;
                if let Err(e) = append_wal_record(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: next_seq,
                        rel_path: rel.clone(),
                        had_existing: false,
                        state: "rollback-intent".to_string(),
                        detail: None,
                    },
                ) {
                    errors.push(format!("{rel} (wal rollback-intent): {e}"));
                    continue;
                }
            }
            if let Err(e) = fs::remove_file(&dst) {
                errors.push(format!("{rel} (remove partial new file): {e}"));
                continue;
            }
            next_seq += 1;
            if let Err(e) = append_wal_record(
                &journal_path,
                &RestoreJournalRecord {
                    seq: next_seq,
                    rel_path: rel.clone(),
                    had_existing: false,
                    state: "replacement-removed".to_string(),
                    detail: None,
                },
            ) {
                errors.push(format!("{rel} (wal replacement-removed): {e}"));
                continue;
            }
            next_seq += 1;
            if let Err(e) = append_wal_record(
                &journal_path,
                &RestoreJournalRecord {
                    seq: next_seq,
                    rel_path: rel.clone(),
                    had_existing: false,
                    state: "rollback-complete".to_string(),
                    detail: None,
                },
            ) {
                errors.push(format!("{rel} (wal rollback-complete): {e}"));
                continue;
            }
            recovered_count += 1;
        }
    }

    if !errors.is_empty() {
        return Err(PortableOsError::StorageReadError(format!(
            "RecoveryRequired: incomplete WAL recovery for `{}` ({}). Transaction directory retained.",
            tx_dir.display(),
            errors.join("; ")
        )));
    }
    fs::remove_dir_all(tx_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "Recovered originals, but failed removing tx dir `{}`: {e}",
            tx_dir.display()
        ))
    })?;
    Ok(recovered_count)
}

/// Computes the exact SHA-256 hex digest that `journal_path` will have AFTER `rec` is appended
/// (without mutating the journal file), enabling two-phase off-volume anchor prepare/commit.
pub fn preview_wal_append_sha256(
    journal_path: &Path,
    rec: &RestoreJournalRecord,
) -> Result<(String, String), PortableOsError> {
    let mut line = serde_json::to_string(rec)
        .map_err(|e| PortableOsError::ParseError(format!("serialize WAL record: {e}")))?;
    line.push('\n');
    let existing = fs::read(journal_path).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "Failed reading restore WAL `{}` for two-phase hash: {e}",
            journal_path.display()
        ))
    })?;
    let mut hasher = portableos_core::Sha256::new();
    hasher.update(&existing);
    hasher.update(line.as_bytes());
    let next_sha = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok((line, next_sha))
}

fn append_wal_line(journal_path: &Path, line: &str) -> Result<(), PortableOsError> {
    use std::io::Write as _;
    let mut jf = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(journal_path)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed opening restore WAL `{}`: {e}",
                journal_path.display()
            ))
        })?;
    jf.write_all(line.as_bytes())
        .and_then(|_| jf.sync_all())
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed flushing restore WAL `{}`: {e}",
                journal_path.display()
            ))
        })
}

fn append_wal_record(
    journal_path: &Path,
    rec: &RestoreJournalRecord,
) -> Result<(), PortableOsError> {
    let mut line = serde_json::to_string(rec)
        .map_err(|e| PortableOsError::ParseError(format!("serialize WAL record: {e}")))?;
    line.push('\n');
    append_wal_line(journal_path, &line)
}

/// Two-phase WAL append eliminating the crash window between flushing `journal.jsonl` and
/// flushing the off-volume HMAC anchor:
///   1. Phase A (`on_anchor` with `pending_journal_sha256 = Some(next_sha)`): authorizes the
///      exact upcoming journal byte digest before modifying `journal.jsonl`.
///   2. Phase B (`append_wal_line` + `sync_all`): durably writes the WAL record.
///   3. Phase C (`on_anchor` with `journal_sha256 = next_sha, pending_journal_sha256 = None`):
///      commits the anchor to the new journal digest.
#[allow(clippy::too_many_arguments)]
fn append_wal_record_two_phase<A>(
    journal_path: &Path,
    rec: &RestoreJournalRecord,
    meta: &RestoreTxMetadata,
    tx_dir_name: &str,
    meta_sha: &str,
    prepare_state: &str,
    commit_state: &str,
    on_anchor: &mut A,
) -> Result<String, PortableOsError>
where
    A: FnMut(
        &RestoreTxMetadata,
        &str,
        &str,
        &str,
        Option<&str>,
        &str,
    ) -> Result<(), PortableOsError>,
{
    let prev_sha = portableos_core::sha256_file_hex(journal_path)?;
    let (line, next_sha) = preview_wal_append_sha256(journal_path, rec)?;
    on_anchor(
        meta,
        tx_dir_name,
        meta_sha,
        &prev_sha,
        Some(&next_sha),
        prepare_state,
    )?;
    append_wal_line(journal_path, &line)?;
    on_anchor(meta, tx_dir_name, meta_sha, &next_sha, None, commit_state)?;
    Ok(next_sha)
}

/// Opens and `sync_all()`-flushes a file handle so data hits storage before journal commit
/// (P0 Finding 4 — file-level NTFS durability barrier; directory-entry metadata & power-loss
/// testing remain hardware-validated per docs/HARDWARE_TEST_MATRIX.md).
fn fsync_file_path(path: &Path) -> Result<(), PortableOsError> {
    // Windows `FlushFileBuffers` (`sync_all()`) requires a writable handle (`GENERIC_WRITE`);
    // read-only `File::open()` returns `ERROR_ACCESS_DENIED` (os error 5).
    let f = fs::OpenOptions::new().write(true).open(path).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "Failed opening `{}` for durability flush: {e}",
            path.display()
        ))
    })?;
    f.sync_all().map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed flushing `{}`: {e}", path.display()))
    })
}

/// Verifies a transaction's persisted `tx-meta.json` matches the live destination disk AND
/// partition identity + destination root (P0 Finding 1). Fails closed on empty/incomplete metadata.
pub fn verify_restore_tx_disk_binding(
    meta: &RestoreTxMetadata,
    live_unique_id: &str,
    live_serial: Option<&str>,
    live_capacity_bytes: u64,
    live_partition_guid: Option<&str>,
    live_target_root: Option<&str>,
) -> Result<(), PortableOsError> {
    if meta.operation_id.trim().is_empty()
        || meta.disk_unique_id.trim().is_empty()
        || meta.disk_capacity_bytes == 0
    {
        return Err(PortableOsError::DiskIdentityMismatch(
            "RecoveryRequired: tx-meta.json is missing mandatory operation_id, disk_unique_id, or capacity."
                .to_string(),
        ));
    }
    if meta.disk_unique_id != live_unique_id
        || meta.disk_serial.as_deref() != live_serial
        || meta.disk_capacity_bytes != live_capacity_bytes
    {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "RecoveryRequired: restore transaction `{}` is bound to disk `{}` (serial={:?}, cap={}), not live disk `{live_unique_id}` (serial={live_serial:?}, cap={live_capacity_bytes}).",
            meta.operation_id, meta.disk_unique_id, meta.disk_serial, meta.disk_capacity_bytes
        )));
    }
    if let Some(ref saved_guid) = meta.partition_guid {
        let norm_saved = saved_guid
            .trim()
            .trim_matches(['{', '}'])
            .to_ascii_uppercase();
        let norm_live =
            live_partition_guid.map(|g| g.trim().trim_matches(['{', '}']).to_ascii_uppercase());
        if !norm_saved.is_empty() && norm_live.as_deref() != Some(norm_saved.as_str()) {
            return Err(PortableOsError::DiskIdentityMismatch(format!(
                "RecoveryRequired: restore transaction `{}` is bound to partition GUID `{saved_guid}`, not live `{live_partition_guid:?}`.",
                meta.operation_id
            )));
        }
    }
    if let Some(live_root) = live_target_root {
        let a = meta
            .target_root
            .trim()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        let b = live_root
            .trim()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        if !a.is_empty() && a != b {
            return Err(PortableOsError::DiskIdentityMismatch(format!(
                "RecoveryRequired: restore transaction `{}` is bound to root `{}`, not live `{live_root}`.",
                meta.operation_id, meta.target_root
            )));
        }
    }
    Ok(())
}

/// Safely restores a `.zip` backup archive into `dst_root` after validating every entry
/// against path traversal / reserved names and optionally verifying every SHA-256 hash.
pub fn restore_drive_backup_root<F>(
    zip_path: &Path,
    dst_root: &Path,
    verify: bool,
    dry_run: bool,
    on_progress: F,
) -> Result<BackupRestoreReport, PortableOsError>
where
    F: FnMut(BackupProgress),
{
    restore_drive_backup_root_with_binding(zip_path, dst_root, verify, dry_run, None, on_progress)
}

/// Same as `restore_drive_backup_root`, binding the transaction journal (`tx-meta.json`) to an
/// explicit physical disk/volume fingerprint and operation ID (P1 Finding 4).
pub fn restore_drive_backup_root_with_binding<F>(
    zip_path: &Path,
    dst_root: &Path,
    verify: bool,
    dry_run: bool,
    tx_binding: Option<&RestoreTxMetadata>,
    on_progress: F,
) -> Result<BackupRestoreReport, PortableOsError>
where
    F: FnMut(BackupProgress),
{
    let mut noop_anchor = |_: &RestoreTxMetadata, _: &str, _: &str, _: &str, _: &str| Ok(());
    restore_drive_backup_root_with_binding_and_anchor(
        zip_path,
        dst_root,
        verify,
        dry_run,
        tx_binding,
        &mut noop_anchor,
        on_progress,
    )
}

/// Callback-verified restore variant (P0-1 & P1-11): invokes `on_anchor` with
/// `(meta, tx_dir_name, meta_sha256, journal_sha256, state)` BEFORE the first destructive file
/// move (`state = "active"`), after each WAL transition, after `"tx-complete"`, and `"retired"`
/// once `tx_dir` is cleanly removed. Returning `Err` blocks further destructive writes.
pub fn restore_drive_backup_root_with_binding_and_anchor<F, A>(
    zip_path: &Path,
    dst_root: &Path,
    verify: bool,
    dry_run: bool,
    tx_binding: Option<&RestoreTxMetadata>,
    on_anchor: &mut A,
    on_progress: F,
) -> Result<BackupRestoreReport, PortableOsError>
where
    F: FnMut(BackupProgress),
    A: FnMut(&RestoreTxMetadata, &str, &str, &str, &str) -> Result<(), PortableOsError>,
{
    let mut adapter = |meta: &RestoreTxMetadata,
                       tx_dir_name: &str,
                       meta_sha: &str,
                       journal_sha: &str,
                       pending_journal_sha: Option<&str>,
                       state: &str| {
        if pending_journal_sha.is_none() {
            on_anchor(meta, tx_dir_name, meta_sha, journal_sha, state)
        } else {
            Ok(())
        }
    };
    restore_drive_backup_root_with_two_phase_anchor(
        zip_path,
        dst_root,
        verify,
        dry_run,
        tx_binding,
        &mut adapter,
        on_progress,
    )
}

/// Two-phase anchored variant where `on_anchor` receives `(meta, tx_dir_name, meta_sha256,
/// journal_sha256, pending_journal_sha256, state)` before AND after every WAL append so crashes
/// between WAL flush and anchor commit reconcile deterministically without weakening HMAC checks.
pub fn restore_drive_backup_root_with_two_phase_anchor<F, A>(
    zip_path: &Path,
    dst_root: &Path,
    verify: bool,
    dry_run: bool,
    tx_binding: Option<&RestoreTxMetadata>,
    on_anchor: &mut A,
    mut on_progress: F,
) -> Result<BackupRestoreReport, PortableOsError>
where
    F: FnMut(BackupProgress),
    A: FnMut(
        &RestoreTxMetadata,
        &str,
        &str,
        &str,
        Option<&str>,
        &str,
    ) -> Result<(), PortableOsError>,
{
    on_progress(BackupProgress::basic(
        "inspect",
        10.0,
        "Inspecting and safety-checking backup archive entries…".to_string(),
    ));
    let (summary, manifest) = inspect_zip_backup(zip_path)?;

    if dry_run {
        on_progress(BackupProgress::basic(
            "complete",
            100.0,
            format!(
                "[DRY RUN] Would restore {} file(s) ({:.2} MiB) to `{}`.",
                summary.file_count,
                summary.total_bytes as f64 / (1024.0 * 1024.0),
                dst_root.display()
            ),
        ));
        return Ok(BackupRestoreReport {
            archive_path: summary.archive_path,
            target_root: dst_root.to_string_lossy().to_string(),
            dry_run: true,
            restored_files: summary.file_count,
            verified_files: 0,
            verification_status: if !verify {
                RestoreVerificationStatus::NotRequested
            } else {
                RestoreVerificationStatus::NotVerifiable
            },
            mismatched_files: Vec::new(),
            total_bytes: summary.total_bytes,
            summary: format!(
                "Dry-run OK: {} file(s) validated for restore to `{}`.",
                summary.file_count,
                dst_root.display()
            ),
        });
    }

    fs::create_dir_all(dst_root).map_err(|e| {
        PortableOsError::StorageReadError(format!("Target root is not writable: {e}"))
    })?;

    // P0 Finding 3: Transactional staged restore — extract into a staging directory,
    // verify EVERY file's SHA-256 inside staging, and only THEN commit into dst_root!
    let stage_dir = dst_root.join(format!(".xivig-restore-stage-{}", unique_backup_nonce()));
    fs::create_dir_all(&stage_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!("Target staging dir is not writable: {e}"))
    })?;

    let extract_started = std::time::Instant::now();
    on_progress(BackupProgress {
        stage: "extract".to_string(),
        percent: 35.0,
        bytes_done: 0,
        total_bytes: summary.total_bytes,
        speed_mbps: None,
        eta_seconds: None,
        message: format!(
            "Extracting {} file(s) to staging directory…",
            summary.file_count
        ),
    });
    if let Err(err) = run_tar(&[
        "-xf".to_string(),
        zip_path.to_string_lossy().to_string(),
        "-C".to_string(),
        stage_dir.to_string_lossy().to_string(),
    ]) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(err);
    }
    let (extract_mbps, _) = calc_speed_eta(
        summary.total_bytes,
        summary.total_bytes,
        extract_started.elapsed().as_secs_f64(),
    );
    // Remove extracted manifest from staging so restored USB stays clean.
    let _ = fs::remove_file(stage_dir.join(BACKUP_MANIFEST_NAME));

    let mut verified_files = 0usize;
    let mut mismatched_files = Vec::new();
    let verification_status = if verify {
        let Some(ref m) = manifest else {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(PortableOsError::SafetyViolation(
                "Restore verification requested, but archive has no Xivig SHA-256 manifest (NotVerifiable). Uncheck verification to restore a plain ZIP."
                    .to_string(),
            ));
        };
        let total = m.files.len().max(1);
        let ver_started = std::time::Instant::now();
        let mut ver_bytes = 0u64;
        for (idx, (rel, entry)) in m.files.iter().enumerate() {
            // P0 Finding 4: Reject empty or malformed SHA-256 hashes — NEVER silently skip!
            let hash_ok =
                entry.sha256.len() == 64 && entry.sha256.chars().all(|c| c.is_ascii_hexdigit());
            if !hash_ok {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(PortableOsError::SafetyViolation(format!(
                    "Restore verification requested, but manifest entry `{rel}` has a missing or invalid SHA-256 hash (NotVerifiable)."
                )));
            }
            let full = validate_contained_destination(&stage_dir, rel).inspect_err(|_| {
                let _ = fs::remove_dir_all(&stage_dir);
            })?;
            let (speed_mbps, eta_seconds) = calc_speed_eta(
                ver_bytes,
                summary.total_bytes,
                ver_started.elapsed().as_secs_f64(),
            );
            on_progress(BackupProgress {
                stage: "verify".to_string(),
                percent: 65.0 + ((idx + 1) as f32 / total as f32) * 25.0,
                bytes_done: ver_bytes,
                total_bytes: summary.total_bytes,
                speed_mbps,
                eta_seconds,
                message: format!(
                    "Verifying staged ({}/{}) {rel}{}",
                    idx + 1,
                    m.files.len(),
                    format_rate_suffix(speed_mbps, eta_seconds)
                ),
            });
            match compute_sha256_hex(&full) {
                Ok(actual) if actual.eq_ignore_ascii_case(&entry.sha256) => {
                    verified_files += 1;
                }
                _ => {
                    if mismatched_files.len() < MAX_REPORTED_MISMATCHES {
                        mismatched_files.push(rel.clone());
                    }
                }
            }
            ver_bytes += entry.size;
        }
        if !mismatched_files.is_empty() || verified_files != m.files.len() {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(PortableOsError::SafetyViolation(format!(
                "Restore aborted before committing to `{}`: verified {}/{} file(s), {} mismatch(es) ({}).",
                dst_root.display(),
                verified_files,
                m.files.len(),
                mismatched_files.len(),
                mismatched_files.join(", ")
            )));
        }
        RestoreVerificationStatus::Verified
    } else {
        RestoreVerificationStatus::NotRequested
    };

    // P0 Findings 1 & 2: Write-ahead journaled transactional commit with strict rollback tracking!
    // Exact order per file:
    //   1. Append+fsync `intent` record to journal.jsonl
    //   2. Move original -> backup/ (if had_existing)
    //   3. Append+fsync `preserved` record
    //   4. Move staged replacement -> dst
    //   5. Append+fsync `committed` record
    // Only remove tx_dir AFTER final `tx-complete` record is fsynced!
    on_progress(BackupProgress::basic(
        "commit",
        93.0,
        format!(
            "Committing {} verified file(s) with write-ahead journal to `{}`…",
            summary.file_count,
            dst_root.display()
        ),
    ));
    let tx_dir = dst_root.join(format!(".xivig-restore-tx-{}", unique_backup_nonce()));
    let tx_backup_dir = tx_dir.join("backup");
    let journal_path = tx_dir.join("journal.jsonl");
    let mut journal_seq: u64 = 0;
    // (rel, had_existing, preserved, replacement_committed)
    let mut tx_entries: Vec<(String, bool, bool, bool)> = Vec::new();
    let mut tx_meta_for_rollback: Option<(RestoreTxMetadata, String, String)> = None;
    let commit_res = (|| -> Result<(), PortableOsError> {
        fs::create_dir_all(&tx_backup_dir).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed creating restore transaction dir `{}`: {e}",
                tx_backup_dir.display()
            ))
        })?;
        let (_, staged_files) = collect_backup_tree(&stage_dir)?;
        if staged_files.len() != summary.file_count {
            let found: Vec<&str> = staged_files.iter().map(|(r, _)| r.as_str()).collect();
            return Err(PortableOsError::SafetyViolation(format!(
                "Staged restore file count mismatch before commit (staged={}, archive={}, found={found:?}).",
                staged_files.len(),
                summary.file_count
            )));
        }
        // P1 Findings 1, 2 & 4: Compute pre-restore original & replacement hashes and persist
        // durable `tx-meta.json` BEFORE moving a single file!
        let mut orig_hashes = BTreeMap::new();
        let mut repl_hashes = BTreeMap::new();
        let mut expected_files = Vec::with_capacity(staged_files.len());
        for (rel, _) in &staged_files {
            expected_files.push(rel.clone());
            let src_p = validate_contained_destination(&stage_dir, rel)?;
            let dst_p = validate_contained_destination(dst_root, rel)?;
            if dst_p.is_file() {
                orig_hashes.insert(rel.clone(), compute_sha256_hex(&dst_p)?);
            }
            repl_hashes.insert(rel.clone(), compute_sha256_hex(&src_p)?);
        }
        let mut meta = tx_binding.cloned().unwrap_or_else(|| RestoreTxMetadata {
            operation_id: format!(
                "rst-local-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            ),
            target_root: dst_root.to_string_lossy().to_string(),
            ..RestoreTxMetadata::default()
        });
        meta.expected_files = expected_files;
        meta.original_hashes = orig_hashes;
        meta.replacement_hashes = repl_hashes;
        write_restore_tx_metadata(&tx_dir, &meta)?;
        let tx_dir_name = tx_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        // Create and flush initial empty WAL file so pre-write anchor binds real file hashes!
        {
            let jf = fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&journal_path)
                .map_err(|e| {
                    PortableOsError::StorageReadError(format!(
                        "Failed initializing WAL journal `{}`: {e}",
                        journal_path.display()
                    ))
                })?;
            jf.sync_all().map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Failed syncing initial WAL journal `{}`: {e}",
                    journal_path.display()
                ))
            })?;
        }
        let meta_sha = portableos_core::sha256_file_hex(&tx_dir.join(RESTORE_TX_META_FILE))?;
        let init_j_sha = portableos_core::sha256_file_hex(&journal_path)?;
        // P0-1: Persist authenticated off-volume anchor BEFORE touching a single destination file!
        on_anchor(&meta, &tx_dir_name, &meta_sha, &init_j_sha, None, "active")?;
        tx_meta_for_rollback = Some((meta.clone(), tx_dir_name.clone(), meta_sha.clone()));

        for (rel, _) in staged_files {
            let src = validate_contained_destination(&stage_dir, &rel)?;
            let dst = validate_contained_destination(dst_root, &rel)?;
            let had_existing = dst.exists();

            // 1. Two-phase WAL intent BEFORE touching dst!
            journal_seq += 1;
            let _ = append_wal_record_two_phase(
                &journal_path,
                &RestoreJournalRecord {
                    seq: journal_seq,
                    rel_path: rel.clone(),
                    had_existing,
                    state: "intent".to_string(),
                    detail: None,
                },
                &meta,
                &tx_dir_name,
                &meta_sha,
                "active",
                "active",
                on_anchor,
            )?;
            tx_entries.push((rel.clone(), had_existing, false, false));
            let idx = tx_entries.len() - 1;

            // 2. Preserve original without deleting it.
            if had_existing {
                let bak = validate_contained_destination(&tx_backup_dir, &rel)?;
                if let Some(parent) = bak.parent() {
                    fs::create_dir_all(parent).map_err(|e| {
                        PortableOsError::StorageReadError(format!(
                            "Failed creating tx backup folder `{}`: {e}",
                            parent.display()
                        ))
                    })?;
                }
                fs::rename(&dst, &bak).map_err(|e| {
                    PortableOsError::StorageReadError(format!(
                        "Failed preserving existing `{rel}` before commit: {e}"
                    ))
                })?;
                tx_entries[idx].2 = true;
                // 3. Two-phase WAL preserved!
                journal_seq += 1;
                let _ = append_wal_record_two_phase(
                    &journal_path,
                    &RestoreJournalRecord {
                        seq: journal_seq,
                        rel_path: rel.clone(),
                        had_existing: true,
                        state: "preserved".to_string(),
                        detail: None,
                    },
                    &meta,
                    &tx_dir_name,
                    &meta_sha,
                    "active",
                    "active",
                    on_anchor,
                )?;
            }

            // 4. Flush replacement data, move into place, flush again, then WAL commit!
            fsync_file_path(&src)?;
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    PortableOsError::StorageReadError(format!(
                        "Failed creating destination folder `{}`: {e}",
                        parent.display()
                    ))
                })?;
            }
            fs::rename(&src, &dst).map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Failed committing `{rel}` to `{}`: {e}",
                    dst_root.display()
                ))
            })?;
            fsync_file_path(&dst)?;
            tx_entries[idx].3 = true;

            // 5. Two-phase WAL committed!
            journal_seq += 1;
            let _ = append_wal_record_two_phase(
                &journal_path,
                &RestoreJournalRecord {
                    seq: journal_seq,
                    rel_path: rel,
                    had_existing,
                    state: "committed".to_string(),
                    detail: None,
                },
                &meta,
                &tx_dir_name,
                &meta_sha,
                "active",
                "active",
                on_anchor,
            )?;
        }
        // Final two-phase durable tx-complete record BEFORE deleting tx_dir!
        journal_seq += 1;
        let _ = append_wal_record_two_phase(
            &journal_path,
            &RestoreJournalRecord {
                seq: journal_seq,
                rel_path: String::new(),
                had_existing: false,
                state: "tx-complete".to_string(),
                detail: Some(format!("{} file(s) committed", tx_entries.len())),
            },
            &meta,
            &tx_dir_name,
            &meta_sha,
            "active",
            "completed",
            on_anchor,
        )?;
        Ok(())
    })();
    if let Err(commit_err) = commit_res {
        // P0 Finding 2: Journaled rollback state machine — every WAL write MUST flush!
        let mut rollback_errors = Vec::new();
        let mut write_rb_wal = |rec: &RestoreJournalRecord| -> Result<(), PortableOsError> {
            if let Some((ref meta, ref tx_dir_name, ref meta_sha)) = tx_meta_for_rollback {
                let _ = append_wal_record_two_phase(
                    &journal_path,
                    rec,
                    meta,
                    tx_dir_name,
                    meta_sha,
                    "recovery-required",
                    "recovery-required",
                    on_anchor,
                )?;
                Ok(())
            } else {
                append_wal_record(&journal_path, rec)
            }
        };
        for (rel, had_existing, preserved, replacement_committed) in tx_entries.iter().rev() {
            journal_seq += 1;
            if let Err(e) = write_rb_wal(&RestoreJournalRecord {
                seq: journal_seq,
                rel_path: rel.clone(),
                had_existing: *had_existing,
                state: "rollback-intent".to_string(),
                detail: None,
            }) {
                rollback_errors.push(format!("{rel} (wal rollback-intent): {e}"));
                continue;
            }
            let dst = match validate_contained_destination(dst_root, rel) {
                Ok(p) => p,
                Err(e) => {
                    rollback_errors.push(format!("{rel} (dst validate): {e}"));
                    continue;
                }
            };
            if *replacement_committed {
                if let Err(e) = fs::remove_file(&dst) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        rollback_errors.push(format!("{rel} (remove replacement): {e}"));
                        continue;
                    }
                }
                journal_seq += 1;
                if let Err(e) = write_rb_wal(&RestoreJournalRecord {
                    seq: journal_seq,
                    rel_path: rel.clone(),
                    had_existing: *had_existing,
                    state: "replacement-removed".to_string(),
                    detail: None,
                }) {
                    rollback_errors.push(format!("{rel} (wal replacement-removed): {e}"));
                    continue;
                }
            }
            if *had_existing && *preserved {
                match validate_contained_destination(&tx_backup_dir, rel) {
                    Ok(bak) => {
                        if let Err(e) = fs::rename(&bak, &dst) {
                            rollback_errors.push(format!("{rel} (restore original): {e}"));
                            continue;
                        }
                        journal_seq += 1;
                        if let Err(e) = write_rb_wal(&RestoreJournalRecord {
                            seq: journal_seq,
                            rel_path: rel.clone(),
                            had_existing: true,
                            state: "original-restored".to_string(),
                            detail: None,
                        }) {
                            rollback_errors.push(format!("{rel} (wal original-restored): {e}"));
                            continue;
                        }
                    }
                    Err(e) => {
                        rollback_errors.push(format!("{rel} (bak validate): {e}"));
                        continue;
                    }
                }
            }
            journal_seq += 1;
            if let Err(e) = write_rb_wal(&RestoreJournalRecord {
                seq: journal_seq,
                rel_path: rel.clone(),
                had_existing: *had_existing,
                state: "rollback-complete".to_string(),
                detail: None,
            }) {
                rollback_errors.push(format!("{rel} (wal rollback-complete): {e}"));
            }
        }
        let stage_cleanup_err = fs::remove_dir_all(&stage_dir).err();
        if rollback_errors.is_empty() && stage_cleanup_err.is_none() {
            if let Err(e) = fs::remove_dir_all(&tx_dir) {
                return Err(PortableOsError::StorageReadError(format!(
                    "RecoveryRequired: rollback succeeded, but cleanup of `{}` failed: {e}",
                    tx_dir.display()
                )));
            }
            return Err(PortableOsError::StorageReadError(format!(
                "Restore commit failed and was rolled back cleanly: {commit_err}"
            )));
        }
        if let Some(e) = stage_cleanup_err {
            rollback_errors.push(format!("cleanup stage_dir: {e}"));
        }
        return Err(PortableOsError::StorageReadError(format!(
            "RecoveryRequired: restore commit failed ({commit_err}). Rollback errors: {}. Preserved originals & WAL retained in `{}`.",
            rollback_errors.join("; "),
            tx_dir.display()
        )));
    }
    // P0 Finding 4: Check cleanup results explicitly — never silently swallow errors!
    let mut cleanup_warnings = Vec::new();
    if let Err(e) = fs::remove_dir_all(&stage_dir) {
        cleanup_warnings.push(format!("stage dir `{}`: {e}", stage_dir.display()));
    }
    if let Err(e) = fs::remove_dir_all(&tx_dir) {
        cleanup_warnings.push(format!("tx dir `{}`: {e}", tx_dir.display()));
    }
    if !cleanup_warnings.is_empty() {
        return Err(PortableOsError::StorageReadError(format!(
            "CompletedWithCleanupRequired: restore committed and tx-complete flushed, but cleanup failed ({}).",
            cleanup_warnings.join("; ")
        )));
    }

    on_progress(BackupProgress {
        stage: "complete".to_string(),
        percent: 100.0,
        bytes_done: summary.total_bytes,
        total_bytes: summary.total_bytes,
        speed_mbps: extract_mbps,
        eta_seconds: Some(0),
        message: format!(
            "Restore completed ({} file(s)){}.",
            summary.file_count,
            format_rate_suffix(extract_mbps, None)
        ),
    });

    Ok(BackupRestoreReport {
        archive_path: summary.archive_path,
        target_root: dst_root.to_string_lossy().to_string(),
        dry_run: false,
        restored_files: summary.file_count,
        verified_files,
        verification_status,
        mismatched_files: mismatched_files.clone(),
        total_bytes: summary.total_bytes,
        summary: if verification_status == RestoreVerificationStatus::Verified {
            format!(
                "Restored {} file(s) to `{}` ({} SHA-256 verified, transactional commit).",
                summary.file_count,
                dst_root.display(),
                verified_files
            )
        } else {
            format!(
                "Restored {} file(s) to `{}` (unverified — no SHA-256 check requested).",
                summary.file_count,
                dst_root.display()
            )
        },
    })
}

/// Result returned after fast direct drive-to-drive file cloning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FastCloneReport {
    pub source_root: String,
    pub target_root: String,
    pub dry_run: bool,
    pub copied_files: usize,
    pub verified_files: usize,
    pub mismatched_files: Vec<String>,
    pub total_bytes: u64,
    pub summary: String,
}

/// Directly clones all safe readable files from `src_root` to `dst_root` (skips empty space),
/// staging each file as `<name>.copying` before atomic rename, with optional SHA-256 verification.
pub fn clone_drive_files_root<F>(
    src_root: &Path,
    dst_root: &Path,
    verify: bool,
    dry_run: bool,
    mut on_progress: F,
) -> Result<FastCloneReport, PortableOsError>
where
    F: FnMut(BackupProgress),
{
    let src_norm = src_root.to_string_lossy().to_ascii_lowercase();
    let dst_norm = dst_root.to_string_lossy().to_ascii_lowercase();
    if src_norm.trim_end_matches(['\\', '/']) == dst_norm.trim_end_matches(['\\', '/']) {
        return Err(PortableOsError::InvalidInput(
            "Source and destination drives cannot be the same.".to_string(),
        ));
    }

    on_progress(BackupProgress::basic(
        "scan",
        5.0,
        format!("Scanning files on `{}`…", src_root.display()),
    ));
    let (total_bytes, files) = collect_backup_tree(src_root)?;

    if dry_run {
        on_progress(BackupProgress::basic(
            "complete",
            100.0,
            format!(
                "[DRY RUN] Would copy {} file(s) ({:.2} MiB) from `{}` → `{}`.",
                files.len(),
                total_bytes as f64 / (1024.0 * 1024.0),
                src_root.display(),
                dst_root.display()
            ),
        ));
        return Ok(FastCloneReport {
            source_root: src_root.to_string_lossy().to_string(),
            target_root: dst_root.to_string_lossy().to_string(),
            dry_run: true,
            copied_files: files.len(),
            verified_files: 0,
            mismatched_files: Vec::new(),
            total_bytes,
            summary: format!(
                "Dry-run OK: {} file(s) ({:.2} MiB) ready to clone to `{}`.",
                files.len(),
                total_bytes as f64 / (1024.0 * 1024.0),
                dst_root.display()
            ),
        });
    }

    fs::create_dir_all(dst_root).map_err(|e| {
        PortableOsError::StorageReadError(format!("Target drive is not writable: {e}"))
    })?;

    let clone_started = std::time::Instant::now();
    let mut last_emit = clone_started
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or(clone_started);
    let mut copied_bytes = 0u64;
    let mut verified_files = 0usize;
    let mut mismatched_files = Vec::new();
    let total_files = files.len().max(1);

    for (idx, (rel, _sz)) in files.iter().enumerate() {
        let src_file = src_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let dst_file = dst_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = dst_file.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                PortableOsError::StorageReadError(format!("Failed creating directory: {e}"))
            })?;
        }
        let stage_file = dst_file.with_file_name(format!(
            "{}.copying",
            dst_file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
        ));

        let copy_res = (|| -> Result<u64, std::io::Error> {
            use std::io::Write as _;
            let mut reader = File::open(&src_file)?;
            let mut writer = File::create(&stage_file)?;
            let mut buf = vec![0u8; 4 * 1024 * 1024];
            let mut n_total = 0u64;
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
                n_total += n as u64;
                let now = std::time::Instant::now();
                if now.duration_since(last_emit).as_millis() >= 200 {
                    last_emit = now;
                    let done_so_far = copied_bytes + n_total;
                    let (speed_mbps, eta_seconds) = calc_speed_eta(
                        done_so_far,
                        total_bytes,
                        now.duration_since(clone_started).as_secs_f64(),
                    );
                    let frac = if total_bytes > 0 {
                        (done_so_far as f32 / total_bytes as f32).clamp(0.0, 1.0)
                    } else {
                        (idx + 1) as f32 / total_files as f32
                    };
                    on_progress(BackupProgress {
                        stage: "clone".to_string(),
                        percent: 8.0 + frac * (if verify { 60.0 } else { 88.0 }),
                        bytes_done: done_so_far,
                        total_bytes,
                        speed_mbps,
                        eta_seconds,
                        message: format!(
                            "Copying ({}/{}) {rel}{}",
                            idx + 1,
                            files.len(),
                            format_rate_suffix(speed_mbps, eta_seconds)
                        ),
                    });
                }
            }
            writer.flush()?;
            let _ = writer.sync_all();
            drop(writer);
            let _ = fs::remove_file(&dst_file);
            fs::rename(&stage_file, &dst_file)?;
            Ok(n_total)
        })();

        match copy_res {
            Ok(n) => copied_bytes += n,
            Err(err) => {
                let _ = fs::remove_file(&stage_file);
                return Err(PortableOsError::StorageReadError(format!(
                    "Failed copying `{rel}`: {err}"
                )));
            }
        }
    }

    if verify {
        let ver_started = std::time::Instant::now();
        let mut ver_bytes = 0u64;
        for (idx, (rel, sz)) in files.iter().enumerate() {
            let src_file = src_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            let dst_file = dst_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            let (speed_mbps, eta_seconds) =
                calc_speed_eta(ver_bytes, total_bytes, ver_started.elapsed().as_secs_f64());
            on_progress(BackupProgress {
                stage: "verify".to_string(),
                percent: 70.0 + ((idx + 1) as f32 / total_files as f32) * 28.0,
                bytes_done: ver_bytes,
                total_bytes,
                speed_mbps,
                eta_seconds,
                message: format!(
                    "Verifying ({}/{}) {rel}{}",
                    idx + 1,
                    files.len(),
                    format_rate_suffix(speed_mbps, eta_seconds)
                ),
            });
            let src_hash = compute_sha256_hex(&src_file)?;
            let dst_hash = compute_sha256_hex(&dst_file)?;
            if src_hash == dst_hash {
                verified_files += 1;
            } else {
                mismatched_files.push(rel.clone());
            }
            ver_bytes += *sz;
        }
    }

    let (avg_mbps, _) = calc_speed_eta(
        copied_bytes,
        copied_bytes,
        clone_started.elapsed().as_secs_f64(),
    );
    let summary = if mismatched_files.is_empty() {
        format!(
            "Cloned {} file(s) ({:.2} MiB) to `{}`{}{}.",
            files.len(),
            copied_bytes as f64 / (1024.0 * 1024.0),
            dst_root.display(),
            format_rate_suffix(avg_mbps, None),
            if verify {
                format!(" — {verified_files} SHA-256 verified")
            } else {
                String::new()
            }
        )
    } else {
        format!(
            "Cloned {} file(s) with {} checksum mismatch(es) — check target drive/cable.",
            files.len(),
            mismatched_files.len()
        )
    };

    on_progress(BackupProgress {
        stage: "complete".to_string(),
        percent: 100.0,
        bytes_done: copied_bytes,
        total_bytes: copied_bytes,
        speed_mbps: avg_mbps,
        eta_seconds: Some(0),
        message: summary.clone(),
    });

    Ok(FastCloneReport {
        source_root: src_root.to_string_lossy().to_string(),
        target_root: dst_root.to_string_lossy().to_string(),
        dry_run: false,
        copied_files: files.len(),
        verified_files,
        mismatched_files,
        total_bytes: copied_bytes,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("xivig-bk-test-{tag}-{}", unique_backup_nonce()));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn fast_clone_copies_and_verifies_files_between_roots() {
        let src = temp_dir("clone-src");
        let dst = temp_dir("clone-dst");
        fs::create_dir_all(src.join("XIVIG").join("System-Tools")).unwrap();
        fs::write(
            src.join("XIVIG").join("System-Tools").join("tool.iso"),
            b"ISO-DATA-999",
        )
        .unwrap();
        fs::write(src.join("README.txt"), b"hello").unwrap();

        assert!(clone_drive_files_root(&src, &src, true, false, |_| {}).is_err());

        let rep = clone_drive_files_root(&src, &dst, true, false, |_| {}).unwrap();
        assert_eq!(rep.copied_files, 2);
        assert_eq!(rep.verified_files, 2);
        assert!(rep.mismatched_files.is_empty());
        assert_eq!(
            fs::read(dst.join("XIVIG").join("System-Tools").join("tool.iso")).unwrap(),
            b"ISO-DATA-999"
        );

        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn verbose_listing_parser_rejects_symlinks_hardlinks_and_devices() {
        let ok = parse_bsdtar_verbose_line(
            "-rw-r--r--  0 0      0          512 Dec 04 16:30 XIVIG/Tiny-Distros/boot.iso",
        )
        .unwrap();
        assert_eq!(ok.0, '-');
        assert_eq!(ok.1, 512);
        assert_eq!(ok.2, "XIVIG/Tiny-Distros/boot.iso");

        let sym = parse_bsdtar_verbose_line(
            "lrwxrwxrwx  0 0      0            0 Dec 04 16:30 evil -> C:/Windows/System32",
        )
        .unwrap();
        assert_eq!(sym.0, 'l');

        let hl = parse_bsdtar_verbose_line(
            "hrw-r--r--  0 0      0            0 Dec 04 16:30 evil link to other.txt",
        )
        .unwrap();
        assert_eq!(hl.0, 'h');

        let dev =
            parse_bsdtar_verbose_line("brw-r--r--  0 0      0            0 Dec 04 16:30 dev/sda")
                .unwrap();
        assert_eq!(dev.0, 'b');
    }

    #[test]
    fn backup_inspect_and_restore_round_trip_with_sha256() {
        let src = temp_dir("src");
        let dst_zip_dir = temp_dir("zip");
        let restore_dir = temp_dir("restore");
        fs::create_dir_all(src.join("XIVIG").join("Linux-ISOs")).unwrap();
        fs::create_dir_all(src.join("ventoy")).unwrap();
        fs::write(src.join("ventoy").join("ventoy.json"), b"{}").unwrap();
        fs::write(
            src.join("XIVIG").join("Linux-ISOs").join("demo.iso"),
            b"HELLO-XIVIG-BACKUP-CONTENT",
        )
        .unwrap();

        let zip_path = dst_zip_dir.join("test-backup.zip");
        let create =
            create_drive_backup_root(&src, &zip_path, "XIVIG", "EXFAT", true, false, |_| {})
                .unwrap();
        assert_eq!(create.file_count, 2);
        assert!(create.verified);
        assert!(create.has_ventoy);
        assert!(create.has_xivig);

        let (summary, manifest) = inspect_zip_backup(&zip_path).unwrap();
        assert_eq!(summary.format, BACKUP_FORMAT_V1);
        assert_eq!(summary.file_count, 2);
        assert!(manifest.is_some());

        let restore =
            restore_drive_backup_root(&zip_path, &restore_dir, true, false, |_| {}).unwrap();
        assert_eq!(restore.restored_files, 2);
        assert_eq!(restore.verified_files, 2);
        assert!(restore.mismatched_files.is_empty());
        assert!(!restore_dir.join(BACKUP_MANIFEST_NAME).exists());
        let demo_path = restore_dir
            .join("XIVIG")
            .join("Linux-ISOs")
            .join("demo.iso");
        let demo_bytes = fs::read(&demo_path).unwrap_or_else(|e| {
            let tree = collect_backup_tree(&restore_dir);
            panic!(
                "failed reading restored `{}` ({e}); restore_dir tree={tree:?}",
                demo_path.display()
            );
        });
        assert_eq!(demo_bytes, b"HELLO-XIVIG-BACKUP-CONTENT");

        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst_zip_dir);
        let _ = fs::remove_dir_all(&restore_dir);
    }

    /// Minimal pure-Rust stored (method 0) ZIP builder strictly for adversarial security tests.
    fn write_test_stored_zip(path: &Path, entries: &[(&str, &[u8])]) {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xffff_ffffu32;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let nb = name.as_bytes();
            let crc = crc32(data);
            let sz = data.len() as u32;
            let offset = out.len() as u32;

            // Local file header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method: store
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&sz.to_le_bytes());
            out.extend_from_slice(&sz.to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(nb);
            out.extend_from_slice(data);

            // Central directory header
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&0u16.to_le_bytes()); // flags
            cd.extend_from_slice(&0u16.to_le_bytes()); // method
            cd.extend_from_slice(&0u16.to_le_bytes()); // time
            cd.extend_from_slice(&0u16.to_le_bytes()); // date
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&sz.to_le_bytes());
            cd.extend_from_slice(&sz.to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk
            cd.extend_from_slice(&0u16.to_le_bytes()); // int attrs
            cd.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        let count = entries.len() as u16;
        out.extend_from_slice(&cd);
        // End of central directory
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        fs::write(path, out).unwrap();
    }

    #[test]
    fn rejects_adversarial_traversal_duplicate_corrupt_and_mismatched_archives() {
        let dir = temp_dir("adv");
        let dst = temp_dir("adv-dst");

        // 1. Path traversal entry rejected before extraction.
        let evil_zip = dir.join("evil-traversal.zip");
        write_test_stored_zip(&evil_zip, &[("../escaped.txt", b"pwned")]);
        assert!(restore_drive_backup_root(&evil_zip, &dst, true, false, |_| {}).is_err());
        assert!(!dst.parent().unwrap().join("escaped.txt").exists());

        // 2. Duplicate normalized paths (case-insensitive on Windows).
        let dup_zip = dir.join("dup.zip");
        write_test_stored_zip(
            &dup_zip,
            &[("XIVIG/file.txt", b"one"), ("xivig/FILE.TXT", b"two")],
        );
        assert!(inspect_zip_backup(&dup_zip).is_err());

        // 3. Corrupted payload fails SHA-256 verification inside staging without committing.
        let corrupt_zip = dir.join("corrupt.zip");
        let mut files = BTreeMap::new();
        files.insert(
            "XIVIG/data.bin".to_string(),
            BackupFileEntry {
                size: 5,
                sha256: "0000000000000000000000000000000000000000000000000000000000000000"
                    .to_string(),
            },
        );
        let manifest = BackupManifest {
            format: BACKUP_FORMAT_V1.to_string(),
            label: "XIVIG".to_string(),
            fs: "EXFAT".to_string(),
            has_ventoy: false,
            has_xivig: true,
            file_count: 1,
            total_bytes: 5,
            files,
        };
        let m_bytes = serde_json::to_vec(&manifest).unwrap();
        write_test_stored_zip(
            &corrupt_zip,
            &[
                (BACKUP_MANIFEST_NAME, &m_bytes),
                ("XIVIG/data.bin", b"HELLO"),
            ],
        );
        assert!(restore_drive_backup_root(&corrupt_zip, &dst, true, false, |_| {}).is_err());
        assert!(!dst.join("XIVIG").join("data.bin").exists());

        // 4. Extra unlisted archive file vs manifest rejected.
        let extra_zip = dir.join("extra.zip");
        write_test_stored_zip(
            &extra_zip,
            &[
                (BACKUP_MANIFEST_NAME, &m_bytes),
                ("XIVIG/data.bin", b"HELLO"),
                ("XIVIG/sneaky.bin", b"EXTRA"),
            ],
        );
        assert!(inspect_zip_backup(&extra_zip).is_err());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn previews_restore_conflicts_and_records_structured_verification() {
        let src = temp_dir("cf-src");
        let zip_dir = temp_dir("cf-zip");
        let dst = temp_dir("cf-dst");
        fs::create_dir_all(src.join("XIVIG")).unwrap();
        fs::create_dir_all(dst.join("XIVIG")).unwrap();
        fs::write(src.join("XIVIG/a.txt"), b"alpha").unwrap();
        fs::write(src.join("XIVIG/b.txt"), b"beta").unwrap();
        fs::write(dst.join("XIVIG/a.txt"), b"existing").unwrap();

        let zip = zip_dir.join("bk.zip");
        let report =
            create_drive_backup_root(&src, &zip, "XIVIG", "EXFAT", true, false, |_| {}).unwrap();
        assert!(report.verified);
        assert_eq!(
            report.verification,
            BackupVerification::Verified {
                files_checked: 2,
                bytes_checked: 9,
            }
        );

        let conflicts = preview_restore_conflicts(&zip, &dst).unwrap();
        assert_eq!(conflicts.total_archive_files, 2);
        assert_eq!(conflicts.conflicting_count, 1);
        assert_eq!(conflicts.conflicting_paths, vec!["XIVIG/a.txt"]);
        assert!(!conflicts.truncated);

        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&zip_dir);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn restore_rejects_empty_hashes_and_plain_zip_when_verify_requested() {
        let dir = temp_dir("nv");
        let dst = temp_dir("nv-dst");

        let plain = dir.join("plain.zip");
        write_test_stored_zip(&plain, &[("XIVIG/a.txt", b"hello")]);
        assert!(restore_drive_backup_root(&plain, &dst, true, false, |_| {}).is_err());

        let empty_zip = dir.join("empty-hash.zip");
        let mut files = BTreeMap::new();
        files.insert(
            "XIVIG/a.txt".to_string(),
            BackupFileEntry {
                size: 5,
                sha256: String::new(),
            },
        );
        let manifest = BackupManifest {
            format: BACKUP_FORMAT_V1.to_string(),
            label: "XIVIG".to_string(),
            fs: "EXFAT".to_string(),
            has_ventoy: false,
            has_xivig: true,
            file_count: 1,
            total_bytes: 5,
            files,
        };
        let mb = serde_json::to_vec(&manifest).unwrap();
        write_test_stored_zip(
            &empty_zip,
            &[(BACKUP_MANIFEST_NAME, &mb), ("XIVIG/a.txt", b"hello")],
        );
        assert!(restore_drive_backup_root(&empty_zip, &dst, true, false, |_| {}).is_err());
        assert!(!dst.join("XIVIG/a.txt").exists());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn recovers_originals_from_interrupted_restore_wal_at_every_boundary() {
        // Boundary A: Crash after `preserved` (original moved to backup/, replacement not written yet).
        let dst_a = temp_dir("wal-a");
        let tx_a = dst_a.join(".xivig-restore-tx-100");
        fs::create_dir_all(tx_a.join("backup/XIVIG")).unwrap();
        fs::write(tx_a.join("backup/XIVIG/orig.txt"), b"ORIGINAL-A").unwrap();
        let jp_a = tx_a.join("journal.jsonl");
        append_wal_record(
            &jp_a,
            &RestoreJournalRecord {
                seq: 1,
                rel_path: "XIVIG/orig.txt".to_string(),
                had_existing: true,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        append_wal_record(
            &jp_a,
            &RestoreJournalRecord {
                seq: 2,
                rel_path: "XIVIG/orig.txt".to_string(),
                had_existing: true,
                state: "preserved".to_string(),
                detail: None,
            },
        )
        .unwrap();
        let found_a = scan_incomplete_restore_transactions(&dst_a).unwrap();
        assert_eq!(found_a.len(), 1);
        let recovered_a = recover_restore_transaction(&dst_a, &found_a[0]).unwrap();
        assert_eq!(recovered_a, 1);
        assert_eq!(
            fs::read(dst_a.join("XIVIG/orig.txt")).unwrap(),
            b"ORIGINAL-A"
        );
        assert!(scan_incomplete_restore_transactions(&dst_a)
            .unwrap()
            .is_empty());

        // Boundary B: Crash after `committed` (replacement written + new file added, no `tx-complete`).
        let dst_b = temp_dir("wal-b");
        let tx_b = dst_b.join(".xivig-restore-tx-200");
        fs::create_dir_all(tx_b.join("backup/XIVIG")).unwrap();
        fs::create_dir_all(dst_b.join("XIVIG")).unwrap();
        fs::write(tx_b.join("backup/XIVIG/orig.txt"), b"ORIGINAL-B").unwrap();
        fs::write(dst_b.join("XIVIG/orig.txt"), b"NEW-REPLACEMENT").unwrap();
        fs::write(dst_b.join("XIVIG/added.txt"), b"NEW-FILE").unwrap();
        let jp_b = tx_b.join("journal.jsonl");
        for (seq, rel, had, st) in [
            (1, "XIVIG/orig.txt", true, "intent"),
            (2, "XIVIG/orig.txt", true, "preserved"),
            (3, "XIVIG/orig.txt", true, "committed"),
            (4, "XIVIG/added.txt", false, "intent"),
            (5, "XIVIG/added.txt", false, "committed"),
        ] {
            append_wal_record(
                &jp_b,
                &RestoreJournalRecord {
                    seq,
                    rel_path: rel.to_string(),
                    had_existing: had,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        let recovered_b = recover_restore_transaction(&dst_b, &tx_b).unwrap();
        assert_eq!(recovered_b, 2);
        assert_eq!(
            fs::read(dst_b.join("XIVIG/orig.txt")).unwrap(),
            b"ORIGINAL-B"
        );
        assert!(!dst_b.join("XIVIG/added.txt").exists());
        assert!(!tx_b.exists());

        let _ = fs::remove_dir_all(&dst_a);
        let _ = fs::remove_dir_all(&dst_b);
    }

    #[test]
    fn recovers_when_crash_occurs_after_backup_rename_before_preserved_record_and_rejects_corrupt_wal(
    ) {
        // P0 Finding 1 crash window: `intent` flushed, original moved to backup/, NO `preserved` record yet!
        let dst = temp_dir("wal-gap");
        let tx = dst.join(".xivig-restore-tx-gap");
        fs::create_dir_all(tx.join("backup/XIVIG")).unwrap();
        fs::write(tx.join("backup/XIVIG/critical.dat"), b"MUST-SURVIVE").unwrap();
        let jp = tx.join("journal.jsonl");
        append_wal_record(
            &jp,
            &RestoreJournalRecord {
                seq: 1,
                rel_path: "XIVIG/critical.dat".to_string(),
                had_existing: true,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        let count = recover_restore_transaction(&dst, &tx).unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            fs::read(dst.join("XIVIG/critical.dat")).unwrap(),
            b"MUST-SURVIVE"
        );
        assert!(!tx.exists());

        // P1 Finding 9: Corrupt/non-monotonic WAL & unknown state MUST fail closed & keep tx dir!
        let bad_dst = temp_dir("wal-bad");
        let bad_tx = bad_dst.join(".xivig-restore-tx-bad");
        fs::create_dir_all(&bad_tx).unwrap();
        let bad_jp = bad_tx.join("journal.jsonl");
        append_wal_record(
            &bad_jp,
            &RestoreJournalRecord {
                seq: 5,
                rel_path: "XIVIG/a.txt".to_string(),
                had_existing: true,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        append_wal_record(
            &bad_jp,
            &RestoreJournalRecord {
                seq: 5,
                rel_path: "XIVIG/a.txt".to_string(),
                had_existing: true,
                state: "bogus-state".to_string(),
                detail: None,
            },
        )
        .unwrap();
        assert!(recover_restore_transaction(&bad_dst, &bad_tx).is_err());
        assert!(bad_tx.exists());

        let _ = fs::remove_dir_all(&dst);
        let _ = fs::remove_dir_all(&bad_dst);
    }

    #[test]
    fn restore_wal_all_eight_crash_injection_boundaries_and_contradictory_journals() {
        // [1/8] After intent flushed, before original is moved: dst intact, tx cleaned up.
        let d1 = temp_dir("ci-1");
        let t1 = d1.join(".xivig-restore-tx-1");
        fs::create_dir_all(d1.join("XIVIG")).unwrap();
        fs::create_dir_all(t1.join("backup")).unwrap();
        fs::write(d1.join("XIVIG/keep.txt"), b"ORIG-1").unwrap();
        fs::write(d1.join("XIVIG/unrelated.txt"), b"UNRELATED").unwrap();
        append_wal_record(
            &t1.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 1,
                rel_path: "XIVIG/keep.txt".to_string(),
                had_existing: true,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        assert_eq!(recover_restore_transaction(&d1, &t1).unwrap(), 0);
        assert_eq!(fs::read(d1.join("XIVIG/keep.txt")).unwrap(), b"ORIG-1");
        assert_eq!(
            fs::read(d1.join("XIVIG/unrelated.txt")).unwrap(),
            b"UNRELATED"
        );
        assert!(!t1.exists());

        // [2/8] After original moved to backup, before preserved record.
        let d2 = temp_dir("ci-2");
        let t2 = d2.join(".xivig-restore-tx-2");
        fs::create_dir_all(t2.join("backup/XIVIG")).unwrap();
        fs::write(t2.join("backup/XIVIG/keep.txt"), b"ORIG-2").unwrap();
        append_wal_record(
            &t2.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 1,
                rel_path: "XIVIG/keep.txt".to_string(),
                had_existing: true,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        assert_eq!(recover_restore_transaction(&d2, &t2).unwrap(), 1);
        assert_eq!(fs::read(d2.join("XIVIG/keep.txt")).unwrap(), b"ORIG-2");
        assert!(!t2.exists());

        // [3/8] After preserved record, before replacement move.
        let d3 = temp_dir("ci-3");
        let t3 = d3.join(".xivig-restore-tx-3");
        fs::create_dir_all(t3.join("backup/XIVIG")).unwrap();
        fs::write(t3.join("backup/XIVIG/keep.txt"), b"ORIG-3").unwrap();
        for (seq, st) in [(1, "intent"), (2, "preserved")] {
            append_wal_record(
                &t3.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/keep.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert_eq!(recover_restore_transaction(&d3, &t3).unwrap(), 1);
        assert_eq!(fs::read(d3.join("XIVIG/keep.txt")).unwrap(), b"ORIG-3");
        assert!(!t3.exists());

        // [4/8] After replacement move, before committed record -> RecoveryRequired, backup & tx retained!
        let d4 = temp_dir("ci-4");
        let t4 = d4.join(".xivig-restore-tx-4");
        fs::create_dir_all(d4.join("XIVIG")).unwrap();
        fs::create_dir_all(t4.join("backup/XIVIG")).unwrap();
        fs::write(t4.join("backup/XIVIG/keep.txt"), b"ORIG-4").unwrap();
        fs::write(d4.join("XIVIG/keep.txt"), b"UNRECORDED-REPLACEMENT").unwrap();
        for (seq, st) in [(1, "intent"), (2, "preserved")] {
            append_wal_record(
                &t4.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/keep.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        let err4 = recover_restore_transaction(&d4, &t4).unwrap_err();
        assert!(err4.to_string().contains("RecoveryRequired"));
        assert!(t4.exists());
        assert_eq!(
            fs::read(t4.join("backup/XIVIG/keep.txt")).unwrap(),
            b"ORIG-4"
        );
        // Also ensure inspect_restore_transaction flags it without deleting anything.
        let sum4 = inspect_restore_transaction(&d4, &t4);
        assert!(sum4.journal_valid);
        assert!(!sum4.tx_completed);
        assert_eq!(sum4.affected_files, 1);

        // [5/8] After committed record, before next file (plus new unrecorded partial file!).
        let d5 = temp_dir("ci-5");
        let t5 = d5.join(".xivig-restore-tx-5");
        fs::create_dir_all(d5.join("XIVIG")).unwrap();
        fs::create_dir_all(t5.join("backup/XIVIG")).unwrap();
        fs::write(t5.join("backup/XIVIG/first.txt"), b"ORIG-5").unwrap();
        fs::write(d5.join("XIVIG/first.txt"), b"NEW-5").unwrap();
        fs::write(d5.join("XIVIG/second.txt"), b"PARTIAL-NEW").unwrap();
        for (seq, rel, had, st) in [
            (1, "XIVIG/first.txt", true, "intent"),
            (2, "XIVIG/first.txt", true, "preserved"),
            (3, "XIVIG/first.txt", true, "committed"),
            (4, "XIVIG/second.txt", false, "intent"),
        ] {
            append_wal_record(
                &t5.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: rel.to_string(),
                    had_existing: had,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert_eq!(recover_restore_transaction(&d5, &t5).unwrap(), 2);
        assert_eq!(fs::read(d5.join("XIVIG/first.txt")).unwrap(), b"ORIG-5");
        assert!(!d5.join("XIVIG/second.txt").exists());
        assert!(!t5.exists());

        // [6/8] During rollback after replacement-removed (bak exists, dst missing).
        let d6 = temp_dir("ci-6");
        let t6 = d6.join(".xivig-restore-tx-6");
        fs::create_dir_all(t6.join("backup/XIVIG")).unwrap();
        fs::write(t6.join("backup/XIVIG/keep.txt"), b"ORIG-6").unwrap();
        for (seq, st) in [
            (1, "intent"),
            (2, "preserved"),
            (3, "committed"),
            (4, "rollback-intent"),
            (5, "replacement-removed"),
        ] {
            append_wal_record(
                &t6.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/keep.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert_eq!(recover_restore_transaction(&d6, &t6).unwrap(), 1);
        assert_eq!(fs::read(d6.join("XIVIG/keep.txt")).unwrap(), b"ORIG-6");
        assert!(!t6.exists());

        // [7/8] After original-restored, before rollback-complete (bak moved back, dst holds orig).
        let d7 = temp_dir("ci-7");
        let t7 = d7.join(".xivig-restore-tx-7");
        fs::create_dir_all(d7.join("XIVIG")).unwrap();
        fs::create_dir_all(t7.join("backup/XIVIG")).unwrap();
        fs::write(d7.join("XIVIG/keep.txt"), b"ORIG-7").unwrap();
        for (seq, st) in [
            (1, "intent"),
            (2, "preserved"),
            (3, "committed"),
            (4, "rollback-intent"),
            (5, "replacement-removed"),
            (6, "original-restored"),
        ] {
            append_wal_record(
                &t7.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/keep.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert_eq!(recover_restore_transaction(&d7, &t7).unwrap(), 0);
        assert_eq!(fs::read(d7.join("XIVIG/keep.txt")).unwrap(), b"ORIG-7");
        assert!(!t7.exists());

        // [8/8] After tx-complete record, before tx dir cleanup: requires matching tx-meta.json & hashes!
        let d8 = temp_dir("ci-8");
        let t8 = d8.join(".xivig-restore-tx-8");
        fs::create_dir_all(d8.join("XIVIG")).unwrap();
        fs::create_dir_all(t8.join("backup")).unwrap();
        fs::write(d8.join("XIVIG/keep.txt"), b"COMMITTED-8").unwrap();
        let h8 = compute_sha256_hex(&d8.join("XIVIG/keep.txt")).unwrap();
        let mut r8 = BTreeMap::new();
        r8.insert("XIVIG/keep.txt".to_string(), h8);
        write_restore_tx_metadata(
            &t8,
            &RestoreTxMetadata {
                operation_id: "rst-8".to_string(),
                target_root: d8.to_string_lossy().to_string(),
                disk_unique_id: "UID-8".to_string(),
                disk_serial: Some("SER-8".to_string()),
                disk_capacity_bytes: 1024,
                expected_files: vec!["XIVIG/keep.txt".to_string()],
                replacement_hashes: r8,
                ..RestoreTxMetadata::default()
            },
        )
        .unwrap();
        for (seq, rel, had, st) in [
            (1, "XIVIG/keep.txt", true, "intent"),
            (2, "XIVIG/keep.txt", true, "preserved"),
            (3, "XIVIG/keep.txt", true, "committed"),
            (4, "", false, "tx-complete"),
        ] {
            append_wal_record(
                &t8.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: rel.to_string(),
                    had_existing: had,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert_eq!(recover_restore_transaction(&d8, &t8).unwrap(), 0);
        assert_eq!(fs::read(d8.join("XIVIG/keep.txt")).unwrap(), b"COMMITTED-8");
        assert!(!t8.exists());

        // Contradictory journal checks: had_existing flip & record after tx-complete & vanished backup.
        let dc = temp_dir("ci-bad");
        let tc = dc.join(".xivig-restore-tx-flip");
        fs::create_dir_all(&tc).unwrap();
        append_wal_record(
            &tc.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 1,
                rel_path: "XIVIG/a.txt".to_string(),
                had_existing: true,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        append_wal_record(
            &tc.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 2,
                rel_path: "XIVIG/a.txt".to_string(),
                had_existing: false,
                state: "committed".to_string(),
                detail: None,
            },
        )
        .unwrap();
        assert!(recover_restore_transaction(&dc, &tc).is_err());
        assert!(tc.exists());

        let ta = dc.join(".xivig-restore-tx-after");
        fs::create_dir_all(&ta).unwrap();
        append_wal_record(
            &ta.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 1,
                rel_path: String::new(),
                had_existing: false,
                state: "tx-complete".to_string(),
                detail: None,
            },
        )
        .unwrap();
        append_wal_record(
            &ta.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 2,
                rel_path: "XIVIG/a.txt".to_string(),
                had_existing: false,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        assert!(recover_restore_transaction(&dc, &ta).is_err());
        assert!(ta.exists());

        let tv = dc.join(".xivig-restore-tx-vanished-bak");
        fs::create_dir_all(dc.join("XIVIG")).unwrap();
        fs::create_dir_all(&tv).unwrap();
        fs::write(dc.join("XIVIG/a.txt"), b"MAYBE-NEW").unwrap();
        for (seq, st) in [(1, "intent"), (2, "preserved"), (3, "committed")] {
            append_wal_record(
                &tv.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/a.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert!(recover_restore_transaction(&dc, &tv).is_err());
        assert!(tv.exists());
        assert_eq!(fs::read(dc.join("XIVIG/a.txt")).unwrap(), b"MAYBE-NEW");

        for p in [d1, d2, d3, d4, d5, d6, d7, d8, dc] {
            let _ = fs::remove_dir_all(&p);
        }
    }

    #[test]
    fn rev5_wal_transition_order_tx_complete_hash_reconcile_and_binding_tests() {
        // 1. tx-complete with incomplete `intent`-only file MUST fail closed & keep backup/!
        let d_inc = temp_dir("rev5-inc");
        let t_inc = d_inc.join(".xivig-restore-tx-inc");
        fs::create_dir_all(t_inc.join("backup/XIVIG")).unwrap();
        fs::write(t_inc.join("backup/XIVIG/important.dat"), b"PRESERVED").unwrap();
        append_wal_record(
            &t_inc.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 1,
                rel_path: "XIVIG/important.dat".to_string(),
                had_existing: true,
                state: "intent".to_string(),
                detail: None,
            },
        )
        .unwrap();
        append_wal_record(
            &t_inc.join("journal.jsonl"),
            &RestoreJournalRecord {
                seq: 2,
                rel_path: String::new(),
                had_existing: false,
                state: "tx-complete".to_string(),
                detail: None,
            },
        )
        .unwrap();
        assert!(recover_restore_transaction(&d_inc, &t_inc).is_err());
        assert!(t_inc.join("backup/XIVIG/important.dat").is_file());

        // 2. Illegal transition ordering: intent -> rollback-complete -> committed MUST fail!
        let d_ord = temp_dir("rev5-ord");
        let t_ord = d_ord.join(".xivig-restore-tx-ord");
        fs::create_dir_all(&t_ord).unwrap();
        for (seq, st) in [(1, "intent"), (2, "rollback-complete"), (3, "committed")] {
            append_wal_record(
                &t_ord.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/a.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert!(recover_restore_transaction(&d_ord, &t_ord).is_err());
        assert!(t_ord.exists());

        // 3. Illegal transition ordering: intent -> original-restored (without preserved/rollback-intent)!
        let t_ord2 = d_ord.join(".xivig-restore-tx-ord2");
        fs::create_dir_all(&t_ord2).unwrap();
        for (seq, st) in [(1, "intent"), (2, "original-restored")] {
            append_wal_record(
                &t_ord2.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/a.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert!(recover_restore_transaction(&d_ord, &t_ord2).is_err());
        assert!(t_ord2.exists());

        // 4. Crash after restoring original, before `original-restored` record:
        //    - Matching original_sha256 in tx-meta.json -> auto-recovers cleanly!
        let d_ok = temp_dir("rev5-orig-ok");
        let t_ok = d_ok.join(".xivig-restore-tx-ok");
        fs::create_dir_all(d_ok.join("XIVIG")).unwrap();
        fs::create_dir_all(t_ok.join("backup")).unwrap();
        let orig_path = d_ok.join("XIVIG/a.txt");
        fs::write(&orig_path, b"GENUINE-ORIGINAL").unwrap();
        let orig_sha = compute_sha256_hex(&orig_path).unwrap();
        let mut orig_hashes = BTreeMap::new();
        orig_hashes.insert("XIVIG/a.txt".to_string(), orig_sha);
        write_restore_tx_metadata(
            &t_ok,
            &RestoreTxMetadata {
                operation_id: "rst-ok".to_string(),
                target_root: d_ok.to_string_lossy().to_string(),
                disk_unique_id: "UID-1".to_string(),
                disk_serial: Some("SER-1".to_string()),
                disk_capacity_bytes: 1000,
                partition_guid: None,
                archive_sha256: None,
                expected_files: vec!["XIVIG/a.txt".to_string()],
                original_hashes: orig_hashes.clone(),
                replacement_hashes: BTreeMap::new(),
                created_utc: "2026-12-27T00:00:00Z".to_string(),
            },
        )
        .unwrap();
        for (seq, st) in [
            (1, "intent"),
            (2, "preserved"),
            (3, "committed"),
            (4, "rollback-intent"),
            (5, "replacement-removed"),
        ] {
            append_wal_record(
                &t_ok.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/a.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert_eq!(recover_restore_transaction(&d_ok, &t_ok).unwrap(), 1);
        assert!(!t_ok.exists());
        assert_eq!(fs::read(&orig_path).unwrap(), b"GENUINE-ORIGINAL");

        //    - Mismatched dst hash when backup is missing -> MUST fail closed & keep tx dir!
        let d_bad = temp_dir("rev5-orig-bad");
        let t_bad = d_bad.join(".xivig-restore-tx-bad");
        fs::create_dir_all(d_bad.join("XIVIG")).unwrap();
        fs::create_dir_all(t_bad.join("backup")).unwrap();
        fs::write(d_bad.join("XIVIG/a.txt"), b"TAMPERED-CONTENT").unwrap();
        write_restore_tx_metadata(
            &t_bad,
            &RestoreTxMetadata {
                operation_id: "rst-bad".to_string(),
                target_root: d_bad.to_string_lossy().to_string(),
                disk_unique_id: "UID-1".to_string(),
                disk_serial: Some("SER-1".to_string()),
                disk_capacity_bytes: 1000,
                original_hashes: orig_hashes,
                ..RestoreTxMetadata::default()
            },
        )
        .unwrap();
        for (seq, st) in [
            (1, "intent"),
            (2, "preserved"),
            (3, "committed"),
            (4, "rollback-intent"),
            (5, "replacement-removed"),
        ] {
            append_wal_record(
                &t_bad.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: "XIVIG/a.txt".to_string(),
                    had_existing: true,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert!(recover_restore_transaction(&d_bad, &t_bad).is_err());
        assert!(t_bad.exists());

        // 5. Volume, partition GUID, destination root & non-empty identity binding MUST fail closed!
        let meta = RestoreTxMetadata {
            operation_id: "rst-bind".to_string(),
            target_root: r"E:\".to_string(),
            disk_unique_id: "UID-A".to_string(),
            disk_serial: Some("SER-A".to_string()),
            disk_capacity_bytes: 1024,
            partition_guid: Some("{11111111-2222-3333-4444-555555555555}".to_string()),
            ..RestoreTxMetadata::default()
        };
        assert!(verify_restore_tx_disk_binding(
            &meta,
            "UID-A",
            Some("SER-A"),
            1024,
            Some("11111111-2222-3333-4444-555555555555"),
            Some(r"E:\")
        )
        .is_ok());
        assert!(verify_restore_tx_disk_binding(
            &meta,
            "UID-B",
            Some("SER-A"),
            1024,
            Some("11111111-2222-3333-4444-555555555555"),
            Some(r"E:\")
        )
        .is_err());
        assert!(verify_restore_tx_disk_binding(
            &meta,
            "UID-A",
            Some("SER-B"),
            1024,
            Some("11111111-2222-3333-4444-555555555555"),
            Some(r"E:\")
        )
        .is_err());
        assert!(verify_restore_tx_disk_binding(
            &meta,
            "UID-A",
            Some("SER-A"),
            1024,
            Some("99999999-2222-3333-4444-555555555555"),
            Some(r"E:\")
        )
        .is_err());
        assert!(verify_restore_tx_disk_binding(
            &meta,
            "UID-A",
            Some("SER-A"),
            1024,
            Some("11111111-2222-3333-4444-555555555555"),
            Some(r"F:\")
        )
        .is_err());
        assert!(verify_restore_tx_disk_binding(
            &RestoreTxMetadata::default(),
            "UID-A",
            Some("SER-A"),
            1024,
            None,
            Some(r"E:\")
        )
        .is_err());

        // 5b. Extra committed file not in expected_files MUST fail tx-complete validation!
        let d_ext = temp_dir("rev6-extra");
        let t_ext = d_ext.join(".xivig-restore-tx-ext");
        fs::create_dir_all(d_ext.join("XIVIG")).unwrap();
        fs::create_dir_all(t_ext.join("backup")).unwrap();
        fs::write(d_ext.join("XIVIG/a.txt"), b"AAA").unwrap();
        fs::write(d_ext.join("XIVIG/extra.txt"), b"EEE").unwrap();
        let mut rh = BTreeMap::new();
        rh.insert(
            "XIVIG/a.txt".to_string(),
            compute_sha256_hex(&d_ext.join("XIVIG/a.txt")).unwrap(),
        );
        rh.insert(
            "XIVIG/extra.txt".to_string(),
            compute_sha256_hex(&d_ext.join("XIVIG/extra.txt")).unwrap(),
        );
        write_restore_tx_metadata(
            &t_ext,
            &RestoreTxMetadata {
                operation_id: "rst-ext".to_string(),
                target_root: d_ext.to_string_lossy().to_string(),
                disk_unique_id: "UID-E".to_string(),
                disk_capacity_bytes: 1024,
                expected_files: vec!["XIVIG/a.txt".to_string()],
                replacement_hashes: rh,
                ..RestoreTxMetadata::default()
            },
        )
        .unwrap();
        for (seq, rel, had, st) in [
            (1, "XIVIG/a.txt", false, "intent"),
            (2, "XIVIG/a.txt", false, "committed"),
            (3, "XIVIG/extra.txt", false, "intent"),
            (4, "XIVIG/extra.txt", false, "committed"),
            (5, "", false, "tx-complete"),
        ] {
            append_wal_record(
                &t_ext.join("journal.jsonl"),
                &RestoreJournalRecord {
                    seq,
                    rel_path: rel.to_string(),
                    had_existing: had,
                    state: st.to_string(),
                    detail: None,
                },
            )
            .unwrap();
        }
        assert!(recover_restore_transaction(&d_ext, &t_ext).is_err());
        assert!(t_ext.exists());
        let _ = fs::remove_dir_all(&d_ext);

        // 6. Non-direct-child tx_dir MUST be rejected!
        let nested = d_bad.join("sub").join(".xivig-restore-tx-nested");
        fs::create_dir_all(&nested).unwrap();
        assert!(recover_restore_transaction(&d_bad, &nested).is_err());

        for p in [d_inc, d_ord, d_ok, d_bad] {
            let _ = fs::remove_dir_all(&p);
        }
    }

    #[cfg(windows)]
    #[test]
    fn rejects_real_windows_ntfs_junction_as_restore_tx_dir() {
        let root = temp_dir("junc-root");
        let outside = temp_dir("junc-outside");
        fs::write(outside.join("secret.txt"), b"DO-NOT-DELETE").unwrap();
        let junction = root.join(".xivig-restore-tx-evil");
        let status = Command::new("cmd")
            .args([
                "/c",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .expect("mklink /J must run");
        assert!(status.success(), "mklink /J failed");

        // Both scanner and recoverer MUST hard-reject the real NTFS junction!
        let scan_err = scan_incomplete_restore_transactions(&root).unwrap_err();
        assert!(
            scan_err.to_string().contains("symlink/junction"),
            "unexpected scan error: {scan_err}"
        );
        let rec_err = recover_restore_transaction(&root, &junction).unwrap_err();
        assert!(
            rec_err.to_string().contains("symlink/junction"),
            "unexpected recover error: {rec_err}"
        );
        // Outside target MUST be completely untouched!
        assert_eq!(
            fs::read(outside.join("secret.txt")).unwrap(),
            b"DO-NOT-DELETE"
        );

        let _ = fs::remove_dir(&junction);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn two_phase_wal_emits_pending_before_write_and_fails_closed_on_prepare_error() {
        let src = temp_dir("2p-src");
        let dst = temp_dir("2p-dst");
        let zip_dir = temp_dir("2p-zip");
        let zip_path = zip_dir.join("backup.zip");
        fs::write(src.join("hello.txt"), b"new-payload").unwrap();
        fs::write(dst.join("hello.txt"), b"old-payload").unwrap();
        create_drive_backup_root(&src, &zip_path, "TEST", "NTFS", true, false, |_| {}).unwrap();

        // 1. Failing Phase A (prepare) MUST block the first WAL write and leave dst untouched!
        let mut prepare_calls = 0usize;
        let mut fail_prepare = |_meta: &RestoreTxMetadata,
                                _tx_dir_name: &str,
                                _meta_sha: &str,
                                _j_sha: &str,
                                pending: Option<&str>,
                                _state: &str|
         -> Result<(), PortableOsError> {
            if pending.is_some() {
                prepare_calls += 1;
                return Err(PortableOsError::SafetyViolation(
                    "simulated anchor prepare failure".to_string(),
                ));
            }
            Ok(())
        };
        let err = restore_drive_backup_root_with_two_phase_anchor(
            &zip_path,
            &dst,
            true,
            false,
            None,
            &mut fail_prepare,
            |_| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("simulated anchor prepare failure"));
        assert_eq!(prepare_calls, 1);
        assert_eq!(fs::read(dst.join("hello.txt")).unwrap(), b"old-payload");

        // 2. Full successful run must strictly pair every prepare(Some(next)) with commit(next, None),
        //    ending in state = "completed" with zero dangling pending digest.
        let mut events: Vec<(String, Option<String>, String)> = Vec::new();
        let mut record_hook = |_meta: &RestoreTxMetadata,
                               _tx_dir_name: &str,
                               _meta_sha: &str,
                               j_sha: &str,
                               pending: Option<&str>,
                               state: &str|
         -> Result<(), PortableOsError> {
            events.push((
                j_sha.to_string(),
                pending.map(str::to_string),
                state.to_string(),
            ));
            Ok(())
        };
        let report = restore_drive_backup_root_with_two_phase_anchor(
            &zip_path,
            &dst,
            true,
            false,
            None,
            &mut record_hook,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            report.verification_status,
            RestoreVerificationStatus::Verified
        );
        assert_eq!(fs::read(dst.join("hello.txt")).unwrap(), b"new-payload");
        assert!(
            events.len() >= 5,
            "expected initial + paired 2PC WAL events"
        );
        assert_eq!(events[0].1, None);
        assert_eq!(events[0].2, "active");
        // Every remaining event must alternate (prev, Some(next)) -> (next, None).
        let tail = &events[1..];
        assert_eq!(tail.len() % 2, 0, "2PC WAL events must be strictly paired");
        for pair in tail.chunks(2) {
            let next_expected = pair[0]
                .1
                .as_deref()
                .expect("prepare must carry pending hash");
            assert_eq!(
                pair[1].0, next_expected,
                "commit hash must match prepared pending hash"
            );
            assert_eq!(pair[1].1, None, "commit must clear pending hash");
        }
        assert_eq!(tail.last().unwrap().2, "completed");

        // 3. Verify partial truncation & unexpected record extension produce digests matching
        //    NEITHER the committed NOR the prepared pending digest (fail closed under 2PC).
        let probe_j = zip_dir.join("probe-journal.jsonl");
        fs::write(&probe_j, b"").unwrap();
        let rec = RestoreJournalRecord {
            seq: 1,
            rel_path: "hello.txt".to_string(),
            had_existing: true,
            state: "intent".to_string(),
            detail: None,
        };
        let prev_sha = portableos_core::sha256_file_hex(&probe_j).unwrap();
        let (line, pending_sha) = preview_wal_append_sha256(&probe_j, &rec).unwrap();
        // Partial/truncated write during crash MUST differ from both prev and pending.
        fs::write(&probe_j, &line[..line.len() / 2]).unwrap();
        let trunc_sha = portableos_core::sha256_file_hex(&probe_j).unwrap();
        assert_ne!(trunc_sha, prev_sha);
        assert_ne!(trunc_sha, pending_sha);
        // Full write matches pending digest exactly.
        fs::write(&probe_j, line.as_bytes()).unwrap();
        assert_eq!(
            portableos_core::sha256_file_hex(&probe_j).unwrap(),
            pending_sha
        );
        // Unexpected extra record appended MUST differ from both prev and pending.
        let mut extended = line;
        extended.push_str(
            "{\"seq\":2,\"relPath\":\"evil.txt\",\"hadExisting\":false,\"state\":\"committed\"}\n",
        );
        fs::write(&probe_j, extended.as_bytes()).unwrap();
        let ext_sha = portableos_core::sha256_file_hex(&probe_j).unwrap();
        assert_ne!(ext_sha, prev_sha);
        assert_ne!(ext_sha, pending_sha);

        for p in [src, dst, zip_dir] {
            let _ = fs::remove_dir_all(&p);
        }
    }
}
