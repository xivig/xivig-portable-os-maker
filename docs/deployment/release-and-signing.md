# Release Packaging, Code Signing & Update Management (Phase 8 — Topics 55–57)

## 1. Optimization & Release Build (Topic 55)
- Frontend bundle built via Vite 6 production mode (`apps/desktop/dist`).
- Rust shell compiled in `--release` profile via Tauri 2 + MSVC `14.52.37025`.
- Produces both:
  - **Portable executable:** `target/release/xivig-portableos-desktop.exe`
  - **Windows NSIS installer:** `target/release/bundle/nsis/Xivig PortableOS_1.0.0_x64-setup.exe`
  - **Windows MSI installer:** `target/release/bundle/msi/Xivig PortableOS_1.0.0_x64_en-US.msi`

## 2. Code Signing Strategy (Topic 56)
For public distribution without Windows SmartScreen warnings:
1. Acquire an **EV or OV Authenticode Code Signing Certificate** (or Azure Trusted Signing).
2. Configure `bundle.windows.certificateThumbprint` or CI `signtool.exe sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256`.
3. Sign **both** the portable `.exe` and the `.msi` / `-setup.exe` installers.
4. Publish `SHA256SUMS.txt` alongside every GitHub Release.

## 3. Update Management (Topic 57)
- Recommended production mechanism: **Tauri 2 Updater Plugin (`tauri-plugin-updater`)** with mandatory **Ed25519 signature verification** over HTTPS release manifests.
- Never auto-apply updates while a deployment job is active.
- Users on portable `.exe` builds see a non-blocking update notification linking to the signed release checksum manifest.
