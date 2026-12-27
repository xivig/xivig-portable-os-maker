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

/// Returns `true` when `bcdboot.exe` should be forced into `/offline` classic EFI mode
/// (without `/bootex`) so a Windows 11 24H2/26H2 host with Secure Boot + Windows UEFI CA 2023
/// in DB does not fail with `0xc1` (`exit 193`) looking for `EFI_EX\bootmgfw_EX.efi` on
/// Windows 10 or older Windows 11 images.
pub fn should_use_offline_classic_efi(has_efi_ex: bool, host_supports_offline: bool) -> bool {
    !has_efi_ex && host_supports_offline
}

/// Appends `/offline` (without `/bootex`) if not already present so `bcdboot.exe` uses
/// classic `Windows\Boot\EFI\bootmgfw.efi`.
pub fn apply_offline_classic_efi(args: &mut Vec<String>) {
    if !args.iter().any(|a| a.eq_ignore_ascii_case("/offline")) {
        args.push("/offline".to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_classic_efi_only_when_efi_ex_missing_and_host_supports_it() {
        assert!(should_use_offline_classic_efi(false, true));
        assert!(!should_use_offline_classic_efi(true, true));
        assert!(!should_use_offline_classic_efi(false, false));

        let mut args = vec![
            r"T:\Windows".to_string(),
            "/s".to_string(),
            "S:".to_string(),
            "/f".to_string(),
            "UEFI".to_string(),
        ];
        apply_offline_classic_efi(&mut args);
        apply_offline_classic_efi(&mut args);
        assert_eq!(args.last().map(String::as_str), Some("/offline"));
        assert_eq!(args.iter().filter(|a| *a == "/offline").count(), 1);
    }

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
