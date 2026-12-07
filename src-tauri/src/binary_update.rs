//! Release updates — App `.7z` / Full NSIS, and per-provider runtime packs via download_manager.
//! Provider packs land in portable `runtime/{id}/{profile}/` (same tree as Full Bundle).

use serde::{Deserialize, Serialize};
use std::path::Path;
#[cfg(debug_assertions)]
use std::sync::Mutex;
use tauri::Manager;

#[cfg(debug_assertions)]
static DEV_UPDATE_VERSION_OVERRIDE: Mutex<Option<String>> = Mutex::new(None);

/// Version used for GitHub update comparison — real package version unless dev override is set.
fn effective_update_version(app_handle: &tauri::AppHandle) -> String {
    #[cfg(debug_assertions)]
    if let Ok(guard) = DEV_UPDATE_VERSION_OVERRIDE.lock() {
        if let Some(v) = guard.as_ref() {
            return v.clone();
        }
    }
    app_handle.package_info().version.to_string()
}

#[cfg(debug_assertions)]
fn decrement_patch_version(version: &str) -> Option<String> {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() < 3 {
        return None;
    }
    let major: u32 = parts[0].parse().ok()?;
    let minor: u32 = parts[1].parse().ok()?;
    let patch: u32 = parts[2].parse().ok()?;
    if patch == 0 {
        return None;
    }
    Some(format!("{major}.{minor}.{}", patch - 1))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevUpdateVersionOverrideStatus {
    pub enabled: bool,
    pub real_version: String,
    pub effective_version: String,
    pub override_version: Option<String>,
}

fn dev_update_override_status(app_handle: &tauri::AppHandle) -> DevUpdateVersionOverrideStatus {
    let real_version = app_handle.package_info().version.to_string();
    #[cfg(debug_assertions)]
    let override_version = DEV_UPDATE_VERSION_OVERRIDE
        .lock()
        .ok()
        .and_then(|g| g.clone());
    #[cfg(not(debug_assertions))]
    let override_version: Option<String> = None;
    let effective_version = override_version
        .clone()
        .unwrap_or_else(|| real_version.clone());
    DevUpdateVersionOverrideStatus {
        enabled: override_version.is_some(),
        real_version,
        effective_version,
        override_version,
    }
}

#[tauri::command]
pub fn get_dev_update_version_override(
    app_handle: tauri::AppHandle,
) -> DevUpdateVersionOverrideStatus {
    dev_update_override_status(&app_handle)
}

/// Dev-only: pretend the app is on `version` for update checks (`null` clears).
#[cfg_attr(not(debug_assertions), allow(unused_variables))]
#[tauri::command]
pub fn set_dev_update_version_override(version: Option<String>) -> Result<(), String> {
    #[cfg(not(debug_assertions))]
    return Err("Dev update version override is only available in debug builds".into());
    #[cfg(debug_assertions)]
    {
        let mut guard = DEV_UPDATE_VERSION_OVERRIDE
            .lock()
            .map_err(|e| format!("Lock failed: {e}"))?;
        *guard = version
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Ok(())
    }
}

/// Dev-only: toggle fake version one patch behind real (for updater UI testing).
#[cfg_attr(not(debug_assertions), allow(unused_variables))]
#[tauri::command]
pub fn toggle_dev_update_version_fake(
    app_handle: tauri::AppHandle,
) -> Result<DevUpdateVersionOverrideStatus, String> {
    #[cfg(not(debug_assertions))]
    return Err("Dev update version override is only available in debug builds".into());
    #[cfg(debug_assertions)]
    {
        let real_version = app_handle.package_info().version.to_string();
        let mut guard = DEV_UPDATE_VERSION_OVERRIDE
            .lock()
            .map_err(|e| format!("Lock failed: {e}"))?;
        if guard.is_some() {
            *guard = None;
        } else {
            let fake = decrement_patch_version(&real_version)
                .ok_or_else(|| format!("Cannot decrement patch for version {real_version}"))?;
            *guard = Some(fake);
        }
        drop(guard);
        Ok(dev_update_override_status(&app_handle))
    }
}

/// Runtime package version (same source as updater `current_version` / PE identity).
/// Prefer this over Vite `__TAURI_VERSION__` so header and UPDATES never desync.
#[tauri::command]
pub fn get_app_package_version(app_handle: tauri::AppHandle) -> String {
    app_handle.package_info().version.to_string()
}

/// Which source this binary was actually built from.
///
/// The version string cannot answer that: `majestic bump` rewrites the version in four
/// files without necessarily making a commit, so two different builds can legitimately
/// share a version. Baked by `build.rs` at compile time.
#[derive(Debug, Clone, Serialize)]
pub struct BuildProvenance {
    pub git_sha: String,
    pub git_branch: String,
    /// True when the bytes came from a working tree no commit describes.
    pub git_dirty: bool,
    pub app_version: String,
}

#[tauri::command]
pub fn get_build_provenance(app_handle: tauri::AppHandle) -> BuildProvenance {
    BuildProvenance {
        git_sha: env!("BLACKWELL_GIT_SHA").to_string(),
        git_branch: env!("BLACKWELL_GIT_BRANCH").to_string(),
        git_dirty: env!("BLACKWELL_GIT_DIRTY") == "dirty",
        app_version: app_handle.package_info().version.to_string(),
    }
}

/// Feature flag: set to true to enable binary update checks via GitHub API.
/// Keep in sync with `BINARY_UPDATES_ENABLED` in `src/lib/foundry_constants.ts`.
pub const BINARY_UPDATES_ENABLED: bool = true;

/// `Deserialize` for the `ipc_contract` key probe (see `StackEntry`).
///
/// `rename_all` matches its siblings (`StartupUpdateStatus`, `ProviderBinaryUpdates`)
/// and the frontend, which already reads `currentVersion` / `releaseNotes`. Without
/// it the struct emitted `current_version` / `release_notes` while the TS interface
/// declared the camelCase pair, so both fields were permanently `undefined`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInfo {
    pub available: bool,
    pub version: String,
    pub current_version: String,
    pub release_notes: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderBinaryUpdates {
    pub provider_id: String,
    pub updates: Vec<BinaryUpdateInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupUpdateStatus {
    pub app_update: AppUpdateInfo,
    pub update_offerings: crate::github_releases::UpdateOfferings,
    pub binary_updates: Vec<ProviderBinaryUpdates>,
}

/// Profile metadata for display in UI.
const PROFILES: &[(&str, &str)] = &[
    ("edge", "Edge (VS2026 + CUDA 13.4)"),
    ("stable", "Stable (VS2022 + CUDA 12.9)"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinaryUpdateInfo {
    pub profile: String,
    pub profile_label: String,
    pub installed_version: Option<String>,
    pub latest_version: String,
    pub available: bool,
    /// True when a CORE_/PLUGIN_ (or legacy) pack exists on recent releases.
    #[serde(default)]
    pub pack_available: bool,
    /// Engine pack size in bytes (0 when no pack is published).
    #[serde(default)]
    pub pack_size_bytes: u64,
    /// CUDA version this profile runs on (drives runtime pack selection).
    #[serde(default)]
    pub cuda: Option<String>,
}

fn norm_release_version(v: &str) -> String {
    v.trim().trim_start_matches('v').trim().to_string()
}

/// Commit sha carried by any version shape we produce:
/// `0.7.0-dev (d327bf1f)`, `b11870-74bca395`, `519 (635cdd5)`.
fn version_commit(v: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for token in v.split(|c: char| !c.is_ascii_hexdigit()) {
        if token.len() >= 7
            && token.chars().any(|c| c.is_ascii_digit())
            && token.chars().any(|c| c.is_ascii_alphabetic())
        {
            found = Some(token.to_ascii_lowercase());
        }
    }
    found
}

/// Build number from `b11870-...`; bundled semver strings have none.
fn version_build_number(v: &str) -> Option<u64> {
    let t = v.trim();
    // `b11870-74bca395` (sidecar / pack names)
    let bare = t.strip_prefix('b').unwrap_or(t);
    let digits: String = bare.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 3 {
        return digits.parse().ok();
    }
    // `0.7.0-dev (build 11870)` (probed server line)
    if let Some(pos) = t.find("build ") {
        let digits: String = t[pos + 6..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if digits.len() >= 3 {
            return digits.parse().ok();
        }
    }
    None
}

/// True only when the published pack is genuinely newer than what is installed. A local build
/// of a different (newer) commit must not advertise the older pack as an update.
fn is_newer_pack(installed: &str, latest: &str) -> bool {
    if norm_release_version(installed) == norm_release_version(latest) {
        return false;
    }
    let same_commit = match (version_commit(installed), version_commit(latest)) {
        (Some(a), Some(b)) => a == b || a.starts_with(&b) || b.starts_with(&a),
        _ => false,
    };
    if same_commit {
        return false;
    }
    match (version_build_number(installed), version_build_number(latest)) {
        (Some(i), Some(l)) => l > i,
        _ => true,
    }
}

/// Human label for a published engine pack: `0.8.0-dev (build 12017)` — the shape the ENGINE
/// page already renders (`engineVersionParts`). Falls back to the build id when upstream
/// prints no semver.
fn engine_display_version(llama_version: &str, build: &str) -> String {
    let version = llama_version.trim();
    if version.is_empty() {
        return build.to_string();
    }
    match version_build_number(build) {
        Some(n) => format!("{version} (build {n})"),
        None => version.to_string(),
    }
}

fn is_placeholder_install_version(v: &str) -> bool {
    // Single authoritative list lives in engine_build_info.
    crate::engine_build_info::is_placeholder_build_version(v)
}

/// True when this provider can ship a GitHub CORE_/PLUGIN_ pack.
/// Core engines always; optional plugins only when listed in plugins.json.
/// Custom Foundry providers (e.g. DS4) with git_url but no catalog row → no GitHub calls.
pub fn is_pack_update_eligible(provider_id: &str) -> bool {
    if crate::github_releases::is_core_engine_provider(provider_id) {
        return true;
    }
    crate::plugin_catalog::load_catalog_file()
        .map(|c| c.plugins.iter().any(|p| p.id == provider_id))
        .unwrap_or(false)
}

/// Local-only ids that may receive pack update checks (no network).
#[tauri::command]
pub fn get_pack_update_provider_ids() -> Vec<String> {
    let mut ids = vec![crate::config::DEFAULT_PROVIDER_ID.to_string()];
    if let Ok(cat) = crate::plugin_catalog::load_catalog_file() {
        for p in cat.plugins {
            if !ids.iter().any(|id| id == &p.id) {
                ids.push(p.id);
            }
        }
    }
    ids
}

/// Read the `engines` channel manifest for pack availability.
/// `available` = **update** for an installed profile whose build differs from the published
/// one — not "a pack exists" (that would forever light the header badge).
/// `force`: bypass the manifest TTL (Updates page Refresh).
#[tauri::command]
pub async fn check_binary_updates(
    app_handle: tauri::AppHandle,
    provider_id: String,
    force: Option<bool>,
) -> Result<Vec<BinaryUpdateInfo>, String> {
    if !BINARY_UPDATES_ENABLED {
        log::debug!(
            "[binary-update] Update checks disabled (feature flag off). Skipping for '{}'.",
            provider_id
        );
        return Ok(Vec::new());
    }

    if !is_pack_update_eligible(&provider_id) {
        if cfg!(debug_assertions) {
            log::info!(
                "[binary-update] SKIP GitHub pack check for '{provider_id}' (not core and not in plugins catalog)"
            );
        }
        return Ok(Vec::new());
    }

    let force = force.unwrap_or(false);
    if cfg!(debug_assertions) {
        log::info!(
            "[binary-update] check_binary_updates engine={provider_id} force={force}"
        );
    }

    let provider = {
        let ctx = app_handle.state::<crate::engine::AppContext>();
        let cfg = ctx.config.lock().map_err(|e| e.to_string())?;
        cfg.providers.iter().find(|p| p.id == provider_id).cloned()
    };

    let manifest = crate::github_releases::fetch_engine_manifest(force).await?;
    let mut results = Vec::new();

    for &(profile, label) in PROFILES {
        let has_binary = provider
            .as_ref()
            .map(|p| {
                let inv = p.inventory_per_env.get(profile);
                p.binary_path_per_env
                    .get(profile)
                    .or_else(|| inv.and_then(|i| i.catalog.as_ref()).map(|e| &e.path))
                    .or_else(|| inv.and_then(|i| i.bundled.as_ref()).map(|e| &e.path))
                    .or_else(|| inv.and_then(|i| i.foundry.as_ref()).map(|e| &e.path))
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
            })
            .unwrap_or(false);

        // Engine identity is the build, never a release/tag label: the installed side is the
        // probed build-info (`bNNNNN-sha`), the published side is the engines-channel build.
        let installed_version = provider
            .as_ref()
            .and_then(|p| p.build_info_per_env.get(profile).map(|b| b.version.clone()));

        // Offer whatever the engines channel publishes for this profile. Engines are independent
        // of app builds: a pack shipped on its own is offered and installed immediately.
        let entry = manifest.entry(&provider_id, profile);
        let (pack_available, latest_build, pack_size_bytes, cuda) = match entry {
            Some(e) => (true, e.build.clone(), e.size_bytes, Some(e.cuda.clone())),
            None => (
                false,
                String::new(),
                0,
                crate::foundry_toolchain::cuda_version_for_binary_profile(profile),
            ),
        };

        // Header/CONFIG badges: only real versioned upgrades of something already installed.
        // Comparison runs on the machine identity (build id), display uses llama's version.
        let available = pack_available
            && has_binary
            && installed_version
                .as_ref()
                .map(|v| !is_placeholder_install_version(v))
                .unwrap_or(false)
            && installed_version
                .as_ref()
                .is_some_and(|inst| is_newer_pack(inst, &latest_build));

        let latest_version = match entry {
            Some(e) => engine_display_version(&e.version, &e.build),
            None => String::new(),
        };

        // Always return both profiles for UI (core may be NSIS-only with no separate pack).
        results.push(BinaryUpdateInfo {
            profile: profile.to_string(),
            profile_label: label.to_string(),
            installed_version,
            latest_version,
            available,
            pack_available,
            pack_size_bytes,
            cuda,
        });
    }

    Ok(results)
}

/// Enqueue the profile's CUDA runtime pack when it is missing, before/alongside the engine pack.
async fn queue_missing_runtime_pack(
    app_handle: &tauri::AppHandle,
    manager: &std::sync::Arc<tokio::sync::RwLock<crate::download_manager::DownloadManager>>,
    provider_id: &str,
    profile: &str,
) {
    let cuda = match crate::github_releases::fetch_engine_manifest(false).await {
        Ok(m) => m.entry(provider_id, profile).map(|e| e.cuda.clone()),
        Err(_) => None,
    }
    .or_else(|| crate::engine_packs::engine_pack(provider_id, profile).map(|p| p.cuda.clone()));

    let Some(cuda) = cuda else {
        return;
    };
    if crate::foundry_toolchain::cuda_runtime_ready_for_version(&cuda) {
        return;
    }
    let runtime = format!("runtime-{cuda}");
    if crate::vendor_toolchain::resolve_pack_request(&runtime, None, None).is_err() {
        log::warn!("[binary-update] no runtime pack '{runtime}' for {provider_id}/{profile}");
        return;
    }
    let mut dm = manager.write().await;
    dm.set_app_handle(app_handle.clone());
    let res = dm
        .start_toolchain_download(Some(runtime.clone()), None, None, std::sync::Arc::clone(manager))
        .await;
    drop(dm);
    match res {
        Ok(tid) => {
            log::info!(
                "[binary-update] queued {runtime} before installing {provider_id}/{profile}"
            );
            crate::ipc_emit::emit_guarded(
                app_handle,
                "download-event",
                serde_json::json!({
                    "type": "queued",
                    "taskId": tid,
                    "taskKind": "toolchain",
                }),
            );
        }
        Err(e) => log::warn!("[binary-update] could not queue {runtime}: {e}"),
    }
}

/// Enqueue provider pack download through the shared download manager (resume + 7z extract).
#[tauri::command]
/// `runtime_only`: caller only needs the missing CUDA runtime (engine already installed).
pub async fn download_binary_update(
    app_handle: tauri::AppHandle,
    manager: tauri::State<'_, std::sync::Arc<tokio::sync::RwLock<crate::download_manager::DownloadManager>>>,
    provider_id: String,
    profile: String,
    runtime_only: Option<bool>,
) -> Result<String, String> {
    if !BINARY_UPDATES_ENABLED {
        return Err("Binary updates are disabled".to_string());
    }

    // Refuse if this provider already has a running engine (file locks on Windows).
    {
        let ctx = app_handle.state::<crate::engine::AppContext>();
        let stack = ctx.stack.lock().await;
        if stack.provider_has_active_engine(&provider_id) {
            return Err(format!(
                "Stop the running {provider_id} engine before updating profile '{profile}'."
            ));
        }
    }

    // An engine pack installed without its CUDA runtime extracts an engine that cannot start.
    // Queue the runtime pack first; both downloads resume and install independently.
    queue_missing_runtime_pack(&app_handle, &manager, &provider_id, &profile).await;
    if runtime_only.unwrap_or(false) {
        // The caller only needs the runtime (engine already installed) — skip the pack download.
        return Ok("runtime".to_string());
    }

    crate::ipc_emit::emit_guarded(
        &app_handle,
        "binary-update:download-start",
        &BinaryUpdateEvent {
            provider_id: provider_id.clone(),
            profile: profile.clone(),
            status: "downloading".to_string(),
            message: format!("Downloading {provider_id}/{profile} engine pack…"),
        },
    );

    let mut dm = manager.write().await;
    let task_id = dm
        .start_provider_pack_download(
            app_handle.clone(),
            provider_id,
            profile,
            std::sync::Arc::clone(&*manager),
        )
        .await?;
    drop(dm);

    crate::ipc_emit::emit_guarded(
        &app_handle,
        "download-event",
        serde_json::json!({
            "type": "queued",
            "taskId": task_id,
            "taskKind": "provider",
        }),
    );

    Ok(task_id)
}

/// After 7z extract: activate catalog path and record the engine build (download stamp).
///
/// Core: does **not** overwrite NSIS bundled inventory (pack lives under `runtime-catalog/`).
/// Plugins: catalog install is the runtime/ tree; the authoritative identity is build-info
/// (probed after activation), the recorded stamp is what the UPDATES comparison reads.
pub fn activate_provider_pack(
    app_handle: &tauri::AppHandle,
    provider_id: &str,
    profile: &str,
    server_exe: &Path,
    release_tag: &str,
    probed_info: Option<crate::types::BuildInfo>,
) -> Result<(), String> {
    // Must match managed type in main.rs: Arc<Mutex<AppConfig>> (not bare Mutex).
    let cfg_state =
        app_handle.state::<std::sync::Arc<std::sync::Mutex<crate::config::AppConfig>>>();
    let mut cfg = cfg_state
        .lock()
        .map_err(|e| format!("Failed to lock config: {e}"))?;

    let mut refreshed = false;
    if cfg.providers.iter().all(|p| p.id != provider_id) {
        crate::config::refresh_providers_from_disk(&mut cfg);
        refreshed = true;
    }

    if let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == provider_id) {
        let tag = release_tag.trim().to_string();

        // Download stamp for the UPDATES comparison (engine build id). The authoritative
        // identity is still build-info, which is probed from the binary after activation.
        provider
            .downloaded_version_per_env
            .insert(profile.to_string(), tag.clone());

        // Build catalog info from the probed binary (or mtime placeholder if probe failed).
        let base_info = probed_info.unwrap_or_else(|| {
            let build_date = std::fs::metadata(server_exe)
                .ok()
                .and_then(|m| m.modified().ok())
                .map(|mt| {
                    chrono::DateTime::<chrono::Local>::from(mt)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| "unknown".to_string());
            crate::types::BuildInfo {
                version: "catalog".to_string(),
                build_date,
                cuda_version: None,
                cuda_architectures: None,
            }
        });
        let catalog_info =
            crate::engine_utils::enrich_build_info_cuda_arch(base_info, &provider.build_profile);

        let prev_active_build = provider
            .build_info_per_env
            .get(profile)
            .and_then(|b| crate::profile_binaries::version_build_number(&b.version));

        // Upsert inv.catalog unconditionally (first-time pack download has inv.catalog == None).
        let inv = provider
            .inventory_per_env
            .entry(profile.to_string())
            .or_default();
        inv.catalog = Some(crate::types::BinaryEntry {
            path: crate::config::to_relative_path(server_exe),
            info: Some(catalog_info.clone()),
        });

        // Auto-activate catalog when the downloaded pack is at least as new as the active build.
        let new_build = crate::profile_binaries::version_build_number(&catalog_info.version);
        let should_activate = match (new_build, prev_active_build) {
            (Some(new_b), Some(cur_b)) => new_b >= cur_b,
            (Some(_), None) => true,
            (None, None) => !provider.binary_source_per_env.contains_key(profile),
            (None, Some(_)) => false,
        };
        if should_activate {
            provider.binary_source_per_env.insert(
                profile.to_string(),
                crate::profile_binaries::SOURCE_CATALOG.to_string(),
            );
        }

        crate::profile_binaries::resolve_after_source_change(provider);

        log::info!(
            "[binary-update] Registered catalog {} [{}]: {} (product tag: {})",
            provider_id,
            profile,
            server_exe.display(),
            release_tag
        );
    } else if refreshed {
        log::warn!(
            "[binary-update] Provider '{provider_id}' pack extracted but not activated — restart app or reload providers"
        );
    } else {
        log::warn!(
            "[binary-update] Provider '{provider_id}' not in live config after pack extract"
        );
    }

    crate::config::persist_user_providers_meta(&cfg.providers)
        .map_err(|e| format!("Failed to persist provider meta after update: {e}"))?;

    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct BinaryUpdateEvent {
    pub provider_id: String,
    pub profile: String,
    pub status: String,
    pub message: String,
}

#[tauri::command]
pub async fn get_plugin_catalog(
    app_handle: tauri::AppHandle,
    force: Option<bool>,
) -> Result<crate::plugin_catalog::PluginCatalogResponse, String> {
    let providers = {
        let ctx = app_handle.state::<crate::engine::AppContext>();
        let cfg = ctx.config.lock().map_err(|e| e.to_string())?;
        cfg.providers.clone()
    };
    crate::plugin_catalog::build_plugin_catalog(&providers, force.unwrap_or(false)).await
}


#[tauri::command]
pub fn get_profile_labels() -> Vec<serde_json::Value> {
    PROFILES
        .iter()
        .map(|(id, label)| serde_json::json!({ "id": id, "label": label }))
        .collect()
}

fn offerings_to_legacy_app_update(offerings: &crate::github_releases::UpdateOfferings) -> AppUpdateInfo {
    let pick = if offerings.app_only.available {
        &offerings.app_only
    } else if offerings.full_bundle.available {
        &offerings.full_bundle
    } else {
        return AppUpdateInfo {
            available: false,
            version: offerings.current_version.clone(),
            current_version: offerings.current_version.clone(),
            release_notes: None,
        };
    };
    AppUpdateInfo {
        available: true,
        version: pick.version.clone(),
        current_version: offerings.current_version.clone(),
        release_notes: pick.release_notes.clone(),
    }
}

fn empty_update_offerings(current_version: String) -> crate::github_releases::UpdateOfferings {
    crate::github_releases::UpdateOfferings {
        current_version: current_version.clone(),
        engines_available: crate::profile_binaries::launch_engines_available(),
        app_only: crate::github_releases::UpdateChannelOffering {
            channel: crate::github_releases::CHANNEL_APP_ONLY.to_string(),
            available: false,
            version: String::new(),
            tag: String::new(),
            size_bytes: 0,
            label: "App update".to_string(),
            summary: "Portable UI + templates (~few MB) - keeps your engines".to_string(),
            release_notes: None,
        },
        full_bundle: crate::github_releases::UpdateChannelOffering {
            channel: crate::github_releases::CHANNEL_FULL_BUNDLE.to_string(),
            available: false,
            version: String::new(),
            tag: String::new(),
            size_bytes: 0,
            label: "Full install".to_string(),
            summary: "Setup: app + pre-built CUDA engines — first install or engine refresh"
                .to_string(),
            release_notes: None,
        },
        recommended: "none".to_string(),
        any_available: false,
    }
}

async fn resolve_update_offerings(
    app_handle: &tauri::AppHandle,
    force: bool,
) -> Result<crate::github_releases::UpdateOfferings, String> {
    let current_version = effective_update_version(app_handle);
    if !BINARY_UPDATES_ENABLED {
        return Ok(empty_update_offerings(current_version));
    }
    crate::github_releases::fetch_update_offerings_ex(&current_version, force)
        .await
        .map_err(|e| {
            log::warn!("[app-update] {e}");
            e
        })
}

/// Dual-channel update offerings (App-Only + Full Bundle).
#[tauri::command]
pub async fn get_update_offerings(
    app_handle: tauri::AppHandle,
    force: Option<bool>,
) -> Result<crate::github_releases::UpdateOfferings, String> {
    resolve_update_offerings(&app_handle, force.unwrap_or(false)).await
}


/// Legacy single-channel check — maps to recommended offering.
#[tauri::command]
pub async fn check_app_update(app_handle: tauri::AppHandle) -> Result<AppUpdateInfo, String> {
    let offerings = resolve_update_offerings(&app_handle, false).await?;
    Ok(offerings_to_legacy_app_update(&offerings))
}

/// Enqueue App `.7z` or Full Bundle NSIS download (`channel`: `app_only` | `full_bundle`).
#[tauri::command]
pub async fn install_app_update(
    app_handle: tauri::AppHandle,
    manager: tauri::State<'_, std::sync::Arc<tokio::sync::RwLock<crate::download_manager::DownloadManager>>>,
    channel: Option<String>,
) -> Result<String, String> {
    if !BINARY_UPDATES_ENABLED {
        return Err("App updates are disabled".to_string());
    }

    let current_version = effective_update_version(&app_handle);
    let offerings = crate::github_releases::fetch_update_offerings(&current_version).await?;
    let channel_key = channel.unwrap_or_else(|| offerings.recommended.clone());
    if channel_key == "none" {
        return Err("No update available for this channel".to_string());
    }

    let mut dm = manager.write().await;
    let task_id = dm
        .start_app_update_download(
            app_handle.clone(),
            channel_key,
            current_version,
            std::sync::Arc::clone(&*manager),
        )
        .await?;
    drop(dm);

    crate::ipc_emit::emit_guarded(
        &app_handle,
        "download-event",
        serde_json::json!({
            "type": "queued",
            "taskId": task_id,
            "taskKind": "app",
        }),
    );

    Ok(task_id)
}

fn empty_startup_status(current_version: String) -> StartupUpdateStatus {
    StartupUpdateStatus {
        app_update: AppUpdateInfo {
            available: false,
            version: String::new(),
            current_version: current_version.clone(),
            release_notes: None,
        },
        update_offerings: empty_update_offerings(current_version),
        binary_updates: Vec::new(),
    }
}

// Dev builds: the #[cfg(debug_assertions)] gate below returns unconditionally,
// so the check body is intentionally unreachable there — DEV restarts must not
// auto-hit the GitHub API (60 req/h unauthenticated per IP).
#[allow(unreachable_code)]
#[tauri::command]
pub async fn get_startup_updates(app_handle: tauri::AppHandle) -> Result<StartupUpdateStatus, String> {
    let current_version = app_handle.package_info().version.to_string();
    if !BINARY_UPDATES_ENABLED {
        log::debug!("[binary-update] All update checks disabled (feature flag off). Returning empty results.");
        return Ok(empty_startup_status(current_version));
    }
    // DEV builds restart/rebuild many times per day — the auto startup check would
    // burn GitHub API budget (60 req/h unauthenticated per IP). Explicit checks stay
    // available: Updates page, header refresh, dev version-override tools.
    #[cfg(debug_assertions)]
    {
        log::info!("[startup-updates] DEV build — skipping auto startup update check");
        return Ok(empty_startup_status(current_version));
    }

    let offerings_future = resolve_update_offerings(&app_handle, false);
    let catalog_future = async {
        let providers = {
            let ctx = app_handle.state::<crate::engine::AppContext>();
            let cfg = ctx.config.lock().map_err(|e| e.to_string())?;
            cfg.providers.clone()
        };
        crate::plugin_catalog::build_plugin_catalog(&providers, false).await
    };

    let (offerings_result, catalog_result) = tokio::join!(offerings_future, catalog_future);

    let update_offerings = match offerings_result {
        Ok(o) => o,
        Err(e) => {
            log::warn!("[startup-updates] Update offerings check failed: {e}");
            empty_update_offerings(app_handle.package_info().version.to_string())
        }
    };
    let app_update = offerings_to_legacy_app_update(&update_offerings);

    let mut binary_updates = Vec::new();

    match check_binary_updates(
        app_handle.clone(),
        crate::config::DEFAULT_PROVIDER_ID.to_string(),
        Some(false),
    )
    .await
    {
        Ok(updates) if !updates.is_empty() => {
            binary_updates.push(ProviderBinaryUpdates {
                provider_id: crate::config::DEFAULT_PROVIDER_ID.to_string(),
                updates,
            });
        }
        Ok(_) => {}
        Err(e) => log::warn!("[startup-updates] Binary check failed for ggml-master: {e}"),
    }

    // Only installed plugins with a newer pack — do not badge "not installed yet" catalog rows.
    if let Ok(catalog) = catalog_result {
        for plugin in &catalog.plugins {
            let pending: Vec<BinaryUpdateInfo> = plugin
                .profiles
                .iter()
                .filter(|r| r.update_available)
                .map(|r| BinaryUpdateInfo {
                    profile: r.profile.clone(),
                    profile_label: r.profile_label.clone(),
                    installed_version: r.installed_version.clone(),
                    latest_version: r.pack_version.trim_start_matches('v').to_string(),
                    available: true,
                    pack_available: r.pack_available,
                    pack_size_bytes: 0,
                    cuda: crate::foundry_toolchain::cuda_version_for_binary_profile(&r.profile),
                })
                .collect();
            if !pending.is_empty() {
                binary_updates.push(ProviderBinaryUpdates {
                    provider_id: plugin.id.clone(),
                    updates: pending,
                });
            }
        }
    }

    Ok(StartupUpdateStatus {
        app_update,
        update_offerings,
        binary_updates,
    })
}

#[tauri::command]
pub async fn revert_binary_to_bundled(
    app_handle: tauri::AppHandle,
    provider_id: String,
    profile: String,
) -> Result<(), String> {
    let cfg_state =
        app_handle.state::<std::sync::Arc<std::sync::Mutex<crate::config::AppConfig>>>();
    let mut cfg = cfg_state
        .lock()
        .map_err(|e| format!("Failed to lock config: {e}"))?;

    if let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == provider_id) {
        // Switch active launch to NSIS bundled; keep catalog overlay on disk + product tag
        // so the Catalog row remains USE-able.
        crate::profile_binaries::activate_profile_source(
            provider,
            &profile,
            crate::profile_binaries::SOURCE_BUNDLED,
        )?;

        log::info!(
            "[binary-update] Active binary for {provider_id} [{profile}] → bundled (catalog overlay kept if present)"
        );
    } else {
        return Err(format!("Provider '{provider_id}' not found in config"));
    }

    crate::config::persist_user_providers_meta(&cfg.providers)
        .map_err(|e| format!("Failed to persist after revert: {e}"))?;

    Ok(())
}
#[cfg(test)]
mod version_tests {
    use super::{engine_display_version, is_newer_pack};

    #[test]
    fn same_commit_is_not_an_update() {
        assert!(!is_newer_pack("0.7.0-dev (d327bf1f)", "b11869-d327bf1f"));
    }

    #[test]
    fn local_build_of_a_newer_commit_is_not_downgraded() {
        assert!(!is_newer_pack("b11887-6050b467", "b11870-74bca395"));
    }

    #[test]
    fn newer_pack_is_an_update() {
        assert!(is_newer_pack("b11800-6abcdef", "b11870-74bca395"));
    }

    #[test]
    fn probed_version_and_channel_build_compare_by_build_number() {
        assert!(!is_newer_pack("0.8.0-dev (build 12017)", "b12017-5047748f"));
        assert!(is_newer_pack("0.8.0-dev (build 12017)", "b12187-5047748f"));
        assert!(!is_newer_pack("0.9.0-dev (build 12187)", "b12017-5047748f"));
    }

    #[test]
    fn engine_display_keeps_the_llama_name() {
        assert_eq!(
            engine_display_version("0.8.0-dev", "b12017-5047748f"),
            "0.8.0-dev (build 12017)"
        );
        // Forks that print no semver keep the machine identity.
        assert_eq!(
            engine_display_version("", "b12017-5047748f"),
            "b12017-5047748f"
        );
    }
}
