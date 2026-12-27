//! Windows 11 OOBE User Experience (`unattend.xml`) generator & Ventoy `auto_install` merger.
//!
//! Pure safe Rust (`unsafe_code = "forbid"`, zero new crates):
//! - Generates minimal, interactive-safe Microsoft `unattend.xml` (`urn:schemas-microsoft-com:unattend`)
//!   that NEVER touches `DiskConfiguration` (disk/edition selection remains manual in Windows Setup).
//! - Supports:
//!   1. **Remove requirement for an online Microsoft account**: sets `OOBE/HideOnlineAccountScreens=true`
//!      AND `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE\BypassNRO=1` during `specialize`
//!      (compatibility-tested / best-effort across Windows 11 builds; Microsoft may alter `BypassNRO` behavior).
//!   2. **Create a local account with username**: adds a local account (`Administrators` or standard
//!      `Users`), requiring either a non-empty password OR explicit `allow_blank_password = true`
//!      acknowledgement. Plaintext passwords are never logged or written to audit history.
//! - Used in both:
//!   - **Windows OS Deployment**: written atomically to `<OS>:\Windows\Panther\unattend.xml`.
//!   - **Multiboot USB Creation**: written to `<USB>:\ventoy\unattend\<safe_stem>.xml` and merged
//!     into `<USB>:\ventoy\ventoy.json` under `"auto_install"` (preserving all existing keys).

use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Write;
use std::path::Path;

const RESERVED_USERNAMES: &[&str] = &[
    "administrator",
    "guest",
    "defaultaccount",
    "wdagutilityaccount",
    "con",
    "prn",
    "aux",
    "nul",
    "com1",
    "com2",
    "com3",
    "com4",
    "com5",
    "com6",
    "com7",
    "com8",
    "com9",
    "lpt1",
    "lpt2",
    "lpt3",
    "lpt4",
    "lpt5",
    "lpt6",
    "lpt7",
    "lpt8",
    "lpt9",
];

/// Rufus-style Windows 11 User Experience options applied via `unattend.xml`.
/// Security note: plaintext passwords are NEVER persisted in logs or audit history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsOobeOptions {
    #[serde(default)]
    pub bypass_online_account: bool,
    #[serde(default)]
    pub local_account_username: Option<String>,
    /// Optional password for the created local account. Required unless `allow_blank_password` is `true`.
    #[serde(default)]
    pub local_account_password: Option<String>,
    /// `true` (default) adds the account to `Administrators`; `false` adds it to standard `Users`.
    #[serde(default)]
    pub account_is_admin: Option<bool>,
    /// Explicit acknowledgement required before generating a blank-password local account.
    #[serde(default)]
    pub allow_blank_password: bool,
}

impl WindowsOobeOptions {
    /// Returns `true` when at least one OOBE customization is requested.
    pub fn is_active(&self) -> bool {
        self.bypass_online_account
            || self
                .local_account_username
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }

    /// Returns a validated, trimmed username when provided (or `None` when omitted/blank).
    pub fn validated_username(&self) -> Result<Option<String>, PortableOsError> {
        match self.local_account_username.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(name) => validate_local_account_username(name).map(|s| Some(s.to_string())),
        }
    }
}

/// Validates a local Windows account username against Microsoft SAM naming rules.
pub fn validate_local_account_username(raw: &str) -> Result<&str, PortableOsError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(PortableOsError::InvalidInput(
            "Local account username cannot be empty.".to_string(),
        ));
    }
    if name.chars().count() > 20 {
        return Err(PortableOsError::InvalidInput(
            "Local account username must be 20 characters or fewer.".to_string(),
        ));
    }
    if name.ends_with('.') {
        return Err(PortableOsError::InvalidInput(
            "Local account username cannot end with a period (`.`).".to_string(),
        ));
    }
    if name.chars().all(|c| c == '.' || c.is_whitespace()) {
        return Err(PortableOsError::InvalidInput(
            "Local account username cannot consist only of spaces or periods.".to_string(),
        ));
    }
    if let Some(bad) = name.chars().find(|c| {
        c.is_control()
            || matches!(
                c,
                '\\' | '/'
                    | '['
                    | ']'
                    | ':'
                    | ';'
                    | '|'
                    | '='
                    | ','
                    | '+'
                    | '*'
                    | '?'
                    | '<'
                    | '>'
                    | '"'
                    | '@'
            )
    }) {
        return Err(PortableOsError::InvalidInput(format!(
            "Local account username contains disallowed character `{bad}`."
        )));
    }
    let lower = name.to_ascii_lowercase();
    if RESERVED_USERNAMES.contains(&lower.as_str()) {
        return Err(PortableOsError::InvalidInput(format!(
            "Local account username `{name}` is reserved by Windows."
        )));
    }
    Ok(name)
}

