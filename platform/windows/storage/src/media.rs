//! Native Windows ISO / WIM / ESD / SWM file picker, honest SHA-256 verification,
//! managed ISO mount/dismount lifecycle, and read-only media inspector (HIGH-02 & HIGH-03).

use crate::ps::run_readonly_powershell;
use image_inspector::{parse_dism_wim_info, read_wim_xml_from_file};
use portableos_core::{constant_time_eq, sha256_bytes};
use portableos_errors::PortableOsError;
use portableos_models::{CpuArchitecture, ImageEdition, ImageFormat, ImageMetadata, OsFamily};
use portableos_security::{reject_reparse_ancestors, validate_safe_input_path};
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Opens a native Windows file dialog restricted to OS image containers.
pub fn pick_local_image_file() -> Result<Option<String>, PortableOsError> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = 'Select Windows or Linux Installation Image'
$dlg.Filter = 'OS Images (*.iso;*.wim;*.esd;*.swm)|*.iso;*.wim;*.esd;*.swm|All files (*.*)|*.*'
$dlg.Multiselect = $false
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.Write($dlg.FileName)
}
"#;
    let out = run_readonly_powershell(script, "file-picker")?;
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

/// Separates cryptographic file integrity from trusted publisher/source provenance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageProvenanceStatus {
    UnverifiedOrigin,
    UserChecksumMatched,
    TrustedCatalogMatched,
    Mismatch,
}

/// Evaluates whether `actual_sha256` matches a trusted local catalog entry, a user-supplied
/// checksum (integrity only, origin unverified), neither, or mismatches.
pub fn classify_image_provenance(
    actual_sha256: &str,
    user_expected_sha256: Option<&str>,
    trusted_catalog_hashes: &[String],
) -> ImageProvenanceStatus {
    let act = actual_sha256.trim().to_ascii_lowercase();
    if let Some(exp) = user_expected_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !constant_time_eq(&exp.to_ascii_lowercase(), &act) {
            return ImageProvenanceStatus::Mismatch;
        }
        if trusted_catalog_hashes
            .iter()
            .any(|t| constant_time_eq(&t.trim().to_ascii_lowercase(), &act))
        {
            return ImageProvenanceStatus::TrustedCatalogMatched;
        }
        return ImageProvenanceStatus::UserChecksumMatched;
    }
    if trusted_catalog_hashes
        .iter()
        .any(|t| constant_time_eq(&t.trim().to_ascii_lowercase(), &act))
    {
        return ImageProvenanceStatus::TrustedCatalogMatched;
    }
    ImageProvenanceStatus::UnverifiedOrigin
}

/// Verifies that `actual_hex` matches `expected_hex` (case-insensitive, constant-time).
pub fn verify_sha256_match(expected_hex: &str, actual_hex: &str) -> Result<(), PortableOsError> {
    let exp = expected_hex.trim().to_ascii_lowercase();
    let act = actual_hex.trim().to_ascii_lowercase();
    if exp.len() != 64 || !exp.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PortableOsError::InvalidInput(
            "Expected SHA-256 must be a valid 64-character hex digest".to_string(),
        ));
    }
    if !constant_time_eq(&exp, &act) {
        return Err(PortableOsError::SafetyViolation(format!(
            "ISO/Image SHA-256 mismatch! Expected `{exp}`, computed `{act}`"
        )));
    }
    Ok(())
}

/// Computes the real streaming SHA-256 digest of a local file without loading it into RAM.
pub fn compute_file_sha256(raw_path: &str) -> Result<String, PortableOsError> {
    let clean_path = validate_safe_input_path(raw_path)?;
    let escaped = clean_path.replace('\'', "''");
    let script = format!(
        "(Get-FileHash -Algorithm SHA256 -LiteralPath '{escaped}').Hash.ToLowerInvariant()"
    );
    let digest = run_readonly_powershell(&script, "image-sha256")?;
    let trimmed = digest.trim().to_ascii_lowercase();
    if trimmed.len() != 64 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PortableOsError::ParseError(format!(
            "Invalid SHA-256 output for `{clean_path}`"
        )));
    }
    Ok(trimmed)
}

