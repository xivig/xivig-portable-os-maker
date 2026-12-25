//! Offline driver injection helpers and hardware compatibility checks (Phase 5 — Topic 34).

use portableos_errors::PortableOsError;

/// Request to stage offline `.inf` driver packages into a deployed Windows image via DISM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddDriverRequest {
    pub target_image_dir: String,
    pub driver_dir: String,
    pub recurse: bool,
}

/// Builds strict argument-separated `dism.exe /Add-Driver` args for offline driver injection.
/// Rejects host `C:\` targets, relative traversal (`..`), and control characters.
pub fn build_add_driver_args(req: &AddDriverRequest) -> Result<Vec<String>, PortableOsError> {
    let target = req.target_image_dir.trim();
    let driver = req.driver_dir.trim();

    if target.is_empty() || driver.is_empty() {
        return Err(PortableOsError::InvalidInput(
            "Driver target directory and driver source directory must not be empty".to_string(),
        ));
    }
    if target.to_ascii_uppercase().starts_with("C:") {
        return Err(PortableOsError::SafetyViolation(
            "Refusing to inject drivers into host `C:\\`".to_string(),
        ));
    }
    if driver.contains("..") || driver.contains('\0') || driver.contains('\n') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsafe driver path rejected: `{driver}`"
        )));
    }

    let mut args = vec![
        format!("/Image:{target}"),
        "/Add-Driver".to_string(),
        format!("/Driver:{driver}"),
    ];
    if req.recurse {
        args.push("/Recurse".to_string());
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_safe_offline_driver_args() {
        let args = build_add_driver_args(&AddDriverRequest {
            target_image_dir: r"W:\".to_string(),
            driver_dir: r"D:\Drivers\Storage".to_string(),
            recurse: true,
        })
        .expect("valid driver args");
        assert_eq!(
            args,
            vec![
                r"/Image:W:\",
                "/Add-Driver",
                r"/Driver:D:\Drivers\Storage",
                "/Recurse"
            ]
        );
    }

    #[test]
    fn blocks_host_c_and_path_traversal() {
        assert!(build_add_driver_args(&AddDriverRequest {
            target_image_dir: r"C:\".to_string(),
            driver_dir: r"D:\Drivers".to_string(),
            recurse: false,
        })
        .is_err());

        assert!(build_add_driver_args(&AddDriverRequest {
            target_image_dir: r"W:\".to_string(),
            driver_dir: r"D:\Drivers\..\..\System32".to_string(),
            recurse: false,
        })
        .is_err());
    }
}
