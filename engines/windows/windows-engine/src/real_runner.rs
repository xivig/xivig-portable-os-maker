//! Real Windows privileged command runner executing ONLY allowlisted binaries
//! (`diskpart.exe`, `dism.exe`, `bcdboot.exe`, `reagentc.exe`, `robocopy.exe`).
//!
//! Safety Rules 7 & 8: Every binary is validated through `portableos-win-privilege`,
//! arguments are passed as explicit `Vec<String>` (never shell-interpolated), and
//! robocopy exit codes 0..=7 are treated as success per Microsoft documentation.

use dism_adapter::parse_dism_progress_percent;
use portableos_core::{constant_time_eq, csprng_hex, sha256_bytes};
use portableos_errors::PortableOsError;
use portableos_executor::{CommandRunner, PlannedCommand};
use portableos_models::{DeploymentPlan, ExecutionStepKind, PartitionRole};
use portableos_security::{ensure_admin_only_dir, write_exclusive_file};
use portableos_win_privilege::{validate_privileged_invocation, AllowedBinary};
use std::fs;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

fn is_safe_diskpart_letter(ch: char) -> bool {
    let up = ch.to_ascii_uppercase();
    up.is_ascii_uppercase() && up != 'A' && up != 'B' && up != 'C'
}

fn is_safe_diskpart_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 32
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_allowlisted_diskpart_line(raw: &str) -> bool {
    let line = raw.trim();
    if line.starts_with("REM ") || line == "REM" {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "clean" | "convert gpt" | "convert mbr" | "delete partition override" | "extend" | "exit"
    ) {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("select disk ") {
        return rest.parse::<u32>().is_ok();
    }
    if let Some(rest) = lower.strip_prefix("select partition ") {
        return rest.parse::<u32>().is_ok();
    }
    if let Some(rest) = lower.strip_prefix("create partition ") {
        let mut parts = rest.split_whitespace();
        let Some(kind) = parts.next() else {
            return false;
        };
        if !matches!(kind, "primary" | "efi" | "msr") {
            return false;
        }
        return match (parts.next(), parts.next()) {
            (None, None) => true,
            (Some(sz), None) => sz
                .strip_prefix("size=")
                .is_some_and(|n| n.parse::<u64>().is_ok_and(|v| v >= 16)),
            _ => false,
        };
    }
    if let Some(rest) = lower.strip_prefix("format ") {
        let mut parts = rest.split_whitespace().peekable();
        if parts.peek() == Some(&"quick") {
            parts.next();
        }
        let Some(fs_tok) = parts.next() else {
            return false;
        };
        if !matches!(fs_tok, "fs=fat32" | "fs=ntfs" | "fs=exfat" | "fs=refs") {
            return false;
        }
        return match (parts.next(), parts.next()) {
            (None, None) => true,
            (Some(lbl_tok), None) => lbl_tok
                .strip_prefix("label=")
                .is_some_and(is_safe_diskpart_label),
            _ => false,
        };
    }
    if let Some(rest) = lower.strip_prefix("assign letter=") {
        return rest.len() == 1 && rest.chars().next().is_some_and(is_safe_diskpart_letter);
    }
    if let Some(rest) = lower.strip_prefix("remove letter=") {
        return rest.len() == 1 && rest.chars().next().is_some_and(is_safe_diskpart_letter);
    }
    if let Some(rest) = lower.strip_prefix("shrink minimum=") {
        return rest.parse::<u64>().is_ok_and(|v| v >= 16);
    }
    if let Some(rest) = lower.strip_prefix("shrink desired=") {
        return rest.parse::<u64>().is_ok_and(|v| v >= 16);
    }
    if let Some(rest) = lower.strip_prefix("set id=") {
        let mut parts = rest.split_whitespace();
        let Some(guid) = parts.next() else {
            return false;
        };
        let valid_guid = !guid.is_empty()
            && guid.len() <= 38
            && guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        return valid_guid
            && matches!(parts.next(), None | Some("override"))
            && parts.next().is_none();
    }
    if let Some(rest) = lower.strip_prefix("gpt attributes=0x") {
        return !rest.is_empty() && rest.len() <= 16 && rest.chars().all(|c| c.is_ascii_hexdigit());
    }
    false
}

/// Validates a generated DiskPart script before staging/executing it (CRITICAL-04, HIGH-02, HIGH-08).
/// Enforces BOTH a strict line-by-line command allowlist AND semantic command ordering:
/// - Exactly ONE `select disk <N>` statement (prevents switching to another disk mid-script).
/// - No destructive/mutating directive may appear before `select disk <N>`.
/// - `format`/`assign`/`remove`/`shrink`/`extend`/`delete`/`set id`/`gpt attributes` require
///   an active partition (`create partition` or `select partition`).
/// - `clean` may not appear after `create partition` or `format`.
pub fn validate_diskpart_script(
    script: &str,
    expected_disk: Option<u32>,
) -> Result<(), PortableOsError> {
    let normalized = script.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() || !lines[0].starts_with("REM ") {
        return Err(PortableOsError::SafetyViolation(
            "DiskPart script must begin with a validated `REM ` header".to_string(),
        ));
    }
    if lines.iter().any(|l| l.trim_start().starts_with('#')) {
        return Err(PortableOsError::SafetyViolation(
            "DiskPart script contains invalid `#` comment syntax".to_string(),
        ));
    }
    if lines.last().copied() != Some("exit") {
        return Err(PortableOsError::SafetyViolation(
            "DiskPart script must terminate with `exit`".to_string(),
        ));
    }

    let mut select_disk_count = 0usize;
    let mut selected_disk: Option<u32> = None;
    let mut has_active_partition = false;
    let mut created_or_formatted = false;

    for raw in &lines {
        if !is_allowlisted_diskpart_line(raw) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Disallowed DiskPart command rejected by allowlist: `{}`",
                raw.trim()
            )));
        }
        let lower = raw.trim().to_ascii_lowercase();
        if lower.starts_with("rem ") || lower == "rem" || lower == "exit" {
            continue;
        }
        if let Some(rest) = lower.strip_prefix("select disk ") {
            select_disk_count += 1;
            if select_disk_count > 1 {
                return Err(PortableOsError::SafetyViolation(
                    "DiskPart script contains multiple `select disk` statements (reselection forbidden)"
                        .to_string(),
                ));
            }
            selected_disk = rest.parse::<u32>().ok();
            continue;
        }
        if selected_disk.is_none() {
            return Err(PortableOsError::SafetyViolation(format!(
                "DiskPart directive `{}` appears before `select disk`",
                raw.trim()
            )));
        }
        if lower == "clean" {
            if created_or_formatted {
                return Err(PortableOsError::SafetyViolation(
                    "DiskPart `clean` cannot appear after partition creation or formatting"
                        .to_string(),
                ));
            }
            has_active_partition = false;
        } else if lower.starts_with("create partition ") {
            has_active_partition = true;
            created_or_formatted = true;
        } else if lower.starts_with("select partition ") {
            has_active_partition = true;
        } else if (lower.starts_with("format ")
            || lower.starts_with("assign letter=")
            || lower.starts_with("remove letter=")
            || lower.starts_with("shrink ")
            || lower == "extend"
            || lower == "delete partition override"
            || lower.starts_with("set id=")
            || lower.starts_with("gpt attributes=0x"))
            && !has_active_partition
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "DiskPart directive `{}` requires an active partition first",
                raw.trim()
            )));
        }
        if lower.starts_with("format ") {
            created_or_formatted = true;
        }
    }

    if select_disk_count != 1 {
        return Err(PortableOsError::SafetyViolation(
            "DiskPart script must contain exactly one `select disk` statement".to_string(),
        ));
    }
    if let Some(expected) = expected_disk {
        if selected_disk != Some(expected) {
            return Err(PortableOsError::DiskIdentityMismatch(format!(
                "DiskPart script does not match approved `select disk {expected}`"
            )));
        }
    }
    Ok(())
}

