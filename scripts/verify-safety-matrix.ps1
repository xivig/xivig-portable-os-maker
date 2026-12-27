<#
.SYNOPSIS
    Automated Safety Matrix Verification Runner for Xivig OS Studio (Gate 0.8).

.DESCRIPTION
    Executes the deterministic, non-destructive safety test matrix using `vswhere.exe`
    for portable MSVC Build Tools discovery (no hardcoded VS version path):
    - Rust formatting check (`cargo fmt --all -- --check`)
    - Unit tests across core safety, security, recovery, verification, database & Windows engine crates
    - Clippy strict warnings check (`-D warnings`) across engine, worker & desktop crates
    - Feature-profile compilation checks (`--no-default-features`, default, `experimental-destructive-tools`)
    - Frontend typecheck, Vitest unit tests, and Vite production build

    Pass `-AllowOnline` on a fresh CI runner where Cargo dependencies are not pre-cached.
    Physical disk & disposable Windows VHDX tests remain manual per docs/HARDWARE_TEST_MATRIX.md.
#>
param(
    [switch]$AllowOnline
)

$ErrorActionPreference = "Stop"

Write-Host "=== Xivig OS Studio Safety Matrix (Automated Non-Destructive) ===" -ForegroundColor Cyan

$offlineFlag = if ($AllowOnline) { "" } else { "--offline " }

$vsDev = $null
$vsWhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vsWhere) {
    $installPath = & $vsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
    if ($installPath) {
        $candidate = Join-Path $installPath "Common7\Tools\VsDevCmd.bat"
        if (Test-Path $candidate) { $vsDev = $candidate }
    }
}
if ($vsDev) {
    Write-Host "Using MSVC environment: $vsDev" -ForegroundColor DarkGray
    $cmdPrefix = "call `"$vsDev`" -arch=amd64 -host_arch=amd64 >nul && "
} else {
    Write-Host "vswhere did not find VsDevCmd.bat; assuming linker is already on PATH." -ForegroundColor Yellow
    $cmdPrefix = ""
}

$rustCmd = "${cmdPrefix}cargo fmt --all -- --check && " +
    "cargo test ${offlineFlag}-p portableos-core -p portableos-models -p portableos-security -p portableos-recovery -p portableos-verification -p portableos-database -p portableos-win-raw-handle-id -p windows-engine -p xivig-os-worker && " +
    "cargo clippy ${offlineFlag}-p portableos-core -p portableos-models -p portableos-security -p portableos-recovery -p portableos-win-raw-handle-id -p windows-engine -p xivig-os-worker -p xivig-os-studio-desktop --all-targets -- -D warnings && " +
    "cargo check ${offlineFlag}-p xivig-os-worker -p xivig-os-studio-desktop --no-default-features && " +
    "cargo check ${offlineFlag}-p xivig-os-worker -p xivig-os-studio-desktop --features experimental-destructive-tools"

cmd /c $rustCmd
$rustExit = $LASTEXITCODE
if ($rustExit -ne 0) {
    throw "Rust safety matrix failed (exit $rustExit)"
}

pnpm typecheck
$typecheckExit = $LASTEXITCODE
if ($typecheckExit -ne 0) { throw "Frontend typecheck failed" }
pnpm test
$testExit = $LASTEXITCODE
if ($testExit -ne 0) { throw "Frontend tests failed" }
pnpm build
$buildExit = $LASTEXITCODE
if ($buildExit -ne 0) { throw "Frontend production build failed" }

# Emit machine-readable provenance report (gitignored under target/) for audit traceability.
$reportDir = "target"
if (-not (Test-Path -LiteralPath $reportDir)) { New-Item -ItemType Directory -Path $reportDir | Out-Null }
$commitSha = (git rev-parse HEAD 2>$null | Out-String).Trim()
$report = [ordered]@{
    generatedUtc = (Get-Date).ToUniversalTime().ToString("o")
    commitSha    = $commitSha
    os           = [System.Environment]::OSVersion.VersionString
    offlineMode  = (-not [bool]$AllowOnline)
    toolchains   = [ordered]@{
        rustc = (rustc --version 2>$null | Out-String).Trim()
        node  = (node --version 2>$null | Out-String).Trim()
        pnpm  = (pnpm --version 2>$null | Out-String).Trim()
    }
    exitCodes    = [ordered]@{
        rustMatrix = $rustExit
        typecheck  = $typecheckExit
        vitest     = $testExit
        viteBuild  = $buildExit
    }
}
$reportPath = Join-Path $reportDir "safety-matrix-report.json"
$report | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $reportPath -Encoding UTF8
Write-Host "Machine-readable provenance report written to $reportPath" -ForegroundColor DarkGray

Write-Host "=== Automated Safety Matrix PASSED ===" -ForegroundColor Green
Write-Host "Reminder: Disposable VM/VHDX & physical-disk hardware gates remain manual per docs/HARDWARE_TEST_MATRIX.md." -ForegroundColor Yellow
