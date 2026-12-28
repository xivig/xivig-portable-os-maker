//! GPT/MBR partition table parsing and filesystem classification (Phase 2 — Topics 11–13).

use portableos_models::{FilesystemType, PartitionStyle};

const MIB_BYTES: u64 = 1024 * 1024;
const MBR_SIGNATURE: [u8; 2] = [0x55, 0xAA];
const GPT_HEADER_MAGIC: &[u8; 8] = b"EFI PART";

/// Detects whether raw LBA0 (512 bytes) and LBA1 (512 bytes) describe GPT, MBR, or an uninitialized disk.
pub fn detect_partition_style(lba0: &[u8], lba1: &[u8]) -> PartitionStyle {
    if lba1.len() >= 8 && &lba1[0..8] == GPT_HEADER_MAGIC {
        return PartitionStyle::Gpt;
    }

    if lba0.len() >= 512 {
        let has_boot_sig = lba0[510..512] == MBR_SIGNATURE;
        if !has_boot_sig {
            return PartitionStyle::Uninitialized;
        }
        // Protective MBR uses partition type 0xEE in entry 0 (offset 446 + 4 = 450).
        if lba0[450] == 0xEE {
            return PartitionStyle::Gpt;
        }
        return PartitionStyle::Mbr;
    }

    PartitionStyle::Unknown
}

/// Normalizes Windows, macOS, Linux, and ARM/embedded filesystem strings into `FilesystemType`.
pub fn parse_filesystem(raw: &str) -> FilesystemType {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fat" | "fat16" | "fat12" => FilesystemType::Fat,
        "fat32" | "vfat" => FilesystemType::Fat32,
        "ntfs" => FilesystemType::Ntfs,
        "exfat" => FilesystemType::ExFat,
        "refs" => FilesystemType::Refs,
        "apfs" => FilesystemType::Apfs,
        "hfs+" | "hfsplus" | "hfs_plus" | "hfs" | "mac os extended" => FilesystemType::HfsPlus,
        "ext2" => FilesystemType::Ext2,
        "ext3" => FilesystemType::Ext3,
        "ext4" => FilesystemType::Ext4,
        "btrfs" => FilesystemType::Btrfs,
        "xfs" => FilesystemType::Xfs,
        "zfs" => FilesystemType::Zfs,
        "swap" | "linux-swap" | "linux_swap" => FilesystemType::Swap,
        "f2fs" => FilesystemType::F2fs,
        "squashfs" => FilesystemType::SquashFs,
        "raw" => FilesystemType::Raw,
        "none" | "unallocated" | "" => FilesystemType::Unallocated,
        _ => FilesystemType::Unknown,
    }
}

/// Checks whether a partition start offset is aligned to a 1 MiB boundary (standard for SSD/NVMe).
pub fn is_mib_aligned(offset_bytes: u64) -> bool {
    offset_bytes.is_multiple_of(MIB_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_gpt_header_magic() {
        let lba0 = [0u8; 512];
        let mut lba1 = [0u8; 512];
        lba1[0..8].copy_from_slice(b"EFI PART");
        assert_eq!(detect_partition_style(&lba0, &lba1), PartitionStyle::Gpt);
    }

    #[test]
    fn detects_protective_mbr_as_gpt() {
        let mut lba0 = [0u8; 512];
        lba0[450] = 0xEE;
        lba0[510] = 0x55;
        lba0[511] = 0xAA;
        assert_eq!(detect_partition_style(&lba0, &[]), PartitionStyle::Gpt);
    }

    #[test]
    fn detects_standard_mbr() {
        let mut lba0 = [0u8; 512];
        lba0[450] = 0x07; // NTFS
        lba0[510] = 0x55;
        lba0[511] = 0xAA;
        assert_eq!(detect_partition_style(&lba0, &[]), PartitionStyle::Mbr);
    }

    #[test]
    fn detects_uninitialized_disk() {
        let lba0 = [0u8; 512];
        assert_eq!(
            detect_partition_style(&lba0, &[0u8; 512]),
            PartitionStyle::Uninitialized
        );
    }

    #[test]
    fn normalizes_filesystems_and_checks_alignment() {
        assert_eq!(parse_filesystem("FAT"), FilesystemType::Fat);
        assert_eq!(parse_filesystem("FAT16"), FilesystemType::Fat);
        assert_eq!(parse_filesystem("fat12"), FilesystemType::Fat);
        assert_eq!(parse_filesystem("FAT32"), FilesystemType::Fat32);
        assert_eq!(parse_filesystem("ntfs"), FilesystemType::Ntfs);
        assert_eq!(parse_filesystem("ReFS"), FilesystemType::Refs);
        assert_eq!(parse_filesystem("APFS"), FilesystemType::Apfs);
        assert_eq!(parse_filesystem("HFS+"), FilesystemType::HfsPlus);
        assert_eq!(parse_filesystem("ext2"), FilesystemType::Ext2);
        assert_eq!(parse_filesystem("ext3"), FilesystemType::Ext3);
        assert_eq!(parse_filesystem("ext4"), FilesystemType::Ext4);
        assert_eq!(parse_filesystem("btrfs"), FilesystemType::Btrfs);
        assert_eq!(parse_filesystem("XFS"), FilesystemType::Xfs);
        assert_eq!(parse_filesystem("ZFS"), FilesystemType::Zfs);
        assert_eq!(parse_filesystem("linux-swap"), FilesystemType::Swap);
        assert_eq!(parse_filesystem("F2FS"), FilesystemType::F2fs);
        assert_eq!(parse_filesystem("squashfs"), FilesystemType::SquashFs);
        assert_eq!(parse_filesystem(""), FilesystemType::Unallocated);
        assert!(is_mib_aligned(1024 * 1024));
        assert!(!is_mib_aligned(512));
    }
}
