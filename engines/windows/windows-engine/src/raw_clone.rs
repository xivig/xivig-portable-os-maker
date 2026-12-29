//! True Physical Disk Clone engine (Gate 0.7 — sector-by-sector raw copy).
//!
//! Pure safe Rust (`unsafe_code = "forbid"`, zero new dependencies):
//! - Copies raw sectors directly from `\\.\PHYSICALDRIVE<src>` to `\\.\PHYSICALDRIVE<dst>`
//!   using 4 MiB sector-aligned buffers.
//! - Computes a streaming FIPS 180-4 SHA-256 digest of every source byte written, flushes
//!   the target, and optionally performs a full read-back SHA-256 verification pass.
//! - When `target_capacity > source_capacity` on a GPT disk, verifies the Primary GPT Header
//!   and Partition Entry Array CRC-32, relocates the Backup GPT to the target's final LBA,
//!   recomputes both header CRC-32 values, and updates the protective MBR `0xEE` LBA span.
//! - Fails closed on identical disks, system/boot/read-only targets, smaller destinations,
//!   unaligned capacities, or missing live-OS/external acknowledgements.
//!
//! Note: Writing directly to a raw physical disk on Windows requires removing active volume
//! claims first (`diskpart.exe clean` validated strictly against the target disk number).
//! If the source is a live mounted OS disk, Windows cannot guarantee a crash-consistent raw
//! snapshot; offline WinPE execution is strongly recommended for OS source disks.

use crate::migration_clone::WinPeEnvironmentStatus;
use crate::real_runner::{validate_diskpart_script, ActiveJobCancel};
use portableos_core::{constant_time_eq, Sha256};
use portableos_errors::PortableOsError;
use portableos_models::{DiskFingerprint, DiskInfo, PartitionStyle};
use portableos_storage::StorageProvider;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

const SECTOR_512: u64 = 512;
const SECTOR_4096: u64 = 4096;
/// 4 MiB transfer buffer (exact multiple of both 512-byte and 4096-byte sectors).
pub const RAW_CLONE_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
const GPT_MIN_HEADER_SIZE: usize = 92;

/// Progress event emitted during raw sector-by-sector cloning and verification.
#[derive(Debug, Clone, PartialEq)]
pub struct RawCloneProgress {
    pub plan_id: String,
    pub stage: String,
    pub program: String,
    pub bytes_processed: u64,
    pub total_bytes: u64,
    pub stage_percent: f32,
    pub speed_bytes_per_sec: u64,
    pub message: String,
}

/// Reported logical and physical sector sizes for a physical disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskSectorGeometry {
    pub logical_sector_size: u64,
    pub physical_sector_size: u64,
}

fn parse_gpt_guid_from_unique_id(unique_id: &str) -> Option<String> {
    let s = unique_id.trim();
    let bytes = s.as_bytes();
    let zero_guid = "{00000000-0000-0000-0000-000000000000}";
    if bytes.len() != 38 || bytes[0] != b'{' || bytes[37] != b'}' {
        return None;
    }
    let body = &s[1..37];
    let parts: Vec<&str> = body.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    let expected_lens = [8, 4, 4, 4, 12];
    for (part, want_len) in parts.iter().zip(expected_lens.iter()) {
        if part.len() != *want_len || !part.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
    }
    if s.eq_ignore_ascii_case(zero_guid) {
        return None;
    }
    Some(s.to_ascii_lowercase())
}

fn parse_mbr_signature_from_unique_id(unique_id: &str) -> Option<u32> {
    let raw = unique_id.trim();
    let hex = raw
        .strip_prefix("mbr:")
        .or_else(|| raw.strip_prefix("MBR:"))
        .or_else(|| raw.strip_prefix("0x"))
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    if hex.len() == 8 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        u32::from_str_radix(hex, 16).ok().filter(|&v| v != 0)
    } else {
        None
    }
}

fn is_usable_serial(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty() && !t.chars().all(|c| c == '0')
}

/// Strictly verifies that hardware identity and authoritative geometry read **directly from an
/// already-opened Win32 handle** match the approved disk fingerprint, sector geometry, partition
/// style, and explicit typed GPT GUID / MBR signature from `RawDiskClonePlan`.
///
/// Fail-closed rules (Revision 14):
/// - `device_number` is checked, **never** accepted as sufficient identity on its own.
/// - `physical_sector_size` must be authoritatively reported (`Some(n)` with `n > 0`) — never
///   inferred from `logical_sector_size`.
/// - When `approved_fp.serial` is usable (non-empty, non-zero-only), the opened handle **must**
///   report a matching serial.
/// - GPT disks **must** supply both a valid approved `expected_gpt_guid` and a matching live
///   `gpt_disk_id` (missing or unparseable approved GUID fails closed).
/// - MBR disks **must** supply both a non-zero approved `expected_mbr_signature` and a matching
///   live `mbr_signature` (missing, zero, or unparseable approved signature fails closed).
/// - At least one strong stable identity anchor must be positively verified before writing.
pub fn verify_opened_handle_identity(
    role: &str,
    opened: &portableos_win_raw_handle_id::OpenedDiskIdentity,
    approved_fp: &DiskFingerprint,
    approved_geom: DiskSectorGeometry,
    approved_style: PartitionStyle,
    expected_gpt_guid: Option<&str>,
    expected_mbr_signature: Option<u32>,
) -> Result<(), PortableOsError> {
    if opened.device_number != approved_fp.disk_number {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Opened {role} handle resolved to physical Disk {}, but approved plan expected Disk {}. Possible device reassignment race — aborting before write.",
            opened.device_number, approved_fp.disk_number
        )));
    }
    if opened.capacity_bytes != approved_fp.capacity_bytes {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Opened {role} handle capacity ({} bytes) does not match approved capacity ({} bytes).",
            opened.capacity_bytes, approved_fp.capacity_bytes
        )));
    }
    if opened.logical_sector_size != approved_geom.logical_sector_size {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Opened {role} handle logical sector size ({} bytes) does not match approved geometry ({} bytes).",
            opened.logical_sector_size, approved_geom.logical_sector_size
        )));
    }
    let live_phys = opened.physical_sector_size.ok_or_else(|| {
        PortableOsError::DiskIdentityMismatch(format!(
            "Opened {role} handle did not report an authoritative physical sector size (refusing to infer from logical {} bytes).",
            opened.logical_sector_size
        ))
    })?;
    if live_phys == 0 || approved_geom.physical_sector_size == 0 {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Opened {role} or approved physical sector size is unavailable/zero (approved {}B, live {}B); refusing uncertain clone.",
            approved_geom.physical_sector_size, live_phys
        )));
    }
    if live_phys != approved_geom.physical_sector_size {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Opened {role} handle physical sector size ({live_phys} bytes) does not match approved geometry ({} bytes).",
            approved_geom.physical_sector_size
        )));
    }

    let mut verified_anchors = 0usize;

    // 1. Serial check: mandatory whenever the approved fingerprint carries a usable serial.
    //    Empty, whitespace-only, or zero-only serials are never accepted as identity anchors.
    if let Some(approved_sn) = approved_fp
        .serial
        .as_deref()
        .map(str::trim)
        .filter(|s| is_usable_serial(s))
    {
        let live_sn = opened
            .serial_number
            .as_deref()
            .map(str::trim)
            .filter(|s| is_usable_serial(s))
            .ok_or_else(|| {
                PortableOsError::DiskIdentityMismatch(format!(
                    "Opened {role} handle did not report a usable serial number, but approved fingerprint requires `{approved_sn}`. Refusing silent bypass."
                ))
            })?;
        let a = live_sn.to_ascii_uppercase();
        let b = approved_sn.to_ascii_uppercase();
        let a_trim = a.trim_start_matches('0');
        let b_trim = b.trim_start_matches('0');
        if a != b && (a_trim.is_empty() || a_trim != b_trim) {
            return Err(PortableOsError::DiskIdentityMismatch(format!(
                "Opened {role} handle serial number (`{live_sn}`) does not match approved serial (`{approved_sn}`)."
            )));
        }
        verified_anchors += 1;
    }

    // 2. Partition-style-specific layout identity verification against explicit typed plan fields.
    match approved_style {
        PartitionStyle::Gpt => {
            let expected = expected_gpt_guid
                .and_then(parse_gpt_guid_from_unique_id)
                .ok_or_else(|| {
                    PortableOsError::DiskIdentityMismatch(format!(
                        "Approved {role} GPT plan is missing a valid expected GPT Disk GUID. Refusing destructive clone without exact approved layout identity."
                    ))
                })?;
            let live_guid = opened
                .gpt_disk_id
                .as_deref()
                .and_then(parse_gpt_guid_from_unique_id)
                .ok_or_else(|| {
                    PortableOsError::DiskIdentityMismatch(format!(
                        "Opened {role} GPT handle did not report a valid non-zero GPT Disk GUID."
                    ))
                })?;
            if !live_guid.eq_ignore_ascii_case(&expected) {
                return Err(PortableOsError::DiskIdentityMismatch(format!(
                    "Opened {role} handle GPT Disk ID (`{live_guid}`) does not match approved GPT Disk ID (`{expected}`)."
                )));
            }
            verified_anchors += 1;
        }
        PartitionStyle::Mbr => {
            let expected_sig = expected_mbr_signature.filter(|&v| v != 0).ok_or_else(|| {
                PortableOsError::DiskIdentityMismatch(format!(
                    "Approved {role} MBR plan is missing a valid non-zero expected MBR signature. Refusing destructive clone without exact approved layout identity."
                ))
            })?;
            let live_sig = opened.mbr_signature.filter(|&v| v != 0).ok_or_else(|| {
                PortableOsError::DiskIdentityMismatch(format!(
                    "Opened {role} MBR handle did not report a valid non-zero MBR disk signature."
                ))
            })?;
            if live_sig != expected_sig {
                return Err(PortableOsError::DiskIdentityMismatch(format!(
                    "Opened {role} handle MBR signature (0x{live_sig:08x}) does not match approved signature (0x{expected_sig:08x})."
                )));
            }
            verified_anchors += 1;
        }
        PartitionStyle::Uninitialized | PartitionStyle::Unknown => {
            if let Some(expected) = expected_gpt_guid.and_then(parse_gpt_guid_from_unique_id) {
                let live_guid = opened
                    .gpt_disk_id
                    .as_deref()
                    .and_then(parse_gpt_guid_from_unique_id)
                    .ok_or_else(|| {
                        PortableOsError::DiskIdentityMismatch(format!(
                            "Opened {role} handle missing GPT Disk ID required by approved plan (`{expected}`)."
                        ))
                    })?;
                if !live_guid.eq_ignore_ascii_case(&expected) {
                    return Err(PortableOsError::DiskIdentityMismatch(format!(
                        "Opened {role} handle GPT Disk ID (`{live_guid}`) does not match approved GPT Disk ID (`{expected}`)."
                    )));
                }
                verified_anchors += 1;
            }
        }
    }

    if verified_anchors == 0 {
        return Err(PortableOsError::DiskIdentityMismatch(format!(
            "Insufficient stable identity verified on opened {role} handle (disk number {} and capacity alone are not sufficient for destructive raw cloning).",
            opened.device_number
        )));
    }
    Ok(())
}

