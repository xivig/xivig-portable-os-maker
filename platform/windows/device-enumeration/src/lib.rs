//! Read-only Windows disk enumeration query and parser (Phase 2 — Topics 9–13).
//!
//! Safety Rule 1: Only read-only Storage cmdlets are permitted here (`Get-Disk`,
//! `Get-Partition`, `Get-Volume`). Zero user input is ever interpolated.

use portableos_errors::PortableOsError;
use portableos_models::{
    BusType, DiskFingerprint, DiskInfo, FilesystemType, HealthStatus, MediaType, PartitionInfo,
    PartitionRole, PartitionStyle,
};
use portableos_partition::parse_filesystem;
use serde::de::{self, DeserializeOwned, Deserializer};
use serde::Deserialize;

/// Deserializes a JSON field that PowerShell 5.1 `ConvertTo-Json` may emit as `null`,
/// a single object `{...}` (when length == 1), or an array `[{...}]`.
fn deserialize_one_or_many<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::Object(ref map) if map.is_empty() => Ok(Vec::new()),
        serde_json::Value::Array(items) => items
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<T>, _>>()
            .map_err(de::Error::custom),
        single => serde_json::from_value(single)
            .map(|item| vec![item])
            .map_err(de::Error::custom),
    }
}

/// Fixed, single-pass read-only PowerShell Storage CIM query (~15x faster than per-partition loops).
pub const READ_ONLY_ENUM_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$volsByDrive = @{}
foreach ($v in @(Get-Volume)) {
  if ($v.DriveLetter) {
    $volsByDrive["$($v.DriveLetter):"] = $v
  }
}
$allParts = @(Get-Partition -ErrorAction SilentlyContinue | Sort-Object DiskNumber, Offset)
$partsByDisk = @{}
foreach ($p in $allParts) {
  $key = [uint32]$p.DiskNumber
  if (-not $partsByDisk.ContainsKey($key)) { $partsByDisk[$key] = New-Object System.Collections.ArrayList }
  $dl = if ($p.DriveLetter) { "$($p.DriveLetter):" } else { $null }
  $v = if ($dl -and $volsByDrive.ContainsKey($dl)) { $volsByDrive[$dl] } elseif (-not $dl) { $p | Get-Volume -ErrorAction SilentlyContinue | Select-Object -First 1 } else { $null }
  [void]$partsByDisk[$key].Add([ordered]@{
    index = [uint32]$p.PartitionNumber
    offsetBytes = [uint64]$p.Offset
    sizeBytes = [uint64]$p.Size
    driveLetter = $dl
    partitionGuid = if ($p.Guid) { [string]$p.Guid } else { $null }
    gptType = if ($p.GptType) { [string]$p.GptType } else { $null }
    isBoot = [bool]$p.IsBoot
    isSystem = [bool]$p.IsSystem
    label = if ($v -and $v.FileSystemLabel) { [string]$v.FileSystemLabel } else { '' }
    filesystem = if ($v -and $v.FileSystem) { [string]$v.FileSystem } else { '' }
    sizeRemainingBytes = if ($v -and $null -ne $v.SizeRemaining -and ([string]$v.SizeRemaining -match '^\d+$')) { [uint64]$v.SizeRemaining } else { $null }
  })
}
$pdByNum = @{}
foreach ($pd in @(Get-PhysicalDisk -ErrorAction SilentlyContinue)) {
  if ($pd.DeviceId -match '^\d+$') {
    $pdByNum[[uint32]$pd.DeviceId] = $pd
  }
}
$wmiByNum = @{}
foreach ($wd in @(Get-CimInstance -ClassName Win32_DiskDrive -ErrorAction SilentlyContinue)) {
  if ($null -ne $wd.Index) {
    $wmiByNum[[uint32]$wd.Index] = $wd
  }
}
$disks = @(Get-Disk | Sort-Object Number | ForEach-Object {
  $d = $_
  $key = [uint32]$d.Number
  $parts = if ($partsByDisk.ContainsKey($key)) { @($partsByDisk[$key]) } else { @() }
  $pd = if ($pdByNum.ContainsKey($key)) { $pdByNum[$key] } else { $null }
  $wd = if ($wmiByNum.ContainsKey($key)) { $wmiByNum[$key] } else { $null }
  [ordered]@{
    diskNumber = $key
    model = [string]$d.FriendlyName
    serial = if ($d.SerialNumber) { [string]$d.SerialNumber.Trim() } else { $null }
    uniqueId = [string]$d.UniqueId
    capacityBytes = [uint64]$d.Size
    busType = [string]$d.BusType
    physicalMediaType = if ($pd -and $pd.MediaType) { [string]$pd.MediaType } else { '' }
    spindleSpeed = if ($pd -and $null -ne $pd.SpindleSpeed -and ([string]$pd.SpindleSpeed -match '^\d+$')) { [uint32]$pd.SpindleSpeed } else { $null }
    cimMediaType = if ($wd -and $wd.MediaType) { [string]$wd.MediaType } else { '' }
    pnpDeviceId = if ($wd -and $wd.PNPDeviceID) { [string]$wd.PNPDeviceID } else { '' }
    partitionStyle = [string]$d.PartitionStyle
    healthStatus = [string]$d.HealthStatus
    isSystem = [bool]$d.IsSystem
    isBoot = [bool]$d.IsBoot
    isReadOnly = [bool]$d.IsReadOnly
    isOffline = [bool]$d.IsOffline
    partitions = $parts
  }
})
$disks | ConvertTo-Json -Depth 5 -Compress
"#;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPartition {
    index: u32,
    offset_bytes: u64,
    size_bytes: u64,
    drive_letter: Option<String>,
    partition_guid: Option<String>,
    gpt_type: Option<String>,
    is_boot: bool,
    is_system: bool,
    label: String,
    filesystem: String,
    size_remaining_bytes: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDisk {
    disk_number: u32,
    model: String,
    serial: Option<String>,
    unique_id: String,
    capacity_bytes: u64,
    bus_type: String,
    #[serde(default)]
    physical_media_type: String,
    #[serde(default)]
    spindle_speed: Option<u32>,
    #[serde(default)]
    cim_media_type: String,
    #[serde(default)]
    pnp_device_id: String,
    partition_style: String,
    health_status: String,
    is_system: bool,
    is_boot: bool,
    is_read_only: bool,
    #[serde(default, deserialize_with = "deserialize_one_or_many")]
    partitions: Vec<RawPartition>,
}

