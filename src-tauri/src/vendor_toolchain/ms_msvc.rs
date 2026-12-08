//! Official Microsoft Visual Studio Channel + Catalog + Win11SDK resolver.
//!
//! Fetches `VisualStudio.vsman` via `aka.ms/vs/18/stable/channel` (which hosts both
//! VS 2022 MSVC 14.44 and VS 2026 MSVC 14.50–14.53 plus Win11SDK 10.0.26100) and
//! selects only the taxative x64 `.vsix` and `.msi`/`.cab` payloads.

use super::backend::{ArchiveKind, ProvisionScope, ResolvedArchive};
use super::MSVC_CRT_DLLS;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

pub const VS18_STABLE_CHANNEL_URL: &str = "https://aka.ms/vs/18/stable/channel";
#[allow(dead_code)]
pub const VS17_RELEASE_CHANNEL_URL: &str = "https://aka.ms/vs/17/release/channel";
pub const DEFAULT_WINSDK_PACKAGE_ID: &str = "Win11SDK_10.0.26100";
pub const DEFAULT_WINSDK_VERSION: &str = "10.0.26100.0";

/// Minimal Win11SDK x64 MSIs needed to compile C/C++/CUDA + `rc.exe`/`mt.exe` on Windows.
pub const WINSDK_MINIMAL_X64_MSIS: &[&str] = &[
    "Installers/Universal CRT Headers Libraries and Sources-x86_en-us.msi",
    "Installers/Windows SDK for Windows Store Apps Headers-x86_en-us.msi",
    "Installers/Windows SDK for Windows Store Apps Headers OnecoreUap-x86_en-us.msi",
    "Installers/Windows SDK Desktop Headers x86-x86_en-us.msi",
    "Installers/Windows SDK Desktop Headers x64-x86_en-us.msi",
    "Installers/Windows SDK OnecoreUap Headers x86-x86_en-us.msi",
    "Installers/Windows SDK OnecoreUap Headers x64-x86_en-us.msi",
    "Installers/Windows SDK for Windows Store Apps Libs-x86_en-us.msi",
    "Installers/Windows SDK Desktop Libs x64-x86_en-us.msi",
    "Installers/Windows SDK for Windows Store Apps Tools-x86_en-us.msi",
    "Installers/Windows SDK EULA-x86_en-us.msi",
];

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct VsChannelManifest {
    pub info: Option<VsChannelInfo>,
    pub channel_items: Vec<VsChannelItem>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct VsChannelInfo {
    pub id: String,
    pub product_display_version: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct VsChannelItem {
    pub id: String,
    pub payloads: Vec<VsPayload>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct VsPayload {
    pub file_name: String,
    pub sha256: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct VsCatalog {
    pub packages: Vec<VsPackage>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct VsPackage {
    pub id: String,
    pub version: String,
    pub language: Option<String>,
    pub payloads: Vec<VsPayload>,
}

pub fn extract_vsman_payload(channel_json: &str) -> Result<(String, VsPayload), String> {
    let trimmed = channel_json.trim_start();
    if trimmed.starts_with('<') {
        return Err(
            "Microsoft channel endpoint returned HTML instead of JSON (redirected or unavailable)"
                .to_string(),
        );
    }
    let ch: VsChannelManifest = serde_json::from_str(channel_json)
        .map_err(|e| format!("Failed to parse VS channel manifest JSON: {e}"))?;
    let display_ver = ch
        .info
        .as_ref()
        .map(|i| i.product_display_version.clone())
        .unwrap_or_default();
    let item = ch
        .channel_items
        .into_iter()
        .find(|i| i.id == "Microsoft.VisualStudio.Manifests.VisualStudio")
        .ok_or_else(|| {
            "VS channel manifest missing Microsoft.VisualStudio.Manifests.VisualStudio".to_string()
        })?;
    let payload = item
        .payloads
        .into_iter()
        .next()
        .filter(|p| !p.url.is_empty())
        .ok_or_else(|| "VisualStudio.vsman payload missing URL".to_string())?;
    Ok((display_ver, payload))
}

static VS_CATALOG_CACHE: std::sync::OnceLock<
    tokio::sync::Mutex<Option<(std::time::Instant, String, String, std::sync::Arc<VsCatalog>)>>,
> = std::sync::OnceLock::new();

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct VsCatalogCacheMeta {
    channel_url: String,
    vsman_url: String,
    etag: Option<String>,
}

fn load_cached_vs_catalog(
    cache_dir: &Path,
    channel_url: &str,
    vsman_url: &str,
) -> Option<VsCatalog> {
    let meta_path = cache_dir.join("vs-catalog.meta.json");
    let data_path = cache_dir.join("vs-catalog.json");
    let meta_raw = std::fs::read_to_string(&meta_path).ok()?;
    let meta: VsCatalogCacheMeta = serde_json::from_str(&meta_raw).ok()?;
    if meta.channel_url != channel_url || meta.vsman_url != vsman_url {
        return None;
    }
    let bytes = std::fs::read(&data_path).ok()?;
    serde_json::from_slice::<VsCatalog>(&bytes).ok()
}

fn save_cached_vs_catalog(
    cache_dir: &Path,
    channel_url: &str,
    vsman_url: &str,
    etag: Option<String>,
    bytes: &[u8],
) {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let meta = VsCatalogCacheMeta {
        channel_url: channel_url.to_string(),
        vsman_url: vsman_url.to_string(),
        etag,
    };
    if let Ok(meta_json) = serde_json::to_vec(&meta) {
        let _ = super::atomic_write_file(&cache_dir.join("vs-catalog.json"), bytes);
        let _ = super::atomic_write_file(&cache_dir.join("vs-catalog.meta.json"), &meta_json);
    }
}

pub async fn fetch_vs_catalog(
    client: &reqwest::Client,
    channel_url: &str,
    disk_cache_dir: &Path,
) -> Result<(String, std::sync::Arc<VsCatalog>), String> {
    let cache = VS_CATALOG_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    {
        let guard = cache.lock().await;
        if let Some((ts, cached_url, ver, cat)) = guard.as_ref() {
            if cached_url == channel_url && ts.elapsed() < std::time::Duration::from_secs(1800) {
                return Ok((ver.clone(), std::sync::Arc::clone(cat)));
            }
        }
    }

    let ch_resp = client
        .get(channel_url)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch {channel_url}: {e}"))?;
    if !ch_resp.status().is_success() {
        return Err(format!("HTTP {} fetching {channel_url}", ch_resp.status()));
    }
    let ch_text = ch_resp
        .text()
        .await
        .map_err(|e| format!("Failed to read {channel_url}: {e}"))?;
    let (product_ver, vsman_payload) = extract_vsman_payload(&ch_text)?;

    if let Some(disk_cat) =
        load_cached_vs_catalog(disk_cache_dir, channel_url, &vsman_payload.url)
    {
        let catalog = std::sync::Arc::new(disk_cat);
        let mut guard = cache.lock().await;
        *guard = Some((
            std::time::Instant::now(),
            channel_url.to_string(),
            product_ver.clone(),
            std::sync::Arc::clone(&catalog),
        ));
        return Ok((product_ver, catalog));
    }

    let cat_resp = client
        .get(&vsman_payload.url)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch VisualStudio.vsman: {e}"))?;
    if !cat_resp.status().is_success() {
        return Err(format!(
            "HTTP {} fetching VisualStudio.vsman",
            cat_resp.status()
        ));
    }
    let etag = cat_resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let cat_bytes = cat_resp
        .bytes()
        .await
        .map_err(|e| format!("Failed to read VisualStudio.vsman bytes: {e}"))?;

    // Note: Microsoft's channel manifest `payload.sha256` hashes the internal signed `.vsman`
    // envelope while the CDN serves unwrapped JSON (`len` < `payload.size`), so we parse the
    // catalog directly over HTTPS and enforce mandatory SHA-256 on every `.vsix`/`.msi`/`.cab`.
    let _ = &vsman_payload.sha256;

    let parsed: VsCatalog = serde_json::from_slice(&cat_bytes)
        .map_err(|e| format!("Failed to parse VisualStudio.vsman JSON: {e}"))?;
    save_cached_vs_catalog(
        disk_cache_dir,
        channel_url,
        &vsman_payload.url,
        etag,
        &cat_bytes,
    );
    let catalog: std::sync::Arc<VsCatalog> = std::sync::Arc::new(parsed);
    {
        let mut guard = cache.lock().await;
        *guard = Some((
            std::time::Instant::now(),
            channel_url.to_string(),
            product_ver.clone(),
            std::sync::Arc::clone(&catalog),
        ));
    }
    Ok((product_ver, catalog))
}

/// Match `Microsoft.VC.<prefix>[.<vsMaj>.<vsMin>].<suffix>` where any middle segment is numeric.
fn matches_vc_package_id(id: &str, prefix: &str, suffix: &str) -> bool {
    let Some(rest) = id.strip_prefix("Microsoft.VC.") else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(prefix) else {
        return false;
    };
    let Some(mid_and_dot) = rest.strip_suffix(suffix) else {
        return false;
    };
    if mid_and_dot == "." {
        return true;
    }
    if let Some(mid) = mid_and_dot.strip_prefix('.').and_then(|s| s.strip_suffix('.')) {
        return !mid.is_empty()
            && mid
                .split('.')
                .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit()));
    }
    false
}

fn find_vc_package<'a>(
    catalog: &'a VsCatalog,
    prefix: &str,
    suffix: &str,
    require_en_us: bool,
) -> Option<&'a VsPackage> {
    catalog.packages.iter().find(|p| {
        if !matches_vc_package_id(&p.id, prefix, suffix) || p.payloads.is_empty() {
            return false;
        }
        if require_en_us {
            matches!(p.language.as_deref(), Some(l) if l.eq_ignore_ascii_case("en-US"))
        } else {
            true
        }
    })
}

/// Extract `(series_prefix, full_version)` for all complete x64 MSVC toolsets in `catalog`,
/// sorted descending by `(major, minor, build)`.
pub fn list_available_msvc_series(catalog: &VsCatalog) -> Vec<(String, String)> {
    let mut best: BTreeMap<(u32, u32, u32), (String, String)> = BTreeMap::new();
    for pkg in &catalog.packages {
        let Some(rest) = pkg.id.strip_prefix("Microsoft.VC.") else {
            continue;
        };
        let Some(series_raw) = rest.strip_suffix(".Tools.HostX64.TargetX64.base") else {
            continue;
        };
        if pkg.payloads.is_empty() {
            continue;
        }
        let mut s_parts = series_raw.split('.');
        let (Some(maj_s), Some(min_s)) = (s_parts.next(), s_parts.next()) else {
            continue;
        };
        let (Ok(maj), Ok(min)) = (maj_s.parse::<u32>(), min_s.parse::<u32>()) else {
            continue;
        };
        let series_prefix = format!("{maj}.{min}");
        // Verify companion required packages exist for this series.
        if find_vc_package(catalog, &series_prefix, "CRT.Headers.base", false).is_none()
            || find_vc_package(catalog, &series_prefix, "CRT.x64.Desktop.base", false).is_none()
            || find_vc_package(catalog, &series_prefix, "CRT.Redist.X64.base", false).is_none()
        {
            continue;
        }
        let build = pkg
            .version
            .split('.')
            .nth(2)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        best.insert((maj, min, build), (series_prefix, pkg.version.clone()));
    }
    best.into_values().rev().collect()
}

/// Diagnostic for why `resolve_msvc_packages` could not resolve a series selector:
/// distinguishes an empty/renamed catalog, incomplete series, and complete series that
/// exist under other prefixes (e.g. only 14.44 present when 14.5x was requested).
fn empty_series_error(
    catalog: &VsCatalog,
    available: &[(String, String)],
    wanted: &str,
) -> String {
    if !available.is_empty() {
        let found: Vec<&str> = available.iter().map(|(s, _)| s.as_str()).collect();
        return format!(
            "No {wanted} MSVC series in VS catalog (available complete x64 series: {})",
            found.join(", ")
        );
    }
    let vc_count = catalog
        .packages
        .iter()
        .filter(|p| p.id.starts_with("Microsoft.VC."))
        .count();
    if vc_count == 0 {
        return "VS catalog contains no Microsoft.VC.* packages (catalog schema or package ids may have changed)"
            .to_string();
    }
    format!(
        "No {wanted} MSVC series in VS catalog: {vc_count} Microsoft.VC.* packages exist but none \
         form a complete x64 series (need Tools.HostX64.TargetX64.base, CRT.Headers.base, \
         CRT.x64.Desktop.base and CRT.Redist.X64.base)"
    )
}

fn pkg_to_vsix_archive(
    pkg: &VsPackage,
    extract_rel_dir: &str,
) -> Result<ResolvedArchive, String> {
    let p = pkg
        .payloads
        .first()
        .ok_or_else(|| format!("VS package {} has no payload", pkg.id))?;
    let sha256 = super::downloader::validate_sha256_hex(&p.sha256)
        .map_err(|_| format!("VS package {} has invalid sha256 '{}'", pkg.id, p.sha256))?;
    let filename = p
        .file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("payload.vsix")
        .to_string();
    Ok(ResolvedArchive {
        id: pkg.id.clone(),
        vendor: "Microsoft".to_string(),
        license_notice: "Microsoft Visual Studio Build Tools License".to_string(),
        url: p.url.clone(),
        filename,
        sha256,
        size_bytes: p.size,
        kind: ArchiveKind::Vsix,
        extract_rel_dir: extract_rel_dir.to_string(),
        strip_top_dir: false,
    })
}

pub fn resolve_msvc_packages(
    catalog: &VsCatalog,
    msvc_prefix: &str,
    vs_year: &str,
    scope: ProvisionScope,
) -> Result<(String, Vec<ResolvedArchive>), String> {
    let effective_prefix = if msvc_prefix.eq_ignore_ascii_case("latest-14.5") {
        let available = list_available_msvc_series(catalog);
        available
            .iter()
            .find(|(s, _)| s.starts_with("14.5"))
            .map(|(s, _)| s.clone())
            .ok_or_else(|| empty_series_error(catalog, &available, "14.5x"))?
    } else if msvc_prefix.eq_ignore_ascii_case("latest") {
        let available = list_available_msvc_series(catalog);
        available
            .first()
            .map(|(s, _)| s.clone())
            .ok_or_else(|| empty_series_error(catalog, &available, "complete x64"))?
    } else {
        msvc_prefix.trim().to_string()
    };

    let redist = find_vc_package(catalog, &effective_prefix, "CRT.Redist.X64.base", false)
        .ok_or_else(|| {
            format!("VS catalog missing CRT.Redist.X64.base for MSVC {effective_prefix}")
        })?;

    if matches!(scope, ProvisionScope::RuntimeOnly) {
        let arch = pkg_to_vsix_archive(redist, "host/crt/x64")?;
        return Ok((redist.version.clone(), vec![arch]));
    }

    let vs_rel = format!("host/vs/{vs_year}");
    let headers = find_vc_package(catalog, &effective_prefix, "CRT.Headers.base", false)
        .ok_or_else(|| format!("VS catalog missing CRT.Headers.base for MSVC {effective_prefix}"))?;
    let desktop = find_vc_package(catalog, &effective_prefix, "CRT.x64.Desktop.base", false)
        .ok_or_else(|| {
            format!("VS catalog missing CRT.x64.Desktop.base for MSVC {effective_prefix}")
        })?;
    let tools = find_vc_package(
        catalog,
        &effective_prefix,
        "Tools.HostX64.TargetX64.base",
        false,
    )
    .ok_or_else(|| {
        format!("VS catalog missing Tools.HostX64.TargetX64.base for MSVC {effective_prefix}")
    })?;

    let mut archives = vec![
        pkg_to_vsix_archive(headers, &vs_rel)?,
        pkg_to_vsix_archive(desktop, &vs_rel)?,
        pkg_to_vsix_archive(tools, &vs_rel)?,
    ];
    // Microsoft places desktop /MD import libs (`msvcrt.lib`, `oldnames.lib`, `vcruntime.lib`,
    // `vcomp.lib`) inside `CRT.x64.Store.base`.
    if let Some(store) = find_vc_package(catalog, &effective_prefix, "CRT.x64.Store.base", false) {
        archives.push(pkg_to_vsix_archive(store, &vs_rel)?);
    }
    if let Some(res) = find_vc_package(
        catalog,
        &effective_prefix,
        "Tools.HostX64.TargetX64.Res.base",
        true,
    ) {
        archives.push(pkg_to_vsix_archive(res, &vs_rel)?);
    }
    archives.push(pkg_to_vsix_archive(redist, "host/crt/x64")?);

    Ok((tools.version.clone(), archives))
}

/// Pure byte-substring scan locating which `.cab` filenames appear inside `msi_bytes`.
pub fn find_referenced_cabs(msi_bytes: &[u8], cab_filenames: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for &cab in cab_filenames {
        let needle = cab.as_bytes();
        if !needle.is_empty() && msi_bytes.windows(needle.len()).any(|w| w == needle) {
            found.push(cab.to_string());
        }
    }
    found.sort();
    found.dedup();
    found
}

pub async fn resolve_winsdk_archives(
    client: &reqwest::Client,
    catalog: &VsCatalog,
    sdk_package_id: &str,
) -> Result<Vec<ResolvedArchive>, String> {
    let sdk_pkg = catalog
        .packages
        .iter()
        .find(|p| p.id == sdk_package_id)
        .ok_or_else(|| format!("VS catalog missing SDK package '{sdk_package_id}'"))?;

    let mut by_filename: HashMap<&str, &VsPayload> = HashMap::new();
    let mut cab_by_basename: HashMap<&str, &VsPayload> = HashMap::new();
    for p in &sdk_pkg.payloads {
        by_filename.insert(p.file_name.as_str(), p);
        if p.file_name.to_ascii_lowercase().ends_with(".cab") {
            let base = p.file_name.rsplit('/').next().unwrap_or(p.file_name.as_str());
            cab_by_basename.insert(base, p);
        }
    }
    let cab_names: Vec<&str> = cab_by_basename.keys().copied().collect();

    let mut assigned_cabs: HashSet<String> = HashSet::new();
    let mut msi_archives = Vec::new();

    for &msi_rel in WINSDK_MINIMAL_X64_MSIS {
        let msi_payload = by_filename.get(msi_rel).ok_or_else(|| {
            format!("Win11SDK package '{sdk_package_id}' missing expected MSI '{msi_rel}'")
        })?;
        let resp = client
            .get(&msi_payload.url)
            .send()
            .await
            .map_err(|e| format!("Failed to fetch {msi_rel}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} fetching {msi_rel}", resp.status()));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed to read {msi_rel}: {e}"))?;

        let msi_sha = super::downloader::validate_sha256_hex(&msi_payload.sha256)
            .map_err(|_| format!("MSI {msi_rel} has invalid sha256 '{}'", msi_payload.sha256))?;
        let actual = hex::encode(Sha256::digest(&bytes));
        if !actual.eq_ignore_ascii_case(&msi_sha) {
            return Err(format!(
                "MSI {msi_rel} SHA-256 mismatch: expected {msi_sha}, got {actual}"
            ));
        }

        let refs = find_referenced_cabs(&bytes, &cab_names);
        let mut cab_archives = Vec::new();
        for cab_name in refs {
            if !assigned_cabs.insert(cab_name.clone()) {
                continue;
            }
            if let Some(cp) = cab_by_basename.get(cab_name.as_str()) {
                let c_sha = super::downloader::validate_sha256_hex(&cp.sha256)
                    .map_err(|_| format!("CAB {cab_name} has invalid sha256 '{}'", cp.sha256))?;
                cab_archives.push(ResolvedArchive {
                    id: format!("{sdk_package_id}-cab-{cab_name}"),
                    vendor: "Microsoft".to_string(),
                    license_notice: "Microsoft Windows SDK License".to_string(),
                    url: cp.url.clone(),
                    filename: cab_name,
                    sha256: c_sha,
                    size_bytes: cp.size,
                    kind: ArchiveKind::RawBinary,
                    extract_rel_dir: "host/kits/10".to_string(),
                    strip_top_dir: false,
                });
            }
        }

        let msi_filename = msi_rel.rsplit('/').next().unwrap_or(msi_rel).to_string();
        msi_archives.push(ResolvedArchive {
            id: format!("{sdk_package_id}-msi-{msi_filename}"),
            vendor: "Microsoft".to_string(),
            license_notice: "Microsoft Windows SDK License".to_string(),
            url: msi_payload.url.clone(),
            filename: msi_filename,
            sha256: msi_sha,
            size_bytes: msi_payload.size,
            kind: ArchiveKind::MsiWithCabs { cab_archives },
            extract_rel_dir: "host/kits/10".to_string(),
            strip_top_dir: false,
        });
    }

    Ok(msi_archives)
}

/// Walk an extracted `CRT.Redist.X64.base` tree and copy the 4 required x64 runtime DLLs
/// flat into `crt_dest_dir` (`vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll`, `vcomp140.dll`).
pub fn extract_msvc_crt_dlls(
    vsix_extract_dir: &Path,
    crt_dest_dir: &Path,
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(crt_dest_dir)
        .map_err(|e| format!("Failed to create {}: {e}", crt_dest_dir.display()))?;

    let mut candidates: HashMap<&str, std::path::PathBuf> = HashMap::new();
    let mut stack = vec![vsix_extract_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower_name = name.to_ascii_lowercase();
            let Some(&target) = MSVC_CRT_DLLS.iter().find(|&&t| t == lower_name) else {
                continue;
            };
            let path_lower = p.to_string_lossy().to_ascii_lowercase();
            if path_lower.contains("onecore") || path_lower.contains("debug_nonredist") {
                continue;
            }
            if path_lower.contains("\\x64\\") || path_lower.contains("/x64/") {
                candidates.entry(target).or_insert(p);
            }
        }
    }

    let mut copied = Vec::new();
    for dll in MSVC_CRT_DLLS {
        let src = candidates.get(dll).ok_or_else(|| {
            format!(
                "CRT.Redist.X64.base extraction missing {dll} under {}",
                vsix_extract_dir.display()
            )
        })?;
        std::fs::copy(src, crt_dest_dir.join(dll))
            .map_err(|e| format!("Failed to copy {dll}: {e}"))?;
        copied.push(dll.to_string());
    }
    Ok(copied)
}