/// Stricter deployment-specific DiskPart policy verifying the script matches an approved
/// conventional Windows deployment layout (`HIGH-03` & `HIGH-06`):
/// - Rejects `convert mbr`, `delete partition override`, `remove letter=`, `shrink desired=`, `extend`.
/// - Enforces EXACT ordered layout for fixed GPT:
///   EFI (`size>=100`) -> FAT32 -> assign L1 -> MSR (`size>=16`) -> OS primary -> shrink (`>=512`) ->
///   NTFS -> assign L2 -> Recovery primary -> NTFS -> assign L3 -> WinRE GUID -> WinRE attrs.
/// - Enforces 3 distinct safe drive letters (never `A/B/C`).
pub fn validate_windows_deploy_diskpart_script(
    script: &str,
    expected_disk: u32,
    is_removable_flash: bool,
) -> Result<(), PortableOsError> {
    validate_diskpart_script(script, Some(expected_disk))?;
    let normalized = script.replace("\r\n", "\n");

    let mut clean_count = 0usize;
    let mut create_count = 0usize;
    let mut efi_count = 0usize;
    let mut msr_count = 0usize;
    let mut formats = Vec::new();
    let mut created_seq = Vec::new();
    let mut assigned_letters = Vec::new();
    let mut has_winre_guid = false;
    let mut has_winre_attrs = false;
    let mut has_valid_shrink = false;

    for raw in normalized.lines() {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() || lower.starts_with("rem ") || lower == "rem" || lower == "exit" {
            continue;
        }
        if lower == "convert mbr"
            || lower == "delete partition override"
            || lower.starts_with("remove letter=")
            || lower.starts_with("shrink desired=")
            || lower == "extend"
            || lower.starts_with("select partition ")
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "Disallowed directive for Windows deployment layout: `{}`",
                raw.trim()
            )));
        }
        if lower == "clean" {
            clean_count += 1;
        } else if let Some(rest) = lower.strip_prefix("create partition ") {
            create_count += 1;
            if let Some(sz_rest) = rest.strip_prefix("efi size=") {
                let sz = sz_rest.trim().parse::<u64>().unwrap_or(0);
                if sz < 100 {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "EFI partition size must be >= 100 MiB (got {sz} MiB)"
                    )));
                }
                efi_count += 1;
                created_seq.push("efi");
            } else if let Some(sz_rest) = rest.strip_prefix("msr size=") {
                let sz = sz_rest.trim().parse::<u64>().unwrap_or(0);
                if sz < 16 {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "MSR partition size must be >= 16 MiB (got {sz} MiB)"
                    )));
                }
                msr_count += 1;
                created_seq.push("msr");
            } else if rest.starts_with("primary") {
                created_seq.push("primary");
            }
        } else if let Some(rest) = lower.strip_prefix("shrink minimum=") {
            let sz = rest.trim().parse::<u64>().unwrap_or(0);
            if sz < 512 {
                return Err(PortableOsError::SafetyViolation(format!(
                    "Recovery shrink minimum must be >= 512 MiB (got {sz} MiB)"
                )));
            }
            has_valid_shrink = true;
        } else if let Some(ch_str) = lower.strip_prefix("assign letter=") {
            if let Some(ch) = ch_str.chars().next() {
                if assigned_letters.contains(&ch) {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Duplicate drive letter assignment `{ch}:` in DiskPart script"
                    )));
                }
                assigned_letters.push(ch);
            }
        } else if lower.starts_with("format ") {
            if lower.contains("fs=fat32") {
                formats.push("fat32");
            } else if lower.contains("fs=ntfs") {
                formats.push("ntfs");
            } else {
                formats.push("other");
            }
        } else if lower == "set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac"
            || lower == "set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override"
        {
            has_winre_guid = true;
        } else if lower == "gpt attributes=0x8000000000000001" {
            has_winre_attrs = true;
        }
    }

    if !is_removable_flash {
        // Exact step-by-step sequence check binding each format/letter/size to its partition.
        let ops: Vec<String> = normalized
            .lines()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty() && !l.starts_with("rem ") && l != "rem")
            .collect();
        let mut i = 0usize;
        let expect_prefix =
            |ops: &[String], idx: &mut usize, prefix: &str| -> Result<String, PortableOsError> {
                let line = ops.get(*idx).ok_or_else(|| {
                    PortableOsError::SafetyViolation(format!(
                        "Unexpected end of DiskPart script; expected `{prefix}`"
                    ))
                })?;
                if !line.starts_with(prefix) {
                    return Err(PortableOsError::SafetyViolation(format!(
                    "DiskPart sequence mismatch at step {}: expected `{prefix}`, found `{line}`",
                    *idx + 1
                )));
                }
                *idx += 1;
                Ok(line.clone())
            };
        expect_prefix(&ops, &mut i, &format!("select disk {expected_disk}"))?;
        expect_prefix(&ops, &mut i, "clean")?;
        if ops.get(i).map(String::as_str) == Some("convert gpt") {
            i += 1;
        }
        expect_prefix(&ops, &mut i, "create partition efi size=")?;
        expect_prefix(&ops, &mut i, "format quick fs=fat32")?;
        expect_prefix(&ops, &mut i, "assign letter=")?;
        let os_line = expect_prefix(&ops, &mut i, "create partition primary")?;
        if os_line != "create partition primary" {
            return Err(PortableOsError::SafetyViolation(format!(
                "Fixed GPT OS partition must use remaining space before shrink (got `{os_line}`)"
            )));
        }
        expect_prefix(&ops, &mut i, "shrink minimum=")?;
        expect_prefix(&ops, &mut i, "format quick fs=ntfs")?;
        expect_prefix(&ops, &mut i, "assign letter=")?;
        let rec_line = expect_prefix(&ops, &mut i, "create partition primary")?;
        if rec_line != "create partition primary" {
            return Err(PortableOsError::SafetyViolation(format!(
                "Fixed GPT Recovery partition must consume shrunk tail (got `{rec_line}`)"
            )));
        }
        expect_prefix(&ops, &mut i, "format quick fs=ntfs")?;
        expect_prefix(&ops, &mut i, "assign letter=")?;
        let set_id_line =
            expect_prefix(&ops, &mut i, "set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac")?;
        if set_id_line != "set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac"
            && set_id_line != "set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override"
        {
            return Err(PortableOsError::SafetyViolation(format!(
                "Invalid WinRE set id directive: `{set_id_line}`"
            )));
        }
        expect_prefix(&ops, &mut i, "gpt attributes=0x8000000000000001")?;
        expect_prefix(&ops, &mut i, "exit")?;
        if i != ops.len() {
            return Err(PortableOsError::SafetyViolation(
                "Unexpected trailing directives after `exit` in Windows deploy DiskPart script"
                    .to_string(),
            ));
        }
    }

    if clean_count != 1 {
        return Err(PortableOsError::SafetyViolation(format!(
            "Windows deploy DiskPart script must contain exactly 1 `clean` (found {clean_count})"
        )));
    }
    if formats != vec!["fat32", "ntfs", "ntfs"] {
        return Err(PortableOsError::SafetyViolation(format!(
            "Windows deploy formats must be [fat32, ntfs, ntfs], found {formats:?}"
        )));
    }
    if assigned_letters.len() != 3 {
        return Err(PortableOsError::SafetyViolation(format!(
            "Windows deploy DiskPart script must assign exactly 3 distinct drive letters (found {})",
            assigned_letters.len()
        )));
    }
    if is_removable_flash {
        if create_count != 3
            || efi_count != 0
            || msr_count != 0
            || created_seq != vec!["primary", "primary", "primary"]
        {
            return Err(PortableOsError::SafetyViolation(
                "Removable flash layout must create exactly 3 primary partitions".to_string(),
            ));
        }
    } else if create_count != 3
        || efi_count != 1
        || msr_count != 0
        || created_seq != vec!["efi", "primary", "primary"]
        || !has_valid_shrink
        || !has_winre_guid
        || !has_winre_attrs
    {
        return Err(PortableOsError::SafetyViolation(
            "Fixed GPT Windows layout must strictly order convert gpt (auto-MSR) -> EFI (>=100 MiB) -> OS primary (shrink >=512 MiB) -> Recovery primary with WinRE GUID/attributes"
                .to_string(),
        ));
    }
    Ok(())
}

/// Filesystem type allowed in a typed Windows deployment DiskPart script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskPartFs {
    Fat32,
    Ntfs,
    ExFat,
    Refs,
}

/// Typed, parsed representation of a single Windows deployment DiskPart directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskPartOperation {
    SelectDisk {
        disk_number: u32,
    },
    Clean,
    ConvertGpt,
    CreateEfi {
        size_mib: u64,
    },
    CreateMsr {
        size_mib: u64,
    },
    CreatePrimary {
        size_mib: Option<u64>,
    },
    Shrink {
        minimum_mib: u64,
    },
    Format {
        filesystem: DiskPartFs,
        quick: bool,
        label: Option<String>,
    },
    AssignLetter {
        letter: char,
    },
    SetRecoveryGuid,
    SetRecoveryAttributes,
    Exit,
}

