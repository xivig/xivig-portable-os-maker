# Xivig PortableOS 0.1 — Hardware & Release Verification Matrix

Scope frozen for **RC 0.1 (Verified Windows Deployment Release Candidate)**:
- Conventional Windows installation onto verified internal/external HDDs and SSDs.
- **Out of scope:** Windows To Go / cross-PC portable Windows promises.
- **Experimental / unavailable:** Native Linux deployment (dry-run planning only).
- **Gated:** Clone & Migrate and standalone Partition Utility remain compiled out behind default-off `--features experimental-destructive-tools`.

> **Safety reminder:** Test destructive workflows on disposable virtual disks (VHDX / clean VM) first using `scripts/test-vhdx-safe.ps1 -VerifyGptLayout` from an **elevated** PowerShell prompt before touching physical hardware. Never target the host OS/boot disk.

## Target Media Classification & Deployment Matrix

| # | Device Class | Expected `is_removable` | Expected `media_type` | Expected Policy Result | Detected Classification (fill) | Approved Plan ID & Digest (fill) | Actual Layout (EFI/MSR/OS/WinRE) (fill) | Worker Log / Audit Result (fill) | Boot Test Result (fill) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | Internal SATA SSD | `false` | `ssd` | Eligible | _pending_ | _pending_ | _pending_ | _pending_ | _pending_ |
| 2 | Internal NVMe SSD | `false` | `ssd` | Eligible | _pending_ | _pending_ | _pending_ | _pending_ | _pending_ |
| 3 | External USB SATA SSD | `false` | `ssd` | Eligible (external caveat) | _pending_ | _pending_ | _pending_ | _pending_ | _pending_ |
| 4 | External USB NVMe SSD | `false` | `ssd` | Eligible (external caveat) | _pending_ | _pending_ | _pending_ | _pending_ | _pending_ |
| 5 | External USB HDD | `false` | `hdd` | Eligible (external caveat) | _pending_ | _pending_ | _pending_ | _pending_ | _pending_ |
| 6 | USB flash / SD card reader | `true` | `unknown` (or blocked signature) | **Rejected** | _pending_ | N/A | N/A (must stay untouched) | _pending_ | N/A |

## Installed-Package Acceptance Checklist (Clean Windows VM)

- [ ] Production signing certificate from a publicly trusted CA (or HSM / Azure Trusted Signing) + `7z.exe` installed.
- [ ] Clean git commit created so `scripts/build-release.ps1` records `gitCommit` and `gitWorkingTreeClean: true`.
- [ ] `scripts/build-release.ps1` passes `[0/7]`–`[7/7]` including **mandatory** MSI (`msiexec /a`) and NSIS (`7z.exe`) exact single-payload hash & signature verification.
- [ ] `scripts/verify-release-checksums.ps1 -ExpectedThumbprint <40-hex>` passes for all 5 artifacts.
- [ ] Install **MSI** on a clean Windows VM → confirm `get_worker_diagnostics` resolves `portableos-worker.exe`, signature/publisher pin accepted, direct unelevated launch exits `5`, and authenticated Named-Pipe IPC succeeds on UAC Accept (and cleanly aborts on UAC Reject).
- [ ] Repeat the installed smoke test for **NSIS** on a clean Windows VM.
- [ ] Run elevated `scripts/test-vhdx-safe.ps1 -VerifyGptLayout` and confirm 4-partition GPT layout (`100 MiB` FAT32 ESP, `16 MiB` MSR, NTFS OS, NTFS WinRE with recovery GUID/attributes).
- [ ] Exercise interruption/recovery scenarios (worker termination during DISM, target disconnect, insufficient disk space, BCDBoot failure) and confirm `RecoveryRequired` + last confirmed stage + live disk check in the Recovery view.