/// Validates that source and target disks share identical logical sector geometry
/// (e.g. blocks raw byte-for-byte cloning between 512-byte and 4Kn devices).
pub fn validate_sector_geometry_compatibility(
    src: DiskSectorGeometry,
    dst: DiskSectorGeometry,
) -> Result<Vec<String>, PortableOsError> {
    if !matches!(src.logical_sector_size, SECTOR_512 | SECTOR_4096) {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsupported source logical sector size ({} bytes; expected 512 or 4096).",
            src.logical_sector_size
        )));
    }
    if !matches!(dst.logical_sector_size, SECTOR_512 | SECTOR_4096) {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsupported target logical sector size ({} bytes; expected 512 or 4096).",
            dst.logical_sector_size
        )));
    }
    if src.logical_sector_size != dst.logical_sector_size {
        return Err(PortableOsError::SafetyViolation(format!(
            "Incompatible logical sector sizes: source is {} bytes, target is {} bytes. Raw sector-by-sector cloning between 512-byte and 4Kn disks is blocked.",
            src.logical_sector_size, dst.logical_sector_size
        )));
    }
    let mut warnings = Vec::new();
    if src.physical_sector_size != dst.physical_sector_size
        && src.physical_sector_size > 0
        && dst.physical_sector_size > 0
    {
        warnings.push(format!(
            "Physical sector sizes differ (source {} bytes vs target {} bytes); logical sector size matches ({} bytes). Performance may vary on unaligned partitions.",
            src.physical_sector_size, dst.physical_sector_size, src.logical_sector_size
        ));
    }
    Ok(warnings)
}

/// Queries live logical and physical sector sizes for a Windows physical disk via safe `Get-Disk`.
#[cfg(windows)]
pub fn query_disk_sector_geometry(disk_number: u32) -> Result<DiskSectorGeometry, PortableOsError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ps = format!(
        "$d = Get-Disk -Number {disk_number} -ErrorAction Stop; [Console]::Out.Write((\"$($d.LogicalSectorSize)|$($d.PhysicalSectorSize)\"))"
    );
    let out =
        std::process::Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Failed querying sector geometry for Disk {disk_number}: {e}"
                ))
            })?;
    if !out.status.success() {
        return Err(PortableOsError::StorageReadError(format!(
            "Get-Disk sector geometry query failed for Disk {disk_number} (exit {:?}).",
            out.status.code()
        )));
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let (log_s, phys_s) = raw.split_once('|').ok_or_else(|| {
        PortableOsError::ParseError(format!(
            "Unexpected sector geometry output for Disk {disk_number}: `{raw}`"
        ))
    })?;
    let logical_sector_size = log_s.trim().parse::<u64>().map_err(|_| {
        PortableOsError::ParseError(format!("Invalid logical sector size `{log_s}`"))
    })?;
    let physical_sector_size = phys_s.trim().parse::<u64>().map_err(|_| {
        PortableOsError::ParseError(format!("Invalid physical sector size `{phys_s}`"))
    })?;
    Ok(DiskSectorGeometry {
        logical_sector_size,
        physical_sector_size,
    })
}

/// Summary of pure-Rust UEFI GPT backup header relocation when target exceeds source capacity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GptRelocationSummary {
    pub sector_size: u64,
    pub primary_header_lba: u64,
    pub new_backup_header_lba: u64,
    pub new_backup_entry_lba: u64,
    pub new_last_usable_lba: u64,
    pub partition_entry_count: u32,
    pub partition_entry_size: u32,
    pub entry_array_crc32_hex: String,
    pub primary_header_crc32_hex: String,
    pub backup_header_crc32_hex: String,
    pub protective_mbr_updated: bool,
}

/// Immutable, validated plan for a true sector-by-sector physical disk clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawDiskClonePlan {
    pub plan_id: String,
    /// Full 64-hex SHA-256 digest covering source/target identities, protection flags,
    /// capacities, partition style, sector geometries, verification flags, and environment.
    #[serde(default)]
    pub plan_digest: Option<String>,
    pub source_fingerprint: DiskFingerprint,
    pub target_fingerprint: DiskFingerprint,
    #[serde(default)]
    pub source_expected_gpt_guid: Option<String>,
    #[serde(default)]
    pub target_expected_gpt_guid: Option<String>,
    #[serde(default)]
    pub source_expected_mbr_signature: Option<u32>,
    #[serde(default)]
    pub target_expected_mbr_signature: Option<u32>,
    pub source_partition_style: PartitionStyle,
    pub source_partition_count: usize,
    pub source_capacity_bytes: u64,
    pub target_capacity_bytes: u64,
    #[serde(default)]
    pub source_sector_geometry: Option<DiskSectorGeometry>,
    #[serde(default)]
    pub target_sector_geometry: Option<DiskSectorGeometry>,
    pub chunk_size_bytes: usize,
    pub requires_gpt_relocation: bool,
    pub verify_readback: bool,
    pub environment: WinPeEnvironmentStatus,
    pub requires_live_os_ack: bool,
    pub requires_external_caveat_ack: bool,
    pub compatible: bool,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub cleanup_diskpart_script: String,
    pub confirmation_phrase: String,
}

/// Result returned after executing (dry-run or real) a true physical disk clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawDiskCloneReport {
    pub plan_id: String,
    pub dry_run: bool,
    pub status: String,
    pub identity_revalidated: bool,
    pub bytes_copied: u64,
    pub bytes_verified: u64,
    pub source_sha256: String,
    pub target_sha256: Option<String>,
    pub copy_verified: bool,
    pub layout_verified: bool,
    #[serde(default)]
    pub boot_verified: bool,
    pub verification_passed: bool,
    pub gpt_relocation: Option<GptRelocationSummary>,
    pub post_clone_partition_count: Option<usize>,
    pub elapsed_seconds: u64,
    pub notes: Vec<String>,
}

/// Standard IEEE 802.3 CRC-32 used by UEFI GPT headers and partition entry arrays.
pub fn ieee_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Generates a strictly validated DiskPart script that removes active volume claims on
/// `target_disk_number` so Windows permits raw sector writes to `\\.\PHYSICALDRIVE<target>`.
pub fn build_target_clean_diskpart_script(target_disk_number: u32, plan_id: &str) -> String {
    format!(
        "REM Xivig OS Studio Raw Clone Target Clean (plan: {plan_id})\r\n\
         select disk {target_disk_number}\r\n\
         clean\r\n\
         exit\r\n"
    )
}

/// Validates source/target prerequisites and builds an immutable `RawDiskClonePlan`.
pub fn build_raw_disk_clone_plan(
    source: &DiskInfo,
    target: &DiskInfo,
    env: WinPeEnvironmentStatus,
    verify_readback: bool,
) -> Result<RawDiskClonePlan, PortableOsError> {
    build_raw_disk_clone_plan_with_geometry(
        source,
        target,
        env,
        verify_readback,
        query_disk_sector_geometry,
    )
}

fn build_raw_disk_clone_plan_with_geometry<F>(
    source: &DiskInfo,
    target: &DiskInfo,
    env: WinPeEnvironmentStatus,
    verify_readback: bool,
    mut geometry_probe: F,
) -> Result<RawDiskClonePlan, PortableOsError>
where
    F: FnMut(u32) -> Result<DiskSectorGeometry, PortableOsError>,
{
    #[cfg(not(windows))]
    let _ = &mut geometry_probe;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if source.fingerprint.unique_id == target.fingerprint.unique_id
        || source
            .fingerprint
            .device_id
            .eq_ignore_ascii_case(&target.fingerprint.device_id)
    {
        errors.push("Source and target disks cannot be the same physical device.".to_string());
    }

    if target.is_system_disk || target.is_boot_disk {
        errors.push(format!(
            "Target Disk {} ({}) is the host system/boot disk and is hard-blocked.",
            target.fingerprint.disk_number, target.fingerprint.model
        ));
    }

    if target.is_read_only {
        errors.push(format!(
            "Target Disk {} ({}) is marked read-only.",
            target.fingerprint.disk_number, target.fingerprint.model
        ));
    }

    if source.fingerprint.capacity_bytes == 0 {
        errors.push("Source disk reports zero capacity.".to_string());
    } else if !source.fingerprint.capacity_bytes.is_multiple_of(SECTOR_512) {
        errors.push(format!(
            "Source disk capacity ({} bytes) is not 512-byte sector aligned.",
            source.fingerprint.capacity_bytes
        ));
    }

    if !target.fingerprint.capacity_bytes.is_multiple_of(SECTOR_512) {
        errors.push(format!(
            "Target disk capacity ({} bytes) is not 512-byte sector aligned.",
            target.fingerprint.capacity_bytes
        ));
    }

    if target.fingerprint.capacity_bytes < source.fingerprint.capacity_bytes {
        errors.push(format!(
            "Destination capacity ({} bytes) is smaller than source capacity ({} bytes). True physical disk cloning requires destination >= source; use OS Migration for smaller targets.",
            target.fingerprint.capacity_bytes, source.fingerprint.capacity_bytes
        ));
    }

    if !verify_readback {
        errors.push(
            "Full post-clone read-back SHA-256 verification is mandatory for destructive physical disk clones."
                .to_string(),
        );
    }

    // P0-2: Bind exact logical/physical sector geometry into the approved plan & canonical digest
    // whenever querying real Windows physical disks. Never fail open with `None` if a query fails.
    #[cfg(windows)]
    let (source_sector_geometry, target_sector_geometry) = {
        let is_real_pair = source
            .fingerprint
            .device_id
            .to_ascii_uppercase()
            .starts_with(r"\\.\PHYSICALDRIVE")
            && target
                .fingerprint
                .device_id
                .to_ascii_uppercase()
                .starts_with(r"\\.\PHYSICALDRIVE");
        if is_real_pair {
            let sg = match geometry_probe(source.fingerprint.disk_number) {
                Ok(g) => Some(g),
                Err(err) => {
                    errors.push(format!(
                        "Failed querying source Disk {} sector geometry (refusing to plan blindly): {err}",
                        source.fingerprint.disk_number
                    ));
                    None
                }
            };
            let dg = match geometry_probe(target.fingerprint.disk_number) {
                Ok(g) => Some(g),
                Err(err) => {
                    errors.push(format!(
                        "Failed querying target Disk {} sector geometry (refusing to plan blindly): {err}",
                        target.fingerprint.disk_number
                    ));
                    None
                }
            };
            if let (Some(s), Some(d)) = (sg, dg) {
                match validate_sector_geometry_compatibility(s, d) {
                    Ok(geom_warnings) => warnings.extend(geom_warnings),
                    Err(err) => errors.push(err.to_string()),
                }
            }
            (sg, dg)
        } else {
            (None, None)
        }
    };
    #[cfg(not(windows))]
    let (source_sector_geometry, target_sector_geometry): (
        Option<DiskSectorGeometry>,
        Option<DiskSectorGeometry>,
    ) = (None, None);

    let source_is_live_os = source.is_system_disk || source.is_boot_disk;
    let requires_live_os_ack = source_is_live_os || !env.is_winpe;
    if source_is_live_os {
        warnings.push(
            "Source is the live running Windows system/boot disk. Raw sector-by-sector cloning on a live mounted OS cannot guarantee crash consistency; boot into WinPE for an offline snapshot."
                .to_string(),
        );
    } else if let Some(ref w) = env.warning {
        warnings.push(w.clone());
    }

    let requires_external_caveat_ack =
        target.is_external || target.fingerprint.bus_type.is_external_bus();
    if requires_external_caveat_ack {
        warnings.push(
            "Cloning to an external USB/removable disk does not guarantee cross-PC Windows To Go portability. Duplicate disk GUIDs may also cause Windows to place one disk offline if both remain attached."
                .to_string(),
        );
    }

    let requires_gpt_relocation = source.partition_style == PartitionStyle::Gpt
        && target.fingerprint.capacity_bytes > source.fingerprint.capacity_bytes;
    if requires_gpt_relocation {
        warnings.push(
            "Target disk is larger than source disk: Backup GPT header and partition entry array will be relocated to the end of the target disk with updated CRC-32 checksums. Trailing space remains unallocated."
                .to_string(),
        );
    } else if source.partition_style == PartitionStyle::Mbr
        && target.fingerprint.capacity_bytes > source.fingerprint.capacity_bytes
    {
        warnings.push(
            "Target disk is larger than source MBR disk: all source sectors will be copied verbatim and trailing space remains unallocated."
                .to_string(),
        );
    }

    if source.partition_style == PartitionStyle::Gpt {
        warnings.push(
            "Exact GPT cloning duplicates the Disk GUID and Partition GUIDs. Detach or keep one disk offline after cloning on the same PC to avoid Windows signature collisions."
                .to_string(),
        );
    }

    let source_expected_gpt_guid = parse_gpt_guid_from_unique_id(&source.fingerprint.unique_id);
    let target_expected_gpt_guid = parse_gpt_guid_from_unique_id(&target.fingerprint.unique_id);
    let source_expected_mbr_signature =
        parse_mbr_signature_from_unique_id(&source.fingerprint.unique_id);
    let target_expected_mbr_signature =
        parse_mbr_signature_from_unique_id(&target.fingerprint.unique_id);

    // P1-4: Derive a full 64-hex SHA-256 digest covering source/target identities, explicit
    // GPT GUID / MBR signature expectations, protection & external flags, capacities, partition
    // style, sector geometry, verification flags, environment, and confirmation phrase.
    let confirmation_phrase = format!("RAW CLONE DISK {}", target.fingerprint.disk_number);
    let mut id_hasher = Sha256::new();
    let id_material = format!(
        "xv-raw-plan-v3|{}|{}|{}|{}|{}|{}|{}|{}|{}|{:?}|{}|{}|{}|{}|{}|{}|{:?}|{:?}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}",
        source.fingerprint.disk_number,
        source.fingerprint.device_id,
        source.fingerprint.unique_id,
        source.fingerprint.serial.as_deref().unwrap_or(""),
        source.fingerprint.capacity_bytes,
        target.fingerprint.disk_number,
        target.fingerprint.device_id,
        target.fingerprint.unique_id,
        target.fingerprint.serial.as_deref().unwrap_or(""),
        source.partition_style,
        target.fingerprint.capacity_bytes,
        target.is_system_disk,
        target.is_boot_disk,
        target.is_read_only,
        target.is_external,
        requires_gpt_relocation,
        source_sector_geometry,
        target_sector_geometry,
        verify_readback,
        env.is_winpe,
        confirmation_phrase,
        source_expected_gpt_guid,
        target_expected_gpt_guid,
        source_expected_mbr_signature,
        target_expected_mbr_signature,
    );
    id_hasher.update(id_material.as_bytes());
    let plan_hash_hex = hex_digest(&id_hasher.finalize());
    let plan_id = format!(
        "raw-clone-d{}-to-d{}-{}",
        source.fingerprint.disk_number,
        target.fingerprint.disk_number,
        &plan_hash_hex[..8]
    );
    let cleanup_diskpart_script =
        build_target_clean_diskpart_script(target.fingerprint.disk_number, &plan_id);
    validate_diskpart_script(
        &cleanup_diskpart_script,
        Some(target.fingerprint.disk_number),
    )?;

    Ok(RawDiskClonePlan {
        plan_id,
        plan_digest: Some(plan_hash_hex),
        source_fingerprint: source.fingerprint.clone(),
        target_fingerprint: target.fingerprint.clone(),
        source_expected_gpt_guid,
        target_expected_gpt_guid,
        source_expected_mbr_signature,
        target_expected_mbr_signature,
        source_partition_style: source.partition_style,
        source_partition_count: source.partitions.len(),
        source_capacity_bytes: source.fingerprint.capacity_bytes,
        target_capacity_bytes: target.fingerprint.capacity_bytes,
        source_sector_geometry,
        target_sector_geometry,
        chunk_size_bytes: RAW_CLONE_CHUNK_BYTES,
        requires_gpt_relocation,
        verify_readback,
        environment: env,
        requires_live_os_ack,
        requires_external_caveat_ack,
        compatible: errors.is_empty(),
        warnings,
        errors,
        cleanup_diskpart_script,
        confirmation_phrase,
    })
}