fn parse_media_type(raw: &str, bus_type: BusType, spindle_speed: Option<u32>) -> MediaType {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ssd" | "scm" => MediaType::Ssd,
        "hdd" => MediaType::Hdd,
        _ if bus_type == BusType::Virtual => MediaType::Virtual,
        _ if spindle_speed.is_some_and(|rpm| rpm > 0) => MediaType::Hdd,
        _ => MediaType::Unknown,
    }
}

const MIN_UASP_UNKNOWN_MEDIA_BYTES: u64 = 100 * 1024 * 1024 * 1024;

fn has_valid_hardware_serial(serial: Option<&str>) -> bool {
    serial.is_some_and(|s| {
        let t = s.trim();
        !t.is_empty() && !t.chars().all(|c| c == '0')
    })
}

/// Conservative multi-signal removable/flash classifier.
///
/// Treats `USBSTOR\` as a **signal**, not definitive proof of flash media (legitimate external
/// USB HDDs/SSDs can enumerate over `USBSTOR\`). Even if a USB device reports fixed disk media,
/// it is classified as removable unless positive fixed-disk signals agree:
/// - `Win32_DiskDrive.MediaType` explicitly reports `External hard disk media` or `Fixed hard disk media`
///   (never `Removable Media`)
/// - `PNPDeviceID` is non-empty and not a card-reader bus (`SD\`, `SDHC\`, `MMC\`)
/// - Model name contains no flash/card-reader/thumb signatures
/// - Non-empty `UniqueId`
/// - Either:
///   (a) `Get-PhysicalDisk.MediaType` explicitly reports `SSD` or `HDD` (with valid serial if `USBSTOR\`), OR
///   (b) Genuine external HDD/SSD USB bridge (UASP/SCSI OR `USBSTOR\` reporting `External hard disk media`
///   / `Fixed hard disk media`, never `Removable Media`) whose bridge strips `MediaType` to
///   `Unspecified`/`Unknown`, WITH a valid non-zero hardware serial AND capacity >= 100 GiB
///   (covers 120 GB / 128 GB / 256 GB / 500 GB / 1 TB+ SATA/NVMe USB enclosures).
#[allow(clippy::too_many_arguments)]
pub fn classify_is_removable(
    bus_type: BusType,
    model: &str,
    unique_id: &str,
    serial: Option<&str>,
    capacity_bytes: u64,
    cim_media_type: &str,
    pnp_device_id: &str,
    media_type: MediaType,
) -> bool {
    let cim_lower = cim_media_type.trim().to_ascii_lowercase();
    if cim_lower.contains("removable") {
        return true;
    }
    if bus_type != BusType::Usb {
        return false;
    }
    let pnp_lower = pnp_device_id.trim().to_ascii_lowercase();
    let id_lower = format!("{} {}", unique_id.to_ascii_lowercase(), pnp_lower);
    if id_lower.contains("sd\\") || id_lower.contains("sdhc\\") || id_lower.contains("mmc\\") {
        return true;
    }
    if is_flash_model_signature(model) {
        return true;
    }
    let confirms_fixed_disk = cim_lower.contains("external hard disk media")
        || cim_lower.contains("fixed hard disk media");
    let has_non_empty_pnp = !pnp_lower.is_empty();
    let has_non_empty_uid = !unique_id.trim().is_empty();
    let is_usbstor = id_lower.contains("usbstor\\");
    let is_uasp_scsi =
        !is_usbstor && (pnp_lower.starts_with("scsi\\disk") || pnp_lower.starts_with("uaspstor\\"));
    let has_serial = has_valid_hardware_serial(serial);

    let confirms_real_drive = match media_type {
        MediaType::Ssd | MediaType::Hdd => !is_usbstor || has_serial,
        MediaType::Unknown => {
            (is_uasp_scsi || is_usbstor)
                && has_serial
                && capacity_bytes >= MIN_UASP_UNKNOWN_MEDIA_BYTES
        }
        MediaType::Virtual => false,
    };

    !(confirms_fixed_disk && has_non_empty_pnp && has_non_empty_uid && confirms_real_drive)
}

