# 1-command Windows PowerShell installer for Slime.
param(
    [string]$Version = "0.0.10",
    [string]$InstallDir = "$env:LOCALAPPDATA\Slime",
    [string]$BaseUrl = "https://github.com/robzilla1738/slime/releases/download/v$Version",
    [switch]$NoPath
)
$ErrorActionPreference = "Stop"

$machine = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
$arch = switch ($machine) {
    "ARM64" { "windows-arm64" }
    "AMD64" { "windows-x86_64" }
    default { throw "Unsupported Windows architecture: $machine" }
}
if ($Version -in @("0.0.8", "0.0.10") -and !$PSBoundParameters.ContainsKey("BaseUrl")) {
    throw "Slime v$Version has no official $arch toolchain. Release hosts are macos-arm64 and linux-x86_64. Use -BaseUrl only with a trusted mirror providing a Windows ZIP."
}
if (Test-Path -LiteralPath $InstallDir) {
    throw "Refusing to overwrite $InstallDir. Choose a new -InstallDir."
}
$archive = "slime-$Version-$arch.zip"
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("slime-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $zipPath = Join-Path $tmp $archive
    $shaPath = "$zipPath.sha256"
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$archive" -OutFile $zipPath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$archive.sha256" -OutFile $shaPath

    $parts = (Get-Content $shaPath -Raw).Trim() -split "\s+", 2
    $expected = $parts[0].ToLowerInvariant()
    $sidecarName = if ($parts.Count -ge 2) { $parts[1].TrimStart("*") } else { "" }
    if ($sidecarName -ne $archive) {
        throw "SHA-256 sidecar mismatch: expected entry for $archive, got '$sidecarName'"
    }
    $actual = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "SHA-256 mismatch: expected $expected, got $actual"
    }

    $destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)
    $parent = [IO.Path]::GetDirectoryName($destination)
    [IO.Directory]::CreateDirectory($parent) | Out-Null
    $stage = Join-Path $parent (".slime-stage-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $stage | Out-Null
    try {
        Expand-Archive -LiteralPath $zipPath -DestinationPath $stage
        if (!(Test-Path -LiteralPath (Join-Path $stage "bin\slime.exe") -PathType Leaf)) {
            throw "Invalid $archive archive. Expected bin\slime.exe."
        }
        # Same-volume publication fails if another install claimed the destination.
        [IO.Directory]::Move($stage, $destination)
    } finally {
        if (Test-Path -LiteralPath $stage) {
            Remove-Item -LiteralPath $stage -Recurse -Force
        }
    }

    $binDir = Join-Path $destination "bin"
    if (!$NoPath) {
        $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
        if (($userPath -split ";") -notcontains $binDir) {
            [Environment]::SetEnvironmentVariable("Path", "$userPath;$binDir", "User")
        }
    }
    Write-Host "Installed Slime $Version to $destination."
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