fn hex_digest(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_u64_le(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ])
}

fn write_u32_le(buf: &mut [u8], offset: usize, val: u32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
}

fn write_u64_le(buf: &mut [u8], offset: usize, val: u64) {
    buf[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
}

fn read_exact_at<R: Read + Seek>(
    r: &mut R,
    offset: u64,
    buf: &mut [u8],
) -> Result<(), PortableOsError> {
    r.seek(SeekFrom::Start(offset))
        .and_then(|_| r.read_exact(buf))
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed reading {} bytes at offset {offset}: {e}",
                buf.len()
            ))
        })
}

fn write_all_at<W: Write + Seek>(
    w: &mut W,
    offset: u64,
    buf: &[u8],
) -> Result<(), PortableOsError> {
    w.seek(SeekFrom::Start(offset))
        .and_then(|_| w.write_all(buf))
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed writing {} bytes at offset {offset}: {e}",
                buf.len()
            ))
        })
}

/// Detects a valid UEFI GPT header at LBA 1 (trying 512-byte then 4096-byte logical sectors).
fn find_primary_gpt_sector_size<R: Read + Seek>(
    stream: &mut R,
    source_capacity_bytes: u64,
) -> Result<Option<(u64, Vec<u8>)>, PortableOsError> {
    for sector_size in [SECTOR_512, SECTOR_4096] {
        if source_capacity_bytes < sector_size * 34 {
            continue;
        }
        let mut hdr = vec![0u8; sector_size as usize];
        if read_exact_at(stream, sector_size, &mut hdr).is_err() {
            continue;
        }
        if &hdr[0..8] != GPT_SIGNATURE {
            continue;
        }
        let header_size = read_u32_le(&hdr, 12) as usize;
        if header_size < GPT_MIN_HEADER_SIZE || header_size > hdr.len() {
            continue;
        }
        let recorded_crc = read_u32_le(&hdr, 16);
        let mut check = hdr[..header_size].to_vec();
        check[16..20].fill(0);
        if ieee_crc32(&check) == recorded_crc {
            return Ok(Some((sector_size, hdr)));
        }
    }
    Ok(None)
}

/// Verifies protective MBR `0xEE` entry, checked Primary GPT LBA geometry, and CRCs,
/// then relocates Backup GPT to `target_capacity_bytes` final LBA and independently re-verifies
/// both headers, both entry arrays, and the protective MBR on the target stream.
pub fn inspect_and_relocate_gpt_backup<RW: Read + Write + Seek>(
    target: &mut RW,
    source_capacity_bytes: u64,
    target_capacity_bytes: u64,
) -> Result<Option<GptRelocationSummary>, PortableOsError> {
    inspect_and_relocate_gpt_backup_strict(
        target,
        source_capacity_bytes,
        target_capacity_bytes,
        false,
    )
}

/// Strict variant that fails closed if `require_gpt == true` and valid GPT metadata is absent.
pub fn inspect_and_relocate_gpt_backup_strict<RW: Read + Write + Seek>(
    target: &mut RW,
    source_capacity_bytes: u64,
    target_capacity_bytes: u64,
    require_gpt: bool,
) -> Result<Option<GptRelocationSummary>, PortableOsError> {
    if target_capacity_bytes <= source_capacity_bytes {
        if require_gpt {
            return Err(PortableOsError::SafetyViolation(
                "GPT relocation was required by plan, but target capacity is not greater than source capacity."
                    .to_string(),
            ));
        }
        return Ok(None);
    }
    let Some((sector_size, mut primary_hdr)) =
        find_primary_gpt_sector_size(target, source_capacity_bytes)?
    else {
        if require_gpt {
            return Err(PortableOsError::SafetyViolation(
                "GPT relocation was required by plan, but no valid Primary GPT header (`EFI PART` with valid CRC-32) was found on the cloned disk."
                    .to_string(),
            ));
        }
        return Ok(None);
    };
    if !source_capacity_bytes.is_multiple_of(sector_size)
        || !target_capacity_bytes.is_multiple_of(sector_size)
    {
        return Err(PortableOsError::SafetyViolation(format!(
            "Source ({source_capacity_bytes}) or target ({target_capacity_bytes}) capacity is not aligned to GPT sector size ({sector_size})."
        )));
    }

    // Validate protective MBR signature & 0xEE entry before modifying anything.
    let mut mbr = vec![0u8; sector_size as usize];
    read_exact_at(target, 0, &mut mbr)?;
    if mbr[510] != 0x55 || mbr[511] != 0xAA {
        return Err(PortableOsError::SafetyViolation(
            "Invalid Protective MBR signature (expected 0x55AA). Aborting GPT relocation."
                .to_string(),
        ));
    }
    let mbr_ee_slot = (0..4).find(|i| mbr[446 + i * 16 + 4] == 0xEE);
    if mbr_ee_slot.is_none() {
        return Err(PortableOsError::SafetyViolation(
            "Missing Protective MBR partition entry (type 0xEE). Aborting GPT relocation."
                .to_string(),
        ));
    }

    let revision = read_u32_le(&primary_hdr, 8);
    let header_size = read_u32_le(&primary_hdr, 12) as usize;
    let my_lba = read_u64_le(&primary_hdr, 24);
    let alternate_lba = read_u64_le(&primary_hdr, 32);
    let first_usable_lba = read_u64_le(&primary_hdr, 40);
    let last_usable_lba = read_u64_le(&primary_hdr, 48);
    let primary_entry_lba = read_u64_le(&primary_hdr, 72);
    let num_entries = read_u32_le(&primary_hdr, 80);
    let entry_size = read_u32_le(&primary_hdr, 84);
    let expected_entry_crc = read_u32_le(&primary_hdr, 88);

    let source_last_lba = (source_capacity_bytes / sector_size)
        .checked_sub(1)
        .ok_or_else(|| {
            PortableOsError::ParseError("Source capacity too small for GPT".to_string())
        })?;
    if revision < 0x0001_0000 {
        return Err(PortableOsError::SafetyViolation(format!(
            "Unsupported GPT header revision 0x{revision:08x}"
        )));
    }
    if my_lba != 1 {
        return Err(PortableOsError::SafetyViolation(format!(
            "Primary GPT CurrentLBA must be 1 (got {my_lba})."
        )));
    }
    if alternate_lba <= first_usable_lba || alternate_lba > source_last_lba {
        return Err(PortableOsError::SafetyViolation(format!(
            "Primary GPT AlternateLBA ({alternate_lba}) is out of valid source bounds ({first_usable_lba}..={source_last_lba})."
        )));
    }
    if num_entries == 0 || entry_size < 128 || !entry_size.is_multiple_of(8) {
        return Err(PortableOsError::ParseError(format!(
            "Invalid GPT partition table geometry: count={num_entries}, entry_size={entry_size}"
        )));
    }
    let entry_array_bytes = (num_entries as u64)
        .checked_mul(entry_size as u64)
        .ok_or_else(|| PortableOsError::ParseError("GPT entry array size overflow".to_string()))?;
    if entry_array_bytes > 64 * 1024 * 1024 {
        return Err(PortableOsError::SafetyViolation(format!(
            "Refusing abnormal GPT entry array size ({entry_array_bytes} bytes)"
        )));
    }
    let entry_array_sectors = entry_array_bytes.div_ceil(sector_size);
    let primary_entry_end_lba = primary_entry_lba
        .checked_add(entry_array_sectors)
        .ok_or_else(|| PortableOsError::ParseError("GPT entry end LBA overflow".to_string()))?;
    if primary_entry_lba < 2
        || primary_entry_end_lba > first_usable_lba
        || last_usable_lba < first_usable_lba
        || last_usable_lba >= alternate_lba
    {
        return Err(PortableOsError::SafetyViolation(format!(
            "Inconsistent GPT LBA bounds: entries={primary_entry_lba}..{primary_entry_end_lba}, usable={first_usable_lba}..={last_usable_lba}, alt={alternate_lba}."
        )));
    }

    let primary_entry_offset = primary_entry_lba
        .checked_mul(sector_size)
        .ok_or_else(|| PortableOsError::ParseError("GPT entry byte offset overflow".to_string()))?;
    let mut entries = vec![0u8; entry_array_bytes as usize];
    read_exact_at(target, primary_entry_offset, &mut entries)?;
    let actual_entry_crc = ieee_crc32(&entries);
    if actual_entry_crc != expected_entry_crc {
        return Err(PortableOsError::SafetyViolation(format!(
            "GPT Partition Entry Array CRC-32 mismatch (expected {expected_entry_crc:08x}, got {actual_entry_crc:08x}). Aborting GPT relocation."
        )));
    }

    let target_last_lba = (target_capacity_bytes / sector_size)
        .checked_sub(1)
        .ok_or_else(|| {
            PortableOsError::ParseError("Target too small for backup GPT".to_string())
        })?;
    let backup_entry_lba = target_last_lba
        .checked_sub(entry_array_sectors)
        .ok_or_else(|| {
            PortableOsError::ParseError("Target too small for backup GPT".to_string())
        })?;
    let new_last_usable_lba = backup_entry_lba.checked_sub(1).ok_or_else(|| {
        PortableOsError::ParseError("Target too small for usable LBA".to_string())
    })?;
    if new_last_usable_lba < first_usable_lba {
        return Err(PortableOsError::SafetyViolation(
            "Computed GPT LastUsableLBA is smaller than FirstUsableLBA.".to_string(),
        ));
    }

    let backup_entry_offset = backup_entry_lba
        .checked_mul(sector_size)
        .ok_or_else(|| PortableOsError::ParseError("Backup entry offset overflow".to_string()))?;
    let backup_hdr_offset = target_last_lba
        .checked_mul(sector_size)
        .ok_or_else(|| PortableOsError::ParseError("Backup header offset overflow".to_string()))?;

    // Update Primary GPT header (LBA 1).
    write_u64_le(&mut primary_hdr, 24, 1);
    write_u64_le(&mut primary_hdr, 32, target_last_lba);
    write_u64_le(&mut primary_hdr, 48, new_last_usable_lba);
    primary_hdr[16..20].fill(0);
    let primary_crc = ieee_crc32(&primary_hdr[..header_size]);
    write_u32_le(&mut primary_hdr, 16, primary_crc);

    // Build Backup GPT header (target_last_lba).
    let mut backup_hdr = primary_hdr.clone();
    write_u64_le(&mut backup_hdr, 24, target_last_lba);
    write_u64_le(&mut backup_hdr, 32, 1);
    write_u64_le(&mut backup_hdr, 48, new_last_usable_lba);
    write_u64_le(&mut backup_hdr, 72, backup_entry_lba);
    backup_hdr[16..20].fill(0);
    let backup_crc = ieee_crc32(&backup_hdr[..header_size]);
    write_u32_le(&mut backup_hdr, 16, backup_crc);

    // Write backup entry array + backup header + updated primary header + protective MBR.
    let padded_entry_len = entry_array_sectors
        .checked_mul(sector_size)
        .ok_or_else(|| PortableOsError::ParseError("Padded entry length overflow".to_string()))?
        as usize;
    let mut padded_entries = entries;
    padded_entries.resize(padded_entry_len, 0);
    write_all_at(target, backup_entry_offset, &padded_entries)?;
    write_all_at(target, backup_hdr_offset, &backup_hdr)?;
    write_all_at(target, sector_size, &primary_hdr)?;

    let mut protective_mbr_updated = false;
    if let Some(slot) = mbr_ee_slot {
        let off = 446 + slot * 16;
        let capped = target_last_lba.min(u32::MAX as u64) as u32;
        write_u32_le(&mut mbr, off + 12, capped);
        write_all_at(target, 0, &mbr)?;
        protective_mbr_updated = true;
    }

    target.flush().map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed flushing relocated GPT headers: {e}"))
    })?;

    let summary = GptRelocationSummary {
        sector_size,
        primary_header_lba: 1,
        new_backup_header_lba: target_last_lba,
        new_backup_entry_lba: backup_entry_lba,
        new_last_usable_lba,
        partition_entry_count: num_entries,
        partition_entry_size: entry_size,
        entry_array_crc32_hex: format!("{actual_entry_crc:08x}"),
        primary_header_crc32_hex: format!("{primary_crc:08x}"),
        backup_header_crc32_hex: format!("{backup_crc:08x}"),
        protective_mbr_updated,
    };

    // Independently re-read and verify final GPT headers, entry arrays, and protective MBR!
    verify_relocated_gpt_layout(target, target_capacity_bytes, &summary)?;
    Ok(Some(summary))
}

