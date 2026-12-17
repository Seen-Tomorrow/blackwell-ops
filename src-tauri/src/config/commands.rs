//! App-config load/save, provider reorder, and reset/setup commands.

use crate::config::*;
// ── Config Loading ───────────────────────────────────────────────────

/// Internal: Load config with bundled path resolution (called from setup).
pub fn load_config_with_app(_app_handle: &tauri::AppHandle) -> AppConfig {
    let (cfg, persist_defaults) = load_or_fresh_config();
    if persist_defaults {
        let mut to_persist = cfg.clone();
        if let Err(e) = save_config(&mut to_persist) {
            log::warn!("[config] Failed to persist default app_config.json: {}", e);
        } else {
            log::info!("[config] Created default app_config.json with model path '{}'", DEFAULT_MODEL_PATH_REL);
        }
    }
    build_config_with_providers_full(cfg)
}

/// Load config from disk (no app handle needed).
pub fn load_config() -> AppConfig {
    let (cfg, persist_defaults) = load_or_fresh_config();
    if persist_defaults {
        let mut to_persist = cfg.clone();
        if let Err(e) = save_config(&mut to_persist) {
            log::warn!("[config] Failed to persist default app_config.json: {}", e);
        }
    }
    build_config_with_providers_full(cfg)
}


#[tauri::command]
pub async fn reorder_provider(
    provider_id: String,
    direction: i32,
    app: tauri::State<'_, crate::engine::AppContext>,
) -> Result<(), String> {
    let orders: Vec<(String, i32)> = {
        let mut cfg = app.config.lock().map_err(|e| e.to_string())?;
        let idx = cfg
            .providers
            .iter()
            .position(|p| p.id == provider_id)
            .ok_or("Provider not found")?;
        let new_idx = (idx as i32).saturating_add(direction) as usize;
        if new_idx >= cfg.providers.len() {
            return Ok(());
        }
        cfg.providers.swap(idx, new_idx);
        for (i, p) in cfg.providers.iter_mut().enumerate() {
            p.display_order = i as i32;
        }
        cfg.providers
            .iter()
            .map(|p| (p.id.clone(), p.display_order))
            .collect()
    };
    tokio::task::spawn_blocking(move || {
        let mut metas = load_user_providers_meta();
        for m in &mut metas {
            if let Some((_, ord)) = orders.iter().find(|(id, _)| id == &m.id) {
                m.display_order = *ord;
            }
        }
        save_user_providers_meta(metas)
    })
    .await
    .map_err(|e| format!("reorder_provider task panicked: {e}"))??;
    Ok(())
}

#[tauri::command]
pub async fn reset_param_to_template(
    provider_id: String,
    param_key: String,
) -> Result<crate::types::UserEditedTemplateParam, String> {
    tokio::task::spawn_blocking(move || {
        // Load provider from disk to get template_type (auto-detect from ID if empty)
        let metas = load_user_providers_meta();
        let meta = metas.iter().find(|m| m.id == provider_id);
        let template_type = resolve_template_type(&provider_id, meta.map(|m| &m.template_type));

        let Some(template_key) = template_key_for_type(&template_type) else {
            return Err(format!(
                "No provider default config for type '{}' — cannot restore param",
                template_type
            ));
        };

        let template =
            crate::templates::load_provider_defaults(&template_key).ok_or("Unknown provider")?;
        let order = template
            .params
            .iter()
            .position(|p| p.key == param_key)
            .ok_or_else(|| format!("Param '{}' not found in template", param_key))?
            as i32;

        let tp = template.params.iter().find(|p| p.key == param_key).unwrap();
        Ok(user_edited_param_from_template(tp, order))
    })
    .await
    .map_err(|e| format!("reset_param_to_template task panicked: {e}"))?
}

/// Dev/testing: reset first-run fields (model paths → default `models/`), clear GGUF cache,
/// re-discover bundled providers, persist, and sync in-memory config (webview reload ≠ Rust restart).
#[tauri::command]
pub async fn dev_reset_first_run(
    config: tauri::State<'_, std::sync::Arc<std::sync::Mutex<AppConfig>>>,
) -> Result<(), String> {
    #[cfg(not(debug_assertions))]
    {
        let _ = config;
        return Err("dev_reset_first_run is only available in debug builds".to_string());
    }
    #[cfg(debug_assertions)]
    {
        let config_arc = std::sync::Arc::clone(&config);
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            crate::model_cache::clear_cache()?;
            crate::xet_client::clear_in_memory_caches();

            // Wipe all regenerable cache files directly under `config/cache/` (preserving
            // subdirectories such as `sccache/` and `nvram/`).
            if let Ok(entries) = std::fs::read_dir(cache_dir()) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_file() {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }

            let mut fresh = build_fresh_config();
            fresh.setup_completed = false;

            let built = build_config_with_providers_full(fresh);

            let provider_count = built.providers.len();
            let mut to_persist = built.clone();
            save_config(&mut to_persist)?;

            {
                let mut cfg = config_arc.lock().map_err(|e| e.to_string())?;
                *cfg = built;
            }
            log::info!(
                "[config] dev_reset_first_run: paths reset, cache cleared, {provider_count} provider(s) rediscovered",
            );
            Ok(())
        })
        .await
        .map_err(|e| format!("dev_reset_first_run task panicked: {e}"))?
    }
}

