//! Windows install media, WIM/ESD/SWM, and edition inspector (Phase 3 — Topic 19).

use portableos_errors::PortableOsError;
use portableos_models::{CpuArchitecture, ImageEdition};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const WIM_MAGIC: &[u8; 8] = b"MSWIM\0\0\0";
const MAX_WIM_XML_BYTES: u64 = 8 * 1024 * 1024;
const WIM_TAIL_SCAN_BYTES: u64 = 2 * 1024 * 1024;

fn extract_xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    Some(rest[..end].trim())
}

fn unescape_xml_minimal(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Parses the embedded UTF-16LE `<WIM><IMAGE INDEX="...">...</IMAGE></WIM>` XML metadata
/// directly without invoking `Dism.exe` (works identically unelevated and elevated).
pub fn parse_wim_xml_editions(xml: &str) -> Result<Vec<ImageEdition>, PortableOsError> {
    let mut editions = Vec::new();
    let mut cursor = xml;
    while let Some(img_start) = cursor.find("<IMAGE INDEX=\"") {
        let after_prefix = &cursor[img_start + "<IMAGE INDEX=\"".len()..];
        let Some(quote_end) = after_prefix.find('"') else {
            break;
        };
        let index = after_prefix[..quote_end].trim().parse::<u32>().ok();
        let Some(close_pos) = after_prefix.find("</IMAGE>") else {
            break;
        };
        let body = &after_prefix[..close_pos];
        cursor = &after_prefix[close_pos + "</IMAGE>".len()..];

        let Some(idx) = index else {
            continue;
        };
        let name = extract_xml_tag(body, "NAME")
            .or_else(|| extract_xml_tag(body, "DISPLAYNAME"))
            .map(unescape_xml_minimal)
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let description = extract_xml_tag(body, "DESCRIPTION")
            .or_else(|| extract_xml_tag(body, "DISPLAYDESCRIPTION"))
            .map(unescape_xml_minimal)
            .unwrap_or_else(|| name.clone());
        let expanded_size_bytes = extract_xml_tag(body, "TOTALBYTES")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let architecture = match extract_xml_tag(body, "ARCH") {
            Some("0") => CpuArchitecture::X86,
            Some("9") => CpuArchitecture::X64,
            Some("12") => CpuArchitecture::Arm64,
            _ => CpuArchitecture::Unknown,
        };
        let version = extract_xml_tag(body, "VERSION").and_then(|ver| {
            let major = extract_xml_tag(ver, "MAJOR")?;
            let minor = extract_xml_tag(ver, "MINOR")?;
            let build = extract_xml_tag(ver, "BUILD")?;
            let sp = extract_xml_tag(ver, "SPBUILD");
            Some(match sp {
                Some(s) if !s.is_empty() => format!("{major}.{minor}.{build}.{s}"),
                _ => format!("{major}.{minor}.{build}"),
            })
        });

        editions.push(ImageEdition {
            index: idx,
            name,
            description,
            architecture,
            expanded_size_bytes,
            version,
        });
    }

    if editions.is_empty() {
        return Err(PortableOsError::ParseError(
            "No Windows image editions found in WIM XML metadata".to_string(),
        ));
    }
    Ok(editions)
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_start_matches('\u{FEFF}')
        .to_string()
}

/// Reads and parses the embedded XML edition metadata directly from a `.wim`, `.esd`, or `.swm`
/// file in pure Rust (read-only, zero elevation, zero `Dism.exe` Error 740).
pub fn read_wim_xml_from_file(path: &Path) -> Result<Vec<ImageEdition>, PortableOsError> {
    let mut file = File::open(path).map_err(|e| {
        PortableOsError::StorageReadError(format!(
            "failed to open WIM/ESD `{}`: {e}",
            path.display()
        ))
    })?;
    let file_len = file
        .metadata()
        .map_err(|e| PortableOsError::StorageReadError(format!("failed to stat WIM/ESD: {e}")))?
        .len();

    let mut header = [0u8; 96];
    if file_len >= 96 && file.read_exact(&mut header).is_ok() && &header[..8] == WIM_MAGIC {
        // RESHDR_DISK_SHORT for rhXmlData sits at header offset 72..96:
        // lower 56 bits of [72..80] = compressed/stored size, [80..88] = byte offset.
        let xml_size = u64::from_le_bytes([
            header[72], header[73], header[74], header[75], header[76], header[77], header[78],
            header[79],
        ]) & 0x00FF_FFFF_FFFF_FFFF;
        let xml_offset = u64::from_le_bytes([
            header[80], header[81], header[82], header[83], header[84], header[85], header[86],
            header[87],
        ]);
        if xml_size > 0
            && xml_size <= MAX_WIM_XML_BYTES
            && xml_offset
                .checked_add(xml_size)
                .is_some_and(|end| end <= file_len)
        {
            let mut buf = vec![0u8; xml_size as usize];
            if file.seek(SeekFrom::Start(xml_offset)).is_ok() && file.read_exact(&mut buf).is_ok() {
                let xml = decode_utf16le(&buf);
                if let Ok(editions) = parse_wim_xml_editions(&xml) {
                    return Ok(editions);
                }
            }
        }
    }

    // Fallback: scan the last 2 MiB for `<WIM>...<IMAGE ...></WIM>` (handles odd headers).
    let tail_len = file_len.min(WIM_TAIL_SCAN_BYTES);
    let mut tail = vec![0u8; tail_len as usize];
    file.seek(SeekFrom::End(-(tail_len as i64))).map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to seek WIM/ESD tail: {e}"))
    })?;
    file.read_exact(&mut tail).map_err(|e| {
        PortableOsError::StorageReadError(format!("failed to read WIM/ESD tail: {e}"))
    })?;
    let text = decode_utf16le(&tail);
    let start = text.find("<WIM>").ok_or_else(|| {
        PortableOsError::ParseError("WIM XML header `<WIM>` not found in file".to_string())
    })?;
    let xml = match text[start..].find("</WIM>") {
        Some(end) => &text[start..start + end + "</WIM>".len()],
        None => &text[start..],
    };
    parse_wim_xml_editions(xml)
}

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
    fn parses_real_esd_wim_xml_metadata_without_dism() {
        let xml = r#"<WIM><IMAGE INDEX="1"><TOTALBYTES>36196433084</TOTALBYTES><WINDOWS><ARCH>9</ARCH><VERSION><MAJOR>10</MAJOR><MINOR>0</MINOR><BUILD>26100</BUILD><SPBUILD>6584</SPBUILD></VERSION></WINDOWS><NAME>Windows 11 Pro</NAME><DESCRIPTION>Windows 11 Pro</DESCRIPTION></IMAGE></WIM>"#;
        let editions = parse_wim_xml_editions(xml).expect("parses WIM XML");
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].index, 1);
        assert_eq!(editions[0].name, "Windows 11 Pro");
        assert_eq!(editions[0].architecture, CpuArchitecture::X64);
        assert_eq!(editions[0].expanded_size_bytes, 36_196_433_084);
        assert_eq!(editions[0].version.as_deref(), Some("10.0.26100.6584"));
    }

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
