# Reproducible clean release build & single-sign contract for Xivig OS Studio
# Explicit 10-step contract (every binary signed EXACTLY ONCE — zero double-signing, zero patching):
# 0. Validate production signing inputs & clean stale bundle/installer outputs
# 1. Build `xivig-os-worker.exe` -> sign ONCE & verify
# 2. Build `xivig-os-studio-desktop.exe` (`tauri build --no-bundle`) -> sign ONCE & verify
# 3. Copy signed desktop exe to `Xivig-OS-Studio-<version>.exe` -> record exact final SHA-256 hashes
# 4. Package with `tauri bundle --bundles nsis,msi --no-binary-patching --no-sign`
# 5. Extract MSI (via msiexec /a) AND NSIS (via 7z.exe, mandatory in production)
# 6. Assert BOTH worker & desktop hashes match final signed outputs byte-for-byte + verify signatures
# 7. Sign final NSIS & MSI installers ONCE, verify signatures, write SHA256SUMS.txt + release-manifest.json
param(
    [switch]$AllowUnsignedDevBuild,
    [switch]$AllowDirtyWorkingTree,
    [switch]$IncludeExperimentalClone,
    [switch]$PortableOnly,
    [string]$CertThumbprint = "",
    [switch]$UseCertStore,
    [string]$SignCertPfx = ""
)

$ErrorActionPreference = "Stop"
$buildStopwatch = [System.Diagnostics.Stopwatch]::StartNew()
function Step-Stamp {
    return ("{0:0.0}s" -f $buildStopwatch.Elapsed.TotalSeconds)
}

# Derive product name and version dynamically from tauri.conf.json (single source of truth).
$tauriConfPath = "apps\desktop\src-tauri\tauri.conf.json"
if (-not (Test-Path -LiteralPath $tauriConfPath)) {
    throw "RELEASE BLOCKED: Missing $tauriConfPath"
}
$tauriConf = Get-Content -LiteralPath $tauriConfPath -Raw | ConvertFrom-Json
$productName = [string]$tauriConf.productName
$appVersion = [string]$tauriConf.version
if ([string]::IsNullOrWhiteSpace($productName) -or [string]::IsNullOrWhiteSpace($appVersion)) {
    throw "RELEASE BLOCKED: productName/version missing in $tauriConfPath"
}
$portableExeName = ($productName -replace '\s+', '-') + "-$appVersion.exe"
$portableExe = "target\release\$portableExeName"
$desktopExe = "target\release\xivig-os-studio-desktop.exe"
$workerExe = "target\release\xivig-os-worker.exe"
$nsisInstaller = "target\release\bundle\nsis\${productName}_${appVersion}_x64-setup.exe"
$msiInstaller = "target\release\bundle\msi\${productName}_${appVersion}_x64_en-US.msi"
Write-Output "[0/7] Release target: $productName v$appVersion ($($tauriConf.identifier))"

# Production mode requires publisher pin AND either Windows Cert Store/HSM or an existing PFX file.
# PFX password (if needed) is read from `$env:XIVIG_SIGN_PFX_PASSWORD` — never as a script parameter.
$useSignedWorker = -not $AllowUnsignedDevBuild
if ($useSignedWorker) {
    if ([string]::IsNullOrWhiteSpace($CertThumbprint) -or ($CertThumbprint.Trim().Length -ne 40)) {
        throw "RELEASE BLOCKED: Production builds require `-CertThumbprint <40-hex-thumbprint>` (or pass `-AllowUnsignedDevBuild` for local unsigned testing)."
    }
    if (-not $UseCertStore -and ([string]::IsNullOrWhiteSpace($SignCertPfx) -or -not (Test-Path $SignCertPfx))) {
        throw "RELEASE BLOCKED: Production builds require either `-UseCertStore` (recommended HSM/store) or an existing `-SignCertPfx <path-to-pfx>`. Refusing to package unsigned binaries."
    }
} else {
    Write-Warning "Building with -AllowUnsignedDevBuild: unsigned binaries will be permitted (NOT for public release)."
}

# Mandatory tool check BEFORE starting build in production mode.
$sevenZip = Get-Command 7z.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $sevenZip -and (Test-Path "C:\Program Files\7-Zip\7z.exe")) {
    $sevenZip = "C:\Program Files\7-Zip\7z.exe"
}
if ($useSignedWorker -and -not $sevenZip) {
    throw "RELEASE BLOCKED: 7z.exe is required for mandatory NSIS payload extraction in production builds. Install 7-Zip or pass -AllowUnsignedDevBuild for local dev."
}