/// Dismounts a previously mounted local ISO image safely and removes it from the tracker.
pub fn dismount_local_image(raw_iso_path: &str) -> Result<(), PortableOsError> {
    let clean_path = validate_safe_input_path(raw_iso_path)?;
    let escaped = clean_path.replace('\'', "''");
    let script = format!(
        "Dismount-DiskImage -ImagePath '{escaped}' -ErrorAction SilentlyContinue | Out-Null"
    );
    let _ = run_readonly_powershell(&script, "iso-dismount")?;
    untrack_mounted_iso(clean_path)?;
    Ok(())
}

fn mounted_manifest_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("XivigOSStudio").join("mounted-isos.json")
}

fn read_mounted_manifest() -> Vec<String> {
    let path = mounted_manifest_path();
    if reject_reparse_ancestors(&path).is_err() {
        return Vec::new();
    }
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| validate_safe_input_path(entry).is_ok())
        .collect()
}

fn write_mounted_manifest(items: &[String]) -> Result<(), PortableOsError> {
    let path = mounted_manifest_path();
    if let Some(parent) = path.parent() {
        reject_reparse_ancestors(parent)?;
        std::fs::create_dir_all(parent).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "failed to create ISO manifest dir `{}`: {e}",
                parent.display()
            ))
        })?;
    }
    reject_reparse_ancestors(&path)?;
    let json = serde_json::to_string(items).map_err(|e| {
        PortableOsError::ParseError(format!("failed to serialize ISO mount manifest: {e}"))
    })?;
    std::fs::write(&path, json).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "failed to persist ISO mount manifest `{}`: {e}",
            path.display()
        ))
    })
}

fn track_mounted_iso(clean_path: &str) -> Result<(), PortableOsError> {
    let mut items = read_mounted_manifest();
    if !items.iter().any(|p| p.eq_ignore_ascii_case(clean_path)) {
        items.push(clean_path.to_string());
        write_mounted_manifest(&items)?;
    }
    Ok(())
}

fn untrack_mounted_iso(clean_path: &str) -> Result<(), PortableOsError> {
    let mut items = read_mounted_manifest();
    let before = items.len();
    items.retain(|p| !p.eq_ignore_ascii_case(clean_path));
    if items.len() != before {
        write_mounted_manifest(&items)?;
    }
    Ok(())
}

/// Result of cleaning stale/orphaned Windows drive letters (`Explorer\MountPoints2` & `mountvol /R`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleMountCleanupReport {
    pub removed_explorer_letters: Vec<String>,
    pub mountvol_ran: bool,
    pub warnings: Vec<String>,
    pub message: String,
}

/// Pure helper selecting only single-letter stale keys from `HKCU\...\MountPoints2` output
/// that are NOT `A/B/C` and NOT in `live_letters`.
pub fn parse_stale_mountpoint_letters(reg_output: &str, live_letters: &[char]) -> Vec<char> {
    let mut stale = Vec::new();
    for line in reg_output.lines() {
        let trimmed = line.trim();
        let Some(last) = trimmed.rsplit('\\').next() else {
            continue;
        };
        if last.len() == 1 {
            let ch = last.chars().next().unwrap_or(' ').to_ascii_uppercase();
            if ch.is_ascii_uppercase()
                && !matches!(ch, 'A'..='C')
                && !live_letters.iter().any(|l| l.to_ascii_uppercase() == ch)
                && !stale.contains(&ch)
            {
                stale.push(ch);
            }
        }
    }
    stale.sort();
    stale
}

