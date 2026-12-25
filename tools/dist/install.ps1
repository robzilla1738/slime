# 1-command Windows PowerShell installer for Slime v0.5.0.
param(
    [string]$Version = "0.5.0",
    [string]$InstallDir = "$env:LOCALAPPDATA\Slime",
    [string]$BaseUrl = "https://github.com/robzilla1738/slime/releases/download/v$Version"
)
$ErrorActionPreference = "Stop"

$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "windows-arm64" } else { "windows-x86_64" }
$archive = "slime-$Version-$arch.zip"
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("slime-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $zipPath = Join-Path $tmp $archive
    $shaPath = "$zipPath.sha256"
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$archive" -OutFile $zipPath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$archive.sha256" -OutFile $shaPath

    $expected = ((Get-Content $shaPath -Raw).Trim().Split(" ", [System.StringSplitOptions]::RemoveEmptyEntries))[0].ToLowerInvariant()
    $actual = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "SHA-256 mismatch: expected $expected, got $actual"
    }

    if (Test-Path $InstallDir) { Remove-Item -Recurse -Force $InstallDir }
    New-Item -ItemType Directory -Path $InstallDir | Out-Null
    Expand-Archive -Path $zipPath -DestinationPath $InstallDir -Force

    $binDir = Join-Path $InstallDir "bin"
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($userPath -notlike "*$binDir*") {
        [Environment]::SetEnvironmentVariable("Path", "$userPath;$binDir", "User")
    }
    Write-Host "Installed Slime $Version to $InstallDir. Restart your shell to use 'slime'."
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
