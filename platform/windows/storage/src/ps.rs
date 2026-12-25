//! Zero-window, absolute-path Windows PowerShell 5.1 runner using UTF-16LE `-EncodedCommand`.
//! Prevents PATH issues, console window flashes, and newline/quote parsing bugs.

use portableos_errors::PortableOsError;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SYSTEM_POWERSHELL: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";

/// Minimal RFC 4648 base64 encoder (zero extra dependencies, zero `unsafe`).
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Encodes a PowerShell script as UTF-16LE base64 for `-EncodedCommand`.
pub fn encode_powershell_script(script: &str) -> String {
    let wrapped = format!("$ProgressPreference = 'SilentlyContinue'\n{script}");
    let utf16_bytes: Vec<u8> = wrapped
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64_encode(&utf16_bytes)
}

/// Runs a fixed read-only PowerShell script cleanly and returns trimmed UTF-8 stdout.
pub fn run_readonly_powershell(script: &str, label: &str) -> Result<String, PortableOsError> {
    let encoded = encode_powershell_script(script);
    let executable = if std::path::Path::new(SYSTEM_POWERSHELL).exists() {
        SYSTEM_POWERSHELL
    } else {
        "powershell.exe"
    };

    let mut cmd = Command::new(executable);
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &encoded,
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output().map_err(|err| {
        PortableOsError::StorageReadError(format!("failed to launch {label} query: {err}"))
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PortableOsError::StorageReadError(format!(
            "{label} query exited with {}: {}",
            output.status,
            stderr.trim()
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64_rfc4648() {
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert_eq!(base64_encode(b"M"), "TQ==");
    }
}
