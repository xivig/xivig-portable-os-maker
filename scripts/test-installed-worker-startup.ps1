# Read-only post-install smoke test for Xivig PortableOS (run after NSIS or MSI install in a clean VM)
# Verifies:
# 1. Desktop executable & portableos-worker.exe exist at the expected install/resource location.
# 2. Both pass Authenticode & optional pinned publisher thumbprint verification.
# 3. Direct unauthenticated launch of portableos-worker.exe is REJECTED (non-zero exit code).
param(
    [string]$InstallDir = "$env:LOCALAPPDATA\Xivig PortableOS",
    [string]$ExpectedThumbprint = "",
    [switch]$AllowUnsignedDevBuild
)

$ErrorActionPreference = "Stop"

$desktop = Join-Path $InstallDir "xivig-portableos-desktop.exe"
$workerRoot = Join-Path $InstallDir "portableos-worker.exe"
$workerRes = Join-Path $InstallDir "resources\portableos-worker.exe"
$worker = if (Test-Path -LiteralPath $workerRoot) {
    $workerRoot
} elseif (Test-Path -LiteralPath $workerRes) {
    $workerRes
} else {
    throw "FAIL: portableos-worker.exe not found in `$InstallDir` or `$InstallDir\resources`."
}

if (-not (Test-Path -LiteralPath $desktop)) {
    throw "FAIL: xivig-portableos-desktop.exe not found at `$desktop`."
}

Write-Output "OK  Desktop: $desktop"
Write-Output "OK  Worker : $worker"

if (-not $AllowUnsignedDevBuild) {
    if ([string]::IsNullOrWhiteSpace($ExpectedThumbprint) -or ($ExpectedThumbprint.Trim().Length -ne 40)) {
        throw "Pass -ExpectedThumbprint <40-hex> (or -AllowUnsignedDevBuild for local dev installs)."
    }
    foreach ($exe in @($desktop, $worker)) {
        $sig = Get-AuthenticodeSignature -LiteralPath $exe
        if ($sig.Status -ne "Valid") {
            throw "FAIL: Invalid Authenticode signature on $exe (status=$($sig.Status))."
        }
        if ($sig.SignerCertificate.Thumbprint.ToUpperInvariant() -ne $ExpectedThumbprint.Trim().ToUpperInvariant()) {
            throw "FAIL: Unexpected publisher thumbprint on $exe ($($sig.SignerCertificate.Thumbprint))."
        }
        Write-Output "OK  Signature & publisher verified: $exe"
    }
}

# Confirm worker refuses direct unauthenticated invocation (zero disk writes).
$p = Start-Process -FilePath $worker -ArgumentList @("--request-id", "bad", "--key-pipe", "wrong") -NoNewWindow -Wait -PassThru
if ($p.ExitCode -eq 0) {
    throw "FAIL: portableos-worker.exe accepted an invalid direct invocation!"
}
Write-Output "OK  Worker rejected direct unauthenticated invocation (exit $($p.ExitCode))."
Write-Output "Installed-worker smoke test PASSED."