/// Safely removes stale/ghost drive letters that are no longer mounted:
/// 1. Removes dead single-letter subkeys from `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2`.
/// 2. Runs `mountvol.exe /R` (best-effort; purges orphaned `HKLM\SYSTEM\MountedDevices` when elevated).
///
/// NEVER touches `A:`, `B:`, `C:`, or any currently live volume in `live_letters` or `X:\`.
pub fn cleanup_stale_mounts(live_letters: &[char]) -> StaleMountCleanupReport {
    let mut protected: Vec<char> = vec!['A', 'B', 'C'];
    for &ch in live_letters {
        let up = ch.to_ascii_uppercase();
        if up.is_ascii_uppercase() && !protected.contains(&up) {
            protected.push(up);
        }
    }
    let mut removed_explorer_letters = Vec::new();
    let mut warnings = Vec::new();
    let mut mountvol_ran = false;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        for ch in 'A'..='Z' {
            if Path::new(&format!(r"{ch}:\")).exists() && !protected.contains(&ch) {
                protected.push(ch);
            }
        }
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let reg_exe = Path::new(&sys_root).join("System32").join("reg.exe");
        let base_key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2";
        if let Ok(out) = std::process::Command::new(&reg_exe)
            .args(["query", base_key])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for ch in parse_stale_mountpoint_letters(&text, &protected) {
                let target_key = format!(r"{base_key}\{ch}");
                match std::process::Command::new(&reg_exe)
                    .args(["delete", &target_key, "/f"])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                {
                    Ok(res) if res.status.success() => {
                        removed_explorer_letters.push(format!("{ch}:"));
                    }
                    Ok(res) => warnings.push(format!(
                        "Could not remove stale Explorer entry {ch}: ({})",
                        String::from_utf8_lossy(&res.stderr).trim()
                    )),
                    Err(e) => {
                        warnings.push(format!("reg delete failed for {ch}: {e}"));
                    }
                }
            }
        }
        let mountvol_exe = Path::new(&sys_root).join("System32").join("mountvol.exe");
        match std::process::Command::new(mountvol_exe)
            .arg("/R")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            Ok(res) if res.status.success() => {
                mountvol_ran = true;
            }
            Ok(res) => {
                let err = String::from_utf8_lossy(&res.stderr).trim().to_string();
                if !err.is_empty() {
                    warnings.push(format!(
                        "mountvol /R skipped (run elevated to purge HKLM MountedDevices): {err}"
                    ));
                }
            }
            Err(e) => warnings.push(format!("mountvol /R unavailable: {e}")),
        }

        // Also detect & remove dangling kernel `\Global??\<L>:` symlinks pointing to deleted
        // `\Device\HarddiskVolumeN` objects (when `DriveInfo.IsReady == false` and absent from
        // `Win32_Volume` + `live_letters` + A/B/C). Succeeds immediately when running elevated.
        let protected_list = protected
            .iter()
            .map(|c| format!("'{c}'"))
            .collect::<Vec<_>>()
            .join(",");
        let ps_dos = format!(
            r#"
$protected = @({protected_list})
$vols = @(Get-CimInstance Win32_Volume -ErrorAction SilentlyContinue | Where-Object {{ $_.DriveLetter }} | ForEach-Object {{ $_.DriveLetter.Substring(0,1).ToUpper() }})
if ($vols.Count -eq 0) {{ exit 0 }}
$live = @($protected + $vols | Select-Object -Unique)
$candidates = @([System.IO.DriveInfo]::GetDrives() | Where-Object {{ $_.DriveType -eq 'Fixed' -and -not $_.IsReady -and ($live -notcontains $_.Name.Substring(0,1).ToUpper()) }})
if ($candidates.Count -eq 0) {{ exit 0 }}
Add-Type -Namespace XvDos -Name K32 -MemberDefinition @'
[DllImport("kernel32.dll", CharSet=CharSet.Auto, SetLastError=true)]
public static extern uint QueryDosDevice(string lpDeviceName, System.Text.StringBuilder lpTargetPath, int ucchMax);
[DllImport("kernel32.dll", CharSet=CharSet.Auto, SetLastError=true)]
public static extern bool DefineDosDevice(uint dwFlags, string lpDeviceName, string lpTargetPath);
'@
foreach ($d in $candidates) {{
  $ch = $d.Name.Substring(0,1).ToUpper()
  $sb = New-Object System.Text.StringBuilder 1024
  $n = [XvDos.K32]::QueryDosDevice("${{ch}}:", $sb, 1024)
  $tgt = $sb.ToString()
  if ($n -gt 0 -and $tgt -like '\Device\HarddiskVolume*') {{
    $ok = [XvDos.K32]::DefineDosDevice(7, "${{ch}}:", $tgt)
    if ($ok) {{ Write-Output "REMOVED:${{ch}}:" }} else {{ Write-Output "LOCKED:${{ch}}:$tgt" }}
  }}
}}
"#
        );
        if let Ok(out) = run_readonly_powershell(&ps_dos, "stale-dos-symlink") {
            for line in out.lines() {
                if let Some(ch) = line.strip_prefix("REMOVED:") {
                    if !removed_explorer_letters.contains(&ch.to_string()) {
                        removed_explorer_letters.push(ch.to_string());
                    }
                } else if let Some(rest) = line.strip_prefix("LOCKED:") {
                    warnings.push(format!(
                        "Dangling drive symlink {rest} requires Administrator permission to remove (or a reboot)."
                    ));
                }
            }
        }
    }

    let message = if removed_explorer_letters.is_empty() {
        if mountvol_ran {
            "No stale Explorer drive letters found; mountvol /R cleared orphaned system mount points."
                .to_string()
        } else {
            "No stale Explorer drive letters found.".to_string()
        }
    } else {
        format!(
            "Cleaned {} stale drive letter(s): {}{}",
            removed_explorer_letters.len(),
            removed_explorer_letters.join(", "),
            if mountvol_ran {
                " (+ mountvol /R completed)."
            } else {
                "."
            }
        )
    };

    StaleMountCleanupReport {
        removed_explorer_letters,
        mountvol_ran,
        warnings,
        message,
    }
}

