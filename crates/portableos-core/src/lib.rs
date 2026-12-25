//! Core orchestration traits, shared deployment boundaries, and cryptographic digest helpers.

pub mod hash;

pub use hash::{
    constant_time_eq, csprng_bytes, csprng_hex, hmac_sha256_hex, sha256_bytes, sha256_hex,
    sha256_str,
};
pub use portableos_errors::PortableOsError;
pub use portableos_models::{AppInfo, BackendMode, OsFamily};
