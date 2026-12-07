# Activate the portable MSVC / Windows SDK toolchain in the current shell.
#
# Rust (linker = rust-lld) and every C/asm dependency need LIB, INCLUDE and a PATH
# with cl.exe / cmake / ninja. On a normal box those come from a machine-wide
# "VS Build Tools" install. When that is uninstalled nothing provides them, and the
# link fails with "rust-lld: error: could not open 'kernel32.lib'".
#
# This repo stores the portable SDK under <app root>\sdk, described by
# sdk/manifest.json. This script applies the environment to the current PowerShell
# session, so cargo, `npm run dev`, `npm run build:rust`, `cargo test` and cl.exe
# all work.
#
# Usage (dot-source so the variables stay in your shell):
#   . .\scripts\toolchain-env.ps1
#   npm run dev
#
# Optional arguments:
#   -ToolchainRoot "D:\path\to\sdk"         explicit SDK directory
#   -Vs 2026                                unused (kept for caller compatibility)
#   -Quiet                                  no summary output (for $PROFILE)

[CmdletBinding()]
param(
    [string]$ToolchainRoot = "",
    [string]$Vs = "2022",
    [switch]$Quiet
)

$ErrorActionPreference = "Stop"

function Resolve-ToolchainRoot {
    if ($ToolchainRoot) {
        return (Resolve-Path -LiteralPath $ToolchainRoot).Path
    }
    if ($env:BOC_TOOLCHAIN) {
        return (Resolve-Path -LiteralPath $env:BOC_TOOLCHAIN).Path
    }
    $repoRoot = Split-Path $PSScriptRoot -Parent
    # App root is target/<profile> in DEV, the portable folder in REL.
    foreach ($rel in @(
        "src-tauri\target\debug\sdk",
        "src-tauri\target\release\sdk"
    )) {
        $candidate = Join-Path $repoRoot $rel
        if (Test-Path -LiteralPath (Join-Path $candidate "manifest.json")) {
            return $candidate
        }
    }
    throw "No portable SDK found. Expected src-tauri\target\debug\sdk\manifest.json (or pass -ToolchainRoot)."
}

function Prepend-Unique([string]$Name, [string]$Value) {
    $current = [Environment]::GetEnvironmentVariable($Name, "Process")
    $parts = @()
    if ($current) { $parts = $current -split ';' | Where-Object { $_ } }
    $new = $Value -split ';' | Where-Object { $_ }
    $existing = @($parts | ForEach-Object { $_.TrimEnd('\').ToLowerInvariant() })
    $kept = @()
    foreach ($entry in $new) {
        $key = $entry.TrimEnd('\').ToLowerInvariant()
        if ($existing -notcontains $key -and $kept -notcontains $key) { $kept += $entry }
    }
    $combined = @($kept + $parts) -join ';'
    [Environment]::SetEnvironmentVariable($Name, $combined, "Process")
}

$root = Resolve-ToolchainRoot
$manifestPath = Join-Path $root "manifest.json"
if (-not (Test-Path -LiteralPath $manifestPath)) {
    throw "manifest.json missing at $manifestPath"
}
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json

if (-not ($manifest.version -ge 5 -and $manifest.host)) {
    throw "Unsupported SDK manifest at $manifestPath (expected version >= 5 with host metadata)."
}
$sdkVersion = $manifest.host.win_sdk_version
$vsKey = $manifest.host.vs_year
$msvcVersion = $manifest.host.msvc_version
$msvcRoot = Join-Path $root "host\vs\$vsKey\VC\Tools\MSVC\$msvcVersion"
$sdkRoot = Join-Path $root "host\kits\10"
$cmakeBin = Join-Path $root "host\cmake\bin"
$msbuildBin = $null
$clBin = Join-Path $msvcRoot "bin\Hostx64\x64"

$lib = @(
    (Join-Path $msvcRoot "lib\x64"),
    (Join-Path $sdkRoot "Lib\$sdkVersion\ucrt\x64"),
    (Join-Path $sdkRoot "Lib\$sdkVersion\um\x64")
) -join ';'

$include = @(
    (Join-Path $msvcRoot "include"),
    (Join-Path $sdkRoot "Include\$sdkVersion\ucrt"),
    (Join-Path $sdkRoot "Include\$sdkVersion\shared"),
    (Join-Path $sdkRoot "Include\$sdkVersion\um"),
    (Join-Path $sdkRoot "Include\$sdkVersion\winrt"),
    (Join-Path $sdkRoot "Include\$sdkVersion\cppwinrt")
) -join ';'

$pathEntries = @($cmakeBin, $clBin)
if ($msbuildBin) { $pathEntries += $msbuildBin }
$pathEntries += (Join-Path $sdkRoot "bin\$sdkVersion\x64")
$ucrtBin = Join-Path $sdkRoot "bin\$sdkVersion\x64\ucrt"
if (Test-Path -LiteralPath $ucrtBin) { $pathEntries += $ucrtBin }
$path = $pathEntries -join ';'

foreach ($probe in @(
    (Join-Path $msvcRoot "lib\x64\legacy_stdio_definitions.lib"),
    (Join-Path $sdkRoot "Lib\$sdkVersion\um\x64\kernel32.lib"),
    (Join-Path $sdkRoot "Lib\$sdkVersion\ucrt\x64\ucrt.lib"),
    (Join-Path $clBin "cl.exe")
)) {
    if (-not (Test-Path -LiteralPath $probe)) {
        throw "Toolchain incomplete: missing $probe (profile '$vsKey', SDK $sdkVersion). Re-provision the toolchain pack."
    }
}

[Environment]::SetEnvironmentVariable("LIB", $lib, "Process")
[Environment]::SetEnvironmentVariable("INCLUDE", $include, "Process")
Prepend-Unique -Name "PATH" -Value $path
[Environment]::SetEnvironmentVariable("VSCMD_ARG_TGT_ARCH", "x64", "Process")
[Environment]::SetEnvironmentVariable("VSCMD_ARG_HOST_ARCH", "x64", "Process")

if (-not $Quiet) {
    Write-Host "Toolchain active: VS $vsKey (MSVC $msvcVersion), Windows SDK $sdkVersion" -ForegroundColor Green
    Write-Host "  root : $root"
    Write-Host "  LIB  : 3 dirs   INCLUDE : 6 dirs   PATH : cmake + cl + sdk"
    Write-Host "  cl   : $((Get-Command cl.exe -ErrorAction SilentlyContinue).Source)"
}
