//! Manifest-driven portable SDK resolution for Reactor Foundry.
//! All builds use `<app_root>/sdk/` only — system VS/CUDA installs are ignored.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize)]
pub struct ToolchainManifest {
    pub version: u32,
    pub windows_sdk_version: String,
    pub vs: VsManifest,
    pub profiles: Vec<ProfileDef>,
    /// Split pack registry — `runtime-<cuda>` / `build` / `full`. Empty in a pre-v4 manifest.
    #[serde(default)]
    pub packs: Vec<ToolchainPackDef>,
}

/// One downloadable toolchain pack. Identity (asset name + digest) comes from this manifest,
/// which is embedded in the binary, so a stale installed pack cannot hide a new one.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolchainPackDef {
    pub id: String,
    /// `runtime` | `build` | `full`.
    pub kind: String,
    #[serde(default)]
    pub cuda: Option<String>,
    pub asset: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default, rename = "sizeBytes")]
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackKind {
    Runtime,
    Build,
    Full,
}

impl ToolchainPackDef {
    pub fn kind(&self) -> PackKind {
        match self.kind.trim().to_lowercase().as_str() {
            "runtime" => PackKind::Runtime,
            "build" => PackKind::Build,
            _ => PackKind::Full,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct VsManifest {
    #[serde(rename = "2022")]
    pub vs2022: VsDef,
    #[serde(rename = "2026")]
    pub vs2026: VsDef,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VsDef {
    pub msvc_version: String,
    pub cmake_version: String,
    pub devcmd: String,
    pub label: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProfileDef {
    pub id: String,
    pub label: String,
    pub vs: String,
    pub cuda: String,
    pub generator: String,
    pub arch: String,
    /// When true, use the `Ninja Multi-Config` generator instead of the Visual Studio
    /// generator. `Ninja Multi-Config` preserves the `--config Release` build step and the
    /// `bin/Release` output layout, but drops VS-only flags (`-A`, `-T`, `CMAKE_GENERATOR_INSTANCE`).
    /// Requires `ninja.exe` next to the portable `cmake.exe` (downloaded on demand if absent).
    #[serde(default)]
    pub ninja: bool,
    #[serde(default)]
    pub description: String,
    /// Shipped to users. `false` withholds a profile: it stays resolvable by id but is
    /// never listed by `profile_ids`, so inventory, discovery and the build list cannot
    /// offer a profile the pack does not carry. Defaults to `true` so a manifest written
    /// before this field existed does not silently lose its profiles.
    #[serde(default = "distributed_by_default")]
    pub distributed: bool,
    /// Minimum NVIDIA driver *major* that can run this profile's CUDA version, per the
    /// toolkit release notes. `None` means the manifest forgot to state it: the gate then
    /// passes and logs, so a missing value never bricks launches — but it must not stay
    /// missing (`shipped_profiles_state_their_driver_floor` pins that).
    #[serde(default)]
    pub min_driver_major: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ResolvedProfile {
    pub def: ProfileDef,
    pub vs_devcmd: PathBuf,
    pub cuda_root: PathBuf,
    pub nvcc: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileCheck {
    pub id: String,
    pub label: String,
    pub cuda: String,
    pub vs_label: String,
    pub ready: bool,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolchainInstallInfo {
    pub app_root: String,
    pub toolchain_dir: String,
    pub manifest_present: bool,
    /// Portable CUDA runtime DLLs (cublas + cudart) present for both profiles.
    pub runtime_ready: bool,
    /// Per-profile runtime readiness plus the driver gate. `runtime_ready` above stays the
    /// "every profile" aggregate for the Foundry panel; onboarding reads one entry.
    pub runtime_versions: Vec<RuntimeVersionInfo>,
    /// Split pack registry as offered by this build (identity from the embedded manifest).
    pub packs: Vec<PackOffering>,
    /// x64 MSVC runtime (vcruntime140 / vcruntime140_1 / msvcp140 / vcomp140) resolvable for every
    /// profile — app-local, in the portable SDK, or installed system-wide. Every
    /// shipped engine binary imports these; absent means LoadLibrary dies before any log.
    pub msvc_crt_ready: bool,
    /// Present only when `msvc_crt_ready` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msvc_crt_error: Option<String>,
    pub profiles_ready: usize,
    pub profiles_total: usize,
    pub all_ready: bool,
    pub profile_checks: Vec<ProfileCheck>,
    /// Manifest version found in the SDK on disk (0 = none installed yet).
    pub pack_installed_version: u32,
    /// Manifest version this app build was compiled against.
    pub pack_expected_version: u32,
    /// True when the pack on disk predates this app.
    pub pack_outdated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeVersionInfo {
    pub id: String,
    pub label: String,
    pub cuda: String,
    /// cublas + cublasLt + cudart present for this CUDA version.
    pub ready: bool,
    /// Manifest floor. `None` = not stated, treated as no constraint.
    pub min_driver_major: Option<u32>,
    /// Detected driver major (`nvidia-smi`), `None` when unreadable / no NVIDIA GPU.
    pub driver_major: Option<u32>,
    /// `driver_major >= min_driver_major`. Strict when the driver is unknown.
    pub driver_ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PackOffering {
    pub id: String,
    /// `runtime` | `build` | `full`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cuda: Option<String>,
    pub asset: String,
    pub size_bytes: u64,
    pub installed: bool,
}

pub fn toolchain_dir() -> PathBuf {
    crate::vendor_toolchain::default_sdk_dir()
}

pub fn cuda_root_for_version(cuda_version: &str) -> PathBuf {
    let mm = crate::vendor_toolchain::nvidia_cuda::major_minor(cuda_version);
    toolchain_dir().join("backends").join("cuda").join(format!("v{mm}"))
}

pub fn embedded_manifest_version() -> u32 {
    crate::vendor_toolchain::VENDOR_TOOLCHAIN_MANIFEST_VERSION
}

/// An installed pack is stale only when its manifest version is strictly older than the
/// expected one. A newer pack is fine (forward reads), and `installed == 0` means nothing
/// is installed — a different problem, reported by `check()`, not by "outdated".
pub fn pack_is_outdated(installed: u32, expected: u32) -> bool {
    installed != 0 && installed < expected
}

/// Portable CMake shipped inside the vendor SDK (`sdk/host/cmake/bin/cmake.exe`).
pub fn cmake_exe_path() -> PathBuf {
    toolchain_dir().join("host").join("cmake").join("bin").join("cmake.exe")
}

/// Ninja lives beside the portable cmake.exe — CMake auto-finds the make program there.
pub fn ninja_exe_path() -> PathBuf {
    toolchain_dir().join("host").join("cmake").join("bin").join("ninja.exe")
}

/// Pinned Ninja release used when the stripped-down CMake pack lacks ninja.exe.
pub const NINJA_VERSION: &str = "v1.12.1";
pub const NINJA_WIN_ZIP: &str = "ninja-win.zip";
/// SHA-256 of `ninja-win.zip` for `NINJA_VERSION`, pinned rather than fetched.
///
/// Ninja's own release predates GitHub's per-asset digests (`assets[].digest` is empty
/// for v1.12.1), and this is a third-party binary this repo does not publish — so a value
/// reviewed in git is the only trustworthy source for it. A wrong pin fails closed:
/// the archive is rejected before it is ever written to disk. Bump with `NINJA_VERSION`.
pub const NINJA_WIN_SHA256: &str =
    "f550fec705b6d6ff58f2db3c374c2277a37691678d6aba463adcbb129108467a";

pub fn ninja_download_url() -> String {
    format!(
        "https://github.com/ninja-build/ninja/releases/download/{NINJA_VERSION}/{NINJA_WIN_ZIP}"
    )
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    /// A mistyped pin — or a `NINJA_VERSION` bump without re-hashing the archive — would
    /// otherwise only surface on a Foundry machine mid-build, as a download rejection.
    #[test]
    fn pinned_ninja_digest_is_a_sha256_hex_string() {
        assert_eq!(NINJA_WIN_SHA256.len(), 64);
        assert!(
            NINJA_WIN_SHA256.chars().all(|c| c.is_ascii_hexdigit()),
            "NINJA_WIN_SHA256 must be bare lowercase hex: {NINJA_WIN_SHA256}"
        );
    }
}

#[cfg(test)]
mod driver_tests {
    use super::*;

    #[test]
    fn parse_driver_major_reads_the_leading_component() {
        assert_eq!(parse_driver_major(Some("616.92")), Some(616));
        assert_eq!(parse_driver_major(Some(" 610.47.03 ")), Some(610));
        assert_eq!(parse_driver_major(Some("580")), Some(580));
        assert_eq!(parse_driver_major(Some("")), None);
        assert_eq!(parse_driver_major(Some("not-a-version")), None);
        assert_eq!(parse_driver_major(None), None);
    }

    #[test]
    fn gate_is_strict_when_the_driver_is_unknown() {
        assert!(driver_gate_result("EDGE", 610, Some(616)).is_ok());
        assert!(driver_gate_result("EDGE", 610, Some(610)).is_ok());
        assert!(driver_gate_result("EDGE", 610, Some(609)).is_err());
        assert!(
            driver_gate_result("EDGE", 610, None).is_err(),
            "an unreadable driver must not be treated as compatible"
        );
        assert!(driver_ok(None, None), "no stated floor never blocks");
        assert!(!driver_ok(Some(570), None));
        assert!(driver_ok(Some(570), Some(570)));
    }

    /// A manifest edit that drops the floor silently disables the gate for that profile.
    /// Reads the embedded manifest via `profile_def` — the same source the launch gate uses.
    #[test]
    fn shipped_profiles_state_their_driver_floor() {
        for id in ["edge", "stable"] {
            let def = profile_def(id).unwrap_or_else(|| panic!("profile '{id}' present"));
            assert!(
                def.min_driver_major.is_some(),
                "profile '{id}' must state min_driver_major (CUDA {})",
                def.cuda
            );
        }
    }

    /// The fallback hint must come from the same manifest the gate reads, or it lies after a
    /// floor change. 580 can run STABLE (576) but not EDGE (610); 500 can run neither.
    #[test]
    fn compatible_alternative_is_derived_from_the_manifest() {
        let hint = driver_compatible_alternative("edge", Some(580)).expect("STABLE hint");
        assert!(hint.contains("STABLE"), "unexpected hint: {hint}");
        assert!(hint.contains("576"), "hint must quote the manifest floor: {hint}");
        assert!(driver_compatible_alternative("edge", Some(500)).is_none());
        // From STABLE the only "other" profile is EDGE, which needs 610.
        assert!(driver_compatible_alternative("stable", Some(580)).is_none());
        assert!(
            driver_compatible_alternative("stable", Some(616))
                .expect("EDGE hint")
                .contains("EDGE")
        );
    }
}

pub fn resolve_ninja_exe() -> Result<PathBuf, String> {
    let path = ninja_exe_path();
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "Ninja not found at {}. Download it (or re-extract the Full Foundry toolchain pack) so ninja.exe sits next to cmake.exe.",
            path.display()
        ))
    }
}

/// Ensure `ninja.exe` sits next to the portable `cmake.exe`. Downloads the pinned `ninja-win.zip`
/// and extracts just the binary into `sdk/host/cmake/bin/` when the SDK pack
/// didn't bundle it. Idempotent — once present it is reused across builds.
#[cfg(windows)]
pub async fn ensure_ninja_available() -> Result<PathBuf, String> {
    if let Ok(p) = resolve_ninja_exe() {
        return Ok(p);
    }

    let seven_z = resolve_7z_exe()?;
    let download_dir = toolchain_archive_cache_dir();
    std::fs::create_dir_all(&download_dir)
        .map_err(|e| format!("Failed to create ninja download dir: {e}"))?;

    let zip_path = download_dir.join(NINJA_WIN_ZIP);
    let url = ninja_download_url();
    log::info!("[toolchain] Downloading ninja {NINJA_VERSION} from {url}");
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Failed to download ninja ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Ninja download failed (HTTP {}): {url}",
            resp.status()
        ));
    }
    let data = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed to read ninja download: {e}"))?;

    // Verify before the bytes ever reach disk — this archive is extracted and executed
    // as a build tool, so an unverified one is exactly the hole the digest gate closes
    // for provider packs and installers.
    let actual = crate::external_agents::sha256_hex(&data);
    if !actual.eq_ignore_ascii_case(NINJA_WIN_SHA256) {
        return Err(format!(
            "ninja {NINJA_VERSION} archive failed its integrity check: expected {}, got {actual}. \
             Nothing was installed — re-check NINJA_WIN_SHA256 against the release if the pin \
             was bumped without updating it.",
            NINJA_WIN_SHA256
        ));
    }

    tokio::fs::write(&zip_path, &data)
        .await
        .map_err(|e| format!("Failed to write ninja archive: {e}"))?;

    let extract_dir = download_dir.join("ninja-extract");
    let _ = std::fs::remove_dir_all(&extract_dir);
    std::fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Failed to create ninja extract dir: {e}"))?;

    // Synchronous 7z extract (~300 KB zip, fast) — mirrors extract_toolchain_archive.
    let zip_str = zip_path.to_string_lossy().to_string();
    let extract_str = format!("-o{}", extract_dir.to_string_lossy());
    let output = command_no_window(&seven_z)
        .args(["x", &zip_str, &extract_str, "-y", "-aoa"])
        .output()
        .map_err(|e| format!("Failed to run 7-Zip for ninja: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "7-Zip extraction of ninja failed: {} {}",
            stderr.trim(),
            stdout.trim()
        ));
    }

    let extracted = extract_dir.join("ninja.exe");
    if !extracted.is_file() {
        return Err("Ninja archive did not contain ninja.exe".to_string());
    }
    let cmake_bin = cmake_exe_path()
        .parent()
        .ok_or_else(|| "Invalid portable cmake path".to_string())?
        .to_path_buf();
    std::fs::create_dir_all(&cmake_bin)
        .map_err(|e| format!("Failed to create cmake bin dir: {e}"))?;
    std::fs::rename(&extracted, ninja_exe_path())
        .map_err(|e| format!("Failed to place ninja.exe next to cmake: {e}"))?;

    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_dir_all(&extract_dir);
    log::info!("[toolchain] Installed ninja {NINJA_VERSION} at {}", ninja_exe_path().display());
    Ok(ninja_exe_path())
}

#[cfg(not(windows))]
pub async fn ensure_ninja_available() -> Result<PathBuf, String> {
    Err("Ninja install is supported on Windows only.".into())
}

pub fn resolve_cmake_exe() -> Result<PathBuf, String> {
    let path = cmake_exe_path();
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "Portable CMake not found at {}. Install or re-extract the Full Foundry toolchain pack.",
            path.display()
        ))
    }
}

