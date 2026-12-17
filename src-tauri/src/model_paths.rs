// ── Model Path Management Commands ────────────────────────────────────
//!
//! Moved verbatim out of `main.rs`; bodies unchanged.

use std::sync::Arc;

#[tauri::command]
pub async fn list_model_paths(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
) -> Result<Vec<crate::types::ModelPathEntry>, String> {
    let cfg = app_config.lock().map_err(|e| e.to_string())?;
    Ok(crate::config::get_model_paths(&cfg))
}

#[tauri::command]
pub async fn model_library_configured(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
) -> Result<bool, String> {
    let cfg_snapshot = {
        let cfg = app_config.lock().map_err(|e| e.to_string())?;
        cfg.clone()
    };
    tokio::task::spawn_blocking(move || crate::config::model_library_configured(&cfg_snapshot))
        .await
        .map_err(|e| format!("model_library_configured task panicked: {e}"))
}

#[tauri::command]
pub async fn validate_model_library(
    path: String,
) -> Result<crate::types::ModelLibraryValidation, String> {
    tokio::task::spawn_blocking(move || crate::config::validate_model_library(&path))
        .await
        .map_err(|e| format!("validate_model_library task panicked: {e}"))
}

#[tauri::command]
pub async fn add_model_path(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
    path: String,
    label: Option<String>,
) -> Result<(), String> {
    let mut to_persist = {
        let mut cfg = app_config.lock().map_err(|e| e.to_string())?;
        crate::config::add_model_path(&mut cfg, path, label);
        cfg.clone()
    };
    tokio::task::spawn_blocking(move || crate::config::save_config(&mut to_persist))
        .await
        .map_err(|e| format!("add_model_path task panicked: {e}"))?
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn remove_model_path(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
    path: String,
) -> Result<(), String> {
    let mut to_persist = {
        let mut cfg = app_config.lock().map_err(|e| e.to_string())?;
        crate::config::remove_model_path(&mut cfg, &path).map_err(|e| e.to_string())?;
        cfg.clone()
    };
    tokio::task::spawn_blocking(move || crate::config::save_config(&mut to_persist))
        .await
        .map_err(|e| format!("remove_model_path task panicked: {e}"))?
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn lmstudio_models_available() -> Result<bool, String> {
    tokio::task::spawn_blocking(crate::config::lm_studio_models_available)
        .await
        .map_err(|e| format!("lmstudio_models_available task panicked: {e}"))
}

#[tauri::command]
pub async fn get_lm_studio_default_path() -> Result<String, String> {
    tokio::task::spawn_blocking(crate::config::lm_studio_default_path_display)
        .await
        .map_err(|e| format!("get_lm_studio_default_path task panicked: {e}"))
}

#[tauri::command]
pub async fn add_lmstudio_model_path(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
) -> Result<bool, String> {
    let (added, maybe_persist) = {
        let mut cfg = app_config.lock().map_err(|e| e.to_string())?;
        let added = crate::config::add_lmstudio_model_path(&mut cfg)?;
        let snapshot = if added { Some(cfg.clone()) } else { None };
        (added, snapshot)
    };
    if let Some(mut to_persist) = maybe_persist {
        tokio::task::spawn_blocking(move || crate::config::save_config(&mut to_persist))
            .await
            .map_err(|e| format!("add_lmstudio_model_path task panicked: {e}"))?
            .map_err(|e| e.to_string())?;
    }
    Ok(added)
}

#[tauri::command]
pub async fn set_default_model_path(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
    path: String,
) -> Result<(), String> {
    let mut to_persist = {
        let mut cfg = app_config.lock().map_err(|e| e.to_string())?;
        crate::config::set_default_model_path(&mut cfg, &path)?;
        cfg.clone()
    };
    tokio::task::spawn_blocking(move || crate::config::save_config(&mut to_persist))
        .await
        .map_err(|e| format!("set_default_model_path task panicked: {e}"))?
        .map_err(|e| e.to_string())?;
    Ok(())
}
#[tauri::command]
pub async fn get_disk_usage(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
) -> Result<Vec<crate::types::PathDiskUsage>, String> {
    let paths = {
        let cfg = app_config.lock().map_err(|e| e.to_string())?;
        crate::config::get_model_paths(&cfg)
    };
    tokio::task::spawn_blocking(move || crate::config::calculate_disk_usage(&paths))
        .await
        .map_err(|e| format!("get_disk_usage task panicked: {e}"))
}

#[tauri::command]
pub async fn get_default_download_path(
    app_config: tauri::State<'_, Arc<std::sync::Mutex<crate::config::AppConfig>>>,
) -> Result<String, String> {
    let cfg = app_config.lock().map_err(|e| e.to_string())?;
    Ok(crate::config::get_default_download_path(&cfg))
}

#[tauri::command]
pub async fn get_path_free_space(path: String) -> Option<u64> {
    if path.trim().is_empty() {
        return None;
    }
    tokio::task::spawn_blocking(move || crate::download_manager::free_space_for_path(&path))
        .await
        .ok()
        .flatten()
}
