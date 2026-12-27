//! Hardened zero-file IPC client launcher for `xivig-os-worker.exe`.
//!
//! Security guarantees (zero `unsafe` Rust):
//! - Authenticode signature verification before UAC elevation:
//!   - Always hard-blocks `HashMismatch`, `NotTrusted`, broken signatures, or publisher thumbprint
//!     mismatch when `XIVIG_WORKER_CERT_THUMBPRINT` is pinned at compile time.
//!   - Hard-blocks `NotSigned` whenever `--features require-signed-worker` OR
//!     `XIVIG_WORKER_CERT_THUMBPRINT` is configured.
//! - Uses a single-instance, Admin/SYSTEM-only bidirectional (`InOut`) Windows Named Pipe
//!   (`\\.\pipe\xivig-key-<csprng-id>`, `DENY NETWORK`, `ALLOW SYSTEM`, `ALLOW Administrators`).
//! - Calls kernel `GetNamedPipeClientProcessId` in the launcher and verifies `clientPid == $p.Id`
//!   BEFORE transmitting the 256-bit CSPRNG HMAC key or signed request JSON (blocks racing clients).
//! - Streams HMAC-authenticated `progress` (`xv-prog-v1`) and `result` (`xv-result-v1`) frames
//!   back over the exact same duplex pipe — ZERO key, request, progress, or result files on disk.
//! - Compiles out `CloneMigrate` and `PartitionOp` in the default 1.0 build.

use portableos_core::{csprng_bytes, csprng_hex, hmac_sha256_hex, sha256_str};
use portableos_errors::PortableOsError;
use portableos_models::{DiskFingerprint, ImageMetadata, InstallMethod};
use portableos_security::{
    reject_reparse_ancestors, verify_progress_mac, verify_result_mac, DestructiveApprovalToken,
    WorkerAuthEnvelope,
};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(any(
    feature = "os-migration-real",
    feature = "experimental-destructive-tools"
))]
use windows_engine::CloneMode;
#[cfg(any(
    feature = "experimental-destructive-tools",
    feature = "partition-utility-real"
))]
use windows_engine::PartitionAction;
use windows_engine::{ActiveJobCancel, ProgressUpdate};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WorkerOperationPayload {
    WindowsDeploy {
        target_fingerprint: DiskFingerprint,
        image_metadata: ImageMetadata,
        edition_index: u32,
        source_image_path: String,
        expected_sha256: Option<String>,
        install_method: InstallMethod,
        compact_os: bool,
        scratch_dir: Option<String>,
        oobe_options: Option<windows_engine::WindowsOobeOptions>,
        typed_confirmation: String,
    },
    VentoyInstall {
        target_fingerprint: DiskFingerprint,
        drive_root: String,
        ventoy_exe_path: String,
        expected_ventoy_sha256: String,
        fs_name: String,
        support_secure_boot: bool,
        update_only: bool,
    },
    #[cfg(any(
        feature = "os-migration-real",
        feature = "experimental-destructive-tools"
    ))]
    CloneMigrate {
        source_fingerprint: DiskFingerprint,
        target_fingerprint: DiskFingerprint,
        mode: CloneMode,
        typed_confirmation: String,
    },
    #[cfg(any(
        feature = "os-migration-real",
        feature = "experimental-destructive-tools"
    ))]
    MultiCloneMigrate {
        source_fingerprint: DiskFingerprint,
        target_fingerprints: Vec<DiskFingerprint>,
        mode: CloneMode,
        max_concurrency: usize,
        typed_confirmation: String,
    },
    #[cfg(feature = "experimental-destructive-tools")]
    RawDiskClone {
        source_fingerprint: DiskFingerprint,
        target_fingerprint: DiskFingerprint,
        verify_readback: bool,
        live_os_ack: bool,
        typed_confirmation: String,
    },
    #[cfg(feature = "partition-utility-real")]
    PartitionOp {
        target_fingerprint: DiskFingerprint,
        action: PartitionAction,
        typed_confirmation: String,
    },
}