/// Escapes text safely for XML element content.
pub fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Generates a minimal, safe Microsoft `unattend.xml` string from `options`.
/// Returns `Ok(None)` when no OOBE options are active.
pub fn generate_oobe_unattend_xml(
    options: &WindowsOobeOptions,
) -> Result<Option<String>, PortableOsError> {
    let username = options.validated_username()?;
    if !options.bypass_online_account && username.is_none() {
        return Ok(None);
    }

    let mut passes = String::new();

    if options.bypass_online_account {
        passes.push_str(
            r#"  <settings pass="specialize">
    <component name="Microsoft-Windows-Deployment" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <RunSynchronous>
        <RunSynchronousCommand wcm:action="add">
          <Order>1</Order>
          <Description>Allow local account during Windows 11 OOBE (BypassNRO)</Description>
          <Path>reg.exe add "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\OOBE" /v BypassNRO /t REG_DWORD /d 1 /f</Path>
        </RunSynchronousCommand>
      </RunSynchronous>
    </component>
  </settings>
"#,
        );
    }

    let mut oobe_inner = String::new();
    if options.bypass_online_account || username.is_some() {
        oobe_inner.push_str("        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n");
    }
    if username.is_some() {
        oobe_inner.push_str("        <ProtectYourPC>3</ProtectYourPC>\n");
    }

    let user_block = if let Some(ref name) = username {
        let esc = xml_escape(name);
        let password_val = options
            .local_account_password
            .as_deref()
            .filter(|s| !s.is_empty());
        if password_val.is_none() && !options.allow_blank_password {
            return Err(PortableOsError::SafetyViolation(
                "Local account password is required unless blank password is explicitly acknowledged."
                    .to_string(),
            ));
        }
        let esc_password = password_val.map(xml_escape).unwrap_or_default();
        let group = if options.account_is_admin.unwrap_or(true) {
            "Administrators"
        } else {
            "Users"
        };
        format!(
            r#"      <UserAccounts>
        <LocalAccounts>
          <LocalAccount wcm:action="add">
            <Name>{esc}</Name>
            <DisplayName>{esc}</DisplayName>
            <Group>{group}</Group>
            <Password>
              <Value>{esc_password}</Value>
              <PlainText>true</PlainText>
            </Password>
          </LocalAccount>
        </LocalAccounts>
      </UserAccounts>
      <AutoLogon>
        <Enabled>false</Enabled>
      </AutoLogon>
"#
        )
    } else {
        String::new()
    };

    passes.push_str(&format!(
        r#"  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <OOBE>
{oobe_inner}      </OOBE>
{user_block}    </component>
  </settings>
"#
    ));

    Ok(Some(format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
{passes}</unattend>
"#
    )))
}

