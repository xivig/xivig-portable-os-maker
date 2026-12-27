# Hardware & VM Release-Candidate Test Matrix (Gate 0.8)

> **Release Status:** **Safety Preview — Hardware Validation Required** (base release: `v1.3.10` / `fa76341`, plus `c06bea4` and Revision 12 hardening).
> **Scope Boundary:** Windows deployment, multiboot creation (Ventoy 1.1.19, data volume labeled `XIVIG`, boot partition preserved as `VTOYEFI`), backup/restore, partition management, and conventional Windows OS migration (`os-migration-real`, enabled by default). **Experimental (gated behind `experimental-destructive-tools`):** raw sector-by-sector Physical Disk Clone (`raw_clone.rs`, opened-handle `DeviceIoControl` identity probe wired & unit-tested; live hardware validation pending). **Out of scope:** native Linux real deployment, and Windows To Go / arbitrary-PC portability.
> **Remaining Architectural Trust Blocker:** Restore HMAC anchor keys are DPAPI `CurrentUser`-sealed with mandatory `icacls` ACLs and two-phase `pending_journal_sha256` reconciliation, but full isolation from same-user malware requires a future `SYSTEM`-only Windows Service boundary.
> **Safety Rule:** Never run destructive disk tests on a machine containing valuable data or in unattended CI.
> Use disposable VHDX images inside a Windows VM first, then disposable USB/SATA/NVMe media on a dedicated station.

## 0. Final Release Evidence Checklist (3 / 12 Verified; 9 / 12 Pending Hardware/VM)

| Status | Gate | Evidence / Required Command |
|--------|------|-----------------------------|
| [x] | Rust workspace formatting, tests, Clippy & feature profiles | **PASSED** (`scripts/verify-safety-matrix.ps1` + desktop lib tests on `main` after `c06bea4`, 2026-12-27): `112/112` Rust tests (`portableos-core` 4, `portableos-database` 2, `portableos-models` 4, `portableos-recovery` 7, `portableos-security` 10, `portableos-verification` 2, `portableos-win-raw-handle-id` 2, `windows-engine` 73, `xivig-os-worker` 1, `xivig-os-studio-desktop` 7), `0` Clippy warnings, all 3 feature profiles clean |
| [x] | Frontend typecheck, unit tests & production build | **PASSED** (2026-12-27): `tsc --noEmit`, `5/5` Vitest files / `22/22` tests, `vite build` (`1.03s`) |
| ☐ | MSI installed-worker startup & authenticated IPC | Pending — install MSI in clean VM, run `.\scripts\test-installed-worker-startup.ps1` |
| ☐ | NSIS installed-worker startup & authenticated IPC | Pending — install NSIS in clean VM, run `.\scripts\test-installed-worker-startup.ps1` |
| ☐ | Restore survives all 8 crash boundaries on real NTFS volume (incl. power loss) | Unit-tested in `windows-engine::backup`; real power-loss / forced-kill NTFS test pending |
| ☐ | Tampered restore metadata & journal rejected | Unit-tested (`rev5_wal_transition_order_*` + `RestoreTxAnchor`); live USB test pending |
| ☐ | Restore refuses mismatched disk or destination partition | Unit-tested (`verify_restore_tx_disk_binding` w/ GUID & root); live USB swap test pending |
| [x] | Partition creation & deletion match exact expected geometry | Unit-tested (`largest_contiguous_free_extent`, delete renumbering) + **PASSED** on disposable 64 GiB Windows 11 VHDX via `.\scripts\test-vhdx-safe.ps1 -VerifyGptLayout` (`7f44bd1`, all 4 GPT partitions `[Reserved 16 MiB, System 100 MiB FAT32, Basic OS NTFS, Recovery 1024 MiB NTFS]`, clean detach & delete). _Note (2026-12-27): current session is non-elevated (`IsAdmin = False`), so VHDX attach was not re-run here._ |
| ☐ | Ventoy installs from pinned 1.1.19 package & boots physical hardware | Staged 11-file manifest hash test passes locally; live boot test pending |
| ☐ | External SATA SSD, USB SSD, NVMe & USB HDD identification | Pending dedicated hardware station |
| ☐ | Windows migration completes in offline WinPE environment & boots | Pending VM/hardware WinPE test |
| ☐ | Interrupted operations produce valid recovery records & diagnostics | Unit-tested (`portableos-recovery`, worker checkpoints); end-to-end interrupted job test pending |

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
| 20 | Opened raw handle reassigned, wrong capacity/sector size/serial/GUID | Rejected directly via `portableos-win-raw-handle-id` `DeviceIoControl` probe + `verify_opened_handle_identity` | Unit (`portableos-win-raw-handle-id`, `windows-engine`) |
| 21 | Crash between WAL flush and off-volume anchor commit | Reconciled deterministically via HMAC-v3 `pending_journal_sha256`; any other digest or rollback fails closed | Unit (`windows-engine::backup`, `xivig-os-studio-desktop`) |