impl WorkerOperationPayload {
    pub fn kind_name(&self) -> &'static str {
        match self {
            WorkerOperationPayload::WindowsDeploy { .. } => "windows-deploy",
            WorkerOperationPayload::VentoyInstall { .. } => "ventoy-install",
            #[cfg(any(
                feature = "os-migration-real",
                feature = "experimental-destructive-tools"
            ))]
            WorkerOperationPayload::CloneMigrate { .. } => "clone-migrate",
            #[cfg(any(
                feature = "os-migration-real",
                feature = "experimental-destructive-tools"
            ))]
            WorkerOperationPayload::MultiCloneMigrate { .. } => "multi-clone-migrate",
            #[cfg(feature = "experimental-destructive-tools")]
            WorkerOperationPayload::RawDiskClone { .. } => "raw-disk-clone",
            #[cfg(feature = "partition-utility-real")]
            WorkerOperationPayload::PartitionOp { .. } => "partition-op",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkerJobRequest {
    request_id: String,
    approval_token: DestructiveApprovalToken,
    expected_plan_digest: String,
    auth_envelope: WorkerAuthEnvelope,
    operation: WorkerOperationPayload,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerProgressLine {
    stage: String,
    program: String,
    stage_percent: Option<f32>,
    message: String,
    mac_hex: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerJobResult {
    request_id: String,
    ok: bool,
    output_json: Option<String>,
    error: Option<String>,
    result_mac_hex: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "frame", rename_all = "kebab-case")]
enum WorkerPipeMessage {
    Progress(WorkerProgressLine),
    Result(WorkerJobResult),
}

fn generate_unpredictable_request_id(_prefix: &str) -> Result<String, PortableOsError> {
    Ok(format!("req-{}", csprng_hex::<16>()?))
}

fn generate_ephemeral_key() -> Result<[u8; 32], PortableOsError> {
    csprng_bytes::<32>()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerDiagnostics {
    pub resolved_resource_dir: Option<String>,
    pub resolved_worker_path: Option<String>,
    pub worker_exists: bool,
    pub signature_status: String,
    pub policy_ok: bool,
    pub error: Option<String>,
}

/// Read-only diagnostic reporting exact Tauri `resource_dir()`, resolved worker path, and signature policy status.
pub fn inspect_worker_diagnostics(app: &tauri::AppHandle) -> WorkerDiagnostics {
    use tauri::Manager;
    let resolved_resource_dir = app
        .path()
        .resource_dir()
        .ok()
        .map(|p| p.display().to_string());
    match locate_worker_binary(Some(app)) {
        Ok(path) => {
            let path_str = path.display().to_string();
            let (signature_status, policy_ok, error) =
                match verify_worker_authenticode_status(&path) {
                    Ok(()) => ("PolicyPassed".to_string(), true, None),
                    Err(e) => ("PolicyBlocked".to_string(), false, Some(e.to_string())),
                };
            WorkerDiagnostics {
                resolved_resource_dir,
                resolved_worker_path: Some(path_str),
                worker_exists: true,
                signature_status,
                policy_ok,
                error,
            }
        }
        Err(e) => WorkerDiagnostics {
            resolved_resource_dir,
            resolved_worker_path: None,
            worker_exists: false,
            signature_status: "Missing".to_string(),
            policy_ok: false,
            error: Some(e.to_string()),
        },
    }
}

/// Strips Windows verbatim prefix (`\\?\`) so PowerShell `Get-AuthenticodeSignature` /
/// `Start-Process` and error diagnostics receive standard clean paths.
fn normalize_win_path(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path
    }
}

/// Builds deduplicated, safe co-located/bundled candidate paths for `xivig-os-worker.exe`
/// (never searching arbitrary parent directories, `%TEMP%`, or `%PATH%`).
fn worker_search_candidates(resource_dir: Option<&Path>, exe_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_unique = |p: PathBuf| {
        let norm = normalize_win_path(p);
        let key = norm.to_string_lossy().to_ascii_lowercase();
        if !out
            .iter()
            .any(|existing: &PathBuf| existing.to_string_lossy().to_ascii_lowercase() == key)
        {
            out.push(norm);
        }
    };

    if let Some(res_dir) = resource_dir {
        push_unique(res_dir.join("xivig-os-worker.exe"));
        push_unique(res_dir.join("resources").join("xivig-os-worker.exe"));
    }
    push_unique(exe_dir.join("xivig-os-worker.exe"));
    push_unique(exe_dir.join("resources").join("xivig-os-worker.exe"));
    out
}

/// Single worker-location contract (`HIGH-03` & `CRITICAL-01`):
/// 1. Check Tauri's managed resource directory (`BaseDirectory::Resource` / `app.path().resource_dir()`)
///    where NSIS and MSI install `xivig-os-worker.exe` (both flat and `resources\` layouts).
/// 2. Fall back to the directory containing the running executable (and its `resources\` subfolder)
///    for portable builds — no hardcoded developer paths.
pub fn locate_worker_binary(app: Option<&tauri::AppHandle>) -> Result<PathBuf, PortableOsError> {
    let res_dir = app.and_then(|handle| {
        use tauri::Manager;
        handle.path().resource_dir().ok()
    });

    let exe = std::env::current_exe().map_err(|e| {
        PortableOsError::StorageReadError(format!("cannot resolve executable path: {e}"))
    })?;
    let exe_dir = exe.parent().ok_or_else(|| {
        PortableOsError::StorageReadError("cannot resolve executable directory".to_string())
    })?;

    let candidates = worker_search_candidates(res_dir.as_deref(), exe_dir);
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    let searched: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
    Err(PortableOsError::SafetyViolation(format!(
        "Privileged worker `xivig-os-worker.exe` was not found alongside this executable. Keep `xivig-os-worker.exe` in the same folder (or in a `resources\\` subfolder), use the portable ZIP, or install via the Setup/MSI installer. Checked: {}",
        searched.join(", ")
    )))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Extracts a concise, user-facing message from PowerShell launcher stderr so raw
/// script source or multi-line boilerplate is never dumped into a modal dialog.
fn format_worker_launch_error(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return "UAC elevation was declined or worker exited before sending an authenticated result."
            .to_string();
    }
    if trimmed.contains("Add-Type -TypeDefinition") || trimmed.starts_with("$ErrorActionPreference")
    {
        let lines: Vec<&str> = trimmed
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if let Some(pos) = lines.iter().rposition(|l| l.starts_with(": ")) {
            return format!(
                "Worker launch failed: {}",
                lines[pos].trim_start_matches(": ").trim()
            );
        }
        if let Some(err_line) = lines.iter().rev().find(|l| {
            !l.starts_with("using ") && !l.starts_with("+ ") && !l.starts_with("At line:")
        }) {
            return format!("Worker launch failed: {err_line}");
        }
    }
    let clipped: String = trimmed.chars().take(420).collect();
    format!("Worker launch failed: {clipped}")
}

/// Returns `true` only when PowerShell reports the exact Windows untrusted-root chain error
/// (`CERT_E_UNTRUSTEDROOT`) without any revocation, expiry, corruption, or hash failure.
fn is_untrusted_root_status_message(status_message: &str) -> bool {
    let lower = status_message.to_ascii_lowercase();
    let is_untrusted_root = lower.contains("terminated in a root certificate which is not trusted")
        || (lower.contains("root certificate") && lower.contains("not trusted"));
    let has_fatal_indicator = lower.contains("revoked")
        || lower.contains("expired")
        || lower.contains("hash")
        || lower.contains("mismatch")
        || lower.contains("corrupt")
        || lower.contains("tamper")
        || lower.contains("not yet valid");
    is_untrusted_root && !has_fatal_indicator
}

/// Pure policy evaluator for worker Authenticode verification (unit-tested with negative cases).
#[allow(dead_code)]
fn check_worker_signature_policy(
    status: &str,
    thumbprint: &str,
    pinned_thumb: Option<&str>,
    require_signed: bool,
) -> Result<(), PortableOsError> {
    check_worker_signature_policy_with_detail(
        status,
        thumbprint,
        false,
        "",
        pinned_thumb,
        require_signed,
    )
}

/// Full policy evaluator that accepts a self-signed pinned worker whose chain reports
/// `UnknownError` **strictly** due to an untrusted root (`CERT_E_UNTRUSTEDROOT`), while
/// still failing closed on missing pins, wrong thumbprints, expired certs, hash mismatches,
/// revocations, or any other signature error.
fn check_worker_signature_policy_with_detail(
    status: &str,
    thumbprint: &str,
    time_valid: bool,
    status_message: &str,
    pinned_thumb: Option<&str>,
    require_signed: bool,
) -> Result<(), PortableOsError> {
    let trimmed_pin = pinned_thumb.map(str::trim).filter(|s| !s.is_empty());
    let must_be_signed = require_signed || trimmed_pin.is_some();

    match status {
        "Valid" => {
            if let Some(expected_thumb) = trimmed_pin {
                if !portableos_core::constant_time_eq(
                    &thumbprint.trim().to_ascii_uppercase(),
                    &expected_thumb.to_ascii_uppercase(),
                ) {
                    return Err(PortableOsError::SafetyViolation(
                        "Worker signer certificate thumbprint does not match pinned Xivig publisher"
                            .to_string(),
                    ));
                }
            } else if require_signed {
                return Err(PortableOsError::SafetyViolation(
                    "Signed-worker mode requires XIVIG_WORKER_CERT_THUMBPRINT to pin the trusted publisher"
                        .to_string(),
                ));
            }
            Ok(())
        }
        "UnknownError" => {
            if let Some(expected_thumb) = trimmed_pin {
                let thumb_matches = portableos_core::constant_time_eq(
                    &thumbprint.trim().to_ascii_uppercase(),
                    &expected_thumb.to_ascii_uppercase(),
                );
                if thumb_matches && time_valid && is_untrusted_root_status_message(status_message) {
                    tracing::warn!(
                        thumbprint = %thumbprint.trim(),
                        "Accepting pinned self-signed xivig-os-worker.exe (untrusted root chain only; PE digest & time window verified)"
                    );
                    return Ok(());
                }
                if !thumb_matches {
                    return Err(PortableOsError::SafetyViolation(
                        "Worker signer certificate thumbprint does not match pinned Xivig publisher (status: UnknownError)"
                            .to_string(),
                    ));
                }
                if !time_valid {
                    return Err(PortableOsError::SafetyViolation(
                        "Refusing to elevate xivig-os-worker.exe: signer certificate is expired or not yet valid"
                            .to_string(),
                    ));
                }
            }
            Err(PortableOsError::SafetyViolation(format!(
                "Refusing to elevate xivig-os-worker.exe with invalid signature status: `UnknownError` ({})",
                if status_message.trim().is_empty() {
                    "unverified chain"
                } else {
                    status_message.trim()
                }
            )))
        }
        "NotSigned" => {
            if must_be_signed {
                Err(PortableOsError::SafetyViolation(
                    "Refusing to elevate unsigned xivig-os-worker.exe (signed worker required)"
                        .to_string(),
                ))
            } else {
                tracing::warn!(
                    "xivig-os-worker.exe is unsigned (dev build; pin XIVIG_WORKER_CERT_THUMBPRINT + --features require-signed-worker for production)"
                );
                Ok(())
            }
        }
        other => Err(PortableOsError::SafetyViolation(format!(
            "Refusing to elevate xivig-os-worker.exe with invalid signature status: `{other}`"
        ))),
    }
}

/// Checks the Authenticode signature status (and pinned publisher certificate thumbprint via
/// `XIVIG_WORKER_CERT_THUMBPRINT`) of `xivig-os-worker.exe` before UAC elevation.
#[cfg(windows)]
fn verify_worker_authenticode_status(path: &Path) -> Result<(), PortableOsError> {
    let escaped = path.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$sig = Get-AuthenticodeSignature -LiteralPath '{escaped}'; \
         $cert = $sig.SignerCertificate; \
         $thumb = if ($cert) {{ $cert.Thumbprint }} else {{ '' }}; \
         $now = Get-Date; \
         $timeOk = if ($cert -and $now -ge $cert.NotBefore -and $now -le $cert.NotAfter) {{ '1' }} else {{ '0' }}; \
         $msg = if ($sig.StatusMessage) {{ ($sig.StatusMessage -replace '[\\r\\n]+', ' ').Trim() }} else {{ '' }}; \
         [Console]::Out.Write($sig.Status.ToString() + '|' + $thumb + '|' + $timeOk + '|' + $msg)"
    );
    let mut cmd = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let output = cmd.output().map_err(|e| {
        PortableOsError::SafetyViolation(format!("failed to check worker signature: {e}"))
    })?;
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let mut parts = raw.splitn(4, '|');
    let status = parts.next().unwrap_or("");
    let thumbprint = parts.next().unwrap_or("");
    let time_valid = parts.next() == Some("1");
    let status_message = parts.next().unwrap_or("");
    check_worker_signature_policy_with_detail(
        status,
        thumbprint,
        time_valid,
        status_message,
        option_env!("XIVIG_WORKER_CERT_THUMBPRINT"),
        cfg!(feature = "require-signed-worker"),
    )
}