/// Returns `true` when the disk model string matches known USB flash/card-reader signatures.
pub fn is_flash_model_signature(model: &str) -> bool {
    let model_lower = model.to_ascii_lowercase();
    [
        "flash",
        "thumb",
        "usb disk",
        "usb stick",
        "card reader",
        "mass storage",
        "sdxc",
        "microsd",
        "mmc",
        "cruzer",
        "datatraveler",
        "sandisk ultra",
        "extreme usb",
        "extreme pro usb",
    ]
    .iter()
    .any(|kw| model_lower.contains(kw))
}

/// Single shared target-eligibility policy used across enumeration and the privileged worker.
/// Rejects removable/flash/ambiguous USB devices while allowing verified internal & external
/// SATA/NVMe/USB HDDs and SSDs (including legitimate `USBSTOR\` external SSD/HDD enclosures
/// that passed full multi-signal classification).
pub fn check_v1_target_media_policy(disk: &DiskInfo) -> Result<(), PortableOsError> {
    if disk.is_removable {
        return Err(PortableOsError::SafetyViolation(format!(
            "Disk {} ({}) is marked removable/ambiguous and is excluded from Xivig OS Studio OS deployment (use a verified internal or external HDD/SSD).",
            disk.fingerprint.disk_number, disk.fingerprint.model
        )));
    }
    if disk.fingerprint.bus_type == BusType::Usb {
        let uid_lower = disk.fingerprint.unique_id.to_ascii_lowercase();
        let is_card_reader_bus = uid_lower.contains("sd\\")
            || uid_lower.contains("sdhc\\")
            || uid_lower.contains("mmc\\");
        let is_usbstor = uid_lower.contains("usbstor\\");
        let has_serial = has_valid_hardware_serial(disk.fingerprint.serial.as_deref());
        let media_ok = match disk.media_type {
            MediaType::Ssd | MediaType::Hdd => !is_usbstor || has_serial,
            MediaType::Unknown => {
                // Legitimate external SATA/NVMe USB enclosures (both UASP/SCSI and USBSTOR\)
                // commonly strip MediaType to `Unspecified`. Accept only when live enumeration
                // already verified fixed non-removable media (`is_removable == false`), non-flash
                // model, valid non-zero serial, and >= 100 GiB capacity.
                has_serial && disk.fingerprint.capacity_bytes >= MIN_UASP_UNKNOWN_MEDIA_BYTES
            }
            MediaType::Virtual => false,
        };
        if is_card_reader_bus
            || is_flash_model_signature(&disk.fingerprint.model)
            || !media_ok
            || disk.fingerprint.unique_id.trim().is_empty()
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "USB target Disk {} ({}, media={:?}) failed conservative HDD/SSD verification; ambiguous or flash-like USB media is rejected in v1.0.",
                disk.fingerprint.disk_number, disk.fingerprint.model, disk.media_type
            )));
        }
    }
    Ok(())
}

