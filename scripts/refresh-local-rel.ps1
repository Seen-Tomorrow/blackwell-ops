#requires -Version 7.0
# DEV-only: refresh the local portable REL from the current working tree.
#
# Builds the release exe, then syncs into the local test install:
#   - src-tauri\target\release\blackwell-ops.exe
#   - All built Foundry engine profiles (blackwell, vanilla, exp, ...)
#       -> foundry\artifacts\ggml-master\<profile>\Release  (all built profiles)
#       -> runtime\ggml-master\<profile>                    (policy bundle profiles + MSVC CRT)
#   - Full foundry\patches\ folder (recursive mirror, no hardcoded list)
#       -> foundry\patches
#   - Factory template (src-tauri\runtime\ggml-master\config)
#       -> runtime\ggml-master\config
#   - Learned cache (src-tauri\target\debug\config\cache)
#       -> config\cache (merged, with rolling backups)
#
# Leaves sdk\ untouched so SDK provisioning can be tested independently in REL.
# No packing, no bump, no upload. The REL app/engines must be closed: this script never kills them.
#
# Destination: -Dest, else BLACKWELL_LOCAL_REL_DIR, else the hardcoded dev box path.

param(
    [string]$Dest = '',
    # Test hook: reuse src-tauri\target\release instead of rebuilding.
    [switch]$SkipBuild,
    # Test hook: do not copy the learned cache.
    [switch]$SkipCache
)

$ErrorActionPreference = 'Stop'

$script_dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $script_dir
. (Join-Path $script_dir 'runtime-distribution.ps1')

if (-not $Dest) {
    $Dest = if ($env:BLACKWELL_LOCAL_REL_DIR) { $env:BLACKWELL_LOCAL_REL_DIR } else { 'C:\AI-MASTER\Blackwell OPS portable' }
}
$Dest = [System.IO.Path]::GetFullPath($Dest)
if (-not (Test-Path -LiteralPath $Dest)) {
    throw "Local REL folder not found: $Dest"
}
$dest_exe = Join-Path $Dest 'blackwell-ops.exe'
if (-not (Test-Path -LiteralPath $dest_exe)) {
    throw "Not a Blackwell OPS install (blackwell-ops.exe missing): $Dest"
}

# The portable app/engines lock their binaries; refuse instead of killing them (close REL first).
$running = @(Get-Process -Name 'blackwell-ops', 'llama-server', 'llama-bench', 'llama-fit-params' -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -and $_.Path.StartsWith($Dest, [System.StringComparison]::OrdinalIgnoreCase) } catch { $false }
    })
if ($running.Count -gt 0) {
    throw "Close the REL app/engines first ($($running[0].Name) pid $($running[0].Id)): $Dest"
}

# Validate non-build inputs before touching the destination install.
$provider_id = 'ggml-master'
$artifacts_provider_root = Join-Path $root "src-tauri\target\debug\foundry\artifacts\$provider_id"
$expected_profiles = @('blackwell', 'vanilla', 'exp')
$bundled_profiles = @(Get-RuntimeBundleProfiles -ProviderId $provider_id)

$discovered = [System.Collections.Generic.List[object]]::new()
$seen_profiles = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)

if (Test-Path -LiteralPath $artifacts_provider_root) {
    $profile_dirs = @(Get-ChildItem -LiteralPath $artifacts_provider_root -Directory -ErrorAction SilentlyContinue)
    # Deterministic order: blackwell, vanilla, exp, then any additional built profiles alphabetically.
    $ordered_dirs = @(
        foreach ($want in $expected_profiles) {
            $profile_dirs | Where-Object { $_.Name -ieq $want }
        }
        $profile_dirs | Where-Object { $expected_profiles -notcontains $_.Name.ToLowerInvariant() } | Sort-Object Name
    )

    foreach ($dir in $ordered_dirs) {
        $profile_id = $dir.Name.ToLowerInvariant()
        if (Test-RuntimeProfileRetired -ProfileId $profile_id) { continue }
        $release_dir = Join-Path $dir.FullName 'Release'
        if (-not (Test-Path -LiteralPath (Join-Path $release_dir 'llama-server.exe') -PathType Leaf)) { continue }
        $dist_files = @(Get-RuntimeDistributionFiles -Directory $release_dir)
        if ($dist_files.Count -eq 0) { continue }
        $info_path = Join-Path $release_dir 'build-info.txt'
        $identity = if (Test-Path -LiteralPath $info_path -PathType Leaf) {
            (Get-Content -LiteralPath $info_path -First 1 -Encoding UTF8).Trim()
        } else { 'unknown' }
        [void]$seen_profiles.Add($profile_id)
        $discovered.Add([pscustomobject]@{
            Profile    = $profile_id
            ReleaseDir = $release_dir
            Files      = $dist_files
            Identity   = $identity
            Bundled    = ($bundled_profiles -contains $profile_id)
        })
    }
}

