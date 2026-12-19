<#
.SYNOPSIS
Builds the Vortex RS installer: target/dist/vortex-rs-setup-<version>.exe, its
.sha256 (what the updater checks) and vortex-rs-<version>-symbols.zip (the
PDBs, for reading crash reports).

.DESCRIPTION
1. Builds vortex-rs.exe and vortex-cli.exe in release mode for
   x86_64-pc-windows-msvc with the C runtime linked in (no VC++ redistributable
   needed), their icon and version resource required, and line tables in the
   PDBs.
2. Checks the version resource and that no VC++ runtime DLL is imported.
3. Signs the exes, the uninstaller and the installer when a certificate is set
   up (see sign-file.ps1); otherwise leaves them unsigned. Never required.
4. Runs NSIS (makensis 3.08 or newer) on installer/vortex-rs.nsi.

makensis is looked for in NSIS_HOME, on PATH, in Program Files and in
target/tools. -FetchNsis downloads NSIS 3.13 (zip, from SourceForge, its
SHA-256 pinned below) into target/tools when none is found: no admin rights.

The version is the workspace version in Cargo.toml.

.PARAMETER FetchNsis
Download NSIS into target/tools if makensis isn't found.

.PARAMETER SkipBuild
Package the binaries already in target/x86_64-pc-windows-msvc/release.

