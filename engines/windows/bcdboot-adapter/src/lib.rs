//! BCDBoot CLI adapter for safe, isolated UEFI boot entry configuration
//! (Phase 4 — Topics 27–28).

use portableos_errors::PortableOsError;

/// Firmware mode targeted by `bcdboot.exe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootFirmware {
    Uefi,
}

/// Request to install Windows boot files into an explicit target EFI System Partition (ESP).
///
/// Safety Rule 6 & Topic 28: `esp_volume` MUST be explicitly provided so BCDBoot never silently
/// writes into the running host's system ESP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BcdBootRequest {
    pub windows_dir: String,
    pub esp_volume: String,
    pub firmware: BootFirmware,
    pub locale: Option<String>,
    /// When true, prevents modifying host NVRAM boot order entries (recommended for external disks).
    pub preserve_host_boot_order: bool,
}

fn validate_volume_letter(label: &str, value: &str) -> Result<String, PortableOsError> {
    let trimmed = value.trim().trim_end_matches('\\');
    let bytes = trimmed.as_bytes();
    if bytes.len() != 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Err(PortableOsError::InvalidInput(format!(
            "`{label}` must be a drive letter like `S:` or `W:`, got `{value}`"
        )));
    }
    Ok(trimmed.to_ascii_uppercase())
}

/// Builds strict, argument-separated `bcdboot.exe` arguments targeting an isolated ESP.
pub fn build_bcdboot_args(req: &BcdBootRequest) -> Result<Vec<String>, PortableOsError> {
    let esp = validate_volume_letter("esp_volume", &req.esp_volume)?;
    let win_dir = req.windows_dir.trim();

    if !win_dir.to_ascii_lowercase().ends_with("\\windows") || win_dir.contains('\0') {
        return Err(PortableOsError::InvalidInput(format!(
            "`windows_dir` must point to a target Windows directory (e.g., `W:\\Windows`), got `{win_dir}`"
        )));
    }

    let win_drive = win_dir.chars().next().map(|c| c.to_ascii_uppercase());
    if win_drive == Some('C') {
        return Err(PortableOsError::SafetyViolation(
            "Refusing to run BCDBoot against host `C:\\Windows`".to_string(),
        ));
    }

    let fw = match req.firmware {
        BootFirmware::Uefi => "UEFI",
    };

    let mut args = vec![
        win_dir.to_string(),
        "/s".to_string(),
        esp,
        "/f".to_string(),
        fw.to_string(),
    ];

    if let Some(locale) = &req.locale {
        let loc = locale.trim();
        if !loc.is_empty()
            && loc
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            args.push("/l".to_string());
            args.push(loc.to_string());
        } else {
            return Err(PortableOsError::InvalidInput(format!(
                "Invalid locale passed to BCDBoot: `{loc}`"
            )));
        }
    }

    if req.preserve_host_boot_order {
        // `/p` keeps the existing firmware boot order instead of hijacking default boot.
        args.push("/p".to_string());
    }

    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_isolated_uefi_bcdboot_args() {
        let args = build_bcdboot_args(&BcdBootRequest {
            windows_dir: r"W:\Windows".to_string(),
            esp_volume: "S:".to_string(),
            firmware: BootFirmware::Uefi,
            locale: Some("en-US".to_string()),
            preserve_host_boot_order: true,
        })
        .expect("valid BCDBoot request");

        assert_eq!(
            args,
            vec![r"W:\Windows", "/s", "S:", "/f", "UEFI", "/l", "en-US", "/p"]
        );
    }

    #[test]
    fn blocks_host_c_windows_target() {
        let res = build_bcdboot_args(&BcdBootRequest {
            windows_dir: r"C:\Windows".to_string(),
            esp_volume: "S:".to_string(),
            firmware: BootFirmware::Uefi,
            locale: None,
            preserve_host_boot_order: false,
        });
        assert!(matches!(res, Err(PortableOsError::SafetyViolation(_))));
    }
}