foreach ($want in $expected_profiles) {
    if (-not $seen_profiles.Contains($want)) {
        Write-Host ("[local-rel] WARN: DEV Foundry profile '{0}/{1}' not built (missing Release\llama-server.exe) - skipping" -f $provider_id, $want) -ForegroundColor Yellow
    }
}
if ($discovered.Count -eq 0) {
    throw "No built Foundry engine artifacts found under $artifacts_provider_root (build at least one profile in Foundry first)"
}

$patches_src = Join-Path $root 'foundry\patches'
if (-not (Test-Path -LiteralPath $patches_src -PathType Container)) {
    throw "Foundry patches folder missing: $patches_src"
}
$patch_source_files = @(Get-ChildItem -LiteralPath $patches_src -Recurse -File -Force -ErrorAction SilentlyContinue)
if ($patch_source_files.Count -eq 0) {
    throw "Foundry patches folder is empty: $patches_src"
}

$cfg_src = Join-Path $root "src-tauri\runtime\$provider_id\config"
if (-not (Test-Path -LiteralPath (Join-Path $cfg_src "$provider_id-default-config.json") -PathType Leaf)) {
    throw "Factory template missing: $cfg_src"
}

$version = (Get-Content -LiteralPath (Join-Path $root 'package.json') -Raw -Encoding UTF8 | ConvertFrom-Json).version
if ($SkipBuild) {
    Write-Host "[local-rel] Skipping build (-SkipBuild), reusing src-tauri\target\release"
} else {
    Write-Host "[local-rel] Building REL $version -> $Dest"
    Push-Location $root
    try {
        npm run build:exe
        if ($LASTEXITCODE -ne 0) { throw "npm run build:exe failed (exit $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}

$built = Join-Path $root 'src-tauri\target\release\blackwell-ops.exe'
if (-not (Test-Path -LiteralPath $built -PathType Leaf)) { throw "Release exe missing after build: $built" }
$file_version = (Get-Item -LiteralPath $built).VersionInfo.FileVersion
if ($file_version -and -not $file_version.StartsWith($version)) {
    throw "Release exe version '$file_version' does not match package.json '$version'"
}

function Copy-EngineFilesClean {
    param(
        [Parameter(Mandatory = $true)][System.IO.FileInfo[]]$Files,
        [Parameter(Mandatory = $true)][string]$Destination
    )
    if (Test-Path -LiteralPath $Destination) {
        Remove-Item -LiteralPath $Destination -Recurse -Force
    }
    New-Item -ItemType Directory -Path $Destination -Force | Out-Null
    foreach ($f in $Files) {
        Copy-Item -LiteralPath $f.FullName -Destination $Destination -Force
    }
}

# 1. exe: copy beside the target, then replace (fails cleanly if the app locked it).
Write-Host "[local-rel] Copying exe $file_version"
$staged_exe = Join-Path $Dest 'blackwell-ops.exe.new'
Copy-Item -LiteralPath $built -Destination $staged_exe -Force
Move-Item -LiteralPath $staged_exe -Destination $dest_exe -Force

# 2. Engine binaries:
#    - Mirror every built profile (blackwell, vanilla, exp, ...) -> foundry\artifacts\<provider>\<profile>\Release
#    - Mirror bundled profiles (blackwell, vanilla)              -> runtime\<provider>\<profile> + MSVC CRT DLLs
#    - Prune retired or stale profile dirs under both trees so REL stays 1:1 with DEV.
$crt_files = Find-MsvcRuntimeSet -ToolchainRoot (Join-Path $root 'src-tauri\target\debug\sdk')
$synced_summaries = [System.Collections.Generic.List[string]]::new()
$synced_bundled = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)

foreach ($item in $discovered) {
    $profile_id = $item.Profile
    $profile_label = $profile_id.ToUpperInvariant()
    $foundry_dst = Join-Path $Dest "foundry\artifacts\$provider_id\$profile_id\Release"
    Write-Host ("[local-rel] Mirroring {0} ({1}, {2} files) -> foundry\artifacts\{3}\{4}\Release" -f $profile_label, $item.Identity, $item.Files.Count, $provider_id, $profile_id)
    Copy-EngineFilesClean -Files $item.Files -Destination $foundry_dst

    if ($item.Bundled) {
        $runtime_dst = Join-Path $Dest "runtime\$provider_id\$profile_id"
        Write-Host ("[local-rel] Mirroring {0} ({1}, {2} files) -> runtime\{3}\{4}" -f $profile_label, $item.Identity, $item.Files.Count, $provider_id, $profile_id)
        Copy-EngineFilesClean -Files $item.Files -Destination $runtime_dst
        if ($crt_files) {
            foreach ($dll in $script:MsvcRuntimeDlls) {
                Copy-Item -LiteralPath $crt_files[$dll] -Destination $runtime_dst -Force
            }
        } else {
            Write-Host ("[local-rel] WARN: no complete x64 MSVC CRT set found; skipped CRT staging for runtime\{0}\{1}" -f $provider_id, $profile_id) -ForegroundColor Yellow
        }
        [void]$synced_bundled.Add($profile_id)
    }

    $synced_summaries.Add(("{0}={1}" -f $profile_id, $item.Identity))
}

$pruned_dirs = [System.Collections.Generic.List[string]]::new()
$dest_artifacts_provider = Join-Path $Dest "foundry\artifacts\$provider_id"
if (Test-Path -LiteralPath $dest_artifacts_provider -PathType Container) {
    foreach ($dir in @(Get-ChildItem -LiteralPath $dest_artifacts_provider -Directory -ErrorAction SilentlyContinue)) {
        if (-not $seen_profiles.Contains($dir.Name)) {
            Remove-Item -LiteralPath $dir.FullName -Recurse -Force
            $pruned_dirs.Add(("foundry\artifacts\{0}\{1}" -f $provider_id, $dir.Name))
        }
    }
}
$dest_runtime_provider = Join-Path $Dest "runtime\$provider_id"
if (Test-Path -LiteralPath $dest_runtime_provider -PathType Container) {
    foreach ($dir in @(Get-ChildItem -LiteralPath $dest_runtime_provider -Directory -ErrorAction SilentlyContinue)) {
        if ($dir.Name -ieq 'config') { continue }
        if (-not $synced_bundled.Contains($dir.Name)) {
            Remove-Item -LiteralPath $dir.FullName -Recurse -Force
            $pruned_dirs.Add(("runtime\{0}\{1}" -f $provider_id, $dir.Name))
        }
    }
}
$retired_pruned = (Remove-RetiredRuntimeProfileDirs -Root (Join-Path $Dest 'foundry\artifacts')) +
                  (Remove-RetiredRuntimeProfileDirs -Root (Join-Path $Dest 'runtime'))
if ($pruned_dirs.Count -gt 0 -or $retired_pruned -gt 0) {
    $detail = if ($pruned_dirs.Count -gt 0) { $pruned_dirs -join ', ' } else { "$retired_pruned retired dir(s)" }
    Write-Host ("[local-rel] Pruned stale profile dir(s): {0}" -f $detail) -ForegroundColor DarkGray
}

# 3. Foundry patches: mirror the entire folder recursively (no hardcoded file list, prunes retired patches).
$patches_dst = Join-Path $Dest 'foundry\patches'
Write-Host ("[local-rel] Mirroring foundry\patches ({0} file(s)) -> {1}" -f $patch_source_files.Count, $patches_dst)
if (Test-Path -LiteralPath $patches_dst) {
    Remove-Item -LiteralPath $patches_dst -Recurse -Force
}
New-Item -ItemType Directory -Path $patches_dst -Force | Out-Null
Copy-Item -Path (Join-Path $patches_src '*') -Destination $patches_dst -Recurse -Force

# 4. Factory template: the REL reads it from runtime\<provider>\config (clean mirror so retired files are pruned).
Write-Host '[local-rel] Mirroring factory template'
$cfg_dst = Join-Path $Dest "runtime\$provider_id\config"
if (Test-Path -LiteralPath $cfg_dst) {
    Remove-Item -LiteralPath $cfg_dst -Recurse -Force
}
New-Item -ItemType Directory -Path $cfg_dst -Force | Out-Null
Copy-Item -Path (Join-Path $cfg_src '*') -Destination $cfg_dst -Recurse -Force

# 5. Learned cache: fit/VRAM/calibration/model metadata + the forecast log.
# Only these files are portable: they key on the shared model library path + GPU topology,
# never on the app root. Runtime state (download tasks/history) and big caches are skipped.
$cache_src = Join-Path $root 'src-tauri\target\debug\config\cache'
$cache_dst = Join-Path $Dest 'config\cache'
$utf8 = New-Object System.Text.UTF8Encoding $false

function Read-JsonMap([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return @{} }
    try {
        $value = Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json -AsHashtable
        if ($value -is [System.Collections.IDictionary]) { return $value }
    } catch {
        Write-Host "[local-rel] skipped unreadable JSON: $Path"
    }
    return @{}
}

function Write-JsonAtomic([string]$Path, $Value) {
    $tmp = "$Path.tmp"
    [System.IO.File]::WriteAllText($tmp, (($Value | ConvertTo-Json -Depth 20) + "`n"), $utf8)
    [System.IO.File]::Move($tmp, $Path, $true)
}

if ($SkipCache) {
    Write-Host '[local-rel] Skipping learned cache (-SkipCache)'
} elseif (-not (Test-Path -LiteralPath $cache_src)) {
    Write-Host "[local-rel] No DEV cache at $cache_src - skipping"
} else {
    Write-Host "[local-rel] Copying learned cache from $cache_src"
    New-Item -ItemType Directory -Path $cache_dst -Force | Out-Null
    $backup = Join-Path $Dest ("config\cache-backup\" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
    New-Item -ItemType Directory -Path $backup -Force | Out-Null
    # Keep the three newest pre-refresh snapshots; older ones are superseded.
    Get-ChildItem -LiteralPath (Join-Path $Dest 'config\cache-backup') -Directory -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -Skip 3 |
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue

    $cache_files = @('fit_scan_full.json', 'learned-vram.json', 'model_cache.json', 'gpu-calibration.json', 'forecast-log.jsonl')
    foreach ($name in $cache_files) {
        $dst = Join-Path $cache_dst $name
        if (Test-Path -LiteralPath $dst) { Copy-Item -LiteralPath $dst -Destination $backup -Force }
    }

    # JSON maps are merged, source (DEV) wins on conflicts, so REL-only learned rows survive.
    $learned_src = Read-JsonMap (Join-Path $cache_src 'learned-vram.json')
    $learned_dst = Read-JsonMap (Join-Path $cache_dst 'learned-vram.json')
    $learned = @{}
    foreach ($map in @($learned_dst.entries, $learned_src.entries)) {
        if ($map -is [System.Collections.IDictionary]) {
            foreach ($k in $map.Keys) { $learned[$k] = $map[$k] }
        }
    }
    $schema = if ($learned_src.schema) { $learned_src.schema } elseif ($learned_dst.schema) { $learned_dst.schema } else { 2 }
    if ($learned.Count -gt 0) { Write-JsonAtomic (Join-Path $cache_dst 'learned-vram.json') @{ schema = $schema; entries = $learned } }

    $models_src = Read-JsonMap (Join-Path $cache_src 'model_cache.json')
    $models_dst = Read-JsonMap (Join-Path $cache_dst 'model_cache.json')
    $models = @{}
    foreach ($map in @($models_dst, $models_src)) {
        foreach ($k in $map.Keys) { $models[$k] = $map[$k] }
    }
    if ($models.Count -gt 0) { Write-JsonAtomic (Join-Path $cache_dst 'model_cache.json') $models }

    foreach ($name in @('fit_scan_full.json', 'gpu-calibration.json')) {
        $src = Join-Path $cache_src $name
        if (-not (Test-Path -LiteralPath $src)) { continue }
        try {
            $null = Get-Content -LiteralPath $src -Raw -Encoding UTF8 | ConvertFrom-Json
            Copy-Item -LiteralPath $src -Destination (Join-Path $cache_dst $name) -Force
        } catch {
            Write-Host "[local-rel] skipped unreadable JSON: $src"
        }
    }

    # Forecast log is append-only: keep REL's lines, append the DEV lines it does not have.
    $forecast_src = Join-Path $cache_src 'forecast-log.jsonl'
    $forecast_dst = Join-Path $cache_dst 'forecast-log.jsonl'
    $added_lines = 0
    if (Test-Path -LiteralPath $forecast_src) {
        $have = New-Object 'System.Collections.Generic.HashSet[string]'
        if (Test-Path -LiteralPath $forecast_dst) {
            foreach ($line in Get-Content -LiteralPath $forecast_dst) { [void]$have.Add($line) }
        }
        $new_lines = @(Get-Content -LiteralPath $forecast_src | Where-Object { -not $have.Contains($_) })
        if ($new_lines.Count -gt 0) {
            [System.IO.File]::AppendAllText($forecast_dst, (($new_lines -join "`n") + "`n"), $utf8)
            $added_lines = $new_lines.Count
        }
    }

    Write-Host ("[local-rel] Cache: learned {0} | models {1} | forecast +{2} line(s) | backup {3}" -f $learned.Count, $models.Count, $added_lines, $backup)
}

$template_version = (Get-Content -LiteralPath (Join-Path $cfg_dst "$provider_id-default-config.json") -Raw -Encoding UTF8 | ConvertFrom-Json).templateVersion
Write-Host ("[local-rel] OK: REL {0} | engines: {1} | patches {2} | template v{3} -> {4}" -f $file_version, ($synced_summaries -join ', '), $patch_source_files.Count, $template_version, $Dest)

exit 0
