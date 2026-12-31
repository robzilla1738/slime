# P07 checks real Swift wrappers and compares zlib against a native C caller.
$ErrorActionPreference = 'Stop'
$lock = Get-Content -Raw (Join-Path $PSScriptRoot 'windows.lock.json') | ConvertFrom-Json

function Get-CheckedArtifact($pin, $destination) {
    Invoke-WebRequest -Uri $pin.url -OutFile $destination
    $actual = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash
    if ($actual -ne $pin.sha256) { throw "Unexpected SHA256 for $destination ($actual)" }
}

$installer = Join-Path $env:RUNNER_TEMP 'swift-toolchain.exe'
Get-CheckedArtifact $lock.swift $installer
$install = Start-Process -FilePath $installer -ArgumentList '/install','/quiet','/norestart' -Wait -PassThru
if ($install.ExitCode -ne 0) { throw "Swift installation failed with code $($install.ExitCode)" }

# The installer updates the registry. Import just the Swift paths and SDK
# settings into subsequent steps, preserving the active Visual Studio shell.
foreach ($scope in @('Machine', 'User')) {
    $vars = [Environment]::GetEnvironmentVariables($scope)
    foreach ($key in $vars.Keys) {
        if ($key -match '^(SDKROOT|SWIFT.*|DEVELOPER_DIR|TOOLCHAINS)$') {
            $value = $vars[$key]
            Set-Item -Path "Env:$key" -Value $value
            Add-Content -Path $env:GITHUB_ENV -Value "$key=$value"
        }
    }
    foreach ($entry in ($vars['Path'] -split ';')) {
        if ($entry -match 'Swift') {
            Add-Content -Path $env:GITHUB_PATH -Value ([Environment]::ExpandEnvironmentVariables($entry))
        }
    }
}

$archive = Join-Path $env:RUNNER_TEMP 'zlib.tar.gz'
Get-CheckedArtifact $lock.zlib $archive
$prefix = Join-Path $env:RUNNER_TEMP 'zlib'
New-Item -ItemType Directory -Path $prefix | Out-Null
Push-Location $prefix
try {
    tar.exe -xf $archive --strip-components 1
    if ($LASTEXITCODE -ne 0) { throw 'zlib extraction failed' }
    New-Item -ItemType Directory -Path 'include','lib' | Out-Null
    Copy-Item -Path 'zlib.h','zconf.h' -Destination 'include'
    $sources = (Get-ChildItem -File -Filter '*.c').Name
    # Match the CRT selected by the generated Slime and direct Clang clients.
    cl.exe /nologo /c /MT /O2 /D_CRT_SECURE_NO_WARNINGS @sources
    if ($LASTEXITCODE -ne 0) { throw 'zlib compilation failed' }
    $objects = (Get-ChildItem -File -Filter '*.obj').Name
    lib.exe /nologo /out:lib/zlib.lib @objects
    if ($LASTEXITCODE -ne 0) { throw 'zlib archive failed' }
    ' #include <zlib.h>
int main(void) { return crc32(0, (const Bytef*)"123456789", 9) != 0xcbf43926UL; }' |
        Set-Content -Encoding ascii 'verify.c'
    cl.exe /nologo /MT /Iinclude verify.c lib/zlib.lib
    if ($LASTEXITCODE -ne 0) { throw 'zlib consumer link failed' }
    .\verify.exe
    if ($LASTEXITCODE -ne 0) { throw 'zlib CRC32 control failed' }
} finally {
    Pop-Location
}
Add-Content -Path $env:GITHUB_ENV -Value "SLIME_ZLIB_DIR=$prefix"