/// Independently verifies final relocated Primary GPT, Backup GPT, both Partition Entry Arrays,
/// cross-header LBA invariants, and Protective MBR `0xEE` entry on `target`.
pub fn verify_relocated_gpt_layout<R: Read + Seek>(
    target: &mut R,
    target_capacity_bytes: u64,
    expected: &GptRelocationSummary,
) -> Result<(), PortableOsError> {
    let ss = expected.sector_size;
    let target_last_lba = (target_capacity_bytes / ss)
        .checked_sub(1)
        .ok_or_else(|| PortableOsError::SafetyViolation("Target too small for GPT".to_string()))?;
    if expected.new_backup_header_lba != target_last_lba {
        return Err(PortableOsError::SafetyViolation(
            "Relocated backup GPT LBA does not match final target LBA.".to_string(),
        ));
    }
    let (p_my, p_alt, p_last, p_crc) = verify_gpt_header_crc(target, ss, 1)?;
    let (b_my, b_alt, b_last, b_crc) = verify_gpt_header_crc(target, ss, target_last_lba)?;
    if p_my != 1
        || p_alt != target_last_lba
        || b_my != target_last_lba
        || b_alt != 1
        || p_last != expected.new_last_usable_lba
        || b_last != expected.new_last_usable_lba
        || format!("{p_crc:08x}") != expected.primary_header_crc32_hex
        || format!("{b_crc:08x}") != expected.backup_header_crc32_hex
    {
        return Err(PortableOsError::SafetyViolation(
            "Post-relocation GPT header verification failed: primary and backup header fields disagree."
                .to_string(),
        ));
    }
    let entry_bytes = (expected.partition_entry_count as u64)
        .checked_mul(expected.partition_entry_size as u64)
        .ok_or_else(|| PortableOsError::ParseError("GPT entry size overflow".to_string()))?
        as usize;
    let mut p_entries = vec![0u8; entry_bytes];
    let mut b_entries = vec![0u8; entry_bytes];
    read_exact_at(target, 2 * ss, &mut p_entries)?;
    let b_off = expected
        .new_backup_entry_lba
        .checked_mul(ss)
        .ok_or_else(|| PortableOsError::ParseError("Backup entry offset overflow".to_string()))?;
    read_exact_at(target, b_off, &mut b_entries)?;
    let p_ecrc = format!("{:08x}", ieee_crc32(&p_entries));
    let b_ecrc = format!("{:08x}", ieee_crc32(&b_entries));
    if p_ecrc != expected.entry_array_crc32_hex
        || b_ecrc != expected.entry_array_crc32_hex
        || p_entries != b_entries
    {
        return Err(PortableOsError::SafetyViolation(
            "Post-relocation GPT partition entry array verification failed (CRC or mirror mismatch)."
                .to_string(),
        ));
    }
    let mut mbr = vec![0u8; ss as usize];
    read_exact_at(target, 0, &mut mbr)?;
    let has_ee =
        mbr[510] == 0x55 && mbr[511] == 0xAA && (0..4).any(|i| mbr[446 + i * 16 + 4] == 0xEE);
    if !has_ee {
        return Err(PortableOsError::SafetyViolation(
            "Post-relocation Protective MBR verification failed: missing 0xEE entry.".to_string(),
        ));
    }
    Ok(())
}

/// Outcome produced by `execute_raw_disk_clone_streams`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawCloneStreamOutcome {
    pub bytes_copied: u64,
    pub bytes_verified: u64,
    pub source_sha256: String,
    pub target_sha256: Option<String>,
    pub copy_verified: bool,
    pub layout_verified: bool,
    pub gpt_relocation: Option<GptRelocationSummary>,
}

/// Core testable raw sector-by-sector clone + streaming SHA-256 + read-back verify + GPT fixup.
///
/// Works identically over real Windows `\\.\PHYSICALDRIVE<N>` handles and disposable file/cursor
/// streams in unit tests (zero `unsafe`).
#[allow(clippy::too_many_arguments)]
pub fn execute_raw_disk_clone_streams<R, RW, F>(
    plan_id: &str,
    source: &mut R,
    target: &mut RW,
    source_capacity_bytes: u64,
    target_capacity_bytes: u64,
    verify_readback: bool,
    cancel: Option<&ActiveJobCancel>,
    mut on_progress: F,
) -> Result<RawCloneStreamOutcome, PortableOsError>
where
    R: Read + Seek,
    RW: Read + Write + Seek,
    F: FnMut(RawCloneProgress),
{
    if source_capacity_bytes == 0 || !source_capacity_bytes.is_multiple_of(SECTOR_512) {
        return Err(PortableOsError::SafetyViolation(
            "Source capacity must be positive and 512-byte sector aligned.".to_string(),
        ));
    }
    if target_capacity_bytes < source_capacity_bytes {
        return Err(PortableOsError::SafetyViolation(
            "Target capacity is smaller than source capacity.".to_string(),
        ));
    }

    source.seek(SeekFrom::Start(0)).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed seeking source to byte 0: {e}"))
    })?;
    target.seek(SeekFrom::Start(0)).map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed seeking target to byte 0: {e}"))
    })?;

    let mut buf = vec![0u8; RAW_CLONE_CHUNK_BYTES];
    let mut src_hasher = Sha256::new();
    let mut copied: u64 = 0;
    let copy_started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    while copied < source_capacity_bytes {
        if cancel.is_some_and(ActiveJobCancel::is_cancelled) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Raw disk clone cancelled at {copied}/{source_capacity_bytes} bytes. Target disk is partially overwritten and must be re-cloned or wiped."
            )));
        }
        let rem = source_capacity_bytes - copied;
        let to_read = rem.min(RAW_CLONE_CHUNK_BYTES as u64) as usize;
        let slice = &mut buf[..to_read];
        source.read_exact(slice).map_err(|e| {
            PortableOsError::StorageReadError(format!("Source read failed at offset {copied}: {e}"))
        })?;
        target.write_all(slice).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Target write failed at offset {copied}: {e}"
            ))
        })?;
        src_hasher.update(slice);
        copied += to_read as u64;

        if copied == source_capacity_bytes || last_emit.elapsed() >= Duration::from_millis(200) {
            let elapsed = copy_started.elapsed().as_secs_f64().max(0.001);
            let speed = (copied as f64 / elapsed) as u64;
            let pct = (copied as f64 / source_capacity_bytes as f64 * 100.0) as f32;
            on_progress(RawCloneProgress {
                plan_id: plan_id.to_string(),
                stage: "raw-copy".to_string(),
                program: "raw-clone".to_string(),
                bytes_processed: copied,
                total_bytes: source_capacity_bytes,
                stage_percent: pct.min(100.0),
                speed_bytes_per_sec: speed,
                message: format!(
                    "Cloning sectors: {:.2} / {:.2} GiB ({:.1} MiB/s)",
                    copied as f64 / (1024.0 * 1024.0 * 1024.0),
                    source_capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                    speed as f64 / (1024.0 * 1024.0)
                ),
            });
            last_emit = Instant::now();
        }
    }

    target.flush().map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed flushing target disk after copy: {e}"))
    })?;

    let source_sha256 = hex_digest(&src_hasher.finalize());

    // P0-3 & P0-4: Relocate Backup GPT BEFORE final read-back verification so the FINAL
    // disk state is what gets verified (never verify before mutating headers!).
    let (gpt_relocation, layout_verified) = if target_capacity_bytes > source_capacity_bytes {
        on_progress(RawCloneProgress {
            plan_id: plan_id.to_string(),
            stage: "gpt-relocate".to_string(),
            program: "gpt-fixup".to_string(),
            bytes_processed: copied,
            total_bytes: source_capacity_bytes,
            stage_percent: 50.0,
            speed_bytes_per_sec: 0,
            message: "Relocating Backup GPT header & verifying CRC-32 checksums…".to_string(),
        });
        let reloc = inspect_and_relocate_gpt_backup_strict(
            target,
            source_capacity_bytes,
            target_capacity_bytes,
            false,
        )?;
        (reloc, true)
    } else {
        (None, true)
    };

    // Hash the post-relocation final target range: if GPT relocated LBA 0/1, compare all
    // unchanged body sectors `(verify_start..source_capacity_bytes)` against a freshly computed
    // source digest from the exact same range (guaranteeing zero silent corruption anywhere!).
    let verify_start: u64 = if let Some(ref g) = gpt_relocation {
        g.sector_size.saturating_mul(2)
    } else {
        0
    };
    let (bytes_verified, target_sha256, copy_verified, final_src_sha) = if verify_readback {
        let expected_sha = if verify_start == 0 {
            source_sha256.clone()
        } else {
            source.seek(SeekFrom::Start(verify_start)).map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Failed seeking source to offset {verify_start} for post-GPT verification: {e}"
                ))
            })?;
            let mut src_post_hasher = Sha256::new();
            let mut pos = verify_start;
            while pos < source_capacity_bytes {
                let rem = source_capacity_bytes - pos;
                let to_read = rem.min(RAW_CLONE_CHUNK_BYTES as u64) as usize;
                let slice = &mut buf[..to_read];
                source.read_exact(slice).map_err(|e| {
                    PortableOsError::StorageReadError(format!(
                        "Source read failed at offset {pos} during post-GPT verification: {e}"
                    ))
                })?;
                src_post_hasher.update(slice);
                pos += to_read as u64;
            }
            hex_digest(&src_post_hasher.finalize())
        };

        target.seek(SeekFrom::Start(verify_start)).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed seeking target to offset {verify_start} for read-back verification: {e}"
            ))
        })?;
        let mut dst_hasher = Sha256::new();
        let mut verified: u64 = verify_start;
        let verify_started = Instant::now();
        last_emit = Instant::now() - Duration::from_secs(1);

        while verified < source_capacity_bytes {
            if cancel.is_some_and(ActiveJobCancel::is_cancelled) {
                return Err(PortableOsError::SafetyViolation(
                    "RecoveryRequired: Raw disk clone verification cancelled before completion. Target disk is partially verified — do not treat as complete."
                        .to_string(),
                ));
            }
            let rem = source_capacity_bytes - verified;
            let to_read = rem.min(RAW_CLONE_CHUNK_BYTES as u64) as usize;
            let slice = &mut buf[..to_read];
            target.read_exact(slice).map_err(|e| {
                PortableOsError::StorageReadError(format!(
                    "Target read-back failed at offset {verified}: {e}"
                ))
            })?;
            dst_hasher.update(slice);
            verified += to_read as u64;

            if verified == source_capacity_bytes
                || last_emit.elapsed() >= Duration::from_millis(200)
            {
                let elapsed = verify_started.elapsed().as_secs_f64().max(0.001);
                let speed = ((verified - verify_start) as f64 / elapsed) as u64;
                let pct = (verified as f64 / source_capacity_bytes as f64 * 100.0) as f32;
                on_progress(RawCloneProgress {
                    plan_id: plan_id.to_string(),
                    stage: "verify-readback".to_string(),
                    program: "sha256-verify".to_string(),
                    bytes_processed: verified,
                    total_bytes: source_capacity_bytes,
                    stage_percent: pct.min(100.0),
                    speed_bytes_per_sec: speed,
                    message: format!(
                        "Verifying final target SHA-256: {:.2} / {:.2} GiB ({:.1} MiB/s)",
                        verified as f64 / (1024.0 * 1024.0 * 1024.0),
                        source_capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                        speed as f64 / (1024.0 * 1024.0)
                    ),
                });
                last_emit = Instant::now();
            }
        }
        let dst_hex = hex_digest(&dst_hasher.finalize());
        if !constant_time_eq(&expected_sha, &dst_hex) {
            return Err(PortableOsError::SafetyViolation(format!(
                "RecoveryRequired: Raw clone final read-back SHA-256 mismatch! expected={expected_sha}, actual={dst_hex}. Target data is corrupt or unstable."
            )));
        }
        (verified, Some(dst_hex), true, expected_sha)
    } else {
        (0, None, false, source_sha256)
    };

    Ok(RawCloneStreamOutcome {
        bytes_copied: copied,
        bytes_verified,
        source_sha256: final_src_sha,
        target_sha256,
        copy_verified,
        layout_verified,
        gpt_relocation,
    })
}