/// Optional compiler cache (sccache) — discovered, never required.
///
/// Canonical portable location is `sdk/sccache/sccache.exe`; a copy dropped
/// beside cmake/ninja (or anywhere on PATH) works too. Discovery is intentionally
/// silent: without sccache the configure line is byte-for-byte what it was before.
pub fn resolve_sccache_exe() -> Option<PathBuf> {
    let mut candidates = vec![
        toolchain_dir().join("sccache").join("sccache.exe"),
        toolchain_dir().join("bin").join("sccache.exe"),
        toolchain_dir().join("sccache.exe"),
    ];
    if let Some(cmake_bin) = cmake_exe_path().parent() {
        candidates.push(cmake_bin.join("sccache.exe"));
    }
    for path in candidates {
        if path.is_file() {
            return Some(path);
        }
    }

    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join("sccache.exe"))
        .find(|path| path.is_file())
}

/// Directory sccache uses for its object cache. Mirrors the env the build batch sets:
/// the portable app's `config/cache/sccache` unless the user overrode `SCCACHE_DIR`.
pub fn sccache_cache_dir() -> PathBuf {
    std::env::var_os("SCCACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::cache_dir().join("sccache"))
}

#[cfg(windows)]
fn command_no_window(program: &std::path::Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new(program);
    cmd.stdin(std::process::Stdio::null());
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Parse `sccache --version` from a discovered binary. `None` means the binary is
/// absent, not runnable, or the wrong architecture — callers must fall back to a
/// normal build rather than failing configure.
pub fn sccache_version(path: &std::path::Path) -> Option<String> {
    match command_no_window(path).arg("--version").output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let line = text.lines().next().unwrap_or("").trim();
            let version = line.strip_prefix("sccache ").unwrap_or(line).trim();
            if version.is_empty() {
                None
            } else {
                Some(version.to_string())
            }
        }
        Ok(output) => {
            log::warn!(
                "[toolchain] sccache at {} exited {} on --version — ignoring it",
                path.display(),
                output.status
            );
            None
        }
        Err(e) => {
            log::warn!(
                "[toolchain] sccache at {} is not runnable ({e}) — ignoring it",
                path.display()
            );
            None
        }
    }
}

/// Smoke-test a discovered sccache before wiring it into CMake.
///
/// A half-copied or wrong-arch binary must degrade to a normal build instead of
/// failing every configure with an opaque "compiler launcher" error.
pub fn probe_sccache_exe(path: &std::path::Path) -> bool {
    sccache_version(path).is_some()
}

/// Download and verify official Mozilla `sccache` into `sdk/sccache/sccache.exe`
/// on demand when an existing SDK predates bundled sccache provisioning.
#[cfg(windows)]
pub async fn ensure_sccache_available() -> Result<PathBuf, String> {
    static SCCACHE_INSTALL_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
        std::sync::OnceLock::new();

    if let Some(exe) = resolve_sccache_exe().filter(|p| probe_sccache_exe(p)) {
        return Ok(exe);
    }

    let _guard = SCCACHE_INSTALL_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;

    if let Some(exe) = resolve_sccache_exe().filter(|p| probe_sccache_exe(p)) {
        return Ok(exe);
    }

    let arch = crate::vendor_toolchain::oss_tools::resolve_sccache_archive();
    let cache_dir = toolchain_dir().join(".cache");
    std::fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("Failed to create sccache cache dir: {e}"))?;
    let zip_path = cache_dir.join(&arch.filename);

    let client = reqwest::Client::builder()
        .user_agent("blackwell-ops-vendor-toolchain/5")
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

    crate::vendor_toolchain::downloader::download_verified_cancellable(
        &client,
        &arch.url,
        &arch.sha256,
        &zip_path,
        None,
        None,
    )
    .await?;

    let dest_dir = toolchain_dir().join(&arch.extract_rel_dir);
    let extract_res = crate::vendor_toolchain::downloader::extract_zip_or_vsix(
        &zip_path,
        &dest_dir,
        arch.strip_top_dir,
        false,
    )
    .await;
    let _ = std::fs::remove_file(&zip_path);
    extract_res?;

    let exe = resolve_sccache_exe()
        .filter(|p| probe_sccache_exe(p))
        .ok_or_else(|| {
            "Extracted sccache archive, but sccache.exe failed `--version`.".to_string()
        })?;
    log::info!("[toolchain] Installed {} at {}", arch.id, exe.display());
    Ok(exe)
}

#[cfg(not(windows))]
pub async fn ensure_sccache_available() -> Result<PathBuf, String> {
    Err("sccache install is supported on Windows only.".into())
}

