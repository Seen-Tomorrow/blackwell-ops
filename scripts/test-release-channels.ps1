$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'release-channels.ps1')
. (Join-Path $PSScriptRoot 'engine-identity.ps1')

function Assert-True([bool]$Cond, [string]$What) {
    if (-not $Cond) { throw "FAIL: $What" }
    Write-Host "ok  $What"
}

# 1. naming
Assert-True ((New-ChannelAssetName -Tag app -Version '1.1.13') -eq 'APP_UPDATE_Blackwell-Ops-v1.1.13.7z') 'app name'
Assert-True ((New-ChannelAssetName -Tag full -Version '1.1.13') -eq 'FULL_SETUP_Blackwell-Ops-v1.1.13.exe') 'full name'

# 1b. channel table shape
foreach ($t in @('full', 'app', 'engines')) {
    $ch = Get-ReleaseChannel -Tag $t
    Assert-True ($null -ne $ch) "channel $t exists"
}
foreach ($retired in @('toolchain', 'link')) {
    $retiredThrew = $false
    try { [void](Get-ReleaseChannel -Tag $retired) } catch { $retiredThrew = $true }
    Assert-True $retiredThrew "retired $retired channel rejected"
}
Assert-True ((Get-ReleaseChannel -Tag full).latest -eq $true) 'full is Latest'
Assert-True ((Get-ReleaseChannel -Tag full).retention -eq 1) 'full retention is 1'
Assert-True (Test-Path -LiteralPath (Join-Path (Get-RepoRootFromChannels) 'scripts\channel-sign.ps1')) 'repo root resolves channel-sign.ps1'
Assert-True (@(Get-PinnedChannelPubkeys).Count -ge 1) 'pinned channel pubkeys load cleanly'

# 1c. engine identity parsing (the shapes llama-server --version prints)
$id = ConvertFrom-EngineVersionOutput -Output 'version: 0.8.0-dev (build 12017, commit 5047748f0)'
Assert-True ($id.Build -eq 'b12017-5047748f' -and $id.Version -eq '0.8.0-dev') 'engine identity: full shape'
$id = ConvertFrom-EngineVersionOutput -Output 'version: 0.9.0-dev (build 12187)'
Assert-True ($id.Build -eq 'b12187' -and $id.Version -eq '0.9.0-dev') 'engine identity: no commit'
$id = ConvertFrom-EngineVersionOutput -Output 'version: 11869 (d327bf1f0)'
Assert-True ($id.Build -eq 'b11869-d327bf1f' -and $id.Version -eq '') 'engine identity: legacy build-only'

# 2. history merge, newest first, capped, preserves non-empty notes for multi-version changelogs
$sha = 'a' * 64
$prev = [pscustomobject]@{ releases = @(
    [pscustomobject]@{ version = '1.1.11'; asset = 'APP_UPDATE_Blackwell-Ops-v1.1.11.7z'; sha256 = $sha; sizeBytes = 1048576; publishedAt = '2026-11-07T13:02:51.7102062Z'; notes = 'old' },
    [pscustomobject]@{ version = '1.1.12'; asset = 'APP_UPDATE_Blackwell-Ops-v1.1.12.7z'; sha256 = $sha; sizeBytes = 1048576; publishedAt = '2026-11-16T22:00:53Z' }
) }
$new = [pscustomobject]@{ version = '1.1.13'; asset = 'APP_UPDATE_Blackwell-Ops-v1.1.13.7z'; sha256 = $sha; sizeBytes = 7200000; publishedAt = '2026-11-23T12:26:11.2852973Z'; notes = 'n' }
$all = @(Merge-ChannelReleases -Previous $prev -NewLatest $new -Retention 10)
Assert-True ($all.Count -eq 3) 'keeps full history'
Assert-True ($all[0].version -eq '1.1.13') 'newest first'
Assert-True ($all[0].notes -eq 'n') 'releases[] preserves non-empty notes'
Assert-True (-not ($all[1].PSObject.Properties.Name -contains 'notes')) 'releases[] omits empty/absent notes'
Assert-True ($all[2].notes -eq 'old') 'releases[] preserves prior version notes'
$capped = @(Merge-ChannelReleases -Previous $prev -NewLatest $new -Retention 2)
Assert-True ($capped.Count -eq 2) 'retention cap'
Assert-True ($capped[1].version -eq '1.1.12') 'cap keeps previous newest'

