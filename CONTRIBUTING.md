# Contributing to Xivig PortableOS

Thank you for building Xivig PortableOS as a production-grade deployment utility.

## Engineering Rules
- **Safety first:** Never bypass disk identity re-verification or hard system-disk blocks.
- **Mock first:** Every feature must include unit/integration tests that run without touching real disks.
- **No unsafe Rust:** The workspace enforces `unsafe_code = "forbid"`. Any future Win32 FFI exception requires explicit review inside `platform/windows/`.
- **Least privilege:** Never grant wildcard `shell` or `fs` permissions to the Tauri webview.
- **Small commits:** Follow Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, `test:`).

## Verification Before Opening a PR
```powershell
pnpm typecheck
pnpm test
pnpm build
cargo fmt --all -- --check
cargo test --workspace --exclude xivig-portableos-desktop
```
