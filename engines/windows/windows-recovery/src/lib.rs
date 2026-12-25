//! WinRE registration and Windows recovery partition helpers (Phase 4 — Topic 29).

use portableos_errors::PortableOsError;

/// Standard GPT partition type GUID for Windows Recovery Environment (WinRE).
pub const WINRE_GPT_TYPE_GUID: &str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";

/// Standard GPT attribute mask marking a recovery partition hidden/required on Windows.
pub const WINRE_GPT_ATTRIBUTES_HEX: &str = "0x8000000000000001";

/// Request to build offline `reagentc.exe` registration arguments for a deployed OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinReConfigRequest {
    pub windows_dir: String,
    pub recovery_image_dir: String,
}

/// Builds strict argument-separated `reagentc.exe` arguments to bind an offline WinRE image.
pub fn build_set_re_image_args(req: &WinReConfigRequest) -> Result<Vec<String>, PortableOsError> {
    let win_dir = req.windows_dir.trim();
    let rec_dir = req.recovery_image_dir.trim();

    if !win_dir.to_ascii_lowercase().ends_with("\\windows") || win_dir.contains('\0') {
        return Err(PortableOsError::InvalidInput(format!(
            "Invalid target Windows dir for WinRE: `{win_dir}`"
        )));
    }
    if win_dir.to_ascii_uppercase().starts_with("C:") {
        return Err(PortableOsError::SafetyViolation(
            "Refusing to modify WinRE configuration on host `C:\\Windows`".to_string(),
        ));
    }
    if rec_dir.is_empty() || rec_dir.contains('\0') {
        return Err(PortableOsError::InvalidInput(
            "Recovery image directory must not be empty".to_string(),
        ));
    }

    Ok(vec![
        "/Setreimage".to_string(),
        "/Path".to_string(),
        rec_dir.to_string(),
        "/Target".to_string(),
        win_dir.to_string(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_offline_reagentc_args() {
        let args = build_set_re_image_args(&WinReConfigRequest {
            windows_dir: r"W:\Windows".to_string(),
            recovery_image_dir: r"R:\Recovery\WindowsRE".to_string(),
        })
        .expect("valid WinRE request");

        assert_eq!(
            args,
            vec![
                "/Setreimage",
                "/Path",
                r"R:\Recovery\WindowsRE",
                "/Target",
                r"W:\Windows",
            ]
        );
    }

    #[test]
    fn blocks_host_c_windows_winre_change() {
        let res = build_set_re_image_args(&WinReConfigRequest {
            windows_dir: r"C:\Windows".to_string(),
            recovery_image_dir: r"R:\Recovery\WindowsRE".to_string(),
        });
        assert!(matches!(res, Err(PortableOsError::SafetyViolation(_))));
    }
}