/// Runs a safe dry-run simulation of a true physical disk clone without opening raw devices.
pub fn run_raw_disk_clone_dry_run<S: StorageProvider, F: FnMut(RawCloneProgress)>(
    storage: &S,
    plan: &RawDiskClonePlan,
    mut on_progress: F,
) -> Result<RawDiskCloneReport, PortableOsError> {
    if !plan.compatible {
        return Err(PortableOsError::SafetyViolation(format!(
            "Raw disk clone plan failed compatibility checks: {}",
            plan.errors.join("; ")
        )));
    }
    let _source = storage.revalidate_identity(&plan.source_fingerprint)?;
    let _target = storage.revalidate_identity(&plan.target_fingerprint)?;

    on_progress(RawCloneProgress {
        plan_id: plan.plan_id.clone(),
        stage: "complete".to_string(),
        program: "simulator".to_string(),
        bytes_processed: 0,
        total_bytes: plan.source_capacity_bytes,
        stage_percent: 100.0,
        speed_bytes_per_sec: 0,
        message: "True Physical Disk Clone dry-run verified — zero bytes written.".to_string(),
    });

    let mut notes = vec![
        "Dry-run simulation complete — zero sectors were read or written.".to_string(),
        format!(
            "Would clean target Disk {} via DiskPart, stream {:.2} GiB in {} MiB aligned chunks, {} and {}.",
            plan.target_fingerprint.disk_number,
            plan.source_capacity_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            plan.chunk_size_bytes / (1024 * 1024),
            if plan.verify_readback {
                "verify full read-back SHA-256"
            } else {
                "skip read-back verification"
            },
            if plan.requires_gpt_relocation {
                "relocate Backup GPT header + CRC-32 to target end"
            } else {
                "preserve exact 1:1 partition table"
            }
        ),
    ];
    notes.extend(plan.warnings.clone());

    Ok(RawDiskCloneReport {
        plan_id: plan.plan_id.clone(),
        dry_run: true,
        status: "completed".to_string(),
        identity_revalidated: true,
        bytes_copied: 0,
        bytes_verified: 0,
        source_sha256: String::new(),
        target_sha256: None,
        copy_verified: false,
        layout_verified: false,
        boot_verified: false,
        verification_passed: false,
        gpt_relocation: None,
        post_clone_partition_count: None,
        elapsed_seconds: 0,
        notes,
    })
}

fn open_raw_target_with_retry(device_path: &str) -> Result<File, PortableOsError> {
    let mut last_err = None;
    for attempt in 0..6 {
        match OpenOptions::new().read(true).write(true).open(device_path) {
            Ok(f) => return Ok(f),
            Err(e) if attempt < 5 && matches!(e.raw_os_error(), Some(5) | Some(32) | Some(21)) => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(300));
            }
            Err(e) => {
                return Err(PortableOsError::StorageReadError(format!(
                    "Failed opening raw target device `{device_path}` for read/write: {e}"
                )));
            }
        }
    }
    Err(PortableOsError::StorageReadError(format!(
        "Failed opening raw target device `{device_path}` after DiskPart clean retries: {:?}",
        last_err
    )))
}

#[cfg(windows)]
fn refresh_windows_storage_cache() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ =
        std::process::Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Update-HostStorageCache",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
}

#[cfg(not(windows))]
fn refresh_windows_storage_cache() {}