/// Atomically writes `unattend.xml` to `<os_root>\Windows\Panther\unattend.xml`.
/// Returns `Ok(None)` if `options` has no active customizations.
pub fn write_panther_unattend(
    os_root: &Path,
    options: &WindowsOobeOptions,
) -> Result<Option<String>, PortableOsError> {
    let Some(xml) = generate_oobe_unattend_xml(options)? else {
        return Ok(None);
    };
    let panther_dir = os_root.join("Windows").join("Panther");
    fs::create_dir_all(&panther_dir).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "Failed creating `{}` for unattend.xml: {e}",
            panther_dir.display()
        ))
    })?;
    let target = panther_dir.join("unattend.xml");
    let stage = panther_dir.join("unattend.xml.xivig-tmp");
    let mut f = fs::File::create(&stage).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "Failed creating staged `{}`: {e}",
            stage.display()
        ))
    })?;
    f.write_all(xml.as_bytes())
        .and_then(|_| f.flush())
        .and_then(|_| f.sync_all())
        .map_err(|e| {
            let _ = fs::remove_file(&stage);
            PortableOsError::StorageReadError(format!("Failed writing staged unattend.xml: {e}"))
        })?;
    drop(f);
    fs::rename(&stage, &target).map_err(|e| {
        let _ = fs::remove_file(&stage);
        PortableOsError::StorageReadError(format!("Failed committing `{}`: {e}", target.display()))
    })?;
    Ok(Some(target.to_string_lossy().to_string()))
}