/// Cleans up any ISO mounts left behind after an earlier crash or forced exit (HIGH-04)
/// and prunes dead/ghost single-letter Explorer `MountPoints2` entries safely.
pub fn cleanup_abandoned_iso_mounts() {
    let items = read_mounted_manifest();
    if !items.is_empty() {
        let mut remaining = Vec::new();
        for iso in items {
            if dismount_local_image(&iso).is_err() {
                remaining.push(iso);
            }
        }
        if let Err(err) = write_mounted_manifest(&remaining) {
            eprintln!("Warning: failed to update ISO mount manifest during cleanup: {err}");
        }
    }
    let _ = cleanup_stale_mounts(&[]);
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IsoProbeResult {
    drive_letter: Option<String>,
    os_family: String,
    image_rel_path: Option<String>,
    image_format: String,
    split_count: u32,
    has_efi: bool,
    has_boot_wim: bool,
}

fn inspect_wim_editions(wim_path: &str) -> Result<Vec<ImageEdition>, PortableOsError> {
    // Prefer pure-Rust WIM/ESD/SWM XML header inspection so unelevated UI and elevated
    // worker return IDENTICAL edition names, architectures, versions, and sizes without
    // hitting `Dism.exe` Error 740 ("Elevated permissions are required").
    match read_wim_xml_from_file(Path::new(wim_path)) {
        Ok(editions) => Ok(editions),
        Err(_) => run_dism_get_wim_info(wim_path),
    }
}

fn run_dism_get_wim_info(wim_path: &str) -> Result<Vec<ImageEdition>, PortableOsError> {
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let dism_exe = Path::new(&system_root).join("System32").join("Dism.exe");

    let mut cmd = Command::new(dism_exe);
    cmd.args(["/Get-WimInfo", &format!("/WimFile:{wim_path}")]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output().map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to invoke Dism.exe /Get-WimInfo: {e}"))
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PortableOsError::StorageReadError(format!(
            "Dism.exe /Get-WimInfo failed: {} {}",
            stderr.trim(),
            stdout.trim()
        )));
    }

    parse_dism_wim_info(&stdout)
}

/// Produces a fast, content-sensitive image ID by hashing exact file size + first 1 MiB +
/// last 1 MiB (never claims full SHA-256 verification; full streaming SHA-256 stays explicit).
fn make_content_fingerprint_id(path: &Path, size_bytes: u64) -> String {
    const SAMPLE_LEN: usize = 1024 * 1024;
    let mut buf = Vec::with_capacity(16 + SAMPLE_LEN * 2);
    buf.extend_from_slice(&size_bytes.to_le_bytes());
    if let Ok(mut f) = std::fs::File::open(path) {
        let mut head = vec![0u8; SAMPLE_LEN.min(size_bytes as usize)];
        if f.read_exact(&mut head).is_ok() {
            buf.extend_from_slice(&head);
        }
        if size_bytes > SAMPLE_LEN as u64 {
            let tail_len = SAMPLE_LEN.min((size_bytes - SAMPLE_LEN as u64) as usize);
            let mut tail = vec![0u8; tail_len];
            if f.seek(SeekFrom::End(-(tail_len as i64))).is_ok() && f.read_exact(&mut tail).is_ok()
            {
                buf.extend_from_slice(&tail);
            }
        }
    }
    let digest = sha256_bytes(&buf);
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    format!("local-{hex}")
}

/// Extracts the final JSON object line from PowerShell stdout, ignoring any incidental banner text.
fn extract_probe_json_line(stdout: &str) -> &str {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with('{') && line.ends_with('}'))
        .unwrap_or_else(|| stdout.trim())
}

