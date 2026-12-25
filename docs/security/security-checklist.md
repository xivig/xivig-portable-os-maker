# Security Hardening Checklist (Phase 7)

| Control | Implementation | Status |
| --- | --- | --- |
| Least-privilege Tauri capabilities | `apps/desktop/src-tauri/capabilities/default.json` (`core:default` only) | Verified |
| Strict CSP in Tauri shell | `apps/desktop/src-tauri/tauri.conf.json` | Verified |
| Privileged worker binary allowlist | `platform/windows/privilege` (`DiskPart`, `DISM`, `BCDBoot`, `ReAgentC` only) | Tested |
| Explicit destructive approval token | `portableos-security::verify_approval_token` (bound to `plan_id` + `unique_id`) | Tested |
| Pre-write disk identity revalidation | `portableos-security::enforce_pre_write_guard` | Tested |
| Host system disk hard-block | `DiskInfo::eligibility()` + `C:\Windows` blocks in adapters | Tested |
| Malicious ISO/path/ADS/UNC filtering | `validate_iso_entry_path` + `validate_safe_input_path` | Tested |
| No `unsafe` Rust code | Workspace lint `unsafe_code = "forbid"` | Enforced |
| Safe cancellation boundary | `portableos-executor::resolve_cancellation_status` | Tested |