/// Prune an `msiexec /a` Windows Kits stage directory down to only the taxative x64 SDK files.
pub fn prune_winsdk_stage(
    stage_dir: &Path,
    kits_10_dest: &Path,
    sdk_version: &str,
) -> Result<(), String> {
    let src_root = stage_dir.join("Windows Kits").join("10");
    if !src_root.is_dir() {
        return Err(format!(
            "MSI admin extract did not produce {}",
            src_root.display()
        ));
    }

    let copy_pairs = [
        (
            format!("Include/{sdk_version}/ucrt"),
            format!("Include/{sdk_version}/ucrt"),
        ),
        (
            format!("Include/{sdk_version}/shared"),
            format!("Include/{sdk_version}/shared"),
        ),
        (
            format!("Include/{sdk_version}/um"),
            format!("Include/{sdk_version}/um"),
        ),
        (
            format!("Lib/{sdk_version}/ucrt/x64"),
            format!("Lib/{sdk_version}/ucrt/x64"),
        ),
        (
            format!("Lib/{sdk_version}/um/x64"),
            format!("Lib/{sdk_version}/um/x64"),
        ),
    ];

    for (src_rel, dst_rel) in copy_pairs {
        let s = src_root.join(&src_rel);
        if !s.is_dir() {
            return Err(format!("Staged WinSDK missing directory {}", s.display()));
        }
        crate::archive_util::copy_dir_merge(&s, &kits_10_dest.join(&dst_rel))?;
    }

    let bin_dest = kits_10_dest.join(format!("bin/{sdk_version}/x64"));
    std::fs::create_dir_all(&bin_dest)
        .map_err(|e| format!("Failed to create {}: {e}", bin_dest.display()))?;
    for tool in [
        "rc.exe",
        "rcdll.dll",
        "servicingcommon.dll",
        "mt.exe",
        "mt.exe.config",
        "midlrtmd.dll",
    ] {
        let primary = src_root.join(format!("bin/{sdk_version}/x64/{tool}"));
        let fallback = src_root.join(format!("bin/{sdk_version}/x86/{tool}"));
        if primary.is_file() {
            std::fs::copy(&primary, bin_dest.join(tool))
                .map_err(|e| format!("Failed to copy {tool}: {e}"))?;
        } else if fallback.is_file() {
            std::fs::copy(&fallback, bin_dest.join(tool))
                .map_err(|e| format!("Failed to copy {tool}: {e}"))?;
        }
    }

    let licenses_src = src_root.join("Licenses");
    if licenses_src.is_dir() {
        crate::archive_util::copy_dir_merge(&licenses_src, &kits_10_dest.join("Licenses"))?;
    }
    Ok(())
}

