//! Read-only storage abstraction, identity revalidation, and simulated backend (Phase 2).

pub mod simulator;

use portableos_errors::PortableOsError;
use portableos_models::{DiskFingerprint, DiskInfo};
pub use simulator::SimulatedStorageBackend;

/// Strictly read-only storage inspection contract (Safety Rule 1).
/// Mutating disk operations are intentionally absent from this trait.
pub trait StorageProvider {
    fn list_disks(&self) -> Result<Vec<DiskInfo>, PortableOsError>;

    fn inspect_disk(&self, device_id: &str) -> Result<DiskInfo, PortableOsError>;

    /// Re-queries a disk and verifies every identity field matches `expected` (Safety Rule 4).
    fn revalidate_identity(&self, expected: &DiskFingerprint) -> Result<DiskInfo, PortableOsError> {
        let current = self.inspect_disk(&expected.device_id)?;
        if !expected.matches_strictly(&current.fingerprint) {
            return Err(PortableOsError::DiskIdentityMismatch(format!(
                "Disk {} no longer matches approved fingerprint (expected unique_id={}, got={})",
                expected.device_id, expected.unique_id, current.fingerprint.unique_id
            )));
        }
        Ok(current)
    }
}