## 2. Disposable Windows VM / VHDX Matrix (Manual)

| ID | Scenario | Target Media | Expected Result | Status | Tester / Date |
|----|----------|--------------|-----------------|--------|---------------|
| VM-1 | Multiboot Ventoy prepare + `VTOYEFI` verify + ISO boot | VHDX (32 GiB USB-emulated) | Worker executes `Ventoy2Disk.exe`, verifies `VTOYEFI`, boots menu | ☐ Pending | — |
| VM-2 | Backup + verify + restore over non-empty folder | VHDX (16 GiB exFAT) | Conflict modal shows exact paths; restored hashes match | ☐ Pending | — |
| VM-3 | Interrupt restore mid-extract | VHDX (16 GiB exFAT) | Destination untouched (staging isolated) or recovery note recorded | ☐ Pending | — |
| VM-4 | Partition clean + GPT + format + resize + verify | VHDX (64 GiB GPT) | Post-op `verify_partition_operation_result` confirms exact layout | [x] Passed (GPT layout, types, sizes, GUID & FS verified) | Local Win11 (`7f44bd1`) / 2026-12-27 |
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

## 4. Raw Physical Disk Clone Validation Matrix (Gate 0.7 — 0 / 12 Verified)

> Note: Existing GPT layout VHDX test (`7f44bd1`) does **not** verify raw sector-by-sector cloning. All 12 items below remain pending disposable VM/hardware testing.

| Status | Case | Required Verification |
|--------|------|-----------------------|
| ☐ | Same-size GPT clone | Exact copy SHA-256 matches, `copy_verified=true`, `layout_verified=true`, cold boot succeeds |
| ☐ | Larger-target GPT clone | Backup GPT relocated to target final LBA, primary/backup CRCs & `0xEE` MBR verified, body SHA-256 matches |
| ☐ | MBR clone (same-size & larger) | Sector-by-sector copy verified, MBR table intact, unallocated tail preserved |
| ☐ | 512-byte vs 4096-byte sector devices | Compatible sector geometry verified; mismatched devices rejected |
| ☐ | Invalid GPT headers & CRCs | Strict GPT validator rejects bad CRC, bad LBA bounds, and missing `0xEE` MBR |
| ☐ | Target disconnect during write | Fails safely with `RecoveryRequired` checkpoint; target flagged unusable |
| ☐ | Source disconnect during read | Fails safely with `RecoveryRequired` checkpoint |
| ☐ | Cancellation during copy & verify | Explicit `RecoveryRequired` state recorded; never reported as clean failure |
| ☐ | Read-back SHA-256 mismatch | Fails closed with `RecoveryRequired`; target flagged corrupt |
| ☐ | DiskPart `clean` failure | Aborts before opening raw target handle |
| ☐ | Worker restart & recovery | Incomplete raw-clone checkpoint surfaced cleanly in Recovery UI |
| ☐ | Real boot from cloned disk | Verified UEFI/BIOS cold boot on disposable VM/hardware |