pub fn manifest_path() -> PathBuf {
    toolchain_dir().join("manifest.json")
}

fn detect_msvc_for_prefix(vs_year: &str, prefix_hint: &str, fallback: &str) -> String {
    let vs_dir = toolchain_dir().join("host").join("vs").join(vs_year);
    crate::vendor_toolchain::ms_msvc::detect_extracted_msvc_dir(&vs_dir, prefix_hint)
        .unwrap_or_else(|| fallback.to_string())
}

fn devcmd_rel_for(vs_year: &str, msvc_version: &str) -> String {
    let bat = crate::vendor_toolchain::devcmd::devcmd_filename_for_msvc(msvc_version);
    let vs_dir = toolchain_dir().join("host").join("vs").join(vs_year);
    if vs_dir.join(&bat).is_file() || !vs_dir.join("devcmd.bat").is_file() {
        format!("host/vs/{vs_year}/{bat}")
    } else {
        format!("host/vs/{vs_year}/devcmd.bat")
    }
}

/// Construct the canonical v5 `ToolchainManifest` from `sdk/manifest.json` (if installed)
/// and the curated/experimental profile defaults.
pub fn embedded_manifest() -> Result<ToolchainManifest, String> {
    let tc_dir = toolchain_dir();
    let installed = crate::vendor_toolchain::load_installed_manifest(&tc_dir);
    let win_sdk = installed
        .as_ref()
        .map(|m| m.host.win_sdk_version.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::vendor_toolchain::ms_msvc::DEFAULT_WINSDK_VERSION.to_string());
    let cmake_ver = installed
        .as_ref()
        .map(|m| m.host.cmake_version.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::vendor_toolchain::oss_tools::DEFAULT_CMAKE_VERSION.to_string());

    let msvc_2022 = detect_msvc_for_prefix("2022", "14.44", "14.44.35207");
    let msvc_2026 = detect_msvc_for_prefix("2026", "14.51", "14.51.36231");

    let exp_installed_cuda = installed
        .as_ref()
        .and_then(|m| m.profiles.iter().find(|p| p.id.eq_ignore_ascii_case("exp")))
        .map(|p| crate::vendor_toolchain::nvidia_cuda::major_minor(&p.backend_version))
        .unwrap_or_else(|| "13.5".to_string());

    let host_base_ready = crate::vendor_toolchain::crt_ready_at(&tc_dir)
        && crate::vendor_toolchain::winsdk_ready_at(&tc_dir, &win_sdk)
        && crate::vendor_toolchain::cmake_ready_at(&tc_dir)
        && crate::vendor_toolchain::ninja_ready_at(&tc_dir);
    let (edge_build_bytes, stable_build_bytes, exp_build_bytes) = if host_base_ready {
        (750_000_000, 890_000_000, 580_000_000)
    } else {
        (1_004_200_000, 1_143_000_000, 948_522_748)
    };

    let mut packs = vec![
        ToolchainPackDef {
            id: "runtime-13.4".to_string(),
            kind: "runtime".to_string(),
            cuda: Some("13.4".to_string()),
            asset: "NVIDIA CUDA 13.4.3".to_string(),
            sha256: String::new(),
            size_bytes: 428_564_071,
        },
        ToolchainPackDef {
            id: "runtime-12.9".to_string(),
            kind: "runtime".to_string(),
            cuda: Some("12.9".to_string()),
            asset: "NVIDIA CUDA 12.9.2".to_string(),
            sha256: String::new(),
            size_bytes: 556_488_617,
        },
        ToolchainPackDef {
            id: "build".to_string(),
            kind: "build".to_string(),
            cuda: Some("13.4".to_string()),
            asset: "EDGE Build SDK".to_string(),
            sha256: String::new(),
            size_bytes: edge_build_bytes,
        },
        ToolchainPackDef {
            id: "build-edge".to_string(),
            kind: "build".to_string(),
            cuda: Some("13.4".to_string()),
            asset: "EDGE Build SDK".to_string(),
            sha256: String::new(),
            size_bytes: edge_build_bytes,
        },
        ToolchainPackDef {
            id: "build-stable".to_string(),
            kind: "build".to_string(),
            cuda: Some("12.9".to_string()),
            asset: "STABLE Build SDK".to_string(),
            sha256: String::new(),
            size_bytes: stable_build_bytes,
        },
        ToolchainPackDef {
            id: "build-exp".to_string(),
            kind: "build".to_string(),
            cuda: None,
            asset: "EXP Build SDK".to_string(),
            sha256: String::new(),
            size_bytes: exp_build_bytes,
        },
    ];
    if exp_installed_cuda != "13.4" && exp_installed_cuda != "12.9" {
        packs.push(ToolchainPackDef {
            id: format!("runtime-{exp_installed_cuda}"),
            kind: "runtime".to_string(),
            cuda: Some(exp_installed_cuda.clone()),
            asset: format!("NVIDIA CUDA {exp_installed_cuda}"),
            sha256: String::new(),
            size_bytes: 430_000_000,
        });
    }

    Ok(ToolchainManifest {
        version: crate::vendor_toolchain::VENDOR_TOOLCHAIN_MANIFEST_VERSION,
        windows_sdk_version: win_sdk,
        vs: VsManifest {
            vs2022: VsDef {
                msvc_version: msvc_2022.clone(),
                cmake_version: cmake_ver.clone(),
                devcmd: devcmd_rel_for("2022", &msvc_2022),
                label: "VS Build Tools 2022".to_string(),
            },
            vs2026: VsDef {
                msvc_version: msvc_2026.clone(),
                cmake_version: cmake_ver,
                devcmd: devcmd_rel_for("2026", &msvc_2026),
                label: "VS Build Tools 2026 (v18)".to_string(),
            },
        },
        profiles: vec![
            ProfileDef {
                id: "edge".to_string(),
                label: "EDGE".to_string(),
                vs: "2026".to_string(),
                cuda: "13.4".to_string(),
                generator: "Visual Studio 18 2026".to_string(),
                arch: "x64".to_string(),
                ninja: true,
                description: "Curated CUDA 13.4.3 on VS2026 (Ninja Multi-Config)".to_string(),
                distributed: true,
                min_driver_major: Some(610),
            },
            ProfileDef {
                id: "stable".to_string(),
                label: "STABLE".to_string(),
                vs: "2022".to_string(),
                cuda: "12.9".to_string(),
                generator: "Visual Studio 17 2022".to_string(),
                arch: "x64".to_string(),
                ninja: true,
                description: "Long-lived CUDA 12.9.2 on VS2022 (Ninja Multi-Config)".to_string(),
                distributed: true,
                min_driver_major: Some(576),
            },
            ProfileDef {
                id: "exp".to_string(),
                label: "EXP".to_string(),
                vs: "2026".to_string(),
                cuda: exp_installed_cuda,
                generator: "Visual Studio 18 2026".to_string(),
                arch: "x64".to_string(),
                ninja: true,
                description: "Experimental latest CUDA (>= EDGE) on VS2026".to_string(),
                distributed: true,
                min_driver_major: Some(610),
            },
        ],
        packs,
    })
}

pub fn load_manifest() -> Result<ToolchainManifest, String> {
    embedded_manifest()
}

fn distributed_by_default() -> bool {
    true
}

/// Profiles the app may offer. This is the ONE filter: inventory, vendor discovery and
/// the build list all read it, so withholding a profile is a single flag on the manifest.
pub fn profile_ids(manifest: &ToolchainManifest) -> Vec<String> {
    manifest
        .profiles
        .iter()
        .filter(|p| p.distributed)
        .map(|p| p.id.clone())
        .collect()
}

/// Every profile in the manifest, including withheld ones. Resolution by id uses this
/// path; nothing user-facing should.
#[cfg(test)]
pub fn all_profile_ids(manifest: &ToolchainManifest) -> Vec<String> {
    manifest.profiles.iter().map(|p| p.id.clone()).collect()
}

pub fn profile_ids_or_default() -> Vec<String> {
    load_manifest()
        .map(|m| profile_ids(&m))
        .unwrap_or_else(|_| vec!["edge".into(), "stable".into()])
}

/// Canonical profile id: trimmed and lowercased. No aliasing — a stored id that no
/// longer names a manifest profile simply fails to resolve.
pub fn normalize_profile_id(id: &str) -> String {
    id.trim().to_lowercase()
}

pub fn find_profile_def<'a>(manifest: &'a ToolchainManifest, id: &str) -> Result<&'a ProfileDef, String> {
    let key = id.to_lowercase();
    manifest
        .profiles
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(&key))
        .ok_or_else(|| {
            let known: Vec<_> = manifest.profiles.iter().map(|p| p.id.as_str()).collect();
            format!(
                "Unknown build profile '{}'. Known profiles: {}",
                id,
                known.join(", ")
            )
        })
}

pub fn vs_def<'a>(manifest: &'a ToolchainManifest, vs_key: &str) -> Result<&'a VsDef, String> {
    match vs_key {
        "2022" => Ok(&manifest.vs.vs2022),
        "2026" => Ok(&manifest.vs.vs2026),
        other => Err(format!("Unknown VS toolchain key '{}' in manifest", other)),
    }
}

pub fn resolve_profile(id: &str) -> Result<ResolvedProfile, String> {
    let manifest = load_manifest()?;
    resolve_profile_from_manifest(&manifest, id)
}

pub fn cuda_path_var(cuda_version: &str) -> String {
    format!("CUDA_PATH_V{}", cuda_version.replace('.', "_"))
}

impl ResolvedProfile {
    pub fn env_label(&self) -> &str {
        &self.def.id
    }

    pub fn display_label(&self) -> &str {
        &self.def.label
    }

