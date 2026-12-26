//! Destructive-operation approval tokens, pre-write identity revalidation guard,
//! and input/path hardening (Phase 7 — Topics 46–48 & 50).

pub mod approval;
pub mod secure_fs;
pub mod worker_auth;

pub use approval::{
    canonical_deployment_plan_json, compute_canonical_plan_digest, ApprovalStore, IssuedApproval,
    APPROVAL_TTL_SECONDS,
};
use portableos_errors::PortableOsError;
use portableos_models::{DeploymentPlan, DiskInfo};
use portableos_storage::StorageProvider;
pub use secure_fs::{
    apply_admin_only_windows_acl, apply_restrictive_windows_acl, ensure_admin_only_dir,
    ensure_restricted_dir, is_reparse_or_symlink, reject_reparse_ancestors,
    validate_contained_destination, write_exclusive_file,
};
use serde::{Deserialize, Serialize};
pub use worker_auth::{
    compute_progress_mac_hex, compute_result_mac_hex, verify_progress_mac, verify_result_mac,
    WorkerAuthEnvelope, WORKER_AUTH_TTL_SECONDS,
};

/// Explicit, single-plan approval token granted only after the user reviews exact changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DestructiveApprovalToken {
    pub plan_id: String,
    pub target_unique_id: String,
    pub target_device_id: String,
    pub confirmed_destructive: bool,
    pub external_caveat_acknowledged: bool,
}

/// Validates that an approval token matches the exact immutable plan and satisfies caveats.
pub fn verify_approval_token(
    plan: &DeploymentPlan,
    token: &DestructiveApprovalToken,
) -> Result<(), PortableOsError> {
    if !token.confirmed_destructive {
        return Err(PortableOsError::SafetyViolation(
            "Explicit destructive-operation confirmation is required".to_string(),
        ));
    }
    if token.plan_id != plan.plan_id {
        return Err(PortableOsError::SafetyViolation(format!(
            "Approval token plan_id `{}` does not match plan `{}`",
            token.plan_id, plan.plan_id
        )));
    }
    if token.target_unique_id != plan.target_fingerprint.unique_id
        || token.target_device_id != plan.target_fingerprint.device_id
    {
        return Err(PortableOsError::DiskIdentityMismatch(
            "Approval token is bound to a different target disk fingerprint".to_string(),
        ));
    }
    if plan.requires_external_caveat_ack && !token.external_caveat_acknowledged {
        return Err(PortableOsError::SafetyViolation(
            "External disk compatibility caveat must be explicitly acknowledged".to_string(),
        ));
    }
    Ok(())
}

/// Combined Safety Rules 4, 5, and 6 pre-write gate.
pub fn enforce_pre_write_guard<S: StorageProvider>(
    storage: &S,
    plan: &DeploymentPlan,
    token: &DestructiveApprovalToken,
) -> Result<DiskInfo, PortableOsError> {
    if !plan.compatibility.compatible {
        return Err(PortableOsError::SafetyViolation(
            "Incompatible deployment plan blocked by pre-write guard".to_string(),
        ));
    }
    verify_approval_token(plan, token)?;
    let revalidated = storage.revalidate_identity(&plan.target_fingerprint)?;
    if !revalidated.is_selectable_target() {
        return Err(PortableOsError::SafetyViolation(
            "Revalidated target disk is protected or read-only".to_string(),
        ));
    }
    Ok(revalidated)
}

