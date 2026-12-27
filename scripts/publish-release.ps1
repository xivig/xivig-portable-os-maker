# Automated Windows Release Pipeline for Xivig OS Studio
# One command to build, sign, verify, tag, push, and publish EXE + MSI + Portable ZIP to GitHub Releases.
#
# Example (signed release from Windows Certificate Store):
#   .\scripts\publish-release.ps1 -Version 1.3.0 -UseCertStore -CertThumbprint F33C731FC274306880D204FD63F6664A3A3DE109
#
# Optional flags:
#   -IncludeExperimentalClone   Enable real-mode Disk Clone & OS Migration (`experimental-destructive-tools`)
#   -Prerelease                 Mark the GitHub Release as a pre-release
#   -SkipBuild                  Skip build-release.ps1 and only verify/tag/upload existing artifacts
#   -SkipUpload                 Build & verify locally without pushing tags or creating a GitHub Release
#   -DryRun                     Print planned actions without tagging, pushing, or uploading
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$')]
    [string]$Version,
    [string]$CertThumbprint = "",
    [switch]$UseCertStore,
    [string]$SignCertPfx = "",
    [switch]$AllowUnsignedDevBuild,
    [switch]$IncludeExperimentalClone,
    [switch]$Prerelease,
    [switch]$SkipBuild,
    [switch]$SkipUpload,
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$tag = "v$Version"
$isPre = $Prerelease -or ($Version -match '-(rc|alpha|beta)')

Write-Output "=== Xivig OS Studio Automated Release: $tag ==="

# 0. Block experimental destructive features from being published as a stable / latest release
if ($IncludeExperimentalClone -and -not $Prerelease) {
    throw "RELEASE BLOCKED: -IncludeExperimentalClone requires -Prerelease (experimental destructive tools cannot be published as a stable/latest release)."
}

# 1. Confirm single-version alignment across Cargo.toml, package.json, and tauri.conf.json
$cargoToml = Get-Content -LiteralPath "Cargo.toml" -Raw
if ($cargoToml -notmatch "(?m)^\[workspace\.package\]\s*\r?\nversion\s*=\s*""$([regex]::Escape($Version))""") {
    throw "RELEASE BLOCKED: Cargo.toml [workspace.package] version does not match $Version."
}
$pkgJson = Get-Content -LiteralPath "apps\desktop\package.json" -Raw | ConvertFrom-Json
if ([string]$pkgJson.version -ne $Version) {
    throw "RELEASE BLOCKED: apps/desktop/package.json version ($($pkgJson.version)) does not match $Version."
}
$tauriConf = Get-Content -LiteralPath "apps\desktop\src-tauri\tauri.conf.json" -Raw | ConvertFrom-Json
if ([string]$tauriConf.version -ne $Version) {
    throw "RELEASE BLOCKED: apps/desktop/src-tauri/tauri.conf.json version ($($tauriConf.version)) does not match $Version."
}
$productName = [string]$tauriConf.productName
$portableExeName = ($productName -replace '\s+', '-') + "-$Version.exe"
$portableZipName = ($productName -replace '\s+', '-') + "-$Version-portable.zip"
$nsisName = "${productName}_${Version}_x64-setup.exe"
$msiName = "${productName}_${Version}_x64_en-US.msi"

# 2. Require clean working tree before building/tagging
$dirty = git status --porcelain
if (-not [string]::IsNullOrWhiteSpace($dirty) -and -not $DryRun) {
    throw "RELEASE BLOCKED: Working tree is not clean. Commit or stash changes before running publish-release.ps1."
}

# 3. Build, sign, bundle, and verify installer payloads
if (-not $SkipBuild) {
    $buildArgs = @{}
    if ($AllowUnsignedDevBuild) {
        $buildArgs["AllowUnsignedDevBuild"] = $true
    } else {
        if ([string]::IsNullOrWhiteSpace($CertThumbprint)) {
            throw "RELEASE BLOCKED: Provide -CertThumbprint <40-hex> (with -UseCertStore or -SignCertPfx), or -AllowUnsignedDevBuild."
        }
        $buildArgs["CertThumbprint"] = $CertThumbprint
        if ($UseCertStore) { $buildArgs["UseCertStore"] = $true }
        if (-not [string]::IsNullOrWhiteSpace($SignCertPfx)) { $buildArgs["SignCertPfx"] = $SignCertPfx }
    }
    if ($IncludeExperimentalClone) { $buildArgs["IncludeExperimentalClone"] = $true }
    if ($DryRun) {
        Write-Output "[DRY-RUN] Would run: .\scripts\build-release.ps1 with $($buildArgs.Keys -join ', ')"
    } else {
        & "$PSScriptRoot\build-release.ps1" @buildArgs
        if ($LASTEXITCODE -ne 0) { throw "build-release.ps1 failed (exit $LASTEXITCODE)" }
    }
}

# 4. Verify checksums, Authenticode signatures, and worker startup guard
if ($DryRun) {
    Write-Output "[DRY-RUN] Would verify checksums & installed worker startup."
} else {
    if ($AllowUnsignedDevBuild) {
        & "$PSScriptRoot\verify-release-checksums.ps1" -HashOnly
        if ($LASTEXITCODE -ne 0) { throw "verify-release-checksums.ps1 failed (exit $LASTEXITCODE)" }
        & "$PSScriptRoot\test-installed-worker-startup.ps1" -InstallDir "target\release" -AllowUnsignedDevBuild
        if ($LASTEXITCODE -ne 0) { throw "test-installed-worker-startup.ps1 failed (exit $LASTEXITCODE)" }
    } else {
        & "$PSScriptRoot\verify-release-checksums.ps1" -ExpectedThumbprint $CertThumbprint
        if ($LASTEXITCODE -ne 0) { throw "verify-release-checksums.ps1 failed (exit $LASTEXITCODE)" }
        & "$PSScriptRoot\test-installed-worker-startup.ps1" -InstallDir "target\release" -ExpectedThumbprint $CertThumbprint
        if ($LASTEXITCODE -ne 0) { throw "test-installed-worker-startup.ps1 failed (exit $LASTEXITCODE)" }
    }
}

