# Safe Disposable VHDX Storage Test Harness for Xivig OS Studio
# Creates a temporary 64 GB dynamic VHDX in %TEMP%, attaches it, verifies Windows CIM
# enumeration (confirming GPT/MBR, non-system, and FixedGpt classification), optionally
# validates a full 100 MiB ESP + 16 MiB MSR + NTFS OS + 1024 MiB WinRE GPT layout on the
# disposable VHDX ONLY, then cleanly detaches and deletes the VHDX. Touches ZERO physical disks.
param(
    [int]$SizeGB = 64,
    [switch]$VerifyGptLayout
)

$ErrorActionPreference = "Stop"

function Invoke-CheckedDiskPart {
    param([string]$ScriptPath, [string]$Label)
    $out = (& diskpart.exe /s $ScriptPath 2>&1 | Out-String)
    if ($LASTEXITCODE -ne 0) {
        throw "diskpart $Label failed (exit $LASTEXITCODE): $out"
    }
    if ($out -match '(Virtual Disk Service error|DiskPart has encountered an error|The operation is not supported|The disk you specified is not)') {
        throw "diskpart $Label reported an error despite exit 0: $out"
    }
    return $out
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)
if (-not $isAdmin) {
    Write-Error "Attach/Detach VHDX requires an elevated PowerShell session (Run as administrator)."
    exit 1
}

$runId = [guid]::NewGuid().ToString("N")
$vhdxPath = Join-Path ([System.IO.Path]::GetTempPath()) ("xivig-test-" + $runId + ".vhdx")
$dpScript = Join-Path ([System.IO.Path]::GetTempPath()) ("xivig-vhdx-" + $runId + ".txt")
if ((Test-Path $vhdxPath) -or (Test-Path $dpScript)) {
    throw "SAFETY ABORT: Generated VHDX test path already exists; refusing to overwrite or delete."
}
$vhdxOwned = $false
$scriptOwned = $false

Write-Output "[1/4] Creating disposable ${SizeGB} GB dynamic VHDX: $vhdxPath"

$diskpartCreate = @"
REM Xivig OS Studio disposable VHDX test
create vdisk file="$vhdxPath" maximum=$($SizeGB * 1024) type=expandable
select vdisk file="$vhdxPath"
attach vdisk
exit
"@
$diskpartCreate.Replace("`r`n", "`n").Replace("`n", "`r`n") | Set-Content -Path $dpScript -NoNewline -Encoding ASCII
$scriptOwned = $true

