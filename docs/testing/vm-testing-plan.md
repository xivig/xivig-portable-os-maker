# VM, Hardware Compatibility & Recovery Test Matrix (Phase 8 — Topics 52–54)

> **Safety Rule 10:** Every destructive deployment test MUST pass inside virtual disks and disposable virtual machines before touching physical hardware.

## 1. Virtual Machine Matrix (Topic 52)
| Scenario | Firmware | Target Disk | Image | Expected Result |
| --- | --- | --- | --- | --- |
| Windows 11 clean single-boot | UEFI + SecureBoot | 64 GiB VHDX (SATA) | `Win11_24H2_x64.iso` (ESD) | Boots OOBE; 7/7 verifier checks pass |
| Windows 10 split WIM | UEFI | 64 GiB VHDX (NVMe) | `Win10_22H2_Split_x64.iso` (SWM) | Applies all split parts; WinRE registered |
| Windows external USB sim | UEFI | 128 GiB VHDX (USB) | `Win11_24H2_x64.iso` | Dedicated ESP + `/p` preserves host boot order |
| MBR → GPT conversion | UEFI | 64 GiB MBR VHDX | `Win11_24H2_x64.iso` | Warns clearly, converts to GPT, boots UEFI |
| Ubuntu 24.04 native | UEFI | 64 GiB QCOW2/VHDX | `ubuntu-24.04.1-desktop-amd64.iso` | UUID-only `/etc/fstab` + GRUB boots |

## 2. Physical Hardware Checks (Topic 53)
- Verify USB bridge chipsets (UAS vs BOT) expose unique serial numbers and reliable GPT reads.
- Confirm firmware boot picker discovers `EFI\BOOT\BOOTX64.EFI` on removable/external SSDs.
- Validate thermal/SMART reads handle missing sensors gracefully (`None` → `—`).

## 3. Failure & Recovery Drills (Topic 54)
- **Serial drift before write:** Swap USB device prior to execution → must abort with `DiskIdentityMismatch`.
- **Pre-write cancel:** Cancel before `PartitionTableModified` → `CancelledSafely`, zero bytes changed.
- **Mid-deployment disconnect:** Pull virtual USB during/after `ImageApplied` → `RecoveryRequired`, diagnosis recommends `RepairBootloaderOnly`.
- **Host system disk targeting:** Attempt selecting `C:` / Disk 0 → hard-blocked in UI, planner, adapters, and pre-write guard.
