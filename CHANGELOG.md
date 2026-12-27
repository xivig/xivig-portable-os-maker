# Changelog

All notable changes to Xivig PortableOS are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [1.3.10] - 2026-12-27
### Security
- **Fail-Closed Raw Clone Sector Geometry (`experimental-destructive-tools`):** Removed silent `.ok()` during planning so geometry query failures on real `\\.\PHYSICALDRIVE*` disks block plan compatibility; `execute_raw_disk_clone_real()` requires approved source & target geometry before DiskPart `clean` and enforces exact post-open equality.
- **Content-Addressed Raw Clone Plan IDs:** Replaced `raw-clone-dX-to-dY` with `raw-clone-dX-to-dY-<8hex>` hashed from source/target fingerprints, capacities, partition style, GPT relocation flag, sector geometries, `verify_readback`, and `env.is_winpe`.
- **Structured `boot_verified` Status:** Added `boot_verified: bool` (`false` until cold-boot verified) to `RawDiskCloneReport` with an explicit `Boot Unverified` / `Boot Verified` badge in the Raw Clone Result card.
- **Unbiased OOBE Password Generator & Cleanup:** Replaced modulo mapping with CSPRNG rejection sampling, added an explicit `Clear` button, and cleared `localAccountPassword` from React state immediately after safe deployment / multiboot completion.

