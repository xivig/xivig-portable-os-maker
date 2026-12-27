//! Isolated, audited Win32 `DeviceIoControl` identity probe for already-opened raw disk handles.
//!
//! Security boundary:
//! - Every other crate in the Xivig workspace keeps `unsafe_code = "forbid"`.
//! - This single small, zero-dependency crate encapsulates all `unsafe` calls needed to query
//!   device number, capacity, logical/physical sector geometry, serial number, and GPT Disk ID
//!   (or MBR signature) **directly from an already-opened `std::fs::File` handle**.
//! - Returns structured errors rather than panicking or silently defaulting.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::all)]

use std::fs::File;

/// Reparse tag for Windows AppX/MSIX execution alias stubs (`IO_REPARSE_TAG_APPEXEC_LINK`).
pub const IO_REPARSE_TAG_APPEXEC_LINK: u32 = 0x8000_001B;

/// Reparse-point attributes read directly from directory metadata (`FindFirstFileW`) without
/// opening or following the target object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathReparseInfo {
    pub is_dir: bool,
    pub is_reparse_point: bool,
    pub reparse_tag: Option<u32>,
}

impl PathReparseInfo {
    /// Returns `true` only when the object is a non-directory reparse point carrying
    /// `IO_REPARSE_TAG_APPEXEC_LINK` (`0x8000_001B`).
    pub fn is_appexec_link_stub(&self) -> bool {
        !self.is_dir
            && self.is_reparse_point
            && self.reparse_tag == Some(IO_REPARSE_TAG_APPEXEC_LINK)
    }
}

/// Hardware identity and geometry read directly from an opened physical-disk handle.
///
/// `physical_sector_size` is explicitly `Option<u64>`: when Windows cannot report an
/// authoritative physical sector size via `StorageAccessAlignmentProperty`, this crate
/// returns `None` rather than silently substituting `logical_sector_size` (which would
/// misreport 512e drives as 512n).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedDiskIdentity {
    pub device_number: u32,
    pub capacity_bytes: u64,
    pub logical_sector_size: u64,
    pub physical_sector_size: Option<u64>,
    pub serial_number: Option<String>,
    pub gpt_disk_id: Option<String>,
    pub mbr_signature: Option<u32>,
}