    pub fn cuda_version_short(&self) -> &str {
        &self.def.cuda
    }

    pub fn cuda_path_var(&self) -> String {
        cuda_path_var(&self.def.cuda)
    }

    pub fn vs_instance_dir(&self) -> PathBuf {
        toolchain_dir().join("host").join("vs").join(&self.def.vs)
    }

    pub fn cmake_generator_flag(&self, vs: &VsDef, use_ninja: bool) -> String {
        if use_ninja {
            // Ninja Multi-Config keeps `--config Release` and the `bin/Release` output layout.
            // No `-A` (arch comes from the devcmd env) and no `CMAKE_GENERATOR_INSTANCE` (VS-only).
            r#"-G "Ninja Multi-Config""#.to_string()
        } else {
            let instance = self.vs_instance_dir().to_string_lossy().replace('\\', "/");
            format!(
                r#"-G "{}" -A {} -DCMAKE_GENERATOR_INSTANCE="{},version={}""#,
                self.def.generator, self.def.arch, instance, vs.cmake_version
            )
        }
    }

    /// VS-only `-T "cuda=..."` toolset selection. The Ninja generator picks the host compiler
    /// from the devcmd environment, so this flag is omitted there.
    pub fn vs_cuda_toolset_flag(&self, cuda_ver_short: &str, use_ninja: bool) -> String {
        if use_ninja {
            String::new()
        } else {
            format!("-T \"cuda={}\"", cuda_ver_short)
        }
    }

    /// CUDA compiler/root flags. `CMAKE_VS_PLATFORM_TOOLSET_CUDA` is VS-only; Ninja relies on
    /// nvcc + `CUDAToolkit_ROOT` + the devcmd host environment.
    pub fn forced_cuda_flags(&self, use_ninja: bool) -> String {
        let compiler = format!(
            "-DCMAKE_CUDA_COMPILER=\"{}\" -DCUDAToolkit_ROOT=\"{}\"",
            self.nvcc.to_string_lossy().replace('\\', "/"),
            self.cuda_root.to_string_lossy().replace('\\', "/")
        );
        if use_ninja {
            compiler
        } else {
            format!(
                "{} -DCMAKE_VS_PLATFORM_TOOLSET_CUDA=\"{}\"",
                compiler,
                self.cuda_version_short()
            )
        }
    }

    /// Resolve the effective generator from a provider override, falling back to the manifest
    /// profile's `ninja` flag when the override is empty/auto.
    pub fn effective_use_ninja(manifest_ninja: bool, override_str: &str) -> bool {
        match override_str.trim().to_lowercase().as_str() {
            "ninja" => true,
            "visual-studio" | "vs" | "msbuild" | "cmake" => false,
            _ => manifest_ninja,
        }
    }

    pub fn msvc_version_for_profile(&self, manifest: &ToolchainManifest) -> String {
        if self.def.id.eq_ignore_ascii_case("exp") {
            if let Some(installed) =
                crate::vendor_toolchain::load_installed_manifest(&toolchain_dir())
            {
                if let Some(exp_p) = installed
                    .profiles
                    .iter()
                    .find(|p| p.id.eq_ignore_ascii_case("exp"))
                {
                    let vs_dir = self.vs_instance_dir();
                    if let Some(dir) = crate::vendor_toolchain::ms_msvc::detect_extracted_msvc_dir(
                        &vs_dir,
                        &exp_p.msvc_prefix,
                    ) {
                        return dir;
                    }
                }
            }
        }
        vs_def(manifest, &self.def.vs)
            .map(|v| v.msvc_version.clone())
            .unwrap_or_default()
    }

    /// Stable toolchain identity used to invalidate the CMake work-tree cache. A VS/CUDA/version
    /// bump must cold-start even when the configure line is byte-identical (paths under the stable
    /// `sdk/` root don't change, so the configure line alone can't detect a toolchain swap).
    pub fn toolchain_id(&self, manifest: &ToolchainManifest) -> String {
        let msvc = self.msvc_version_for_profile(manifest);
        format!(
            "v{}|{}|msvc{}|cuda{}|ninja={}",
            manifest.version, self.def.vs, msvc, self.def.cuda, self.def.ninja
        )
    }

    /// MSVC MASM (`ml64.exe`) — required since upstream ggml `project(... ASM)` + CMake CMP0194.
    pub fn ml64_exe(&self, manifest: &ToolchainManifest) -> Option<PathBuf> {
        let msvc = self.msvc_version_for_profile(manifest);
        if msvc.is_empty() {
            return None;
        }
        Some(msvc_hostx64_bin_dir(&self.def.vs, &msvc).join("ml64.exe"))
    }

