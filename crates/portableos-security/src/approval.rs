//! Backend-managed one-time destructive-operation approval lifecycle (CRITICAL-03 & CRITICAL-04).
//!
//! Security guarantees:
//! - The caller NEVER supplies the expected confirmation phrase.
//! - Approval digests hash the complete canonical JSON representation of the plan + target
//!   disk fingerprint + operation kind + confirmation phrase.
//! - Tokens are single-use (`consumed` flipped atomically), short-lived (5 min TTL), and
//!   re-verified inside the privileged worker before any write executes.

use crate::DestructiveApprovalToken;
use portableos_core::{csprng_hex, sha256_str};
use portableos_errors::PortableOsError;
use portableos_models::DiskFingerprint;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default lifetime for an unconsumed destructive approval (5 minutes).
pub const APPROVAL_TTL_SECONDS: u64 = 300;
const DIGEST_VERSION: &str = "xv-plan-v2";

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Computes a versioned SHA-256 digest covering the COMPLETE canonical serialized plan.
pub fn compute_canonical_plan_digest(
    operation_kind: &str,
    plan_id: &str,
    fp: &DiskFingerprint,
    expected_phrase: &str,
    canonical_plan_json: &str,
) -> String {
    let payload = format!(
        "{DIGEST_VERSION}|{operation_kind}|{plan_id}|{}|{}|{}|{}|{}|{}|{}|{canonical_plan_json}",
        fp.disk_number,
        fp.device_id,
        fp.model,
        fp.serial.as_deref().unwrap_or(""),
        fp.capacity_bytes,
        fp.unique_id,
        expected_phrase.trim(),
    );
    sha256_str(&payload)
}

/// Public receipt returned to the UI after backend approval issuance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedApproval {
    pub approval_id: String,
    pub plan_id: String,
    pub operation_kind: String,
    pub plan_digest: String,
    pub target_unique_id: String,
    pub target_device_id: String,
    pub expires_at_unix: u64,
    pub external_caveat_acknowledged: bool,
}

#[derive(Debug, Clone)]
struct StoredApproval {
    issued: IssuedApproval,
    confirmation_phrase: String,
    consumed: bool,
}

/// Thread-safe backend store enforcing single-use, expiring, full-plan-digest-bound approvals.
#[derive(Debug, Clone, Default)]
pub struct ApprovalStore {
    inner: Arc<Mutex<HashMap<String, StoredApproval>>>,
}

