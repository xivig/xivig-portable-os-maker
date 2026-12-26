//! Secure filesystem boundary helpers (CRITICAL-02 & CRITICAL-04).
//!
//! Zero `unsafe` code:
//! - Rejects symlinks / reparse points along the entire ancestor directory chain.
//! - Applies explicit restrictive Windows ACLs via `icacls.exe` (`SYSTEM`, `Administrators`,
//!   and the current user SID ONLY — inheritance disabled).
//! - Creates sensitive files exclusively with `create_new(true)`.

use portableos_errors::PortableOsError;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Returns `true` if `meta` represents a symlink, junction, or Windows reparse point.
pub fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// Validates that a relative path stays strictly contained inside `base` with no traversal,
/// absolute/prefix escapes, colons (ADS), null bytes, or reparse-point ancestors.
pub fn validate_contained_destination(base: &Path, rel: &str) -> Result<PathBuf, PortableOsError> {
    if rel.is_empty() || rel.contains('\0') || rel.contains(':') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsafe relative destination path rejected: `{rel}`"
        )));
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Absolute destination path rejected: `{rel}`"
        )));
    }
    let mut dest = base.to_path_buf();
    for part in rel.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(PortableOsError::SafetyViolation(format!(
                "Path traversal segment rejected in destination: `{rel}`"
            )));
        }
        dest.push(part);
    }
    if dest == base {
        return Err(PortableOsError::SafetyViolation(format!(
            "Relative destination resolved to base directory: `{rel}`"
        )));
    }
    reject_reparse_ancestors(&dest)?;
    Ok(dest)
}

/// Checks that no existing component in `path` is a symlink/reparse point.
pub fn reject_reparse_ancestors(path: &Path) -> Result<(), PortableOsError> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        let meta = match fs::symlink_metadata(&current) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(PortableOsError::StorageReadError(format!(
                    "failed to inspect directory metadata `{}`: {e}",
                    current.display()
                )));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(PortableOsError::SafetyViolation(format!(
                "Refused symlink/reparse point in path chain: `{}`",
                current.display()
            )));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Refused Windows reparse point/junction in path chain: `{}`",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

/// Applies an explicit restrictive Windows ACL restricting `dir` to SYSTEM,
/// Administrators, and the invoking user (no inheritance from parent folders).
#[cfg(windows)]
pub fn apply_restrictive_windows_acl(dir: &Path) -> Result<(), PortableOsError> {
    let user = std::env::var("USERNAME").map_err(|_| {
        PortableOsError::SafetyViolation(
            "Cannot determine USERNAME for ACL restriction".to_string(),
        )
    })?;
    let grant_user = format!("{user}:(OI)(CI)F");
    let mut cmd = std::process::Command::new(r"C:\Windows\System32\icacls.exe");
    cmd.args([
        &dir.to_string_lossy(),
        "/inheritance:r",
        "/grant:r",
        "*S-1-5-18:(OI)(CI)F",
        "*S-1-5-32-544:(OI)(CI)F",
        &grant_user,
    ])
    .creation_flags(CREATE_NO_WINDOW);
    let output = cmd.output().map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to invoke icacls.exe: {e}"))
    })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(PortableOsError::SafetyViolation(format!(
            "Failed to enforce restrictive ACL on `{}`: {}",
            dir.display(),
            err.trim()
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_restrictive_windows_acl(_dir: &Path) -> Result<(), PortableOsError> {
    Ok(())
}

/// Applies an admin-only Windows ACL restricting `dir` to SYSTEM and Administrators ONLY
/// (inheritance disabled — unprivileged invoking user has NO read/write access).
#[cfg(windows)]
pub fn apply_admin_only_windows_acl(dir: &Path) -> Result<(), PortableOsError> {
    let mut cmd = std::process::Command::new(r"C:\Windows\System32\icacls.exe");
    cmd.args([
        &dir.to_string_lossy(),
        "/inheritance:r",
        "/grant:r",
        "*S-1-5-18:(OI)(CI)F",
        "*S-1-5-32-544:(OI)(CI)F",
    ])
    .creation_flags(CREATE_NO_WINDOW);
    let output = cmd.output().map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to invoke icacls.exe: {e}"))
    })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(PortableOsError::SafetyViolation(format!(
            "Failed to enforce admin-only ACL on `{}`: {}",
            dir.display(),
            err.trim()
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_admin_only_windows_acl(_dir: &Path) -> Result<(), PortableOsError> {
    Ok(())
}

/// Ensures `dir` exists, has no reparse-point ancestors, and is strictly SYSTEM + Administrators only.
pub fn ensure_admin_only_dir(dir: &Path) -> Result<(), PortableOsError> {
    reject_reparse_ancestors(dir)?;
    fs::create_dir_all(dir).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "failed to create admin-only dir `{}`: {e}",
            dir.display()
        ))
    })?;
    reject_reparse_ancestors(dir)?;
    apply_admin_only_windows_acl(dir)?;
    Ok(())
}

/// Ensures `dir` exists, has no reparse-point ancestors, and carries a restrictive ACL.
pub fn ensure_restricted_dir(dir: &Path) -> Result<(), PortableOsError> {
    reject_reparse_ancestors(dir)?;
    fs::create_dir_all(dir).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "failed to create restricted dir `{}`: {e}",
            dir.display()
        ))
    })?;
    reject_reparse_ancestors(dir)?;
    apply_restrictive_windows_acl(dir)?;
    Ok(())
}

/// Writes bytes exclusively using `create_new(true)` after checking ancestor reparse points.
pub fn write_exclusive_file(path: &Path, bytes: &[u8]) -> Result<(), PortableOsError> {
    if let Some(parent) = path.parent() {
        reject_reparse_ancestors(parent)?;
    }
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed exclusive file create `{}`: {e}",
                path.display()
            ))
        })?;
    f.write_all(bytes).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "failed exclusive file write `{}`: {e}",
            path.display()
        ))
    })?;
    f.flush().map_err(|e| {
        PortableOsError::StorageReadError(format!("failed file flush `{}`: {e}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_exclusive_file_and_refuses_overwrite() {
        let dir = std::env::temp_dir().join(format!("xivig-secfs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("exclusive.txt");
        write_exclusive_file(&file, b"hello").expect("first create succeeds");
        assert!(write_exclusive_file(&file, b"evil").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_contained_destination_and_blocks_escapes() {
        let base = std::env::temp_dir().join(format!("xivig-contain-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let ok = validate_contained_destination(&base, "XIVIG/Linux/ubuntu.iso")
            .expect("safe relative path");
        assert!(ok.starts_with(&base));
        assert!(validate_contained_destination(&base, "../escape.txt").is_err());
        assert!(validate_contained_destination(&base, "/abs/path").is_err());
        assert!(validate_contained_destination(&base, r"C:\Windows\System32").is_err());
        assert!(validate_contained_destination(&base, "file.iso:ads").is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