.EXAMPLE
./scripts/build-installer.ps1 -FetchNsis
#>
param(
    [switch]$FetchNsis,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
$repo = Split-Path -Parent $root
$target = 'x86_64-pc-windows-msvc'
$release = Join-Path $root "target\$target\release"
$dist = Join-Path $root 'target\dist'
$stage = Join-Path $dist 'stage'
$tools = Join-Path $root 'target\tools'

$nsisVersion = '3.13'
$nsisUrl = "https://downloads.sourceforge.net/project/nsis/NSIS%203/$nsisVersion/nsis-$nsisVersion.zip"
$nsisSha256 = 'ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8'

function Get-WorkspaceVersion {
    Push-Location $root
    try {
        $meta = cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json
    } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
    return ($meta.packages | Where-Object { $_.name -eq 'vortex-app' }).version
}

# The DLLs a PE file imports (its import directory, read by hand).
function Get-PeImports([string]$Path) {
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    $pe = [BitConverter]::ToInt32($bytes, 0x3c)
    $sections = [BitConverter]::ToUInt16($bytes, $pe + 6)
    $optSize = [BitConverter]::ToUInt16($bytes, $pe + 20)
    $opt = $pe + 24
    $magic = [BitConverter]::ToUInt16($bytes, $opt)
    $dirs = if ($magic -eq 0x20b) { $opt + 112 } else { $opt + 96 }
    $importRva = [BitConverter]::ToUInt32($bytes, $dirs + 8)
    $table = $opt + $optSize
    function ConvertTo-Offset([uint32]$rva) {
        for ($i = 0; $i -lt $sections; $i++) {
            $s = $table + 40 * $i
            $va = [BitConverter]::ToUInt32($bytes, $s + 12)
            $size = [BitConverter]::ToUInt32($bytes, $s + 16)
            $raw = [BitConverter]::ToUInt32($bytes, $s + 20)
            if ($rva -ge $va -and $rva -lt $va + [Math]::Max($size, [BitConverter]::ToUInt32($bytes, $s + 8))) { return $rva - $va + $raw }
        }
        throw "RVA $rva is in no section"
    }
    $names = @()
    $entry = ConvertTo-Offset $importRva
    while ($true) {
        $nameRva = [BitConverter]::ToUInt32($bytes, $entry + 12)
        if ($nameRva -eq 0) { break }
        $at = ConvertTo-Offset $nameRva
        $end = $at
        while ($bytes[$end] -ne 0) { $end++ }
        $names += [System.Text.Encoding]::ASCII.GetString($bytes, $at, $end - $at)
        $entry += 20
    }
    return $names
}

function Find-Makensis {
    $candidates = @()
    if ($env:NSIS_HOME) { $candidates += (Join-Path $env:NSIS_HOME 'makensis.exe') }
    $onPath = Get-Command makensis -ErrorAction SilentlyContinue
    if ($onPath) { $candidates += $onPath.Source }
    $candidates += (Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe')
    $candidates += (Join-Path $env:ProgramFiles 'NSIS\makensis.exe')
    $candidates += (Join-Path $tools "nsis-$nsisVersion\makensis.exe")
    foreach ($c in $candidates) { if ($c -and (Test-Path -LiteralPath $c)) { return $c } }
    return $null
}

function Get-Nsis {
    New-Item -ItemType Directory -Force $tools | Out-Null
    $zip = Join-Path $tools "nsis-$nsisVersion.zip"
    Write-Host "Downloading NSIS $nsisVersion from $nsisUrl"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest -Uri $nsisUrl -OutFile $zip -UseBasicParsing -UserAgent 'Wget'
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
    if ($hash -ne $nsisSha256) {
        Remove-Item -LiteralPath $zip -Force
        throw "nsis-$nsisVersion.zip has SHA-256 $hash, expected $nsisSha256"
    }
    Expand-Archive -LiteralPath $zip -DestinationPath $tools -Force
    Remove-Item -LiteralPath $zip -Force
}

$version = Get-WorkspaceVersion
if (-not ($version -match '^(\d+)\.(\d+)\.(\d+)')) { throw "unexpected version $version" }
$versionQuad = "$($Matches[1]).$($Matches[2]).$($Matches[3]).0"
Write-Host "Vortex RS $version"

if (-not $SkipBuild) {
    $saved = @{ RUSTFLAGS = $env:RUSTFLAGS; CARGO_PROFILE_RELEASE_DEBUG = $env:CARGO_PROFILE_RELEASE_DEBUG; VORTEX_RS_REQUIRE_RESOURCES = $env:VORTEX_RS_REQUIRE_RESOURCES }
    try {
        # With --target, RUSTFLAGS reaches only the target, not build scripts.
        $env:RUSTFLAGS = '-C target-feature=+crt-static'
        $env:CARGO_PROFILE_RELEASE_DEBUG = 'line-tables-only'
        $env:VORTEX_RS_REQUIRE_RESOURCES = '1'
        Push-Location $root
        try {
            cargo build --release --locked --target $target -p vortex-app -p vortex-cli
            if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
        } finally { Pop-Location }
    } finally {
        foreach ($k in $saved.Keys) {
            if ($null -eq $saved[$k]) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
            else { Set-Item -Path "env:$k" -Value $saved[$k] }
        }
    }
}

# Stage and check the files.
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null
foreach ($exe in 'vortex-rs.exe', 'vortex-cli.exe') {
    $built = Join-Path $release $exe
    if (-not (Test-Path -LiteralPath $built)) { throw "missing $built (build first, or drop -SkipBuild)" }
    $info = (Get-Item -LiteralPath $built).VersionInfo
    if ($info.ProductVersion -ne $version -or $info.ProductName -ne 'Vortex RS') {
        throw "$exe has no Vortex RS $version version resource (found '$($info.ProductName)' '$($info.ProductVersion)')"
    }
    $runtime = Get-PeImports $built | Where-Object { $_ -match '^(vcruntime|msvcp|ucrtbase|api-ms-win-crt)' }
    if ($runtime) { throw "$exe imports the C runtime ($($runtime -join ', ')); it must be linked statically" }
    Copy-Item -LiteralPath $built -Destination $stage
}
Copy-Item -LiteralPath (Join-Path $repo 'LICENSE.md') -Destination (Join-Path $stage 'LICENSE.txt')

$sign = Join-Path $PSScriptRoot 'sign-file.ps1'
$signing = [bool]($env:VORTEX_RS_SIGN_COMMAND -or $env:VORTEX_RS_SIGN_PFX -or $env:VORTEX_RS_SIGN_THUMBPRINT)
foreach ($exe in 'vortex-rs.exe', 'vortex-cli.exe') { & $sign (Join-Path $stage $exe) }

$makensis = Find-Makensis
if (-not $makensis -and $FetchNsis) {
    Get-Nsis
    $makensis = Find-Makensis
}
if (-not $makensis) {
    throw "makensis.exe (NSIS 3.08+) not found. Run with -FetchNsis to download NSIS $nsisVersion into target/tools, or install NSIS and set NSIS_HOME."
}
Write-Host "Using $makensis"

$installerName = "vortex-rs-setup-$version.exe"
$installer = Join-Path $dist $installerName
Remove-Item -LiteralPath $installer -ErrorAction SilentlyContinue
$defines = @(
    "!define VERSION `"$version`"",
    "!define VERSION_QUAD `"$versionQuad`"",
    "!define STAGE `"$stage`"",
    "!define OUTFILE `"$installer`"",
    "!define ICON `"$(Join-Path $root 'assets\vortex-rs.ico')`""
)
if ($signing) {
    $command = "powershell -NoProfile -ExecutionPolicy Bypass -File `"$sign`" `"%1`""
    $defines += "!uninstfinalize '$command' = 0"
    $defines += "!finalize '$command' = 0"
}
$nsh = Join-Path $stage 'build.nsh'
[System.IO.File]::WriteAllText($nsh, ($defines -join "`r`n") + "`r`n", (New-Object System.Text.UTF8Encoding $false))

& $makensis /V2 /INPUTCHARSET UTF8 "/DBUILD_NSH=$nsh" (Join-Path $root 'installer\vortex-rs.nsi')
if ($LASTEXITCODE -ne 0) { throw "makensis failed ($LASTEXITCODE)" }

# What the updater checks the download against.
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $installer).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText("$installer.sha256", "$hash  $installerName`n", (New-Object System.Text.UTF8Encoding $false))

# Symbols for crash reports (module+offset lines resolve against these).
$symbols = Join-Path $dist "vortex-rs-$version-symbols.zip"
$pdbs = @('vortex_rs.pdb', 'vortex_cli.pdb') | ForEach-Object { Join-Path $release $_ } | Where-Object { Test-Path -LiteralPath $_ }
if ($pdbs) { Compress-Archive -LiteralPath $pdbs -DestinationPath $symbols -Force }

Write-Host ''
Write-Host "Installer: $installer ($([Math]::Round((Get-Item -LiteralPath $installer).Length / 1MB, 1)) MB)"
Write-Host "SHA-256:   $hash"
if ($pdbs) { Write-Host "Symbols:   $symbols" }
if (-not $signing) { Write-Host 'Not signed (no certificate set up; see scripts/sign-file.ps1).' }
