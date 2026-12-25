//! Shared immutable ISO, Windows image, and edition models (Phase 3 — Topics 16–20).

use serde::{Deserialize, Serialize};

use crate::OsFamily;

/// Supported installation image container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ImageFormat {
    Wim,
    Esd,
    Swm,
    Iso,
}

/// CPU architecture of an operating system image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuArchitecture {
    X64,
    X86,
    Arm64,
    Unknown,
}

impl CpuArchitecture {
    pub fn from_dism_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "x64" | "amd64" | "x86_64" => Self::X64,
            "x86" | "i386" => Self::X86,
            "arm64" | "aarch64" => Self::Arm64,
            _ => Self::Unknown,
        }
    }
}

/// Individual OS edition inside a WIM/ESD/SWM container or Linux ISO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageEdition {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub architecture: CpuArchitecture,
    pub expanded_size_bytes: u64,
    pub version: Option<String>,
}

/// Complete inspection metadata for an installation ISO/image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageMetadata {
    pub id: String,
    pub file_name: String,
    pub os_family: OsFamily,
    pub display_name: String,
    pub format: ImageFormat,
    pub split_part_count: u32,
    pub size_bytes: u64,
    pub sha256: String,
    pub sha256_verified: bool,
    pub has_efi_boot_loader: bool,
    pub has_boot_wim: bool,
    pub editions: Vec<ImageEdition>,
}

/// Compatibility check result severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckSeverity {
    Pass,
    Warning,
    Error,
}

/// Single diagnostic check produced before generating a deployment plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityCheck {
    pub code: String,
    pub severity: CheckSeverity,
    pub message: String,
}

/// Aggregated compatibility report for an `(image, edition, disk)` combination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub checks: Vec<CompatibilityCheck>,
}
