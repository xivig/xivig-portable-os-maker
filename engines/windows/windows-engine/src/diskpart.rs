//! Deterministic, validated GPT partition script generator for `diskpart.exe`
//! (Topics 24, 25, 29, and Audit HIGH-01).

use portableos_errors::PortableOsError;
use portableos_models::{DeploymentPlan, DiskInfo, ExecutionStepKind, PartitionRole};
use windows_recovery::{WINRE_GPT_ATTRIBUTES_HEX, WINRE_GPT_TYPE_GUID};

const MIB: u64 = 1024 * 1024;

/// Physical partition-layout strategy separating removable flash media from external HDD/SSD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionMediaStrategy {
    /// Internal or external fixed HDD/SSD (USB SSD/NVMe enclosure, SATA, NVMe) -> standard EFI + MSR + WinRE.
    FixedGpt,
    /// Removable USB flash stick where Windows VDS rejects `create partition efi` / `msr` / `shrink`.
    RemovableFlashSafe,
}

impl PartitionMediaStrategy {
    pub fn from_disk(disk: &DiskInfo) -> Self {
        if disk.is_removable {
            Self::RemovableFlashSafe
        } else {
            Self::FixedGpt
        }
    }
}

/// Parses drive letters from `reg.exe query HKLM\SYSTEM\MountedDevices` output
/// (`\DosDevices\X:`), catching hidden/stale ESP mappings and virtual DVD letters.
pub fn parse_mounted_devices_letters(output: &str) -> Vec<char> {
    let mut letters = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(r"\DosDevices\") {
            let mut chars = rest.chars();
            if let (Some(ch), Some(':')) = (chars.next(), chars.next()) {
                let up = ch.to_ascii_uppercase();
                if up.is_ascii_uppercase() && !letters.contains(&up) {
                    letters.push(up);
                }
            }
        }
    }
    letters
}

