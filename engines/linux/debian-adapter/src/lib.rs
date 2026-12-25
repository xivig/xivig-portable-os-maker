//! Debian native installation profile adapter (Phase 6 — Topic 39).

use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};

/// Metadata defining how a Debian live/install image is deployed natively.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebianProfile {
    pub release: String,
    pub squashfs_path: String,
    pub root_filesystem: String,
    pub initramfs_tool: String,
    pub bootloader_id: String,
}

impl DebianProfile {
    pub fn bookworm_12() -> Self {
        Self {
            release: "12 (Bookworm)".to_string(),
            squashfs_path: "live/filesystem.squashfs".to_string(),
            root_filesystem: "ext4".to_string(),
            initramfs_tool: "update-initramfs".to_string(),
            bootloader_id: "debian".to_string(),
        }
    }

    pub fn validate(&self) -> Result<(), PortableOsError> {
        if self.squashfs_path.contains("..") || !self.squashfs_path.ends_with(".squashfs") {
            return Err(PortableOsError::SafetyViolation(format!(
                "Invalid Debian squashfs path: `{}`",
                self.squashfs_path
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_debian_profile_is_valid() {
        let profile = DebianProfile::bookworm_12();
        assert!(profile.validate().is_ok());
        assert_eq!(profile.bootloader_id, "debian");
    }
}
