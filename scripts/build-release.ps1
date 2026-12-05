param(
    [string]$Version = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    if (-not $Version) {
        $cargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
        if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
            $Version = $Matches[1]
        } else {
            $Version = "0.1.0"
        }
    }
    $Tag = if ($Version.StartsWith("v")) { $Version } else { "v$Version" }

    Write-Host "[1/4] Building SnipRS (release)..." -ForegroundColor Cyan
    cargo build --release -p sniprs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $sniprsExe = Join-Path $RepoRoot "target\release\sniprs.exe"
    if (-not (Test-Path $sniprsExe)) {
        throw "Missing release binary: $sniprsExe"
    }

    Write-Host "[2/4] Building SnipRS-Setup installer (embedding sniprs.exe)..." -ForegroundColor Cyan
    $env:SNIPRS_EXE_PATH = $sniprsExe
    cargo build --release -p sniprs-setup
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $setupExe = Join-Path $RepoRoot "target\release\sniprs-setup.exe"
    if (-not (Test-Path $setupExe)) {
        throw "Missing installer binary: $setupExe"
    }

    Write-Host "[3/4] Packaging dist artifacts ($Tag)..." -ForegroundColor Cyan
    $distDir = Join-Path $RepoRoot "dist"
    if (Test-Path $distDir) {
        Remove-Item -Recurse -Force $distDir
    }
    New-Item -ItemType Directory -Path $distDir | Out-Null

    $installerOut = Join-Path $distDir "SnipRS-Setup-$Tag-x64.exe"
    $portableZip  = Join-Path $distDir "SnipRS-Portable-$Tag-x64.zip"
    $stageDir     = Join-Path $distDir "_portable_stage"

    Copy-Item $setupExe $installerOut -Force

    New-Item -ItemType Directory -Path $stageDir | Out-Null
    Copy-Item $sniprsExe (Join-Path $stageDir "sniprs.exe") -Force
    Copy-Item (Join-Path $RepoRoot "README.md") (Join-Path $stageDir "README.md") -Force
    Copy-Item (Join-Path $RepoRoot "LICENSE") (Join-Path $stageDir "LICENSE") -Force
    Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $portableZip -CompressionLevel Optimal -Force
    Remove-Item -Recurse -Force $stageDir

    Write-Host "[4/4] Generating SHA256SUMS.txt..." -ForegroundColor Cyan
    $hashLines = foreach ($file in @($installerOut, $portableZip)) {
        $h = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant()
        "$h  $(Split-Path -Leaf $file)"
    }
    $checksumPath = Join-Path $distDir "SHA256SUMS.txt"
    [System.IO.File]::WriteAllLines($checksumPath, $hashLines)

    Write-Host ""
    Write-Host "Release artifacts ready in $distDir :" -ForegroundColor Green
    Get-ChildItem $distDir | Select-Object Name, @{Name='SizeKB';Expression={[math]::Round($_.Length / 1KB, 1)}} | Format-Table -AutoSize
} finally {
    Pop-Location
}
