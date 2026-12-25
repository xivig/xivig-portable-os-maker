//! Ubuntu native installation profile adapter (Phase 6 — Topic 38).

use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};

/// Metadata defining how an Ubuntu ISO is unpacked and initialized natively.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UbuntuProfile {
    pub release: String,
    pub squashfs_path: String,
    pub root_filesystem: String,
    pub initramfs_tool: String,
    pub bootloader_id: String,
}

impl UbuntuProfile {
    pub fn lts_24_04() -> Self {
        Self {
            release: "24.04 LTS".to_string(),
            squashfs_path: "casper/filesystem.squashfs".to_string(),
            root_filesystem: "ext4".to_string(),
            initramfs_tool: "update-initramfs".to_string(),
            bootloader_id: "ubuntu".to_string(),
        }
    }

    pub fn validate(&self) -> Result<(), PortableOsError> {
        if self.squashfs_path.contains("..") || !self.squashfs_path.ends_with(".squashfs") {
            return Err(PortableOsError::SafetyViolation(format!(
                "Invalid Ubuntu squashfs path: `{}`",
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
    fn default_ubuntu_profile_is_valid() {
        let profile = UbuntuProfile::lts_24_04();
        assert!(profile.validate().is_ok());
        assert_eq!(profile.bootloader_id, "ubuntu");
    }
}
