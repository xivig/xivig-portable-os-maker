<#
.SYNOPSIS
    Automated Safety Matrix Verification Runner for Xivig OS Studio (Gate 0.8).

.DESCRIPTION
    Executes the deterministic, non-destructive safety test matrix:
    - Rust formatting check (`cargo fmt --all -- --check`)
    - Unit tests across core safety, security, recovery, verification, database & Windows engine crates
    - Clippy strict warnings check (`-D warnings`) across engine, worker & desktop crates
    - Feature-profile compilation checks (`--no-default-features`, default, `experimental-destructive-tools`)
    - Frontend typecheck, Vitest unit tests, and Vite production build

    Physical disk & disposable Windows VHDX tests MUST be executed manually on a dedicated
    test station following docs/HARDWARE_TEST_MATRIX.md. Never run destructive tests in CI.
#>

$ErrorActionPreference = "Stop"

Write-Host "=== Xivig OS Studio Safety Matrix (Automated Non-Destructive) ===" -ForegroundColor Cyan

$vsDev = "C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools\Common7\Tools\VsDevCmd.bat"
if (Test-Path $vsDev) {
    $cmdPrefix = "call `"$vsDev`" -arch=amd64 -host_arch=amd64 >nul && "
} else {
    $cmdPrefix = ""
}

$rustCmd = "${cmdPrefix}cargo fmt --all -- --check && " +
    "cargo test --offline -p portableos-core -p portableos-models -p portableos-security -p portableos-recovery -p portableos-verification -p portableos-database -p windows-engine -p xivig-os-worker && " +
    "cargo clippy --offline -p portableos-core -p portableos-models -p portableos-security -p portableos-recovery -p windows-engine -p xivig-os-worker -p xivig-os-studio-desktop --all-targets -- -D warnings && " +
    "cargo check --offline -p xivig-os-worker -p xivig-os-studio-desktop --no-default-features && " +
    "cargo check --offline -p xivig-os-worker -p xivig-os-studio-desktop --features experimental-destructive-tools"

cmd /c $rustCmd
if ($LASTEXITCODE -ne 0) {
    throw "Rust safety matrix failed (exit $LASTEXITCODE)"
}

pnpm typecheck
if ($LASTEXITCODE -ne 0) { throw "Frontend typecheck failed" }
pnpm test
if ($LASTEXITCODE -ne 0) { throw "Frontend tests failed" }
pnpm build
if ($LASTEXITCODE -ne 0) { throw "Frontend production build failed" }

Write-Host "=== Automated Safety Matrix PASSED ===" -ForegroundColor Green
Write-Host "Reminder: Disposable VM/VHDX & physical-disk hardware gates remain manual per docs/HARDWARE_TEST_MATRIX.md." -ForegroundColor Yellow
