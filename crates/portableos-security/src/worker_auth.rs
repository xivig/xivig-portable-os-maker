//! HMAC-SHA256 authenticated worker request envelope (v2: full request-body digest, short TTL,
//! constant-time verification).
//!
//! Binds every worker request to:
//! - `request_id`
//! - `operation_kind`
//! - `plan_digest` (canonical full deployment plan)
//! - `request_body_digest` (SHA-256 of canonical `(approval_token, operation)` covering
//!   `source_image_path`, `expected_sha256`, `compact_os`, `scratch_dir`, `target_fingerprint`,
//!   `image_metadata`, `edition_index`, `install_method`, and `typed_confirmation`)
//! - `issued_at_unix` / `expires_at_unix` (60s TTL)

use portableos_core::{constant_time_eq, hmac_sha256_hex};
use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};

/// Maximum lifetime of an authenticated worker request envelope (60 seconds).
pub const WORKER_AUTH_TTL_SECONDS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerAuthEnvelope {
    pub request_id: String,
    pub operation_kind: String,
    pub plan_digest: String,
    pub request_body_digest: String,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
    pub signature_hex: String,
}

fn canonical_auth_payload(
    request_id: &str,
    operation_kind: &str,
    plan_digest: &str,
    request_body_digest: &str,
    issued_at_unix: u64,
    expires_at_unix: u64,
) -> String {
    format!(
        "xv-auth-v2|{request_id}|{operation_kind}|{plan_digest}|{request_body_digest}|{issued_at_unix}|{expires_at_unix}"
    )
}

impl WorkerAuthEnvelope {
    /// Signs a short-lived worker request envelope authenticating the complete request body.
    pub fn sign(
        key: &[u8],
        request_id: &str,
        operation_kind: &str,
        plan_digest: &str,
        request_body_digest: &str,
        now_unix: u64,
    ) -> Self {
        let expires_at_unix = now_unix.saturating_add(WORKER_AUTH_TTL_SECONDS);
        let payload = canonical_auth_payload(
            request_id,
            operation_kind,
            plan_digest,
            request_body_digest,
            now_unix,
            expires_at_unix,
        );
        let signature_hex = hmac_sha256_hex(key, payload.as_bytes());
        Self {
            request_id: request_id.to_string(),
            operation_kind: operation_kind.to_string(),
            plan_digest: plan_digest.to_string(),
            request_body_digest: request_body_digest.to_string(),
            issued_at_unix: now_unix,
            expires_at_unix,
            signature_hex,
        }
    }

    /// Verifies expiry, field binding, full request-body digest, and constant-time HMAC-SHA256 tag.
    pub fn verify(
        &self,
        key: &[u8],
        expected_request_id: &str,
        expected_operation_kind: &str,
        expected_plan_digest: &str,
        expected_request_body_digest: &str,
        now_unix: u64,
    ) -> Result<(), PortableOsError> {
        if now_unix > self.expires_at_unix || self.expires_at_unix < self.issued_at_unix {
            return Err(PortableOsError::SafetyViolation(
                "Worker request authorization envelope expired".to_string(),
            ));
        }
        if !constant_time_eq(&self.request_id, expected_request_id) {
            return Err(PortableOsError::SafetyViolation(
                "Worker auth request_id mismatch".to_string(),
            ));
        }
        if !constant_time_eq(&self.operation_kind, expected_operation_kind) {
            return Err(PortableOsError::SafetyViolation(
                "Worker auth operation_kind mismatch".to_string(),
            ));
        }
        if !constant_time_eq(&self.plan_digest, expected_plan_digest) {
            return Err(PortableOsError::DiskIdentityMismatch(
                "Worker auth plan_digest mismatch".to_string(),
            ));
        }
        if !constant_time_eq(&self.request_body_digest, expected_request_body_digest) {
            return Err(PortableOsError::SafetyViolation(
                "Worker auth request_body_digest mismatch (request body was modified)".to_string(),
            ));
        }
        let payload = canonical_auth_payload(
            &self.request_id,
            &self.operation_kind,
            &self.plan_digest,
            &self.request_body_digest,
            self.issued_at_unix,
            self.expires_at_unix,
        );
        let expected_sig = hmac_sha256_hex(key, payload.as_bytes());
        if !constant_time_eq(&self.signature_hex, &expected_sig) {
            return Err(PortableOsError::SafetyViolation(
                "Worker request HMAC signature verification failed".to_string(),
            ));
        }
        Ok(())
    }
}

/// Computes an HMAC-SHA256 authentication tag for a single worker progress line (`xv-prog-v1`).
pub fn compute_progress_mac_hex(
    key: &[u8],
    request_id: &str,
    plan_digest: &str,
    stage: &str,
    program: &str,
    stage_percent: Option<f32>,
    message: &str,
) -> String {
    let pct_str = stage_percent.map(|v| format!("{v:.3}")).unwrap_or_default();
    let payload =
        format!("xv-prog-v1|{request_id}|{plan_digest}|{stage}|{program}|{pct_str}|{message}");
    hmac_sha256_hex(key, payload.as_bytes())
}