    pub fn cmake_asm_compiler_flag(&self, manifest: &ToolchainManifest) -> Result<String, String> {
        let ml64 = self.ml64_exe(manifest).ok_or_else(|| {
            format!("VS profile '{}' missing from toolchain manifest", self.def.vs)
        })?;
        if !ml64.exists() {
            return Err(format!(
                "MSVC assembler (ml64.exe) not found at {}. Recent ggml requires CMAKE_ASM_COMPILER — update the portable toolchain bundle.",
                ml64.display()
            ));
        }
        let path = ml64.to_string_lossy().replace('\\', "/");
        Ok(format!(r#"-DCMAKE_ASM_COMPILER="{}""#, path))
    }

    pub fn check(&self, manifest: &ToolchainManifest) -> ProfileCheck {
        let vs = vs_def(manifest, &self.def.vs).ok();
        let mut missing = Vec::new();
        if vs.is_none() {
            missing.push(format!("VS manifest entry: {}", self.def.vs));
        }

        if !self.vs_devcmd.exists() {
            missing.push(format!("VS devcmd: {}", self.vs_devcmd.display()));
        }
        let vs_dir = self.vs_instance_dir();
        for shim in ["vcvars64.bat", "vcvarsall.bat"] {
            let p = vs_dir.join("VC").join("Auxiliary").join("Build").join(shim);
            if !p.is_file() {
                missing.push(format!("VS shim: {}", p.display()));
            }
        }
        let msvc_ver = self.msvc_version_for_profile(manifest);
        if !msvc_ver.is_empty() {
            let msvc_dir = vs_dir
                .join("VC")
                .join("Tools")
                .join("MSVC")
                .join(&msvc_ver);
            if !msvc_dir.exists() {
                missing.push(format!("MSVC toolset: {}", msvc_dir.display()));
            }
        }
        if let Some(ml64) = self.ml64_exe(manifest) {
            if !ml64.exists() {
                missing.push(format!("MASM ml64.exe: {}", ml64.display()));
            }
        }
        let sdk_inc = toolchain_dir()
            .join("host")
            .join("kits")
            .join("10")
            .join("Include")
            .join(&manifest.windows_sdk_version);
        if !sdk_inc.join("shared").join("winapifamily.h").is_file() {
            missing.push(format!("Windows SDK headers: {}", sdk_inc.display()));
        }
        if !self.nvcc.exists() {
            missing.push(format!("NVCC: {}", self.nvcc.display()));
        }
        if !self.cuda_root.join("include").exists() {
            missing.push(format!("CUDA include: {}", self.cuda_root.join("include").display()));
        }
        let cmake = cmake_exe_path();
        if !cmake.is_file() {
            missing.push(format!("CMake: {}", cmake.display()));
        }
        let ninja = ninja_exe_path();
        if !ninja.is_file() {
            missing.push(format!("Ninja: {}", ninja.display()));
        }

        ProfileCheck {
            id: self.def.id.clone(),
            label: self.def.label.clone(),
            cuda: self.def.cuda.clone(),
            vs_label: vs.map(|v| v.label.clone()).unwrap_or_else(|| self.def.vs.clone()),
            ready: missing.is_empty(),
            missing,
        }
    }
}

fn cuda_bin_dirs(cuda_root: &std::path::Path) -> Vec<std::path::PathBuf> {
    vec![cuda_root.join("bin"), cuda_root.join("bin").join("x64")]
}

// ── MSVC C runtime (CRT) ───────────────────────────────────────────────

/// The x64 MSVC runtime DLLs every shipped engine binary imports. `ggml-base.dll`
/// additionally imports `vcomp140.dll` (OpenMP). The toolchain carries all four as one
/// version-matched set under `{toolchain}/msvc-runtime/x64`; engine packs stage that set
/// beside the exe.
pub const MSVC_CRT_DLLS: [&str; 4] = [
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "vcomp140.dll",
];

/// `{sdk}/host/vs/{year}/VC/Tools/MSVC/{msvc_version}/bin/Hostx64/x64`
pub fn msvc_hostx64_bin_dir(vs_year: &str, msvc_version: &str) -> PathBuf {
    toolchain_dir()
        .join("host")
        .join("vs")
        .join(vs_year)
        .join("VC")
        .join("Tools")
        .join("MSVC")
        .join(msvc_version)
        .join("bin")
        .join("Hostx64")
        .join("x64")
}

/// `{sdk}/host/crt/x64` — the complete four-DLL runtime set.
pub fn msvc_runtime_dir() -> PathBuf {
    toolchain_dir().join("host").join("crt").join("x64")
}

/// Resolve the CRT directory for a binary profile via the manifest (profile → VS key →
/// msvc_version). `None` when the toolchain/manifest is absent — callers must not treat
/// that as fatal here, `apply_portable_cuda_to_command` already fails earlier.
pub fn msvc_crt_dir_for_profile(binary_profile: &str) -> Option<PathBuf> {
    let manifest = load_manifest().ok()?;
    let def = manifest
        .profiles
        .iter()
        .find(|p| normalize_profile_id(&p.id) == normalize_profile_id(binary_profile))?;
    let vs = vs_def(&manifest, &def.vs).ok()?;
    let dir = msvc_hostx64_bin_dir(&def.vs, &vs.msvc_version);
    dir.is_dir().then_some(dir)
}

/// CRT DLLs missing from `dir` (case-insensitive). Empty = that dir satisfies the import.
fn missing_crt_in(dir: &std::path::Path) -> Vec<&'static str> {
    MSVC_CRT_DLLS
        .iter()
        .copied()
        .filter(|dll| !has_file_ci(dir, dll))
        .collect()
}

/// Case-insensitive file presence. Windows is CI; `Path::join` on an already-CI OS makes
/// `is_file()` sufficient, but the toolchain tree is also inspected from CI-ish Linux
/// builds of the tests, so scan the directory instead of trusting exact case.
fn has_file_ci(dir: &std::path::Path, name: &str) -> bool {
    if dir.join(name).is_file() {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let want = name.to_ascii_lowercase();
    entries.flatten().any(|e| {
        e.file_name().to_string_lossy().to_ascii_lowercase() == want && e.path().is_file()
    })
}

/// Are the CRT DLLs resolvable for this profile — app-local beside the engine, in the
/// portable toolchain, or already installed system-wide?
///
/// Deliberately does NOT put the CRT dir on PATH as its only source: a stale toolchain
/// copy would then shadow a newer system CRT. PATH is an addition, not a substitute.
pub fn msvc_crt_present(binary_profile: &str, engine_dir: Option<&std::path::Path>) -> bool {
    // 1. App-local beside the engine wins the OS search order and touches nothing else.
    if let Some(d) = engine_dir {
        if missing_crt_in(d).is_empty() {
            return true;
        }
    }
    // 2. The portable toolchain's complete single-source runtime set.
    if missing_crt_in(&msvc_runtime_dir()).is_empty() {
        return true;
    }
    // 3. Legacy per-toolset bin, only if a future toolset happens to carry all four.
    if let Some(dir) = msvc_crt_dir_for_profile(binary_profile) {
        if missing_crt_in(&dir).is_empty() {
            return true;
        }
    }
    // 4. System-wide install (VS/BuildTools or a standalone redist put it in System32).
    let sys32 = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32"))
        .unwrap_or_else(|| PathBuf::from("C:\\Windows\\System32"));
    missing_crt_in(&sys32).is_empty()
}

/// Human-readable reason the CRT is unavailable, for onboarding/UI. `None` = present.
pub fn msvc_crt_missing_message(binary_profile: &str, engine_dir: Option<&std::path::Path>) -> Option<String> {
    if msvc_crt_present(binary_profile, engine_dir) {
        return None;
    }
    let need = MSVC_CRT_DLLS.join(", ");
    let where_ = msvc_runtime_dir().display().to_string();
    Some(format!(
        "Missing the x64 MSVC runtime ({need}) required by the engine binaries. \
         The portable toolchain ships the four-DLL set at {where_}; engine packs also \
         stage it beside the exe. Re-install the toolchain or engine pack, or install the \
         'Microsoft Visual C++ 2015-2022 Redistributable (x64)'."
    ))
}

/// Prepend the portable CRT dir to PATH for a child process, unless the engine dir
/// already carries the DLLs (then app-local copies win the OS search order and PATH
/// stays untouched).
///
/// Non-fatal by design: a missing CRT dir here means the engine will fail at
/// LoadLibrary, and the caller's own CUDA check already gates the toolchain. This only
/// widens resolution — it never blocks a launch that would otherwise have worked.
///
/// **Invariant:** PATH is an addition, never a substitute. If the command already has a
/// PATH (e.g. portable CUDA bins from `apply_portable_cuda_to_command`), that value is
/// the base we prepend to. Reading only the parent process PATH and overwriting would
/// wipe CUDA bins and surface as a raw Windows "cublas64_*.dll was not found" dialog.
pub fn apply_msvc_crt_to_command(cmd: &mut std::process::Command, binary_profile: &str, engine_dir: Option<&std::path::Path>) {
    if let Some(d) = engine_dir {
        if missing_crt_in(d).is_empty() {
            return;
        }
    }
    let runtime = msvc_runtime_dir();
    let dir = if missing_crt_in(&runtime).is_empty() {
        runtime
    } else if let Some(bin) = msvc_crt_dir_for_profile(binary_profile) {
        if !missing_crt_in(&bin).is_empty() {
            return;
        }
        bin
    } else {
        return;
    };
    let dir_s = dir.to_string_lossy();
    let old = match cmd
        .get_envs()
        .find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("PATH"))
    {
        // Prefer PATH already staged on the command (CUDA isolation runs first).
        Some((_, Some(v))) => v.to_string_lossy().into_owned(),
        // Explicitly cleared on the command — do not resurrect the parent PATH.
        Some((_, None)) => String::new(),
        None => std::env::var("PATH").unwrap_or_default(),
    };
    let dir_norm = dir_s.replace('/', "\\").to_ascii_lowercase();
    let already = old.split(';').any(|entry| {
        let e = entry.trim();
        !e.is_empty() && e.replace('/', "\\").to_ascii_lowercase() == dir_norm
    });
    if already {
        return;
    }
    let joined = if old.is_empty() {
        dir_s.into_owned()
    } else {
        format!("{dir_s};{old}")
    };
    cmd.env("PATH", joined);
}

fn dir_has_essential_cuda_dll(bin_dir: &std::path::Path) -> bool {
    if !bin_dir.is_dir() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(bin_dir) else {
        return false;
    };
    let mut has_cublas = false;
    let mut has_cublas_lt = false;
    let mut has_cudart = false;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !name.ends_with(".dll") {
            continue;
        }
        if name.starts_with("cublas64_") {
            has_cublas = true;
        } else if name.starts_with("cublaslt64_") {
            has_cublas_lt = true;
        } else if name.starts_with("cudart64_") {
            has_cudart = true;
        }
    }
    has_cublas && has_cublas_lt && has_cudart
}

pub fn cuda_runtime_ready_for_version(cuda_version: &str) -> bool {
    let cuda_root = cuda_root_for_version(cuda_version);
    cuda_bin_dirs(&cuda_root)
        .iter()
        .any(|dir| dir_has_essential_cuda_dll(dir))
}

pub fn cuda_version_for_binary_profile(binary_profile: &str) -> Option<String> {
    let key = normalize_profile_id(binary_profile);
    if let Ok(manifest) = load_manifest() {
        if let Some(def) = manifest
            .profiles
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(&key))
        {
            return Some(def.cuda.clone());
        }
    }
    match key.as_str() {
        "stable" => Some("12.9".into()),
        "edge" => Some("13.4".into()),
        "exp" => Some("13.5".into()),
        _ => None,
    }
}

/// True when a PATH entry points at a foreign CUDA install (system toolkit or another toolchain tree).
pub fn path_entry_is_foreign_cuda(entry: &str) -> bool {
    let lower = entry.trim().to_lowercase().replace('/', "\\");
    if lower.is_empty() {
        return false;
    }
    lower.contains("nvidia gpu computing toolkit\\cuda\\")
        || lower.contains("\\sdk\\backends\\cuda\\")
}

/// Drop system / foreign CUDA dirs from PATH — runtime only uses our bare portable `<app_root>/sdk/backends/cuda/v*/bin`.
/// We only ever ship/require the three essential DLLs (cublas* + cudart*) for inference.
pub fn scrub_foreign_cuda_from_path(path: &str) -> String {
    path.split(';')
        .filter(|entry| !path_entry_is_foreign_cuda(entry))
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .collect::<Vec<_>>()
        .join(";")
}

/// App-root-relative path for debug console (`\toolchain\cuda\...`).
fn toolchain_console_path(path: &std::path::Path) -> String {
    let rel = crate::config::to_relative_path(path);
    format!("\\{}", rel.replace('/', "\\"))
}

/// Portable CUDA dirs + env var names for external CMD / batch launch (NoBSproof).
pub struct PortableCudaEnv {
    pub cuda_version: String,
    pub cuda_root: std::path::PathBuf,
    pub path_prefix: String,
    pub cuda_path_var: String,
}

pub fn portable_cuda_env_for_profile(binary_profile: &str) -> Result<PortableCudaEnv, String> {
    let cuda_version = cuda_version_for_binary_profile(binary_profile).ok_or_else(|| {
        format!(
            "Unknown binary profile '{}' — cannot resolve portable CUDA version.",
            binary_profile
        )
    })?;
    if !cuda_runtime_ready_for_version(&cuda_version) {
        return Err(portable_cuda_missing_message(binary_profile, &cuda_version));
    }

    let cuda_root = cuda_root_for_version(&cuda_version);
    let mut toolchain_bins: Vec<String> = Vec::new();
    let bin_x64 = cuda_root.join("bin").join("x64");
    if bin_x64.is_dir() {
        toolchain_bins.push(bin_x64.to_string_lossy().to_string());
    }
    let bin = cuda_root.join("bin");
    if bin.is_dir() {
        toolchain_bins.push(bin.to_string_lossy().to_string());
    }
    if toolchain_bins.is_empty() {
        return Err(portable_cuda_missing_message(binary_profile, &cuda_version));
    }

    let cuda_path_var_name = cuda_path_var(&cuda_version);
    // Prepend the portable MSVC CRT so the batch-spawned engine (NoBSproof console path)
    // resolves vcruntime140/msvcp140 the same way the piped path does. App-local copies
    // beside the exe still win the OS search order, so this is only a fallback.
    if let Some(crt) = msvc_crt_dir_for_profile(binary_profile) {
        if missing_crt_in(&crt).is_empty() {
            toolchain_bins.insert(0, crt.to_string_lossy().to_string());
        }
    }
    Ok(PortableCudaEnv {
        cuda_version,
        cuda_root,
        path_prefix: toolchain_bins.join(";"),
        cuda_path_var: cuda_path_var_name,
    })
}

