//! Linux filesystem creation command builder (Phase 6 — Topic 41).

use portableos_errors::PortableOsError;
use portableos_models::FilesystemType;

/// Validates a Linux block partition path (e.g., `/dev/nvme1n1p2`, `/dev/sdb2`).
fn validate_block_device(path: &str) -> Result<&str, PortableOsError> {
    let trimmed = path.trim();
    if !trimmed.starts_with("/dev/") || trimmed.contains("..") || trimmed.contains('\0') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Invalid Linux block device path: `{path}`"
        )));
    }
    Ok(trimmed)
}

/// Builds strict argument-separated `(program, args)` for formatting a Linux partition.
pub fn build_mkfs_command(
    filesystem: FilesystemType,
    device_path: &str,
    label: Option<&str>,
) -> Result<(String, Vec<String>), PortableOsError> {
    let dev = validate_block_device(device_path)?;

    let (program, mut args) = match filesystem {
        FilesystemType::Fat32 => (
            "mkfs.fat".to_string(),
            vec!["-F".to_string(), "32".to_string()],
        ),
        FilesystemType::Ext4 => ("mkfs.ext4".to_string(), vec!["-F".to_string()]),
        FilesystemType::Btrfs => ("mkfs.btrfs".to_string(), vec!["-f".to_string()]),
        FilesystemType::Swap => ("mkswap".to_string(), vec![]),
        other => {
            return Err(PortableOsError::InvalidInput(format!(
                "Unsupported Linux target filesystem: {other:?}"
            )));
        }
    };

    if let Some(lbl) = label {
        let clean = lbl.trim();
        if !clean.is_empty() {
            if !clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(PortableOsError::InvalidInput(format!(
                    "Invalid filesystem label: `{clean}`"
                )));
            }
            let flag = match filesystem {
                FilesystemType::Fat32 => "-n",
                _ => "-L",
            };
            args.push(flag.to_string());
            args.push(clean.to_string());
        }
    }

    args.push(dev.to_string());
    Ok((program, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_ext4_and_btrfs_mkfs_commands() {
        let (prog, args) = build_mkfs_command(FilesystemType::Ext4, "/dev/sdb2", Some("ROOT"))
            .expect("valid ext4");
        assert_eq!(prog, "mkfs.ext4");
        assert_eq!(args, vec!["-F", "-L", "ROOT", "/dev/sdb2"]);

        let (prog2, args2) = build_mkfs_command(FilesystemType::Fat32, "/dev/sdb1", Some("EFI"))
            .expect("valid fat32");
        assert_eq!(prog2, "mkfs.fat");
        assert_eq!(args2, vec!["-F", "32", "-n", "EFI", "/dev/sdb1"]);
    }

    #[test]
    fn rejects_invalid_device_path() {
        assert!(build_mkfs_command(FilesystemType::Ext4, "sdb2", None).is_err());
        assert!(build_mkfs_command(FilesystemType::Ext4, "/dev/../etc/passwd", None).is_err());
    }
}
