# Changelog

All notable changes to Xivig PortableOS are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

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
