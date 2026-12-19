<#
.SYNOPSIS
Signs one file (Authenticode, SHA-256, timestamped) when a certificate is set
up, and does nothing otherwise. build-installer.ps1 calls it for the exes, the
uninstaller and the installer. Signing is never needed for a local build.

.DESCRIPTION
Set up one of these (CI keeps them in secrets):

  VORTEX_RS_SIGN_COMMAND     a whole command; %1 is replaced by the quoted file
                             (for a cloud signing service, for example)
  VORTEX_RS_SIGN_PFX         path to a .pfx, with VORTEX_RS_SIGN_PASSWORD
  VORTEX_RS_SIGN_THUMBPRINT  SHA-1 thumbprint of a certificate in your store

  VORTEX_RS_SIGN_TIMESTAMP_URL  RFC 3161 server (default http://timestamp.digicert.com)
  VORTEX_RS_SIGNTOOL            signtool.exe to use (default: the newest Windows SDK's)

.EXAMPLE
./scripts/sign-file.ps1 target/dist/vortex-rs-setup-0.1.0.exe
#>
param([Parameter(Mandatory = $true)][string]$File)

$ErrorActionPreference = 'Stop'

function Test-SigningConfigured {
    return [bool]($env:VORTEX_RS_SIGN_COMMAND -or $env:VORTEX_RS_SIGN_PFX -or $env:VORTEX_RS_SIGN_THUMBPRINT)
}

if (-not (Test-SigningConfigured)) {
    Write-Host "not signed (no certificate set up): $File"
    exit 0
}
if (-not (Test-Path -LiteralPath $File)) { throw "no such file: $File" }

if ($env:VORTEX_RS_SIGN_COMMAND) {
    $command = $env:VORTEX_RS_SIGN_COMMAND.Replace('%1', "`"$File`"")
    cmd /c $command
    if ($LASTEXITCODE -ne 0) { throw "signing failed ($LASTEXITCODE): $File" }
    exit 0
}

$signtool = $env:VORTEX_RS_SIGNTOOL
if (-not $signtool) {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $signtool = Get-ChildItem -Path $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Sort-Object { [version]($_.Directory.Parent.Name -replace '[^0-9.]', '') } -ErrorAction SilentlyContinue |
        Select-Object -Last 1 -ExpandProperty FullName
}
if (-not $signtool -or -not (Test-Path -LiteralPath $signtool)) {
    throw 'signtool.exe not found: install the Windows SDK or set VORTEX_RS_SIGNTOOL'
}

$timestamp = if ($env:VORTEX_RS_SIGN_TIMESTAMP_URL) { $env:VORTEX_RS_SIGN_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }
$arguments = @('sign', '/fd', 'sha256', '/tr', $timestamp, '/td', 'sha256')
if ($env:VORTEX_RS_SIGN_PFX) {
    $arguments += @('/f', $env:VORTEX_RS_SIGN_PFX)
    if ($env:VORTEX_RS_SIGN_PASSWORD) { $arguments += @('/p', $env:VORTEX_RS_SIGN_PASSWORD) }
} else {
    $arguments += @('/sha1', $env:VORTEX_RS_SIGN_THUMBPRINT)
}
& $signtool @arguments $File
if ($LASTEXITCODE -ne 0) { throw "signtool failed ($LASTEXITCODE): $File" }
Write-Host "signed: $File"