/// Portable config folder path for UI (e.g. CONFIG → RECOVERY).
#[tauri::command]
pub fn get_config_dir() -> String {
    config_dir().to_string_lossy().to_string()
}

#[tauri::command]
pub async fn is_setup_completed(
    config: tauri::State<'_, std::sync::Arc<std::sync::Mutex<AppConfig>>>,
) -> Result<bool, String> {
    let cfg = config.lock().map_err(|e| e.to_string())?;
    Ok(cfg.setup_completed)
}

#[tauri::command]
pub async fn mark_setup_completed(
    config: tauri::State<'_, std::sync::Arc<std::sync::Mutex<AppConfig>>>,
) -> Result<(), String> {
    let to_persist = {
        let mut cfg = config.lock().map_err(|e| e.to_string())?;
        if cfg.setup_completed {
            return Ok(());
        }
        cfg.setup_completed = true;
        cfg.clone()
    };
    tokio::task::spawn_blocking(move || {
        let mut to_persist = to_persist;
        save_config(&mut to_persist)
    })
    .await
    .map_err(|e| format!("mark_setup_completed task panicked: {e}"))??;
    log::info!("[config] setup_completed persisted");
    Ok(())
}

fn remove_user_provider_configs() -> Result<usize, String> {
    let cd = config_dir();
    if !cd.exists() {
        return Ok(0);
    }
    let mut removed = 0usize;
    for entry in std::fs::read_dir(&cd).into_iter().flatten() {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let file_name = name.to_string_lossy();
        if file_name.ends_with("-user-config.json") {
            std::fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn clear_config_cache_dir() -> Result<(), String> {
    let dir = cache_dir();
    if !dir.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        return Ok(());
    }
    for entry in std::fs::read_dir(&dir).into_iter().flatten() {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
        } else {
            std::fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Reset portable `config/` to factory defaults — available in release builds.
/// Model files, foundry artifacts, and runtime binaries are untouched.
#[tauri::command]
pub async fn reset_app_config(
    config: tauri::State<'_, std::sync::Arc<std::sync::Mutex<AppConfig>>>,
) -> Result<(), String> {
    let config_arc = std::sync::Arc::clone(&config);
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let removed_configs = remove_user_provider_configs()?;
        clear_config_cache_dir()?;
        crate::model_cache::clear_cache()?;

        let mut fresh = build_fresh_config();
        fresh.setup_completed = false;

        let built = build_config_with_providers_full(fresh);

        let provider_count = built.providers.len();
        let mut to_persist = built.clone();
        save_config(&mut to_persist)?;

        {
            let mut cfg = config_arc.lock().map_err(|e| e.to_string())?;
            *cfg = built;
        }
        log::info!(
            "[config] reset_app_config: removed {removed_configs} user config(s), cache cleared, {provider_count} provider(s) rediscovered",
        );
        Ok(())
    })
    .await
    .map_err(|e| format!("reset_app_config task panicked: {e}"))?
}

pub fn save_config(config: &mut AppConfig) -> Result<(), String> {
    sanitize_model_paths(config);
    let config_directory = config_dir();
    std::fs::create_dir_all(&config_directory)
        .map_err(|e| format!("Failed to create config dir: {}", e))?;

    let config_path = config_directory.join("app_config.json");
    // Atomic: `std::fs::write` truncates first, so a death mid-write left an empty
    // or half-written config that the next launch read as "no config" and replaced.
    crate::fs_util::write_json_atomic(&config_path, config)
        .map_err(|e| format!("Failed to write app config: {}", e))?;
    log::debug!("Saved app_config.json to {}", config_path.display());
    Ok(())
}

fn build_fresh_config() -> AppConfig {
    AppConfig::default()
}

/// Read `app_config.json`.
///
/// `None` means **absent** — a genuine first run, safe to seed with defaults.
///
/// A file that exists but cannot be read or parsed is quarantined to
/// `app_config.json.corrupt-<unix>` and *still* returns `None`. That distinction
/// is the whole point: previously a parse failure fell through to the same `None`
/// as a first run, the caller built fresh defaults, and `save_config` wrote them
/// over the last known-good bytes — permanent, unreported loss of every model
/// path and provider edit. Absent and corrupt are different facts; they no longer
/// share a code path, and the unreadable file survives for manual recovery.
/// Model-library paths from the persisted `app_config.json`, for callers outside the
/// Tauri command layer (the CLI builder resolving `auto` drafts mid-`build_cmd`).
/// Returns empty when nothing is saved — callers treat that as "no catalog".
pub fn model_paths_from_saved_config() -> Vec<ModelPathEntry> {
    load_saved_config().map(|cfg| get_model_paths(&cfg)).unwrap_or_default()
}

fn load_or_fresh_config() -> (AppConfig, bool) {
    let config_path = config_dir().join("app_config.json");
    if !config_path.exists() {
        return (build_fresh_config(), true);
    }

    let content = match std::fs::read_to_string(&config_path) {
        Ok(c) => c,
        Err(e) => {
            log::error!(
                "[config] Cannot read {}: {e} — quarantining, not resetting",
                config_path.display()
            );
            let quarantined = crate::fs_util::quarantine(&config_path).is_some();
            if !quarantined {
                log::warn!("[config] Quarantine failed — using in-memory defaults without overwriting {}", config_path.display());
            }
            return (build_fresh_config(), quarantined);
        }
    };

    match serde_json::from_str::<AppConfig>(&content) {
        Ok(mut config) => {
            // Sanitize: dedupe paths, ensure at most one default, sync default_download_path
            let dirty = sanitize_model_paths(&mut config);
            if dirty {
                if let Err(e) = save_config(&mut config) {
                    log::warn!("[config] Failed to auto-save deduped model paths: {}", e);
                } else {
                    log::info!("[config] Auto-saved deduped model paths");
                }
            }
            log::info!("Loaded app_config.json from {}", config_path.display());
            (config, false)
        }
        Err(e) => {
            log::error!(
                "[config] {} is corrupt: {e} — quarantining instead of resetting to defaults",
                config_path.display()
            );
            let quarantined = crate::fs_util::quarantine(&config_path).is_some();
            if !quarantined {
                log::warn!("[config] Quarantine failed — using in-memory defaults without overwriting {}", config_path.display());
            }
            (build_fresh_config(), quarantined)
        }
    }
}

fn load_saved_config() -> Option<AppConfig> {
    let config_path = config_dir().join("app_config.json");
    if !config_path.exists() {
        return None;
    }
    let content = std::fs::read_to_string(&config_path).ok()?;
    serde_json::from_str::<AppConfig>(&content).ok()
}

/// Ensure model paths are consistent: deduped, at most one default, default_download_path synced.
/// Returns true if the config was modified.
pub fn sanitize_model_paths(config: &mut AppConfig) -> bool {
    let mut changed = dedupe_model_paths(&mut config.model_paths);

    // Ensure at most one default flag
    let mut found_default = false;
    for p in &mut config.model_paths {
        if p.is_default {
            if found_default {
                p.is_default = false;
                changed = true;
            } else {
                found_default = true;
            }
        }
    }

    // No default flagged — recover from memo, then first entry
    if !found_default {
        if let Some(ref memo) = config.default_download_path {
            if let Some(idx) = find_model_path_index(&config.model_paths, memo) {
                config.model_paths[idx].is_default = true;
                found_default = true;
                changed = true;
            }
        }
        if !found_default && !config.model_paths.is_empty() {
            config.model_paths[0].is_default = true;
            changed = true;
        }
    }

    let new_memo = config.model_paths.iter()
        .find(|p| p.is_default)
        .map(|p| p.path.clone());
    if config.default_download_path != new_memo {
        config.default_download_path = new_memo;
        changed = true;
    }

    changed
}
/// Persist one launch parameter value into the provider's user config.
///
/// `updateParam` in the frontend keeps a value in component state, but nothing guaranteed it
/// reached disk for a param the profile did not already know - which is how an applied `-ts`
/// vanished: the config row stayed `defaultValue: ""` and the engine never saw the fraction.
/// This writes `defaultValue` on the matching row, wherever it sits in the file.
#[tauri::command]
pub async fn set_provider_param_value(
    provider_id: String,
    key: String,
    value: String,
) -> Result<(), String> {
    if provider_id.is_empty()
        || !provider_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!("invalid provider_id '{provider_id}'"));
    }
    tokio::task::spawn_blocking(move || {
        let path = crate::config::app_root_dir()
            .join("config")
            .join(format!("{provider_id}-user-config.json"));
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut doc: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;

        fn set_in(node: &mut serde_json::Value, key: &str, value: &str) -> bool {
            match node {
                serde_json::Value::Object(map) => {
                    if map.get("key").and_then(|k| k.as_str()) == Some(key) {
                        map.insert("defaultValue".into(), serde_json::Value::String(value.into()));
                        return true;
                    }
                    map.values_mut().any(|child| set_in(child, key, value))
                }
                serde_json::Value::Array(items) => {
                    items.iter_mut().any(|child| set_in(child, key, value))
                }
                _ => false,
            }
        }

        if !set_in(&mut doc, &key, &value) {
            return Err(format!("no param '{key}' in {}", path.display()));
        }
        crate::fs_util::write_json_atomic(&path, &doc)
    })
    .await
    .map_err(|e| format!("set_provider_param_value task panicked: {e}"))?
}
