# Standalone release checksum & Authenticode signature verifier
# Production mode (default) REQUIRES `-ExpectedThumbprint <40-hex>` and verifies both SHA-256 AND signatures.
# Usage:
#   .\scripts\verify-release-checksums.ps1 -ManifestPath .\SHA256SUMS.txt -ExpectedThumbprint <40-hex>
#   .\scripts\verify-release-checksums.ps1 -ManifestPath .\SHA256SUMS.txt -HashOnly   # local unsigned dev builds only
param(
    [string]$ManifestPath = "target\release\bundle\SHA256SUMS.txt",
    [string]$BaseDir = ".",
    [string]$ExpectedThumbprint = "",
    [switch]$HashOnly
)

$ErrorActionPreference = "Stop"

if (-not $HashOnly -and ([string]::IsNullOrWhiteSpace($ExpectedThumbprint) -or $ExpectedThumbprint.Trim().Length -ne 40)) {
    throw "VERIFY BLOCKED: Pass -ExpectedThumbprint <40-hex> to verify publisher signatures (or explicitly pass -HashOnly for unsigned dev builds)."
}
if (-not (Test-Path $ManifestPath)) {
    throw "Checksum manifest not found: $ManifestPath"
}

$checked = 0
foreach ($rawLine in Get-Content -Path $ManifestPath) {
    $line = $rawLine.Trim()
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    if ($line -match '^([0-9a-fA-F]{64})\s+(.+?)\s+\([\d.]+\s+MB\)$') {
        $expectedHash = $matches[1].ToLowerInvariant()
        $relPath = $matches[2].Trim()
        $fullPath = if ([System.IO.Path]::IsPathRooted($relPath)) { $relPath } else { Join-Path $BaseDir $relPath }
        if (-not (Test-Path $fullPath)) {
            throw "VERIFY FAILED: Missing artifact referenced by manifest: $fullPath"
        }
        $actualHash = (Get-FileHash -LiteralPath $fullPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualHash -ne $expectedHash) {
            throw "VERIFY FAILED: SHA-256 mismatch for $relPath (expected $expectedHash, got $actualHash)"
        }
        if (-not $HashOnly) {
            $sig = Get-AuthenticodeSignature -LiteralPath $fullPath
            if ($sig.Status -ne "Valid") {
                throw "VERIFY FAILED: Invalid Authenticode signature for $relPath (status: $($sig.Status))"
            }
            $thumb = if ($sig.SignerCertificate) { $sig.SignerCertificate.Thumbprint.ToUpperInvariant() } else { "" }
            if ($thumb -ne $ExpectedThumbprint.Trim().ToUpperInvariant()) {
                throw "VERIFY FAILED: Signer thumbprint mismatch for $relPath (got $thumb)"
            }
        }
        Write-Output "OK  $relPath"
        $checked++
    } else {
        throw "VERIFY FAILED: Unexpected manifest line format: $line"
    }
}

if ($checked -eq 0) {
    throw "VERIFY FAILED: Manifest contained zero entries."
}
Write-Output "All $checked release artifacts verified successfully."