/// Inspect `vs_dir/VC/Tools/MSVC/` to find the actual extracted toolset directory name
/// (Microsoft's VSIX package `version` can be a patch number like `14.51.36263` while
/// the folder inside the archive is `14.51.36231`).
///
/// When `expected_version` names a numeric `major.minor` series (e.g. `"14.51"` or
/// `"14.53.36930"`), never falls back to an unrelated series on disk — returning `None`
/// lets callers detect that the requested toolset is missing instead of silently using
/// a sibling series.
pub fn detect_extracted_msvc_dir(vs_dir: &Path, expected_version: &str) -> Option<String> {
    let msvc_root = vs_dir.join("VC").join("Tools").join("MSVC");
    let mut parts = expected_version.trim().split('.');
    let prefix = match (parts.next(), parts.next()) {
        (Some(a), Some(b))
            if !a.is_empty()
                && !b.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit()) =>
        {
            format!("{a}.{b}.")
        }
        _ => String::new(),
    };
    let mut dirs: Vec<String> = std::fs::read_dir(&msvc_root)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    dirs.sort();
    if let Some(exact) = dirs.iter().find(|d| d.as_str() == expected_version.trim()) {
        return Some(exact.clone());
    }
    if !prefix.is_empty() {
        return dirs.iter().rev().find(|d| d.starts_with(&prefix)).cloned();
    }
    dirs.pop()
}