# Auto-discover signtool.exe on PATH or under Windows Kits x64 SDK bins (fail fast in production).
$signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $signtool -and ${env:ProgramFiles(x86)}) {
    $kitsBin = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    if (Test-Path $kitsBin) {
        $signtool = Get-ChildItem -Path $kitsBin -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
            Sort-Object { [version]$_.Name } -Descending |
            ForEach-Object { Join-Path $_.FullName "x64\signtool.exe" } |
            Where-Object { Test-Path $_ } |
            Select-Object -First 1
    }
}
if ($useSignedWorker -and -not $signtool) {
    throw "RELEASE BLOCKED: signtool.exe not found on PATH or under Windows Kits\10\bin\*\x64; install Windows SDK Signing Tools."
}
if ($signtool) {
    Write-Output "[0/7] Using signtool: $signtool"
}

# Locate VsDevCmd.bat via vswhere.exe instead of hardcoding a workstation path.
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere)) {
    throw "vswhere.exe not found at `$vswhere`. Install Visual Studio Build Tools with C++ workload."
}
$vsInstall = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | Select-Object -First 1
$msvcVersion = (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion | Select-Object -First 1)
if ([string]::IsNullOrWhiteSpace($msvcVersion)) { $msvcVersion = "unknown" }
if ([string]::IsNullOrWhiteSpace($vsInstall)) {
    throw "No Visual Studio installation with MSVC x64 C++ tools was found by vswhere.exe."
}
$vsDevCmd = Join-Path $vsInstall "Common7\Tools\VsDevCmd.bat"
if (-not (Test-Path $vsDevCmd)) {
    throw "VsDevCmd.bat missing at `$vsDevCmd`."
}
Write-Output "[0/7] Using MSVC environment: $vsDevCmd"

# Windows PowerShell 5.1 treats stderr lines from native commands as terminating ErrorRecords
# when $ErrorActionPreference = "Stop" and stderr is redirected (2>&1 / 2>$null).
function Invoke-NativeCapture {
    param([scriptblock]$Command)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $lines = @(& $Command 2>&1 | ForEach-Object { "$_" })
        return ($lines -join "`n").Trim()
    } finally {
        $ErrorActionPreference = $prev
    }
}