try {
    # Mark owned immediately before invoking DiskPart so partial creations are always cleaned up.
    $vhdxOwned = $true
    $null = Invoke-CheckedDiskPart -ScriptPath $dpScript -Label "create/attach VHDX"

    Start-Sleep -Seconds 2
    Write-Output "[2/4] Inspecting attached virtual disk via read-only CIM..."
    $vdisk = Get-Disk | Where-Object { $_.BusType -eq 'File Backed Virtual' -and $_.Location -eq $vhdxPath } | Select-Object -First 1
    if (-not $vdisk) { throw "Failed to locate attached VHDX disk via Get-Disk" }

    [PSCustomObject]@{
        DiskNumber     = $vdisk.Number
        FriendlyName   = $vdisk.FriendlyName
        BusType        = $vdisk.BusType
        PartitionStyle = $vdisk.PartitionStyle
        IsSystem       = $vdisk.IsSystem
        IsBoot         = $vdisk.IsBoot
        IsReadOnly     = $vdisk.IsReadOnly
        SizeGiB        = [math]::Round($vdisk.Size / 1GB, 2)
    } | Format-List

    if ($VerifyGptLayout) {
        $liveCheck = Get-Disk -Number $vdisk.Number
        if ($liveCheck.BusType -ne 'File Backed Virtual' -or $liveCheck.Location -ne $vhdxPath -or $liveCheck.IsSystem -or $liveCheck.IsBoot) {
            throw "SAFETY ABORT: Virtual disk verification failed before GPT layout test!"
        }
        Write-Output "[3/4] Testing GPT layout (100 MiB ESP + 16 MiB MSR + OS + 1024 MiB WinRE) on VHDX Disk $($liveCheck.Number)..."
        $gptTest = @"
REM Xivig OS Studio disposable VHDX GPT layout test
select disk $($liveCheck.Number)
clean
convert gpt
create partition efi size=100
format quick fs=fat32 label=EFI
create partition primary
shrink minimum=1024
format quick fs=ntfs label=Windows
create partition primary
format quick fs=ntfs label=Recovery
set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override
gpt attributes=0x8000000000000001
exit
"@
        $gptTest.Replace("`r`n", "`n").Replace("`n", "`r`n") | Set-Content -Path $dpScript -NoNewline -Encoding ASCII
        $null = Invoke-CheckedDiskPart -ScriptPath $dpScript -Label "GPT layout test"

        $parts = @(Get-Partition -DiskNumber $liveCheck.Number | Sort-Object PartitionNumber)
        $parts | Select-Object PartitionNumber, Type, @{N='SizeMiB';E={[math]::Round($_.Size / 1MB, 1)}} | Format-Table -AutoSize
        if ($parts.Count -ne 4) {
            throw "ASSERT FAILED: Expected 4 GPT partitions on VHDX, found $($parts.Count)."
        }
        $esp = $parts | Where-Object { $_.Type -eq 'System' } | Select-Object -First 1
        $msr = $parts | Where-Object { $_.Type -eq 'Reserved' } | Select-Object -First 1
        $os = $parts | Where-Object { $_.Type -eq 'Basic' } | Select-Object -First 1
        $winre = $parts | Where-Object { $_.Type -eq 'Recovery' } | Select-Object -First 1
        if (-not $esp -or ($esp.Size / 1MB) -lt 95) { throw "ASSERT FAILED: ESP missing or too small ($($esp.Type), $([math]::Round($esp.Size/1MB,1)) MiB)." }
        if (-not $msr -or ($msr.Size / 1MB) -lt 15) { throw "ASSERT FAILED: MSR missing or too small ($($msr.Type), $([math]::Round($msr.Size/1MB,1)) MiB)." }
        if (-not $os -or ($os.Size / 1GB) -lt 10) { throw "ASSERT FAILED: OS partition missing or too small ($($os.Type), $([math]::Round($os.Size/1GB,2)) GiB)." }
        if (-not $winre -or ($winre.Size / 1MB) -lt 512) { throw "ASSERT FAILED: WinRE missing or too small ($($winre.Type), $([math]::Round($winre.Size/1MB,1)) MiB)." }
        if ($winre.GptType -and $winre.GptType -ne '{de94bba4-06d1-4d40-a16a-bfd50179d6ac}') {
            throw "ASSERT FAILED: WinRE GPT type GUID mismatch ($($winre.GptType))."
        }

        $espVol = $esp | Get-Volume -ErrorAction SilentlyContinue
        $osVol = $os | Get-Volume -ErrorAction SilentlyContinue
        $reVol = $winre | Get-Volume -ErrorAction SilentlyContinue
        if ($espVol -and $espVol.FileSystemType -ne 'FAT32') { throw "ASSERT FAILED: ESP filesystem is $($espVol.FileSystemType), expected FAT32." }
        if ($osVol -and $osVol.FileSystemType -ne 'NTFS') { throw "ASSERT FAILED: OS filesystem is $($osVol.FileSystemType), expected NTFS." }
        if ($reVol -and $reVol.FileSystemType -ne 'NTFS') { throw "ASSERT FAILED: WinRE filesystem is $($reVol.FileSystemType), expected NTFS." }
        Write-Output "ASSERT PASSED: All 4 GPT partitions, types, sizes, and filesystems verified on disposable VHDX."
    } else {
        Write-Output "[3/4] Verified safe virtual test disk (IsSystem=$($vdisk.IsSystem), BusType=$($vdisk.BusType)). Pass -VerifyGptLayout to test full GPT partitioning."
    }
} finally {
    Write-Output "[4/4] Detaching and removing disposable VHDX..."
    if ($vhdxOwned -and $scriptOwned -and (Test-Path $vhdxPath)) {
        $liveBeforeClean = Get-Disk | Where-Object { $_.Location -eq $vhdxPath } | Select-Object -First 1
        if (-not $liveBeforeClean -or ($liveBeforeClean.BusType -eq 'File Backed Virtual' -and -not $liveBeforeClean.IsSystem -and -not $liveBeforeClean.IsBoot)) {
            $detach = "REM detach`r`nselect vdisk file=`"$vhdxPath`"`r`ndetach vdisk`r`nexit`r`n"
            $detach | Set-Content -Path $dpScript -NoNewline -Encoding ASCII
            & diskpart.exe /s $dpScript | Out-Null
        }
        $stillAttached = Get-Disk | Where-Object { $_.Location -eq $vhdxPath } | Select-Object -First 1
        if ($stillAttached) {
            Write-Warning "VHDX remained attached ($vhdxPath); skipping delete to avoid file-in-use failure."
            $vhdxOwned = $false
        }
    }
    if ($scriptOwned -and (Test-Path $dpScript)) { Remove-Item -Force $dpScript -ErrorAction SilentlyContinue }
    if ($vhdxOwned -and (Test-Path $vhdxPath)) { Remove-Item -Force $vhdxPath -ErrorAction SilentlyContinue }
    Write-Output "Cleanup complete — zero physical disks were modified."
}