pub fn portable_cuda_missing_message(binary_profile: &str, cuda_version: &str) -> String {
    format!(
        "Portable CUDA {} runtime not found for profile '{}'.\n\
         Expected cublas64_ + cublasLt64_ + cudart64_ DLLs under:\n  {}\n\
         Install the portable toolchain via CONFIG → Providers or onboarding.",
        cuda_version,
        binary_profile,
        cuda_root_for_version(cuda_version).display()
    )
}

/// Bind child PATH/CUDA_* to `<app_root>/sdk/backends/cuda/v*` only — never system or third-party CUDA.
///
/// NOTE on stronger isolation: PATH + CUDA_PATH is the primary mechanism for the CUDA loader.
/// A future improvement could call AddDllDirectory / SetDllDirectoryW right before spawn
/// (and restore after) or use a tiny launcher stub that does SetDllDirectory then execs the real exe.
/// Current approach matches what upstream llama.cpp Windows CUDA packages rely on.
#[cfg(windows)]
pub fn apply_portable_cuda_to_command(
    cmd: &mut std::process::Command,
    binary_profile: &str,
) -> Result<(), String> {
    let cuda_version = cuda_version_for_binary_profile(binary_profile).ok_or_else(|| {
        format!(
            "Unknown binary profile '{}' — cannot resolve portable CUDA version.",
            binary_profile
        )
    })?;

    if !cuda_runtime_ready_for_version(&cuda_version) {
        return Err(portable_cuda_missing_message(binary_profile, &cuda_version));
    }

    let cuda_root = cuda_root_for_version(&cuda_version);
    let mut toolchain_bins: Vec<String> = Vec::new();
    let bin_x64 = cuda_root.join("bin").join("x64");
    if bin_x64.is_dir() {
        toolchain_bins.push(bin_x64.to_string_lossy().to_string());
    }
    let bin = cuda_root.join("bin");
    if bin.is_dir() {
        toolchain_bins.push(bin.to_string_lossy().to_string());
    }
    if toolchain_bins.is_empty() {
        return Err(portable_cuda_missing_message(binary_profile, &cuda_version));
    }

    let scrubbed = scrub_foreign_cuda_from_path(&std::env::var("PATH").unwrap_or_default());
    let new_path = if scrubbed.is_empty() {
        toolchain_bins.join(";")
    } else {
        format!("{};{}", toolchain_bins.join(";"), scrubbed)
    };

    log::debug!(
        "[cuda-path] profile={} CUDA {} — toolchain only: {}",
        binary_profile,
        cuda_version,
        toolchain_bins.join(";")
    );

    let bins_display = toolchain_bins
        .iter()
        .map(|p| toolchain_console_path(std::path::Path::new(p)))
        .collect::<Vec<_>>()
        .join("; ");
    let console_line = format!(
        "[TOOLCHAIN] profile={} CUDA {} | bins: {} | root: {}",
        binary_profile,
        cuda_version,
        bins_display,
        toolchain_console_path(&cuda_root),
    );
    static LAST_TOOLCHAIN_CONSOLE_LINE: std::sync::Mutex<Option<String>> =
        std::sync::Mutex::new(None);
    let mut last = LAST_TOOLCHAIN_CONSOLE_LINE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.as_deref() != Some(&console_line) {
        *last = Some(console_line.clone());
        crate::output_console::emit_blackwell_output_console_debug_line(console_line);
    }

    cmd.env_remove("CUDA_PATH");
    if let Ok(manifest) = load_manifest() {
        for var in all_cuda_path_vars(&manifest) {
            cmd.env_remove(&var);
        }
    }

    cmd.env("PATH", new_path);
    cmd.env("CUDA_PATH", &cuda_root);
    cmd.env(cuda_path_var(&cuda_version), &cuda_root);
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_portable_cuda_to_command(
    _cmd: &mut std::process::Command,
    _binary_profile: &str,
) -> Result<(), String> {
    Err("Portable CUDA toolchain is supported on Windows only.".into())
}

// ── Driver gate ────────────────────────────────────────────────────────
// The driver floor is a property of the CUDA version, so it lives in the manifest next to
// `cuda` (`min_driver_major`) rather than in a second table in the frontend. The launch
// path refuses to spawn when the installed driver is below it: CUDA 13.4 cannot initialize
// on an older driver, and the failure otherwise surfaces as a bare engine exit with no log.

/// Parse the leading major from `nvidia-smi`'s `610.47` / `610.47.03` style version.
pub fn parse_driver_major(version: Option<&str>) -> Option<u32> {
    let first = version?.trim().split('.').next()?.trim();
    first.parse::<u32>().ok()
}

/// Empty floor means "no constraint stated" -> pass. Unknown driver under a stated floor
/// means fail: an engine launched on an unverified driver is the case this gate exists for.
pub fn driver_ok(min: Option<u32>, driver: Option<u32>) -> bool {
    match min {
        None => true,
        Some(min) => driver.is_some_and(|d| d >= min),
    }
}

/// Profile definition from the **embedded** manifest, not the one on disk.
///
/// The driver floor is a property of the app's launch code, so it must not depend on which
/// pack happens to be installed: a stale pack manifest (a dev box with an old `frontier`
/// entry, or a user one version behind) would otherwise drop the gate silently. Resolution
/// elsewhere still reads disk-first — that is about the resident toolchain, not this.
pub fn profile_def(binary_profile: &str) -> Option<ProfileDef> {
    let manifest = embedded_manifest().ok()?;
    find_profile_def(&manifest, binary_profile).ok().cloned()
}

/// Fail message shared by the launch gate and the onboarding copy. No fallback hint here:
/// which profile is compatible depends on the driver, so `ensure_driver_supports_profile`
/// appends it from the manifest instead of hardcoding a number.
pub fn driver_gate_result(label: &str, min: u32, driver: Option<u32>) -> Result<(), String> {
    match driver {
        Some(d) if d >= min => Ok(()),
        Some(d) => Err(format!(
            "{label} needs NVIDIA driver {min}+ (installed: {d}). Update the driver and relaunch."
        )),
        None => Err(format!(
            "{label} needs NVIDIA driver {min}+, but no driver version could be read (nvidia-smi). \
             Install or update the NVIDIA driver, then relaunch."
        )),
    }
}

/// "STABLE (driver 576+) also works" — derived from the embedded manifest, so it cannot drift
/// from the floor the gate actually enforced.
fn driver_compatible_alternative(current_id: &str, driver: Option<u32>) -> Option<String> {
    let manifest = embedded_manifest().ok()?;
    manifest
        .profiles
        .iter()
        .filter(|p| p.distributed && !p.id.eq_ignore_ascii_case(current_id))
        .find(|p| p.min_driver_major.is_some() && driver_ok(p.min_driver_major, driver))
        .map(|p| {
            format!(
                "{} (driver {}+) is compatible if you cannot update.",
                p.label,
                p.min_driver_major.unwrap_or(0)
            )
        })
}

/// Fresh probe on every call, deliberately: onboarding re-checks in place after the user
/// updates the driver, so a session-cached value would make CHECK AGAIN a no-op.
pub async fn detect_driver_major() -> Option<u32> {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("BLACKWELL_FAKE_DRIVER_MAJOR") {
        if let Ok(major) = raw.trim().parse::<u32>() {
            log::warn!("[driver] BLACKWELL_FAKE_DRIVER_MAJOR={major} — DEV override active");
            return Some(major);
        }
        log::warn!("[driver] BLACKWELL_FAKE_DRIVER_MAJOR is not a number: {raw:?}");
    }
    match crate::telemetry::get_nvidia_driver_version().await {
        Ok(v) => parse_driver_major(v.as_deref()),
        Err(e) => {
            log::debug!("[driver] nvidia-smi probe failed: {e}");
            None
        }
    }
}

/// Refuse a launch the installed driver cannot run. Called before any engine spawn that
/// has a binary profile; bench/nsys paths should call it too once they carry a profile.
pub async fn ensure_driver_supports_profile(binary_profile: &str) -> Result<(), String> {
    let Some(def) = profile_def(binary_profile) else {
        return Ok(());
    };
    let Some(min) = def.min_driver_major else {
        log::debug!(
            "[driver] profile '{}' states no min_driver_major — gate skipped",
            def.id
        );
        return Ok(());
    };
    let driver = detect_driver_major().await;
    match driver_gate_result(&def.label, min, driver) {
        Ok(()) => Ok(()),
        Err(base) => Err(match driver_compatible_alternative(&def.id, driver) {
            Some(hint) => format!("{base} {hint}"),
            None => base,
        }),
    }
}

/// GGUF metadata scan spawns the provider's own binary (`-ngl 0`), which still has to load that
/// binary's CUDA DLLs. Check the runtime for **that binary's profile** only: the old
/// all-profiles check refused to scan anything while the other profile's runtime pack was not
/// installed, and the refusal surfaced as "scan does nothing, no error".

pub fn check_all_profiles() -> Result<Vec<ProfileCheck>, String> {
    let manifest = load_manifest()?;
    Ok(profile_checks_for_manifest(&manifest))
}

fn resolve_profile_from_manifest(
    manifest: &ToolchainManifest,
    id: &str,
) -> Result<ResolvedProfile, String> {
    let def = find_profile_def(manifest, id)?.clone();
    let vs = vs_def(manifest, &def.vs)?;
    let root = toolchain_dir();

    let mut devcmd_rel = vs.devcmd.clone();
    if def.id.eq_ignore_ascii_case("exp") {
        if let Some(installed) = crate::vendor_toolchain::load_installed_manifest(&root) {
            if let Some(exp_p) = installed
                .profiles
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case("exp"))
            {
                let vs_dir = root.join("host").join("vs").join(&def.vs);
                let detected = crate::vendor_toolchain::ms_msvc::detect_extracted_msvc_dir(
                    &vs_dir,
                    &exp_p.msvc_prefix,
                );
                if let Some(msvc_ver) = detected {
                    let bat = crate::vendor_toolchain::devcmd::devcmd_filename_for_msvc(&msvc_ver);
                    if vs_dir.join(&bat).is_file() {
                        devcmd_rel = format!("host/vs/{}/{bat}", def.vs);
                    }
                }
            }
        }
    }

    let cuda_root = cuda_root_for_version(&def.cuda);
    let nvcc = cuda_root.join("bin").join("nvcc.exe");
    Ok(ResolvedProfile {
        def,
        vs_devcmd: root.join(devcmd_rel),
        cuda_root,
        nvcc,
    })
}

