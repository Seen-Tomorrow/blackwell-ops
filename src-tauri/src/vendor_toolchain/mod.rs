//! Vendor-direct portable multi-backend toolchain framework (v5).
//!
//! Provisions minimal, self-contained Windows build and runtime toolchains directly
//! from official vendor CDNs (NVIDIA CUDA redistrib, Microsoft VS/Win11SDK, Kitware CMake,
//! Ninja) with mandatory SHA-256 verification and pluggable accelerator backends.

pub mod backend;
pub mod devcmd;
pub mod downloader;
pub mod ms_msvc;
pub mod nvidia_cuda;
pub mod oss_tools;

use backend::{
    major_minor_of, provider_for, AcceleratorBackend, ArchiveKind, BackendReadiness,
    ProvisionScope, ResolvedArchive,
};
use downloader::{
    download_verified_cancellable, extract_msi_admin, extract_zip_or_vsix, ProvisionProgress,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

pub const VENDOR_TOOLCHAIN_MANIFEST_VERSION: u32 = 5;
pub const SDK_DIR_NAME: &str = "sdk";
pub const CURATED_CUDA_VERSION: &str = "13.4.3";

pub fn default_sdk_dir() -> PathBuf {
    crate::config::app_root_dir().join(SDK_DIR_NAME)
}

/// Shared HTTP client configuration for official vendor CDN requests (NVIDIA, Microsoft,
/// Kitware, Ninja, Mozilla). Enforces connect + read timeouts so hung sockets fail cleanly.
pub fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("blackwell-ops-vendor-toolchain/5")
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| format!("HTTP client init failed: {e}"))
}

