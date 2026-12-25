//! Read-only live Windows host telemetry (CPU, RAM, OS, uptime, elevation, WinPE).
//! Zero write operations and zero user-input interpolation.

use crate::ps::run_readonly_powershell;
use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};

/// Real-time host system telemetry sampled directly from Windows CIM / .NET APIs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemTelemetry {
    pub hostname: String,
    pub os_name: String,
    pub os_version: String,
    pub cpu_name: String,
    pub cpu_cores: u32,
    pub cpu_load_percent: f32,
    pub memory_total_bytes: u64,
    pub memory_used_bytes: u64,
    pub uptime_seconds: u64,
    pub is_elevated: bool,
    pub is_winpe: bool,
    pub sampled_at_utc: String,
}

const READ_ONLY_TELEMETRY_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$os = Get-CimInstance -ClassName Win32_OperatingSystem
$cpu = Get-CimInstance -ClassName Win32_Processor | Select-Object -First 1
$totalBytes = [uint64]$os.TotalVisibleMemorySize * 1024
$freeBytes = [uint64]$os.FreePhysicalMemory * 1024
$usedBytes = if ($totalBytes -ge $freeBytes) { $totalBytes - $freeBytes } else { 0 }
$uptimeSec = [uint64][Math]::Max(0, ((Get-Date) - $os.LastBootUpTime).TotalSeconds)
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
$isAdmin = [bool]$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$isWinPe = [bool](Test-Path 'HKLM:\SYSTEM\CurrentControlSet\Control\MiniNT')
$load = if ($null -ne $cpu.LoadPercentage) { [double]$cpu.LoadPercentage } else { 0.0 }
$cores = if ($null -ne $cpu.NumberOfLogicalProcessors) { [uint32]$cpu.NumberOfLogicalProcessors } else { 0 }
[ordered]@{
  hostname = [string]$env:COMPUTERNAME
  osName = [string]$os.Caption
  osVersion = [string]$os.Version
  cpuName = ([string]$cpu.Name).Trim()
  cpuCores = $cores
  cpuLoadPercent = $load
  memoryTotalBytes = $totalBytes
  memoryUsedBytes = $usedBytes
  uptimeSeconds = $uptimeSec
  isElevated = $isAdmin
  isWinpe = $isWinPe
  sampledAtUtc = (Get-Date).ToUniversalTime().ToString('o')
} | ConvertTo-Json -Compress
"#;

/// Reads a fresh snapshot of host CPU, RAM, OS, uptime, and privilege status.
pub fn sample_system_telemetry() -> Result<SystemTelemetry, PortableOsError> {
    let stdout = run_readonly_powershell(READ_ONLY_TELEMETRY_SCRIPT, "telemetry")?;
    parse_telemetry_json(&stdout)
}

pub fn parse_telemetry_json(json: &str) -> Result<SystemTelemetry, PortableOsError> {
    serde_json::from_str(json.trim())
        .map_err(|err| PortableOsError::ParseError(format!("invalid telemetry JSON: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_telemetry_json() {
        let raw = r#"{
            "hostname": "WORKSTATION",
            "osName": "Microsoft Windows 11 Pro",
            "osVersion": "10.0.26100",
            "cpuName": "AMD Ryzen 7 7800X3D",
            "cpuCores": 16,
            "cpuLoadPercent": 14.5,
            "memoryTotalBytes": 34359738368,
            "memoryUsedBytes": 12884901888,
            "uptimeSeconds": 3600,
            "isElevated": false,
            "isWinpe": false,
            "sampledAtUtc": "2026-12-25T03:15:00Z"
        }"#;
        let t = parse_telemetry_json(raw).expect("valid telemetry");
        assert_eq!(t.hostname, "WORKSTATION");
        assert_eq!(t.cpu_cores, 16);
        assert_eq!(t.memory_total_bytes, 34_359_738_368);
        assert!(!t.is_elevated);
    }
}