/// Normalizes a hardware serial string by trimming whitespace and ASCII control chars.
pub fn normalize_serial(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Formats a 16-byte Windows mixed-endian GUID into lowercase `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`.
pub fn format_windows_guid(bytes: [u8; 16]) -> String {
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{{{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Reads a bounded NUL-terminated ASCII string from a `STORAGE_DEVICE_DESCRIPTOR` buffer.
pub fn read_c_string_at(buf: &[u8], offset: usize) -> Option<String> {
    if offset == 0 || offset >= buf.len() {
        return None;
    }
    let slice = &buf[offset..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let text = String::from_utf8_lossy(&slice[..end]);
    normalize_serial(&text)
}

#[cfg(windows)]
mod win {
    use super::{format_windows_guid, read_c_string_at, OpenedDiskIdentity, PathReparseInfo};
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;

    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
    const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x0000_0007;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
    const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
    const IOCTL_DISK_GET_DRIVE_LAYOUT_EX: u32 = 0x0007_0050;

    const STORAGE_DEVICE_PROPERTY: u32 = 0;
    const STORAGE_ACCESS_ALIGNMENT_PROPERTY: u32 = 6;
    const PROPERTY_STANDARD_QUERY: u32 = 0;

    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            h_device: *mut c_void,
            dw_io_control_code: u32,
            lp_in_buffer: *const c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;

        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn GetFileInformationByHandle(
            h_file: *mut c_void,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    #[repr(C)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    struct ByHandleFileInformation {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        dw_volume_serial_number: u32,
        n_file_size_high: u32,
        n_file_size_low: u32,
        n_number_of_links: u32,
        n_file_index_high: u32,
        n_file_index_low: u32,
    }

    /// Opens `path` with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` (never
    /// following symlinks/reparse points) and reads attributes + `ReparseTag` directly from the
    /// opened handle via `GetFileInformationByHandle` and `FSCTL_GET_REPARSE_POINT`.
    pub(super) fn probe_path_reparse_info(path: &str) -> Result<PathReparseInfo, String> {
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated UTF-16 and `CreateFileW` requests only attribute read
        // access without following reparse points. Handle is closed before returning.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ_WRITE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(format!(
                "CreateFileW(OPEN_REPARSE_POINT) failed for `{path}`: {}",
                std::io::Error::last_os_error()
            ));
        }

        let mut file_info = std::mem::MaybeUninit::<ByHandleFileInformation>::zeroed();
        // SAFETY: `handle` is valid and `file_info` is writable storage for `BY_HANDLE_FILE_INFORMATION`.
        let ok = unsafe { GetFileInformationByHandle(handle, file_info.as_mut_ptr()) };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: `handle` was successfully opened above and is closed once here.
            unsafe { CloseHandle(handle) };
            return Err(format!(
                "GetFileInformationByHandle failed for `{path}`: {err}"
            ));
        }
        // SAFETY: `GetFileInformationByHandle` returned non-zero so `file_info` is initialized.
        let attrs = unsafe { file_info.assume_init().dw_file_attributes };
        let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
        let is_reparse_point = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

        let reparse_tag = if is_reparse_point {
            // `MAXIMUM_REPARSE_DATA_BUFFER_SIZE` is 16 KiB; first 4 bytes are `ReparseTag` (`ULONG`).
            let mut buf = vec![0u8; 16 * 1024];
            let mut returned: u32 = 0;
            // SAFETY: `handle` is valid, `buf` is uniquely owned writable storage of `buf.len()`.
            let rc = unsafe {
                DeviceIoControl(
                    handle,
                    FSCTL_GET_REPARSE_POINT,
                    std::ptr::null(),
                    0,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            // SAFETY: `handle` is closed exactly once before returning.
            unsafe { CloseHandle(handle) };
            if rc == 0 || returned < 4 {
                return Err(format!(
                    "FSCTL_GET_REPARSE_POINT failed for `{path}`: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Some(u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]))
        } else {
            // SAFETY: `handle` is closed exactly once before returning.
            unsafe { CloseHandle(handle) };
            None
        };

        Ok(PathReparseInfo {
            is_dir,
            is_reparse_point,
            reparse_tag,
        })
    }

    #[repr(C)]
    #[derive(Default)]
    struct StorageDeviceNumber {
        device_type: u32,
        device_number: u32,
        partition_number: u32,
    }

    #[repr(C)]
    struct StoragePropertyQuery {
        property_id: u32,
        query_type: u32,
        additional_parameters: [u8; 4],
    }

    #[repr(C)]
    #[derive(Default)]
    struct StorageAccessAlignmentDescriptor {
        version: u32,
        size: u32,
        bytes_per_cache_line: u32,
        bytes_offset_for_cache_alignment: u32,
        bytes_per_logical_sector: u32,
        bytes_per_physical_sector: u32,
        bytes_offset_for_sector_alignment: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct GetLengthInformation {
        length: i64,
    }

    fn ioctl_out(
        handle: *mut c_void,
        code: u32,
        in_buf: Option<(&[u8], usize)>,
        out_buf: &mut [u8],
    ) -> Result<usize, std::io::Error> {
        let mut returned: u32 = 0;
        let (in_ptr, in_len) = match in_buf {
            Some((slice, len)) => (slice.as_ptr() as *const c_void, len as u32),
            None => (std::ptr::null(), 0),
        };
        // SAFETY: `handle` comes from a live borrowed `&File`, `in_ptr`/`in_len` and
        // `out_buf` point to valid initialized Rust buffers for the duration of the synchronous
        // (`lp_overlapped == null`) call, and `returned` is a valid stack `u32`.
        let ok = unsafe {
            DeviceIoControl(
                handle,
                code,
                in_ptr,
                in_len,
                out_buf.as_mut_ptr() as *mut c_void,
                out_buf.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(returned as usize)
    }

    pub fn query_opened_disk_identity(file: &File) -> Result<OpenedDiskIdentity, String> {
        let handle = file.as_raw_handle();

        // 1. Physical device number (mandatory).
        let mut dev_num_bytes = [0u8; std::mem::size_of::<StorageDeviceNumber>()];
        let n = ioctl_out(
            handle,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            None,
            &mut dev_num_bytes,
        )
        .map_err(|e| format!("IOCTL_STORAGE_GET_DEVICE_NUMBER failed on opened handle: {e}"))?;
        if n < 8 {
            return Err("IOCTL_STORAGE_GET_DEVICE_NUMBER returned truncated buffer.".to_string());
        }
        let device_number = u32::from_ne_bytes([
            dev_num_bytes[4],
            dev_num_bytes[5],
            dev_num_bytes[6],
            dev_num_bytes[7],
        ]);

        // 2. Exact capacity in bytes (mandatory).
        let mut len_bytes = [0u8; std::mem::size_of::<GetLengthInformation>()];
        let n = ioctl_out(handle, IOCTL_DISK_GET_LENGTH_INFO, None, &mut len_bytes)
            .map_err(|e| format!("IOCTL_DISK_GET_LENGTH_INFO failed on opened handle: {e}"))?;
        if n < 8 {
            return Err("IOCTL_DISK_GET_LENGTH_INFO returned truncated buffer.".to_string());
        }
        let raw_len = i64::from_ne_bytes(len_bytes);
        if raw_len <= 0 {
            return Err(format!(
                "Opened handle reported non-positive capacity ({raw_len} bytes)."
            ));
        }
        let capacity_bytes = raw_len as u64;

        // 3. Logical and physical sector sizes via StorageAccessAlignmentProperty (fallback to geometry).
        let align_query = StoragePropertyQuery {
            property_id: STORAGE_ACCESS_ALIGNMENT_PROPERTY,
            query_type: PROPERTY_STANDARD_QUERY,
            additional_parameters: [0; 4],
        };
        let align_q_bytes = [
            align_query.property_id.to_ne_bytes(),
            align_query.query_type.to_ne_bytes(),
            align_query.additional_parameters,
        ]
        .concat();
        let mut align_out = [0u8; std::mem::size_of::<StorageAccessAlignmentDescriptor>()];
        let (mut logical_sector_size, physical_sector_size) = match ioctl_out(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&align_q_bytes, align_q_bytes.len())),
            &mut align_out,
        ) {
            Ok(bytes) if bytes >= 24 => {
                let logical = u32::from_ne_bytes([
                    align_out[16],
                    align_out[17],
                    align_out[18],
                    align_out[19],
                ]) as u64;
                let physical = u32::from_ne_bytes([
                    align_out[20],
                    align_out[21],
                    align_out[22],
                    align_out[23],
                ]) as u64;
                (logical, (physical > 0).then_some(physical))
            }
            _ => (0, None),
        };

        if logical_sector_size == 0 {
            let mut geom_out = [0u8; 64];
            let bytes = ioctl_out(
                handle,
                IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
                None,
                &mut geom_out,
            )
            .map_err(|e| {
                format!("IOCTL_DISK_GET_DRIVE_GEOMETRY_EX failed on opened handle: {e}")
            })?;
            if bytes >= 24 {
                logical_sector_size =
                    u32::from_ne_bytes([geom_out[20], geom_out[21], geom_out[22], geom_out[23]])
                        as u64;
                // NOTE: Do NOT substitute `logical_sector_size` for `physical_sector_size`:
                // `DISK_GEOMETRY_EX` does not provide authoritative physical sector size (e.g. 512e).
            }
        }
        if logical_sector_size == 0 {
            return Err("Could not determine logical sector size from opened handle.".to_string());
        }

        // 4. Serial number via StorageDeviceProperty (best-effort; USB bridges may omit it).
        let dev_query = StoragePropertyQuery {
            property_id: STORAGE_DEVICE_PROPERTY,
            query_type: PROPERTY_STANDARD_QUERY,
            additional_parameters: [0; 4],
        };
        let dev_q_bytes = [
            dev_query.property_id.to_ne_bytes(),
            dev_query.query_type.to_ne_bytes(),
            dev_query.additional_parameters,
        ]
        .concat();
        let mut desc_out = vec![0u8; 1024];
        let serial_number = match ioctl_out(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&dev_q_bytes, dev_q_bytes.len())),
            &mut desc_out,
        ) {
            Ok(bytes) if bytes >= 28 => {
                let off =
                    u32::from_ne_bytes([desc_out[24], desc_out[25], desc_out[26], desc_out[27]])
                        as usize;
                read_c_string_at(&desc_out[..bytes], off)
            }
            _ => None,
        };

        // 5. Partition layout identity: GPT Disk GUID or MBR signature (best-effort).
        let mut layout_out = vec![0u8; 4096];
        let (gpt_disk_id, mbr_signature) = match ioctl_out(
            handle,
            IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
            None,
            &mut layout_out,
        ) {
            Ok(bytes) if bytes >= 24 => {
                let style = u32::from_ne_bytes([
                    layout_out[0],
                    layout_out[1],
                    layout_out[2],
                    layout_out[3],
                ]);
                match style {
                    0 => {
                        let sig = u32::from_ne_bytes([
                            layout_out[8],
                            layout_out[9],
                            layout_out[10],
                            layout_out[11],
                        ]);
                        (None, Some(sig))
                    }
                    1 => {
                        let mut g = [0u8; 16];
                        g.copy_from_slice(&layout_out[8..24]);
                        (Some(format_windows_guid(g)), None)
                    }
                    _ => (None, None),
                }
            }
            _ => (None, None),
        };

        Ok(OpenedDiskIdentity {
            device_number,
            capacity_bytes,
            logical_sector_size,
            physical_sector_size,
            serial_number,
            gpt_disk_id,
            mbr_signature,
        })
    }
}

/// Queries physical device identity and geometry directly from an **already-opened** `File` handle.
#[cfg(windows)]
pub fn query_opened_disk_identity(file: &File) -> Result<OpenedDiskIdentity, String> {
    win::query_opened_disk_identity(file)
}

#[cfg(not(windows))]
pub fn query_opened_disk_identity(_file: &File) -> Result<OpenedDiskIdentity, String> {
    Err("Opened-handle DeviceIoControl identity queries are supported only on Windows.".to_string())
}

/// Probes directory-entry attributes and reparse tag for `path` without opening or following it.
#[cfg(windows)]
pub fn probe_path_reparse_info(path: &str) -> Result<PathReparseInfo, String> {
    win::probe_path_reparse_info(path)
}

#[cfg(not(windows))]
pub fn probe_path_reparse_info(_path: &str) -> Result<PathReparseInfo, String> {
    Err("Reparse-tag probing is supported only on Windows.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_windows_mixed_endian_guid_and_reads_c_strings() {
        let bytes = [
            0x78, 0x56, 0x34, 0x12, 0x34, 0x12, 0x78, 0x56, 0x9a, 0xbc, 0xde, 0xf0, 0x11, 0x22,
            0x33, 0x44,
        ];
        assert_eq!(
            format_windows_guid(bytes),
            "{12345678-1234-5678-9abc-def011223344}"
        );

        let buf = b"0000\x00  ABC-1234\r\n\x00TRAILING";
        assert_eq!(read_c_string_at(buf, 5), Some("ABC-1234".to_string()));
        assert_eq!(read_c_string_at(buf, 0), None);
        assert_eq!(read_c_string_at(buf, 999), None);
    }

    #[cfg(windows)]
    #[test]
    fn rejects_non_disk_regular_file_handle_cleanly() {
        let tmp = std::env::temp_dir().join("xivig-raw-handle-id-regular-test.tmp");
        std::fs::write(&tmp, b"not-a-disk").unwrap();
        let f = File::open(&tmp).unwrap();
        let res = query_opened_disk_identity(&f);
        drop(f);
        let info = probe_path_reparse_info(&tmp.to_string_lossy()).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(
            res.is_err(),
            "regular file handle must not pass disk IOCTL probe"
        );
        assert!(!info.is_dir);
        assert!(!info.is_reparse_point);
        assert!(!info.is_appexec_link_stub());

        let dir = std::env::temp_dir();
        let dir_info = probe_path_reparse_info(&dir.to_string_lossy()).unwrap();
        assert!(dir_info.is_dir);
        assert!(!dir_info.is_appexec_link_stub());

        assert!(probe_path_reparse_info(r"C:\nonexistent-xivig-reparse-probe-check").is_err());
    }
}