# 5. Collect exact release assets
$assets = @(
    "target\release\$portableExeName",
    "target\release\xivig-os-worker.exe",
    "target\release\bundle\portable\$portableZipName",
    "target\release\bundle\portable\$portableZipName.sha256",
    "target\release\bundle\nsis\$nsisName",
    "target\release\bundle\msi\$msiName",
    "target\release\bundle\SHA256SUMS.txt",
    "target\release\bundle\release-manifest.json"
)
if (-not $DryRun) {
    foreach ($a in $assets) {
        if (-not (Test-Path -LiteralPath $a)) {
            throw "RELEASE BLOCKED: Expected release asset missing: $a"
        }
    }
}

if ($SkipUpload) {
    Write-Output "=== Build & verification complete (-SkipUpload). Assets ready in target\release\bundle ==="
    exit 0
}

# 6. Verify GitHub CLI authentication
if (-not $DryRun) {
    $gh = Get-Command gh -ErrorAction SilentlyContinue
    if (-not $gh) {
        throw "RELEASE BLOCKED: GitHub CLI (gh) is not installed or not on PATH."
    }
    gh auth status | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "RELEASE BLOCKED: GitHub CLI is not authenticated. Run 'gh auth login' first."
    }
}

# 7. Create annotated git tag if not present, then push branch & tag
$existingTag = git tag -l $tag
if ($DryRun) {
    Write-Output "[DRY-RUN] Would tag $tag (if missing), push branch + tag, and publish GitHub Release with:"
    $assets | ForEach-Object { Write-Output "  - $_" }
    exit 0
}

if ([string]::IsNullOrWhiteSpace($existingTag)) {
    git tag -a $tag -m "$productName $tag"
    if ($LASTEXITCODE -ne 0) { throw "git tag failed (exit $LASTEXITCODE)" }
}
git push origin HEAD
if ($LASTEXITCODE -ne 0) { throw "git push HEAD failed (exit $LASTEXITCODE)" }
git push origin $tag
if ($LASTEXITCODE -ne 0) { throw "git push $tag failed (exit $LASTEXITCODE)" }

# 8. Publish (or update) GitHub Release and upload all assets
$modeLabel = if ($AllowUnsignedDevBuild) {
    " (Unsigned Dev Build)"
} elseif ($IncludeExperimentalClone) {
    " (Experimental Raw Clone Prerelease)"
} else {
    ""
}
$title = "$productName $tag$modeLabel"
$scopeNote = if ($IncludeExperimentalClone) {
    "**EXPERIMENTAL PRERELEASE:** Includes ``experimental-destructive-tools`` (real-mode Raw Disk Clone). Do NOT treat raw disk cloning as production-ready."
} else {
    "Standard signed release (``partition-utility-real`` and ``os-migration-real`` enabled; ``experimental-destructive-tools`` / ``RawDiskClone`` disabled)."
}
$notes = @"
Signed Windows release for **$productName $tag** verified against ``SHA256SUMS.txt`` and ``release-manifest.json``.

**Assets included:**
- **Portable Executable:** ``$portableExeName`` (+ ``xivig-os-worker.exe``)
- **Portable Bundle ZIP:** ``$portableZipName`` (+ ``.sha256``)
- **Windows NSIS Installer:** ``$nsisName``
- **Windows MSI Installer:** ``$msiName``
- **Integrity Manifests:** ``SHA256SUMS.txt``, ``release-manifest.json``

**Scope:** $scopeNote Conventional Windows deployment to verified internal/external HDDs and SSDs. No Windows To Go or arbitrary cross-computer portability guarantee. Native Linux deployment remains dry-run/experimental.
"@

$notesFile = Join-Path ([System.IO.Path]::GetTempPath()) ("xivig-release-notes-" + [guid]::NewGuid().ToString("N") + ".md")
Set-Content -LiteralPath $notesFile -Value $notes -Encoding UTF8
try {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    gh release view $tag *> $null
    $releaseExists = ($LASTEXITCODE -eq 0)
    $ErrorActionPreference = $prevEap
    if ($releaseExists) {
        Write-Output "Release $tag already exists — uploading/clobbering assets..."
        gh release upload $tag @assets --clobber
        if ($LASTEXITCODE -ne 0) { throw "gh release upload failed (exit $LASTEXITCODE)" }
        gh release edit $tag --title $title --notes-file $notesFile
        if ($LASTEXITCODE -ne 0) { throw "gh release edit failed (exit $LASTEXITCODE)" }
    } else {
        $createArgs = @("release", "create", $tag) + $assets + @("--title", $title, "--notes-file", $notesFile, "--generate-notes")
        if ($isPre -or $IncludeExperimentalClone) {
            $createArgs += "--prerelease"
        } else {
            $createArgs += "--latest"
        }
        & gh @createArgs
        if ($LASTEXITCODE -ne 0) { throw "gh release create failed (exit $LASTEXITCODE)" }
    }
} finally {
    Remove-Item -LiteralPath $notesFile -Force -ErrorAction SilentlyContinue
}

Write-Output "=== Release $tag published successfully! ==="
gh release view $tag --json url --jq .url