/// Raw schema version from `sdk/manifest.json` (`0` when absent or unreadable).
/// Kept independent of `VendorToolchainManifest` parsing so older/outdated manifests
/// still report their real version to `pack_is_outdated`.
pub fn load_installed_manifest_version(root: &Path) -> u32 {
    let Ok(raw) = std::fs::read_to_string(root.join("manifest.json")) else {
        return 0;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return 0;
    };
    val.get("version")
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

pub fn load_installed_manifest(root: &Path) -> Option<VendorToolchainManifest> {
    let raw = std::fs::read_to_string(root.join("manifest.json")).ok()?;
    let m: VendorToolchainManifest = serde_json::from_str(&raw).ok()?;
    (m.version >= VENDOR_TOOLCHAIN_MANIFEST_VERSION).then_some(m)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsvcSeriesOption {
    pub series: String,
    pub full_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpVersionCatalog {
    pub cuda_versions: Vec<String>,
    pub msvc_series: Vec<MsvcSeriesOption>,
    pub installed_exp_cuda: Option<String>,
    pub installed_exp_msvc: Option<String>,
    pub curated_floor: String,
}

type ExpCacheTuple = (std::time::Instant, Vec<String>, Vec<MsvcSeriesOption>);
static EXP_VERSION_CACHE: OnceLock<tokio::sync::Mutex<Option<ExpCacheTuple>>> = OnceLock::new();

#[tauri::command]
pub async fn vendor_list_exp_versions(force_refresh: Option<bool>) -> Result<ExpVersionCatalog, String> {
    let cache = EXP_VERSION_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    let force = force_refresh.unwrap_or(false);
    let cached = if !force {
        let guard = cache.lock().await;
        guard.as_ref().and_then(|(ts, cudas, msvcs)| {
            if ts.elapsed() < std::time::Duration::from_secs(600) {
                Some((cudas.clone(), msvcs.clone()))
            } else {
                None
            }
        })
    } else {
        None
    };

    let (cuda_versions, msvc_series) = match cached {
        Some(hit) => hit,
        None => {
            let client = build_http_client()?;
            let cudas = list_exp_cuda_versions(&client).await?;
            let cache_dir = default_sdk_dir().join(".cache");
            let (_, cat) =
                ms_msvc::fetch_vs_catalog(&client, ms_msvc::VS18_STABLE_CHANNEL_URL, &cache_dir)
                    .await?;
            let msvcs: Vec<MsvcSeriesOption> = ms_msvc::list_available_msvc_series(&cat)
                .into_iter()
                .filter(|(s, _)| s.starts_with("14.5"))
                .map(|(series, full_version)| MsvcSeriesOption {
                    series,
                    full_version,
                })
                .collect();
            let mut guard = cache.lock().await;
            *guard = Some((std::time::Instant::now(), cudas.clone(), msvcs.clone()));
            (cudas, msvcs)
        }
    };

    let manifest = load_installed_manifest(&default_sdk_dir());
    let installed_exp = manifest
        .as_ref()
        .and_then(|m| m.profiles.iter().find(|p| p.id.eq_ignore_ascii_case("exp")));
    let installed_exp_cuda = installed_exp.map(|p| p.backend_version.clone());
    let installed_exp_msvc = installed_exp.and_then(|p| {
        manifest.as_ref().and_then(|m| {
            m.host
                .msvc_toolsets
                .values()
                .find(|t| {
                    t.vs_year == p.vs_year
                        && t.msvc_version.starts_with(p.msvc_prefix.trim())
                })
                .map(|t| t.msvc_version.clone())
        })
    });

    Ok(ExpVersionCatalog {
        cuda_versions,
        msvc_series,
        installed_exp_cuda,
        installed_exp_msvc,
        curated_floor: CURATED_CUDA_VERSION.to_string(),
    })
}

pub fn canonical_pack_key(profile: &VendorProfileDef, scope: ProvisionScope) -> String {
    match scope {
        ProvisionScope::BuildSdk => format!("build-{}", profile.id),
        ProvisionScope::RuntimeOnly => {
            format!("runtime-{}", nvidia_cuda::major_minor(&profile.backend_version))
        }
    }
}

pub fn resolve_pack_request(
    pack: &str,
    cuda_override: Option<&str>,
    msvc_override: Option<&str>,
) -> Result<(VendorProfileDef, ProvisionScope, String), String> {
    let key = pack.trim().to_ascii_lowercase();
    let (mut profile, scope, label) = match key.as_str() {
        "runtime-blackwell" | "runtime-vanilla" | "runtime-13.4" => (
            find_default_profile("blackwell").ok_or("Missing blackwell profile")?,
            ProvisionScope::RuntimeOnly,
            "CUDA 13.4 Runtime".to_string(),
        ),
        "runtime-exp" => (
            find_default_profile("exp").ok_or("Missing exp profile")?,
            ProvisionScope::RuntimeOnly,
            "EXP CUDA Runtime".to_string(),
        ),
        "build" | "build-blackwell" | "build-vanilla" | "full" => (
            find_default_profile("blackwell").ok_or("Missing blackwell profile")?,
            ProvisionScope::BuildSdk,
            "Curated Build SDK (CUDA 13.4 + VS 2026)".to_string(),
        ),
        "build-exp" => (
            find_default_profile("exp").ok_or("Missing exp profile")?,
            ProvisionScope::BuildSdk,
            "EXP Build SDK".to_string(),
        ),
        other => {
            if let Some(ver) = other.strip_prefix("runtime-") {
                if is_at_least_curated_cuda(ver) {
                    let mut p = find_default_profile("exp").ok_or("Missing exp profile")?;
                    p.backend_version = ver.to_string();
                    return Ok((
                        p,
                        ProvisionScope::RuntimeOnly,
                        format!("CUDA {ver} Runtime"),
                    ));
                }
            }
            return Err(format!("Unknown vendor toolchain pack '{pack}'"));
        }
    };

    if !profile.pinned {
        if let Some(cuda) = cuda_override.map(str::trim).filter(|s| !s.is_empty()) {
            if !is_at_least_curated_cuda(cuda) {
                return Err(format!(
                    "EXP only supports CUDA >= {CURATED_CUDA_VERSION}; got '{cuda}'"
                ));
            }
            profile.backend_version = cuda.to_string();
        }
        if let Some(msvc) = msvc_override.map(str::trim).filter(|s| !s.is_empty()) {
            profile.msvc_prefix = msvc.to_string();
        }
    }
    Ok((profile, scope, label))
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VendorToolchainManifest {
    pub version: u32,
    pub installed_at_utc: String,
    pub host: InstalledHostState,
    pub backends: Vec<InstalledBackend>,
    pub profiles: Vec<VendorProfileDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledMsvc {
    pub vs_year: String,
    pub msvc_version: String,
    pub devcmd_rel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledHostState {
    pub vs_year: String,
    pub msvc_version: String,
    pub win_sdk_version: String,
    pub cmake_version: String,
    pub crt_ready: bool,
    pub build_ready: bool,
    #[serde(default)]
    pub msvc_toolsets: BTreeMap<String, InstalledMsvc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledBackend {
    pub backend: AcceleratorBackend,
    pub version: String,
    pub rel_dir: String,
    pub scope: ProvisionScope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VendorProfileDef {
    pub id: String,
    pub label: String,
    pub backend: AcceleratorBackend,
    pub backend_version: String,
    pub vs_year: String,
    pub msvc_prefix: String,
    pub win_sdk_package_id: String,
    pub win_sdk_version: String,
    pub cmake_version: String,
    pub min_driver_major: Option<u32>,
    #[serde(default = "default_true")]
    pub pinned: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProvisionPlan {
    pub root: PathBuf,
    pub profile_id: String,
    pub backend: AcceleratorBackend,
    pub backend_version: String,
    pub scope: ProvisionScope,
    pub resolved_msvc_version: String,
    pub host_archives: Vec<ResolvedArchive>,
    pub backend_archives: Vec<ResolvedArchive>,
    pub total_download_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RootReadiness {
    pub root: PathBuf,
    pub profile_id: String,
    pub crt_ready: bool,
    pub missing_crt: Vec<String>,
    pub host_build_ready: bool,
    pub missing_host_build: Vec<String>,
    pub backend: BackendReadiness,
}

pub fn default_profiles() -> Vec<VendorProfileDef> {
    vec![
        VendorProfileDef {
            id: "blackwell".to_string(),
            label: "BLACKWELL".to_string(),
            backend: AcceleratorBackend::Cuda,
            backend_version: CURATED_CUDA_VERSION.to_string(),
            vs_year: "2026".to_string(),
            msvc_prefix: "14.51".to_string(),
            win_sdk_package_id: ms_msvc::DEFAULT_WINSDK_PACKAGE_ID.to_string(),
            win_sdk_version: ms_msvc::DEFAULT_WINSDK_VERSION.to_string(),
            cmake_version: oss_tools::DEFAULT_CMAKE_VERSION.to_string(),
            min_driver_major: Some(610),
            pinned: true,
            description: "Blackwell-optimized engine on curated CUDA 13.4.3 + VS 2026".to_string(),
        },
        VendorProfileDef {
            id: "vanilla".to_string(),
            label: "VANILLA".to_string(),
            backend: AcceleratorBackend::Cuda,
            backend_version: CURATED_CUDA_VERSION.to_string(),
            vs_year: "2026".to_string(),
            msvc_prefix: "14.51".to_string(),
            win_sdk_package_id: ms_msvc::DEFAULT_WINSDK_PACKAGE_ID.to_string(),
            win_sdk_version: ms_msvc::DEFAULT_WINSDK_VERSION.to_string(),
            cmake_version: oss_tools::DEFAULT_CMAKE_VERSION.to_string(),
            min_driver_major: Some(610),
            pinned: true,
            description: "Upstream llama.cpp on curated CUDA 13.4.3 + VS 2026".to_string(),
        },
        VendorProfileDef {
            id: "exp".to_string(),
            label: "EXP".to_string(),
            backend: AcceleratorBackend::Cuda,
            backend_version: "latest".to_string(),
            vs_year: "2026".to_string(),
            msvc_prefix: "latest-14.5".to_string(),
            win_sdk_package_id: ms_msvc::DEFAULT_WINSDK_PACKAGE_ID.to_string(),
            win_sdk_version: ms_msvc::DEFAULT_WINSDK_VERSION.to_string(),
            cmake_version: oss_tools::DEFAULT_CMAKE_VERSION.to_string(),
            min_driver_major: Some(610),
            pinned: false,
            description:
                "Experimental latest CUDA (>= 13.4.3) + latest VS 2026 MSVC for power-user builds"
                    .to_string(),
        },
    ]
}

pub fn find_default_profile(id: &str) -> Option<VendorProfileDef> {
    default_profiles()
        .into_iter()
        .find(|p| p.id.eq_ignore_ascii_case(id.trim()))
}

pub fn parse_semver_tuple(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.trim().split('.');
    let maj = parts.next()?.parse::<u32>().ok()?;
    let min = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let pat = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((maj, min, pat))
}

pub fn is_at_least_curated_cuda(version: &str) -> bool {
    match (
        parse_semver_tuple(version),
        parse_semver_tuple(CURATED_CUDA_VERSION),
    ) {
        (Some(v), Some(floor)) => v >= floor,
        _ => false,
    }
}

pub async fn list_exp_cuda_versions(client: &reqwest::Client) -> Result<Vec<String>, String> {
    let all = provider_for(AcceleratorBackend::Cuda)
        .list_available_versions(client)
        .await?;
    Ok(all
        .into_iter()
        .filter(|v| is_at_least_curated_cuda(v))
        .collect())
}

pub fn prune_extracted_archives_cache(root: &Path) {
    let cache_dir = root.join(".cache");
    let Ok(entries) = std::fs::read_dir(&cache_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "vs-catalog.json" || name_str == "vs-catalog.meta.json" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// CRT redistributable DLLs required under `host/crt/x64`.
pub const MSVC_CRT_DLLS: [&str; 4] = [
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "vcomp140.dll",
];

pub fn crt_ready_at(root: &Path) -> bool {
    let crt_dir = root.join("host/crt/x64");
    MSVC_CRT_DLLS.iter().all(|dll| crt_dir.join(dll).is_file())
}

pub fn winsdk_ready_at(root: &Path, win_sdk_version: &str) -> bool {
    let kits = root.join("host/kits/10");
    let inc = kits.join(format!("Include/{win_sdk_version}"));
    let um_lib = kits.join(format!("Lib/{win_sdk_version}/um/x64/kernel32.lib"));
    let ucrt_lib = kits.join(format!("Lib/{win_sdk_version}/ucrt/x64/ucrt.lib"));
    let rc = kits.join(format!("bin/{win_sdk_version}/x64/rc.exe"));
    inc.join("ucrt/corecrt.h").is_file()
        && inc.join("shared/winapifamily.h").is_file()
        && (inc.join("um/Windows.h").is_file() || inc.join("um/windows.h").is_file())
        && um_lib.is_file()
        && ucrt_lib.is_file()
        && rc.is_file()
}

pub fn cmake_ready_at(root: &Path) -> bool {
    root.join("host/cmake/bin/cmake.exe").is_file()
}

pub fn ninja_ready_at(root: &Path) -> bool {
    root.join("host/cmake/bin/ninja.exe").is_file()
}

pub fn sccache_ready_at(root: &Path) -> bool {
    root.join("sccache/sccache.exe").is_file()
}

pub fn ffmpeg_ready_at(root: &Path) -> bool {
    root.join("ffmpeg/bin/ffmpeg.exe").is_file()
}

pub fn msvc_toolset_ready_at(root: &Path, vs_year: &str, resolved_msvc_ver: &str) -> bool {
    let series: String = resolved_msvc_ver
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".");
    if series.is_empty() {
        return false;
    }
    let vs_dir = root.join(format!("host/vs/{vs_year}"));
    let Some(actual) = ms_msvc::detect_extracted_msvc_dir(&vs_dir, &series) else {
        return false;
    };
    if !actual.starts_with(&series) {
        return false;
    }
    let msvc_dir = vs_dir.join("VC/Tools/MSVC").join(actual);
    msvc_dir.join("bin/Hostx64/x64/cl.exe").is_file()
        && msvc_dir.join("bin/Hostx64/x64/ml64.exe").is_file()
        && msvc_dir.join("include/vcruntime.h").is_file()
        && msvc_dir.join("lib/x64/msvcrt.lib").is_file()
}

/// True when `version` is a 2-part `major.minor` selector (e.g. `"13.5"`) that must be
/// expanded to a concrete 3-part `major.minor.patch` before querying NVIDIA's redistrib CDN.
fn is_two_part_version(version: &str) -> bool {
    let parts: Vec<&str> = version.trim().split('.').collect();
    parts.len() == 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

pub async fn build_provision_plan(
    client: &reqwest::Client,
    root: &Path,
    profile: &VendorProfileDef,
    scope: ProvisionScope,
) -> Result<(VendorProfileDef, ProvisionPlan), String> {
    let mut resolved = profile.clone();
    let prov = provider_for(resolved.backend);
    if resolved.backend == AcceleratorBackend::Cuda {
        if resolved.backend_version.eq_ignore_ascii_case("latest") {
            let exp_versions = list_exp_cuda_versions(client).await?;
            let newest = exp_versions.into_iter().next().ok_or_else(|| {
                format!("No NVIDIA CUDA version >= {CURATED_CUDA_VERSION} found")
            })?;
            resolved.backend_version = newest;
        } else if is_two_part_version(&resolved.backend_version) {
            let prefix = format!("{}.", resolved.backend_version.trim());
            let all = prov.list_available_versions(client).await?;
            let matched = all
                .into_iter()
                .find(|v| v.starts_with(&prefix))
                .ok_or_else(|| {
                    format!(
                        "No NVIDIA CUDA {}.* release found on official redistrib CDN",
                        resolved.backend_version.trim()
                    )
                })?;
            resolved.backend_version = matched;
        }
        if !resolved.pinned && !is_at_least_curated_cuda(&resolved.backend_version) {
            return Err(format!(
                "Profile '{}' only supports CUDA >= {CURATED_CUDA_VERSION}; got '{}'.",
                resolved.id, resolved.backend_version
            ));
        }
    }

    // Check existing backend installation so:
    //  1. A RuntimeOnly request never downgrades/wipes an installed BuildSdk on disk.
    //  2. A BuildSdk delta run (e.g. adding MSVC 14.53 on an already-installed CUDA version)
    //     skips re-downloading unchanged NVIDIA archives.
    let rel_dir = prov.rel_dir_for_version(&resolved.backend_version);
    let existing_manifest = load_installed_manifest(root);
    let existing_backend = existing_manifest.as_ref().and_then(|m| {
        m.backends
            .iter()
            .find(|b| b.backend == resolved.backend && b.rel_dir == rel_dir)
    });
    let existing_backend_readiness = prov.check_readiness(root, &resolved.backend_version);
    let same_installed_version =
        existing_backend.is_some_and(|b| b.version == resolved.backend_version);
    let skip_backend_download = match scope {
        ProvisionScope::RuntimeOnly => {
            (existing_backend_readiness.build_ready && same_installed_version)
                || (existing_backend_readiness.runtime_ready && same_installed_version)
        }
        ProvisionScope::BuildSdk => {
            existing_backend_readiness.build_ready && same_installed_version
        }
    };
    // If a BuildSdk is already present in this `vX.Y` dir for a different patch version and
    // a RuntimeOnly request targets the same `vX.Y` dir, upgrade backend archives to BuildSdk
    // so the atomic swap never strips nvcc/headers/libs.
    let backend_fetch_scope = if matches!(scope, ProvisionScope::RuntimeOnly)
        && existing_backend_readiness.build_ready
    {
        ProvisionScope::BuildSdk
    } else {
        scope
    };

    let (resolved_msvc_version, host_archives, backend_archives) =
        if matches!(scope, ProvisionScope::RuntimeOnly) {
            let backend_archives = if skip_backend_download {
                Vec::new()
            } else {
                prov.resolve_archives(client, &resolved.backend_version, backend_fetch_scope)
                    .await?
            };
            (String::new(), Vec::new(), backend_archives)
        } else {
            let cache_dir = root.join(".cache");
            let ((_, catalog), backend_archives) = if skip_backend_download {
                let cat =
                    ms_msvc::fetch_vs_catalog(client, ms_msvc::VS18_STABLE_CHANNEL_URL, &cache_dir)
                        .await?;
                (cat, Vec::new())
            } else {
                tokio::try_join!(
                    ms_msvc::fetch_vs_catalog(client, ms_msvc::VS18_STABLE_CHANNEL_URL, &cache_dir),
                    prov.resolve_archives(client, &resolved.backend_version, backend_fetch_scope)
                )?
            };
            let (resolved_msvc_version, mut host_archives) = ms_msvc::resolve_msvc_packages(
                &catalog,
                &resolved.msvc_prefix,
                &resolved.vs_year,
                scope,
            )?;
            // Write the resolved series back so the manifest records a concrete prefix
            // (e.g. "14.51") instead of the "latest-14.5" selector.
            if !resolved_msvc_version.is_empty() {
                resolved.msvc_prefix = major_minor_of(&resolved_msvc_version);
            }

            let has_crt = crt_ready_at(root);
            let has_msvc = msvc_toolset_ready_at(root, &resolved.vs_year, &resolved_msvc_version);
            host_archives.retain(|arch| {
                if arch.id.contains("CRT.Redist.X64") {
                    !has_crt
                } else {
                    !has_msvc
                }
            });

            if !winsdk_ready_at(root, &resolved.win_sdk_version) {
                let sdk_archives = ms_msvc::resolve_winsdk_archives(
                    client,
                    &catalog,
                    &resolved.win_sdk_package_id,
                )
                .await?;
                host_archives.extend(sdk_archives);
            }
            if !cmake_ready_at(root) {
                host_archives.push(
                    oss_tools::resolve_cmake_archive(client, &resolved.cmake_version).await?,
                );
            }
            if !ninja_ready_at(root) {
                host_archives.push(oss_tools::resolve_ninja_archive());
            }
            if !sccache_ready_at(root) {
                host_archives.push(oss_tools::resolve_sccache_archive());
            }
            (resolved_msvc_version, host_archives, backend_archives)
        };

    let total_download_bytes = host_archives
        .iter()
        .chain(backend_archives.iter())
        .map(|a| a.total_bytes())
        .sum();

    let plan = ProvisionPlan {
        root: root.to_path_buf(),
        profile_id: resolved.id.clone(),
        backend: resolved.backend,
        backend_version: resolved.backend_version.clone(),
        scope,
        resolved_msvc_version,
        host_archives,
        backend_archives,
        total_download_bytes,
    };
    Ok((resolved, plan))
}

fn merge_manifest(
    existing: Option<VendorToolchainManifest>,
    profile: VendorProfileDef,
    plan: &ProvisionPlan,
    readiness: &RootReadiness,
) -> VendorToolchainManifest {
    let mut host = existing
        .as_ref()
        .map(|m| m.host.clone())
        .unwrap_or_else(|| InstalledHostState {
            vs_year: profile.vs_year.clone(),
            msvc_version: String::new(),
            win_sdk_version: profile.win_sdk_version.clone(),
            cmake_version: profile.cmake_version.clone(),
            crt_ready: false,
            build_ready: false,
            msvc_toolsets: BTreeMap::new(),
        });
    host.crt_ready = host.crt_ready || readiness.crt_ready;
    if matches!(plan.scope, ProvisionScope::BuildSdk) && !plan.resolved_msvc_version.is_empty() {
        host.vs_year = profile.vs_year.clone();
        host.msvc_version = plan.resolved_msvc_version.clone();
        host.win_sdk_version = profile.win_sdk_version.clone();
        host.cmake_version = profile.cmake_version.clone();
        host.build_ready = readiness.host_build_ready;
        let devcmd_bat = devcmd::devcmd_filename_for_msvc(&plan.resolved_msvc_version);
        host.msvc_toolsets.insert(
            format!("{}-{}", profile.vs_year, devcmd_bat),
            InstalledMsvc {
                vs_year: profile.vs_year.clone(),
                msvc_version: plan.resolved_msvc_version.clone(),
                devcmd_rel: format!("host/vs/{}/{}", profile.vs_year, devcmd_bat),
            },
        );
    }

    let rel_dir = provider_for(profile.backend).rel_dir_for_version(&profile.backend_version);
    let mut backends = existing
        .as_ref()
        .map(|m| m.backends.clone())
        .unwrap_or_default();
    let effective_scope = if readiness.backend.build_ready {
        ProvisionScope::BuildSdk
    } else {
        plan.scope
    };
    let new_backend = InstalledBackend {
        backend: profile.backend,
        version: profile.backend_version.clone(),
        rel_dir: rel_dir.clone(),
        scope: effective_scope,
    };
    backends.retain(|b| !(b.backend == new_backend.backend && b.rel_dir == new_backend.rel_dir));
    backends.push(new_backend);

    let mut merged_profile = profile;
    if matches!(plan.scope, ProvisionScope::RuntimeOnly)
        && merged_profile
            .msvc_prefix
            .to_ascii_lowercase()
            .starts_with("latest")
    {
        if let Some(prev_prefix) = existing.as_ref().and_then(|m| {
            m.profiles
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(&merged_profile.id))
                .map(|p| p.msvc_prefix.clone())
                .filter(|p| !p.is_empty() && !p.to_ascii_lowercase().starts_with("latest"))
        }) {
            merged_profile.msvc_prefix = prev_prefix;
        }
    }

    let mut profiles = existing
        .map(|m| m.profiles)
        .unwrap_or_default();
    profiles.retain(|p| !p.id.eq_ignore_ascii_case(&merged_profile.id));
    profiles.push(merged_profile);

    VendorToolchainManifest {
        version: VENDOR_TOOLCHAIN_MANIFEST_VERSION,
        installed_at_utc: chrono::Utc::now().to_rfc3339(),
        host,
        backends,
        profiles,
    }
}

/// Remove leftovers from a previous crashed or cancelled provision run.
///
/// Safe at the start of `execute_provision_plan`: the run holds the toolchain
/// install lock, so nothing else is writing these paths.
fn cleanup_stale_staging_dirs(root: &Path) {
    let cache_dir = root.join(".cache");
    for sub in ["winsdk-admin", "crt-redist-stage"] {
        let p = cache_dir.join(sub);
        if p.exists() {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
    if let Ok(entries) = std::fs::read_dir(cache_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(".vt-stage-") || name.ends_with(".part") {
                let path = entry.path();
                if path.is_dir() {
                    let _ = std::fs::remove_dir_all(&path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(".staging-") || name.starts_with(".vt-stage-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    let cuda_backends = root.join("backends/cuda");
    if let Ok(entries) = std::fs::read_dir(cuda_backends) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(".old-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

pub(crate) fn atomic_swap_dir(staging: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    }
    let backup = target.with_file_name(format!(
        ".old-{}",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("dir")
    ));
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let had_target = target.exists();
    if had_target {
        crate::fs_util::retry_fs_op(|| std::fs::rename(target, &backup))
            .map_err(|e| format!("Failed to stage backup {}: {e}", backup.display()))?;
    }
    if let Err(e) = crate::fs_util::retry_fs_op(|| std::fs::rename(staging, target)) {
        if had_target {
            let _ = crate::fs_util::retry_fs_op(|| std::fs::rename(&backup, target));
        }
        return Err(format!("Failed to finalize {}: {e}", target.display()));
    }
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(())
}

pub fn atomic_write_file(path: &Path, contents: &[u8]) -> Result<(), String> {
    crate::fs_util::write_atomic(path, contents)
}

pub async fn execute_provision_plan(
    client: &reqwest::Client,
    plan: &ProvisionPlan,
    profile: &VendorProfileDef,
    on_progress: Option<Arc<dyn Fn(ProvisionProgress) + Send + Sync>>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<VendorToolchainManifest, String> {
    let cache_dir = plan.root.join(".cache");
    std::fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("Failed to create {}: {e}", cache_dir.display()))?;
    cleanup_stale_staging_dirs(&plan.root);

    let all: Vec<&ResolvedArchive> = plan
        .host_archives
        .iter()
        .chain(plan.backend_archives.iter())
        .collect();
    let total_items = all.len();
    let mut completed_bytes: u64 = 0;

    let emit = |stage: &str, item_id: &str, completed: usize, dl: u64| {
        if let Some(cb) = &on_progress {
            cb(ProvisionProgress {
                stage: stage.to_string(),
                item_id: item_id.to_string(),
                completed_items: completed,
                total_items,
                bytes_downloaded: dl,
                bytes_total: plan.total_download_bytes,
            });
        }
    };

    let msi_stage_dir = cache_dir.join("msi-cabs");
    let msi_admin_out = cache_dir.join("winsdk-admin");
    let mut saw_winsdk_msi = false;
    let cancel_ref = cancel.as_deref();

    // Phase 1: Download & SHA-256 verify all archives before mutating any live SDK directories.
    for (idx, arch) in all.iter().enumerate() {
        if cancel_ref.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("Cancelled".to_string());
        }
        emit("download", &arch.id, idx, completed_bytes);

        let item_id = arch.id.clone();
        let downloads: Vec<(&str, &str, PathBuf)> = match &arch.kind {
            ArchiveKind::Zip | ArchiveKind::SevenZip | ArchiveKind::RawBinary => {
                vec![(arch.url.as_str(), arch.sha256.as_str(), cache_dir.join(&arch.filename))]
            }
            ArchiveKind::Vsix => vec![(
                arch.url.as_str(),
                arch.sha256.as_str(),
                cache_dir.join(format!("{}.vsix", arch.id)),
            )],
            ArchiveKind::MsiWithCabs { cab_archives } => {
                saw_winsdk_msi = true;
                std::fs::create_dir_all(&msi_stage_dir)
                    .map_err(|e| format!("Failed to create {}: {e}", msi_stage_dir.display()))?;
                let mut items: Vec<(&str, &str, PathBuf)> = cab_archives
                    .iter()
                    .map(|cab| {
                        (
                            cab.url.as_str(),
                            cab.sha256.as_str(),
                            msi_stage_dir.join(&cab.filename),
                        )
                    })
                    .collect();
                items.push((
                    arch.url.as_str(),
                    arch.sha256.as_str(),
                    msi_stage_dir.join(&arch.filename),
                ));
                items
            }
        };

        for (url, sha, dest) in &downloads {
            let base_bytes = completed_bytes;
            let on_bytes_cb = |b: u64| emit("download", &item_id, idx, base_bytes + b);
            completed_bytes += download_verified_cancellable(
                client,
                url,
                sha,
                dest,
                cancel_ref,
                Some(&on_bytes_cb),
            )
            .await?;
        }
    }

    // Phase 2: Extract host archives, then extract backend archives into a staging dir and swap atomically.
    for (idx, arch) in plan.host_archives.iter().enumerate() {
        if cancel_ref.is_some_and(|c| c.load(Ordering::Relaxed)) {
            cleanup_stale_staging_dirs(&plan.root);
            return Err("Cancelled".to_string());
        }
        emit("extract", &arch.id, idx, completed_bytes);
        let dest_dir = plan.root.join(&arch.extract_rel_dir);

        match &arch.kind {
            ArchiveKind::Zip | ArchiveKind::SevenZip => {
                let archive_path = cache_dir.join(&arch.filename);
                if arch.id.starts_with("sccache-") {
                    let _sccache_guard = crate::foundry_toolchain::sccache_install_lock()
                        .lock()
                        .await;
                    extract_zip_or_vsix(&archive_path, &dest_dir, arch.strip_top_dir, false)
                        .await?;
                } else {
                    extract_zip_or_vsix(&archive_path, &dest_dir, arch.strip_top_dir, false)
                        .await?;
                }
                if arch.id.starts_with("cmake-") {
                    oss_tools::prune_cmake_dir(&dest_dir);
                } else if arch.id.starts_with("ffmpeg-") {
                    oss_tools::prune_ffmpeg_dir(&dest_dir);
                }
            }
            ArchiveKind::Vsix => {
                let archive_path = cache_dir.join(format!("{}.vsix", arch.id));
                if arch.id.contains("CRT.Redist.X64") {
                    let crt_stage = cache_dir.join("crt-redist-stage");
                    if crt_stage.exists() {
                        let _ = std::fs::remove_dir_all(&crt_stage);
                    }
                    extract_zip_or_vsix(&archive_path, &crt_stage, false, true).await?;
                    ms_msvc::extract_msvc_crt_dlls(&crt_stage, &plan.root.join("host/crt/x64"))?;
                    let _ = std::fs::remove_dir_all(&crt_stage);
                } else {
                    extract_zip_or_vsix(&archive_path, &dest_dir, false, true).await?;
                }
            }
            ArchiveKind::MsiWithCabs { .. } => {
                let msi_path = msi_stage_dir.join(&arch.filename);
                extract_msi_admin(&msi_path, &msi_admin_out).await?;
            }
            ArchiveKind::RawBinary => {}
        }
    }

    if !plan.backend_archives.is_empty() {
        let prov = provider_for(plan.backend);
        let rel_dir = prov.rel_dir_for_version(&plan.backend_version);
        let target_backend_dir = plan.root.join(&rel_dir);
        let staging_root = plan.root.join(format!(
            ".staging-{}",
            target_backend_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("backend")
        ));
        let staging_backend_dir = staging_root.join(&rel_dir);
        if staging_root.exists() {
            let _ = std::fs::remove_dir_all(&staging_root);
        }
        std::fs::create_dir_all(&staging_backend_dir)
            .map_err(|e| format!("Failed to create {}: {e}", staging_backend_dir.display()))?;

        let host_count = plan.host_archives.len();
        for (b_idx, arch) in plan.backend_archives.iter().enumerate() {
            if cancel_ref.is_some_and(|c| c.load(Ordering::Relaxed)) {
                let _ = std::fs::remove_dir_all(&staging_root);
                return Err("Cancelled".to_string());
            }
            emit("extract", &arch.id, host_count + b_idx, completed_bytes);
            if matches!(arch.kind, ArchiveKind::Zip) {
                let archive_path = cache_dir.join(&arch.filename);
                if let Err(e) =
                    extract_zip_or_vsix(&archive_path, &staging_backend_dir, arch.strip_top_dir, false)
                        .await
                {
                    let _ = std::fs::remove_dir_all(&staging_root);
                    return Err(e);
                }
            }
        }

        let staged_readiness = prov.check_readiness(&staging_root, &plan.backend_version);
        let staged_ok = match plan.scope {
            ProvisionScope::RuntimeOnly => staged_readiness.runtime_ready,
            ProvisionScope::BuildSdk => {
                staged_readiness.runtime_ready && staged_readiness.build_ready
            }
        };
        if !staged_ok {
            let mut missing = staged_readiness.missing_runtime;
            if matches!(plan.scope, ProvisionScope::BuildSdk) {
                missing.extend(staged_readiness.missing_build);
            }
            let _ = std::fs::remove_dir_all(&staging_root);
            return Err(format!(
                "Extracted backend is incomplete (missing: {})",
                missing.join(", ")
            ));
        }

        if cancel_ref.is_some_and(|c| c.load(Ordering::Relaxed)) {
            let _ = std::fs::remove_dir_all(&staging_root);
            return Err("Cancelled".to_string());
        }

        let swap_res = atomic_swap_dir(&staging_backend_dir, &target_backend_dir);
        let _ = std::fs::remove_dir_all(&staging_root);
        swap_res?;
    }

    if cancel_ref.is_some_and(|c| c.load(Ordering::Relaxed)) {
        cleanup_stale_staging_dirs(&plan.root);
        return Err("Cancelled".to_string());
    }

    if saw_winsdk_msi {
        ms_msvc::prune_winsdk_stage(
            &msi_admin_out,
            &plan.root.join("host/kits/10"),
            &profile.win_sdk_version,
        )?;
        let _ = std::fs::remove_dir_all(&msi_admin_out);
        let _ = std::fs::remove_dir_all(&msi_stage_dir);
    }

    let mut actual_msvc_version = plan.resolved_msvc_version.clone();
    if matches!(plan.scope, ProvisionScope::BuildSdk) {
        let vs_dir = plan.root.join(format!("host/vs/{}", profile.vs_year));
        if let Some(detected) =
            ms_msvc::detect_extracted_msvc_dir(&vs_dir, &plan.resolved_msvc_version)
        {
            actual_msvc_version = detected;
        }
        ms_msvc::prune_msvc_dir(&vs_dir, &actual_msvc_version);
        devcmd::write_portable_devcmd_for_series(
            &vs_dir,
            &profile.vs_year,
            &actual_msvc_version,
            &profile.win_sdk_version,
        )?;
    }

    if cancel_ref.is_some_and(|c| c.load(Ordering::Relaxed)) {
        cleanup_stale_staging_dirs(&plan.root);
        return Err("Cancelled".to_string());
    }

    let mut effective_plan = plan.clone();
    effective_plan.resolved_msvc_version = actual_msvc_version;
    let readiness = check_root_readiness(&plan.root, profile);
    let incomplete = match plan.scope {
        ProvisionScope::RuntimeOnly => !readiness.backend.runtime_ready,
        ProvisionScope::BuildSdk => {
            !readiness.crt_ready
                || !readiness.host_build_ready
                || !readiness.backend.runtime_ready
                || !readiness.backend.build_ready
        }
    };
    if incomplete {
        let mut missing = Vec::new();
        missing.extend(readiness.backend.missing_runtime.clone());
        if matches!(plan.scope, ProvisionScope::BuildSdk) {
            missing.extend(readiness.missing_crt.clone());
            missing.extend(readiness.missing_host_build.clone());
            missing.extend(readiness.backend.missing_build.clone());
        }
        return Err(format!(
            "SDK verification failed after extraction (missing: {})",
            missing.join(", ")
        ));
    }

    let manifest_path = plan.root.join("manifest.json");
    let existing = load_installed_manifest(&plan.root);
    let manifest = merge_manifest(existing, profile.clone(), &effective_plan, &readiness);

    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("Failed to serialize manifest.json: {e}"))?;
    atomic_write_file(&manifest_path, json.as_bytes())?;

    emit("done", "manifest.json", total_items, completed_bytes);
    Ok(manifest)
}

pub fn check_root_readiness(root: &Path, profile: &VendorProfileDef) -> RootReadiness {
    let crt_dir = root.join("host/crt/x64");
    let mut missing_crt = Vec::new();
    for dll in MSVC_CRT_DLLS {
        if !crt_dir.join(dll).is_file() {
            missing_crt.push(format!("host/crt/x64/{dll}"));
        }
    }

    let mut missing_host_build = Vec::new();
    let vs_dir = root.join(format!("host/vs/{}", profile.vs_year));
    let series_bat = devcmd::devcmd_filename_for_msvc(&profile.msvc_prefix);
    if !vs_dir.join(&series_bat).is_file() && !vs_dir.join("devcmd.bat").is_file() {
        missing_host_build.push(format!("host/vs/{}/{}", profile.vs_year, series_bat));
    }
    for name in ["vcvars64.bat", "vcvarsall.bat"] {
        if !vs_dir.join("VC/Auxiliary/Build").join(name).is_file() {
            missing_host_build.push(format!(
                "host/vs/{}/VC/Auxiliary/Build/{name}",
                profile.vs_year
            ));
        }
    }
    if !cmake_ready_at(root) {
        missing_host_build.push("host/cmake/bin/cmake.exe".to_string());
    }
    if !ninja_ready_at(root) {
        missing_host_build.push("host/cmake/bin/ninja.exe".to_string());
    }
    let kits = root.join("host/kits/10");
    let sdk_inc = kits.join(format!("Include/{}", profile.win_sdk_version));
    if !sdk_inc.join("ucrt/corecrt.h").is_file() {
        missing_host_build.push("host/kits/10/Include/.../ucrt/corecrt.h".to_string());
    }
    if !sdk_inc.join("shared/winapifamily.h").is_file() {
        missing_host_build.push("host/kits/10/Include/.../shared/winapifamily.h".to_string());
    }
    if !sdk_inc.join("um/Windows.h").is_file() && !sdk_inc.join("um/windows.h").is_file() {
        missing_host_build.push("host/kits/10/Include/.../um/Windows.h".to_string());
    }
    if !kits
        .join(format!("Lib/{}/um/x64/kernel32.lib", profile.win_sdk_version))
        .is_file()
    {
        missing_host_build.push("host/kits/10/Lib/.../um/x64/kernel32.lib".to_string());
    }
    if !kits
        .join(format!("Lib/{}/ucrt/x64/ucrt.lib", profile.win_sdk_version))
        .is_file()
    {
        missing_host_build.push("host/kits/10/Lib/.../ucrt/x64/ucrt.lib".to_string());
    }
    if !kits
        .join(format!("bin/{}/x64/rc.exe", profile.win_sdk_version))
        .is_file()
    {
        missing_host_build.push("host/kits/10/bin/.../x64/rc.exe".to_string());
    }

    let crt_ready = missing_crt.is_empty();
    let host_build_ready = crt_ready && missing_host_build.is_empty();
    let backend = provider_for(profile.backend).check_readiness(root, &profile.backend_version);
    RootReadiness {
        root: root.to_path_buf(),
        profile_id: profile.id.clone(),
        crt_ready,
        missing_crt,
        host_build_ready,
        missing_host_build,
        backend,
    }
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].clone())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn print_plan_table(plan: &ProvisionPlan) {
    println!(
        "Vendor-Direct Provision Plan: profile={} backend={} ({}) scope={} msvc={}",
        plan.profile_id,
        plan.backend.as_str(),
        plan.backend_version,
        plan.scope.as_str(),
        plan.resolved_msvc_version
    );
    println!("Root: {}", plan.root.display());
    println!(
        "{:<48} {:<10} {:>9}  {}",
        "COMPONENT", "VENDOR", "SIZE(MB)", "KIND"
    );
    println!("{}", "-".repeat(82));
    for a in plan.host_archives.iter().chain(plan.backend_archives.iter()) {
        let mb = a.total_bytes() as f64 / (1024.0 * 1024.0);
        let kind_str = match &a.kind {
            ArchiveKind::Zip => "zip".to_string(),
            ArchiveKind::Vsix => "vsix".to_string(),
            ArchiveKind::MsiWithCabs { cab_archives } => {
                format!("msi+{}cab", cab_archives.len())
            }
            ArchiveKind::SevenZip => "7z".to_string(),
            ArchiveKind::RawBinary => "raw".to_string(),
        };
        println!("{:<48} {:<10} {:>9.2}  {}", a.id, a.vendor, mb, kind_str);
    }
    let total_mb = plan.total_download_bytes as f64 / (1024.0 * 1024.0);
    println!("{}", "-".repeat(82));
    println!(
        "Total archives: {} host + {} backend | Total download: {:.2} MB ({} bytes)",
        plan.host_archives.len(),
        plan.backend_archives.len(),
        total_mb,
        plan.total_download_bytes
    );
}

/// Pre-Tauri CLI entrypoint: `--vendor-toolchain <plan|install|check|versions> ...`
pub async fn run_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("--vendor-toolchain") {
        return None;
    }

    let sub = args.get(2).map(String::as_str).unwrap_or("help");
    let as_json = has_flag(&args, "--json");
    let client = match build_http_client() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return Some(1);
        }
    };

    match sub {
        "versions" => {
            let exp_only = has_flag(&args, "--exp");
            let backend_str = flag_value(&args, "--backend").unwrap_or_else(|| "cuda".into());
            let Some(backend) = AcceleratorBackend::from_str_loose(&backend_str) else {
                eprintln!("Unknown backend '{backend_str}'");
                return Some(2);
            };
            let cuda_versions = if exp_only && backend == AcceleratorBackend::Cuda {
                match list_exp_cuda_versions(&client).await {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("Error listing EXP CUDA versions: {e}");
                        return Some(1);
                    }
                }
            } else {
                match provider_for(backend).list_available_versions(&client).await {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("Error listing {} versions: {e}", backend.as_str());
                        return Some(1);
                    }
                }
            };
            let msvc_versions = if has_flag(&args, "--msvc") {
                let cache_dir = default_sdk_dir().join(".cache");
                match ms_msvc::fetch_vs_catalog(
                    &client,
                    ms_msvc::VS18_STABLE_CHANNEL_URL,
                    &cache_dir,
                )
                .await
                {
                    Ok((_, cat)) => {
                        let all = ms_msvc::list_available_msvc_series(&cat);
                        if exp_only {
                            all.into_iter()
                                .filter(|(s, _)| s.starts_with("14.5"))
                                .collect()
                        } else {
                            all
                        }
                    }
                    Err(e) => {
                        eprintln!("Error listing MSVC versions: {e}");
                        return Some(1);
                    }
                }
            } else {
                Vec::new()
            };

            if as_json {
                let out = serde_json::json!({
                    "backend": backend.as_str(),
                    "exp_only": exp_only,
                    "versions": cuda_versions,
                    "msvc": msvc_versions,
                });
                println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            } else {
                let label = if exp_only { "EXP (>= 13.4) " } else { "" };
                println!(
                    "Available {}{} versions ({}):",
                    label,
                    backend.display_name(),
                    cuda_versions.len()
                );
                for v in cuda_versions.iter().take(15) {
                    println!("  {v}");
                }
                if !msvc_versions.is_empty() {
                    println!("Available {}MSVC x64 series (VS 18 channel):", label);
                    for (series, full) in &msvc_versions {
                        println!("  {series} -> {full}");
                    }
                }
            }
            Some(0)
        }
        "plan" | "install" => {
            let Some(root_str) = flag_value(&args, "--root") else {
                eprintln!("Missing --root <dir>");
                return Some(2);
            };
            let root = PathBuf::from(root_str);

            let profile_id = flag_value(&args, "--profile").unwrap_or_else(|| "blackwell".into());
            let Some(mut profile) = find_default_profile(&profile_id) else {
                eprintln!("Unknown profile '{profile_id}' (expected blackwell | vanilla | exp)");
                return Some(2);
            };
            if let Some(cuda) = flag_value(&args, "--cuda") {
                profile.backend_version = cuda;
            }
            if let Some(msvc) = flag_value(&args, "--msvc") {
                profile.msvc_prefix = msvc;
            }

            let scope_str = flag_value(&args, "--scope").unwrap_or_else(|| "build".into());
            let Some(scope) = ProvisionScope::from_str_loose(&scope_str) else {
                eprintln!("Unknown scope '{scope_str}' (expected runtime | build)");
                return Some(2);
            };

            let (resolved_profile, plan) =
                match build_provision_plan(&client, &root, &profile, scope).await {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("Plan failed: {e}");
                        return Some(1);
                    }
                };

            if sub == "plan" {
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&plan).unwrap_or_default());
                } else {
                    print_plan_table(&plan);
                }
                return Some(0);
            }

            let cb: Arc<dyn Fn(ProvisionProgress) + Send + Sync> = Arc::new(|p| {
                eprintln!(
                    "[{}/{}] {} {} ({:.1} MB)",
                    p.completed_items,
                    p.total_items,
                    p.stage,
                    p.item_id,
                    p.bytes_downloaded as f64 / (1024.0 * 1024.0)
                );
            });
            match execute_provision_plan(&client, &plan, &resolved_profile, Some(cb), None).await {
                Ok(manifest) => {
                    if as_json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&manifest).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "Installed vendor SDK v{} at {}",
                            manifest.version,
                            root.display()
                        );
                    }
                    Some(0)
                }
                Err(e) => {
                    eprintln!("Install failed: {e}");
                    Some(1)
                }
            }
        }
        "check" => {
            let Some(root_str) = flag_value(&args, "--root") else {
                eprintln!("Missing --root <dir>");
                return Some(2);
            };
            let profile_id = flag_value(&args, "--profile").unwrap_or_else(|| "blackwell".into());
            let Some(mut profile) = find_default_profile(&profile_id) else {
                eprintln!("Unknown profile '{profile_id}'");
                return Some(2);
            };
            if let Some(cuda) = flag_value(&args, "--cuda") {
                profile.backend_version = cuda;
            }
            let readiness = check_root_readiness(Path::new(&root_str), &profile);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&readiness).unwrap_or_default()
                );
            } else {
                println!(
                    "Readiness ({}): crt_ready={} host_build_ready={} backend_rt={} backend_build={}",
                    readiness.profile_id,
                    readiness.crt_ready,
                    readiness.host_build_ready,
                    readiness.backend.runtime_ready,
                    readiness.backend.build_ready
                );
            }
            Some(0)
        }
        _ => {
            eprintln!("Usage: blackwell-ops --vendor-toolchain <plan|install|check|versions> [options]");
            Some(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_and_exp_floor_enforced() {
        assert_eq!(parse_semver_tuple("13.4.3"), Some((13, 4, 3)));
        assert!(is_at_least_curated_cuda("13.4.3"));
        assert!(is_at_least_curated_cuda("13.5.1"));
        assert!(!is_at_least_curated_cuda("13.4.2"));
        assert!(!is_at_least_curated_cuda("12.9.2"));
    }

    #[test]
    fn default_profiles_include_curated_blackwell_vanilla_and_exp() {
        let profiles = default_profiles();
        assert_eq!(profiles.len(), 3);
        let bw = find_default_profile("blackwell").unwrap();
        let vanilla = find_default_profile("vanilla").unwrap();
        let exp = find_default_profile("exp").unwrap();
        assert!(bw.pinned);
        assert!(vanilla.pinned);
        assert_eq!(bw.backend_version, vanilla.backend_version);
        assert_eq!(bw.vs_year, "2026");
        assert_eq!(vanilla.vs_year, "2026");
        assert!(!exp.pinned);
        assert_eq!(exp.backend_version, "latest");
        assert_eq!(exp.msvc_prefix, "latest-14.5");
    }

    #[test]
    fn manifest_v5_merge_coexists_profiles_and_toolsets() {
        let bw = find_default_profile("blackwell").unwrap();
        let exp = VendorProfileDef {
            backend_version: "13.5.1".into(),
            msvc_prefix: "14.53".into(),
            ..find_default_profile("exp").unwrap()
        };
        let plan_bw = ProvisionPlan {
            root: PathBuf::from("sdk"),
            profile_id: "blackwell".into(),
            backend: AcceleratorBackend::Cuda,
            backend_version: "13.4.3".into(),
            scope: ProvisionScope::BuildSdk,
            resolved_msvc_version: "14.51.36263".into(),
            host_archives: vec![],
            backend_archives: vec![],
            total_download_bytes: 0,
        };
        let dummy_ready = RootReadiness {
            root: PathBuf::from("sdk"),
            profile_id: "blackwell".into(),
            crt_ready: true,
            missing_crt: vec![],
            host_build_ready: true,
            missing_host_build: vec![],
            backend: BackendReadiness {
                backend: AcceleratorBackend::Cuda,
                version: "13.4.3".into(),
                runtime_ready: true,
                build_ready: true,
                missing_runtime: vec![],
                missing_build: vec![],
            },
        };
        let m1 = merge_manifest(None, bw, &plan_bw, &dummy_ready);
        let plan_exp = ProvisionPlan {
            profile_id: "exp".into(),
            backend_version: "13.5.1".into(),
            resolved_msvc_version: "14.53.36930".into(),
            ..plan_bw
        };
        let m2 = merge_manifest(Some(m1), exp, &plan_exp, &dummy_ready);
        assert_eq!(m2.version, 5);
        assert_eq!(m2.backends.len(), 2);
        assert_eq!(m2.profiles.len(), 2);
        assert_eq!(m2.host.msvc_toolsets.len(), 2);

        let s = serde_json::to_string(&m2).unwrap();
        let back: VendorToolchainManifest = serde_json::from_str(&s).unwrap();
        assert_eq!(back.host.msvc_toolsets.len(), 2);
    }

    #[test]
    fn resolve_pack_request_maps_runtime_build_and_exp_overrides() {
        let (p, scope, _) = resolve_pack_request("runtime-13.4", None, None).unwrap();
        assert_eq!(p.id, "blackwell");
        assert_eq!(scope, ProvisionScope::RuntimeOnly);

        let (p_v, scope_v, _) = resolve_pack_request("build-vanilla", None, None).unwrap();
        assert_eq!(p_v.id, "blackwell");
        assert_eq!(scope_v, ProvisionScope::BuildSdk);

        let (p_exp, scope_e, _) =
            resolve_pack_request("build-exp", Some("13.5.1"), Some("14.53")).unwrap();
        assert_eq!(p_exp.id, "exp");
        assert_eq!(p_exp.backend_version, "13.5.1");
        assert_eq!(p_exp.msvc_prefix, "14.53");
        assert_eq!(scope_e, ProvisionScope::BuildSdk);

        assert!(resolve_pack_request("build-exp", Some("12.9.2"), None).is_err());
        assert!(resolve_pack_request("runtime-12.9", None, None).is_err());
    }

    #[test]
    fn canonical_pack_key_normalizes_aliases() {
        let (p_b, s_b, _) = resolve_pack_request("build", None, None).unwrap();
        let (p_bw, s_bw, _) = resolve_pack_request("build-blackwell", None, None).unwrap();
        let (p_v, s_v, _) = resolve_pack_request("build-vanilla", None, None).unwrap();
        assert_eq!(canonical_pack_key(&p_b, s_b), "build-blackwell");
        assert_eq!(canonical_pack_key(&p_bw, s_bw), "build-blackwell");
        assert_eq!(canonical_pack_key(&p_v, s_v), "build-blackwell");

        let (p_rb, s_rb, _) = resolve_pack_request("runtime-blackwell", None, None).unwrap();
        let (p_rv, s_rv, _) = resolve_pack_request("runtime-vanilla", None, None).unwrap();
        let (p_r134, s_r134, _) = resolve_pack_request("runtime-13.4", None, None).unwrap();
        assert_eq!(canonical_pack_key(&p_rb, s_rb), "runtime-13.4");
        assert_eq!(canonical_pack_key(&p_rv, s_rv), "runtime-13.4");
        assert_eq!(canonical_pack_key(&p_r134, s_r134), "runtime-13.4");
    }

    #[test]
    fn atomic_write_file_and_crt_ready_at_work() {
        let dir = std::env::temp_dir().join(format!("vt-mod-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!crt_ready_at(&dir));

        let crt = dir.join("host/crt/x64");
        std::fs::create_dir_all(&crt).unwrap();
        for dll in [
            "vcruntime140.dll",
            "vcruntime140_1.dll",
            "msvcp140.dll",
            "vcomp140.dll",
        ] {
            std::fs::write(crt.join(dll), b"x").unwrap();
        }
        assert!(crt_ready_at(&dir));

        let target = dir.join("manifest.json");
        atomic_write_file(&target, br#"{"v":5}"#).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), r#"{"v":5}"#);
        assert!(!dir.join("manifest.json.tmp").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_only_merge_preserves_existing_build_host_state() {
        let bw = find_default_profile("blackwell").unwrap();
        let exp = VendorProfileDef {
            backend_version: "13.5.1".into(),
            ..find_default_profile("exp").unwrap()
        };
        let dummy_ready = |p: &VendorProfileDef, host_build_ready: bool| RootReadiness {
            root: PathBuf::from("."),
            profile_id: p.id.clone(),
            crt_ready: true,
            missing_crt: Vec::new(),
            host_build_ready,
            missing_host_build: Vec::new(),
            backend: BackendReadiness {
                backend: p.backend,
                version: p.backend_version.clone(),
                runtime_ready: true,
                build_ready: host_build_ready,
                missing_runtime: Vec::new(),
                missing_build: Vec::new(),
            },
        };

        let bw_plan = ProvisionPlan {
            root: PathBuf::from("."),
            profile_id: bw.id.clone(),
            backend: bw.backend,
            backend_version: bw.backend_version.clone(),
            scope: ProvisionScope::BuildSdk,
            resolved_msvc_version: "14.51.36231".to_string(),
            host_archives: Vec::new(),
            backend_archives: Vec::new(),
            total_download_bytes: 0,
        };
        let m1 = merge_manifest(None, bw.clone(), &bw_plan, &dummy_ready(&bw, true));
        assert_eq!(m1.host.vs_year, "2026");
        assert_eq!(m1.host.msvc_version, "14.51.36231");
        assert!(m1.host.build_ready);

        let exp_rt_plan = ProvisionPlan {
            root: PathBuf::from("."),
            profile_id: exp.id.clone(),
            backend: exp.backend,
            backend_version: exp.backend_version.clone(),
            scope: ProvisionScope::RuntimeOnly,
            resolved_msvc_version: String::new(),
            host_archives: Vec::new(),
            backend_archives: Vec::new(),
            total_download_bytes: 0,
        };
        let m2 = merge_manifest(Some(m1), exp.clone(), &exp_rt_plan, &dummy_ready(&exp, false));
        assert_eq!(m2.host.vs_year, "2026");
        assert_eq!(m2.host.msvc_version, "14.51.36231");
        assert!(m2.host.build_ready);
        assert!(m2.host.crt_ready);
    }

    #[test]
    fn host_delta_helpers_detect_installed_components() {
        let dir = std::env::temp_dir().join(format!("vt-delta-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!winsdk_ready_at(&dir, "10.0.26100.0"));
        assert!(!cmake_ready_at(&dir));
        assert!(!ninja_ready_at(&dir));
        assert!(!sccache_ready_at(&dir));
        assert!(!ffmpeg_ready_at(&dir));
        assert!(!msvc_toolset_ready_at(&dir, "2026", "14.51.36231"));

        let kits = dir.join("host/kits/10");
        std::fs::create_dir_all(kits.join("Include/10.0.26100.0/ucrt")).unwrap();
        std::fs::create_dir_all(kits.join("Include/10.0.26100.0/shared")).unwrap();
        std::fs::create_dir_all(kits.join("Include/10.0.26100.0/um")).unwrap();
        std::fs::create_dir_all(kits.join("Lib/10.0.26100.0/um/x64")).unwrap();
        std::fs::create_dir_all(kits.join("Lib/10.0.26100.0/ucrt/x64")).unwrap();
        std::fs::create_dir_all(kits.join("bin/10.0.26100.0/x64")).unwrap();
        std::fs::write(kits.join("Include/10.0.26100.0/ucrt/corecrt.h"), b"x").unwrap();
        std::fs::write(kits.join("Include/10.0.26100.0/shared/winapifamily.h"), b"x").unwrap();
        std::fs::write(kits.join("Include/10.0.26100.0/um/Windows.h"), b"x").unwrap();
        std::fs::write(kits.join("Lib/10.0.26100.0/um/x64/kernel32.lib"), b"x").unwrap();
        std::fs::write(kits.join("Lib/10.0.26100.0/ucrt/x64/ucrt.lib"), b"x").unwrap();
        std::fs::write(kits.join("bin/10.0.26100.0/x64/rc.exe"), b"x").unwrap();
        assert!(winsdk_ready_at(&dir, "10.0.26100.0"));

        std::fs::create_dir_all(dir.join("host/cmake/bin")).unwrap();
        std::fs::write(dir.join("host/cmake/bin/cmake.exe"), b"x").unwrap();
        std::fs::write(dir.join("host/cmake/bin/ninja.exe"), b"x").unwrap();
        assert!(cmake_ready_at(&dir));
        assert!(ninja_ready_at(&dir));

        std::fs::create_dir_all(dir.join("sccache")).unwrap();
        std::fs::write(dir.join("sccache/sccache.exe"), b"x").unwrap();
        assert!(sccache_ready_at(&dir));

        std::fs::create_dir_all(dir.join("ffmpeg/bin")).unwrap();
        std::fs::write(dir.join("ffmpeg/bin/ffmpeg.exe"), b"x").unwrap();
        assert!(ffmpeg_ready_at(&dir));

        let msvc_dir = dir.join("host/vs/2026/VC/Tools/MSVC/14.51.36231");
        std::fs::create_dir_all(msvc_dir.join("bin/Hostx64/x64")).unwrap();
        std::fs::create_dir_all(msvc_dir.join("include")).unwrap();
        std::fs::create_dir_all(msvc_dir.join("lib/x64")).unwrap();
        std::fs::write(msvc_dir.join("bin/Hostx64/x64/cl.exe"), b"x").unwrap();
        std::fs::write(msvc_dir.join("bin/Hostx64/x64/ml64.exe"), b"x").unwrap();
        std::fs::write(msvc_dir.join("include/vcruntime.h"), b"x").unwrap();
        std::fs::write(msvc_dir.join("lib/x64/msvcrt.lib"), b"x").unwrap();
        assert!(msvc_toolset_ready_at(&dir, "2026", "14.51.99999"));
        assert!(!msvc_toolset_ready_at(&dir, "2026", "14.53.36930"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_extracted_archives_cache_keeps_vs_catalog_and_removes_archives() {
        let dir = std::env::temp_dir().join(format!("vt-prune-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.join(".cache");
        std::fs::create_dir_all(cache.join("msi-cabs")).unwrap();
        std::fs::write(cache.join("vs-catalog.json"), b"{}").unwrap();
        std::fs::write(cache.join("vs-catalog.meta.json"), b"{}").unwrap();
        std::fs::write(cache.join("cuda_cudart.zip"), b"zip").unwrap();
        std::fs::write(cache.join("msvc.vsix"), b"vsix").unwrap();
        std::fs::write(cache.join("partial.part"), b"part").unwrap();
        std::fs::write(cache.join("msi-cabs/sdk.msi"), b"msi").unwrap();

        prune_extracted_archives_cache(&dir);

        assert!(cache.join("vs-catalog.json").is_file());
        assert!(cache.join("vs-catalog.meta.json").is_file());
        assert!(!cache.join("cuda_cudart.zip").exists());
        assert!(!cache.join("msvc.vsix").exists());
        assert!(!cache.join("partial.part").exists());
        assert!(!cache.join("msi-cabs").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_only_merge_preserves_concrete_exp_msvc_prefix_and_truthful_scope() {
        let exp_build = VendorProfileDef {
            backend_version: "13.5.1".into(),
            msvc_prefix: "14.53".into(),
            ..find_default_profile("exp").unwrap()
        };
        let plan_build = ProvisionPlan {
            root: PathBuf::from("sdk"),
            profile_id: "exp".into(),
            backend: AcceleratorBackend::Cuda,
            backend_version: "13.5.1".into(),
            scope: ProvisionScope::BuildSdk,
            resolved_msvc_version: "14.53.36930".into(),
            host_archives: vec![],
            backend_archives: vec![],
            total_download_bytes: 0,
        };
        let ready_build = RootReadiness {
            root: PathBuf::from("sdk"),
            profile_id: "exp".into(),
            crt_ready: true,
            missing_crt: vec![],
            host_build_ready: true,
            missing_host_build: vec![],
            backend: BackendReadiness {
                backend: AcceleratorBackend::Cuda,
                version: "13.5.1".into(),
                runtime_ready: true,
                build_ready: true,
                missing_runtime: vec![],
                missing_build: vec![],
            },
        };
        let m1 = merge_manifest(None, exp_build, &plan_build, &ready_build);

        // RuntimeOnly pass for exp (which starts with default msvc_prefix = "latest-14.5")
        // must preserve the already-resolved "14.53" prefix and keep BuildSdk when disk is build_ready.
        let exp_rt = VendorProfileDef {
            backend_version: "13.5.1".into(),
            ..find_default_profile("exp").unwrap()
        };
        let plan_rt = ProvisionPlan {
            scope: ProvisionScope::RuntimeOnly,
            resolved_msvc_version: String::new(),
            ..plan_build
        };
        let m2 = merge_manifest(Some(m1), exp_rt, &plan_rt, &ready_build);
        let p = m2.profiles.iter().find(|p| p.id == "exp").unwrap();
        assert_eq!(p.msvc_prefix, "14.53");
        let b = m2.backends.iter().find(|b| b.rel_dir == "backends/cuda/v13.5").unwrap();
        assert_eq!(b.scope, ProvisionScope::BuildSdk);
    }

    #[test]
    fn two_part_version_detector_distinguishes_major_minor_from_patch() {
        assert!(is_two_part_version("13.5"));
        assert!(is_two_part_version("12.9"));
        assert!(!is_two_part_version("13.5.1"));
        assert!(!is_two_part_version("latest"));
        assert!(!is_two_part_version("13."));
    }
}
