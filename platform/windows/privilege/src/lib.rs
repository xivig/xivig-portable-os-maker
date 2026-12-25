//! Restricted privileged operations allowlist for Windows worker boundary
//! (Safety Rules 7 & 8).

use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};

/// Exhaustive allowlist of binaries permitted inside the privileged Windows worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AllowedBinary {
    DiskPart,
    Dism,
    BcdBoot,
    ReAgentC,
    Robocopy,
}

impl AllowedBinary {
    pub fn from_program_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "diskpart.exe" => Some(Self::DiskPart),
            "dism.exe" => Some(Self::Dism),
            "bcdboot.exe" => Some(Self::BcdBoot),
            "reagentc.exe" => Some(Self::ReAgentC),
            "robocopy.exe" => Some(Self::Robocopy),
            _ => None,
        }
    }
}

/// Validates that a requested command targets an allowlisted binary with safe arguments.
pub fn validate_privileged_invocation(
    program: &str,
    args: &[String],
) -> Result<AllowedBinary, PortableOsError> {
    let binary = AllowedBinary::from_program_name(program).ok_or_else(|| {
        PortableOsError::SafetyViolation(format!(
            "Program `{program}` is NOT in the privileged worker allowlist"
        ))
    })?;

    for arg in args {
        if arg.contains('\0') || arg.contains('\n') || arg.contains('\r') {
            return Err(PortableOsError::SafetyViolation(
                "Control characters are forbidden in privileged command arguments".to_string(),
            ));
        }
    }

    Ok(binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_explicitly_allowlisted_windows_binaries() {
        assert_eq!(
            validate_privileged_invocation("dism.exe", &["/Apply-Image".to_string()]).unwrap(),
            AllowedBinary::Dism
        );
        assert_eq!(
            validate_privileged_invocation("robocopy.exe", &[]).unwrap(),
            AllowedBinary::Robocopy
        );
        assert!(validate_privileged_invocation("cmd.exe", &["/c".to_string()]).is_err());
        assert!(validate_privileged_invocation("powershell.exe", &[]).is_err());
    }

    #[test]
    fn rejects_newline_injection_in_args() {
        let res = validate_privileged_invocation("dism.exe", &["/Verify\nformat c:".to_string()]);
        assert!(matches!(res, Err(PortableOsError::SafetyViolation(_))));
    }
}