fn parse_single_diskpart_op(raw: &str) -> Result<DiskPartOperation, PortableOsError> {
    let lower = raw.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    match tokens.as_slice() {
        ["select", "disk", num] => {
            let disk_number = num.parse::<u32>().map_err(|_| {
                PortableOsError::SafetyViolation(format!("Invalid disk number in `{}`", raw.trim()))
            })?;
            Ok(DiskPartOperation::SelectDisk { disk_number })
        }
        ["clean"] => Ok(DiskPartOperation::Clean),
        ["convert", "gpt"] => Ok(DiskPartOperation::ConvertGpt),
        ["create", "partition", "efi", sz] => {
            let size_mib = sz
                .strip_prefix("size=")
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| {
                    PortableOsError::SafetyViolation(format!(
                        "Invalid EFI partition directive `{}`",
                        raw.trim()
                    ))
                })?;
            Ok(DiskPartOperation::CreateEfi { size_mib })
        }
        ["create", "partition", "msr", sz] => {
            let size_mib = sz
                .strip_prefix("size=")
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| {
                    PortableOsError::SafetyViolation(format!(
                        "Invalid MSR partition directive `{}`",
                        raw.trim()
                    ))
                })?;
            Ok(DiskPartOperation::CreateMsr { size_mib })
        }
        ["create", "partition", "primary"] => {
            Ok(DiskPartOperation::CreatePrimary { size_mib: None })
        }
        ["create", "partition", "primary", sz] => {
            let size_mib = sz
                .strip_prefix("size=")
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| {
                    PortableOsError::SafetyViolation(format!(
                        "Invalid primary partition size in `{}`",
                        raw.trim()
                    ))
                })?;
            Ok(DiskPartOperation::CreatePrimary {
                size_mib: Some(size_mib),
            })
        }
        ["shrink", min_tok] => {
            let minimum_mib = min_tok
                .strip_prefix("minimum=")
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| {
                    PortableOsError::SafetyViolation(format!(
                        "Invalid shrink directive `{}`",
                        raw.trim()
                    ))
                })?;
            Ok(DiskPartOperation::Shrink { minimum_mib })
        }
        ["format", rest @ ..] => {
            let mut idx = 0usize;
            let quick = if rest.get(idx) == Some(&"quick") {
                idx += 1;
                true
            } else {
                false
            };
            let fs_tok = rest.get(idx).copied().ok_or_else(|| {
                PortableOsError::SafetyViolation(format!("Missing filesystem in `{}`", raw.trim()))
            })?;
            idx += 1;
            let filesystem = match fs_tok {
                "fs=fat32" => DiskPartFs::Fat32,
                "fs=ntfs" => DiskPartFs::Ntfs,
                "fs=exfat" => DiskPartFs::ExFat,
                "fs=refs" => DiskPartFs::Refs,
                _ => {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Unsupported filesystem in `{}`",
                        raw.trim()
                    )));
                }
            };
            let label = match rest.get(idx).copied() {
                None => None,
                Some(tok) if rest.len() == idx + 1 => {
                    let lbl = tok.strip_prefix("label=").ok_or_else(|| {
                        PortableOsError::SafetyViolation(format!(
                            "Unexpected format option in `{}`",
                            raw.trim()
                        ))
                    })?;
                    if !is_safe_diskpart_label(lbl) {
                        return Err(PortableOsError::SafetyViolation(format!(
                            "Unsafe volume label in `{}`",
                            raw.trim()
                        )));
                    }
                    Some(lbl.to_string())
                }
                _ => {
                    return Err(PortableOsError::SafetyViolation(format!(
                        "Unexpected extra tokens in `{}`",
                        raw.trim()
                    )));
                }
            };
            Ok(DiskPartOperation::Format {
                filesystem,
                quick,
                label,
            })
        }
        ["assign", tok] => {
            let ch = tok
                .strip_prefix("letter=")
                .filter(|s| s.len() == 1)
                .and_then(|s| s.chars().next())
                .filter(|c| is_safe_diskpart_letter(*c))
                .ok_or_else(|| {
                    PortableOsError::SafetyViolation(format!(
                        "Invalid or unsafe drive letter in `{}`",
                        raw.trim()
                    ))
                })?;
            Ok(DiskPartOperation::AssignLetter {
                letter: ch.to_ascii_uppercase(),
            })
        }
        ["set", "id=de94bba4-06d1-4d40-a16a-bfd50179d6ac"]
        | ["set", "id=de94bba4-06d1-4d40-a16a-bfd50179d6ac", "override"] => {
            Ok(DiskPartOperation::SetRecoveryGuid)
        }
        ["gpt", "attributes=0x8000000000000001"] => Ok(DiskPartOperation::SetRecoveryAttributes),
        ["exit"] => Ok(DiskPartOperation::Exit),
        _ => Err(PortableOsError::SafetyViolation(format!(
            "Directive rejected by typed DiskPart deployment parser: `{}`",
            raw.trim()
        ))),
    }
}

/// Parses every non-`REM` line of a deployment DiskPart script into typed `DiskPartOperation`s.
pub fn parse_diskpart_operations(script: &str) -> Result<Vec<DiskPartOperation>, PortableOsError> {
    let mut ops = Vec::new();
    for raw in script.replace("\r\n", "\n").lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("REM ") || trimmed == "REM" {
            continue;
        }
        ops.push(parse_single_diskpart_op(trimmed)?);
    }
    Ok(ops)
}

/// Validates a generated Windows deployment DiskPart script structurally using typed
/// `DiskPartOperation`s compared exactly against the approved `DeploymentPlan` and
/// allocated `[esp_letter, os_letter, winre_letter]` drive letters.
pub fn validate_windows_deploy_script_against_plan(
    script: &str,
    plan: &DeploymentPlan,
    expected_letters: [char; 3],
    is_removable_flash: bool,
) -> Result<(), PortableOsError> {
    let disk_num = plan.target_fingerprint.disk_number;
    validate_windows_deploy_diskpart_script(script, disk_num, is_removable_flash)?;

    let [esp_l, os_l, winre_l] = [
        expected_letters[0].to_ascii_uppercase(),
        expected_letters[1].to_ascii_uppercase(),
        expected_letters[2].to_ascii_uppercase(),
    ];
    for ch in [esp_l, os_l, winre_l] {
        if !is_safe_diskpart_letter(ch) {
            return Err(PortableOsError::SafetyViolation(format!(
                "Unsafe allocated drive letter `{ch}:` rejected"
            )));
        }
    }
    if esp_l == os_l || esp_l == winre_l || os_l == winre_l {
        return Err(PortableOsError::SafetyViolation(
            "Allocated deployment drive letters must be distinct".to_string(),
        ));
    }

    let mib: u64 = 1024 * 1024;
    let efi_mb = plan
        .after_partitions
        .iter()
        .find(|p| p.role == PartitionRole::Efi)
        .map(|p| (p.size_bytes / mib).max(100))
        .unwrap_or(100);
    let msr_mb = plan
        .after_partitions
        .iter()
        .find(|p| p.role == PartitionRole::Msr)
        .map(|p| (p.size_bytes / mib).max(16))
        .unwrap_or(16);
    let recovery_mb = plan
        .after_partitions
        .iter()
        .find(|p| p.role == PartitionRole::Recovery)
        .map(|p| (p.size_bytes / mib).max(512))
        .unwrap_or(1024);
    // Fixed HDD/SSD targets always convert to GPT after `clean` (which resets GPT to empty/MBR).
    let needs_gpt_convert = !is_removable_flash
        || plan
            .steps
            .iter()
            .any(|s| s.kind == ExecutionStepKind::ConvertPartitionTable);

    let mut expected = vec![
        DiskPartOperation::SelectDisk {
            disk_number: disk_num,
        },
        DiskPartOperation::Clean,
    ];
    if needs_gpt_convert {
        expected.push(DiskPartOperation::ConvertGpt);
    }
    if is_removable_flash {
        let total_mb = (plan.target_fingerprint.capacity_bytes / mib).max(4096);
        let os_mb = total_mb.saturating_sub(efi_mb + recovery_mb + 64);
        expected.extend([
            DiskPartOperation::CreatePrimary {
                size_mib: Some(efi_mb),
            },
            DiskPartOperation::Format {
                filesystem: DiskPartFs::Fat32,
                quick: true,
                label: Some("efi".to_string()),
            },
            DiskPartOperation::AssignLetter { letter: esp_l },
            DiskPartOperation::CreatePrimary {
                size_mib: Some(os_mb),
            },
            DiskPartOperation::Format {
                filesystem: DiskPartFs::Ntfs,
                quick: true,
                label: Some("windows".to_string()),
            },
            DiskPartOperation::AssignLetter { letter: os_l },
            DiskPartOperation::CreatePrimary { size_mib: None },
            DiskPartOperation::Format {
                filesystem: DiskPartFs::Ntfs,
                quick: true,
                label: Some("recovery".to_string()),
            },
            DiskPartOperation::AssignLetter { letter: winre_l },
        ]);
    } else {
        let _ = msr_mb;
        expected.extend([
            DiskPartOperation::CreateEfi { size_mib: efi_mb },
            DiskPartOperation::Format {
                filesystem: DiskPartFs::Fat32,
                quick: true,
                label: Some("efi".to_string()),
            },
            DiskPartOperation::AssignLetter { letter: esp_l },
            DiskPartOperation::CreatePrimary { size_mib: None },
            DiskPartOperation::Shrink {
                minimum_mib: recovery_mb,
            },
            DiskPartOperation::Format {
                filesystem: DiskPartFs::Ntfs,
                quick: true,
                label: Some("windows".to_string()),
            },
            DiskPartOperation::AssignLetter { letter: os_l },
            DiskPartOperation::CreatePrimary { size_mib: None },
            DiskPartOperation::Format {
                filesystem: DiskPartFs::Ntfs,
                quick: true,
                label: Some("recovery".to_string()),
            },
            DiskPartOperation::AssignLetter { letter: winre_l },
            DiskPartOperation::SetRecoveryGuid,
            DiskPartOperation::SetRecoveryAttributes,
        ]);
    }
    expected.push(DiskPartOperation::Exit);

    let actual = parse_diskpart_operations(script)?;
    if actual.len() != expected.len() {
        return Err(PortableOsError::SafetyViolation(format!(
            "Typed DiskPart operation count mismatch against approved plan (expected {}, got {})",
            expected.len(),
            actual.len()
        )));
    }
    for (idx, (exp, act)) in expected.iter().zip(actual.iter()).enumerate() {
        if exp != act {
            return Err(PortableOsError::SafetyViolation(format!(
                "Typed DiskPart mismatch against approved plan at op {}: expected `{exp:?}`, got `{act:?}`",
                idx + 1
            )));
        }
    }
    Ok(())
}

/// Stage-aware thread-safe cancellation handle distinguishing pre-write cancellation
/// from mid-write interruption (which must always be classified as `RecoveryRequired`).
#[derive(Debug, Clone, Default)]
pub struct ActiveJobCancel {
    cancelled: Arc<AtomicBool>,
    child_pid: Arc<AtomicU32>,
    in_destructive_stage: Arc<AtomicBool>,
    interrupted_destructive: Arc<AtomicBool>,
}