# Prefer direct local tauri.cmd over repeated `pnpm --filter` wrapper calls (saves ~10-15s/build).
$tauriBin = Resolve-Path "apps\desktop\node_modules\.bin\tauri.cmd" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Path
if ($tauriBin) {
    $tauriPrefix = "`"$tauriBin`""
} else {
    $tauriPrefix = "pnpm --filter @xivig/desktop tauri"
}

# Mandatory Tauri CLI capability preflight (`--no-binary-patching` & `--no-sign`) when bundling.
if (-not $PortableOnly) {
    $bundleHelp = Invoke-NativeCapture {
        if ($tauriBin) { & $tauriBin bundle --help } else { pnpm --filter @xivig/desktop tauri bundle --help }
    }
    if ($LASTEXITCODE -ne 0) {
        throw "RELEASE BLOCKED: Failed to run 'tauri bundle --help' (exit $LASTEXITCODE): $bundleHelp"
    }
    if ($bundleHelp -notmatch '--no-binary-patching' -or $bundleHelp -notmatch '--no-sign') {
        throw "RELEASE BLOCKED: Installed Tauri CLI does not advertise required --no-binary-patching / --no-sign flags."
    }
}
$tauriCliVersion = ((Invoke-NativeCapture {
    if ($tauriBin) { & $tauriBin --version } else { pnpm --filter @xivig/desktop tauri --version }
}) -split "`r?`n" | Where-Object { $_ -and $_ -notmatch '^\$\s' } | Select-Object -Last 1)
$rustcVersion = ((Invoke-NativeCapture { rustc --version }) -split "`r?`n" | Where-Object { $_ } | Select-Object -Last 1)
$nodeVersion = ((Invoke-NativeCapture { node --version }) -split "`r?`n" | Where-Object { $_ } | Select-Object -Last 1)
$pnpmVersion = ((Invoke-NativeCapture { pnpm --version }) -split "`r?`n" | Where-Object { $_ } | Select-Object -Last 1)
$gitCommit = Invoke-NativeCapture { git rev-parse HEAD }
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($gitCommit)) { $gitCommit = "none" }
if ($useSignedWorker -and $gitCommit -eq "none") {
    throw "RELEASE BLOCKED: Production builds require a valid git commit revision (git rev-parse HEAD failed). Commit sources before cutting a production release or pass -AllowUnsignedDevBuild."
}
$gitStatus = Invoke-NativeCapture { git status --porcelain }
$gitWorkingTreeClean = ($LASTEXITCODE -eq 0) -and [string]::IsNullOrWhiteSpace($gitStatus)
if ($useSignedWorker -and -not $gitWorkingTreeClean -and -not $AllowDirtyWorkingTree) {
    throw "RELEASE BLOCKED: Production builds require a clean git working tree (uncommitted changes detected). Commit all changes first, or pass -AllowDirtyWorkingTree for local dev testing."
}
$windowsSdkVersion = if ($signtool -and ($signtool -match 'Windows Kits\\10\\bin\\(\d+\.\d+\.\d+\.\d+)\\')) { $matches[1] } else { "unknown" }
$signtoolVersion = if ($signtool -and (Test-Path $signtool)) { [string](Get-Item -LiteralPath $signtool).VersionInfo.FileVersion } else { "unknown" }
$osVersion = [System.Environment]::OSVersion.VersionString
$workerFeatures = if ($IncludeExperimentalClone) { @("experimental-destructive-tools") } else { @() }
$desktopFeatures = @()
if ($useSignedWorker) { $desktopFeatures += "require-signed-worker" }
if ($IncludeExperimentalClone) { $desktopFeatures += "experimental-destructive-tools" }
$buildFeatures = if ($desktopFeatures.Count -gt 0) { $desktopFeatures -join "," } else { "default" }

# Clean stale installer/manifest outputs so a previous build can never be silently reused.
foreach ($stale in @(
    "target\release\bundle",
    "target\release\wix",
    "target\release\nsis",
    $portableExe
)) {
    if (Test-Path $stale) {
        Remove-Item -Recurse -Force $stale
    }
}
Get-ChildItem -Path "target\release" -Filter "Xivig-PortableOS-*.exe" -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
Get-ChildItem -Path "target\release" -Filter "Xivig-OS-Studio-*.exe" -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue

$env:XIVIG_WORKER_CERT_THUMBPRINT = $CertThumbprint

function Assert-ValidSignature {
    param([string]$TargetPath)
    if (-not $useSignedWorker) { return }
    $sig = Get-AuthenticodeSignature -LiteralPath $TargetPath
    if ($sig.Status -ne "Valid") {
        throw "RELEASE BLOCKED: Authenticode signature invalid for $TargetPath (status: $($sig.Status))."
    }
    $actualThumb = if ($sig.SignerCertificate) { $sig.SignerCertificate.Thumbprint.ToUpperInvariant() } else { "" }
    if ($actualThumb -ne $CertThumbprint.Trim().ToUpperInvariant()) {
        throw "RELEASE BLOCKED: Signer thumbprint mismatch for $TargetPath (got '$actualThumb', expected '$CertThumbprint')."
    }
}

function Invoke-CodeSign {
    param([string]$TargetPath)
    if (-not $useSignedWorker) { return }
    if (-not $signtool) {
        throw "RELEASE BLOCKED: signtool.exe not found; install Windows SDK Signing Tools."
    }
    if ($UseCertStore) {
        $signArgs = @("sign", "/fd", "SHA256", "/tr", "http://timestamp.digicert.com", "/td", "SHA256", "/d", "Xivig OS Studio", "/du", "https://github.com/xivig/xivig-portable-os-maker", "/sha1", $CertThumbprint.Trim(), $TargetPath)
    } else {
        $signArgs = @("sign", "/fd", "SHA256", "/tr", "http://timestamp.digicert.com", "/td", "SHA256", "/d", "Xivig OS Studio", "/du", "https://github.com/xivig/xivig-portable-os-maker", "/f", $SignCertPfx)
        if (-not [string]::IsNullOrWhiteSpace($env:XIVIG_SIGN_PFX_PASSWORD)) {
            Write-Warning "Using PFX password from XIVIG_SIGN_PFX_PASSWORD env var; prefer -UseCertStore/HSM for production."
            $signArgs += @("/p", $env:XIVIG_SIGN_PFX_PASSWORD)
        }
        $signArgs += $TargetPath
    }
    & $signtool @signArgs
    if ($LASTEXITCODE -ne 0) { throw "RELEASE BLOCKED: signtool failed for $TargetPath (exit $LASTEXITCODE)" }
    Assert-ValidSignature -TargetPath $TargetPath
}

Write-Output "[1/7] Building xivig-os-worker.exe + xivig-os-studio-desktop.exe in a single MSVC session [$(Step-Stamp)]..."
$workerCargoArgs = "cargo build --release -p xivig-os-worker --offline"
if ($workerFeatures.Count -gt 0) {
    $workerCargoArgs += " --features " + ($workerFeatures -join ",")
}
$buildArgs = @("build", "--no-bundle")
if ($desktopFeatures.Count -gt 0) {
    $buildArgs += @("--features", ($desktopFeatures -join ","))
}
$tauriBuildCmd = "$tauriPrefix " + ($buildArgs -join " ")
# Note: running worker + desktop inside ONE VsDevCmd session avoids spawning MSVC dev-env twice.
cmd.exe /c "call ""$vsDevCmd"" -arch=x64 -no_logo && $workerCargoArgs && pushd apps\desktop && $tauriBuildCmd && popd"
if ($LASTEXITCODE -ne 0) { throw "Release build failed (worker or desktop)" }
if (-not (Test-Path $workerExe)) { throw "RELEASE BLOCKED: Missing $workerExe after build" }
if (-not (Test-Path $desktopExe)) { throw "RELEASE BLOCKED: Missing $desktopExe after build" }

Write-Output "[2/7] Signing worker & desktop ONCE & recording exact SHA-256 hashes [$(Step-Stamp)]..."
Invoke-CodeSign -TargetPath $workerExe
$expectedWorkerHash = (Get-FileHash -LiteralPath $workerExe -Algorithm SHA256).Hash.ToLowerInvariant()
Invoke-CodeSign -TargetPath $desktopExe
Copy-Item $desktopExe $portableExe -Force
Assert-ValidSignature -TargetPath $portableExe
$expectedDesktopHash = (Get-FileHash -LiteralPath $desktopExe -Algorithm SHA256).Hash.ToLowerInvariant()

$nsisExtractionVerified = $false
$msiEmbeddedWorkerDir = ""
$msiEmbeddedDesktopSha256 = ""
$nsisEmbeddedWorkerDir = ""
$nsisEmbeddedDesktopSha256 = ""

if ($PortableOnly) {
    Write-Output "[3-6/7] -PortableOnly: skipping NSIS/MSI bundling & extraction [$(Step-Stamp)]."
} else {
Write-Output "[3/7] Bundling pre-signed binaries (--no-binary-patching --no-sign preserves exact hashes) [$(Step-Stamp)]..."
$bundleArgs = @("bundle", "--bundles", "nsis,msi", "--no-binary-patching", "--no-sign")
if ($desktopFeatures.Count -gt 0) {
    $bundleArgs += @("--features", ($desktopFeatures -join ","))
}
$bundleCmd = "$tauriPrefix " + ($bundleArgs -join " ")
cmd.exe /c "call ""$vsDevCmd"" -arch=x64 -no_logo && pushd apps\desktop && $bundleCmd && popd"
if ($LASTEXITCODE -ne 0) { throw "Tauri bundle step failed" }

foreach ($artifact in @($nsisInstaller, $msiInstaller)) {
    if (-not (Test-Path $artifact)) {
        throw "RELEASE BLOCKED: Required installer was not freshly produced: $artifact"
    }
}

Write-Output "[4/7] Signing final NSIS & MSI installers ONCE & verifying [$(Step-Stamp)]..."
Invoke-CodeSign -TargetPath $nsisInstaller
Invoke-CodeSign -TargetPath $msiInstaller

Write-Output "[5/7] Verifying MSI extracted payload (exact worker + desktop SHA-256 & signatures) [$(Step-Stamp)]..."
$wixManifest = "target\release\wix\x64\main.wxs"
$nsisManifest = "target\release\nsis\x64\installer.nsi"
if (-not (Test-Path $wixManifest) -or -not (Select-String -Path $wixManifest -Pattern 'Name="xivig-os-worker\.exe"' -Quiet)) {
    throw "RELEASE BLOCKED: xivig-os-worker.exe destination missing from WiX MSI manifest ($wixManifest)."
}
if (-not (Test-Path $nsisManifest) -or -not (Select-String -Path $nsisManifest -Pattern 'File /a "/oname=xivig-os-worker\.exe"' -Quiet)) {
    throw "RELEASE BLOCKED: xivig-os-worker.exe root destination missing from NSIS installer manifest ($nsisManifest)."
}

$extractDir = Join-Path ([System.IO.Path]::GetTempPath()) ("xivig-msi-verify-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $extractDir | Out-Null
try {
    $msiAbs = (Resolve-Path $msiInstaller).Path
    $p = Start-Process msiexec.exe -ArgumentList @("/a", "`"$msiAbs`"", "/qn", "TARGETDIR=`"$extractDir`"") -Wait -PassThru
    if ($p.ExitCode -ne 0) {
        throw "RELEASE BLOCKED: msiexec payload extraction failed (exit $($p.ExitCode))."
    }
    $msiWorkers = @(Get-ChildItem -Path $extractDir -Recurse -Filter "xivig-os-worker.exe")
    $msiDesktops = @(Get-ChildItem -Path $extractDir -Recurse -Filter "xivig-os-studio-desktop.exe")
    if ($msiWorkers.Count -ne 1 -or $msiDesktops.Count -ne 1) {
        throw "RELEASE BLOCKED: Extracted MSI must contain exactly 1 worker (found $($msiWorkers.Count)) and 1 desktop (found $($msiDesktops.Count))."
    }
    $msiWorker = $msiWorkers[0]
    $msiDesktop = $msiDesktops[0]
    $workerDirValid = ($msiWorker.DirectoryName -eq $msiDesktop.DirectoryName) -or ($msiWorker.DirectoryName -eq (Join-Path $msiDesktop.DirectoryName "resources"))
    if (-not $workerDirValid) {
        throw "RELEASE BLOCKED: Unexpected MSI worker directory ($($msiWorker.DirectoryName)) relative to desktop ($($msiDesktop.DirectoryName))."
    }
    $msiEmbeddedWorkerDir = $msiWorker.DirectoryName.Substring($extractDir.Length).TrimStart('\', '/')
    $actualMsiWorkerHash = (Get-FileHash -LiteralPath $msiWorker.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualMsiWorkerHash -ne $expectedWorkerHash) {
        throw "RELEASE BLOCKED: Extracted MSI worker SHA-256 does not match signed build output."
    }
    $msiEmbeddedDesktopSha256 = (Get-FileHash -LiteralPath $msiDesktop.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($msiEmbeddedDesktopSha256 -ne $expectedDesktopHash) {
        throw "RELEASE BLOCKED: Extracted MSI desktop SHA-256 ($msiEmbeddedDesktopSha256) does not match signed build output ($expectedDesktopHash)."
    }
    Assert-ValidSignature -TargetPath $msiWorker.FullName
    Assert-ValidSignature -TargetPath $msiDesktop.FullName
    Write-Output "Verified MSI extracted payload: BOTH worker & desktop matched byte-for-byte ($msiEmbeddedWorkerDir)."
} finally {
    if (Test-Path $extractDir) { Remove-Item -Recurse -Force $extractDir -ErrorAction SilentlyContinue }
}

Write-Output "[6/7] Verifying NSIS extracted payload (mandatory in production) [$(Step-Stamp)]..."
if ($sevenZip) {
    $nsisExtractDir = Join-Path ([System.IO.Path]::GetTempPath()) ("xivig-nsis-verify-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $nsisExtractDir | Out-Null
    try {
        & $sevenZip x -y "-o$nsisExtractDir" $nsisInstaller | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "RELEASE BLOCKED: 7z extraction of NSIS installer failed (exit $LASTEXITCODE)."
        }
        $nsisWorkers = @(Get-ChildItem -Path $nsisExtractDir -Recurse -Filter "xivig-os-worker.exe")
        $nsisDesktops = @(Get-ChildItem -Path $nsisExtractDir -Recurse -Filter "xivig-os-studio-desktop.exe")
        if ($nsisWorkers.Count -ne 1 -or $nsisDesktops.Count -ne 1) {
            throw "RELEASE BLOCKED: Extracted NSIS must contain exactly 1 worker (found $($nsisWorkers.Count)) and 1 desktop (found $($nsisDesktops.Count))."
        }
        $nsisWorker = $nsisWorkers[0]
        $nsisDesktop = $nsisDesktops[0]
        $nsisWorkerDirValid = ($nsisWorker.DirectoryName -eq $nsisDesktop.DirectoryName) -or ($nsisWorker.DirectoryName -eq (Join-Path $nsisDesktop.DirectoryName "resources"))
        if (-not $nsisWorkerDirValid) {
            throw "RELEASE BLOCKED: Unexpected NSIS worker directory ($($nsisWorker.DirectoryName)) relative to desktop ($($nsisDesktop.DirectoryName))."
        }
        $nsisEmbeddedWorkerDir = $nsisWorker.DirectoryName.Substring($nsisExtractDir.Length).TrimStart('\', '/')
        $actualNsisWorkerHash = (Get-FileHash -LiteralPath $nsisWorker.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualNsisWorkerHash -ne $expectedWorkerHash) {
            throw "RELEASE BLOCKED: Extracted NSIS worker SHA-256 does not match signed build output."
        }
        $nsisEmbeddedDesktopSha256 = (Get-FileHash -LiteralPath $nsisDesktop.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($nsisEmbeddedDesktopSha256 -ne $expectedDesktopHash) {
            throw "RELEASE BLOCKED: Extracted NSIS desktop SHA-256 ($nsisEmbeddedDesktopSha256) does not match signed build output ($expectedDesktopHash)."
        }
        Assert-ValidSignature -TargetPath $nsisWorker.FullName
        Assert-ValidSignature -TargetPath $nsisDesktop.FullName
        $nsisExtractionVerified = $true
        Write-Output "Verified NSIS extracted payload via 7z: BOTH worker & desktop matched byte-for-byte ($nsisEmbeddedWorkerDir)."
    } finally {
        if (Test-Path $nsisExtractDir) { Remove-Item -Recurse -Force $nsisExtractDir -ErrorAction SilentlyContinue }
    }
} else {
    Write-Warning "7z.exe not installed: NSIS payload verified by manifest only (dev build; mandatory in production)."
}
}

Write-Output "[7/7] Writing portable ZIP, verified SHA256SUMS.txt, and release-manifest.json..."
$portableDir = "target\release\bundle\portable"
$portableZipName = ($productName -replace '\s+', '-') + "-$appVersion-portable.zip"
$portableZip = Join-Path $portableDir $portableZipName
$portableStage = Join-Path ([System.IO.Path]::GetTempPath()) ("xivig-portable-stage-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $portableDir -Force | Out-Null
New-Item -ItemType Directory -Path $portableStage -Force | Out-Null
$portableZipSha256 = ""
try {
    Copy-Item -LiteralPath $portableExe -Destination (Join-Path $portableStage $portableExeName) -Force
    Copy-Item -LiteralPath $workerExe -Destination (Join-Path $portableStage "xivig-os-worker.exe") -Force
    if (Test-Path -LiteralPath "resources\ventoy\Ventoy2Disk.exe") {
        $vStage = Join-Path $portableStage "ventoy"
        New-Item -ItemType Directory -Path $vStage -Force | Out-Null
        Copy-Item -Recurse -Force "resources\ventoy\*" $vStage
        Get-ChildItem -Path $vStage -Filter "ventoy-*.zip" -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
        $relV = Join-Path (Split-Path $portableExe -Parent) "ventoy"
        New-Item -ItemType Directory -Path $relV -Force | Out-Null
        Copy-Item -Recurse -Force "resources\ventoy\*" $relV -ErrorAction SilentlyContinue
        Get-ChildItem -Path $relV -Filter "ventoy-*.zip" -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
    }
    @"
$productName $appVersion (Portable Bundle)

Keep BOTH executables in the SAME folder:
  - $portableExeName
  - xivig-os-worker.exe

Copying only $portableExeName without xivig-os-worker.exe will disable real disk writes.
"@ | Set-Content -LiteralPath (Join-Path $portableStage "PORTABLE-README.txt") -Encoding UTF8
    if (Test-Path -LiteralPath $portableZip) { Remove-Item -LiteralPath $portableZip -Force }
    $bsdtar = Join-Path $env:SystemRoot "System32\tar.exe"
    if (Test-Path -LiteralPath $bsdtar) {
        & $bsdtar --format=zip -cf $portableZip -C $portableStage $portableExeName "xivig-os-worker.exe" "PORTABLE-README.txt"
        if ($LASTEXITCODE -ne 0) { throw "tar.exe portable ZIP creation failed (exit $LASTEXITCODE)" }
    } else {
        Compress-Archive -Path (Join-Path $portableStage "*") -DestinationPath $portableZip -CompressionLevel Optimal
    }
    $portableZipSha256 = (Get-FileHash -LiteralPath $portableZip -Algorithm SHA256).Hash.ToLowerInvariant()
    "$portableZipSha256  $portableZipName" | Set-Content -LiteralPath "$portableZip.sha256" -Encoding UTF8
    Write-Output "Created portable bundle: $portableZip [$(Step-Stamp)]"
} finally {
    if (Test-Path $portableStage) { Remove-Item -Recurse -Force $portableStage -ErrorAction SilentlyContinue }
}

$files = if ($PortableOnly) { @($portableExe, $desktopExe, $workerExe) } else { @($portableExe, $desktopExe, $workerExe, $nsisInstaller, $msiInstaller) }
$cachedHashes = @{
    $workerExe  = $expectedWorkerHash
    $desktopExe = $expectedDesktopHash
    $portableExe = $expectedDesktopHash
}
$artifacts = @()
$lines = foreach ($f in $files) {
    $item = Get-Item $f
    $h = if ($cachedHashes.ContainsKey($f)) { $cachedHashes[$f] } else { (Get-FileHash $f -Algorithm SHA256).Hash.ToLower() }
    $artifacts += [ordered]@{
        path      = $f
        sizeBytes = $item.Length
        sha256    = $h
    }
    "$h  $f  ($([math]::Round($item.Length/1MB,2)) MB)"
}
$lines | Set-Content "target\release\bundle\SHA256SUMS.txt" -Encoding UTF8

$workerSig = Get-AuthenticodeSignature -LiteralPath $workerExe
$certSubject = if ($workerSig.SignerCertificate) { $workerSig.SignerCertificate.Subject } else { "unsigned" }
$certNotAfterUtc = if ($workerSig.SignerCertificate) { $workerSig.SignerCertificate.NotAfter.ToUniversalTime().ToString("o") } else { "" }
$signingTimestamped = ($null -ne $workerSig.TimeStamperCertificate)

$manifest = [ordered]@{
    productName              = $productName
    identifier               = [string]$tauriConf.identifier
    version                  = $appVersion
    signingContract          = "single-sign-no-binary-patching"
    builtAtUtc               = (Get-Date).ToUniversalTime().ToString("o")
    mode                     = if ($useSignedWorker) { "signed-production" } else { "unsigned-dev" }
    releaseConfiguration     = "release"
    buildFeatures            = $buildFeatures
    certThumbprint           = if ($useSignedWorker) { $CertThumbprint.Trim().ToUpperInvariant() } else { "unsigned-dev" }
    certSubject              = $certSubject
    certNotAfterUtc          = $certNotAfterUtc
    signingTimestamped       = $signingTimestamped
    toolchain                = [ordered]@{
        rustc               = $rustcVersion
        tauriCli            = $tauriCliVersion
        node                = $nodeVersion
        pnpm                = $pnpmVersion
        msvc                = $msvcVersion
        windowsSdk          = $windowsSdkVersion
        signtool            = $signtoolVersion
        osVersion           = $osVersion
        gitCommit           = $gitCommit
        gitWorkingTreeClean = $gitWorkingTreeClean
    }
    expectedWorkerSha256     = $expectedWorkerHash
    expectedDesktopSha256    = $expectedDesktopHash
    msiWorkerRelativeDir     = $msiEmbeddedWorkerDir
    msiEmbeddedDesktopSha256 = $msiEmbeddedDesktopSha256
    nsisExtractionVerified   = $nsisExtractionVerified
    nsisWorkerRelativeDir    = $nsisEmbeddedWorkerDir
    nsisEmbeddedDesktopSha256 = $nsisEmbeddedDesktopSha256
    portableZip              = $portableZip
    portableZipSha256        = $portableZipSha256
    artifacts                = $artifacts
}
$manifest | ConvertTo-Json -Depth 4 | Set-Content "target\release\bundle\release-manifest.json" -Encoding UTF8
$lines