fn parse_partition_style(raw: &str) -> PartitionStyle {
    match raw.trim().to_ascii_uppercase().as_str() {
        "GPT" => PartitionStyle::Gpt,
        "MBR" => PartitionStyle::Mbr,
        "RAW" => PartitionStyle::Uninitialized,
        _ => PartitionStyle::Unknown,
    }
}

fn parse_health(raw: &str) -> HealthStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "healthy" => HealthStatus::Healthy,
        "warning" => HealthStatus::Warning,
        "unhealthy" => HealthStatus::Unhealthy,
        _ => HealthStatus::Unknown,
    }
}

fn infer_role(p: &RawPartition, fs: FilesystemType) -> PartitionRole {
    let gpt = p
        .gpt_type
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if gpt.contains("c12a7328-f81f-11d2-ba4b-00a0c93ec93b") || p.is_system {
        PartitionRole::Efi
    } else if gpt.contains("e3c9e316-0b5c-4db8-817d-f92df00215ae") {
        PartitionRole::Msr
    } else if gpt.contains("de94bba4-06d1-4d40-a16a-bfd50179d6ac") {
        PartitionRole::Recovery
    } else if p.is_boot {
        PartitionRole::Os
    } else if fs == FilesystemType::Swap {
        PartitionRole::Swap
    } else {
        PartitionRole::Data
    }
}

