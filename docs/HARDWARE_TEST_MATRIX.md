# Hardware & VM Release-Candidate Test Matrix (Gate 0.8)

> **Safety Rule:** Never run destructive disk tests on a machine containing valuable data or in unattended CI.
> Use disposable VHDX images inside a Windows VM first, then disposable USB/SATA/NVMe media on a dedicated station.

## 1. Automated Safety Tests (Verified by `scripts/verify-safety-matrix.ps1`)

| # | Test Case | Expected Result | Layer |
|---|-----------|-----------------|-------|
| 1 | Backup containing symlink/junction/reparse point | Refused immediately via `symlink_metadata` + `FILE_ATTRIBUTE_REPARSE_POINT` | Unit (`windows-engine`) |
| 2 | Backup with inaccessible directory/metadata failure | Explicit error; never silent omission | Unit (`windows-engine`) |
| 3 | Archive containing `../` traversal | Rejected before extraction; nothing written outside destination | Unit (`windows-engine`) |
| 4 | Archive containing absolute path or ADS colon | Rejected by `safe_rel_path` / `validate_contained_destination` | Unit (`portableos-security`, `windows-engine`) |
| 5 | Archive containing symlink/hardlink/device node | Rejected by `parse_bsdtar_verbose_line` allowlist | Unit (`windows-engine`) |
| 6 | Archive with duplicate normalized paths | Rejected (case-insensitive check) | Unit (`windows-engine`) |
| 7 | Archive exceeding entry/size/compression-ratio limits | Rejected before extraction | Unit (`windows-engine`) |
| 8 | Archive with altered payload bytes | SHA-256 verification fails inside staging; destination untouched | Unit (`windows-engine`) |
| 9 | Restore into non-empty destination | `preview_restore_conflicts` lists bounded conflicting paths before overwrite | Unit + UI (`BackupRestoreView`) |
| 10 | Fake or modified `Ventoy2Disk.exe` | Rejected by `verify_ventoy_exe_pin` (worker TOCTOU re-hash) | Unit (`windows-engine`) + Worker |
| 11 | Ventoy disk-volume mismatch | Rejected by `verify_drive_root_belongs_to_disk` | Unit (`windows-engine`) + Worker |
| 12 | Non-C: host Windows volume protection | Blocked dynamically via live `SystemRoot` + exe drive + disk flags | Unit (`windows-engine`) |
| 13 | Disk identity changed after approval | Rejected by `ApprovalStore` + `revalidate_identity` | Unit (`portableos-security`, `windows-engine`) |
| 14 | Partition size differs from approved plan | Rejected by canonical digest check | Unit (`portableos-security`) |
| 15 | Source and target are the same disk | Rejected by `build_os_migration_descriptor` & `build_disk_clone_preflight` | Unit (`windows-engine`) |
| 16 | Clone destination smaller than source | Rejected by `build_disk_clone_preflight` (`engine_available = false`) | Unit (`windows-engine`) |
| 17 | Post-op verification fails / identity drifts | Worker returns `verified = false` / `DiskIdentityMismatch` | Worker (`xivig-os-worker`) |
| 18 | Lifecycle skips `Verifying` stage | Rejected by `OperationLifecycleState::can_transition_to` | Unit (`portableos-recovery`) |
| 19 | Audit log record tampered | Detected by `verify_audit_chain` SHA-256 hash chain | Unit (`portableos-database`) |

## 2. Disposable Windows VM / VHDX Matrix (Manual)

| ID | Scenario | Target Media | Expected Result | Status | Tester / Date |
|----|----------|--------------|-----------------|--------|---------------|
| VM-1 | Multiboot Ventoy prepare + `VTOYEFI` verify + ISO boot | VHDX (32 GiB USB-emulated) | Worker executes `Ventoy2Disk.exe`, verifies `VTOYEFI`, boots menu | ☐ Pending | — |
| VM-2 | Backup + verify + restore over non-empty folder | VHDX (16 GiB exFAT) | Conflict modal shows exact paths; restored hashes match | ☐ Pending | — |
| VM-3 | Interrupt restore mid-extract | VHDX (16 GiB exFAT) | Destination untouched (staging isolated) or recovery note recorded | ☐ Pending | — |
| VM-4 | Partition clean + GPT + format + resize + verify | VHDX (32 GiB GPT) | Post-op `verify_partition_operation_result` confirms exact layout | ☐ Pending | — |
| VM-5 | WinPE offline OS Migration + boot test | VHDX → VHDX (64 GiB) | Boots cleanly in UEFI VM with isolated ESP/BCD | ☐ Pending | — |
| VM-6 | Live-OS migration warning + locked file handling | Live VM → VHDX | Requires live-OS caveat ack; never claims full VSS snapshot | ☐ Pending | — |

## 3. Physical Hardware Station Matrix (Manual, Disposable Media Only)

| ID | Device Profile | Model / Serial | Operations Tested | Boot Verified | Status | Date |
|----|----------------|----------------|-------------------|---------------|--------|------|
| HW-1 | USB flash drive | _e.g. Disk 6 USB DISK 2.0_ | Ventoy prepare (`/NOSB`), `VTOYEFI`, ISO add/hash | ☐ | ☐ Partial (layout verified) | — |
| HW-2 | External USB SSD | _TBD_ | OS Migration, partition inspect/format, eject/replug | ☐ | ☐ Pending | — |
| HW-3 | External USB HDD | _TBD_ | Capacity alignment, OS Migration, backup/restore | ☐ | ☐ Pending | — |
| HW-4 | Internal SATA SSD | _TBD_ | Windows deploy, post-op verify, cold boot | ☐ | ☐ Pending | — |
| HW-5 | Internal NVMe SSD | _TBD_ | Windows deploy, source disconnect fail-safe | ☐ | ☐ Pending | — |
