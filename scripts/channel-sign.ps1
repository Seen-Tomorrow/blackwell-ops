#requires -Version 7.0
<#
.SYNOPSIS
  Offline Ed25519 keygen, signing, and verification for Blackwell Ops channel.json manifests.

.EXAMPLE
  pwsh scripts/channel-sign.ps1 -Mode init
  pwsh scripts/channel-sign.ps1 -Mode sign -InFile .majestic-out/channel.json -OutFile .majestic-out/channel.json.sig
  pwsh scripts/channel-sign.ps1 -Mode verify -InFile .majestic-out/channel.json -SigFile .majestic-out/channel.json.sig
#>
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('init', 'sign', 'verify')]
    [string]$Mode,

    [string]$KeyFile = '',
    [string]$PubkeysFile = '',
    [string]$InFile = '',
    [string]$OutFile = '',
    [string]$SigFile = '',
    [string]$Label = 'primary',
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $KeyFile) {
    $KeyFile = if ($env:BLACKWELL_CHANNEL_SIGNING_KEY) {
        $env:BLACKWELL_CHANNEL_SIGNING_KEY
    } else {
        Join-Path $repoRoot 'scripts\majestic\.channel-signing.key'
    }
}
if (-not $PubkeysFile) {
    $PubkeysFile = Join-Path $repoRoot 'src-tauri\channel-pubkeys.json'
}

. (Join-Path $repoRoot 'scripts\toolchain-env.ps1') -Quiet

$manifest = Join-Path $repoRoot 'src-tauri\Cargo.toml'
$cliArgs = @('run', '--locked', '--quiet', '--manifest-path', $manifest, '--bin', 'channel-sign', '--', $Mode)

switch ($Mode) {
    'init' {
        $cliArgs += @('--key-out', $KeyFile, '--pub-out', $PubkeysFile, '--label', $Label)
        if ($Force) { $cliArgs += '--force' }
    }
    'sign' {
        if (-not $InFile) { throw '-InFile is required for -Mode sign' }
        if (-not $OutFile) { $OutFile = "$InFile.sig" }
        $cliArgs += @('--key', $KeyFile, '--in', $InFile, '--out', $OutFile)
    }
    'verify' {
        if (-not $InFile) { throw '-InFile is required for -Mode verify' }
        if (-not $SigFile) { $SigFile = "$InFile.sig" }
        $cliArgs += @('--pubkeys', $PubkeysFile, '--in', $InFile, '--sig', $SigFile)
    }
}

& cargo @cliArgs
if ($LASTEXITCODE -ne 0) {
    throw "channel-sign ($Mode) failed with exit $LASTEXITCODE"
}
