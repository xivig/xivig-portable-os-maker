//! DISM CLI adapter for WIM/ESD/SWM image application and progress parsing (Phase 4 — Topic 26).
//!
//! Safety Rule 7 & 8: Arguments are returned as an explicit `Vec<String>` — never concatenated
//! into a shell command string.

use portableos_errors::PortableOsError;
use portableos_models::ImageFormat;

/// Typed request to apply a Windows image index onto a formatted OS target volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DismApplyRequest {
    pub image_path: String,
    pub format: ImageFormat,
    pub split_pattern: Option<String>,
    pub index: u32,
    pub apply_dir: String,
    pub scratch_dir: Option<String>,
    pub compact: bool,
    pub verify: bool,
}

fn validate_non_empty(label: &str, value: &str) -> Result<(), PortableOsError> {
    if value.trim().is_empty()
        || value.contains('\0')
        || value.contains('\n')
        || value.contains('\r')
    {
        return Err(PortableOsError::InvalidInput(format!(
            "Invalid DISM parameter `{label}`"
        )));
    }
    Ok(())
}

/// Builds strict, argument-separated `dism.exe` arguments for `/Apply-Image`.
pub fn build_apply_image_args(req: &DismApplyRequest) -> Result<Vec<String>, PortableOsError> {
    validate_non_empty("image_path", &req.image_path)?;
    validate_non_empty("apply_dir", &req.apply_dir)?;

    if req.index == 0 {
        return Err(PortableOsError::InvalidInput(
            "DISM image index must be >= 1".to_string(),
        ));
    }

    if !matches!(
        req.format,
        ImageFormat::Wim | ImageFormat::Esd | ImageFormat::Swm
    ) {
        return Err(PortableOsError::InvalidInput(format!(
            "Unsupported Windows image format for DISM: {:?}",
            req.format
        )));
    }

    let mut args = vec![
        "/Apply-Image".to_string(),
        format!("/ImageFile:{}", req.image_path),
    ];

    if req.format == ImageFormat::Swm {
        let pattern = req.split_pattern.as_deref().ok_or_else(|| {
            PortableOsError::InvalidInput(
                "Split WIM (.swm) deployment requires `split_pattern` (/SWMFile)".to_string(),
            )
        })?;
        validate_non_empty("split_pattern", pattern)?;
        args.push(format!("/SWMFile:{pattern}"));
    }

    args.push(format!("/Index:{}", req.index));
    args.push(format!("/ApplyDir:{}", req.apply_dir));

    if let Some(scratch) = req.scratch_dir.as_deref() {
        validate_non_empty("scratch_dir", scratch)?;
        args.push(format!("/ScratchDir:{scratch}"));
    }
    if req.compact {
        args.push("/Compact".to_string());
    }
    if req.verify {
        args.push("/Verify".to_string());
    }

    Ok(args)
}

/// Parses DISM progress bar output lines (e.g., `[====== 42.0% ===]`) into `0.0..=100.0`.
pub fn parse_dism_progress_percent(line: &str) -> Option<f32> {
    let pct_pos = line.find('%')?;
    let prefix = &line[..pct_pos];
    let start = prefix
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map(|i| i + 1)
        .unwrap_or(0);
    let value = prefix[start..].parse::<f32>().ok()?;
    if (0.0..=100.0).contains(&value) {
        Some(value)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_safe_apply_args_for_swm() {
        let args = build_apply_image_args(&DismApplyRequest {
            image_path: r"M:\sources\install.swm".to_string(),
            format: ImageFormat::Swm,
            split_pattern: Some(r"M:\sources\install*.swm".to_string()),
            index: 1,
            apply_dir: r"W:\".to_string(),
            scratch_dir: Some(r"C:\XivigScratch".to_string()),
            compact: false,
            verify: true,
        })
        .expect("valid SWM args");

        assert!(args.contains(&"/Apply-Image".to_string()));
        assert!(args.contains(&r"/SWMFile:M:\sources\install*.swm".to_string()));
        assert!(args.contains(&"/Index:1".to_string()));
        assert!(args.contains(&r"/ScratchDir:C:\XivigScratch".to_string()));
        assert!(args.contains(&"/Verify".to_string()));
    }

    #[test]
    fn rejects_zero_index_and_missing_swm_pattern() {
        let zero = build_apply_image_args(&DismApplyRequest {
            image_path: r"M:\sources\install.wim".to_string(),
            format: ImageFormat::Wim,
            split_pattern: None,
            index: 0,
            apply_dir: r"W:\".to_string(),
            scratch_dir: None,
            compact: false,
            verify: false,
        });
        assert!(zero.is_err());

        let missing_swm = build_apply_image_args(&DismApplyRequest {
            image_path: r"M:\sources\install.swm".to_string(),
            format: ImageFormat::Swm,
            split_pattern: None,
            index: 1,
            apply_dir: r"W:\".to_string(),
            scratch_dir: None,
            compact: false,
            verify: false,
        });
        assert!(missing_swm.is_err());
    }

    #[test]
    fn parses_dism_progress_percentage() {
        assert_eq!(
            parse_dism_progress_percent("[====== 42.5%                   ]"),
            Some(42.5)
        );
        assert_eq!(parse_dism_progress_percent("100.0%"), Some(100.0));
        assert_eq!(parse_dism_progress_percent("No progress here"), None);
    }
}
