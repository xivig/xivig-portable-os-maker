# Creates a clean source-only archive excluding node_modules, target, dist, and .git.
# Works whether or not a Git commit (HEAD) exists yet.
param(
    [string]$OutFile = "xivig-portableos-source-clean.zip"
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$outPath = Join-Path $repoRoot $OutFile
if (Test-Path $outPath) { Remove-Item $outPath -Force }

Push-Location $repoRoot
try {
    $hasHead = $false
    try {
        git rev-parse --verify HEAD 2>$null | Out-Null
        if ($LASTEXITCODE -eq 0) { $hasHead = $true }
    } catch {
        $hasHead = $false
    }

    if ($hasHead) {
        git archive --format=zip --output=$outPath HEAD
        Write-Output "Created clean source archive via git archive: $outPath"
    } else {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $excludeDirs = @("node_modules", "target", "dist", ".git", ".vite")
        $stageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("xivig-src-" + [guid]::NewGuid().ToString("N"))
        New-Item -ItemType Directory -Path $stageDir | Out-Null
        try {
            $files = Get-ChildItem -Path $repoRoot -Recurse -File -Force | Where-Object {
                $rel = $_.FullName.Substring($repoRoot.Length).TrimStart('\', '/')
                $parts = $rel -split '[\\/]'
                $skip = $false
                foreach ($p in $parts) {
                    if ($excludeDirs -contains $p) { $skip = $true; break }
                }
                $excludeExts = @(".zip", ".pfx", ".p12", ".key", ".pem")
                (-not $skip) -and ($excludeExts -notcontains $_.Extension.ToLowerInvariant())
            }
            foreach ($file in $files) {
                $rel = $file.FullName.Substring($repoRoot.Length).TrimStart('\', '/')
                $dest = Join-Path $stageDir $rel
                $destDir = Split-Path -Parent $dest
                if (-not (Test-Path $destDir)) {
                    New-Item -ItemType Directory -Path $destDir -Force | Out-Null
                }
                Copy-Item -LiteralPath $file.FullName -Destination $dest -Force
            }
            [System.IO.Compression.ZipFile]::CreateFromDirectory($stageDir, $outPath)
            $sizeMB = [math]::Round(((Get-Item $outPath).Length / 1MB), 2)
            Write-Output "Created clean source archive ($($files.Count) files, $sizeMB MB, no node_modules/target): $outPath"
        } finally {
            if (Test-Path $stageDir) { Remove-Item -Recurse -Force $stageDir }
        }
    }
} finally {
    Pop-Location
}