impl ApprovalStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issues a single-use approval strictly against a **backend-generated** plan & phrase.
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        &self,
        operation_kind: &str,
        plan_id: &str,
        fp: &DiskFingerprint,
        backend_expected_phrase: &str,
        user_typed_confirmation: &str,
        canonical_plan_json: &str,
        requires_external_caveat: bool,
        external_caveat_acknowledged: bool,
    ) -> Result<IssuedApproval, PortableOsError> {
        let expected = backend_expected_phrase.trim();
        if user_typed_confirmation.trim() != expected {
            return Err(PortableOsError::SafetyViolation(format!(
                "Confirmation phrase mismatch (expected `{expected}`)"
            )));
        }
        if requires_external_caveat && !external_caveat_acknowledged {
            return Err(PortableOsError::SafetyViolation(
                "External disk compatibility caveat must be explicitly acknowledged".to_string(),
            ));
        }

        let now = now_unix_secs();
        let plan_digest = compute_canonical_plan_digest(
            operation_kind,
            plan_id,
            fp,
            expected,
            canonical_plan_json,
        );
        let approval_id = format!("appr-{}", csprng_hex::<16>()?);

        let issued = IssuedApproval {
            approval_id: approval_id.clone(),
            plan_id: plan_id.to_string(),
            operation_kind: operation_kind.to_string(),
            plan_digest,
            target_unique_id: fp.unique_id.clone(),
            target_device_id: fp.device_id.clone(),
            expires_at_unix: now.saturating_add(APPROVAL_TTL_SECONDS),
            external_caveat_acknowledged,
        };

        let mut map = self
            .inner
            .lock()
            .map_err(|_| PortableOsError::SafetyViolation("Approval store poisoned".to_string()))?;
        map.retain(|_, v| !v.consumed && v.issued.expires_at_unix >= now);
        map.insert(
            approval_id,
            StoredApproval {
                issued: issued.clone(),
                confirmation_phrase: expected.to_string(),
                consumed: false,
            },
        );
        Ok(issued)
    }

    /// Atomically verifies and consumes an approval once, returning `(token, verified_plan_digest)`.
    pub fn consume(
        &self,
        approval_id: &str,
        operation_kind: &str,
        plan_id: &str,
        fp: &DiskFingerprint,
        backend_expected_phrase: &str,
        canonical_plan_json: &str,
    ) -> Result<(DestructiveApprovalToken, String), PortableOsError> {
        let now = now_unix_secs();
        let mut map = self
            .inner
            .lock()
            .map_err(|_| PortableOsError::SafetyViolation("Approval store poisoned".to_string()))?;

        let entry = map.get_mut(approval_id).ok_or_else(|| {
            PortableOsError::SafetyViolation(
                "Missing or unknown backend approval ID (approve the exact plan first)".to_string(),
            )
        })?;

        if entry.consumed {
            return Err(PortableOsError::SafetyViolation(
                "Approval token has already been consumed (one-time use enforced)".to_string(),
            ));
        }
        if now > entry.issued.expires_at_unix {
            entry.consumed = true;
            return Err(PortableOsError::SafetyViolation(
                "Approval token has expired — review and re-approve the plan".to_string(),
            ));
        }
        if entry.issued.operation_kind != operation_kind || entry.issued.plan_id != plan_id {
            return Err(PortableOsError::SafetyViolation(
                "Approval token does not match the requested operation/plan".to_string(),
            ));
        }
        if entry.confirmation_phrase != backend_expected_phrase.trim() {
            return Err(PortableOsError::SafetyViolation(
                "Approval token confirmation phrase mismatch".to_string(),
            ));
        }

        let current_digest = compute_canonical_plan_digest(
            operation_kind,
            plan_id,
            fp,
            backend_expected_phrase,
            canonical_plan_json,
        );
        if entry.issued.plan_digest != current_digest {
            return Err(PortableOsError::DiskIdentityMismatch(
                "Full canonical plan or disk identity drifted since approval was issued"
                    .to_string(),
            ));
        }

        entry.consumed = true;
        let digest = entry.issued.plan_digest.clone();
        Ok((
            DestructiveApprovalToken {
                plan_id: entry.issued.plan_id.clone(),
                target_unique_id: entry.issued.target_unique_id.clone(),
                target_device_id: entry.issued.target_device_id.clone(),
                confirmed_destructive: true,
                external_caveat_acknowledged: entry.issued.external_caveat_acknowledged,
            },
            digest,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::BusType;

    fn sample_fp() -> DiskFingerprint {
        DiskFingerprint {
            disk_number: 6,
            device_id: r"\\.\PHYSICALDRIVE6".to_string(),
            model: "USB DISK 2.0".to_string(),
            serial: Some("SER-1".to_string()),
            capacity_bytes: 64 * 1024 * 1024 * 1024,
            bus_type: BusType::Usb,
            unique_id: "uid-usb-6".to_string(),
        }
    }

    #[test]
    fn issues_and_consumes_full_digest_bound_approval() {
        let store = ApprovalStore::new();
        let fp = sample_fp();
        let plan_json = r#"{"partitions":[{"role":"efi","size":104857600}]}"#;
        let issued = store
            .issue(
                "windows-deploy",
                "plan-1",
                &fp,
                "ERASE DISK 6",
                "ERASE DISK 6",
                plan_json,
                true,
                true,
            )
            .expect("issue succeeds");

        // Modifying even one byte of the canonical plan JSON MUST fail!
        let tampered_json = r#"{"partitions":[{"role":"efi","size":999999999}]}"#;
        assert!(matches!(
            store.consume(
                &issued.approval_id,
                "windows-deploy",
                "plan-1",
                &fp,
                "ERASE DISK 6",
                tampered_json,
            ),
            Err(PortableOsError::DiskIdentityMismatch(_))
        ));

        // Exact canonical plan succeeds once.
        let (token, digest) = store
            .consume(
                &issued.approval_id,
                "windows-deploy",
                "plan-1",
                &fp,
                "ERASE DISK 6",
                plan_json,
            )
            .expect("consume succeeds");
        assert!(token.confirmed_destructive);
        assert_eq!(digest, issued.plan_digest);

        // Replay MUST fail.
        assert!(store
            .consume(
                &issued.approval_id,
                "windows-deploy",
                "plan-1",
                &fp,
                "ERASE DISK 6",
                plan_json,
            )
            .is_err());
    }
}