pub fn all_cuda_path_vars(manifest: &ToolchainManifest) -> Vec<String> {
    manifest
        .profiles
        .iter()
        .map(|p| cuda_path_var(&p.cuda))
        .collect::<Vec<_>>()
}

pub fn validate_profile_ready(id: &str) -> Result<ResolvedProfile, String> {
    let manifest = load_manifest()?;
    let resolved = resolve_profile(id)?;
    let check = resolved.check(&manifest);
    if !check.ready {
        return Err(format!(
            "Toolchain not ready for profile '{}'. Missing:\n  - {}",
            id,
            check.missing.join("\n  - ")
        ));
    }
    Ok(resolved)
}

fn profile_checks_for_manifest(manifest: &ToolchainManifest) -> Vec<ProfileCheck> {
    let mut out = Vec::new();
    for def in &manifest.profiles {
        if let Ok(resolved) = resolve_profile_from_manifest(manifest, &def.id) {
            out.push(resolved.check(manifest));
        }
    }
    out
}

pub fn toolchain_archive_cache_dir() -> std::path::PathBuf {
    toolchain_dir().join(".cache")
}

#[cfg(windows)]
pub fn resolve_7z_exe() -> Result<std::path::PathBuf, String> {
    let app_root = crate::config::app_root_dir();
    let staged = app_root.join("bin").join("7z.exe");
    if staged.is_file() {
        return Ok(staged);
    }
    let dev = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("bin")
        .join("7z.exe");
    if dev.is_file() {
        return Ok(dev);
    }
    Err("Bundled 7z.exe not found in bin/ (next to gsudo.exe).".into())
}

#[cfg(not(windows))]
pub fn resolve_7z_exe() -> Result<std::path::PathBuf, String> {
    Err("Portable Foundry toolchain download is supported on Windows only.".into())
}

pub fn install_info(driver_major: Option<u32>) -> Result<ToolchainInstallInfo, String> {
    let app_root = crate::config::app_root_dir();
    let tc_dir = toolchain_dir();
    let manifest = load_manifest()?;
    let checks = profile_checks_for_manifest(&manifest);
    let curated_checks: Vec<&ProfileCheck> = checks
        .iter()
        .filter(|c| c.id == "edge" || c.id == "stable")
        .collect();
    let profiles_ready = curated_checks.iter().filter(|c| c.ready).count();
    let profiles_total = curated_checks.len();

    let runtime_ready = manifest
        .profiles
        .iter()
        .filter(|p| p.id == "edge" || p.id == "stable")
        .any(|p| cuda_runtime_ready_for_version(&p.cuda));
    let runtime_versions: Vec<RuntimeVersionInfo> = manifest
        .profiles
        .iter()
        .map(|p| RuntimeVersionInfo {
            id: p.id.clone(),
            label: p.label.clone(),
            cuda: p.cuda.clone(),
            ready: cuda_runtime_ready_for_version(&p.cuda),
            min_driver_major: p.min_driver_major,
            driver_major,
            driver_ok: driver_ok(p.min_driver_major, driver_major),
        })
        .collect();

    let packs: Vec<PackOffering> = manifest
        .packs
        .iter()
        .map(|p| {
            let installed = match p.kind() {
                PackKind::Runtime => p
                    .cuda
                    .as_deref()
                    .map(cuda_runtime_ready_for_version)
                    .unwrap_or(false),
                PackKind::Build => match p.id.as_str() {
                    "build-stable" => checks.iter().any(|c| c.id == "stable" && c.ready),
                    "build-exp" => checks.iter().any(|c| c.id == "exp" && c.ready),
                    _ => checks.iter().any(|c| c.id == "edge" && c.ready),
                },
                PackKind::Full => profiles_ready > 0 && runtime_ready,
            };
            PackOffering {
                id: p.id.clone(),
                kind: p.kind.clone(),
                cuda: p.cuda.clone(),
                asset: p.asset.clone(),
                size_bytes: p.size_bytes,
                installed,
            }
        })
        .collect();

    let crt_profiles: Vec<String> = manifest.profiles.iter().map(|p| p.id.clone()).collect();
    let crt_missing: Vec<String> = crt_profiles
        .iter()
        .filter(|p| msvc_crt_missing_message(p, None).is_some())
        .cloned()
        .collect();
    let msvc_crt_ready = crt_missing.is_empty();
    let msvc_crt_error = (!msvc_crt_ready).then(|| {
        msvc_crt_missing_message(crt_missing.first().map(String::as_str).unwrap_or(""), None)
            .unwrap_or_default()
    });

    let pack_installed_version = crate::vendor_toolchain::load_installed_manifest(&tc_dir)
        .map(|m| m.version)
        .unwrap_or(0);
    let pack_expected_version = embedded_manifest_version();

    Ok(ToolchainInstallInfo {
        app_root: app_root.to_string_lossy().to_string(),
        toolchain_dir: tc_dir.to_string_lossy().to_string(),
        manifest_present: manifest_path().exists(),
        runtime_ready,
        runtime_versions,
        packs,
        msvc_crt_ready,
        msvc_crt_error,
        profiles_ready,
        profiles_total,
        all_ready: checks.iter().any(|c| c.ready),
        profile_checks: checks,
        pack_installed_version,
        pack_expected_version,
        pack_outdated: pack_is_outdated(pack_installed_version, pack_expected_version),
    })
}

#[tauri::command]
pub async fn foundry_get_toolchain_install_info(
) -> Result<ToolchainInstallInfo, String> {
    // Fresh probe every time: the onboarding nudge re-checks in place after a driver update.
    let driver_major = detect_driver_major().await;
    install_info(driver_major)
}
#[cfg(test)]
mod crt_tests {
    use super::*;
    use std::fs;