/// Collects every currently occupied OR registry-reserved Windows drive letter by unioning:
/// 1. `storage.list_disks()` partition assignments
/// 2. Live DOS roots (`A:\`..`Z:\`)
/// 3. Read-only `HKLM\SYSTEM\MountedDevices` `\DosDevices\X:` entries (catches stale ESP `S:`
///    and unmounted virtual DVD reservations that `Get-Partition` / `Get-Volume` miss!)
pub fn collect_used_drive_letters<S: portableos_storage::StorageProvider>(
    storage: &S,
) -> Vec<char> {
    let mut used = Vec::new();
    let mut push_unique = |ch: char| {
        let up = ch.to_ascii_uppercase();
        if up.is_ascii_uppercase() && !used.contains(&up) {
            used.push(up);
        }
    };

    for disk in storage.list_disks().unwrap_or_default() {
        for part in disk.partitions {
            if let Some(ch) = part
                .drive_letter
                .as_deref()
                .and_then(|s| s.trim().chars().next())
            {
                push_unique(ch);
            }
        }
    }

    #[cfg(windows)]
    {
        for ch in 'A'..='Z' {
            if std::path::Path::new(&format!(r"{ch}:\")).exists() {
                push_unique(ch);
            }
        }
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let reg_exe = std::path::PathBuf::from(system_root)
            .join("System32")
            .join("reg.exe");
        if let Ok(output) = std::process::Command::new(reg_exe)
            .args(["query", r"HKLM\SYSTEM\MountedDevices"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            for ch in parse_mounted_devices_letters(&text) {
                push_unique(ch);
            }
        }
    }

    used
}

/// Allocates `count` collision-free temporary Windows drive letters (preferring `S`, `W`, `R`,
/// falling back across `Z..=D`, and NEVER selecting `A`, `B`, or `C`).
pub fn allocate_free_drive_letters(
    used_letters: &[char],
    count: usize,
) -> Result<Vec<char>, PortableOsError> {
    let preferred: &[char] = &[
        'S', 'W', 'R', 'T', 'U', 'V', 'X', 'Y', 'Z', 'Q', 'P', 'O', 'N', 'M', 'L', 'K', 'J', 'I',
        'H', 'G', 'F', 'E', 'D',
    ];
    let used_upper: Vec<char> = used_letters
        .iter()
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let mut picked = Vec::with_capacity(count);
    for &ch in preferred {
        if !used_upper.contains(&ch) && !picked.contains(&ch) {
            picked.push(ch);
            if picked.len() == count {
                return Ok(picked);
            }
        }
    }
    Err(PortableOsError::SafetyViolation(
        "No free drive letters available for temporary deployment volumes".to_string(),
    ))
}

/// Generates a strict GPT/UEFI DiskPart script using collision-free temporary drive letters
/// allocated via `allocate_free_drive_letters` (never colliding with `used_letters` or `A/B/C`).
/// Returns `(script, [esp_letter, os_letter, winre_letter])`.
pub fn generate_gpt_diskpart_script_with_strategy_and_letters(
    plan: &DeploymentPlan,
    strategy: PartitionMediaStrategy,
    used_letters: &[char],
) -> Result<(String, [char; 3]), PortableOsError> {
    if !plan.compatibility.compatible {
        return Err(PortableOsError::SafetyViolation(
            "Cannot generate DiskPart script for an incompatible deployment plan".to_string(),
        ));
    }

    let picked = allocate_free_drive_letters(used_letters, 3)?;
    let [esp_letter, os_letter, winre_letter] = [picked[0], picked[1], picked[2]];

    let disk_num = plan.target_fingerprint.disk_number;
    let total_mb = (plan.target_fingerprint.capacity_bytes / MIB).max(4096);
    let efi_mb = plan
        .after_partitions
        .iter()
        .find(|p| p.role == PartitionRole::Efi)
        .map(|p| (p.size_bytes / MIB).max(100))
        .unwrap_or(100);
    let msr_mb = plan
        .after_partitions
        .iter()
        .find(|p| p.role == PartitionRole::Msr)
        .map(|p| (p.size_bytes / MIB).max(16))
        .unwrap_or(16);
    let recovery_mb = plan
        .after_partitions
        .iter()
        .find(|p| p.role == PartitionRole::Recovery)
        .map(|p| (p.size_bytes / MIB).max(512))
        .unwrap_or(1024);

    let is_removable_flash = strategy == PartitionMediaStrategy::RemovableFlashSafe;
    // On fixed HDD/SSD targets, DiskPart `clean` wipes the GPT table back to uninitialized/MBR,
    // so `convert gpt` MUST always run before `create partition efi` / `create partition msr`.
    let needs_gpt_convert = !is_removable_flash
        || plan
            .steps
            .iter()
            .any(|s| s.kind == ExecutionStepKind::ConvertPartitionTable);

    let mut lines = vec![
        format!(
            "REM Xivig PortableOS Generated GPT Script (plan: {}, mode: {})",
            plan.plan_id,
            if is_removable_flash {
                "removable-flash-safe"
            } else {
                "fixed-gpt"
            }
        ),
        format!(
            "REM Verified Target: {} | serial={} | unique_id={}",
            plan.target_fingerprint.model,
            plan.target_fingerprint.serial.as_deref().unwrap_or("N/A"),
            plan.target_fingerprint.unique_id
        ),
        format!("select disk {disk_num}"),
        "clean".to_string(),
    ];

    if needs_gpt_convert {
        lines.push("convert gpt".to_string());
    }

    if is_removable_flash {
        let os_mb = total_mb.saturating_sub(efi_mb + recovery_mb + 64);
        lines.extend([
            format!("create partition primary size={efi_mb}"),
            "format quick fs=fat32 label=EFI".to_string(),
            format!("assign letter={esp_letter}"),
            format!("create partition primary size={os_mb}"),
            "format quick fs=ntfs label=Windows".to_string(),
            format!("assign letter={os_letter}"),
            "create partition primary".to_string(),
            "format quick fs=ntfs label=Recovery".to_string(),
            format!("assign letter={winre_letter}"),
        ]);
    } else {
        // NOTE: `convert gpt` on Windows 10/11 automatically creates Partition 1 (16 MiB MSR /
        // Reserved) on disks >= 16 GiB, so we must NOT issue an extra `create partition msr`
        // (which would create a duplicate second 16 MiB Reserved partition).
        let _ = msr_mb;
        lines.extend([
            format!("create partition efi size={efi_mb}"),
            "format quick fs=fat32 label=EFI".to_string(),
            format!("assign letter={esp_letter}"),
            "create partition primary".to_string(),
            format!("shrink minimum={recovery_mb}"),
            "format quick fs=ntfs label=Windows".to_string(),
            format!("assign letter={os_letter}"),
            "create partition primary".to_string(),
            "format quick fs=ntfs label=Recovery".to_string(),
            format!("assign letter={winre_letter}"),
            format!("set id={WINRE_GPT_TYPE_GUID} override"),
            format!("gpt attributes={WINRE_GPT_ATTRIBUTES_HEX}"),
        ]);
    }

    lines.push("exit".to_string());
    Ok((
        lines.join("\r\n") + "\r\n",
        [esp_letter, os_letter, winre_letter],
    ))
}

/// Generates a strict GPT/UEFI DiskPart script for a validated target plan using explicit media strategy.
pub fn generate_gpt_diskpart_script_with_strategy(
    plan: &DeploymentPlan,
    strategy: PartitionMediaStrategy,
) -> Result<String, PortableOsError> {
    generate_gpt_diskpart_script_with_strategy_and_letters(plan, strategy, &[])
        .map(|(script, _)| script)
}

/// Convenience helper deriving media strategy directly from live `DiskInfo.is_removable` and
/// allocating collision-free drive letters against `used_letters`.
pub fn generate_gpt_diskpart_script_for_disk_with_letters(
    plan: &DeploymentPlan,
    disk: &DiskInfo,
    used_letters: &[char],
) -> Result<(String, [char; 3]), PortableOsError> {
    generate_gpt_diskpart_script_with_strategy_and_letters(
        plan,
        PartitionMediaStrategy::from_disk(disk),
        used_letters,
    )
}

/// Convenience helper deriving media strategy directly from live `DiskInfo.is_removable`.
pub fn generate_gpt_diskpart_script_for_disk(
    plan: &DeploymentPlan,
    disk: &DiskInfo,
) -> Result<String, PortableOsError> {
    generate_gpt_diskpart_script_with_strategy(plan, PartitionMediaStrategy::from_disk(disk))
}

/// Legacy wrapper kept for plan previews when only `DeploymentPlan` is available.
/// Uses `FixedGpt` unless the caller supplies explicit `DiskInfo` via `generate_gpt_diskpart_script_for_disk`.
pub fn generate_gpt_diskpart_script(plan: &DeploymentPlan) -> Result<String, PortableOsError> {
    generate_gpt_diskpart_script_with_strategy(plan, PartitionMediaStrategy::FixedGpt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use portableos_models::{
        BusType, CheckSeverity, CompatibilityCheck, CompatibilityReport, DiskFingerprint,
        FilesystemType, HealthStatus, InstallMethod, MediaType, PartitionInfo, PartitionStyle,
    };

    fn make_plan(disk_num: u32, bus_type: BusType, external: bool) -> DeploymentPlan {
        DeploymentPlan {
            plan_id: format!("plan-d{disk_num}-win11"),
            profile_id: "windows-uefi-gpt".to_string(),
            image_id: "img-win11".to_string(),
            edition_index: 6,
            edition_name: "Windows 11 Pro".to_string(),
            install_method: InstallMethod::SingleBoot,
            target_fingerprint: DiskFingerprint {
                disk_number: disk_num,
                device_id: format!(r"\\.\PHYSICALDRIVE{disk_num}"),
                model: "Test Disk".to_string(),
                serial: Some("12345".to_string()),
                capacity_bytes: 62_914_560_000,
                bus_type,
                unique_id: format!("uid-{disk_num}"),
            },
            compatibility: CompatibilityReport {
                compatible: true,
                checks: vec![CompatibilityCheck {
                    code: "ok".to_string(),
                    severity: CheckSeverity::Pass,
                    message: "ok".to_string(),
                }],
            },
            before_partitions: vec![],
            after_partitions: vec![PartitionInfo {
                id: "efi".to_string(),
                index: Some(1),
                label: "EFI".to_string(),
                filesystem: FilesystemType::Fat32,
                role: PartitionRole::Efi,
                offset_bytes: MIB,
                size_bytes: 100 * MIB,
                used_bytes: 0,
                drive_letter: None,
                partition_guid: None,
                is_boot: false,
                is_system: true,
            }],
            steps: vec![],
            destructive_summary: vec![],
            requires_external_caveat_ack: external,
            dry_run_only: false,
        }
    }

    fn make_disk(external: bool, removable: bool) -> DiskInfo {
        DiskInfo {
            fingerprint: make_plan(6, BusType::Usb, external).target_fingerprint,
            media_type: if removable {
                MediaType::Unknown
            } else {
                MediaType::Ssd
            },
            health_status: HealthStatus::Healthy,
            temp_celsius: None,
            wear_percent: None,
            partition_style: PartitionStyle::Gpt,
            is_system_disk: false,
            is_boot_disk: false,
            is_external: external,
            is_removable: removable,
            is_read_only: false,
            partitions: vec![],
        }
    }

    #[test]
    fn removable_flash_uses_vds_safe_primary_layout() {
        let plan = make_plan(6, BusType::Usb, true);
        let flash = make_disk(true, true);
        let script = generate_gpt_diskpart_script_for_disk(&plan, &flash).expect("script");
        assert!(script.contains("removable-flash-safe"));
        assert!(!script.contains("create partition efi"));
        assert!(!script.contains("create partition msr"));
        assert!(script.contains("create partition primary size=100"));
    }

    #[test]
    fn external_usb_ssd_keeps_standard_efi_and_msr_gpt_layout() {
        let plan = make_plan(6, BusType::Usb, true);
        let ext_ssd = make_disk(true, false);
        let script = generate_gpt_diskpart_script_for_disk(&plan, &ext_ssd).expect("script");
        assert!(script.contains("fixed-gpt"));
        assert!(script.contains("convert gpt"));
        assert!(script.contains("create partition efi size=100"));
        assert!(
            !script.contains("create partition msr"),
            "convert gpt auto-creates the 16 MiB MSR on Windows 10/11; do not duplicate it"
        );
        assert!(script.contains("label=Recovery"));
        assert!(script.contains("set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override"));
    }

    #[test]
    fn fixed_gpt_always_converts_to_gpt_after_clean() {
        let plan = make_plan(6, BusType::Sata, false);
        let script = generate_gpt_diskpart_script(&plan).expect("script");
        assert!(script.contains("clean\r\nconvert gpt\r\ncreate partition efi"));
    }

    #[test]
    fn classifies_all_seven_physical_storage_profiles() {
        let cases = [
            (
                "USB HDD",
                BusType::Usb,
                MediaType::Hdd,
                true,
                false,
                PartitionMediaStrategy::FixedGpt,
            ),
            (
                "USB SATA SSD",
                BusType::Usb,
                MediaType::Ssd,
                true,
                false,
                PartitionMediaStrategy::FixedGpt,
            ),
            (
                "USB NVMe SSD",
                BusType::Usb,
                MediaType::Ssd,
                true,
                false,
                PartitionMediaStrategy::FixedGpt,
            ),
            (
                "Internal SATA SSD",
                BusType::Sata,
                MediaType::Ssd,
                false,
                false,
                PartitionMediaStrategy::FixedGpt,
            ),
            (
                "Internal NVMe SSD",
                BusType::Nvme,
                MediaType::Ssd,
                false,
                false,
                PartitionMediaStrategy::FixedGpt,
            ),
            (
                "USB Flash Drive",
                BusType::Usb,
                MediaType::Unknown,
                true,
                true,
                PartitionMediaStrategy::RemovableFlashSafe,
            ),
            (
                "Card Reader",
                BusType::Usb,
                MediaType::Unknown,
                true,
                true,
                PartitionMediaStrategy::RemovableFlashSafe,
            ),
        ];

        for (label, bus, media, external, removable, expected) in cases {
            let mut d = make_disk(external, removable);
            d.fingerprint.bus_type = bus;
            d.media_type = media;
            assert_eq!(
                PartitionMediaStrategy::from_disk(&d),
                expected,
                "misclassified {label}"
            );
        }
    }

    #[test]
    fn allocates_collision_free_drive_letters_never_using_abc() {
        let letters = allocate_free_drive_letters(&['C', 'S', 'W'], 3).expect("allocates");
        assert_eq!(letters, vec!['R', 'T', 'U']);
        assert!(!letters.contains(&'C'));
        assert!(!letters.contains(&'S'));
        assert!(!letters.contains(&'W'));
    }

    #[test]
    fn parses_dosdevices_letters_from_reg_output() {
        let sample = r"
HKEY_LOCAL_MACHINE\SYSTEM\MountedDevices
    \DosDevices\C:    REG_BINARY    444D494F
    \DosDevices\S:    REG_BINARY    444D494F
    \DosDevices\k:    REG_BINARY    5C003F00
    ??\Volume{abc}    REG_BINARY    11223344
";
        let letters = parse_mounted_devices_letters(sample);
        assert_eq!(letters, vec!['C', 'S', 'K']);
    }

    #[test]
    fn script_generator_avoids_occupied_drive_letters() {
        let plan = make_plan(6, BusType::Usb, true);
        let ext_ssd = make_disk(true, false);
        let (script, assigned) =
            generate_gpt_diskpart_script_for_disk_with_letters(&plan, &ext_ssd, &['C', 'S', 'W'])
                .expect("script");
        assert_eq!(assigned, ['R', 'T', 'U']);
        assert!(script.contains("assign letter=R"));
        assert!(script.contains("assign letter=T"));
        assert!(script.contains("assign letter=U"));
        assert!(!script.contains("assign letter=S"));
        assert!(!script.contains("assign letter=W"));
    }
}