impl ActiveJobCancel {
    pub fn reset(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
        self.child_pid.store(0, Ordering::SeqCst);
        self.in_destructive_stage.store(false, Ordering::SeqCst);
        self.interrupted_destructive.store(false, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn set_pid(&self, pid: u32) {
        self.child_pid.store(pid, Ordering::SeqCst);
    }

    pub fn set_destructive_stage(&self, destructive: bool) {
        self.in_destructive_stage
            .store(destructive, Ordering::SeqCst);
    }

    pub fn was_destructive_interrupted(&self) -> bool {
        self.interrupted_destructive.load(Ordering::SeqCst)
    }

    /// Signals cancellation at the next safe checkpoint:
    /// - During non-destructive stages: records clean pre-write abort and terminates the active helper.
    /// - During destructive stages: **does NOT force-kill** the running `diskpart`/`dism`/`bcdboot`
    ///   process mid-write (avoiding torn partition tables / corrupted filesystems). Instead it flags
    ///   `interrupted_destructive = true` so the worker completes the current atomic step, stops
    ///   before any subsequent step, and persists `RecoveryRequired`.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let destructive = self.in_destructive_stage.load(Ordering::SeqCst);
        if destructive {
            self.interrupted_destructive.store(true, Ordering::SeqCst);
            return;
        }
        let pid = self.child_pid.swap(0, Ordering::SeqCst);
        if pid > 0 {
            #[cfg(windows)]
            {
                let pid_str = pid.to_string();
                let mut stop = Command::new("taskkill.exe");
                stop.args(["/PID", &pid_str, "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW);
                let _ = stop.status();
            }
        }
    }
}

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const GIB_F64: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB_F64: f64 = 1024.0 * 1024.0;
const ESTIMATED_WINDOWS_EXPANDED_BYTES: f64 = 20.0 * GIB_F64;

/// Extracts a single ASCII drive letter (e.g. `'W'`) from a DISM or Robocopy command.
fn detect_target_drive_letter(allowed: AllowedBinary, args: &[String]) -> Option<char> {
    match allowed {
        AllowedBinary::Dism => {
            for arg in args {
                if arg.len() >= 12 && arg[..10].eq_ignore_ascii_case("/applydir:") {
                    let drive = arg[10..].chars().next()?;
                    if drive.is_ascii_alphabetic() {
                        return Some(drive.to_ascii_uppercase());
                    }
                }
            }
            None
        }
        AllowedBinary::Robocopy => {
            let dest = args.get(1)?;
            let mut chars = dest.chars();
            let drive = chars.next()?;
            if drive.is_ascii_alphabetic() && chars.next() == Some(':') {
                Some(drive.to_ascii_uppercase())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Samples used bytes on a Windows volume letter (e.g. `'W'`) without opening a console window.
#[cfg(windows)]
fn sample_volume_used_bytes(drive: char) -> Option<u64> {
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let script = format!(
        "$d = [System.IO.DriveInfo]::new('{drive}'); if ($d.IsReady) {{ [Console]::Out.Write($d.TotalSize - $d.TotalFreeSpace) }}"
    );
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let ps_exe = PathBuf::from(system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut cmd = Command::new(ps_exe);
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    text.parse::<u64>().ok()
}

#[cfg(not(windows))]
fn sample_volume_used_bytes(_drive: char) -> Option<u64> {
    None
}

fn format_duration_short(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    if mins > 0 {
        format!("{mins}m {rem:02}s")
    } else {
        format!("{rem}s")
    }
}

/// Live progress update emitted while executing real or simulated Windows commands.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressUpdate {
    pub stage: String,
    pub program: String,
    pub stage_percent: Option<f32>,
    pub message: String,
}

fn sha256_hex_bytes(data: &[u8]) -> String {
    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Explicit typed retry policy for `VDS_E_OBJECT_OUT_OF_DATE` (`-2147211946` / `0x80042556`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskPartRetryPolicy {
    /// Fail closed with zero automatic retries (default).
    Never,
    /// Explicitly approved full-disk reinitialization; retries are permitted **only** when
    /// paired with a live target-fingerprint revalidator executed after every `RESCAN` / VDS restart.
    ApprovedFullDiskReinit,
}

/// Executes validated Windows deployment/clone commands directly against real disks.
pub struct RealWindowsCommandRunner {
    temp_script_path: Option<PathBuf>,
    expected_script_sha256: Option<String>,
}

impl RealWindowsCommandRunner {
    /// Creates a real command runner, staging a validated DiskPart script exclusively inside
    /// an admin/SYSTEM-only, reparse-point-checked directory using an unpredictable 128-bit
    /// filename, and recording its SHA-256 hash for pre-execution re-verification (CRITICAL-09).
    pub fn new(_plan_id: &str, diskpart_script: &str) -> Result<Self, PortableOsError> {
        let crlf_script = diskpart_script.replace("\r\n", "\n").replace('\n', "\r\n");
        validate_diskpart_script(&crlf_script, None)?;

        let base = std::env::var_os("ProgramData")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .map(PathBuf::from)
            .ok_or_else(|| {
                PortableOsError::SafetyViolation(
                    "ProgramData/LOCALAPPDATA is unavailable".to_string(),
                )
            })?;
        let dir = base.join("XivigOSStudio").join("scripts");
        ensure_admin_only_dir(&dir)?;

        let entropy = csprng_hex::<16>()?;
        let path = dir.join(format!("xivig-dp-{entropy}.txt"));
        let script_bytes = crlf_script.as_bytes();
        let expected_hash = sha256_hex_bytes(script_bytes);
        write_exclusive_file(&path, script_bytes)?;

        Ok(Self {
            temp_script_path: Some(path),
            expected_script_sha256: Some(expected_hash),
        })
    }

    fn verify_staged_script_integrity(&self) -> Result<(), PortableOsError> {
        let (Some(path), Some(expected_hash)) =
            (&self.temp_script_path, &self.expected_script_sha256)
        else {
            return Ok(());
        };
        let bytes = fs::read(path).map_err(|e| {
            PortableOsError::SafetyViolation(format!(
                "Failed to re-read staged DiskPart script before execution: {e}"
            ))
        })?;
        let actual_hash = sha256_hex_bytes(&bytes);
        if !constant_time_eq(&actual_hash, expected_hash) {
            return Err(PortableOsError::SafetyViolation(
                "Staged DiskPart script hash changed after validation; execution aborted!"
                    .to_string(),
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        validate_diskpart_script(&text, None)?;
        Ok(())
    }

    fn resolve_args(&self, args: &[String]) -> Vec<String> {
        match &self.temp_script_path {
            Some(path) => {
                let real = path.to_string_lossy().to_string();
                args.iter()
                    .map(|a| {
                        if a.starts_with("<temp>\\") {
                            real.clone()
                        } else {
                            a.clone()
                        }
                    })
                    .collect()
            }
            None => args.to_vec(),
        }
    }
}

impl Drop for RealWindowsCommandRunner {
    fn drop(&mut self) {
        if let Some(path) = self.temp_script_path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

impl RealWindowsCommandRunner {
    /// Executes an allowlisted Windows binary while streaming `\r` and `\n` output lines
    /// and live `DISM` percentage updates through `on_progress`.
    pub fn execute_streaming<F>(
        &mut self,
        cmd: &PlannedCommand,
        mut on_progress: F,
    ) -> Result<String, PortableOsError>
    where
        F: FnMut(ProgressUpdate),
    {
        self.execute_streaming_cancellable(cmd, None, &mut on_progress)
    }

    /// Cancellable variant that fails closed (`DiskPartRetryPolicy::Never`, zero automatic retries).
    pub fn execute_streaming_cancellable<F>(
        &mut self,
        cmd: &PlannedCommand,
        cancel: Option<&ActiveJobCancel>,
        on_progress: &mut F,
    ) -> Result<String, PortableOsError>
    where
        F: FnMut(ProgressUpdate),
    {
        self.execute_streaming_cancellable_with_revalidator(
            cmd,
            cancel,
            DiskPartRetryPolicy::Never,
            None,
            on_progress,
        )
    }

    /// Cancellable variant with an explicit typed `DiskPartRetryPolicy` and live post-`RESCAN`
    /// target-identity revalidator.
    ///
    /// Automatic recovery on `VDS_E_OBJECT_OUT_OF_DATE` (`-2147211946` / `0x80042556`) is
    /// strictly forbidden unless:
    /// - `retry_policy == DiskPartRetryPolicy::ApprovedFullDiskReinit`
    /// - `revalidator` is `Some(...)` (fail closed when absent)
    /// - `revalidator()` succeeds **after** `RESCAN` / VDS restart before every retry
    /// - `cancel` is not triggered (checked between every recovery step and sleep slice)
    #[allow(clippy::type_complexity)]
    pub fn execute_streaming_cancellable_with_revalidator<F>(
        &mut self,
        cmd: &PlannedCommand,
        cancel: Option<&ActiveJobCancel>,
        retry_policy: DiskPartRetryPolicy,
        revalidator: Option<&dyn Fn() -> Result<(), PortableOsError>>,
        on_progress: &mut F,
    ) -> Result<String, PortableOsError>
    where
        F: FnMut(ProgressUpdate),
    {
        let mut last_err = match self.execute_streaming_cancellable_once(cmd, cancel, on_progress) {
            Ok(out) => return Ok(out),
            Err(err) => err,
        };
        let is_diskpart = cmd.program.eq_ignore_ascii_case("diskpart.exe");
        if !is_diskpart || retry_policy != DiskPartRetryPolicy::ApprovedFullDiskReinit {
            return Err(last_err);
        }
        // Fail closed: NEVER retry after RESCAN without a live identity revalidator.
        let Some(revalidate_target) = revalidator else {
            return Err(PortableOsError::SafetyViolation(format!(
                "{last_err} (Refusing automatic DiskPart retry without post-RESCAN target-identity revalidator.)"
            )));
        };

        for attempt in 1..=2u8 {
            let msg = last_err.to_string();
            if cancel.is_some_and(|c| c.is_cancelled()) || !is_diskpart_stale_vds_cache_text(&msg) {
                return Err(last_err);
            }

            if attempt == 1 {
                tracing::warn!(
                    stage = %cmd.stage,
                    "DiskPart reported stale VDS cache (0x80042556); running secure read-only RESCAN + identity revalidation (attempt 1/2)"
                );
                on_progress(ProgressUpdate {
                    stage: cmd.stage.clone(),
                    program: cmd.program.clone(),
                    stage_percent: Some(25.0),
                    message: "Windows VDS cache was out of date (0x80042556) — running diskpart RESCAN and revalidating disk identity…"
                        .to_string(),
                });
                if let Err(rescan_err) = run_diskpart_rescan() {
                    tracing::warn!(error = %rescan_err, "Auto-RESCAN failed; will try VDS restart if not cancelled");
                }
            } else {
                tracing::warn!(
                    stage = %cmd.stage,
                    "DiskPart VDS cache remained corrupt after RESCAN; restarting Virtual Disk Service (vds) + RESCAN + identity revalidation (attempt 2/2)"
                );
                on_progress(ProgressUpdate {
                    stage: cmd.stage.clone(),
                    program: cmd.program.clone(),
                    stage_percent: Some(30.0),
                    message: "VDS cache stayed corrupt after RESCAN — restarting Windows Virtual Disk Service (vds), rescanning, and revalidating disk identity…"
                        .to_string(),
                });
                if let Err(vds_err) = restart_vds_service() {
                    return Err(PortableOsError::StorageReadError(format!(
                        "{msg} (Auto VDS restart failed: {vds_err})"
                    )));
                }
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return Err(PortableOsError::StorageReadError(
                        "Cancelled during DiskPart VDS recovery before retry.".to_string(),
                    ));
                }
                if let Err(rescan_err) = run_diskpart_rescan() {
                    return Err(PortableOsError::StorageReadError(format!(
                        "{msg} (Post-VDS-restart RESCAN failed: {rescan_err})"
                    )));
                }
            }

            // Cancellation-aware settle delay (500 ms total in 100 ms slices).
            for _ in 0..5 {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return Err(PortableOsError::StorageReadError(
                        "Cancelled during DiskPart VDS recovery before retry.".to_string(),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }

            // Mandatory post-RESCAN physical disk identity revalidation before retrying!
            revalidate_target().map_err(|id_err| {
                PortableOsError::DiskIdentityMismatch(format!(
                    "Post-RESCAN target identity revalidation failed; aborting DiskPart retry: {id_err}"
                ))
            })?;

            match self.execute_streaming_cancellable_once(cmd, cancel, on_progress) {
                Ok(out) => return Ok(out),
                Err(err) => last_err = err,
            }
        }

        Err(PortableOsError::StorageReadError(format!(
            "{last_err} (Hint: VDS cache stayed out of date even after auto-RESCAN and restarting Virtual Disk Service. Reboot the PC and inspect the target disk before retrying.)"
        )))
    }

    fn execute_streaming_cancellable_once<F>(
        &mut self,
        cmd: &PlannedCommand,
        cancel: Option<&ActiveJobCancel>,
        on_progress: &mut F,
    ) -> Result<String, PortableOsError>
    where
        F: FnMut(ProgressUpdate),
    {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(PortableOsError::StorageReadError(
                "Cancelled by user before starting step.".to_string(),
            ));
        }
        let allowed = validate_privileged_invocation(&cmd.program, &cmd.args)?;
        if allowed == AllowedBinary::DiskPart {
            self.verify_staged_script_integrity()?;
        }
        let resolved_args = self.resolve_args(&cmd.args);

        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let exe_path = PathBuf::from(system_root)
            .join("System32")
            .join(&cmd.program);

        tracing::info!(
            program = %cmd.program,
            stage = %cmd.stage,
            "Executing REAL allowlisted Windows binary (streaming)"
        );

        on_progress(ProgressUpdate {
            stage: cmd.stage.clone(),
            program: cmd.program.clone(),
            stage_percent: Some(0.0),
            message: format!("Starting {} ({})…", cmd.program, cmd.stage),
        });

        let mut process = Command::new(&exe_path);
        process
            .args(&resolved_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        process.creation_flags(CREATE_NO_WINDOW);

        let mut child = process.spawn().map_err(|e| {
            PortableOsError::StorageReadError(format!("failed to execute `{}`: {e}", cmd.program))
        })?;
        if let Some(c) = cancel {
            c.set_destructive_stage(cmd.destructive);
            c.set_pid(child.id());
        }

        let stderr_handle = child.stderr.take().map(|stderr| {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut buf = String::new();
                let _ = reader.read_to_string(&mut buf);
                buf
            })
        });

        let target_drive = detect_target_drive_letter(allowed, &resolved_args);
        let stage_name = cmd.stage.clone();
        let program_name = cmd.program.clone();
        let stdout = child.stdout.take();

        let stop_flag = AtomicBool::new(false);
        let (last_lines, robo_errors, robo_error_overflow) = std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel::<(ProgressUpdate, Option<String>)>();

            let stdout_tx = tx.clone();
            let stdout_stage = stage_name.clone();
            let stdout_program = program_name.clone();
            let stdout_stop = &stop_flag;
            let stdout_handle = scope.spawn(move || {
                if let Some(stdout) = stdout {
                    let mut reader = BufReader::new(stdout);
                    let mut current = Vec::new();
                    let mut byte = [0u8; 1];

                    while let Ok(n) = reader.read(&mut byte) {
                        if n == 0 {
                            break;
                        }
                        if byte[0] == b'\r' || byte[0] == b'\n' {
                            if !current.is_empty() {
                                let line = String::from_utf8_lossy(&current).trim().to_string();
                                current.clear();
                                if !line.is_empty() {
                                    let pct = if allowed == AllowedBinary::Dism {
                                        parse_dism_progress_percent(&line)
                                    } else {
                                        None
                                    };
                                    let _ = stdout_tx.send((
                                        ProgressUpdate {
                                            stage: stdout_stage.clone(),
                                            program: stdout_program.clone(),
                                            stage_percent: pct,
                                            message: line.clone(),
                                        },
                                        Some(line),
                                    ));
                                }
                            }
                        } else {
                            current.push(byte[0]);
                        }
                    }
                    if !current.is_empty() {
                        let line = String::from_utf8_lossy(&current).trim().to_string();
                        if !line.is_empty() {
                            let pct = if allowed == AllowedBinary::Dism {
                                parse_dism_progress_percent(&line)
                            } else {
                                None
                            };
                            let _ = stdout_tx.send((
                                ProgressUpdate {
                                    stage: stdout_stage,
                                    program: stdout_program,
                                    stage_percent: pct,
                                    message: line.clone(),
                                },
                                Some(line),
                            ));
                        }
                    }
                }
                stdout_stop.store(true, Ordering::Relaxed);
            });

            let monitor_handle = target_drive.map(|drive| {
                let mon_tx = tx.clone();
                let mon_stage = stage_name.clone();
                let mon_program = program_name.clone();
                let stop_ref = &stop_flag;
                scope.spawn(move || {
                    let started = Instant::now();
                    let baseline = sample_volume_used_bytes(drive).unwrap_or(0);
                    let mut prev_bytes = baseline;
                    let mut prev_time = Instant::now();
                    let mut last_change_time = Instant::now();

                    while !stop_ref.load(Ordering::Relaxed) {
                        for _ in 0..10 {
                            if stop_ref.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(300));
                        }
                        if stop_ref.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Some(used) = sample_volume_used_bytes(drive) {
                            let now = Instant::now();
                            let dt = now.duration_since(prev_time).as_secs_f64().max(0.1);
                            let delta_recent = used.saturating_sub(prev_bytes);
                            let written = used.saturating_sub(baseline);
                            let rate_mb_s = (delta_recent as f64 / MIB_F64) / dt;
                            let elapsed_secs = started.elapsed().as_secs();
                            let avg_mb_s =
                                (written as f64 / MIB_F64) / (elapsed_secs.max(1) as f64);
                            if delta_recent > 0 {
                                last_change_time = now;
                            }
                            let idle_secs = now.duration_since(last_change_time).as_secs();
                            let est_pct = ((written as f64 / ESTIMATED_WINDOWS_EXPANDED_BYTES)
                                * 100.0)
                                .clamp(0.5, 95.0) as f32;

                            let message = if idle_secs >= 25 {
                                format!(
                                    "{drive}:\\ {:.2} GiB written (est. {est_pct:.0}%) — waiting on disk/I/O ({} without new bytes, {} elapsed)",
                                    used as f64 / GIB_F64,
                                    format_duration_short(idle_secs),
                                    format_duration_short(elapsed_secs),
                                )
                            } else if elapsed_secs >= 60 && avg_mb_s < 1.0 {
                                format!(
                                    "{drive}:\\ {:.2} GiB written · {:.2} MB/s (avg {:.2} MB/s) · slow USB 2.0 media — est. {est_pct:.0}% ({} elapsed)",
                                    used as f64 / GIB_F64,
                                    rate_mb_s,
                                    avg_mb_s,
                                    format_duration_short(elapsed_secs),
                                )
                            } else {
                                format!(
                                    "{drive}:\\ {:.2} GiB written · {:.2} MB/s (avg {:.2} MB/s) · est. {est_pct:.0}% ({} elapsed)",
                                    used as f64 / GIB_F64,
                                    rate_mb_s,
                                    avg_mb_s,
                                    format_duration_short(elapsed_secs),
                                )
                            };

                            let _ = mon_tx.send((
                                ProgressUpdate {
                                    stage: mon_stage.clone(),
                                    program: mon_program.clone(),
                                    stage_percent: Some(est_pct),
                                    message,
                                },
                                None,
                            ));
                            prev_bytes = used;
                            prev_time = now;
                        }
                    }
                })
            });

            drop(tx);

            let mut collected: Vec<String> = Vec::new();
            let mut err_lines: Vec<String> = Vec::new();
            let mut err_overflow = false;
            while let Ok((update, line_opt)) = rx.recv() {
                on_progress(update);
                if let Some(line) = line_opt {
                    if allowed == AllowedBinary::Robocopy && line.contains("ERROR ") {
                        if err_lines.len() < 512 {
                            err_lines.push(line.clone());
                        } else {
                            err_overflow = true;
                        }
                    }
                    collected.push(line);
                    if collected.len() > 24 {
                        collected.remove(0);
                    }
                }
            }

            let _ = stdout_handle.join();
            if let Some(h) = monitor_handle {
                let _ = h.join();
            }
            (collected, err_lines, err_overflow)
        });

        let status = child.wait().map_err(|e| {
            PortableOsError::StorageReadError(format!("failed waiting for `{}`: {e}", cmd.program))
        })?;
        if let Some(c) = cancel {
            c.set_pid(0);
            c.set_destructive_stage(false);
        }
        let stderr = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        if cancel.is_some_and(|c| c.is_cancelled()) {
            if cancel.is_some_and(|c| c.was_destructive_interrupted()) {
                return Err(PortableOsError::StorageReadError(format!(
                    "RecoveryRequired: Interrupted during destructive step `{}` ({}). Target disk may be partially modified — do NOT assume rollback.",
                    cmd.program, cmd.stage
                )));
            }
            return Err(PortableOsError::StorageReadError(format!(
                "Cancelled cleanly before destructive writes during `{}` ({}). Target disk was not modified.",
                cmd.program, cmd.stage
            )));
        }

        let code = status.code().unwrap_or(-1);
        let tail = last_lines.join("\n");
        let benign_appexec_skipped =
            if allowed == AllowedBinary::Robocopy && matches!(code, 8..=11) && !robo_error_overflow
            {
                only_benign_appexeclink_failures(&robo_errors, &last_lines)
            } else {
                None
            };
        let ok = match allowed {
            AllowedBinary::Robocopy => (0..=7).contains(&code) || benign_appexec_skipped.is_some(),
            _ => status.success(),
        };

        if !ok {
            let first_errs = if allowed == AllowedBinary::Robocopy && !robo_errors.is_empty() {
                let preview = robo_errors
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" | ");
                format!(" [First errors: {preview}]")
            } else {
                String::new()
            };
            let hint = if allowed == AllowedBinary::Robocopy
                && (code >= 8
                    || tail.contains("being used by another process")
                    || tail.contains("RETRY LIMIT EXCEEDED"))
            {
                " (Hint: locked live-OS files detected. Enable the Windows Volume Shadow Copy (VSS) service, close apps holding locks, or run OS Migration from WinPE.)"
            } else {
                ""
            };
            return Err(PortableOsError::StorageReadError(format!(
                "`{}` failed (exit {code}): {} {}{first_errs}{hint}",
                cmd.program,
                stderr.trim(),
                tail
            )));
        }

        let complete_msg = if let Some(ref skipped) = benign_appexec_skipped {
            let preview = skipped
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "Completed {} (exit {code}; skipped {} verified IO_REPARSE_TAG_APPEXEC_LINK stub(s): {preview})",
                cmd.program,
                skipped.len()
            )
        } else {
            format!("Completed {} (exit {code})", cmd.program)
        };
        on_progress(ProgressUpdate {
            stage: cmd.stage.clone(),
            program: cmd.program.clone(),
            stage_percent: Some(100.0),
            message: complete_msg,
        });

        Ok(if let Some(ref skipped) = benign_appexec_skipped {
            format!(
                "{tail}\n[Verified AppExecLink stubs skipped ({})]:\n{}",
                skipped.len(),
                skipped.join("\n")
            )
        } else if tail.is_empty() {
            format!("OK (exit {code})")
        } else {
            tail
        })
    }
}

fn is_diskpart_stale_vds_cache_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    text.contains("-2147211946")
        || lower.contains("0x80042556")
        || lower.contains("service's cache has become corrupt")
        || lower.contains("referenced an object which is not up-to-date")
}

fn restart_vds_service() -> Result<(), String> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Restart-Service -Name vds -Force -ErrorAction Stop",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd
        .output()
        .map_err(|e| format!("failed launching PowerShell to restart vds: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "Restart-Service vds failed (exit {}): {err}",
            out.status.code().unwrap_or(-1)
        ));
    }
    Ok(())
}

/// Runs a strictly read-only `rescan\r\nexit\r\n` script staged exclusively inside the
/// admin/SYSTEM-only, reparse-point-checked `XivigOSStudio\scripts` directory with SHA-256
/// integrity verification before passing it to `diskpart.exe`.
fn run_diskpart_rescan() -> Result<(), String> {
    let base = std::env::var_os("ProgramData")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .ok_or_else(|| {
            "ProgramData/LOCALAPPDATA unavailable for secure rescan script".to_string()
        })?;
    let dir = base.join("XivigOSStudio").join("scripts");
    ensure_admin_only_dir(&dir).map_err(|e| e.to_string())?;
    let entropy = csprng_hex::<16>().map_err(|e| e.to_string())?;
    let path = dir.join(format!("xivig-dp-rescan-{entropy}.txt"));
    let script_bytes = b"rescan\r\nexit\r\n";
    let expected_hash = sha256_hex_bytes(script_bytes);
    write_exclusive_file(&path, script_bytes).map_err(|e| e.to_string())?;

    let verify_res = fs::read(&path)
        .map_err(|e| format!("failed re-reading secure rescan script: {e}"))
        .and_then(|bytes| {
            let actual = sha256_hex_bytes(&bytes);
            if constant_time_eq(&actual, &expected_hash) {
                Ok(())
            } else {
                Err("secure rescan script hash mismatch before execution".to_string())
            }
        });
    if let Err(err) = verify_res {
        let _ = fs::remove_file(&path);
        return Err(err);
    }

    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let exe_path = PathBuf::from(system_root)
        .join("System32")
        .join("diskpart.exe");
    let mut cmd = Command::new(&exe_path);
    cmd.args(["/s", &path.to_string_lossy()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output();
    let _ = fs::remove_file(&path);
    let out = out.map_err(|e| format!("failed launching diskpart.exe rescan: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "diskpart rescan exited with code {}",
            out.status.code().unwrap_or(-1)
        ));
    }
    Ok(())
}

/// Parses the `FAILED` file count (column 5 of 6) from Robocopy's final `Files :` summary line.
/// Requires exact 6 numeric columns (`Total Copied Skipped Mismatch FAILED Extras`) to avoid
/// misinterpreting truncated or malformed lines.
fn parse_robocopy_failed_count(lines: &[String]) -> Option<usize> {
    for line in lines.iter().rev() {
        let trimmed = line.trim();
        let Some(rest) = trimmed
            .strip_prefix("Files :")
            .or_else(|| trimmed.strip_prefix("files :"))
        else {
            continue;
        };
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.len() != 6 {
            return None;
        }
        let cols: Option<Vec<usize>> = tokens
            .iter()
            .map(|tok| tok.replace(',', "").parse::<usize>().ok())
            .collect();
        let cols = cols?;
        return Some(cols[4]);
    }
    None
}

/// Extracts the exact failing file path from a Robocopy `ERROR 1920 ... Copying File <path>` line.
fn extract_robocopy_copy_error_path(line: &str) -> Option<String> {
    let idx = line.find("Copying File ")?;
    let mut rest = line[idx + "Copying File ".len()..].trim();
    for suffix in [
        "The file cannot be accessed by the system.",
        "The system cannot find the file specified.",
        "Access is denied.",
    ] {
        if let Some(stripped) = rest.strip_suffix(suffix) {
            rest = stripped.trim();
        }
    }
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

/// Returns `true` only when the filesystem object at `path` exists as a non-directory reparse
/// point carrying `IO_REPARSE_TAG_APPEXEC_LINK` (`0x8000_001B`).
fn is_verified_appexec_link_stub(path: &str) -> bool {
    portableos_win_raw_handle_id::probe_path_reparse_info(path)
        .map(|info| info.is_appexec_link_stub())
        .unwrap_or(false)
}

/// Returns `Some(path)` only for `ERROR 1920` / `0x00000780` lines inside
/// `\AppData\Local\Microsoft\WindowsApps\` whose actual filesystem object passes `verify_stub`.
fn verified_appexeclink_error_path(
    line: &str,
    verify_stub: &impl Fn(&str) -> bool,
) -> Option<String> {
    let has_1920 = line.contains("ERROR 1920") || line.contains("0x00000780");
    if !has_1920 {
        return None;
    }
    let path = extract_robocopy_copy_error_path(line)?;
    let lower = path.to_ascii_lowercase();
    if !lower.contains(r"\appdata\local\microsoft\windowsapps\") {
        return None;
    }
    if verify_stub(&path) {
        Some(path)
    } else {
        None
    }
}

/// If EVERY single Robocopy failure is positively verified by `verify_stub` as an
/// `IO_REPARSE_TAG_APPEXEC_LINK` reparse stub inside `\AppData\Local\Microsoft\WindowsApps\`
/// and zero failures were truncated, returns `Some(verified_paths)`.
fn only_benign_appexeclink_failures_with(
    error_lines: &[String],
    summary_lines: &[String],
    verify_stub: impl Fn(&str) -> bool,
) -> Option<Vec<String>> {
    let failed = parse_robocopy_failed_count(summary_lines)?;
    if failed == 0 || error_lines.len() != failed {
        return None;
    }
    let mut verified = Vec::with_capacity(error_lines.len());
    for line in error_lines {
        verified.push(verified_appexeclink_error_path(line, &verify_stub)?);
    }
    Some(verified)
}

fn only_benign_appexeclink_failures(
    error_lines: &[String],
    summary_lines: &[String],
) -> Option<Vec<String>> {
    only_benign_appexeclink_failures_with(error_lines, summary_lines, is_verified_appexec_link_stub)
}

impl CommandRunner for RealWindowsCommandRunner {
    fn execute(&mut self, cmd: &PlannedCommand) -> Result<String, PortableOsError> {
        self.execute_streaming(cmd, |_| {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_dism_and_robocopy_target_drives() {
        let dism_args = vec![
            "/Apply-Image".to_string(),
            r"/ImageFile:J:\sources\install.esd".to_string(),
            "/Index:1".to_string(),
            r"/ApplyDir:w:\".to_string(),
        ];
        assert_eq!(
            detect_target_drive_letter(AllowedBinary::Dism, &dism_args),
            Some('W')
        );

        let robo_args = vec![r"C:\".to_string(), r"W:\".to_string(), "/E".to_string()];
        assert_eq!(
            detect_target_drive_letter(AllowedBinary::Robocopy, &robo_args),
            Some('W')
        );

        assert_eq!(
            detect_target_drive_letter(AllowedBinary::DiskPart, &dism_args),
            None
        );
    }

    #[test]
    fn formats_short_durations() {
        assert_eq!(format_duration_short(9), "9s");
        assert_eq!(format_duration_short(75), "1m 15s");
        assert_eq!(format_duration_short(600), "10m 00s");
    }

    #[test]
    fn validates_diskpart_script_against_target_and_comments() {
        let good = "REM Xivig\r\nselect disk 6\r\nclean\r\ncreate partition efi size=100\r\nformat quick fs=fat32 label=EFI\r\nassign letter=S\r\nset id=de94bba4-06d1-4d40-a16a-bfd50179d6ac\r\ngpt attributes=0x8000000000000001\r\nexit\r\n";
        assert!(validate_diskpart_script(good, Some(6)).is_ok());
        assert!(validate_diskpart_script(good, Some(4)).is_err());
        assert!(
            validate_diskpart_script("# bad comment\r\nselect disk 6\r\nexit\r\n", Some(6))
                .is_err()
        );
        assert!(validate_diskpart_script("REM no exit\r\nselect disk 6\r\n", Some(6)).is_err());
    }

    #[test]
    fn rejects_non_allowlisted_diskpart_commands() {
        let bad_letter = "REM Xivig\r\nselect disk 6\r\nassign letter=C\r\nexit\r\n";
        assert!(validate_diskpart_script(bad_letter, Some(6)).is_err());

        let bad_offline = "REM Xivig\r\nselect disk 6\r\noffline disk\r\nexit\r\n";
        assert!(validate_diskpart_script(bad_offline, Some(6)).is_err());

        let bad_format_label =
            "REM Xivig\r\nselect disk 6\r\nformat quick fs=ntfs label=bad\"quote\r\nexit\r\n";
        assert!(validate_diskpart_script(bad_format_label, Some(6)).is_err());
    }

    #[test]
    fn rejects_semantic_diskpart_ordering_violations() {
        let double_select = "REM Xivig\r\nselect disk 6\r\nselect disk 4\r\nclean\r\nexit\r\n";
        assert!(validate_diskpart_script(double_select, Some(6)).is_err());

        let clean_before_select = "REM Xivig\r\nclean\r\nselect disk 6\r\nexit\r\n";
        assert!(validate_diskpart_script(clean_before_select, Some(6)).is_err());

        let format_without_partition =
            "REM Xivig\r\nselect disk 6\r\nformat quick fs=ntfs\r\nexit\r\n";
        assert!(validate_diskpart_script(format_without_partition, Some(6)).is_err());

        let clean_after_create =
            "REM Xivig\r\nselect disk 6\r\ncreate partition primary\r\nclean\r\nexit\r\n";
        assert!(validate_diskpart_script(clean_after_create, Some(6)).is_err());
    }

    #[test]
    fn enforces_strict_windows_deploy_layout_policy() {
        let valid_gpt = "REM Xivig\r\nselect disk 6\r\nclean\r\nconvert gpt\r\ncreate partition efi size=100\r\nformat quick fs=fat32 label=EFI\r\nassign letter=S\r\ncreate partition primary\r\nshrink minimum=1024\r\nformat quick fs=ntfs label=Windows\r\nassign letter=W\r\ncreate partition primary\r\nformat quick fs=ntfs label=Recovery\r\nassign letter=R\r\nset id=de94bba4-06d1-4d40-a16a-bfd50179d6ac\r\ngpt attributes=0x8000000000000001\r\nexit\r\n";
        assert!(validate_windows_deploy_diskpart_script(valid_gpt, 6, false).is_ok());

        let mbr_bad = "REM Xivig\r\nselect disk 6\r\nclean\r\nconvert mbr\r\nexit\r\n";
        assert!(validate_windows_deploy_diskpart_script(mbr_bad, 6, false).is_err());

        let del_bad = "REM Xivig\r\nselect disk 6\r\nselect partition 1\r\ndelete partition override\r\nexit\r\n";
        assert!(validate_windows_deploy_diskpart_script(del_bad, 6, false).is_err());

        let missing_winre = "REM Xivig\r\nselect disk 6\r\nclean\r\nconvert gpt\r\ncreate partition efi size=100\r\nformat quick fs=fat32 label=EFI\r\ncreate partition primary\r\nformat quick fs=ntfs label=Windows\r\ncreate partition primary\r\nformat quick fs=ntfs label=Recovery\r\nexit\r\n";
        assert!(validate_windows_deploy_diskpart_script(missing_winre, 6, false).is_err());

        let wrong_order = "REM Xivig\r\nselect disk 6\r\nclean\r\nconvert gpt\r\ncreate partition msr size=16\r\ncreate partition efi size=100\r\nformat quick fs=fat32 label=EFI\r\nassign letter=S\r\ncreate partition primary\r\nshrink minimum=1024\r\nformat quick fs=ntfs label=Windows\r\nassign letter=W\r\ncreate partition primary\r\nformat quick fs=ntfs label=Recovery\r\nassign letter=R\r\nset id=de94bba4-06d1-4d40-a16a-bfd50179d6ac\r\ngpt attributes=0x8000000000000001\r\nexit\r\n";
        assert!(validate_windows_deploy_diskpart_script(wrong_order, 6, false).is_err());

        let dup_letter = valid_gpt.replace("assign letter=R", "assign letter=W");
        assert!(validate_windows_deploy_diskpart_script(&dup_letter, 6, false).is_err());

        let tiny_efi = valid_gpt.replace("efi size=100", "efi size=50");
        assert!(validate_windows_deploy_diskpart_script(&tiny_efi, 6, false).is_err());
    }

    #[test]
    fn validates_exact_script_against_approved_plan() {
        use portableos_models::{
            BusType, CompatibilityReport, DiskFingerprint, ExecutionStep, FilesystemType,
            InstallMethod, PartitionInfo,
        };
        let mib = 1024 * 1024;
        let plan = DeploymentPlan {
            plan_id: "plan-exact-6".to_string(),
            profile_id: "win-uefi-gpt".to_string(),
            image_id: "local-1".to_string(),
            edition_index: 1,
            edition_name: "Windows 11 Pro".to_string(),
            install_method: InstallMethod::SingleBoot,
            target_fingerprint: DiskFingerprint {
                disk_number: 6,
                device_id: r"\\.\PHYSICALDRIVE6".to_string(),
                model: "Samsung T7 Shield".to_string(),
                serial: Some("S6".to_string()),
                capacity_bytes: 512 * 1024 * mib,
                bus_type: BusType::Usb,
                unique_id: "6000000000000001".to_string(),
            },
            compatibility: CompatibilityReport {
                compatible: true,
                checks: vec![],
            },
            before_partitions: vec![],
            after_partitions: vec![
                PartitionInfo {
                    id: "efi".to_string(),
                    index: Some(1),
                    label: "System".to_string(),
                    filesystem: FilesystemType::Fat32,
                    role: PartitionRole::Efi,
                    offset_bytes: mib,
                    size_bytes: 100 * mib,
                    used_bytes: 0,
                    drive_letter: None,
                    partition_guid: None,
                    is_boot: false,
                    is_system: true,
                },
                PartitionInfo {
                    id: "msr".to_string(),
                    index: Some(2),
                    label: "MSR".to_string(),
                    filesystem: FilesystemType::Raw,
                    role: PartitionRole::Msr,
                    offset_bytes: 101 * mib,
                    size_bytes: 16 * mib,
                    used_bytes: 0,
                    drive_letter: None,
                    partition_guid: None,
                    is_boot: false,
                    is_system: false,
                },
                PartitionInfo {
                    id: "winre".to_string(),
                    index: Some(4),
                    label: "WinRE".to_string(),
                    filesystem: FilesystemType::Ntfs,
                    role: PartitionRole::Recovery,
                    offset_bytes: 511 * 1024 * mib,
                    size_bytes: 1024 * mib,
                    used_bytes: 0,
                    drive_letter: None,
                    partition_guid: None,
                    is_boot: false,
                    is_system: false,
                },
            ],
            steps: vec![ExecutionStep {
                order: 1,
                kind: ExecutionStepKind::ConvertPartitionTable,
                description: "Convert MBR to GPT".to_string(),
                destructive: true,
                target_role: None,
            }],
            destructive_summary: vec![],
            requires_external_caveat_ack: true,
            dry_run_only: false,
        };

        let exact = "REM Xivig\r\nselect disk 6\r\nclean\r\nconvert gpt\r\ncreate partition efi size=100\r\nformat quick fs=fat32 label=EFI\r\nassign letter=S\r\ncreate partition primary\r\nshrink minimum=1024\r\nformat quick fs=ntfs label=Windows\r\nassign letter=W\r\ncreate partition primary\r\nformat quick fs=ntfs label=Recovery\r\nassign letter=R\r\nset id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override\r\ngpt attributes=0x8000000000000001\r\nexit\r\n";
        assert!(
            validate_windows_deploy_script_against_plan(exact, &plan, ['S', 'W', 'R'], false)
                .is_ok()
        );
        // Unexpected flag on set id rejected
        assert!(validate_windows_deploy_script_against_plan(
            &exact.replace(" override\r\n", " bogus\r\n"),
            &plan,
            ['S', 'W', 'R'],
            false
        )
        .is_err());
        // Tampered EFI size rejected
        assert!(validate_windows_deploy_script_against_plan(
            &exact.replace("efi size=100", "efi size=260"),
            &plan,
            ['S', 'W', 'R'],
            false
        )
        .is_err());
        // Duplicate explicit MSR rejected (convert gpt already creates MSR)
        assert!(validate_windows_deploy_script_against_plan(
            &exact.replace(
                "assign letter=S\r\n",
                "assign letter=S\r\ncreate partition msr size=16\r\n"
            ),
            &plan,
            ['S', 'W', 'R'],
            false
        )
        .is_err());
        // Tampered Recovery shrink size rejected
        assert!(validate_windows_deploy_script_against_plan(
            &exact.replace("shrink minimum=1024", "shrink minimum=2048"),
            &plan,
            ['S', 'W', 'R'],
            false
        )
        .is_err());
        // Swapped drive letter rejected
        assert!(validate_windows_deploy_script_against_plan(
            &exact.replace("assign letter=S", "assign letter=X"),
            &plan,
            ['S', 'W', 'R'],
            false
        )
        .is_err());
        // Missing convert gpt rejected when plan requires it
        assert!(validate_windows_deploy_script_against_plan(
            &exact.replace("convert gpt\r\n", ""),
            &plan,
            ['S', 'W', 'R'],
            false
        )
        .is_err());
    }

    #[test]
    fn distinguishes_prewrite_and_destructive_cancellation() {
        let cancel = ActiveJobCancel::default();
        cancel.set_destructive_stage(false);
        cancel.cancel();
        assert!(cancel.is_cancelled());
        assert!(!cancel.was_destructive_interrupted());

        cancel.reset();
        cancel.set_destructive_stage(true);
        cancel.cancel();
        assert!(cancel.is_cancelled());
        assert!(cancel.was_destructive_interrupted());
    }

    #[test]
    fn allows_only_exact_verified_appexeclink_error_1920_failures() {
        let summary = vec![
            "   Files :    157116    157074         4         0         2         0".to_string(),
            "   Bytes :   30.879 g  25.942 g   4.937 g         0         0         0".to_string(),
        ];
        let benign = vec![
            r"2026/12/28 08:10:24 ERROR 1920 (0x00000780) Copying File C:\Users\ABCD\AppData\Local\Temp\xivig-vss-1\Users\defaultuser0\AppData\Local\Microsoft\WindowsApps\MicrosoftWindows.Client.Core_cw5n1h2txyewy\ShellMcpServers.Packaging.exe The file cannot be accessed by the system.".to_string(),
            r"2026/12/28 08:15:16 ERROR 1920 (0x00000780) Copying File C:\Users\ABCD\AppData\Local\Temp\xivig-vss-1\Windows\System32\config\systemprofile\AppData\Local\Microsoft\WindowsApps\ActionsMcpHost.exe The file cannot be accessed by the system.".to_string(),
        ];
        // Succeeds ONLY when actual reparse-tag verifier confirms every path.
        let skipped = only_benign_appexeclink_failures_with(&benign, &summary, |_| true).unwrap();
        assert_eq!(skipped.len(), 2);
        assert!(skipped[0].ends_with("ShellMcpServers.Packaging.exe"));

        // Regular file / wrong reparse tag inside WindowsApps MUST fail closed.
        assert_eq!(
            only_benign_appexeclink_failures_with(&benign, &summary, |p| !p
                .contains("ActionsMcpHost")),
            None
        );

        // Truncated/mismatched error count MUST fail closed.
        assert_eq!(
            only_benign_appexeclink_failures_with(&benign[..1], &summary, |_| true),
            None
        );

        // Missing summary, truncated column count, or localized summary without `Files :` fail closed.
        assert_eq!(parse_robocopy_failed_count(&[]), None);
        assert_eq!(
            parse_robocopy_failed_count(&["   Files : 100 98 0 0 2".to_string()]),
            None
        );
        assert_eq!(
            parse_robocopy_failed_count(&[
                "   Files : 10 10 0 0 0 0".to_string(),
                "   Files : 1,571,160 1,571,158 0 0 2 0".to_string(),
            ]),
            Some(2)
        );

        // Any ERROR 32 or file outside AppData\Local\Microsoft\WindowsApps MUST fail closed.
        let mixed = vec![
            benign[0].clone(),
            r"2026/12/28 08:16:00 ERROR 32 (0x00000020) Copying File C:\Windows\System32\config\SYSTEM".to_string(),
        ];
        assert_eq!(
            only_benign_appexeclink_failures_with(&mixed, &summary, |_| true),
            None
        );

        let prog_files = vec![
            benign[0].clone(),
            r"2026/12/28 08:16:00 ERROR 1920 (0x00000780) Copying File C:\Program Files\WindowsApps\Pkg\App.exe".to_string(),
        ];
        assert_eq!(
            only_benign_appexeclink_failures_with(&prog_files, &summary, |_| true),
            None
        );

        // Edge cases: spaces, Unicode, trailing punctuation, long path, duplicate lines, localized msg.
        assert_eq!(
            extract_robocopy_copy_error_path(
                r"2026/12/28 08:16:00 ERROR 1920 (0x00000780) Copying File C:\Users\Alice Smith\AppData\Local\Microsoft\WindowsApps\My App (Ünîcödé).exe The file cannot be accessed by the system."
            )
            .as_deref(),
            Some(r"C:\Users\Alice Smith\AppData\Local\Microsoft\WindowsApps\My App (Ünîcödé).exe")
        );
        // Localized error line without `Copying File ` MUST fail closed (returns None).
        assert_eq!(
            extract_robocopy_copy_error_path(
                r"2026/12/28 08:16:00 ERROR 1920 (0x00000780) Fichier copié C:\Users\Alice\AppData\Local\Microsoft\WindowsApps\App.exe"
            ),
            None
        );
        // Trailing whitespace/missing filename returns None.
        assert_eq!(
            extract_robocopy_copy_error_path(
                "2026/12/28 08:16:00 ERROR 1920 (0x00000780) Copying File   "
            ),
            None
        );
        // Long path (> 260 chars) extracts intact and is checked by verifier.
        let long_path = format!(
            r"C:\Users\Alice\AppData\Local\Microsoft\WindowsApps\{}\stub.exe",
            "a".repeat(260)
        );
        let long_line = format!(
            "2026/12/28 08:16:00 ERROR 1920 (0x00000780) Copying File {long_path} The file cannot be accessed by the system."
        );
        assert_eq!(
            extract_robocopy_copy_error_path(&long_line).as_deref(),
            Some(long_path.as_str())
        );
        // Duplicate error lines matching failed count=2 succeed only if verifier confirms each.
        let dup_lines = vec![benign[0].clone(), benign[0].clone()];
        assert_eq!(
            only_benign_appexeclink_failures_with(&dup_lines, &summary, |_| true).map(|v| v.len()),
            Some(2)
        );
        assert_eq!(
            only_benign_appexeclink_failures_with(&dup_lines, &summary, |_| false),
            None
        );
    }

    #[test]
    fn detects_stale_vds_cache_and_enforces_typed_retry_policy() {
        let stale = "`diskpart.exe` failed (exit -2147211946): Disk 0 is now the selected disk. Virtual Disk Service error: The service's cache has become corrupt. DiskPart has referenced an object which is not up-to-date.";
        assert!(is_diskpart_stale_vds_cache_text(stale));
        assert!(!is_diskpart_stale_vds_cache_text(
            "`diskpart.exe` failed (exit 5): Access is denied."
        ));
        assert_ne!(
            DiskPartRetryPolicy::Never,
            DiskPartRetryPolicy::ApprovedFullDiskReinit
        );
    }
}