/// Remove unused `store`/`uwp`/`enclave` subdirs and `*.pdb` files from `lib/x64`
/// while preserving all desktop static and dynamic CRT import libs.
pub fn prune_msvc_dir(vs_dir: &Path, msvc_version: &str) {
    let lib_x64 = vs_dir
        .join("VC")
        .join("Tools")
        .join("MSVC")
        .join(msvc_version)
        .join("lib")
        .join("x64");
    for sub in ["store", "uwp", "enclave"] {
        let p = lib_x64.join(sub);
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    if let Ok(entries) = std::fs::read_dir(&lib_x64) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("pdb"))
            {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_vsman_and_rejects_html() {
        let html_err = extract_vsman_payload("<!doctype html><html></html>").unwrap_err();
        assert!(html_err.contains("HTML"));

        let ok_json = r#"{
          "info": { "id": "VisualStudio.18.Release", "productDisplayVersion": "18.12.1" },
          "channelItems": [
            { "id": "Microsoft.VisualStudio.Manifests.VisualStudio",
              "payloads": [{ "fileName": "VisualStudio.vsman", "sha256": "abc", "size": 100, "url": "https://example.com/VisualStudio.vsman" }] }
          ]
        }"#;
        let (ver, payload) = extract_vsman_payload(ok_json).unwrap();
        assert_eq!(ver, "18.12.1");
        assert_eq!(payload.url, "https://example.com/VisualStudio.vsman");
    }

    fn sample_catalog() -> VsCatalog {
        let sha = "a".repeat(64);
        let mk = |id: &str, ver: &str, lang: Option<&str>| VsPackage {
            id: id.to_string(),
            version: ver.to_string(),
            language: lang.map(str::to_string),
            payloads: vec![VsPayload {
                file_name: format!("{id}.vsix"),
                sha256: sha.clone(),
                size: 1024,
                url: format!("https://example.com/{id}.vsix"),
            }],
        };
        VsCatalog {
            packages: vec![
                mk("Microsoft.VC.14.44.17.14.CRT.Headers.base", "14.44.35220", None),
                mk("Microsoft.VC.14.44.17.14.CRT.Redist.X64.base", "14.44.35211", None),
                mk("Microsoft.VC.14.44.17.14.CRT.x64.Desktop.base", "14.44.35226", None),
                mk("Microsoft.VC.14.44.17.14.CRT.x64.Store.base", "14.44.35226", None),
                mk("Microsoft.VC.14.44.17.14.Tools.HostX64.TargetX64.base", "14.44.35230", None),
                mk("Microsoft.VC.14.44.17.14.Tools.HostX64.TargetX64.Res.base", "14.44.35230", Some("en-US")),
                mk("Microsoft.VC.14.51.CRT.Headers.base", "14.51.36244", None),
                mk("Microsoft.VC.14.51.CRT.Redist.X64.base", "14.51.36247", None),
                mk("Microsoft.VC.14.51.CRT.x64.Desktop.base", "14.51.36244", None),
                mk("Microsoft.VC.14.51.CRT.x64.Store.base", "14.51.36244", None),
                mk("Microsoft.VC.14.51.Tools.HostX64.TargetX64.base", "14.51.36250", None),
                mk("Microsoft.VC.14.51.Tools.HostX64.TargetX64.Res.base", "14.51.36250", Some("en-US")),
                mk("Microsoft.VC.14.53.CRT.Headers.base", "14.53.36930", None),
                mk("Microsoft.VC.14.53.CRT.Redist.X64.base", "14.53.36930", None),
                mk("Microsoft.VC.14.53.CRT.x64.Desktop.base", "14.53.36930", None),
                mk("Microsoft.VC.14.53.Tools.HostX64.TargetX64.base", "14.53.36930", None),
            ],
        }
    }

    #[test]
    fn resolves_four_part_two_part_and_latest_msvc_packages() {
        let cat = sample_catalog();
        let (v44, b44) =
            resolve_msvc_packages(&cat, "14.44", "2022", ProvisionScope::BuildSdk).unwrap();
        assert_eq!(v44, "14.44.35230");
        assert_eq!(b44.len(), 6);

        let (v51_rt, rt51) =
            resolve_msvc_packages(&cat, "14.51", "2026", ProvisionScope::RuntimeOnly).unwrap();
        assert_eq!(v51_rt, "14.51.36247");
        assert_eq!(rt51.len(), 1);
        assert_eq!(rt51[0].extract_rel_dir, "host/crt/x64");

        let (v_latest, b_latest) =
            resolve_msvc_packages(&cat, "latest-14.5", "2026", ProvisionScope::BuildSdk).unwrap();
        assert_eq!(v_latest, "14.53.36930");
        assert_eq!(b_latest.len(), 4);
    }

    #[test]
    fn empty_series_errors_name_the_cause() {
        let empty = VsCatalog { packages: vec![] };
        let err = resolve_msvc_packages(&empty, "latest", "2026", ProvisionScope::BuildSdk)
            .unwrap_err();
        assert!(err.contains("no Microsoft.VC.* packages"), "{err}");

        let partial = VsCatalog {
            packages: vec![VsPackage {
                id: "Microsoft.VC.14.51.CRT.Headers.base".to_string(),
                version: "14.51.36244".to_string(),
                language: None,
                payloads: vec![VsPayload {
                    file_name: "x.vsix".to_string(),
                    sha256: "a".repeat(64),
                    size: 1,
                    url: "https://example.com/x.vsix".to_string(),
                }],
            }],
        };
        let err = resolve_msvc_packages(&partial, "latest", "2026", ProvisionScope::BuildSdk)
            .unwrap_err();
        assert!(err.contains("complete x64 series"), "{err}");
        assert!(err.contains("CRT.Redist.X64.base"), "{err}");

        // Catalog with complete 14.44 series but no 14.5x must report available series
        // instead of claiming no complete series exist.
        let only_1444 = VsCatalog {
            packages: sample_catalog()
                .packages
                .into_iter()
                .filter(|p| p.id.contains("14.44"))
                .collect(),
        };
        let err = resolve_msvc_packages(&only_1444, "latest-14.5", "2026", ProvisionScope::BuildSdk)
            .unwrap_err();
        assert!(err.contains("14.5x"), "{err}");
        assert!(err.contains("14.44"), "{err}");
        assert!(!err.contains("none form a complete"), "{err}");
    }

    #[test]
    fn finds_referenced_cabs_in_msi_bytes() {
        let synthetic = b"MSI-HDR\0\x01\x0258314d0646d7e1a25e97c902166c3155.cab\0trailer\0fef2cfedd6135e0ed85290b83f3682c3.cab";
        let hits = find_referenced_cabs(
            synthetic,
            &[
                "58314d0646d7e1a25e97c902166c3155.cab",
                "00000000000000000000000000000000.cab",
                "fef2cfedd6135e0ed85290b83f3682c3.cab",
            ],
        );
        assert_eq!(
            hits,
            vec![
                "58314d0646d7e1a25e97c902166c3155.cab",
                "fef2cfedd6135e0ed85290b83f3682c3.cab",
            ]
        );
    }

    #[test]
    fn disk_cache_hits_on_matching_vsman_url_and_misses_on_change() {
        let dir = std::env::temp_dir().join(format!("vt-vsman-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = br#"{"packages":[]}"#;
        save_cached_vs_catalog(
            &dir,
            VS18_STABLE_CHANNEL_URL,
            "https://download.visualstudio.microsoft.com/abc/VisualStudio.vsman",
            Some("\"etag-1\"".to_string()),
            bytes,
        );
        assert!(load_cached_vs_catalog(
            &dir,
            VS18_STABLE_CHANNEL_URL,
            "https://download.visualstudio.microsoft.com/abc/VisualStudio.vsman"
        )
        .is_some());
        assert!(load_cached_vs_catalog(
            &dir,
            VS18_STABLE_CHANNEL_URL,
            "https://download.visualstudio.microsoft.com/def/VisualStudio.vsman"
        )
        .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_actual_extracted_msvc_directory() {
        let tmp = std::env::temp_dir().join(format!("vt-msvc-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("VC/Tools/MSVC/14.51.36231")).unwrap();
        assert_eq!(
            detect_extracted_msvc_dir(&tmp, "14.51.36263").as_deref(),
            Some("14.51.36231")
        );
        // Asking for a different major.minor series must NOT silently return 14.51.
        assert_eq!(detect_extracted_msvc_dir(&tmp, "14.53"), None);
        assert_eq!(detect_extracted_msvc_dir(&tmp, "14.53.36930"), None);
        // Non-numeric / empty selector falls back to newest installed dir.
        assert_eq!(
            detect_extracted_msvc_dir(&tmp, "latest").as_deref(),
            Some("14.51.36231")
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
