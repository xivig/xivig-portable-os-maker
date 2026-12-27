# Xivig OS Studio

A Windows and Linux operating system deployment, multi-disk cloning/migration, and partition utility built with **Tauri 2**, **React + TypeScript**, **Bootstrap 5**, **Zustand**, **SweetAlert2**, and **Rust**.

> **Important Scope Distinction:** Installing a conventional Windows OS onto verified internal or external HDD/SSD disks is supported (subject to hardware and UEFI boot compatibility). Operating that Windows installation as a portable Windows To Go environment across different computers is **not** supported or promised. Native Linux deployment currently runs in **dry-run/simulation mode** only.

## Key Features (`1.3.10`)

- **OS Deployment Studio:** Guided GPT/UEFI Windows deployment (`16 MiB` auto-MSR, `100 MiB` FAT32 `EFI`, NTFS `Windows`, `1024 MiB` NTFS `Recovery`) with pure-Rust WIM/ESD/SWM XML inspection, ISO reuse, live write-speed sparkline telemetry, collapsible summary output cards, and automatic cleanup of temporary `EFI`/`Recovery` drive letters.
- **Concurrent Multi-Disk Clone & OS Migration:** Plan and execute real file-level OS Migration (`os-migration-real`, enabled by default) across internal (SATA/NVMe) and external (USB HDD/SSD) disks with strictly disjoint drive-letter allocation, serialized `diskpart.exe` partitioning, and bounded concurrent `robocopy.exe` + `bcdboot.exe /offline` execution (`1..=4`, default `2`). *(Raw sector-by-sector `RawDiskClone` stays gated behind `--features experimental-destructive-tools`.)*
- **Partition Utility (Real Mode):** Create, format, resize (shrink/extend), delete, convert (GPT/MBR), assign/remove drive letters, or clean non-system disks (including removable USB flash/SD media) through the signed privileged worker with upfront `FAT32 > 32 GiB` and non-empty GPT/MBR conversion checks plus USB `no volume selected` recovery.
- **Hot-Plug Disk Detection:** Automatic 4-second visible-window polling and window-focus refresh (paused cleanly during real writes).
- **Least-Privilege Security Architecture:** The UI always runs unelevated. Destructive operations execute exclusively inside `xivig-os-worker.exe` (windowless, icon-embedded) over single-instance Admin/SYSTEM-only Named Pipes with ephemeral 256-bit CSPRNG HMAC-SHA256 authentication, client-PID verification, single-use `ApprovalStore` tokens, canonical full-plan digests, typed DiskPart validation, and HMAC-authenticated cancellation.
- **Tamper-Evident Audit & Recovery:** SHA-256 hash-chained local history (`%LOCALAPPDATA%\XivigOSStudio\jobs.jsonl`), durable stage checkpoints (`checkpoints.jsonl`), and actionable interruption diagnoses.

## Monorepo Architecture

```text
5-xivigOS/
├── apps/desktop/             # React + TS + Bootstrap 5 UI & Tauri 2 shell (com.xivig.osstudio)
├── crates/                   # 14 domain crates (core, models, errors, storage, iso, partition, boot, planner, executor, verification, recovery, security, logging, database)
├── engines/
│   ├── windows/              # DISM, BCDBoot, image inspector, recovery, clone, partition_ops
│   └── linux/                # Ubuntu, Debian, Fedora, filesystems, GRUB, initramfs (dry-run)
├── platform/windows/         # Windows storage, privilege, enumeration, deployment env, worker
├── docs/                     # Architecture, security, deployment, testing, compatibility
├── scripts/                  # Signed release build, checksum verification, VHDX & smoke tests
└── .github/workflows/        # CI matrix & automated Windows release workflow
```

## Common Commands

```powershell
pnpm install          # Install workspace dependencies
pnpm dev              # Start desktop frontend dev server
pnpm typecheck        # Run TypeScript strict check
pnpm test             # Run Vitest unit tests
pnpm build            # Build desktop frontend bundle
pnpm tauri dev        # Run Tauri 2 desktop app (requires MSVC C++ Build Tools)
cargo fmt --all -- --check
```

## Windows Release Build & Artifacts (`1.3.10`)

Single-sign release pipeline (builds & signs worker and desktop binaries **once**, bundles with `--no-binary-patching --no-sign`, verifies MSI via `msiexec /a` and NSIS via `7z.exe`, signs installers, and writes `SHA256SUMS.txt` + `release-manifest.json`):

```powershell
.\scripts\build-release.ps1 -UseCertStore -CertThumbprint <40-hex-thumbprint>
```

For local unsigned development builds only:

```powershell
.\scripts\build-release.ps1 -AllowUnsignedDevBuild
```

For automated one-command versioned releases (tag + push + build + verify + GitHub Release upload):

```powershell
.\scripts\publish-release.ps1 -Version 1.3.10 -UseCertStore -CertThumbprint <40-hex-thumbprint>
```

| Artifact | Path | Notes |
| --- | --- | --- |
| Portable Executable | `target/release/Xivig-OS-Studio-1.3.10.exe` | Signed copy of `xivig-os-studio-desktop.exe` |
| Privileged Worker | `target/release/xivig-os-worker.exe` | Bundled resource, embedded `icon.ico` |
| NSIS Installer | `target/release/bundle/nsis/Xivig OS Studio_1.3.10_x64-setup.exe` | Custom `installerIcon` / `uninstallerIcon` |
| MSI Installer | `target/release/bundle/msi/Xivig OS Studio_1.3.10_x64_en-US.msi` | Shortcut & ARP icon embedded (Windows shows standard `.msi` icon in Explorer) |
| Checksums & Manifest | `target/release/bundle/SHA256SUMS.txt`, `release-manifest.json` | Verified by `scripts/verify-release-checksums.ps1` |

## Feature Flags

| Feature | Default | Description |
| --- | --- | --- |
| `partition-utility-real` | **On** | Enables real-mode standalone Partition Utility via `xivig-os-worker.exe`. |
| `os-migration-real` | **On** | Enables real-mode single- and multi-target file-level OS Migration via `xivig-os-worker.exe`. |
| `experimental-destructive-tools` | Off | Enables real-mode raw sector-by-sector `RawDiskClone` execution. |
| `require-signed-worker` | Off (On in release script) | Fails closed if `xivig-os-worker.exe` is unsigned or publisher thumbprint mismatches. |
| `worker-native-confirm` | Off | Re-enables extra PowerShell `MessageBox::Show` confirmation inside the worker. |
| `demo-fixtures` | Off | Includes simulated image fixtures (blocked from real destructive execution). |

## Safety Guarantee

All automated tests, CI runs, and UI development default to safe dry-run/simulation mode. Host system/boot disks, read-only disks, and drive letters `A:`–`C:` are hard-blocked across both the UI and privileged worker.