/// Checks whether a local ISO carries Windows' Mark-of-the-Web (`Zone.Identifier`) stream
/// so mount failures can surface an actionable Unblock hint.
#[cfg(windows)]
fn has_zone_identifier(clean_path: &str) -> bool {
    std::path::Path::new(&format!("{clean_path}:Zone.Identifier")).exists()
}

#[cfg(not(windows))]
fn has_zone_identifier(_clean_path: &str) -> bool {
    false
}

/// Inspects a real local `.iso`, `.wim`, `.esd`, or `.swm` file strictly read-only.
///
/// Honest integrity policy (HIGH-02):
/// - Never sets `sha256_verified = true` without comparing against a verified expected checksum.
/// - Rejects unrecognized ISO layouts instead of silently assuming Windows.
/// - Uses `CpuArchitecture::Unknown` when architecture cannot be confirmed.
pub fn inspect_local_image(raw_path: &str) -> Result<(ImageMetadata, String), PortableOsError> {
    let clean_path = validate_safe_input_path(raw_path)?;
    let path = Path::new(clean_path);
    if !path.is_file() {
        return Err(PortableOsError::InvalidInput(format!(
            "Image file does not exist: `{clean_path}`"
        )));
    }

    let size_bytes = std::fs::metadata(path)
        .map_err(|e| PortableOsError::StorageReadError(format!("failed to stat image file: {e}")))?
        .len();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| clean_path.to_string());
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let id = make_content_fingerprint_id(path, size_bytes);

    if matches!(ext.as_str(), "wim" | "esd" | "swm") {
        let format = match ext.as_str() {
            "wim" => ImageFormat::Wim,
            "esd" => ImageFormat::Esd,
            _ => ImageFormat::Swm,
        };
        let editions = inspect_wim_editions(clean_path)?;
        return Ok((
            ImageMetadata {
                id,
                file_name: file_name.clone(),
                os_family: OsFamily::Windows,
                display_name: file_name,
                format,
                split_part_count: 1,
                size_bytes,
                sha256: "not-checked".to_string(),
                sha256_verified: false,
                has_efi_boot_loader: false,
                has_boot_wim: false,
                editions,
            },
            clean_path.to_string(),
        ));
    }

    if ext != "iso" {
        return Err(PortableOsError::InvalidInput(format!(
            "Unsupported image extension `.{ext}` (expected .iso, .wim, .esd, or .swm)"
        )));
    }

    // Reuse an existing virtual DVD mount for the same ISO instead of creating duplicates,
    // and dismount any other previously Xivig-mounted ISOs so virtual drives don't pile up.
    for prev_iso in read_mounted_manifest() {
        if !prev_iso.eq_ignore_ascii_case(clean_path) {
            let _ = dismount_local_image(&prev_iso);
        }
    }

    let escaped = clean_path.replace('\'', "''");
    let mount_script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$beforeLetters = @(Get-CimInstance Win32_LogicalDisk -Filter "DriveType=5" -ErrorAction SilentlyContinue | ForEach-Object {{ $_.DeviceID.ToUpper() }})

function Get-IsoDriveLetter([string]$imagePath, [string[]]$prevLetters) {{
  $cur = Get-DiskImage -ImagePath $imagePath -ErrorAction SilentlyContinue
  if ($cur -and $cur.Attached) {{
    $vol = $cur | Get-Volume -ErrorAction SilentlyContinue | Where-Object {{ $_.DriveLetter }} | Select-Object -First 1
    if ($vol -and $vol.DriveLetter) {{ return "$($vol.DriveLetter):".ToUpper() }}
  }}
  $nowLetters = @(Get-CimInstance Win32_LogicalDisk -Filter "DriveType=5" -ErrorAction SilentlyContinue | ForEach-Object {{ $_.DeviceID.ToUpper() }})
  $added = @($nowLetters | Where-Object {{ $prevLetters -notcontains $_ }})
  if ($added.Count -gt 0) {{ return $added[0] }}
  $cd = @(Get-CimInstance Win32_CDROMDrive -ErrorAction SilentlyContinue | Where-Object {{ $_.MediaLoaded -and $_.Drive }})
  $cdAdded = @($cd | Where-Object {{ $prevLetters -notcontains $_.Drive.ToUpper() }})
  if ($cdAdded.Count -gt 0) {{ return $cdAdded[0].Drive.ToUpper() }}
  if ($prevLetters.Count -eq 0 -and $cd.Count -eq 1) {{ return $cd[0].Drive.ToUpper() }}
  return $null
}}