/// Verifies a worker progress line HMAC in constant time.
#[allow(clippy::too_many_arguments)]
pub fn verify_progress_mac(
    key: &[u8],
    request_id: &str,
    plan_digest: &str,
    stage: &str,
    program: &str,
    stage_percent: Option<f32>,
    message: &str,
    actual_mac_hex: &str,
) -> Result<(), PortableOsError> {
    let expected = compute_progress_mac_hex(
        key,
        request_id,
        plan_digest,
        stage,
        program,
        stage_percent,
        message,
    );
    if !constant_time_eq(&expected, actual_mac_hex) {
        return Err(PortableOsError::SafetyViolation(
            "Worker progress HMAC verification failed (possible spoofed progress event)"
                .to_string(),
        ));
    }
    Ok(())
}

/// Computes an HMAC-SHA256 authentication tag for a worker completion result (`xv-result-v1`),
/// binding `ok`, `output_json`, and `error` to the exact `request_id` and `plan_digest`.
pub fn compute_result_mac_hex(
    key: &[u8],
    request_id: &str,
    plan_digest: &str,
    ok: bool,
    output_json: Option<&str>,
    error: Option<&str>,
) -> String {
    let payload = format!(
        "xv-result-v1|{request_id}|{plan_digest}|{ok}|{}|{}",
        output_json.unwrap_or(""),
        error.unwrap_or("")
    );
    hmac_sha256_hex(key, payload.as_bytes())
}

/// Verifies a worker completion result HMAC in constant time.
pub fn verify_result_mac(
    key: &[u8],
    request_id: &str,
    plan_digest: &str,
    ok: bool,
    output_json: Option<&str>,
    error: Option<&str>,
    actual_mac_hex: &str,
) -> Result<(), PortableOsError> {
    let expected = compute_result_mac_hex(key, request_id, plan_digest, ok, output_json, error);
    if !constant_time_eq(&expected, actual_mac_hex) {
        return Err(PortableOsError::SafetyViolation(
            "Worker result HMAC verification failed (result may be spoofed or tampered)"
                .to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticates_progress_lines_and_rejects_spoofing() {
        let key = b"ephemeral-session-key-32-bytes!!";
        let mac = compute_progress_mac_hex(
            key,
            "req-1",
            "plan-hash",
            "apply-image",
            "dism.exe",
            Some(42.5),
            "42.5% complete",
        );
        assert!(verify_progress_mac(
            key,
            "req-1",
            "plan-hash",
            "apply-image",
            "dism.exe",
            Some(42.5),
            "42.5% complete",
            &mac
        )
        .is_ok());
        assert!(verify_progress_mac(
            key,
            "req-1",
            "plan-hash",
            "apply-image",
            "dism.exe",
            Some(99.9),
            "42.5% complete",
            &mac
        )
        .is_err());
        assert!(verify_progress_mac(
            b"wrong-key",
            "req-1",
            "plan-hash",
            "apply-image",
            "dism.exe",
            Some(42.5),
            "42.5% complete",
            &mac
        )
        .is_err());
    }

    #[test]
    fn authenticates_worker_result_and_rejects_spoofing() {
        let key = b"ephemeral-session-key-32-bytes!!";
        let mac = compute_result_mac_hex(key, "req-1", "plan-hash", true, Some("{\"ok\":1}"), None);
        assert!(verify_result_mac(
            key,
            "req-1",
            "plan-hash",
            true,
            Some("{\"ok\":1}"),
            None,
            &mac
        )
        .is_ok());
        // Flip ok -> false or tamper output
        assert!(verify_result_mac(
            key,
            "req-1",
            "plan-hash",
            false,
            Some("{\"ok\":1}"),
            None,
            &mac
        )
        .is_err());
        assert!(verify_result_mac(
            key,
            "req-1",
            "plan-hash",
            true,
            Some("{\"ok\":9}"),
            None,
            &mac
        )
        .is_err());
        assert!(verify_result_mac(
            b"wrong-key",
            "req-1",
            "plan-hash",
            true,
            Some("{\"ok\":1}"),
            None,
            &mac
        )
        .is_err());
    }

    #[test]
    fn verifies_valid_envelope_and_rejects_tamper_expiry_and_wrong_key() {
        let key = b"ephemeral-session-key-32-bytes!!";
        let env = WorkerAuthEnvelope::sign(
            key,
            "req-1234",
            "windows-deploy",
            "abc123",
            "bodyhash1",
            1000,
        );
        assert!(env
            .verify(
                key,
                "req-1234",
                "windows-deploy",
                "abc123",
                "bodyhash1",
                1020
            )
            .is_ok());

        // Expired
        assert!(env
            .verify(
                key,
                "req-1234",
                "windows-deploy",
                "abc123",
                "bodyhash1",
                1061
            )
            .is_err());
        // Wrong key
        assert!(env
            .verify(
                b"other-key",
                "req-1234",
                "windows-deploy",
                "abc123",
                "bodyhash1",
                1020
            )
            .is_err());
        // Tampered plan digest
        assert!(env
            .verify(
                key,
                "req-1234",
                "windows-deploy",
                "evil999",
                "bodyhash1",
                1020
            )
            .is_err());
        // Tampered request body (e.g. source_image_path, compact_os, scratch_dir, expected_sha256)
        assert!(env
            .verify(
                key,
                "req-1234",
                "windows-deploy",
                "abc123",
                "tampered-body",
                1020
            )
            .is_err());
        // Cross-operation replay
        assert!(env
            .verify(key, "req-1234", "partition-op", "abc123", "bodyhash1", 1020)
            .is_err());
    }
}