## [1.3.9] - 2026-12-27
### Security
- **Fail-Closed Legacy Anchor Key Migration:** Upgrading a legacy 64-hex `restore-tx-anchor.key` to `dpapi-v1:` now fails closed on DPAPI sealing, temp write/sync, atomic rename, or `icacls` ACL errors (never silently returning a plaintext key after a failed upgrade).
- **Mandatory Recovery/Restore Checkpoint Propagation:** Eliminated all ignored `let _ = persist_operation_checkpoint_required(...)` calls in restore and restore-recovery. Logs distinct `recovery-completed-checkpoint-failed` / `restore-completed-checkpoint-failed` audit records and surfaces explicit errors if mandatory completion persistence fails.
- **Raw Clone Sector Geometry Bound Into Approval (`experimental-destructive-tools`):** Added `source_sector_geometry` / `target_sector_geometry` to `RawDiskClonePlan` (digest-bound, displayed in the confirmation UI, and verified post-open against drift).
- **Independent Raw Clone Verification Gate:** `execute_raw_disk_clone_real()` now rejects `!plan.verify_readback` directly regardless of caller/planner validation, separates `completed-verified` vs `recovery-required`, and explicitly reports `copy_verified`, `layout_verified`, and `boot_verified=false`.
- **OOBE Plaintext Exposure Warning & Password Generator:** Added a one-click 16-char `crypto.getRandomValues` password generator and explicit warnings about temporary plaintext password storage inside `unattend.xml` (`Windows\Panther\` and `ventoy/unattend/`).

## [1.3.8] - 2026-12-27
### Fixed
- **Standalone Static-CRT Worker (`VCRUNTIME140.dll` fix):** Added `.cargo/config.toml` with `+crt-static` for `x86_64-pc-windows-msvc` so `xivig-os-worker.exe` has zero dependency on `VCRUNTIME140.dll` / `MSVCP140.dll` (verified via `dumpbin /dependents`) and runs on clean Windows 10/11 PCs without the VC++ Redistributable.
- **Clean Worker Launch Errors:** Replaced `Write-Error` with `[Console]::Error.WriteLine` in the worker launcher and added `format_worker_launch_error()` so modals never dump raw PowerShell/C# source.
- **Live Sidebar Version Pill:** Wired `appInfo?.version` from `App.tsx` into `Sidebar.tsx`, replacing the stale hardcoded `v1.2` badge.

### Security
- **DPAPI-Sealed Restore Anchor Key & Strict Lifecycle:** Seals `restore-tx-anchor.key` at rest with Windows DPAPI (`dpapi-v1:`, `DataProtectionScope::CurrentUser`, automatic legacy 64-hex upgrade), makes `icacls` ACL restrictions fatal, and enforces a strict anchor transition matrix (`active` → `recovery-required` | `completed` → `retired`) on both append and verify. *(Same-user isolation still requires a future `SYSTEM`-only Windows Service.)*
- **OOBE Account Provisioning Guard:** Refuses blank-password local accounts unless `allowBlankPassword: true` is explicitly opted in; supports Password (Show/Hide, XML-escaped, never logged), Account Role (`Administrator` / `Standard User`), and qualified `BypassNRO` compatibility notes.
- **Raw Clone Sector Geometry & Post-Open Guards (`experimental-destructive-tools`):** Rejects 512 ↔ 4Kn logical-sector mismatches and re-checks live geometry, fingerprints, capacity, protection state, and handle size after opening raw handles and before writing sector 0.
- **Experimental Release Guard:** `scripts/publish-release.ps1` now blocks `-IncludeExperimentalClone` unless `-Prerelease` is explicitly supplied and never marks experimental builds `--latest`.

## [1.3.7] - 2026-12-27
### Changed
- **Multiboot UI Terminology Cleanup:** Replaced raw `VTOYEFI` / `Ventoy2Disk.exe` wording in onboarding banners, status pills, Drive Summary, and dialogs with clean **Multiboot bootloader** / **32 MB boot partition** / **Prepared (XIVIG Multiboot)** text (retaining `VTOYEFI` only inside BIOS MokManager enrollment instructions and the compatibility note).

## [1.3.6] - 2026-12-27
### Added
- **XIVIG Data Partition Labeling on Fresh Multiboot Prepare:** Automatically labels partition 1 as `XIVIG` (instead of `Ventoy`) on fresh Ventoy installs via `label.exe` (with `Set-Volume` fallback, 3× retry settle delay, `vol` read-back verification, and strict `A:`–`C:` hard-blocking), while preserving `VTOYEFI` for Ventoy 1.1.19 UEFI/Secure Boot/update compatibility.
- **Instant Live Progress Status for Clone & Migration:** Added an immediate execution status card with a ticking `MM:SS` timer, overall shimmer progress bar, 3-step phase rail, immediate `"launching"` pipe events, and pre-seeded per-target queued cards the moment Execute is clicked.

### Fixed
- **Pinned Self-Signed Worker `UnknownError` (`CERT_E_UNTRUSTEDROOT`):** Allows `UnknownError` in `worker_client.rs` strictly when `XIVIG_WORKER_CERT_THUMBPRINT` is pinned, matches in constant time, the certificate is currently time-valid, and the chain error is solely an untrusted root — while continuing to fail closed on unsigned, tampered, revoked, expired, unpinned, or wrong-thumbprint binaries.
- **Disabled Execute Button Contrast:** Fixed washed-out text contrast on disabled `.xv-btn-execute-danger` / `.xv-btn-execute-safe` buttons.

## [1.3.5] - 2026-12-27
### Fixed
- **OS Migration Canonical Plan Digest Drift:** Normalized volatile live `C:` NTFS byte counts (`source_used_bytes` and `required_target_bytes`) via `normalize_clone_plan_for_digest()` and `canonical_multi_clone_plan_json()` across approval issuance, consumption, and elevated worker verification so active Windows disk writes no longer trigger `disk-identity-mismatch`. All disk fingerprints, drive letters, scripts, commands, and confirmation phrases remain locked under SHA-256.

## [1.3.4] - 2026-12-27
### Added
- **Real OS Migration Enabled by Default (`os-migration-real`):** Enabled real single- and multi-target file-level OS Migration (`diskpart` + `robocopy` + `bcdboot`) through the signed privileged worker in standard releases, while keeping raw sector-by-sector `RawDiskClone` gated behind `experimental-destructive-tools`.

### Fixed
- **Duplicate Disk False Positive (`FOXIN`/`Geonix`):** Always rejects duplicate physical `device_id`, and rejects duplicate `unique_id` only when normalized `(unique_id, serial, capacity_bytes)` matches so distinct SATA SSDs sharing a placeholder controller `UniqueId` can be selected together.
- **BCDBoot `/offline` Fallback in OS Migration:** Wired `should_use_offline_classic_efi`, `apply_offline_classic_efi`, and `/v` diagnostic retry into both single- and multi-target OS Migration to prevent `exit 193` (`0xc1`) on Windows 10 migrations from Windows 11 24H2/26H2 hosts.
- **Real Multi-Migration Execute Guard:** Fixed `realReady` in `CloneMigrateView` to check `osMigrationEnabled || experimentalEnabled` instead of `experimentalEnabled` alone.

### Changed
- **Clone & Migration Studio UI Polish:** Uniform 2-column single-line disk cards with right-aligned pills and dashed locked cards, radio-indicator mode cards, baseline-aligned control bar, balanced 1/2/3-column target/progress/result grids (no orphan cards), left-accented `.xv-cm-callout` banners with real inline `<code>` formatting, structured KPI/hash readouts, tinted confirmation zone, and gradient pill action buttons.

## [1.3.3] - 2026-12-27
### Fixed
- **Single-Line Capsule Steppers:** Locked `.xv-segmented` steppers to a crisp single row (`flex-wrap: nowrap`, hidden horizontal scroll fallback) with tightened pill/badge sizing so all 4 Multiboot steps fit cleanly at `1060px` width without wrapping or stranding chevrons. Added `.xv-segmented--wrap` for multi-row action groups (`PartitionsView`).

## [1.3.2] - 2026-12-27
### Changed
- **Directional Capsule Steppers & Completion Checkmarks:** Upgraded segmented tab bars in Multiboot, Backup & Restore, and Partitions (plus all mode toggles) to elevated glass capsules with gradient active pills, directional chevron arrows (`›`), tabular count pills, and automatic emerald completion checkmarks (`✓`).
- **Elite Category & Outcome Pills:** Replaced the remaining raw Bootstrap `badge` elements in Multiboot (`Installed Images` category column and `Last Batch` outcomes) with rounded, translucent tinted `.xv-cat-pill` and `.xv-dt-pill` badges tuned for both light and dark themes.

## [1.3.1] - 2026-12-27
### Changed
- **Unified Elite Progress Bars:** Upgraded the Multiboot transfer card, shared `ActivityProgressBar` (Multiboot + Backup/Restore), True Physical Disk Clone progress, and Multi-Disk per-target progress cards to the same glowing gradient shimmer bar, pulsing status dot, single-row header, and monospace telemetry chips as `DeploymentProgressCard`.

## [1.3.0] - 2026-12-27
### Added
- **Windows 11 OOBE Answer File (`unattend.xml`):** Optional online Microsoft Account bypass + local account creation during both Windows OS Deployment (`Panther\unattend.xml`) and Multiboot USB creation (Ventoy `auto_install`).
- **True Physical Disk Clone Engine (`experimental-destructive-tools`):** Sector-by-sector safe-Rust raw clone with streaming SHA-256 verification, strict GPT validation/backup relocation *before* final read-back verification, and separate copy/layout verification statuses.
- **Full XIVIG Multiboot Theme & Secure Boot Controls:** Embedded 129-file 1920×1080 lossless GRUB2 theme (auto-migrating YUMI `ventoy.json`), `Enable Secure Boot (MOK)` and `Remove Secure Boot (/NOSB)` controls, and collapsible accordion sidebar submenus.
- **Stale Drive Letter & Dangling DOS Symlink Cleanup:** Automatic temp-letter cleanup on deploy finish/failure/cancel (including `mountvol /R` and exact-match `QueryDosDevice`/`DefineDosDevice(7, ...)` purge with empty-CIM guard), plus **Recovery → Clean Stale Letters** with locked-symlink warnings.
- **Automated Release Pipeline:** Added `scripts/publish-release.ps1` for one-command signed build, checksum/signature verification, worker smoke test, git tagging, and GitHub Release upload (installer `.exe`, `.msi`, portable `.exe`, portable `.zip`, checksums, and manifest).

### Fixed
- **BCDBoot `exit 193` (`0xc1`) on Windows 10 Images:** Passes official `/offline` flag (without `/bootex`) on Windows 11 24H2/26H2 hosts when target lacks `EFI_EX\bootmgfw_EX.efi`, plus automatic `/v` diagnostic retry surfacing exact `BFSVC` errors.
- **ISO Mounting & Layout Detection:** Added multi-source drive-letter polling (`Get-Volume`, `Win32_LogicalDisk`, `Win32_CDROMDrive`), mount fallback retry, `:Zone.Identifier` hints, and detection for dual-arch Windows (`x64\sources\install.esd`), Ubuntu 24.04/26.04 layered squashfs, Pop!_OS `casper_*`, Slax, Arch, and WinPE ISOs.
- **External USB SSD/HDD Media Policy & Plan Digest:** Allowed verified `USBSTOR` external HDD/SSD enclosures (`>= 100 GiB`, valid serial, positive fixed-disk signals) and normalized unlettered `before_partitions` volume metadata in canonical plan digests.
- **Safety & Recovery Hardening:** Pre-write & per-WAL HMAC restore transaction anchor lifecycle, `icacls` + reparse-point checks, mandatory scan digests, strict WAL transition validation, free-extent partition planning, and surfaced worker checkpoint errors.
- **UI & Performance:** Balanced responsive grids across Deploy, Multiboot, Clone/Migrate, Settings, and Recovery; polished Execution Log Summary note cards (`oobe-unattend`, `cleanup-temp-letters`, `/offline` mode); upgraded `DeploymentProgressCard`; stripped leading zeros from serial displays; fixed Diagnostics hang during active ops; added Vite `manualChunks` splitting; skipped unchanged theme asset rewrites and streamed SHA-256 progress in Multiboot.
- **Release Workflow:** Replaced hardcoded `Xivig-OS-Studio-1.1.0.exe` paths in `.github/workflows/release.yml` with `Xivig-OS-Studio-*.exe` and passed `-ExpectedThumbprint` to `test-installed-worker-startup.ps1`.

## [1.2.0] - 2026-12-27
### Added
- **Multiboot USB Studio (`YUMI` / `Ventoy` Compatible):**
  - Bundled offline 132-distro catalog (`apps/desktop/src/data/distros.json`) with live search, color-coded category filter pills (`Linux`, `Tiny`, `Anon`, `Antivirus`, `System`, `PenTest`, `Windows`, `WinPE`, `VHD`, `Unlisted`), persistence indicators, detail card, and official download/homepage links.
  - **`GET STARTED` Onboarding Card:** Guided 3-step setup (`Choose a drive`, `Prepare it`, `Add distros`) with `Prepare Selected Drive...` confirmation dialog defaulting **Support Secure Boot to OFF** (to avoid `(0x1A) Security Violation` MOK prompts), plus a **`Secure Boot (0x1A) Help`** modal.
  - Rust `multiboot` engine managing `YUMI/<Category>/`, `YUMI/Installed.txt`, and `ventoy/ventoy.json` (preserving existing Ventoy bootloaders), atomic `.copying` staging, dry-run validation, duplicate skipping, progress events, and image removal (hard-blocking `A:\`–`C:\`).
- **Drive Tools — Backup, Restore, Fast Clone & Wipe:**
  - Redesigned `BackupRestoreView` matching the Drive Tools workflow: `TARGET DRIVE` banner (live YUMI detection), `Quick Operations` 2×2 grid with master `Dry Run Preview` switch, `Save a copy` (`.zip` `yumi-file-backup-v1` via Windows built-in `bsdtar` with optional SHA-256 verification), `Write / Restore` (with `.zip` inspector & `→ Go to Create` shortcut), `Copy to another drive` (new Rust `clone_drive_files_root` atomic fast file clone with SHA-256 check), `Wipe & Format` (routed through the signed privileged worker with filesystem/label picker), `Audit History`, and sticky `Activity & Progress` footer bar with `Copy log`.
- **Audio Feedback:** Zero-dependency Web Audio API chimes wired into SweetAlert2 alerts with Settings toggle and test buttons.

### Changed
- Initial launcher window dimensions adjusted from `1240×800` to `1060×860` (`tauri.conf.json`) for a cleaner fit.
- Added `"Unlisted ISOs"` category alias in `windows-engine::multiboot` for full `yumi-py-studio` compatibility.

### Fixed
- Fixed `bsdtar 3.8.9` Windows `-C`/`-T` option ordering bug when creating `.zip` backup archives by embedding `-C` directives inside the `-T` file list.
- Enforced filesystem-specific DiskPart label length limits (`11` chars for FAT32/exFAT, `32` for NTFS) and resolved the PS 5.1 stdin cancel-forwarder deadlock (`XvPipeCheck.StartCancelForwarder`).

## [1.1.0-rc.1] - 2026-12-26
### Added
- **Concurrent Multi-Disk Clone & OS Migration (`feat/multi-disk-clone-migrate`):**
  - 1-to-many clone and OS migration planner/executor across internal (SATA/NVMe) and external (USB HDD/SSD) destination disks.
  - Globally unique, collision-free `[ESP, OS, Recovery]` drive-letter allocation per target (unioning live partitions, DOS roots, and `HKLM\SYSTEM\MountedDevices`).
  - Safe concurrency model: serialized `diskpart.exe` phase (prevents Windows VDS lock conflicts) followed by bounded concurrent `robocopy.exe` + `bcdboot.exe /p` execution (`1..=4`, default `2`) with isolated per-target failure handling (`CancelledSafely` / `RecoveryRequired`).
  - Upgraded `CloneMigrateView` with multi-target checkboxes, internal/external badges, concurrency selector, expandable DiskPart scripts + Copy Script button, live per-target `multi-clone-progress` bars, and batch outcome summary.
- **Partition Utility Real Mode (`partition-utility-real`, enabled by default):**
  - Routed exclusively through the signed, elevated `portableos-worker.exe` with single-use `ApprovalStore` tokens, canonical SHA-256 plan digests, strict DiskPart allowlist validation, and elevated confirmation dialog.
  - Added Recovery partition GPT type GUID (`override`) + hidden attributes on fixed GPT disks, occupied drive-letter collision warnings, live `deployment-progress` streaming, SweetAlert2 modals, Copy Script button, and automatic free-letter selection on disk load.
  - Hard-blocks system/boot/read-only disks and `A:/B:/C:` while allowing USB flash/SD media partitioning and formatting.
- **Hot-Plug Disk Detection:** Automatic 4s visible-window disk polling and window-focus refresh (paused cleanly during real deployments/writes so PowerShell storage queries never hold handles mid-`diskpart.exe`).
- **Execution Summary Cards:** Collapsible `PASS`/`WARN`/`INFO` summary cards replacing raw DISM/DiskPart output walls, plus Copy Script buttons.

### Fixed
- **DiskPart WinRE `VDS_E_DEVICE_IN_USE`:** Added `override` to `set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override` and tightened typed/line-level validation in `real_runner.rs`.
- **GPT Layout Consistency:** Fixed Clone & Migrate to use `PartitionMediaStrategy::from_disk(target)`, always emit `convert gpt` after `clean` on `FixedGpt`, and standardize the 100 MiB FAT32 boot label to `EFI` (with auto-created 16 MiB MSR and 1024 MiB `Recovery`).
- **Feature-Gate & CI Hardening:** Split `tauri::generate_handler!` in `lib.rs` so `--no-default-features` compiles cleanly; committed `Cargo.lock` (`serde_json`); enforced clean working tree in signed `build-release.ps1` production builds; expanded `ci.yml` feature matrix; applied `cargo fmt --all`.

> **Pre-Release Scope Note:** Real **multi-disk Clone & Migrate** execution remains gated behind `--features experimental-destructive-tools` (dry-run planning & simulation are enabled by default). Public production release requires a CA/HSM code-signing certificate and clean-VM MSI/NSIS hardware matrix sign-off.

## [1.0.0-preview] - 2026-12-25
### Added
- **Phase 1 — Foundations:** Production monorepo (`apps/desktop`, 14 `crates/`, `engines/windows`, `engines/linux`, `platform/windows`), Tauri 2 least-privilege shell, Bootstrap 5 + Zustand dark emerald UI, CI baseline, and docs.
- **Phase 2 — Storage Engine:** Read-only `StorageProvider` trait, `DiskFingerprint` strict matching, GPT/MBR/filesystem detection, `SimulatedStorageBackend`, Windows CIM read-only parser, and Devices/Storage Health UI.
- **Phase 3 — ISO & Image Engine:** ISO entry path-traversal guard, WIM/ESD/SWM detection, DISM edition parser (with leading-whitespace bug caught & fixed by MSVC tests), SHA-256 validator, compatibility checker, and Before/After `DeploymentPlan` planner.
- **Phase 4 — Windows Deployment Engine:** Typed `DISM`, `BCDBoot` (isolated ESP + `/p`), `WinRE`, GPT DiskPart script generator, 7-check post-install verifier, and interactive dry-run output view.
- **Phase 5 — Advanced Windows Deployment:** External boot-independence policy, WinPE staging detector, offline DISM `/Add-Driver` helper, interrupted-deployment checkpoint diagnosis, SQLite DDL schema, and upgraded History/Recovery views.
- **Phase 6 — Linux Deployment:** Ubuntu, Debian, and Fedora profile adapters, `mkfs.*`/`mkswap` manager, `grub-install` UEFI manager (`--removable`/`--no-nvram`), UUID-only `/etc/fstab` + initramfs manager, 7-check Linux verifier, and Linux dry-run IPC/UI.
- **Phase 7 — Security & Reliability:** Privileged worker binary allowlist, `DestructiveApprovalToken`, combined `enforce_pre_write_guard`, UNC/ADS/traversal input hardening, cancellation boundary, and security checklist.
- **Phase 8 — Production Release:** App icons, Tauri 2 Windows bundler enabled (`nsis` + `msi` + portable `.exe`), VM testing matrix, signing & update docs, and SHA-256 release checksums.

> **Important Scope Note:** This `1.0.0-preview` build runs in safe **read-only simulation / dry-run mode** with zero real disk writes enabled until VM validation sign-off is complete.
