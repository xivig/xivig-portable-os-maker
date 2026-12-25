//! ISO filesystem inspection, path safety validation, and Windows media detection (Phase 3 — Topics 16–18).

use portableos_errors::PortableOsError;
use portableos_models::{CpuArchitecture, ImageEdition, ImageFormat, ImageMetadata, OsFamily};

/// Result of inspecting the directory entries of a Windows installation ISO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsMediaInspection {
    pub format: ImageFormat,
    pub primary_image_path: String,
    pub split_part_count: u32,
    pub has_efi_boot_loader: bool,
    pub has_boot_wim: bool,
}

/// Validates an ISO/archive entry path against path traversal, null bytes, and drive escapes.
pub fn validate_iso_entry_path(raw: &str) -> Result<String, PortableOsError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(PortableOsError::InvalidInput(
            "ISO entry path is empty or contains null bytes".to_string(),
        ));
    }

    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsafe absolute or drive-prefixed ISO entry path: {raw}"
        )));
    }

    let segments: Vec<&str> = normalized.split('/').collect();
    if segments.contains(&"..") {
        return Err(PortableOsError::SafetyViolation(format!(
            "Path traversal detected in ISO entry path: {raw}"
        )));
    }

    Ok(normalized.to_ascii_lowercase())
}

/// Detects WIM, ESD, or split WIM (`.swm`) installation media and UEFI boot files.
pub fn inspect_windows_media_entries(
    entries: &[String],
) -> Result<WindowsMediaInspection, PortableOsError> {
    let mut normalized = Vec::with_capacity(entries.len());
    for entry in entries {
        normalized.push(validate_iso_entry_path(entry)?);
    }

    let has_efi_boot_loader = normalized.iter().any(|p| p == "efi/boot/bootx64.efi");
    let has_boot_wim = normalized.iter().any(|p| p == "sources/boot.wim");

    if normalized.iter().any(|p| p == "sources/install.wim") {
        return Ok(WindowsMediaInspection {
            format: ImageFormat::Wim,
            primary_image_path: "sources/install.wim".to_string(),
            split_part_count: 1,
            has_efi_boot_loader,
            has_boot_wim,
        });
    }

    if normalized.iter().any(|p| p == "sources/install.esd") {
        return Ok(WindowsMediaInspection {
            format: ImageFormat::Esd,
            primary_image_path: "sources/install.esd".to_string(),
            split_part_count: 1,
            has_efi_boot_loader,
            has_boot_wim,
        });
    }

    let swm_parts: Vec<&String> = normalized
        .iter()
        .filter(|p| p.starts_with("sources/install") && p.ends_with(".swm"))
        .collect();

    if !swm_parts.is_empty() {
        return Ok(WindowsMediaInspection {
            format: ImageFormat::Swm,
            primary_image_path: "sources/install.swm".to_string(),
            split_part_count: swm_parts.len() as u32,
            has_efi_boot_loader,
            has_boot_wim,
        });
    }

    Err(PortableOsError::ParseError(
        "No supported Windows image found (expected install.wim, install.esd, or install*.swm)"
            .to_string(),
    ))
}

/// Validates that a supplied SHA-256 hex digest is well-formed (64 hex chars) and matches.
pub fn verify_sha256_hex(expected: &str, actual: &str) -> Result<bool, PortableOsError> {
    let clean_expected = expected.trim().to_ascii_lowercase();
    let clean_actual = actual.trim().to_ascii_lowercase();

    for (label, value) in [("expected", &clean_expected), ("actual", &clean_actual)] {
        if value.len() != 64 || !value.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(PortableOsError::InvalidInput(format!(
                "Invalid {label} SHA-256 digest length or characters"
            )));
        }
    }

    Ok(clean_expected == clean_actual)
}

