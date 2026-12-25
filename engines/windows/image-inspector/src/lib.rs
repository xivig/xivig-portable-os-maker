//! Windows install media, WIM/ESD/SWM, and edition inspector (Phase 3 — Topic 19).

use portableos_errors::PortableOsError;
use portableos_models::{CpuArchitecture, ImageEdition};

/// Parses plain-text output from `DISM /Get-WimInfo /WimFile:<path>` into structured editions.
pub fn parse_dism_wim_info(output: &str) -> Result<Vec<ImageEdition>, PortableOsError> {
    let mut editions = Vec::new();
    let mut index: Option<u32> = None;
    let mut name = String::new();
    let mut description = String::new();
    let mut size_bytes: u64 = 0;

    let flush = |editions: &mut Vec<ImageEdition>,
                 index: &mut Option<u32>,
                 name: &mut String,
                 description: &mut String,
                 size_bytes: &mut u64| {
        if let Some(idx) = index.take() {
            let trimmed_name = name.trim().to_string();
            if !trimmed_name.is_empty() {
                editions.push(ImageEdition {
                    index: idx,
                    name: trimmed_name,
                    description: description.trim().to_string(),
                    architecture: CpuArchitecture::Unknown,
                    expanded_size_bytes: *size_bytes,
                    version: None,
                });
            }
        }
        name.clear();
        description.clear();
        *size_bytes = 0;
    };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if let Some(val) = line.strip_prefix("Index :") {
            flush(
                &mut editions,
                &mut index,
                &mut name,
                &mut description,
                &mut size_bytes,
            );
            index = val.trim().parse::<u32>().ok();
        } else if let Some(val) = line.strip_prefix("Name :") {
            name = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("Description :") {
            description = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("Size :") {
            let digits: String = val
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == ',')
                .filter(|c| c.is_ascii_digit())
                .collect();
            size_bytes = digits.parse::<u64>().unwrap_or(0);
        }
    }

    flush(
        &mut editions,
        &mut index,
        &mut name,
        &mut description,
        &mut size_bytes,
    );

    if editions.is_empty() {
        return Err(PortableOsError::ParseError(
            "No Windows image editions found in DISM output".to_string(),
        ));
    }

    Ok(editions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiple_editions_from_dism_output() {
        let sample = r#"
Deployment Image Servicing and Management tool
Version: 10.0.26100.1

Details for image : sources\install.wim

Index : 1
Name : Windows 11 Home
Description : Windows 11 Home
Size : 19,800,123,456 bytes

Index : 6
Name : Windows 11 Pro
Description : Windows 11 Pro
Size : 21,400,654,321 bytes
The operation completed successfully.
"#;

        let editions = parse_dism_wim_info(sample).expect("parses DISM editions");
        assert_eq!(editions.len(), 2);
        assert_eq!(editions[0].index, 1);
        assert_eq!(editions[0].name, "Windows 11 Home");
        assert_eq!(editions[0].expanded_size_bytes, 19_800_123_456);
        assert_eq!(editions[1].index, 6);
        assert_eq!(editions[1].name, "Windows 11 Pro");
    }
}