/// Executes a **REAL** sector-by-sector physical disk clone inside the elevated worker.
#[allow(clippy::too_many_arguments)]
pub fn execute_raw_disk_clone_real<S, F>(
    storage: &S,
    plan: &RawDiskClonePlan,
    typed_confirmation: &str,
    external_caveat_ack: bool,
    live_os_ack: bool,
    cancel: Option<&ActiveJobCancel>,
    mut on_progress: F,
) -> Result<RawDiskCloneReport, PortableOsError>
where
    S: StorageProvider,
    F: FnMut(RawCloneProgress),
{
    let started = Instant::now();
    if !plan.compatible {
        return Err(PortableOsError::SafetyViolation(format!(
            "Raw disk clone plan failed compatibility checks: {}",
            plan.errors.join("; ")
        )));
    }
    // P1-5: Production executor independently enforces mandatory read-back verification
    // even if a caller bypasses planner/frontend checks.
    if !plan.verify_readback {
        return Err(PortableOsError::SafetyViolation(
            "Refusing real raw disk clone without mandatory full SHA-256 read-back verification."
                .to_string(),
        ));
    }
    // P0-2: Real Windows physical clones must ALWAYS carry approved source & target sector
    // geometries BEFORE touching DiskPart `clean` or opening raw handles.
    #[cfg(windows)]
    if plan.source_sector_geometry.is_none() || plan.target_sector_geometry.is_none() {
        return Err(PortableOsError::SafetyViolation(
            "Refusing real raw disk clone: approved plan is missing required source/target sector geometry."
                .to_string(),
        ));
    }
    if typed_confirmation.trim() != plan.confirmation_phrase {
        return Err(PortableOsError::SafetyViolation(format!(
            "Confirmation phrase mismatch (expected `{}`)",
            plan.confirmation_phrase
        )));
    }
    if plan.requires_external_caveat_ack && !external_caveat_ack {
        return Err(PortableOsError::SafetyViolation(
            "External target raw clone requires explicit external-caveat acknowledgement."
                .to_string(),
        ));
    }
    if plan.requires_live_os_ack && !live_os_ack {
        return Err(PortableOsError::SafetyViolation(
            "Live-host/live-OS raw disk clone requires explicit best-effort acknowledgement (use WinPE for offline snapshot consistency)."
                .to_string(),
        ));
    }

    on_progress(RawCloneProgress {
        plan_id: plan.plan_id.clone(),
        stage: "revalidate".to_string(),
        program: "security-guard".to_string(),
        bytes_processed: 0,
        total_bytes: plan.source_capacity_bytes,
        stage_percent: 50.0,
        speed_bytes_per_sec: 0,
        message: "Revalidating source and target physical disk identities…".to_string(),
    });

    let source = storage.revalidate_identity(&plan.source_fingerprint)?;
    let target = storage.revalidate_identity(&plan.target_fingerprint)?;
    if source.fingerprint.unique_id == target.fingerprint.unique_id
        || source
            .fingerprint
            .device_id
            .eq_ignore_ascii_case(&target.fingerprint.device_id)
    {
        return Err(PortableOsError::SafetyViolation(
            "Source and target resolved to the same physical disk immediately before write."
                .to_string(),
        ));
    }
    if !target.is_selectable_target() {
        return Err(PortableOsError::SafetyViolation(
            "Target disk became protected (system/boot/read-only) immediately before write."
                .to_string(),
        ));
    }

    // Step 1: Remove active volume claims on target disk via strictly validated DiskPart `clean`.
    validate_diskpart_script(
        &plan.cleanup_diskpart_script,
        Some(target.fingerprint.disk_number),
    )?;
    on_progress(RawCloneProgress {
        plan_id: plan.plan_id.clone(),
        stage: "clean-target".to_string(),
        program: "diskpart.exe".to_string(),
        bytes_processed: 0,
        total_bytes: plan.source_capacity_bytes,
        stage_percent: 100.0,
        speed_bytes_per_sec: 0,
        message: format!(
            "Releasing active volumes on target Disk {} via DiskPart clean…",
            target.fingerprint.disk_number
        ),
    });
    let mut runner = crate::real_runner::RealWindowsCommandRunner::new(
        &plan.plan_id,
        &plan.cleanup_diskpart_script,
    )?;
    let clean_cmd = portableos_executor::PlannedCommand {
        program: "diskpart.exe".to_string(),
        args: vec!["/s".to_string(), format!("<temp>\\{}.txt", plan.plan_id)],
        stage: "clean-target".to_string(),
        destructive: true,
    };
    runner.execute_streaming_cancellable(&clean_cmd, cancel, &mut |_| {})?;

    // Final source/target identity check immediately before opening raw physical handles.
    // P1-7: Always open the FINAL revalidated device identities (never stale handles!).
    let src_final = storage.revalidate_identity(&plan.source_fingerprint)?;
    let dst_final = storage.revalidate_identity(&plan.target_fingerprint)?;
    if src_final.fingerprint.unique_id == dst_final.fingerprint.unique_id
        || !dst_final.is_selectable_target()
    {
        return Err(PortableOsError::SafetyViolation(
            "Target identity or protection state changed after DiskPart clean; aborting."
                .to_string(),
        ));
    }

    let mut src_file = OpenOptions::new()
        .read(true)
        .open(&src_final.fingerprint.device_id)
        .map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed opening raw source device `{}` read-only: {e}",
                src_final.fingerprint.device_id
            ))
        })?;
    let mut dst_file = open_raw_target_with_retry(&dst_final.fingerprint.device_id)?;

    // Post-open hardware identity verification: query device number, exact capacity, logical &
    // physical sector geometry, serial number, and GPT Disk ID DIRECTLY from the already-opened
    // Win32 handles via our isolated `portableos-win-raw-handle-id` crate BEFORE writing sector 0.
    // This eliminates the enumeration-to-open device reassignment race while keeping `windows-engine`
    // 100% safe Rust (`unsafe_code = "forbid"`).
    #[cfg(windows)]
    {
        let approved_src = plan.source_sector_geometry.ok_or_else(|| {
            PortableOsError::SafetyViolation(
                "Approved plan is missing required source sector geometry.".to_string(),
            )
        })?;
        let approved_dst = plan.target_sector_geometry.ok_or_else(|| {
            PortableOsError::SafetyViolation(
                "Approved plan is missing required target sector geometry.".to_string(),
            )
        })?;
        let src_opened = portableos_win_raw_handle_id::query_opened_disk_identity(&src_file)
            .map_err(|e| {
                PortableOsError::DiskIdentityMismatch(format!(
                    "Failed verifying opened raw source handle identity via DeviceIoControl: {e}"
                ))
            })?;
        let dst_opened = portableos_win_raw_handle_id::query_opened_disk_identity(&dst_file)
            .map_err(|e| {
                PortableOsError::DiskIdentityMismatch(format!(
                    "Failed verifying opened raw target handle identity via DeviceIoControl: {e}"
                ))
            })?;
        let src_phys = src_opened.physical_sector_size.ok_or_else(|| {
            PortableOsError::DiskIdentityMismatch(
                "Opened source handle did not report an authoritative physical sector size."
                    .to_string(),
            )
        })?;
        let dst_phys = dst_opened.physical_sector_size.ok_or_else(|| {
            PortableOsError::DiskIdentityMismatch(
                "Opened target handle did not report an authoritative physical sector size."
                    .to_string(),
            )
        })?;
        let _ = validate_sector_geometry_compatibility(
            DiskSectorGeometry {
                logical_sector_size: src_opened.logical_sector_size,
                physical_sector_size: src_phys,
            },
            DiskSectorGeometry {
                logical_sector_size: dst_opened.logical_sector_size,
                physical_sector_size: dst_phys,
            },
        )?;
        verify_opened_handle_identity(
            "source",
            &src_opened,
            &src_final.fingerprint,
            approved_src,
            src_final.partition_style,
            plan.source_expected_gpt_guid.as_deref(),
            plan.source_expected_mbr_signature,
        )?;
        verify_opened_handle_identity(
            "target",
            &dst_opened,
            &dst_final.fingerprint,
            approved_dst,
            dst_final.partition_style,
            plan.target_expected_gpt_guid.as_deref(),
            plan.target_expected_mbr_signature,
        )?;
        if src_opened.device_number == dst_opened.device_number {
            return Err(PortableOsError::SafetyViolation(
                "Opened source and target handles resolved to the SAME physical device number; aborting before write."
                    .to_string(),
            ));
        }
        if let (Some(sg), Some(dg)) = (
            src_opened.gpt_disk_id.as_deref(),
            dst_opened.gpt_disk_id.as_deref(),
        ) {
            if sg.eq_ignore_ascii_case(dg) {
                return Err(PortableOsError::SafetyViolation(
                    "Opened source and target handles share the same GPT Disk GUID; aborting before write."
                        .to_string(),
                ));
            }
        }
        if let (Some(ss), Some(ds)) = (src_opened.mbr_signature, dst_opened.mbr_signature) {
            if ss != 0 && ss == ds {
                return Err(PortableOsError::SafetyViolation(
                    "Opened source and target handles share the same MBR disk signature; aborting before write."
                        .to_string(),
                ));
            }
        }
    }
    let src_post_open = storage.revalidate_identity(&src_final.fingerprint)?;
    let dst_post_open = storage.revalidate_identity(&dst_final.fingerprint)?;
    if src_post_open.fingerprint.unique_id == dst_post_open.fingerprint.unique_id
        || src_post_open.fingerprint.capacity_bytes != plan.source_capacity_bytes
        || dst_post_open.fingerprint.capacity_bytes != plan.target_capacity_bytes
        || !dst_post_open.is_selectable_target()
    {
        return Err(PortableOsError::SafetyViolation(
            "Post-open device identity, capacity, or protection state drifted before writing; aborting."
                .to_string(),
        ));
    }
    if let Ok(end_pos) = dst_file.seek(SeekFrom::End(0)) {
        if end_pos > 0 && end_pos < plan.target_capacity_bytes {
            return Err(PortableOsError::SafetyViolation(format!(
                "Opened raw target handle size ({end_pos} bytes) is smaller than approved target capacity ({} bytes); aborting.",
                plan.target_capacity_bytes
            )));
        }
        dst_file.seek(SeekFrom::Start(0)).map_err(|e| {
            PortableOsError::StorageReadError(format!(
                "Failed rewinding raw target handle to LBA 0: {e}"
            ))
        })?;
    }

    let RawCloneStreamOutcome {
        bytes_copied,
        bytes_verified,
        source_sha256,
        target_sha256,
        copy_verified,
        layout_verified,
        gpt_relocation,
    } = execute_raw_disk_clone_streams(
        &plan.plan_id,
        &mut src_file,
        &mut dst_file,
        plan.source_capacity_bytes,
        plan.target_capacity_bytes,
        plan.verify_readback,
        cancel,
        &mut on_progress,
    )?;

    // P0-4: Never silently succeed if plan required GPT relocation and none occurred!
    if plan.requires_gpt_relocation && gpt_relocation.is_none() {
        return Err(PortableOsError::SafetyViolation(
            "RecoveryRequired: plan required Backup GPT relocation, but no valid GPT header was relocated. Target must not be trusted."
                .to_string(),
        ));
    }

    dst_file.sync_all().map_err(|e| {
        PortableOsError::StorageReadError(format!("Failed syncing raw target disk handle: {e}"))
    })?;
    drop(dst_file);
    drop(src_file);

    refresh_windows_storage_cache();
    let post_disk = storage
        .inspect_disk(&plan.target_fingerprint.device_id)
        .ok();
    let post_count = post_disk.as_ref().map(|d| d.partitions.len());

    let verification_passed = copy_verified && layout_verified;
    let status = if verification_passed {
        "content-verified"
    } else {
        "recovery-required"
    };
    let mut notes = vec![format!(
        "Raw sector-by-sector copy finished ({bytes_copied} bytes copied from Disk {} to Disk {}). copy_verified={copy_verified}, layout_verified={layout_verified}, boot_verified=false (cold boot not yet tested).",
        source.fingerprint.disk_number, target.fingerprint.disk_number
    )];
    notes.push(format!(
        "Full read-back SHA-256 verification ({bytes_verified} bytes): {source_sha256}"
    ));
    if !verification_passed {
        notes.push(
            "WARNING: Copy or final GPT/MBR layout verification did not pass. Do not trust or boot from this target disk."
                .to_string(),
        );
    }
    if let Some(ref g) = gpt_relocation {
        notes.push(format!(
            "Backup GPT relocated to LBA {} (LastUsableLBA={}, primary CRC={}, backup CRC={}, protective MBR updated={}).",
            g.new_backup_header_lba,
            g.new_last_usable_lba,
            g.primary_header_crc32_hex,
            g.backup_header_crc32_hex,
            g.protective_mbr_updated
        ));
    }

    Ok(RawDiskCloneReport {
        plan_id: plan.plan_id.clone(),
        dry_run: false,
        status: status.to_string(),
        identity_revalidated: true,
        bytes_copied,
        bytes_verified,
        source_sha256,
        target_sha256,
        copy_verified,
        layout_verified,
        boot_verified: false,
        verification_passed,
        gpt_relocation,
        post_clone_partition_count: post_count,
        elapsed_seconds: started.elapsed().as_secs(),
        notes,
    })
}