# 2b. changelog resolution (explicit > CHANGELOG.md version > [Unreleased])
$tmpClDir = Join-Path $env:TEMP ('bw-cl-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmpClDir -Force | Out-Null
try {
    $clPath = Join-Path $tmpClDir 'CHANGELOG.md'
    $clBody = @"
# Changelog

## [Unreleased]

<!-- placeholder comment -->
- Pending item

## [1.1.48] - 2026-12-09

### Highlights
- Real feature
"@
    [System.IO.File]::WriteAllText($clPath, ($clBody -replace "`r`n", "`n"), (New-Object System.Text.UTF8Encoding $false))
    $sec48 = Get-ChangelogSectionForVersion -ChangelogPath $clPath -Version '1.1.48'
    Assert-True ($sec48 -match 'Real feature' -and -not ($sec48 -match 'Pending item')) 'changelog exact version section'
    $sec49 = Get-ChangelogSectionForVersion -ChangelogPath $clPath -Version '1.1.49'
    Assert-True ($sec49 -match 'Pending item' -and -not ($sec49 -match 'placeholder comment')) 'changelog falls back to Unreleased and strips comments'
    $expNotes = Resolve-ChannelReleaseNotes -RepoRoot $tmpClDir -Version '1.1.48' -ExplicitNotes 'Manual override note'
    Assert-True ($expNotes -eq 'Manual override note') 'explicit release notes take precedence'
} finally {
    Remove-Item -LiteralPath $tmpClDir -Recurse -Force -ErrorAction SilentlyContinue
}

# 3. engine retention is per (provider, profile): blackwell cannot evict vanilla
$prevEng = [pscustomobject]@{ engines = @(
    [pscustomobject]@{ build = 'b11869-d327bf1f'; provider = 'ggml-master'; profile = 'blackwell'; asset = 'ENGINE_blackwell_11869.7z'; version = '0.7.0-dev'; sha256 = $sha; sizeBytes = 100000000; cuda = '13.4' },
    [pscustomobject]@{ build = 'b11869-d327bf1f'; provider = 'ggml-master'; profile = 'vanilla'; asset = 'ENGINE_vanilla_11869.7z'; version = '0.7.0-dev'; sha256 = $sha; sizeBytes = 100000000; cuda = '13.4' },
    [pscustomobject]@{ build = 'b11910-63b4b303'; provider = 'ggml-master'; profile = 'blackwell'; asset = 'ENGINE_blackwell_11910.7z'; version = '0.7.0-dev'; sha256 = $sha; sizeBytes = 100000000; cuda = '13.4' },
    [pscustomobject]@{ build = 'b11950-11111111'; provider = 'ggml-master'; profile = 'blackwell'; asset = 'ENGINE_blackwell_11950.7z'; version = '0.8.0-dev'; sha256 = $sha; sizeBytes = 100000000; cuda = '13.4' }
) }
$newEng = @(
    [pscustomobject]@{ build = 'b12017-5047748f'; provider = 'ggml-master'; profile = 'blackwell'; asset = 'ENGINE_blackwell_12017.7z'; version = '0.8.0-dev'; sha256 = $sha; sizeBytes = 100000000; cuda = '13.4' }
)
$kept = @(Merge-EngineChannelEntries -Previous $prevEng -NewEntries $newEng -Retention 3)
$keptBlackwell = @($kept | Where-Object { $_.profile -eq 'blackwell' })
$keptVanilla = @($kept | Where-Object { $_.profile -eq 'vanilla' })
Assert-True ($keptBlackwell.Count -eq 3) 'retains 3 newest blackwell builds'
Assert-True ($keptVanilla.Count -eq 1 -and $keptVanilla[0].build -eq 'b11869-d327bf1f') 'blackwell never evicts vanilla'
$shallowNewer = @(
    [pscustomobject]@{ build = 'b755-0a59041a'; provider = 'ggml-master'; profile = 'blackwell'; asset = 'ENGINE_blackwell_755.7z'; version = '1.1.1-dev'; sha256 = $sha; sizeBytes = 100000000; cuda = '13.4' }
)
$keptSemver = @(Merge-EngineChannelEntries -Previous ([pscustomobject]@{ engines = $kept }) -NewEntries $shallowNewer -Retention 3 | Where-Object { $_.profile -eq 'blackwell' })
Assert-True ($keptSemver[0].version -eq '1.1.1-dev') 'higher engine semver outranks higher legacy build number'

# 4. manifest files & date round-trip regression
$dir = Join-Path $env:TEMP ('bw-relch-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir -Force | Out-Null
try {
    $appPath = Write-ChannelManifestFile -OutDir $dir -Tag app -Product 'Blackwell-Ops' -Latest $new -Releases $capped
    # Round-trip through ConvertFrom-Json (which turns ISO strings into [DateTime] in PS7)
    $doc = Get-Content -LiteralPath $appPath -Raw | ConvertFrom-Json
    Assert-True ($doc.schemaVersion -eq 1 -and $doc.channel -eq 'app') 'app manifest header'
    Assert-True ($doc.latest.asset -eq $new.asset -and $doc.releases.Count -eq 2) 'app manifest latest + history'
    Assert-True ($doc.latest.sha256.Length -eq 64) 'digest present'

    $new14 = [pscustomobject]@{ version = '1.1.14'; asset = 'APP_UPDATE_Blackwell-Ops-v1.1.14.7z'; sha256 = $sha; sizeBytes = 7200000; publishedAt = (Get-Date).ToUniversalTime().ToString('o'); notes = 'n2' }
    $merged14 = @(Merge-ChannelReleases -Previous $doc -NewLatest $new14 -Retention 10)
    $body = New-ChannelReleaseBody -Channel (Get-ReleaseChannel -Tag app) -Latest $new14 -Releases $merged14 -Engines $null
    Assert-True ($body -match '## Retained' -and $body -match '1\.1\.14') 'release body'
    Assert-True (-not $body.TrimStart().StartsWith('#')) 'body does not repeat the release title'
    $dateRows = @($body -split "`n" | Where-Object { $_ -match '^\| 1\.1\.' })
    Assert-True ($dateRows.Count -eq 3) 'all 3 retained rows rendered'
    foreach ($row in $dateRows) {
        Assert-True ($row -match '^\|\s*[\d.]+\s*\|\s*[^|]+\|\s*\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC\s*\|$') "uniform UTC date in row: $row"
    }

    $fullNew = [pscustomobject]@{ version = '1.1.23'; commit = '39154a82c'; asset = 'FULL_SETUP_Blackwell-Ops-v1.1.23.exe'; sha256 = $sha; sizeBytes = 181388910; publishedAt = '2026-11-23T12:30:08Z'; notes = 'Full' }
    $fullBody = New-ChannelReleaseBody -Channel (Get-ReleaseChannel -Tag full) -Latest $fullNew -Releases @($fullNew) -Engines $null
    Assert-True ($fullBody -match 'releases/download/full/FULL_SETUP_Blackwell-Ops-v1\.1\.23\.exe') 'full body has direct download link'
    Assert-True (-not ($fullBody -match '## Retained')) 'full body omits redundant 1-row Retained table'

    $engPath = Write-ChannelManifestFile -OutDir $dir -Tag engines -Engines $kept
    $engDoc = Get-Content -LiteralPath $engPath -Raw | ConvertFrom-Json
    Assert-True ($engDoc.channel -eq 'engines' -and $engDoc.engines.Count -eq 4) 'engine manifest'

    $engBody = New-ChannelReleaseBody -Channel (Get-ReleaseChannel -Tag engines) -Latest $null -Releases $null -Engines $kept
    Assert-True ($engBody -match '0\.8\.0-dev' -and $engBody -match 'b12017-5047748f') 'engine table keeps the llama version'
} finally {
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host 'ALL CHANNEL HELPER CHECKS PASSED'
