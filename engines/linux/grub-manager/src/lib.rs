//! GRUB and EFI bootloader configuration command builder (Phase 6 — Topic 42).

use portableos_errors::PortableOsError;

/// Request to install GRUB UEFI bootloader into a target EFI System Partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrubInstallRequest {
    pub efi_directory: String,
    pub bootloader_id: String,
    /// Uses `--removable` (`EFI/BOOT/BOOTX64.EFI`) for external USB boot independence.
    pub removable_fallback: bool,
    pub no_nvram: bool,
}

/// Builds strict argument-separated `grub-install` args for x86_64 UEFI targets.
pub fn build_grub_install_args(req: &GrubInstallRequest) -> Result<Vec<String>, PortableOsError> {
    let efi_dir = req.efi_directory.trim();
    let id = req.bootloader_id.trim();

    if !efi_dir.starts_with('/') || efi_dir.contains("..") || efi_dir.contains('\0') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsafe EFI mount directory: `{efi_dir}`"
        )));
    }
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(PortableOsError::InvalidInput(format!(
            "Invalid GRUB bootloader-id: `{id}`"
        )));
    }

    let mut args = vec![
        "--target=x86_64-efi".to_string(),
        format!("--efi-directory={efi_dir}"),
        format!("--bootloader-id={id}"),
    ];

    if req.removable_fallback {
        args.push("--removable".to_string());
    }
    if req.no_nvram {
        args.push("--no-nvram".to_string());
    }

    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_external_usb_grub_args_with_removable_and_no_nvram() {
        let args = build_grub_install_args(&GrubInstallRequest {
            efi_directory: "/boot/efi".to_string(),
            bootloader_id: "ubuntu".to_string(),
            removable_fallback: true,
            no_nvram: true,
        })
        .expect("valid grub args");

        assert!(args.contains(&"--target=x86_64-efi".to_string()));
        assert!(args.contains(&"--removable".to_string()));
        assert!(args.contains(&"--no-nvram".to_string()));
    }
}