$img = Get-DiskImage -ImagePath '{escaped}' -ErrorAction SilentlyContinue
if ($img -and $img.Attached) {{
  $existingDl = Get-IsoDriveLetter '{escaped}' @()
  if (-not $existingDl) {{
    Dismount-DiskImage -ImagePath '{escaped}' -ErrorAction SilentlyContinue | Out-Null
    Start-Sleep -Milliseconds 400
    $img = $null
  }}
}}
if (-not $img -or -not $img.Attached) {{
  try {{
    $img = Mount-DiskImage -ImagePath '{escaped}' -StorageType ISO -Access ReadOnly -NoDriveLetter:$false -PassThru
  }} catch {{
    Dismount-DiskImage -ImagePath '{escaped}' -ErrorAction SilentlyContinue | Out-Null
    Start-Sleep -Milliseconds 400
    $img = Mount-DiskImage -ImagePath '{escaped}' -Access ReadOnly -PassThru
  }}
}}
$dl = $null
for ($i = 0; $i -lt 30; $i++) {{
  $dl = Get-IsoDriveLetter '{escaped}' $beforeLetters
  if ($dl) {{ break }}
  Start-Sleep -Milliseconds 250
}}
$res = [ordered]@{{
  driveLetter = $dl
  osFamily = 'unknown'
  imageRelPath = $null
  imageFormat = 'ISO'
  splitCount = 1
  hasEfi = $false
  hasBootWim = $false
}}
if ($dl) {{
  $res.hasEfi = [bool]((Test-Path "$dl\efi\boot\bootx64.efi") -or (Test-Path "$dl\efi\boot\bootia32.efi") -or (Test-Path "$dl\EFI\BOOT\BOOTX64.EFI"))
  $res.hasBootWim = [bool]((Test-Path "$dl\sources\boot.wim") -or (Test-Path "$dl\x64\sources\boot.wim") -or (Test-Path "$dl\x86\sources\boot.wim"))
  if (Test-Path "$dl\sources\install.wim") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'sources\install.wim'; $res.imageFormat = 'WIM'
  }} elseif (Test-Path "$dl\sources\install.esd") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'sources\install.esd'; $res.imageFormat = 'ESD'
  }} elseif (Test-Path "$dl\sources\install.swm") {{
    $swmCount = @(Get-ChildItem "$dl\sources\install*.swm" -ErrorAction SilentlyContinue).Count
    $res.osFamily = 'windows'; $res.imageRelPath = 'sources\install.swm'; $res.imageFormat = 'SWM'; $res.splitCount = [Math]::Max(1, $swmCount)
  }} elseif (Test-Path "$dl\x64\sources\install.wim") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'x64\sources\install.wim'; $res.imageFormat = 'WIM'
  }} elseif (Test-Path "$dl\x64\sources\install.esd") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'x64\sources\install.esd'; $res.imageFormat = 'ESD'
  }} elseif (Test-Path "$dl\x64\sources\install.swm") {{
    $swmCount = @(Get-ChildItem "$dl\x64\sources\install*.swm" -ErrorAction SilentlyContinue).Count
    $res.osFamily = 'windows'; $res.imageRelPath = 'x64\sources\install.swm'; $res.imageFormat = 'SWM'; $res.splitCount = [Math]::Max(1, $swmCount)
  }} elseif (Test-Path "$dl\x86\sources\install.wim") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'x86\sources\install.wim'; $res.imageFormat = 'WIM'
  }} elseif (Test-Path "$dl\x86\sources\install.esd") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'x86\sources\install.esd'; $res.imageFormat = 'ESD'
  }} elseif (Test-Path "$dl\x86\sources\install.swm") {{
    $swmCount = @(Get-ChildItem "$dl\x86\sources\install*.swm" -ErrorAction SilentlyContinue).Count
    $res.osFamily = 'windows'; $res.imageRelPath = 'x86\sources\install.swm'; $res.imageFormat = 'SWM'; $res.splitCount = [Math]::Max(1, $swmCount)
  }} elseif (Test-Path "$dl\sources\boot.wim") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'sources\boot.wim'; $res.imageFormat = 'WIM'
  }} elseif (Test-Path "$dl\x64\sources\boot.wim") {{
    $res.osFamily = 'windows'; $res.imageRelPath = 'x64\sources\boot.wim'; $res.imageFormat = 'WIM'
  }} elseif ((Test-Path "$dl\SSTR") -and ((Test-Path "$dl\bootmgr") -or $res.hasEfi)) {{
    $res.osFamily = 'windows'; $res.imageFormat = 'ISO'
  }} elseif (@(Get-ChildItem "$dl\casper\*.squashfs" -ErrorAction SilentlyContinue).Count -gt 0) {{
    $sq = Get-ChildItem "$dl\casper\*.squashfs" -ErrorAction SilentlyContinue | Sort-Object Length -Descending | Select-Object -First 1
    $res.osFamily = 'linux'; $res.imageRelPath = "casper\$($sq.Name)"; $res.imageFormat = 'ISO'
  }} elseif (@(Get-ChildItem "$dl\casper_*\*.squashfs" -ErrorAction SilentlyContinue).Count -gt 0) {{
    $sq = Get-ChildItem "$dl\casper_*\*.squashfs" -ErrorAction SilentlyContinue | Sort-Object Length -Descending | Select-Object -First 1
    $rel = $sq.FullName.Substring($dl.Length).TrimStart('\')
    $res.osFamily = 'linux'; $res.imageRelPath = $rel; $res.imageFormat = 'ISO'
  }} elseif (@(Get-ChildItem "$dl\live\*.squashfs" -ErrorAction SilentlyContinue).Count -gt 0) {{
    $sq = Get-ChildItem "$dl\live\*.squashfs" -ErrorAction SilentlyContinue | Sort-Object Length -Descending | Select-Object -First 1
    $res.osFamily = 'linux'; $res.imageRelPath = "live\$($sq.Name)"; $res.imageFormat = 'ISO'
  }} elseif (Test-Path "$dl\LiveOS\squashfs.img") {{
    $res.osFamily = 'linux'; $res.imageRelPath = 'LiveOS\squashfs.img'; $res.imageFormat = 'ISO'
  }} elseif (Test-Path "$dl\arch\x86_64\airootfs.sfs") {{
    $res.osFamily = 'linux'; $res.imageRelPath = 'arch\x86_64\airootfs.sfs'; $res.imageFormat = 'ISO'
  }} elseif (Test-Path "$dl\slax") {{
    $res.osFamily = 'linux'; $res.imageRelPath = 'slax'; $res.imageFormat = 'ISO'
  }} elseif ((Test-Path "$dl\.disk") -or (Test-Path "$dl\isolinux") -or (Test-Path "$dl\boot\grub")) {{
    $res.osFamily = 'linux'; $res.imageFormat = 'ISO'
  }}
}}
$res | ConvertTo-Json -Compress
"#
    );

    let probe_raw = run_readonly_powershell(&mount_script, "iso-mount-inspect").map_err(|err| {
        if has_zone_identifier(clean_path) {
            PortableOsError::StorageReadError(format!(
                "{err} — Hint: this ISO has a Windows Mark-of-the-Web (Zone.Identifier) stream. Right-click the ISO → Properties → check Unblock, then try again."
            ))
        } else {
            err
        }
    })?;
    if let Err(err) = track_mounted_iso(clean_path) {
        let _ = dismount_local_image(clean_path);
        return Err(err);
    }
    let probe_json = extract_probe_json_line(&probe_raw);
    let probe: IsoProbeResult = match serde_json::from_str(probe_json) {
        Ok(p) => p,
        Err(e) => {
            let _ = dismount_local_image(clean_path);
            return Err(PortableOsError::ParseError(format!(
                "invalid ISO probe JSON: {e}"
            )));
        }
    };

    if probe.drive_letter.is_none() {
        let _ = dismount_local_image(clean_path);
        let motw_hint = if has_zone_identifier(clean_path) {
            " This ISO carries a Mark-of-the-Web (Zone.Identifier) stream — right-click the file → Properties → check Unblock."
        } else {
            ""
        };
        return Err(PortableOsError::StorageReadError(format!(
            "ISO mounted but Windows did not assign a drive letter (check Disk Management and free drive letters).{motw_hint}"
        )));
    }

    if probe.os_family == "unknown" {
        let _ = dismount_local_image(clean_path);
        return Err(PortableOsError::InvalidInput(
            "Unrecognized ISO structure (no Windows install.wim/esd/swm or Linux squashfs found)"
                .to_string(),
        ));
    }

    let mut editions = Vec::new();
    let mut resolved_source = clean_path.to_string();
    let mut dism_error: Option<String> = None;

    if probe.os_family == "windows" {
        if let (Some(dl), Some(rel)) = (&probe.drive_letter, &probe.image_rel_path) {
            let full_wim = format!("{dl}\\{rel}");
            resolved_source = full_wim.clone();
            match inspect_wim_editions(&full_wim) {
                Ok(list) => editions = list,
                Err(err) => dism_error = Some(err.to_string()),
            }
        }
    }

    if editions.is_empty() {
        let fallback_name = if probe.os_family == "linux" {
            file_name.replace(".iso", "")
        } else {
            format!(
                "{} (index 1)",
                dism_error
                    .as_deref()
                    .map(|_| "Windows Image")
                    .unwrap_or("OS Image")
            )
        };
        editions.push(ImageEdition {
            index: 1,
            name: fallback_name,
            description: dism_error.unwrap_or_else(|| "Detected from mounted ISO".to_string()),
            architecture: CpuArchitecture::Unknown,
            expanded_size_bytes: size_bytes.saturating_mul(3),
            version: None,
        });
    }

    let os_family = if probe.os_family == "linux" {
        OsFamily::Linux
    } else {
        OsFamily::Windows
    };
    let format = match probe.image_format.as_str() {
        "WIM" => ImageFormat::Wim,
        "ESD" => ImageFormat::Esd,
        "SWM" => ImageFormat::Swm,
        _ => ImageFormat::Iso,
    };

    Ok((
        ImageMetadata {
            id,
            file_name: file_name.clone(),
            os_family,
            display_name: file_name.replace(".iso", ""),
            format,
            split_part_count: probe.split_count,
            size_bytes,
            sha256: "not-checked".to_string(),
            sha256_verified: false,
            has_efi_boot_loader: probe.has_efi,
            has_boot_wim: probe.has_boot_wim,
            editions,
        },
        resolved_source,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_sha256_match_and_rejects_mismatch() {
        let h = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert!(verify_sha256_match(&h.to_ascii_uppercase(), h).is_ok());
        assert!(verify_sha256_match(
            "0000c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            h
        )
        .is_err());
        assert!(verify_sha256_match("short", h).is_err());
    }

    #[test]
    fn content_fingerprint_id_changes_when_file_content_changes() {
        let dir = std::env::temp_dir().join(format!("xivig-imgfp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.wim");

        std::fs::write(&file, b"AAAA-same-size-1").unwrap();
        let id1 = make_content_fingerprint_id(&file, 16);

        std::fs::write(&file, b"BBBB-same-size-2").unwrap();
        let id2 = make_content_fingerprint_id(&file, 16);

        assert_ne!(id1, id2);
        assert!(id1.starts_with("local-"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn distinguishes_integrity_from_trusted_origin_provenance() {
        let h = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let other = "0000c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(
            classify_image_provenance(h, None, &[]),
            ImageProvenanceStatus::UnverifiedOrigin
        );
        assert_eq!(
            classify_image_provenance(h, Some(h), &[]),
            ImageProvenanceStatus::UserChecksumMatched
        );
        assert_eq!(
            classify_image_provenance(h, Some(h), &[h.to_string()]),
            ImageProvenanceStatus::TrustedCatalogMatched
        );
        assert_eq!(
            classify_image_provenance(h, Some(other), &[h.to_string()]),
            ImageProvenanceStatus::Mismatch
        );
    }

    #[test]
    fn extract_probe_json_line_ignores_banner_noise() {
        let noisy = "Loading module...\n{\"driveLetter\":\"J:\",\"osFamily\":\"linux\"}\n";
        assert_eq!(
            extract_probe_json_line(noisy),
            "{\"driveLetter\":\"J:\",\"osFamily\":\"linux\"}"
        );
    }

    #[test]
    fn stale_mountpoint_parser_protects_abc_and_live_letters() {
        let sample = "\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MountPoints2\\C\n\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MountPoints2\\D\n\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MountPoints2\\F\n\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MountPoints2\\S\n\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MountPoints2\\W\n\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\MountPoints2\\{guid}\n";
        assert_eq!(
            parse_stale_mountpoint_letters(sample, &['D', 'F']),
            vec!['S', 'W']
        );
    }
}
