# Xivig PortableOS

A professional Windows and Linux operating system deployment utility built with **Tauri 2**, **React + TypeScript**, **Bootstrap 5**, **Zustand**, **Rust**, and **SQLite**.

> **Important Scope Distinction:** Installing a conventional Windows OS onto an external disk is supported (subject to hardware and UEFI boot compatibility). Operating that Windows installation as a portable Windows To Go environment across different computers is **not** supported or promised.

## Monorepo Architecture

```text
xivig-portableos/
├── apps/desktop/             # React + TS + Bootstrap 5 UI & Tauri 2 shell
├── crates/                   # 14 domain crates (core, models, errors, storage, iso, partition, boot, planner, executor, verification, recovery, security, logging, database)
├── engines/
│   ├── windows/              # DISM, BCDBoot, image inspector, recovery
│   └── linux/                # Ubuntu, Debian, Fedora, filesystems, GRUB, initramfs
├── platform/windows/         # Windows storage, privilege, enumeration, deployment env
├── resources/                # Static assets & templates
├── tests/                    # Unit, integration, hardware, destructive-op, boot & recovery suites
├── docs/                     # Architecture, security, deployment, testing, compatibility
├── scripts/                  # Developer & release helper scripts
└── .github/workflows/        # CI automation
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

## Built Windows Artifacts (`1.0.0` Simulation Preview)

| Artifact | Path | Size |
| --- | --- | --- |
| Portable Executable | `target/release/xivig-portableos-desktop.exe` | 9.71 MB |
| NSIS Installer | `target/release/bundle/nsis/Xivig PortableOS_1.0.0_x64-setup.exe` | 2.20 MB |
| MSI Installer | `target/release/bundle/msi/Xivig PortableOS_1.0.0_x64_en-US.msi` | 3.29 MB |
| Checksums | `target/release/bundle/SHA256SUMS.txt` | — |

Rebuild anytime inside a Visual Studio Developer shell (`VsDevCmd.bat`):

```powershell
pnpm --filter @xivig/desktop tauri build
```

## Safety Guarantee

All automated tests, CI runs, and UI development default to safe simulation mode (`BackendMode::Mock`). No destructive disk operations run against host disks.
