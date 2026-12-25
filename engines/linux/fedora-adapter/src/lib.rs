//! Fedora native installation profile adapter (Phase 6 — Topic 40).

use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};

/// Metadata defining how a Fedora Workstation image is deployed natively.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FedoraProfile {
    pub release: String,
    pub squashfs_path: String,
    pub root_filesystem: String,
    pub initramfs_tool: String,
    pub bootloader_id: String,
}

impl FedoraProfile {
    pub fn workstation_41() -> Self {
        Self {
            release: "41 Workstation".to_string(),
            squashfs_path: "LiveOS/squashfs.img".to_string(),
            root_filesystem: "btrfs".to_string(),
            initramfs_tool: "dracut".to_string(),
            bootloader_id: "fedora".to_string(),
        }
    }

    pub fn validate(&self) -> Result<(), PortableOsError> {
        if self.squashfs_path.contains("..") || !self.squashfs_path.ends_with(".img") {
            return Err(PortableOsError::SafetyViolation(format!(
                "Invalid Fedora image path: `{}`",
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
    fn default_fedora_profile_uses_btrfs_and_dracut() {
        let profile = FedoraProfile::workstation_41();
        assert!(profile.validate().is_ok());
        assert_eq!(profile.root_filesystem, "btrfs");
        assert_eq!(profile.initramfs_tool, "dracut");
    }
}