/// Deterministic sample images for Phase 3 UI development and automated tests.
pub fn simulated_images() -> Vec<ImageMetadata> {
    vec![
        ImageMetadata {
            id: "img-win11".to_string(),
            file_name: "Win11_24H2_English_x64.iso".to_string(),
            os_family: OsFamily::Windows,
            display_name: "Windows 11 24H2".to_string(),
            format: ImageFormat::Esd,
            split_part_count: 1,
            size_bytes: 5_819_596_800,
            sha256: "8f3a1c2d4e5f60718293a4b5c6d7e8f90123456789abcdef0123456789abc91e".to_string(),
            sha256_verified: true,
            has_efi_boot_loader: true,
            has_boot_wim: true,
            editions: vec![
                ImageEdition {
                    index: 1,
                    name: "Windows 11 Home".to_string(),
                    description: "Windows 11 Home (x64)".to_string(),
                    architecture: CpuArchitecture::X64,
                    expanded_size_bytes: 19_800_000_000,
                    version: Some("10.0.26100".to_string()),
                },
                ImageEdition {
                    index: 6,
                    name: "Windows 11 Pro".to_string(),
                    description: "Windows 11 Pro (x64)".to_string(),
                    architecture: CpuArchitecture::X64,
                    expanded_size_bytes: 21_400_000_000,
                    version: Some("10.0.26100".to_string()),
                },
            ],
        },
        ImageMetadata {
            id: "img-win10-swm".to_string(),
            file_name: "Win10_22H2_Split_x64.iso".to_string(),
            os_family: OsFamily::Windows,
            display_name: "Windows 10 22H2 (Split WIM)".to_string(),
            format: ImageFormat::Swm,
            split_part_count: 2,
            size_bytes: 4_724_464_025,
            sha256: "3c11aa22bb33cc44dd55ee66ff77889900112233445566778899aabbccddeeff".to_string(),
            sha256_verified: true,
            has_efi_boot_loader: true,
            has_boot_wim: true,
            editions: vec![ImageEdition {
                index: 1,
                name: "Windows 10 Pro".to_string(),
                description: "Windows 10 Pro (x64 split WIM)".to_string(),
                architecture: CpuArchitecture::X64,
                expanded_size_bytes: 16_900_000_000,
                version: Some("10.0.19045".to_string()),
            }],
        },
        ImageMetadata {
            id: "img-ubuntu".to_string(),
            file_name: "ubuntu-24.04.1-desktop-amd64.iso".to_string(),
            os_family: OsFamily::Linux,
            display_name: "Ubuntu 24.04 LTS".to_string(),
            format: ImageFormat::Iso,
            split_part_count: 1,
            size_bytes: 6_206_226_432,
            sha256: "4b10aa22bb33cc44dd55ee66ff77889900112233445566778899aabbccdd7d22".to_string(),
            sha256_verified: true,
            has_efi_boot_loader: true,
            has_boot_wim: false,
            editions: vec![ImageEdition {
                index: 1,
                name: "Ubuntu 24.04.1 LTS Desktop".to_string(),
                description: "Native Linux desktop installation (amd64)".to_string(),
                architecture: CpuArchitecture::X64,
                expanded_size_bytes: 14_500_000_000,
                version: Some("24.04.1".to_string()),
            }],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal_and_drive_prefixes() {
        assert!(validate_iso_entry_path("../evil.wim").is_err());
        assert!(validate_iso_entry_path("sources/../../cmd.exe").is_err());
        assert!(validate_iso_entry_path("C:\\Windows\\System32").is_err());
        assert!(validate_iso_entry_path("/etc/passwd").is_err());
        assert_eq!(
            validate_iso_entry_path("sources\\install.wim").unwrap(),
            "sources/install.wim"
        );
    }

    #[test]
    fn detects_split_wim_media_and_boot_files() {
        let entries = vec![
            "efi/boot/bootx64.efi".to_string(),
            "sources/boot.wim".to_string(),
            "sources/install.swm".to_string(),
            "sources/install2.swm".to_string(),
        ];
        let info = inspect_windows_media_entries(&entries).expect("valid split WIM");
        assert_eq!(info.format, ImageFormat::Swm);
        assert_eq!(info.split_part_count, 2);
        assert!(info.has_efi_boot_loader);
        assert!(info.has_boot_wim);
    }

    #[test]
    fn validates_sha256_hex_digest() {
        let good = "8f3a1c2d4e5f60718293a4b5c6d7e8f90123456789abcdef0123456789abc91e";
        assert!(verify_sha256_hex(good, &good.to_ascii_uppercase()).unwrap());
        assert!(!verify_sha256_hex(good, &"0".repeat(64)).unwrap());
        assert!(verify_sha256_hex("short", good).is_err());
    }
}
