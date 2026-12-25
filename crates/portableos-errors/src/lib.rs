//! Typed error hierarchy across all Xivig PortableOS crates.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message", rename_all = "kebab-case")]
pub enum PortableOsError {
    #[error("Operation blocked by safety policy: {0}")]
    SafetyViolation(String),

    #[error("Target disk identity mismatch: {0}")]
    DiskIdentityMismatch(String),

    #[error("Disk not found: {0}")]
    DiskNotFound(String),

    #[error("Failed to read storage metadata: {0}")]
    StorageReadError(String),

    #[error("Failed to parse metadata: {0}")]
    ParseError(String),

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("Operation is not yet implemented: {0}")]
    NotImplemented(String),
}