/// Parses JSON emitted by `READ_ONLY_ENUM_SCRIPT` into strongly typed `DiskInfo` snapshots.
pub fn parse_cim_disks_json(json: &str) -> Result<Vec<DiskInfo>, PortableOsError> {
    let trimmed = json.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let raw_disks: Vec<RawDisk> = if trimmed.starts_with('[') {
        serde_json::from_str(trimmed)
    } else {
        serde_json::from_str::<RawDisk>(trimmed).map(|single| vec![single])
    }
    .map_err(|err| PortableOsError::ParseError(format!("invalid disk JSON: {err}")))?;

    Ok(raw_disks
        .into_iter()
        .map(|d| {
            let serial = d.serial.filter(|s| !s.is_empty());
            let bus_type = BusType::from_windows_str(&d.bus_type);
            let is_external = bus_type.is_external_bus();
            let media_type = parse_media_type(&d.physical_media_type, bus_type, d.spindle_speed);
            let is_removable = classify_is_removable(
                bus_type,
                &d.model,
                &d.unique_id,
                serial.as_deref(),
                d.capacity_bytes,
                &d.cim_media_type,
                &d.pnp_device_id,
                media_type,
            );
            let partitions = d
                .partitions
                .into_iter()
                .map(|p| {
                    let parsed_fs = parse_filesystem(&p.filesystem);
                    let role = infer_role(&p, parsed_fs);
                    let filesystem = if p.filesystem.trim().is_empty() {
                        match role {
                            PartitionRole::Msr => FilesystemType::Raw,
                            PartitionRole::Efi | PartitionRole::Recovery | PartitionRole::Os => {
                                FilesystemType::Unknown
                            }
                            _ => parsed_fs,
                        }
                    } else {
                        parsed_fs
                    };
                    let used_bytes = p
                        .size_remaining_bytes
                        .map(|rem| p.size_bytes.saturating_sub(rem))
                        .unwrap_or(0);
                    let label = if p.label.trim().is_empty() {
                        match role {
                            PartitionRole::Msr => "MSR".to_string(),
                            PartitionRole::Efi => "EFI".to_string(),
                            PartitionRole::Recovery => "Recovery".to_string(),
                            _ => format!("{role:?}"),
                        }
                    } else {
                        p.label
                    };
                    PartitionInfo {
                        id: format!("disk{}-part{}", d.disk_number, p.index),
                        index: Some(p.index),
                        label,
                        filesystem,
                        role,
                        offset_bytes: p.offset_bytes,
                        size_bytes: p.size_bytes,
                        used_bytes,
                        drive_letter: p.drive_letter,
                        partition_guid: p.partition_guid,
                        is_boot: p.is_boot,
                        is_system: p.is_system,
                    }
                })
                .collect();

            DiskInfo {
                fingerprint: DiskFingerprint {
                    disk_number: d.disk_number,
                    device_id: format!("\\\\.\\PHYSICALDRIVE{}", d.disk_number),
                    model: d.model,
                    serial,
                    capacity_bytes: d.capacity_bytes,
                    bus_type,
                    unique_id: d.unique_id,
                },
                media_type,
                health_status: parse_health(&d.health_status),
                temp_celsius: None,
                wear_percent: None,
                partition_style: parse_partition_style(&d.partition_style),
                is_system_disk: d.is_system,
                is_boot_disk: d.is_boot,
                is_external,
                is_removable,
                is_read_only: d.is_read_only,
                partitions,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_disk_object_and_infers_efi_role() {
        let json = r#"{
            "diskNumber": 0,
            "model": "NVMe Test",
            "serial": "ABC123",
            "uniqueId": "uid-nvme-0",
            "capacityBytes": 512000000000,
            "busType": "NVMe",
            "partitionStyle": "GPT",
            "healthStatus": "Healthy",
            "isSystem": true,
            "isBoot": true,
            "isReadOnly": false,
            "isOffline": false,
            "partitions": [
                {
                    "index": 1,
                    "offsetBytes": 1048576,
                    "sizeBytes": 272629760,
                    "driveLetter": null,
                    "partitionGuid": "{1111}",
                    "gptType": "{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}",
                    "isBoot": false,
                    "isSystem": true,
                    "label": "",
                    "filesystem": "FAT32",
                    "sizeRemainingBytes": 200000000
                }
            ]
        }"#;

        let disks = parse_cim_disks_json(json).expect("valid JSON");
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].fingerprint.bus_type, BusType::Nvme);
        assert_eq!(disks[0].partition_style, PartitionStyle::Gpt);
        assert!(disks[0].is_system_disk);
        assert_eq!(disks[0].partitions[0].role, PartitionRole::Efi);
        assert_eq!(disks[0].partitions[0].used_bytes, 72_629_760);
    }

    #[test]
    fn handles_powershell_single_partition_object_and_null() {
        let json = r#"[
            {
                "diskNumber": 0,
                "model": "GEONIX 4TB",
                "serial": "GX02XH2C",
                "uniqueId": "5000CC2A50CB514F",
                "capacityBytes": 4000787030016,
                "busType": "SATA",
                "partitionStyle": "GPT",
                "healthStatus": "Healthy",
                "isSystem": false,
                "isBoot": false,
                "isReadOnly": false,
                "isOffline": false,
                "partitions": {
                    "index": 1,
                    "offsetBytes": 1048576,
                    "sizeBytes": 4000783368192,
                    "driveLetter": "D:",
                    "partitionGuid": "{86dd5a18}",
                    "gptType": "{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}",
                    "isBoot": false,
                    "isSystem": false,
                    "label": "",
                    "filesystem": "NTFS",
                    "sizeRemainingBytes": 2142614208512
                }
            }
        ]"#;

        let disks = parse_cim_disks_json(json).expect("single partition object must parse");
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].partitions.len(), 1);
        assert_eq!(disks[0].partitions[0].drive_letter.as_deref(), Some("D:"));
    }

    #[test]
    fn handles_empty_object_partitions_from_cleaned_disk() {
        let json = r#"{
            "diskNumber": 6,
            "model": "USB DISK 2.0",
            "serial": "90005193D567A714",
            "uniqueId": "USBSTOR\\DISK6",
            "capacityBytes": 62914560000,
            "busType": "USB",
            "partitionStyle": "GPT",
            "healthStatus": "Healthy",
            "isSystem": false,
            "isBoot": false,
            "isReadOnly": false,
            "isOffline": false,
            "partitions": {}
        }"#;

        let disks = parse_cim_disks_json(json).expect("empty object partitions must parse");
        assert_eq!(disks.len(), 1);
        assert!(disks[0].partitions.is_empty());
        assert!(disks[0].is_removable);
    }

    #[test]
    fn rejects_fixed_reporting_usb_flash_and_accepts_verified_usbstor_and_uasp_ssd() {
        let gib_500 = 500_107_862_016u64;
        let gib_64 = 64u64 * 1024 * 1024 * 1024;
        // Flash stick using USBSTOR\ + flash model must be flagged removable even if fixed-reporting.
        assert!(classify_is_removable(
            BusType::Usb,
            "SanDisk Ultra Fit",
            "USBSTOR\\DISK&VEN_SANDISK&PROD_ULTRA_FIT\\123",
            Some("4C530001234"),
            gib_64,
            "Fixed hard disk media",
            "USBSTOR\\DISK&VEN_SANDISK&PROD_ULTRA_FIT\\123",
            MediaType::Ssd,
        ));
        // Generic USBSTOR\ device without a valid hardware serial must fail closed.
        assert!(classify_is_removable(
            BusType::Usb,
            "Generic Storage",
            "USBSTOR\\DISK&VEN_GENERIC&PROD_STORAGE\\000",
            Some("000000000000"),
            gib_500,
            "External hard disk media",
            "USBSTOR\\DISK&VEN_GENERIC&PROD_STORAGE\\000",
            MediaType::Ssd,
        ));
        // Small (64 GiB) USB drive with Unknown/Unspecified media must stay rejected.
        assert!(classify_is_removable(
            BusType::Usb,
            "Generic Storage Device",
            "SCSI\\DISK&VEN_GENERIC\\456",
            Some("SN456"),
            gib_64,
            "External hard disk media",
            "SCSI\\DISK&VEN_GENERIC\\456",
            MediaType::Unknown,
        ));
        // Real 256 GB USBSTOR external SSD enclosure (Generic External / GXG256VC29H609547)
        // reporting `External hard disk media` + `Unspecified` MediaType MUST pass.
        assert!(!classify_is_removable(
            BusType::Usb,
            "Generic External",
            r"USBSTOR\DISK&VEN_GENERIC&PROD_EXTERNAL&REV_1.14\475847323536564332394836&0:ABC",
            Some("GXG256VC29H609547"),
            256_060_513_792,
            "External hard disk media",
            r"USBSTOR\DISK&VEN_GENERIC&PROD_EXTERNAL&REV_1.14\475847323536564332394836&0",
            MediaType::Unknown,
        ));
        // Real external USB-UAS HDD whose bridge reports Unspecified MediaType (WDC WD5000LPCX) MUST pass.
        assert!(!classify_is_removable(
            BusType::Usb,
            "WDC WD50 00LPCX-21VHAT0",
            "3023567832183100",
            Some("235678C218CA"),
            gib_500,
            "External hard disk media",
            "SCSI\\DISK&VEN_WDC_WD50&PROD_00LPCX-21VHAT0\\6&136FCE66&1&000000",
            MediaType::Unknown,
        ));
        // Missing PNPDeviceID must fail closed to removable.
        assert!(classify_is_removable(
            BusType::Usb,
            "Portable SSD",
            "SCSI\\DISK&VEN_SAMSUNG\\789",
            Some("SN789"),
            gib_500,
            "External hard disk media",
            "",
            MediaType::Ssd,
        ));
        // Legitimate USBSTOR external SSD with real serial + fixed media + SSD passes.
        assert!(!classify_is_removable(
            BusType::Usb,
            "Samsung PSSD T7 Shield",
            "USBSTOR\\DISK&VEN_SAMSUNG&PROD_PSSD_T7_SHIELD\\S6P0NS0T12345",
            Some("S6P0NS0T12345"),
            gib_500,
            "External hard disk media",
            "USBSTOR\\DISK&VEN_SAMSUNG&PROD_PSSD_T7_SHIELD\\S6P0NS0T12345",
            MediaType::Ssd,
        ));
        // Legitimate USBSTOR external HDD (WD Elements) with real serial + HDD passes.
        assert!(!classify_is_removable(
            BusType::Usb,
            "WD Elements 2621",
            "USBSTOR\\DISK&VEN_WD&PROD_ELEMENTS_2621\\WX12A34B56",
            Some("WX12A34B56"),
            gib_500,
            "External hard disk media",
            "USBSTOR\\DISK&VEN_WD&PROD_ELEMENTS_2621\\WX12A34B56",
            MediaType::Hdd,
        ));
        // Genuine UASP external SSD enclosure passes all positive checks.
        assert!(!classify_is_removable(
            BusType::Usb,
            "Samsung T7 Shield",
            "6000000000000001",
            Some("S6P0NS0T12345"),
            gib_500,
            "External hard disk media",
            "SCSI\\DISK&VEN_SAMSUNG&PROD_PSSD_T7_SHIELD\\7&1234",
            MediaType::Ssd,
        ));
        // Internal NVMe is never removable.
        assert!(!classify_is_removable(
            BusType::Nvme,
            "CT500P3PSSD8",
            "eui.0001",
            Some("2345E67890"),
            gib_500,
            "Fixed hard disk media",
            "SCSI\\DISK&VEN_NVME\\4&1234",
            MediaType::Ssd,
        ));
    }
}