/// Hardens user-supplied filename/label inputs against traversal, UNC escapes, ADS, and null bytes.
pub fn validate_safe_input_path(raw: &str) -> Result<&str, PortableOsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return Err(PortableOsError::InvalidInput(
            "Input path is empty or contains control characters".to_string(),
        ));
    }
    if trimmed.starts_with("\\\\") || trimmed.contains("..") {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsafe UNC or traversal path rejected: `{trimmed}`"
        )));
    }
    // Block NTFS Alternate Data Streams (`file.iso:hidden`) after an optional drive prefix like `C:\`.
    let after_drive = if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        &trimmed[2..]
    } else {
        trimmed
    };
    if after_drive.contains(':') {
        return Err(PortableOsError::SafetyViolation(format!(
            "Alternate data stream or extra colon rejected: `{trimmed}`"
        )));
    }
    Ok(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{
        BusType, CheckSeverity, CompatibilityCheck, CompatibilityReport, DiskFingerprint,
        InstallMethod,
    };
    use portableos_storage::SimulatedStorageBackend;

    fn sample_plan(disk: &DiskInfo) -> DeploymentPlan {
        DeploymentPlan {
            plan_id: "plan-sec-1".to_string(),
            profile_id: "windows-uefi-gpt".to_string(),
            image_id: "img-win11".to_string(),
            edition_index: 6,
            edition_name: "Windows 11 Pro".to_string(),
            install_method: InstallMethod::SingleBoot,
            target_fingerprint: disk.fingerprint.clone(),
            compatibility: CompatibilityReport {
                compatible: true,
                checks: vec![CompatibilityCheck {
                    code: "ok".to_string(),
                    severity: CheckSeverity::Pass,
                    message: "ok".to_string(),
                }],
            },
            before_partitions: vec![],
            after_partitions: vec![],
            steps: vec![],
            destructive_summary: vec![],
            requires_external_caveat_ack: disk.is_external
                || disk.fingerprint.bus_type == BusType::Usb,
            dry_run_only: true,
        }
    }

    #[test]
    fn enforces_approval_external_caveat_and_serial_drift() {
        let storage = SimulatedStorageBackend::default();
        let usb_disk = storage
            .inspect_disk("\\\\.\\PHYSICALDRIVE2")
            .expect("usb disk");
        let plan = sample_plan(&usb_disk);

        // Missing external caveat ack must fail.
        let unacked = DestructiveApprovalToken {
            plan_id: plan.plan_id.clone(),
            target_unique_id: usb_disk.fingerprint.unique_id.clone(),
            target_device_id: usb_disk.fingerprint.device_id.clone(),
            confirmed_destructive: true,
            external_caveat_acknowledged: false,
        };
        assert!(enforce_pre_write_guard(&storage, &plan, &unacked).is_err());

        // Valid token succeeds against matching storage.
        let valid = DestructiveApprovalToken {
            external_caveat_acknowledged: true,
            ..unacked
        };
        assert!(enforce_pre_write_guard(&storage, &plan, &valid).is_ok());

        // Serial drift MUST fail even with a valid approval token.
        let drifted = storage
            .with_serial_override("\\\\.\\PHYSICALDRIVE2", Some("ATTACKER-SWAP".to_string()));
        assert!(matches!(
            enforce_pre_write_guard(&drifted, &plan, &valid),
            Err(PortableOsError::DiskIdentityMismatch(_))
        ));
    }

    #[test]
    fn rejects_wrong_disk_token_and_blocks_system_disk() {
        let storage = SimulatedStorageBackend::default();
        let sys_disk = storage
            .inspect_disk("\\\\.\\PHYSICALDRIVE0")
            .expect("sys disk");
        let plan = sample_plan(&sys_disk);
        let token = DestructiveApprovalToken {
            plan_id: plan.plan_id.clone(),
            target_unique_id: sys_disk.fingerprint.unique_id.clone(),
            target_device_id: sys_disk.fingerprint.device_id.clone(),
            confirmed_destructive: true,
            external_caveat_acknowledged: true,
        };
        assert!(matches!(
            enforce_pre_write_guard(&storage, &plan, &token),
            Err(PortableOsError::SafetyViolation(_))
        ));

        let wrong_fp = DiskFingerprint {
            unique_id: "different-uid".to_string(),
            ..sys_disk.fingerprint.clone()
        };
        let wrong_token = DestructiveApprovalToken {
            target_unique_id: wrong_fp.unique_id,
            ..token
        };
        assert!(verify_approval_token(&plan, &wrong_token).is_err());
    }

    #[test]
    fn rejects_unc_traversal_and_ntfs_ads_paths() {
        assert!(validate_safe_input_path(r"\\evil-server\share\win.iso").is_err());
        assert!(validate_safe_input_path(r"D:\isos\..\secret.wim").is_err());
        assert!(validate_safe_input_path(r"D:\isos\win11.iso:zone").is_err());
        assert_eq!(
            validate_safe_input_path(r"D:\isos\Win11_24H2.iso").unwrap(),
            r"D:\isos\Win11_24H2.iso"
        );
    }
}