#[cfg(not(windows))]
fn verify_worker_authenticode_status(_path: &Path) -> Result<(), PortableOsError> {
    Ok(())
}

/// Runs a single approved, full-request HMAC-authenticated operation inside `xivig-os-worker.exe`.
///
/// Key, request JSON, progress events, and final completion result ALL travel strictly in memory
/// over a single-instance, Admin/SYSTEM-only bidirectional Named Pipe verified against the
/// elevated worker's kernel PID (`GetNamedPipeClientProcessId`). Zero IPC files are written to disk.
pub fn run_elevated_worker<F>(
    app: Option<&tauri::AppHandle>,
    prefix: &str,
    approval_token: &DestructiveApprovalToken,
    expected_plan_digest: &str,
    operation: WorkerOperationPayload,
    on_progress: F,
) -> Result<String, PortableOsError>
where
    F: FnMut(ProgressUpdate),
{
    run_elevated_worker_cancellable(
        app,
        prefix,
        approval_token,
        expected_plan_digest,
        operation,
        None,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_elevated_worker_cancellable<F>(
    app: Option<&tauri::AppHandle>,
    prefix: &str,
    approval_token: &DestructiveApprovalToken,
    expected_plan_digest: &str,
    operation: WorkerOperationPayload,
    cancel: Option<&ActiveJobCancel>,
    mut on_progress: F,
) -> Result<String, PortableOsError>
where
    F: FnMut(ProgressUpdate),
{
    let worker_exe = locate_worker_binary(app)?;
    // Reject symlinks/reparse points along the entire ancestor chain before locking or verifying.
    reject_reparse_ancestors(&worker_exe)?;
    // Close TOCTOU window between Authenticode verification and elevated `Start-Process`:
    // hold a `FILE_SHARE_READ`-only handle (denying write/delete/rename) across verify + launch + exit.
    #[cfg(windows)]
    let _worker_lock = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&worker_exe)
            .map_err(|e| {
                PortableOsError::SafetyViolation(format!(
                    "Failed to lock worker binary `{}` before verification: {e}",
                    worker_exe.display()
                ))
            })?
    };
    verify_worker_authenticode_status(&worker_exe)?;
    let request_id = generate_unpredictable_request_id(prefix)?;
    let pipe_name = format!("xivig-key-{request_id}");

    let canonical_body = serde_json::to_string(&(approval_token, &operation)).map_err(|e| {
        PortableOsError::ParseError(format!("failed to encode canonical request body: {e}"))
    })?;
    let request_body_digest = sha256_str(&canonical_body);

    let key = generate_ephemeral_key()?;
    let key_hex = bytes_to_hex(&key);
    let auth_envelope = WorkerAuthEnvelope::sign(
        &key,
        &request_id,
        operation.kind_name(),
        expected_plan_digest,
        &request_body_digest,
        now_unix_secs(),
    );

    let payload = WorkerJobRequest {
        request_id: request_id.clone(),
        approval_token: approval_token.clone(),
        expected_plan_digest: expected_plan_digest.to_string(),
        auth_envelope,
        operation,
    };
    let req_json = serde_json::to_string(&payload).map_err(|e| {
        PortableOsError::ParseError(format!("failed to encode worker request: {e}"))
    })?;
    if req_json.len() > 1_048_576 {
        return Err(PortableOsError::InvalidInput(
            "Worker request payload exceeds 1 MiB limit".to_string(),
        ));
    }

    let worker_str = worker_exe.to_string_lossy().replace('\'', "''");
    let ps_cmd = format!(
        r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Microsoft.Win32.SafeHandles;
public static class XvPipeCheck {{
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool GetNamedPipeClientProcessId(SafePipeHandle Pipe, out uint ClientProcessId);

    public static void StartCancelForwarder(TextReader reader, NamedPipeServerStream cancelPipe) {{
        var t = new Thread(() => {{
            try {{
                string line = reader.ReadLine();
                if (!string.IsNullOrWhiteSpace(line) && cancelPipe.IsConnected) {{
                    byte[] cb = Encoding.UTF8.GetBytes(line.Trim() + "\n");
                    cancelPipe.Write(cb, 0, cb.Length);
                    cancelPipe.Flush();
                }}
            }} catch {{}}
        }});
        t.IsBackground = true;
        t.Start();
    }}
}}
"@
$hex = [Console]::In.ReadLine()
$reqLine = [Console]::In.ReadLine()
if ([string]::IsNullOrWhiteSpace($hex) -or $hex.Length -ne 64 -or [string]::IsNullOrWhiteSpace($reqLine)) {{ exit 2 }}
[byte[]]$keyBytes = ($hex -split '(..)' | Where-Object {{ $_ }} | ForEach-Object {{ [Convert]::ToByte($_, 16) }})
[byte[]]$reqBytes = [System.Text.Encoding]::UTF8.GetBytes($reqLine)
[byte[]]$lenBytes = [System.BitConverter]::GetBytes([uint32]$reqBytes.Length)
$hex = $null
$reqLine = $null
$ps = New-Object System.IO.Pipes.PipeSecurity
$adminSid = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-32-544')
$sysSid = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-18')
$netSid = New-Object System.Security.Principal.SecurityIdentifier('S-1-5-2')
$ps.AddAccessRule((New-Object System.IO.Pipes.PipeAccessRule($netSid, 'FullControl', 'Deny')))
$ps.AddAccessRule((New-Object System.IO.Pipes.PipeAccessRule($sysSid, 'FullControl', 'Allow')))
$ps.AddAccessRule((New-Object System.IO.Pipes.PipeAccessRule($adminSid, 'FullControl', 'Allow')))
$srv = New-Object System.IO.Pipes.NamedPipeServerStream('{pipe_name}', 'InOut', 1, 'Byte', 'Asynchronous', 65536, 65536, $ps)
$cancelPipeName = 'xivig-cancel-{request_id}'
$cancelSrv = New-Object System.IO.Pipes.NamedPipeServerStream($cancelPipeName, 'Out', 1, 'Byte', 'Asynchronous', 256, 256, $ps)
try {{
  $p = Start-Process -FilePath '{worker_str}' -ArgumentList @('--request-id', '{request_id}', '--key-pipe', '{pipe_name}') -Verb RunAs -PassThru
  $ar = $srv.BeginWaitForConnection($null, $null)
  $ticks = 0
  while (-not $ar.IsCompleted -and -not $p.HasExited -and $ticks -lt 450) {{
    Start-Sleep -Milliseconds 100
    $ticks++
  }}
  if (-not $ar.IsCompleted) {{
    throw 'Timed out waiting for elevated worker IPC connection (UAC declined or worker exited).'
  }}
  $srv.EndWaitForConnection($ar)
  [uint32]$clientPid = 0
  $pidOk = [XvPipeCheck]::GetNamedPipeClientProcessId($srv.SafePipeHandle, [ref]$clientPid)
  if (-not $pidOk -or $clientPid -ne [uint32]$p.Id) {{
    throw "Named pipe client PID mismatch (connected=$clientPid, expected=$($p.Id)); aborting."
  }}
  $srv.Write($keyBytes, 0, $keyBytes.Length)
  $srv.Write($lenBytes, 0, $lenBytes.Length)
  $srv.Write($reqBytes, 0, $reqBytes.Length)
  $srv.Flush()
  [Array]::Clear($keyBytes, 0, $keyBytes.Length)
  [Array]::Clear($reqBytes, 0, $reqBytes.Length)
  $cancelAr = $cancelSrv.BeginWaitForConnection($null, $null)
  $ct = 0
  while (-not $cancelAr.IsCompleted -and -not $p.HasExited -and $ct -lt 25) {{
    Start-Sleep -Milliseconds 50
    $ct++
  }}
  if ($cancelAr.IsCompleted) {{
    try {{
      $cancelSrv.EndWaitForConnection($cancelAr)
      [uint32]$cancelPid = 0
      $cOk = [XvPipeCheck]::GetNamedPipeClientProcessId($cancelSrv.SafePipeHandle, [ref]$cancelPid)
      if ($cOk -and $cancelPid -eq [uint32]$p.Id) {{
        [XvPipeCheck]::StartCancelForwarder([Console]::In, $cancelSrv)
      }}
    }} catch {{}}
  }}
  $sr = New-Object System.IO.StreamReader($srv, [System.Text.Encoding]::UTF8)
  while ($true) {{
    $line = $sr.ReadLine()
    if ($null -eq $line) {{ break }}
    [Console]::Out.WriteLine($line)
    [Console]::Out.Flush()
  }}
  $sr.Dispose()
  $cancelSrv.Dispose()
  $srv.Dispose()
  $p.WaitForExit()
  exit $p.ExitCode
}} catch {{
  [Array]::Clear($keyBytes, 0, $keyBytes.Length)
  [Array]::Clear($reqBytes, 0, $reqBytes.Length)
  $cancelSrv.Dispose()
  $srv.Dispose()
  [Console]::Error.WriteLine($_.Exception.Message)
  exit 5
}}
"#
    );

    let mut cmd = Command::new("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to launch elevated worker: {e}"))
    })?;

    let cancel_done = Arc::new(AtomicBool::new(false));
    let cancel_stdin = Arc::new(Mutex::new(child.stdin.take()));
    if let Some(mut stdin) = cancel_stdin.lock().ok().and_then(|mut g| g.take()) {
        stdin
            .write_all(key_hex.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.write_all(req_json.as_bytes()))
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| {
                PortableOsError::StorageReadError(format!("failed writing IPC payload: {e}"))
            })?;
        if let Ok(mut g) = cancel_stdin.lock() {
            *g = Some(stdin);
        }
    }
    let cancel_watcher = cancel.cloned().map(|c| {
        let done_flag = Arc::clone(&cancel_done);
        let stdin_ref = Arc::clone(&cancel_stdin);
        let cancel_mac = hmac_sha256_hex(&key, format!("xv-cancel-v1|{request_id}").as_bytes());
        std::thread::spawn(move || {
            while !done_flag.load(Ordering::Relaxed) {
                if c.is_cancelled() {
                    if let Some(mut stdin) = stdin_ref.lock().ok().and_then(|mut g| g.take()) {
                        let _ = stdin.write_all(cancel_mac.as_bytes());
                        let _ = stdin.write_all(b"\n");
                        let _ = stdin.flush();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        })
    });

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = stderr.read_to_string(&mut buf);
            buf
        })
    });

    let mut final_result: Option<WorkerJobResult> = None;
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(frame) = serde_json::from_str::<WorkerPipeMessage>(trimmed) else {
                continue;
            };
            match frame {
                WorkerPipeMessage::Progress(p) => {
                    if let Err(err) = verify_progress_mac(
                        &key,
                        &request_id,
                        expected_plan_digest,
                        &p.stage,
                        &p.program,
                        p.stage_percent,
                        &p.message,
                        &p.mac_hex,
                    ) {
                        tracing::warn!(%err, stage = %p.stage, "Dropped worker progress frame failing HMAC");
                    } else {
                        on_progress(ProgressUpdate {
                            stage: p.stage,
                            program: p.program,
                            stage_percent: p.stage_percent,
                            message: p.message,
                        });
                    }
                }
                WorkerPipeMessage::Result(r) => {
                    final_result = Some(r);
                }
            }
        }
    }

    let status = child.wait().map_err(|e| {
        PortableOsError::StorageReadError(format!("failed waiting for worker launcher: {e}"))
    })?;
    cancel_done.store(true, Ordering::Relaxed);
    if let Ok(mut g) = cancel_stdin.lock() {
        let _ = g.take();
    }
    if let Some(h) = cancel_watcher {
        let _ = h.join();
    }
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if let Some(res) = final_result {
        if res.request_id != request_id {
            return Err(PortableOsError::SafetyViolation(
                "Worker result request_id mismatch (possible spoofed completion frame)".to_string(),
            ));
        }
        verify_result_mac(
            &key,
            &request_id,
            expected_plan_digest,
            res.ok,
            res.output_json.as_deref(),
            res.error.as_deref(),
            &res.result_mac_hex,
        )?;
        if res.ok {
            return res.output_json.ok_or_else(|| {
                PortableOsError::StorageReadError("worker returned ok without output".to_string())
            });
        }
        return Err(PortableOsError::StorageReadError(
            res.error
                .unwrap_or_else(|| "worker operation failed".to_string()),
        ));
    }

    if !status.success() {
        return Err(PortableOsError::SafetyViolation(
            format_worker_launch_error(&stderr),
        ));
    }

    Err(PortableOsError::StorageReadError(
        "Worker closed IPC pipe without sending an authenticated completion result.".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_pinned_publisher_and_rejects_unexpected_signer() {
        let pin = "AABBCCDDEEFF00112233445566778899AABBCCDD";
        // Valid + matching thumbprint passes (case-insensitive)
        assert!(
            check_worker_signature_policy("Valid", &pin.to_ascii_lowercase(), Some(pin), true)
                .is_ok()
        );
        // Negative test: validly signed by an unexpected third-party publisher MUST fail
        assert!(check_worker_signature_policy(
            "Valid",
            "1111111111111111111111111111111111111111",
            Some(pin),
            true
        )
        .is_err());
        // Strict mode without pin refuses arbitrary Valid signature
        assert!(check_worker_signature_policy("Valid", pin, None, true).is_err());
        // Pin alone fails closed on NotSigned even if feature flag is false
        assert!(check_worker_signature_policy("NotSigned", "", Some(pin), false).is_err());
        // Tampered or untrusted always fails
        assert!(check_worker_signature_policy("HashMismatch", pin, None, false).is_err());
        assert!(check_worker_signature_policy("NotTrusted", pin, None, false).is_err());
        // Dev build without flag or pin allows NotSigned with warning
        assert!(check_worker_signature_policy("NotSigned", "", None, false).is_ok());

        // Self-signed pinned release on a PC without Root trust reports UnknownError
        // with CERT_E_UNTRUSTEDROOT message: accept ONLY when pin matches + time valid.
        let untrusted_root_msg =
            "A certificate chain processed, but terminated in a root certificate which is not trusted by the trust provider.";
        assert!(check_worker_signature_policy_with_detail(
            "UnknownError",
            &pin.to_ascii_lowercase(),
            true,
            untrusted_root_msg,
            Some(pin),
            true,
        )
        .is_ok());
        // Negative cases for UnknownError must all fail closed:
        assert!(check_worker_signature_policy_with_detail(
            "UnknownError",
            "1111111111111111111111111111111111111111",
            true,
            untrusted_root_msg,
            Some(pin),
            true,
        )
        .is_err());
        assert!(check_worker_signature_policy_with_detail(
            "UnknownError",
            pin,
            false,
            untrusted_root_msg,
            Some(pin),
            true,
        )
        .is_err());
        assert!(check_worker_signature_policy_with_detail(
            "UnknownError",
            pin,
            true,
            untrusted_root_msg,
            None,
            true,
        )
        .is_err());
        assert!(check_worker_signature_policy_with_detail(
            "UnknownError",
            pin,
            true,
            "The certificate was revoked by its certification authority.",
            Some(pin),
            true,
        )
        .is_err());
    }

    #[test]
    fn formats_concise_worker_launch_error_without_script_dump() {
        let ps_dump = "$ErrorActionPreference = 'Stop'\nAdd-Type -TypeDefinition @\"\nusing System;\n\"@\nAt line:1 char:1\n+ foo\n    + CategoryInfo : NotSpecified\n: Worker exited before authenticating";
        let out = format_worker_launch_error(ps_dump);
        assert!(out.contains("Worker exited before authenticating"));
        assert!(!out.contains("Add-Type"));
        assert!(format_worker_launch_error("").contains("UAC elevation was declined"));
    }

    #[test]
    fn normalizes_verbatim_prefix_and_deduplicates_worker_candidates() {
        let res_dir = PathBuf::from(r"\\?\E:\Apps\Xivig OS Studio");
        let exe_dir = PathBuf::from(r"E:\Apps\Xivig OS Studio");
        let candidates = worker_search_candidates(Some(&res_dir), &exe_dir);
        assert_eq!(
            candidates,
            vec![
                PathBuf::from(r"E:\Apps\Xivig OS Studio\xivig-os-worker.exe"),
                PathBuf::from(r"E:\Apps\Xivig OS Studio\resources\xivig-os-worker.exe"),
            ]
        );
    }
}