/// Sanitizes an ISO filename stem into a safe `ventoy/unattend/<stem>.xml` filename.
pub fn safe_unattend_filename(iso_file_name: &str) -> String {
    let stem = Path::new(iso_file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("windows-oobe");
    let mut safe: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    safe = safe.trim_matches('-').to_string();
    if safe.is_empty() {
        safe = "windows-oobe".to_string();
    }
    if safe.len() > 64 {
        safe.truncate(64);
    }
    format!("{safe}.xml")
}

/// Safely merges or updates a Ventoy `auto_install` entry in `ventoy.json` while preserving
/// all existing theme, control, menu_alias, and unrelated `auto_install` entries.
pub fn merge_ventoy_auto_install_json(
    existing_raw: &str,
    iso_rel_path: &str,
    template_rel_path: &str,
) -> Result<String, PortableOsError> {
    let normalized_iso = if iso_rel_path.starts_with('/') {
        iso_rel_path.to_string()
    } else {
        format!("/{iso_rel_path}")
    };
    let normalized_tpl = if template_rel_path.starts_with('/') {
        template_rel_path.to_string()
    } else {
        format!("/{template_rel_path}")
    };

    let mut root: Value = if existing_raw.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(existing_raw).map_err(|e| {
            PortableOsError::ParseError(format!("Existing ventoy.json is invalid JSON: {e}"))
        })?
    };

    let obj = root.as_object_mut().ok_or_else(|| {
        PortableOsError::ParseError("Existing ventoy.json root must be a JSON object.".to_string())
    })?;

    let new_entry = json!({
        "image": normalized_iso,
        "template": [normalized_tpl],
        "autosel": 1
    });

    let arr = obj
        .entry("auto_install".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let list = arr.as_array_mut().ok_or_else(|| {
        PortableOsError::ParseError(
            "Existing ventoy.json `auto_install` field must be an array.".to_string(),
        )
    })?;

    if let Some(existing) = list.iter_mut().find(|item| {
        item.get("image")
            .and_then(Value::as_str)
            .is_some_and(|p| p.eq_ignore_ascii_case(&normalized_iso))
    }) {
        *existing = new_entry;
    } else {
        list.push(new_entry);
    }

    serde_json::to_string_pretty(&root).map_err(|e| {
        PortableOsError::ParseError(format!("Failed serializing updated ventoy.json: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_windows_usernames_strictly() {
        assert!(validate_local_account_username("Alex").is_ok());
        assert!(validate_local_account_username("Admin_PC-1").is_ok());
        assert!(validate_local_account_username("Administrator").is_err());
        assert!(validate_local_account_username("CON").is_err());
        assert!(validate_local_account_username("bad/name").is_err());
        assert!(validate_local_account_username("bad<script>").is_err());
        assert!(validate_local_account_username("trailing.").is_err());
        assert!(validate_local_account_username("a".repeat(21).as_str()).is_err());
        assert!(validate_local_account_username("   ").is_err());
    }

    #[test]
    fn generates_xml_for_bypass_only_and_local_account() {
        assert!(generate_oobe_unattend_xml(&WindowsOobeOptions::default())
            .unwrap()
            .is_none());

        let bypass_only = WindowsOobeOptions {
            bypass_online_account: true,
            ..WindowsOobeOptions::default()
        };
        let xml1 = generate_oobe_unattend_xml(&bypass_only).unwrap().unwrap();
        assert!(xml1.contains("BypassNRO"));
        assert!(xml1.contains("<HideOnlineAccountScreens>true</HideOnlineAccountScreens>"));
        assert!(!xml1.contains("<LocalAccounts>"));
        assert!(!xml1.contains("DiskConfiguration"));

        // Blank password without explicit opt-in MUST fail closed.
        let unsafe_blank = WindowsOobeOptions {
            bypass_online_account: true,
            local_account_username: Some("Alex".to_string()),
            ..WindowsOobeOptions::default()
        };
        assert!(matches!(
            generate_oobe_unattend_xml(&unsafe_blank),
            Err(PortableOsError::SafetyViolation(_))
        ));

        // Explicit password + XML escaping + standard Users group works cleanly.
        let secured = WindowsOobeOptions {
            bypass_online_account: true,
            local_account_username: Some("Alex&Co".to_string()),
            local_account_password: Some("P@ss<w0rd>&1".to_string()),
            account_is_admin: Some(false),
            allow_blank_password: false,
        };
        let xml2 = generate_oobe_unattend_xml(&secured).unwrap().unwrap();
        assert!(xml2.contains("<Name>Alex&amp;Co</Name>"));
        assert!(xml2.contains("<Value>P@ss&lt;w0rd&gt;&amp;1</Value>"));
        assert!(xml2.contains("<Group>Users</Group>"));
        assert!(xml2.contains("BypassNRO"));

        // Explicit blank-password acknowledgement still works when user intentionally opts in.
        let ack_blank = WindowsOobeOptions {
            bypass_online_account: false,
            local_account_username: Some("Alex".to_string()),
            allow_blank_password: true,
            ..WindowsOobeOptions::default()
        };
        let xml3 = generate_oobe_unattend_xml(&ack_blank).unwrap().unwrap();
        assert!(xml3.contains("<Group>Administrators</Group>"));
        assert!(xml3.contains("<Value></Value>"));
    }

    #[test]
    fn merges_ventoy_auto_install_without_clobbering_theme() {
        let existing = r#"{
  "control": [{ "VTOY_DEFAULT_MENU_MODE": "0" }],
  "theme": { "file": "/ventoy/theme/XIVIG/theme.txt" },
  "auto_install": [
    { "image": "/XIVIG/Windows-Installers/Other.iso", "template": ["/ventoy/unattend/Other.xml"], "autosel": 1 }
  ]
}"#;
        let merged = merge_ventoy_auto_install_json(
            existing,
            "/XIVIG/Windows-Installers/Win11.iso",
            "/ventoy/unattend/Win11.xml",
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(parsed["theme"]["file"], "/ventoy/theme/XIVIG/theme.txt");
        assert_eq!(parsed["auto_install"].as_array().unwrap().len(), 2);

        // Updating existing image replaces it instead of duplicating.
        let updated = merge_ventoy_auto_install_json(
            &merged,
            "/XIVIG/Windows-Installers/Win11.iso",
            "/ventoy/unattend/Win11-new.xml",
        )
        .unwrap();
        let parsed2: Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(parsed2["auto_install"].as_array().unwrap().len(), 2);
        assert_eq!(
            parsed2["auto_install"][1]["template"][0],
            "/ventoy/unattend/Win11-new.xml"
        );
    }

    #[test]
    fn writes_panther_unattend_atomically_in_temp_dir() {
        let tmp = std::env::temp_dir().join(format!(
            "xivig-oobe-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let opts = WindowsOobeOptions {
            bypass_online_account: true,
            local_account_username: Some("XivigUser".to_string()),
            local_account_password: Some("StrongPass!9".to_string()),
            account_is_admin: Some(true),
            allow_blank_password: false,
        };
        let written = write_panther_unattend(&tmp, &opts).unwrap().unwrap();
        let content = fs::read_to_string(&written).unwrap();
        assert!(content.contains("<Name>XivigUser</Name>"));
        assert!(!tmp
            .join("Windows")
            .join("Panther")
            .join("unattend.xml.xivig-tmp")
            .exists());
        let _ = fs::remove_dir_all(&tmp);
    }
}