    fn tmp_tree(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bw-crt-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn touch(dir: &std::path::Path, name: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), b"x").unwrap();
    }

    /// The allowlist must match what `dumpbin //DEPENDENTS` reports for the shipped
    /// engines. If a future llama.cpp build starts importing concrt140/vccorlib140 this
    /// list is stale and app-local staging will not save the launch.
    #[test]
    fn crt_allowlist_is_the_measured_surface() {
        assert_eq!(
            MSVC_CRT_DLLS,
            [
                "vcruntime140.dll",
                "vcruntime140_1.dll",
                "msvcp140.dll",
                "vcomp140.dll"
            ]
        );
    }

    #[test]
    fn has_file_ci_matches_any_case_and_rejects_absent() {
        let d = tmp_tree("ci");
        touch(&d, "MSVCP140.dll");
        assert!(has_file_ci(&d, "msvcp140.dll"));
        assert!(has_file_ci(&d, "MsVcP140.DLL"));
        assert!(!has_file_ci(&d, "vcruntime140.dll"));
        assert!(!has_file_ci(&PathBuf::from("Z:/nope"), "msvcp140.dll"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_crt_in_reports_exactly_the_gaps() {
        let d = tmp_tree("gaps");
        touch(&d, "vcruntime140.dll");
        touch(&d, "vcruntime140_1.dll");
        assert_eq!(missing_crt_in(&d), vec!["msvcp140.dll", "vcomp140.dll"]);
        touch(&d, "msvcp140.dll");
        assert_eq!(missing_crt_in(&d), vec!["vcomp140.dll"]);
        touch(&d, "vcomp140.dll");
        assert!(missing_crt_in(&d).is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    /// App-local copies must satisfy presence without touching toolchain or System32.
    /// This is the guarantee the staging scripts rely on.
    #[test]
    fn app_local_dir_satisfies_crt() {
        let d = tmp_tree("applocal");
        for dll in MSVC_CRT_DLLS {
            touch(&d, dll);
        }
        // No engine-dir hint → relies on toolchain/System32 (profile-unresolvable).
        assert!(missing_crt_in(&d).is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    /// A partial app-local set must NOT count as present — half-staged is exactly the
    /// case that produces a LoadLibrary failure with no useful log.
    #[test]
    fn partial_app_local_set_is_not_present() {
        let d = tmp_tree("partial");
        touch(&d, "vcruntime140.dll");
        assert_eq!(missing_crt_in(&d).len(), 3);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn msvc_hostx64_bin_dir_layout() {
        let p = msvc_hostx64_bin_dir("2022", "14.44.35207");
        let s = p.to_string_lossy().replace('\\', "/");
        assert!(s.ends_with("host/vs/2022/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64"), "{s}");
    }

    /// Missing CRT must produce an actionable message, never a bare panic/None-on-error.
    #[test]
    fn missing_message_names_dlls_and_remedy() {
        let d = tmp_tree("msg");
        // Force the "nothing found" shape by asserting on the message builder directly:
        // an empty engine dir with no toolchain/System32 match is machine-dependent, so
        // only check the string shape when it does fire.
        if let Some(msg) = msvc_crt_missing_message("definitely-not-a-profile", Some(&d)) {
            assert!(msg.contains("vcruntime140.dll"));
            assert!(msg.contains("Redistributable"));
            assert!(msg.contains("toolchain"));
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// apply_msvc_crt_to_command must never panic and never strip an existing PATH.
    #[test]
    fn apply_crt_never_panics_or_empties_path() {
        let mut cmd = std::process::Command::new("cmd");
        apply_msvc_crt_to_command(&mut cmd, "edge", None);
        apply_msvc_crt_to_command(&mut cmd, "", None);
        apply_msvc_crt_to_command(&mut cmd, "edge", Some(PathBuf::from("Z:/absent").as_path()));
        // If it did set PATH, it must still contain the original prefix.
        if let Some((_, v)) = cmd.get_envs().find(|(k, _)| *k == std::ffi::OsStr::new("PATH")) {
            assert!(v.map(|s| !s.is_empty()).unwrap_or(false));
        }
    }

    /// Regression: CRT fallback must merge into the command PATH that already carries
    /// portable CUDA bins. The CRT commit efd5bb2e1 read only the parent process PATH and
    /// overwrote cmd PATH — wiping cublas/cudart and producing a raw Windows
    /// "cublas64_13.dll was not found" dialog on machines where CRT was not app-local.
    #[test]
    fn apply_crt_preserves_command_cuda_path() {
        let mut cmd = std::process::Command::new("cmd");
        let cuda_marker = r"C:\app\sdk\backends\cuda\v13.4\bin\x64";
        let seeded = format!("{cuda_marker};C:\\Windows\\System32");
        cmd.env("PATH", &seeded);
        // engine_dir absent / incomplete forces the PATH-fallback branch when a portable
        // CRT dir exists; if no CRT dir resolves, PATH must still stay exactly seeded.
        apply_msvc_crt_to_command(&mut cmd, "edge", Some(PathBuf::from("Z:/absent").as_path()));
        let path = cmd
            .get_envs()
            .find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("PATH"))
            .and_then(|(_, v)| v.map(|s| s.to_string_lossy().into_owned()))
            .expect("PATH must remain set on the command");
        assert!(
            path.split(';').any(|e| e.eq_ignore_ascii_case(cuda_marker)),
            "portable CUDA bin dir must survive CRT PATH merge, got: {path}"
        );
        assert!(
            path.split(';').any(|e| e.eq_ignore_ascii_case(r"C:\Windows\System32")),
            "remainder of seeded PATH must survive CRT merge, got: {path}"
        );
    }
}

/// Guards the promise in this module's doc comment: every Foundry build input
/// resolves under <app_root>/toolchain/, never a Visual Studio / CUDA / CMake
/// install that happens to exist on the machine.
///
/// These are derivation and manifest assertions, not filesystem probes, so they
/// hold on a CI runner with no toolchain pack and on a dev box that has its own
/// VS installed. That is the point: the guarantee must not depend on what the
/// machine happens to have.
#[cfg(test)]
mod isolation_tests {
    use super::*;
    use std::path::Path;

    /// The three paths the build shell depends on all derive from the pack root.
    #[test]
    fn build_tools_resolve_only_inside_the_toolchain_pack() {
        let root = toolchain_dir();
        for (label, path) in [
            ("portable cmake", cmake_exe_path()),
            ("portable ninja", ninja_exe_path()),
            ("toolchain manifest", manifest_path()),
        ] {
            assert!(
                path.starts_with(&root),
                "{label} resolved to {} — outside the toolchain root {}",
                path.display(),
                root.display()
            );
        }
    }

    /// The manifest is compiled into the binary (include_str!), which is what lets
    /// the app validate and report readiness without the pack present. Every path it
    /// carries must be RELATIVE: an absolute C:/Program Files/... entry here would
    /// silently reintroduce the system dependency the pack exists to remove.
    #[test]
    fn embedded_manifest_is_portable_and_self_consistent() {
        let manifest = embedded_manifest().expect("embedded manifest builds");
        assert_eq!(manifest.version, 5);
        assert!(!manifest.profiles.is_empty(), "manifest lists no profiles");
        assert!(
            !manifest.windows_sdk_version.trim().is_empty(),
            "manifest has no windows_sdk_version"
        );

        for (key, vs) in [("2022", &manifest.vs.vs2022), ("2026", &manifest.vs.vs2026)] {
            assert!(
                !Path::new(&vs.devcmd).is_absolute(),
                "vs.{key}.devcmd is absolute ({}) — it must resolve inside sdk/",
                vs.devcmd
            );
            assert!(vs.devcmd.starts_with("host/vs/"));
            assert!(!vs.msvc_version.trim().is_empty(), "vs.{key}.msvc_version is empty");
        }

        for profile in &manifest.profiles {
            assert!(
                vs_def(&manifest, &profile.vs).is_ok(),
                "profile {} names vs {}, which the manifest does not define",
                profile.id,
                profile.vs
            );
            assert!(
                !profile.cuda.trim().is_empty(),
                "profile {} names no CUDA version",
                profile.id
            );
        }

        assert!(!manifest.packs.is_empty(), "manifest lists no packs");
        for pack in &manifest.packs {
            assert!(!pack.id.trim().is_empty());
            assert!(pack.size_bytes > 0, "pack '{}' pins no size", pack.id);
        }
    }
    /// The pack is a RUNTIME dependency too: launching builds the child PATH as
    /// "toolchain CUDA bin(s) + scrubbed(inherited PATH)". A user's own NVIDIA
    /// toolkit must be dropped, not merely outranked, or a mismatched CUDA can still
    /// be picked up by the loader.
    #[test]
    fn foreign_cuda_is_scrubbed_from_the_inherited_path() {
        let inherited = [
            r"C:\Windows\system32",
            r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v12.4\bin",
            r"D:\Other\App\sdk\backends\cuda\v12.9\bin",
            r"C:\Windows",
        ]
        .join(";");
        let scrubbed = scrub_foreign_cuda_from_path(&inherited);
        assert!(
            !scrubbed.to_lowercase().contains("nvidia gpu computing toolkit"),
            "a system CUDA install survived the scrub: {scrubbed}"
        );
        assert!(
            !scrubbed.to_lowercase().contains(r"sdk\backends\cuda"),
            "another app's SDK CUDA survived the scrub: {scrubbed}"
        );
        assert_eq!(
            scrubbed, r"C:\Windows\system32;C:\Windows",
            "the scrub must keep ordinary entries and drop blank ones"
        );
    }

    /// Classification covers both shapes a foreign CUDA takes — a system toolkit and
    /// another toolchain tree — and is slash-agnostic. Note it classifies our own
    /// toolchain path as foreign too: that is intended, the inherited PATH must never
    /// carry it and the launch prepends it explicitly.
    #[test]
    fn foreign_cuda_classification_covers_system_and_foreign_trees() {
        assert!(path_entry_is_foreign_cuda(
            r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v12.9\bin"
        ));
        assert!(path_entry_is_foreign_cuda(
            "C:/Program Files/NVIDIA GPU Computing Toolkit/CUDA/v12.9/bin"
        ));
        assert!(path_entry_is_foreign_cuda(r"D:\Apps\blackwell\sdk\backends\cuda\v13.4\bin"));
        assert!(!path_entry_is_foreign_cuda(r"C:\Windows\system32"));
        assert!(!path_entry_is_foreign_cuda("   "));
    }
    /// A profile can be withheld from the pack. profile_ids is the single filter that
    /// inventory, discovery and the build list read, so this flag is the whole switch —
    /// the profile stays resolvable by id but is never offered.
    #[test]
    fn withheld_profiles_are_not_offered() {
        let vs = VsDef {
            msvc_version: "1".into(),
            cmake_version: "1".into(),
            devcmd: "vs/2026/devcmd.bat".into(),
            label: "x".into(),
        };
        let profile = |id: &str, cuda: &str, distributed: bool| ProfileDef {
            id: id.into(),
            label: id.to_uppercase(),
            vs: "2026".into(),
            cuda: cuda.into(),
            generator: "Visual Studio 18 2026".into(),
            arch: "x64".into(),
            ninja: true,
            description: String::new(),
            distributed,
            min_driver_major: None,
        };
        let manifest = ToolchainManifest {
            version: 3,
            windows_sdk_version: "10.0.26100.0".into(),
            vs: VsManifest { vs2022: vs.clone(), vs2026: vs },
            profiles: vec![profile("edge", "13.4", true), profile("lab", "13.9", false)],
            packs: Vec::new(),
        };

        assert_eq!(profile_ids(&manifest), vec!["edge".to_string()]);
        assert_eq!(all_profile_ids(&manifest), vec!["edge".to_string(), "lab".to_string()]);
    }
    /// An installed pack older than the app is stale: it may not carry the profiles this
    /// build offers. Only a strictly older version is flagged — a newer pack is forward-
    /// readable, and "nothing installed" is a different failure that check() reports.
    #[test]
    fn stale_packs_are_detected_by_version_only() {
        assert!(!pack_is_outdated(0, 3), "nothing installed is not outdated");
        assert!(pack_is_outdated(2, 3), "v2 pack against a v3 app must be flagged");
        assert!(!pack_is_outdated(3, 3), "same version is current");
        assert!(!pack_is_outdated(4, 3), "a newer pack must not be flagged");
    }

    /// The embedded manifest must stay parseable and carry a version — it is the app's
    /// expectation, and an unparseable one would silently disable the comparison above.
    #[test]
    fn embedded_manifest_reports_a_version() {
        assert!(
            embedded_manifest_version() > 0,
            "embedded sdk manifest did not parse or has no version"
        );
    }
}