/// Helper to read-only verify a GPT header CRC-32 at `lba` (exposed for tests and diagnostics).
pub fn verify_gpt_header_crc<R: Read + Seek>(
    stream: &mut R,
    sector_size: u64,
    lba: u64,
) -> Result<(u64, u64, u64, u32), PortableOsError> {
    let mut hdr = vec![0u8; sector_size as usize];
    read_exact_at(stream, lba * sector_size, &mut hdr)?;
    if &hdr[0..8] != GPT_SIGNATURE {
        return Err(PortableOsError::ParseError(format!(
            "Missing `EFI PART` signature at LBA {lba}"
        )));
    }
    let header_size = read_u32_le(&hdr, 12) as usize;
    let recorded_crc = read_u32_le(&hdr, 16);
    let mut check = hdr[..header_size].to_vec();
    check[16..20].fill(0);
    let actual_crc = ieee_crc32(&check);
    if actual_crc != recorded_crc {
        return Err(PortableOsError::SafetyViolation(format!(
            "GPT header CRC-32 mismatch at LBA {lba}: recorded {recorded_crc:08x}, actual {actual_crc:08x}"
        )));
    }
    Ok((
        read_u64_le(&hdr, 24),
        read_u64_le(&hdr, 32),
        read_u64_le(&hdr, 48),
        actual_crc,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{BusType, FilesystemType, HealthStatus, MediaType, PartitionInfo};
    use std::io::Cursor;

    fn mk_disk(
        num: u32,
        uid: &str,
        cap_bytes: u64,
        style: PartitionStyle,
        is_sys: bool,
        is_usb: bool,
    ) -> DiskInfo {
        DiskInfo {
            fingerprint: DiskFingerprint {
                disk_number: num,
                device_id: format!(r"\\.\PHYSICALDRIVE{num}"),
                model: format!("TestDisk{num}"),
                serial: Some(format!("SN-{num}")),
                capacity_bytes: cap_bytes,
                bus_type: if is_usb { BusType::Usb } else { BusType::Nvme },
                unique_id: uid.to_string(),
            },
            media_type: MediaType::Ssd,
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: style,
            is_system_disk: is_sys,
            is_boot_disk: is_sys,
            is_external: is_usb,
            is_removable: false,
            is_read_only: false,
            partitions: vec![PartitionInfo {
                id: format!("d{num}-p1"),
                index: Some(1),
                label: "Data".to_string(),
                filesystem: FilesystemType::Ntfs,
                role: PartitionRole::Data,
                offset_bytes: 1024 * 1024,
                size_bytes: cap_bytes.saturating_sub(2 * 1024 * 1024),
                used_bytes: 1024 * 1024,
                drive_letter: Some("E:".to_string()),
                partition_guid: None,
                is_boot: false,
                is_system: false,
            }],
        }
    }

    use portableos_models::PartitionRole;

    fn build_synthetic_gpt_image(total_sectors: u64) -> Vec<u8> {
        let sector = 512usize;
        let mut img = vec![0u8; total_sectors as usize * sector];
        // Protective MBR (type 0xEE)
        img[446 + 4] = 0xEE;
        write_u32_le(&mut img, 446 + 8, 1);
        write_u32_le(&mut img, 446 + 12, (total_sectors - 1) as u32);
        img[510] = 0x55;
        img[511] = 0xAA;

        // 128 entries * 128 bytes = 16384 bytes = 32 sectors
        let num_entries: u32 = 128;
        let entry_size: u32 = 128;
        let entry_sectors: u64 = 32;
        let entry_bytes_start = 2 * sector;
        let entry_bytes_len = (num_entries * entry_size) as usize;
        // Put a deterministic fake partition entry at slot 0.
        img[entry_bytes_start] = 0xA2;
        img[entry_bytes_start + 32..entry_bytes_start + 40].copy_from_slice(&2048u64.to_le_bytes());
        img[entry_bytes_start + 40..entry_bytes_start + 48]
            .copy_from_slice(&(total_sectors - 40).to_le_bytes());
        let entry_crc = ieee_crc32(&img[entry_bytes_start..entry_bytes_start + entry_bytes_len]);

        let last_lba = total_sectors - 1;
        let backup_entry_lba = last_lba - entry_sectors;
        let last_usable_lba = backup_entry_lba - 1;

        let mut primary = vec![0u8; sector];
        primary[0..8].copy_from_slice(GPT_SIGNATURE);
        write_u32_le(&mut primary, 8, 0x0001_0000);
        write_u32_le(&mut primary, 12, 92);
        write_u64_le(&mut primary, 24, 1);
        write_u64_le(&mut primary, 32, last_lba);
        write_u64_le(&mut primary, 40, 34);
        write_u64_le(&mut primary, 48, last_usable_lba);
        write_u64_le(&mut primary, 72, 2);
        write_u32_le(&mut primary, 80, num_entries);
        write_u32_le(&mut primary, 84, entry_size);
        write_u32_le(&mut primary, 88, entry_crc);
        let p_crc = ieee_crc32(&primary[..92]);
        write_u32_le(&mut primary, 16, p_crc);
        img[sector..2 * sector].copy_from_slice(&primary);

        // Copy backup entries & backup header at source end
        let entries_copy = img[entry_bytes_start..entry_bytes_start + entry_bytes_len].to_vec();
        let b_entry_off = backup_entry_lba as usize * sector;
        img[b_entry_off..b_entry_off + entry_bytes_len].copy_from_slice(&entries_copy);

        let mut backup = primary;
        write_u64_le(&mut backup, 24, last_lba);
        write_u64_le(&mut backup, 32, 1);
        write_u64_le(&mut backup, 72, backup_entry_lba);
        backup[16..20].fill(0);
        let b_crc = ieee_crc32(&backup[..92]);
        write_u32_le(&mut backup, 16, b_crc);
        let b_hdr_off = last_lba as usize * sector;
        img[b_hdr_off..b_hdr_off + sector].copy_from_slice(&backup);

        // Add recognizable payload bytes inside partition area
        for (i, b) in img[40 * sector..50 * sector].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        img
    }

    fn offline_env() -> WinPeEnvironmentStatus {
        WinPeEnvironmentStatus {
            is_winpe: true,
            consistency_tier: "offline-winpe".to_string(),
            warning: None,
        }
    }

    #[test]
    fn clones_exact_size_gpt_and_verifies_sha256() {
        let src_bytes = build_synthetic_gpt_image(2048);
        let cap = src_bytes.len() as u64;
        let mut src = Cursor::new(src_bytes.clone());
        let mut dst = Cursor::new(vec![0u8; src_bytes.len()]);

        let RawCloneStreamOutcome {
            bytes_copied: copied,
            bytes_verified: verified,
            source_sha256: src_sha,
            target_sha256: dst_sha,
            copy_verified,
            layout_verified,
            gpt_relocation: gpt,
        } = execute_raw_disk_clone_streams(
            "test-exact",
            &mut src,
            &mut dst,
            cap,
            cap,
            true,
            None,
            |_| {},
        )
        .expect("exact clone succeeds");
        assert!(copy_verified && layout_verified);

        assert_eq!(copied, cap);
        assert_eq!(verified, cap);
        assert_eq!(Some(src_sha.clone()), dst_sha);
        assert!(gpt.is_none());
        assert_eq!(dst.get_ref(), &src_bytes);
        assert!(verify_gpt_header_crc(&mut dst, 512, 1).is_ok());
        assert!(verify_gpt_header_crc(&mut dst, 512, 2047).is_ok());
    }

    #[test]
    fn clones_to_larger_disk_and_relocates_backup_gpt_with_valid_crc() {
        let src_bytes = build_synthetic_gpt_image(2048);
        let src_cap = src_bytes.len() as u64;
        let dst_sectors = 4096u64;
        let dst_cap = dst_sectors * 512;
        let mut src = Cursor::new(src_bytes);
        let mut dst = Cursor::new(vec![0u8; dst_cap as usize]);

        let RawCloneStreamOutcome {
            bytes_copied: copied,
            bytes_verified: verified,
            source_sha256: src_sha,
            target_sha256: dst_sha,
            copy_verified,
            layout_verified,
            gpt_relocation: gpt,
        } = execute_raw_disk_clone_streams(
            "test-grow",
            &mut src,
            &mut dst,
            src_cap,
            dst_cap,
            true,
            None,
            |_| {},
        )
        .expect("larger clone succeeds");
        assert!(copy_verified && layout_verified);

        assert_eq!(copied, src_cap);
        assert_eq!(verified, src_cap);
        assert_eq!(Some(src_sha), dst_sha);

        let summary = gpt.expect("backup GPT relocated");
        assert_eq!(summary.new_backup_header_lba, dst_sectors - 1);
        assert_eq!(summary.new_backup_entry_lba, dst_sectors - 1 - 32);
        assert_eq!(summary.new_last_usable_lba, dst_sectors - 1 - 32 - 1);
        assert!(summary.protective_mbr_updated);

        let (p_my, p_alt, p_last, _) = verify_gpt_header_crc(&mut dst, 512, 1).unwrap();
        assert_eq!(p_my, 1);
        assert_eq!(p_alt, dst_sectors - 1);
        assert_eq!(p_last, summary.new_last_usable_lba);

        let (b_my, b_alt, b_last, _) =
            verify_gpt_header_crc(&mut dst, 512, dst_sectors - 1).unwrap();
        assert_eq!(b_my, dst_sectors - 1);
        assert_eq!(b_alt, 1);
        assert_eq!(b_last, summary.new_last_usable_lba);
    }

    #[test]
    fn plan_enforces_safety_guards_and_validates_diskpart_clean() {
        let cap_1g = 1024 * 1024 * 1024;
        let sys = mk_disk(0, "uid-0", cap_1g, PartitionStyle::Gpt, true, false);
        let small = mk_disk(1, "uid-1", cap_1g / 2, PartitionStyle::Gpt, false, false);
        let large_usb = mk_disk(2, "uid-2", cap_1g * 2, PartitionStyle::Gpt, false, true);

        let mock_geom = |_disk_num: u32| {
            Ok(DiskSectorGeometry {
                logical_sector_size: 512,
                physical_sector_size: 4096,
            })
        };

        let self_plan =
            build_raw_disk_clone_plan_with_geometry(&sys, &sys, offline_env(), true, mock_geom)
                .unwrap();
        assert!(!self_plan.compatible);

        let small_plan =
            build_raw_disk_clone_plan_with_geometry(&sys, &small, offline_env(), true, mock_geom)
                .unwrap();
        assert!(!small_plan.compatible);
        assert!(small_plan.errors.iter().any(|e| e.contains("smaller")));

        let ok_plan = build_raw_disk_clone_plan_with_geometry(
            &sys,
            &large_usb,
            offline_env(),
            true,
            mock_geom,
        )
        .unwrap();
        assert!(ok_plan.compatible);
        assert!(ok_plan.requires_gpt_relocation);
        assert!(ok_plan.requires_live_os_ack);
        assert!(ok_plan.requires_external_caveat_ack);
        assert_eq!(ok_plan.confirmation_phrase, "RAW CLONE DISK 2");
        assert!(validate_diskpart_script(&ok_plan.cleanup_diskpart_script, Some(2)).is_ok());
    }

    #[test]
    fn cancel_token_aborts_raw_clone_cleanly() {
        let src_bytes = vec![0x5Au8; 2048 * 512];
        let cap = src_bytes.len() as u64;
        let mut src = Cursor::new(src_bytes);
        let mut dst = Cursor::new(vec![0u8; cap as usize]);
        let cancel = ActiveJobCancel::default();
        cancel.cancel();

        let err = execute_raw_disk_clone_streams(
            "test-cancel",
            &mut src,
            &mut dst,
            cap,
            cap,
            true,
            Some(&cancel),
            |_| {},
        );
        assert!(matches!(err, Err(PortableOsError::SafetyViolation(_))));
    }

    #[test]
    fn detects_corrupted_readback_mismatch() {
        // Flip a byte when reading back from the target stream to prove SHA-256 verification fails closed.
        struct CorruptReadBack(Cursor<Vec<u8>>, bool);
        impl Read for CorruptReadBack {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                if self.1 && n > 0 {
                    buf[0] ^= 0xFF;
                    self.1 = false;
                }
                Ok(n)
            }
        }
        impl Write for CorruptReadBack {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.write(buf)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.0.flush()
            }
        }
        impl Seek for CorruptReadBack {
            fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
                self.0.seek(pos)
            }
        }

        let src_bytes = vec![0x42u8; 512 * 128];
        let cap = src_bytes.len() as u64;
        let mut src = Cursor::new(src_bytes);
        let mut dst = CorruptReadBack(Cursor::new(vec![0u8; cap as usize]), true);

        let err = execute_raw_disk_clone_streams(
            "test-corrupt",
            &mut src,
            &mut dst,
            cap,
            cap,
            true,
            None,
            |_| {},
        );
        assert!(
            matches!(err, Err(PortableOsError::SafetyViolation(ref m)) if m.contains("SHA-256 mismatch"))
        );
    }

    #[test]
    fn strict_gpt_relocation_rejects_missing_gpt_bad_mbr_and_unverified_plan() {
        // 1. Missing GPT header must fail closed when require_gpt = true.
        let mut blank = Cursor::new(vec![0u8; 4096 * 512]);
        let err = inspect_and_relocate_gpt_backup_strict(&mut blank, 2048 * 512, 4096 * 512, true);
        assert!(matches!(err, Err(PortableOsError::SafetyViolation(_))));

        // 2. Valid GPT header without 0xEE protective MBR must be rejected.
        let mut img = build_synthetic_gpt_image(2048);
        img[446 + 4] = 0x07; // Break protective MBR type
        let mut padded = img;
        padded.resize(4096 * 512, 0);
        let mut stream = Cursor::new(padded);
        let err_mbr =
            inspect_and_relocate_gpt_backup_strict(&mut stream, 2048 * 512, 4096 * 512, true);
        assert!(matches!(err_mbr, Err(PortableOsError::SafetyViolation(_))));

        // 3. Plan with verify_readback = false must fail compatibility check.
        let cap = 1024 * 1024 * 1024;
        let src = mk_disk(0, "uid-s", cap, PartitionStyle::Gpt, false, false);
        let dst = mk_disk(1, "uid-d", cap, PartitionStyle::Gpt, false, false);
        let p = build_raw_disk_clone_plan(&src, &dst, offline_env(), false).unwrap();
        assert!(!p.compatible);
        assert!(p.errors.iter().any(|e| e.contains("mandatory")));
    }

    #[test]
    fn validates_logical_sector_geometry_and_blocks_512_to_4kn_mismatch() {
        let g512n = DiskSectorGeometry {
            logical_sector_size: 512,
            physical_sector_size: 512,
        };
        let g512e = DiskSectorGeometry {
            logical_sector_size: 512,
            physical_sector_size: 4096,
        };
        let g4kn = DiskSectorGeometry {
            logical_sector_size: 4096,
            physical_sector_size: 4096,
        };
        assert!(validate_sector_geometry_compatibility(g512n, g512n)
            .unwrap()
            .is_empty());
        assert!(validate_sector_geometry_compatibility(g4kn, g4kn)
            .unwrap()
            .is_empty());
        // 512n <-> 512e is allowed with a performance warning.
        assert_eq!(
            validate_sector_geometry_compatibility(g512n, g512e)
                .unwrap()
                .len(),
            1
        );
        // 512 <-> 4Kn MUST fail closed.
        assert!(validate_sector_geometry_compatibility(g512n, g4kn).is_err());
        assert!(validate_sector_geometry_compatibility(g4kn, g512e).is_err());
        // Unknown sector sizes fail closed.
        let weird = DiskSectorGeometry {
            logical_sector_size: 1024,
            physical_sector_size: 1024,
        };
        assert!(validate_sector_geometry_compatibility(weird, weird).is_err());
    }

    #[test]
    fn real_executor_rejects_unverified_plan_even_if_marked_compatible() {
        let storage = portableos_storage::SimulatedStorageBackend::default();
        let cap = 1024 * 1024 * 1024;
        let src = mk_disk(0, "uid-s", cap, PartitionStyle::Gpt, false, false);
        let dst = mk_disk(1, "uid-d", cap, PartitionStyle::Gpt, false, false);
        let mut plan = build_raw_disk_clone_plan(&src, &dst, offline_env(), false).unwrap();
        // Force compatible=true to simulate a direct worker/API call bypassing planner validation.
        plan.compatible = true;
        plan.errors.clear();
        let err = execute_raw_disk_clone_real(
            &storage,
            &plan,
            &plan.confirmation_phrase,
            true,
            true,
            None,
            |_| {},
        );
        assert!(matches!(err, Err(PortableOsError::SafetyViolation(_))));
    }

    #[cfg(windows)]
    #[test]
    fn real_executor_rejects_missing_sector_geometry_and_plan_id_binds_content() {
        let storage = portableos_storage::SimulatedStorageBackend::default();
        let cap = 1024 * 1024 * 1024;
        let src = mk_disk(0, "uid-s", cap, PartitionStyle::Gpt, false, false);
        let dst_a = mk_disk(1, "uid-d-a", cap, PartitionStyle::Gpt, false, false);
        let dst_b = mk_disk(1, "uid-d-b", cap * 2, PartitionStyle::Gpt, false, false);
        let mut plan_a = build_raw_disk_clone_plan(&src, &dst_a, offline_env(), true).unwrap();
        let plan_b = build_raw_disk_clone_plan(&src, &dst_b, offline_env(), true).unwrap();

        assert!(plan_a.plan_id.starts_with("raw-clone-d0-to-d1-"));
        assert_eq!(plan_a.plan_digest.as_deref().map(str::len), Some(64));
        assert_ne!(
            plan_a.plan_id, plan_b.plan_id,
            "same disk numbers with different identity/capacity must produce distinct plan IDs"
        );
        assert_ne!(plan_a.plan_digest, plan_b.plan_digest);

        // Simulate a stale/tampered plan missing approved sector geometry.
        plan_a.source_sector_geometry = None;
        plan_a.target_sector_geometry = None;
        let err = execute_raw_disk_clone_real(
            &storage,
            &plan_a,
            &plan_a.confirmation_phrase,
            true,
            true,
            None,
            |_| {},
        );
        assert!(
            matches!(err, Err(PortableOsError::SafetyViolation(ref m)) if m.contains("sector geometry")),
            "expected missing sector geometry rejection, got {err:?}"
        );
    }

    #[test]
    fn verifies_opened_handle_identity_and_rejects_any_reassignment_or_drift() {
        let cap = 128 * 1024 * 1024 * 1024;
        let geom = DiskSectorGeometry {
            logical_sector_size: 512,
            physical_sector_size: 4096,
        };
        let mut fp = mk_disk(
            2,
            "{12345678-1234-5678-9abc-def011223344}",
            cap,
            PartitionStyle::Gpt,
            false,
            false,
        )
        .fingerprint;
        fp.serial = Some("SN-ABC123".to_string());

        let g = Some("{12345678-1234-5678-9abc-def011223344}");
        let valid = portableos_win_raw_handle_id::OpenedDiskIdentity {
            device_number: 2,
            capacity_bytes: cap,
            logical_sector_size: 512,
            physical_sector_size: Some(4096),
            serial_number: Some("000SN-ABC123".to_string()),
            gpt_disk_id: Some("{12345678-1234-5678-9abc-def011223344}".to_string()),
            mbr_signature: None,
        };
        assert!(verify_opened_handle_identity(
            "target",
            &valid,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_ok());
        // Case & whitespace normalization for serials.
        let mut ws = valid.clone();
        ws.serial_number = Some("  00sn-abc123  ".to_string());
        assert!(verify_opened_handle_identity(
            "target",
            &ws,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_ok());
        // Zero-only serial MUST NOT count as a valid anchor match.
        let mut zfp = fp.clone();
        zfp.serial = Some("0000".to_string());
        let mut zlive = valid.clone();
        zlive.serial_number = Some("0000".to_string());
        assert!(verify_opened_handle_identity(
            "target",
            &zlive,
            &zfp,
            geom,
            PartitionStyle::Gpt,
            None,
            None
        )
        .is_err());
        // Missing or unparseable approved GPT GUID MUST fail closed even when live GUID is valid!
        assert!(verify_opened_handle_identity(
            "target",
            &valid,
            &fp,
            geom,
            PartitionStyle::Gpt,
            None,
            None
        )
        .is_err());
        assert!(verify_opened_handle_identity(
            "target",
            &valid,
            &fp,
            geom,
            PartitionStyle::Gpt,
            Some("not-a-guid"),
            None
        )
        .is_err());

        let mut d = valid.clone();
        d.device_number = 3;
        assert!(verify_opened_handle_identity(
            "target",
            &d,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut c = valid.clone();
        c.capacity_bytes = cap + 512;
        assert!(verify_opened_handle_identity(
            "target",
            &c,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut l = valid.clone();
        l.logical_sector_size = 4096;
        assert!(verify_opened_handle_identity(
            "target",
            &l,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut p = valid.clone();
        p.physical_sector_size = Some(512);
        assert!(verify_opened_handle_identity(
            "target",
            &p,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut mp = valid.clone();
        mp.physical_sector_size = None;
        assert!(verify_opened_handle_identity(
            "target",
            &mp,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut ws_sn = valid.clone();
        ws_sn.serial_number = Some("DIFFERENT-SN".to_string());
        assert!(verify_opened_handle_identity(
            "target",
            &ws_sn,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut msn = valid.clone();
        msn.serial_number = None;
        assert!(verify_opened_handle_identity(
            "target",
            &msn,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut wg = valid.clone();
        wg.gpt_disk_id = Some("{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}".to_string());
        assert!(verify_opened_handle_identity(
            "target",
            &wg,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut mg = valid.clone();
        mg.gpt_disk_id = None;
        assert!(verify_opened_handle_identity(
            "target",
            &mg,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());
        let mut zg = valid;
        zg.gpt_disk_id = Some("{00000000-0000-0000-0000-000000000000}".to_string());
        assert!(verify_opened_handle_identity(
            "target",
            &zg,
            &fp,
            geom,
            PartitionStyle::Gpt,
            g,
            None
        )
        .is_err());

        let mut mbr_fp =
            mk_disk(4, "0x1A2B3C4D", cap, PartitionStyle::Mbr, false, false).fingerprint;
        mbr_fp.serial = Some("USB-MBR-1".to_string());
        let mbr_valid = portableos_win_raw_handle_id::OpenedDiskIdentity {
            device_number: 4,
            capacity_bytes: cap,
            logical_sector_size: 512,
            physical_sector_size: Some(4096),
            serial_number: Some("USB-MBR-1".to_string()),
            gpt_disk_id: None,
            mbr_signature: Some(0x1A2B_3C4D),
        };
        assert!(verify_opened_handle_identity(
            "target",
            &mbr_valid,
            &mbr_fp,
            geom,
            PartitionStyle::Mbr,
            None,
            Some(0x1A2B_3C4D)
        )
        .is_ok());
        assert!(verify_opened_handle_identity(
            "target",
            &mbr_valid,
            &mbr_fp,
            geom,
            PartitionStyle::Mbr,
            None,
            None
        )
        .is_err());
        assert!(verify_opened_handle_identity(
            "target",
            &mbr_valid,
            &mbr_fp,
            geom,
            PartitionStyle::Mbr,
            None,
            Some(0)
        )
        .is_err());
        let mut mm = mbr_valid.clone();
        mm.mbr_signature = None;
        assert!(verify_opened_handle_identity(
            "target",
            &mm,
            &mbr_fp,
            geom,
            PartitionStyle::Mbr,
            None,
            Some(0x1A2B_3C4D)
        )
        .is_err());
        let mut mz = mbr_valid.clone();
        mz.mbr_signature = Some(0);
        assert!(verify_opened_handle_identity(
            "target",
            &mz,
            &mbr_fp,
            geom,
            PartitionStyle::Mbr,
            None,
            Some(0x1A2B_3C4D)
        )
        .is_err());
        let mut mx = mbr_valid;
        mx.mbr_signature = Some(0xDEAD_BEEF);
        assert!(verify_opened_handle_identity(
            "target",
            &mx,
            &mbr_fp,
            geom,
            PartitionStyle::Mbr,
            None,
            Some(0x1A2B_3C4D)
        )
        .is_err());

        let bare_fp = mk_disk(
            5,
            "USBSTOR-NO-GUID",
            cap,
            PartitionStyle::Unknown,
            false,
            false,
        )
        .fingerprint;
        let bare = portableos_win_raw_handle_id::OpenedDiskIdentity {
            device_number: 5,
            capacity_bytes: cap,
            logical_sector_size: 512,
            physical_sector_size: Some(4096),
            serial_number: None,
            gpt_disk_id: None,
            mbr_signature: None,
        };
        assert!(verify_opened_handle_identity(
            "target",
            &bare,
            &bare_fp,
            geom,
            PartitionStyle::Unknown,
            None,
            None
        )
        .is_err());

        // Strict 8-4-4-4-12 GUID parser regression checks.
        assert_eq!(
            parse_gpt_guid_from_unique_id("  {12345678-1234-5678-9ABC-DEF011223344}  "),
            Some("{12345678-1234-5678-9abc-def011223344}".to_string())
        );
        assert!(parse_gpt_guid_from_unique_id("{12345678123456789abcdef011223344}").is_none());
        assert!(parse_gpt_guid_from_unique_id("{1234567-81234-5678-9abc-def011223344}").is_none());
        assert!(parse_gpt_guid_from_unique_id("{12345678-1234-5678-9abg-def011223344}").is_none());
        assert!(parse_gpt_guid_from_unique_id("{00000000-0000-0000-0000-000000000000}").is_none());

        // Mutating explicit identity fields MUST alter full plan_digest.
        let src_g = mk_disk(
            0,
            "{11111111-2222-3333-4444-555555555555}",
            cap,
            PartitionStyle::Gpt,
            false,
            false,
        );
        let dst_g1 = mk_disk(
            1,
            "{66666666-7777-8888-9999-aaaaaaaaaaaa}",
            cap,
            PartitionStyle::Gpt,
            false,
            false,
        );
        let dst_g2 = mk_disk(
            1,
            "{bbbbbbbb-7777-8888-9999-aaaaaaaaaaaa}",
            cap,
            PartitionStyle::Gpt,
            false,
            false,
        );
        let pg1 = build_raw_disk_clone_plan(&src_g, &dst_g1, offline_env(), true).unwrap();
        let pg2 = build_raw_disk_clone_plan(&src_g, &dst_g2, offline_env(), true).unwrap();
        assert_ne!(pg1.plan_digest, pg2.plan_digest);
        assert_eq!(
            pg1.target_expected_gpt_guid.as_deref(),
            Some("{66666666-7777-8888-9999-aaaaaaaaaaaa}")
        );
    }
}
