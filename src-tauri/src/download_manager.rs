//! Download manager — manages HF model downloads with pause/resume support.
//!
//! Stored as `Arc<RwLock<DownloadManager>>` in Tauri app state. Workers are spawned
//! by IPC commands and independently acquire the lock to update progress.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::path::{Path, PathBuf};
use sha2::{Sha256, Digest};

use chrono::Utc;
use futures_util::StreamExt;
use reqwest::header::RANGE;
use serde::{Deserialize, Serialize};
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::RwLock;
use crate::types::{
    DownloadStatus, DownloadTask, QuantBatchPart, QuantDownloadBatch, TASK_KIND_APP,
    TASK_KIND_HF, TASK_KIND_PROVIDER, TASK_KIND_TOOLCHAIN, TASK_KIND_XET,
};

/// Persisted manifest entry — survives restart so we can recover orphaned .part files.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManifestEntry {
    /// Original task ID (microsecond timestamp).
    task_id: String,
    #[serde(rename = "hfModelId")]
    hf_model_id: String,
    file_name: String,
    download_url: String,
    total_bytes: u64,
    dest_path: String,
    #[serde(default)]
    hf_author: String,
    #[serde(rename = "quantType")]
    quant_type: String,
    #[serde(default, rename = "lfsOid")]
    lfs_oid: String,
    /// Release tag the asset was resolved from (`v1.2.3`, `toolchain`) — provider packs
    /// hand this to `activate_provider_pack`, so it may not ride in `lfs_oid`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    source_tag: String,
    /// Digest the finished bytes must hash to; carried through so a download that
    /// resumed after a restart is verified like a fresh one.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "expectedSha256")]
    expected_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "batchId")]
    batch_id: Option<String>,
    #[serde(default = "default_manifest_task_kind", rename = "taskKind")]
    task_kind: String,
    /// Bytes this row had on disk when it was written.
    ///
    /// The `.part` file itself stays authoritative for resuming; this is what lets a
    /// restart tell "never started" from "280 GiB downloaded, and the file is no longer
    /// where the row says it is" — the case that used to drop the row silently and
    /// re-create it at 0 %.
    #[serde(default, rename = "downloadedBytes")]
    downloaded_bytes: u64,
    #[serde(default = "default_manifest_priority")]
    priority: u32,
}

fn default_manifest_priority() -> u32 {
    100
}

fn default_manifest_task_kind() -> String {
    TASK_KIND_HF.to_string()
}

fn is_toolchain_task(task: &DownloadTask) -> bool {
    task.task_kind == TASK_KIND_TOOLCHAIN
}

fn is_app_task(task: &DownloadTask) -> bool {
    task.task_kind == TASK_KIND_APP
}

fn is_provider_task(task: &DownloadTask) -> bool {
    task.task_kind == TASK_KIND_PROVIDER
}

/// Single-file HTTP tasks handled by `download_worker` that run a post-download step
/// (app updates and engine provider packs). Vendor-direct SDK tasks (`TASK_KIND_TOOLCHAIN`)
/// run through `vendor_toolchain::execute_provision_plan`, never `download_worker`.
fn is_post_download_task(task: &DownloadTask) -> bool {
    is_app_task(task) || is_provider_task(task)
}

fn needs_github_auth(task: &DownloadTask) -> bool {
    is_app_task(task) || is_provider_task(task)
}

/// Hub hosts that need Bearer hf_token for gated repos. LFS/CAS CDNs do not.
fn is_huggingface_hub_url(url: &str) -> bool {
    match reqwest::Url::parse(url) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("").to_ascii_lowercase();
            matches!(
                host.as_str(),
                "huggingface.co" | "www.huggingface.co" | "hf.co" | "www.hf.co"
            )
        }
        Err(_) => {
            let lower = url.to_ascii_lowercase();
            lower.contains("://huggingface.co/")
                || lower.contains("://www.huggingface.co/")
                || lower.contains("://hf.co/")
                || lower.contains("://www.hf.co/")
        }
    }
}

fn apply_hf_auth_if_hub(mut req: reqwest::RequestBuilder, url: &str) -> reqwest::RequestBuilder {
    if !is_huggingface_hub_url(url) {
        return req;
    }
    match crate::secrets::get_secret("hf_token") {
        Ok(Some(token)) if !token.trim().is_empty() => {
            match reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token.trim())) {
                Ok(val) => req = req.header(reqwest::header::AUTHORIZATION, val),
                Err(e) => log::warn!("[download] invalid hf_token header value: {e}"),
            }
        }
        Ok(None) | Ok(Some(_)) => {
            // No token — public repos still work; gated will 401/403 with a clear error below.
        }
        Err(e) => log::warn!("[download] failed to read hf_token from keyring: {e}"),
    }
    req
}


const MANIFEST_FILE: &str = "download_tasks.json";
const BATCHES_FILE: &str = "download_batches.json";
const HISTORY_FILE: &str = "download_history.json";
const HISTORY_MAX: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadHistoryEntry {
    pub id: String,
    #[serde(rename = "hfModelId")]
    pub hf_model_id: String,
    pub file_name: String,
    #[serde(rename = "quantType")]
    pub quant_type: String,
    /// `header` or `full`
    pub kind: String,
    /// `completed` | `failed` | `patched` | `cancelled`
    pub status: String,
    pub bytes: u64,
    #[serde(rename = "finishedAt")]
    pub finished_at: i64,
}

fn history_path() -> PathBuf {
    crate::config::cache_dir().join(HISTORY_FILE)
}

pub fn record_download_history(entry: DownloadHistoryEntry) {
    let _guard = manifest_guard();
    let mut rows = load_download_history();
    rows.retain(|e| e.id != entry.id);
    rows.push(entry);
    if rows.len() > HISTORY_MAX {
        let drop_n = rows.len() - HISTORY_MAX;
        rows.drain(0..drop_n);
    }
    if let Ok(json) = serde_json::to_string_pretty(&rows) {
        let _ = std::fs::create_dir_all(crate::config::cache_dir());
        // Same tmp+rename discipline as the manifest: a crash mid-write must not
        // truncate the history the Downloads page reads back.
        let path = history_path();
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

pub fn load_download_history() -> Vec<DownloadHistoryEntry> {
    let path = history_path();
    if !path.exists() {
        return Vec::new();
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn history_from_task(task: &DownloadTask, status: &str) -> DownloadHistoryEntry {
    DownloadHistoryEntry {
        id: task.id.clone(),
        hf_model_id: task.hf_model_id.clone(),
        file_name: task.file_name.clone(),
        quant_type: task.quant_type.clone(),
        kind: if task.task_kind == "hf-header" {
            "header".into()
        } else {
            "full".into()
        },
        status: status.to_string(),
        bytes: task.downloaded_bytes,
        finished_at: Utc::now().timestamp(),
    }
}

fn manifest_path() -> PathBuf {
    crate::config::cache_dir().join(MANIFEST_FILE)
}

/// Load the task manifest from disk.
fn load_manifest() -> HashMap<String, ManifestEntry> {
    let path = manifest_path();
    if !path.exists() {
        return HashMap::new();
    }
    match std::fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(_) => HashMap::new(),
    }
}

/// Save the task manifest to disk — atomic write via .tmp + rename to avoid corruption on crash.
fn save_manifest(manifest: &HashMap<String, ManifestEntry>) {
    if let Err(e) = crate::fs_util::write_json_atomic(&manifest_path(), manifest) {
        log::warn!("[download] Failed to write manifest: {}", e);
    }
}

/// Serializes the manager's JSON read-modify-write (task manifest + history).
///
/// Sibling shards pause, fail and complete concurrently, and each does a
/// load → modify → save on the same JSON. Interleaved saves can resurrect a row
/// another worker just removed (or drop a live one); recovery then turns the
/// resurrected row into a phantom "partial data missing" task. The file itself
/// was never at fault — the RMW was.
static MANIFEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn manifest_guard() -> std::sync::MutexGuard<'static, ()> {
    MANIFEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Canonical key for comparing download destinations (resolves relative paths,
/// normalizes separators, and folds ASCII case on Windows so two spellings of
/// the same file cannot produce duplicate queue or manifest entries).
pub(crate) fn canonical_dest_key(dest_path: &str) -> String {
    if dest_path.trim().is_empty() {
        return String::new();
    }
    let resolved = crate::config::resolve_path(dest_path);
    let normalized: PathBuf = resolved.components().collect();
    let s = normalized.to_string_lossy();
    #[cfg(windows)]
    {
        s.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

fn is_active_download_status(status: &DownloadStatus) -> bool {
    matches!(
        status,
        DownloadStatus::Queued
            | DownloadStatus::Downloading
            | DownloadStatus::Paused
            | DownloadStatus::Scanning
    )
}

/// Deduplicate recovered tasks targeting the same destination path.
///
/// Keeps the strongest entry per canonical destination: prefers a batch-linked
/// task over an unbatched one, then higher downloaded progress, then newer task ID.
/// Returns `(kept_tasks, dropped_task_ids)`.
fn dedupe_recovered_tasks(tasks: Vec<DownloadTask>) -> (Vec<DownloadTask>, Vec<String>) {
    let mut kept_without_key: Vec<DownloadTask> = Vec::new();
    let mut best_by_key: HashMap<String, DownloadTask> = HashMap::new();
    let mut dropped_ids: Vec<String> = Vec::new();

    for task in tasks {
        let key = canonical_dest_key(&task.dest_path);
        if key.is_empty() {
            kept_without_key.push(task);
            continue;
        }
        match best_by_key.get(&key) {
            Some(existing) => {
                let task_rank = (
                    task.batch_id.is_some(),
                    task.downloaded_bytes,
                    task.id.as_str(),
                );
                let existing_rank = (
                    existing.batch_id.is_some(),
                    existing.downloaded_bytes,
                    existing.id.as_str(),
                );
                if task_rank > existing_rank {
                    let prev = best_by_key.insert(key, task).expect("existing entry");
                    dropped_ids.push(prev.id);
                } else {
                    dropped_ids.push(task.id);
                }
            }
            None => {
                best_by_key.insert(key, task);
            }
        }
    }

    let mut kept: Vec<DownloadTask> = kept_without_key;
    kept.extend(best_by_key.into_values());
    (kept, dropped_ids)
}

/// Persist a task to the manifest for crash recovery.
/// Enforces at most one manifest entry per canonical destination path so a
/// newly queued/re-queued task replaces any stale/failed row for the same file.
fn persist_task_to_manifest(task: &DownloadTask) {
    let _guard = manifest_guard();
    let mut manifest = load_manifest();
    let dest_key = canonical_dest_key(&task.dest_path);
    if !dest_key.is_empty() {
        manifest.retain(|id, existing| {
            id == &task.id || canonical_dest_key(&existing.dest_path) != dest_key
        });
    }
    manifest.insert(task.id.clone(), ManifestEntry {
        task_id: task.id.clone(),
        hf_model_id: task.hf_model_id.clone(),
        file_name: task.file_name.clone(),
        download_url: task.download_url.clone(),
        total_bytes: task.total_bytes,
        dest_path: task.dest_path.clone(),
        hf_author: task.hf_author.clone(),
        quant_type: task.quant_type.clone(),
        lfs_oid: task.lfs_oid.clone(),
        source_tag: task.source_tag.clone(),
        expected_sha256: task.expected_sha256.clone(),
        batch_id: task.batch_id.clone(),
        task_kind: task.task_kind.clone(),
        downloaded_bytes: task.downloaded_bytes.max(task.pause_offset),
        priority: task.priority,
    });
    save_manifest(&manifest);
}

/// Update priorities in-place for entries already persisted in the manifest (single RMW).
fn update_manifest_priorities_if_present(updates: &[(String, u32)]) {
    if updates.is_empty() {
        return;
    }
    let _guard = manifest_guard();
    let mut manifest = load_manifest();
    let mut dirty = false;
    for (id, prio) in updates {
        if let Some(entry) = manifest.get_mut(id) {
            if entry.priority != *prio {
                entry.priority = *prio;
                dirty = true;
            }
        }
    }
    if dirty {
        save_manifest(&manifest);
    }
}

/// Remove a task from the manifest.
fn remove_task_from_manifest(task_id: &str) {
    let owned = task_id.to_string();
    remove_tasks_from_manifest(std::slice::from_ref(&owned));
}

/// Remove several rows with one load/save — batch finalize drops a whole shard
/// set at once.
fn remove_tasks_from_manifest(task_ids: &[String]) {
    if task_ids.is_empty() {
        return;
    }
    let _guard = manifest_guard();
    let mut manifest = load_manifest();
    for id in task_ids {
        manifest.remove(id);
    }
    save_manifest(&manifest);
}

fn batches_path() -> PathBuf {
    crate::config::cache_dir().join(BATCHES_FILE)
}

fn load_quant_batches() -> HashMap<String, QuantDownloadBatch> {
    let path = batches_path();
    if !path.exists() {
        return HashMap::new();
    }
    match std::fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(_) => HashMap::new(),
    }
}

fn save_quant_batches(batches: &HashMap<String, QuantDownloadBatch>) {
    if let Err(e) = crate::fs_util::write_json_atomic(&batches_path(), batches) {
        log::warn!("[download] Failed to write batch manifest: {}", e);
    }
}

fn remove_quant_batch(batch_id: &str) {
    let _guard = manifest_guard();
    let mut batches = load_quant_batches();
    if batches.remove(batch_id).is_some() {
        save_quant_batches(&batches);
    }
}

/// Maximum number of concurrent downloads.
const DEFAULT_MAX_CONCURRENT: usize = 3;

/// SDK archives are provisioned into the shared `sdk/` tree via `vendor_toolchain`.
/// Both planning (`build_provision_plan`) and execution (`execute_provision_plan`) run
/// under this lock so concurrent SDK installs see each other's installed host components
/// (delta skip) and never race on `sdk/.cache` or `sdk/manifest.json`.
///
/// The on-demand sccache install (`foundry_toolchain::ensure_sccache_available`, called
/// from the Foundry build path) uses a private `sdk/.sccache-stage` directory (never
/// `sdk/.cache`) and coordinates writes to `sdk/sccache` via `foundry_toolchain::sccache_install_lock()`
/// with atomic directory swap, so it never blocks on multi-minute SDK downloads and never races.
static TOOLCHAIN_INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static VENDOR_CANCEL_FLAGS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// Maximum automatic retries for transient network errors (timeouts, connection resets,
/// mid-stream drops, early EOF, 429/5xx) before halting the task for manual retry.
const MAX_RETRIES: u32 = 5;

/// Base delay between retries in milliseconds (exponential backoff capped at RETRY_MAX_DELAY_MS:
/// 1s, 2s, 4s, 8s, 15s ≈ 30s window to ride out Wi-Fi / router blips automatically).
const RETRY_BASE_DELAY_MS: u64 = 1000;
const RETRY_MAX_DELAY_MS: u64 = 15_000;

/// Minimum bytes received on a reconnected stream before resetting the retry counter,
/// so a multi-GB transfer over flaky Wi-Fi gets a fresh budget after each real recovery.
const RETRY_RESET_PROGRESS_BYTES: u64 = 64 * 1024;

/// Interval between progress updates in the download loop (ms).
const PROGRESS_INTERVAL_MS: u64 = 150;

/// Speed smoothing factor (exponential moving average weight).
const SPEED_SMOOTHING: f64 = 0.3;

/// Number of speed samples to keep for calculation.
const SPEED_SAMPLE_COUNT: usize = 5;

/// In-progress downloads write here; renamed to final `.gguf` only on completion.
pub fn partial_download_path(dest_path: &str) -> String {
    format!("{dest_path}.part")
}

/// Bytes currently held by the `.part` file for `dest_path` (0 when absent).
pub(crate) fn partial_len(dest_path: &str) -> u64 {
    std::fs::metadata(partial_download_path(dest_path))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// Free bytes on the volume that holds `path`.
///
/// `None` when no mounted disk matches (UNC/network paths): a preflight must
/// never block what it cannot measure.
pub fn free_space_for_path(path: &str) -> Option<u64> {
    let target = std::path::Path::new(path);
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut best: Option<(usize, u64)> = None;
    for disk in &disks {
        let mount = disk.mount_point();
        if target.starts_with(mount) {
            // Longest mount prefix wins (C:\ before D:\ when nested mounts exist).
            let len = mount.as_os_str().len();
            if best.map_or(true, |(best_len, _)| len > best_len) {
                best = Some((len, disk.available_space()));
            }
        }
    }
    best.map(|(_, free)| free)
}

/// Refuse a download that cannot fit on the destination volume before any bytes
/// are written. A full disk otherwise turns every shard into a write error and
/// leaves a half-finished batch behind.
pub(crate) fn ensure_space_for_download(
    dest_path: &str,
    total_bytes: u64,
    file_name: &str,
) -> Result<(), String> {
    if total_bytes == 0 {
        return Ok(());
    }
    let Some(free) = free_space_for_path(dest_path) else {
        return Ok(());
    };
    // Bytes already in the `.part` are consumed from the volume already.
    let remaining = total_bytes.saturating_sub(partial_len(dest_path).min(total_bytes));
    if free >= remaining {
        return Ok(());
    }
    Err(format!(
        "Not enough free space for {}: needs {}, only {} free on the destination volume.",
        file_name,
        crate::model_catalog::calc_size_str_from_bytes(remaining),
        crate::model_catalog::calc_size_str_from_bytes(free),
    ))
}

/// Offset a resume may continue from, given what the `.part` actually holds.
///
/// The file is the truth and the queue row is only a hint: that is what makes a
/// resume safe after a restart, a moved file, or a row written while the file was
/// not where the row expected it. A file longer than the remote can never be a
/// clean prefix, so it restarts at 0 (the worker truncates it) rather than asking
/// for a range past EOF.
fn resume_offset(on_disk: u64, total_bytes: u64) -> u64 {
    if on_disk == 0 {
        return 0;
    }
    if total_bytes > 0 && on_disk > total_bytes {
        return 0;
    }
    on_disk
}

/// Download manager singleton state.
pub struct DownloadManager {
    /// All active/completed tasks. In-memory only — not persisted across restarts.
    tasks: HashMap<String, DownloadTask>,
    /// Sharded quants — defer `.part` → `.gguf` until every part is complete.
    quant_batches: HashMap<String, QuantDownloadBatch>,
    /// Max concurrent downloads (default 3).
    max_concurrent: usize,
    /// App handle for App update apply / provider pack config activation after download.
    app_update_handle: Option<tauri::AppHandle>,
    /// Xet delta task IDs that currently have a live async worker in this process.
    /// Empty after app restart so `resume_download` knows to spawn a fresh Xet worker.
    active_xet_workers: HashSet<String>,
    /// Original request arguments `(pack, cuda_version, msvc_prefix)` for vendor-direct
    /// toolchain tasks so retrying a failed task replays the exact user selection.
    vendor_task_requests: HashMap<String, (String, Option<String>, Option<String>)>,
}

impl DownloadManager {
    pub fn new() -> Self {
        Self {
            tasks: HashMap::new(),
            quant_batches: load_quant_batches(),
            max_concurrent: DEFAULT_MAX_CONCURRENT,
            app_update_handle: None,
            active_xet_workers: HashSet::new(),
            vendor_task_requests: HashMap::new(),
        }
    }

    /// Register a sharded quant batch (all expected dest paths, including already on disk).
    pub fn register_quant_batch(&mut self, batch: QuantDownloadBatch) {
        self.quant_batches.insert(batch.id.clone(), batch);
        save_quant_batches(&self.quant_batches);
    }

    /// Register a Xet delta-update task so it appears live in the Downloads tab
    /// and survives app restarts via the persisted download manifest.
    #[allow(clippy::too_many_arguments)]
    pub fn register_xet_task(
        &mut self,
        hf_model_id: String,
        file_name: String,
        download_url: String,
        dest_path: String,
        hf_author: String,
        quant_type: String,
        lfs_oid: String,
        total_bytes: u64,
        initial_status: DownloadStatus,
        status_message: Option<String>,
    ) -> String {
        let task_id = generate_task_id();
        let task = DownloadTask {
            id: task_id.clone(),
            hf_model_id,
            file_name,
            download_url,
            total_bytes,
            downloaded_bytes: 0,
            status: initial_status,
            dest_path,
            hf_author,
            quant_type,
            lfs_oid,
            status_message,
            task_kind: TASK_KIND_XET.to_string(),
            ..DownloadTask::default()
        };
        persist_task_to_manifest(&task);
        self.active_xet_workers.insert(task_id.clone());
        self.tasks.insert(task_id.clone(), task);
        task_id
    }

    /// Atomically claim a download concurrency slot for a Xet task under the
    /// same `(priority ASC, id ASC)` scheduler as regular HTTP downloads.
    ///
    /// Returns:
    /// - `None` if the task was cancelled, failed, or removed (caller should abort).
    /// - `Some(true)` if the slot was claimed (or the task is already Downloading).
    /// - `Some(false)` if still queued behind a higher-priority/active task or paused.
    pub fn try_claim_xet_download_slot(
        &mut self,
        task_id: &str,
        status_message: Option<String>,
    ) -> Option<bool> {
        let status = self.tasks.get(task_id)?.status.clone();
        match status {
            DownloadStatus::Downloading => Some(true),
            DownloadStatus::Queued => {
                if self.can_claim_download_slot(task_id) {
                    if let Some(t) = self.tasks.get_mut(task_id) {
                        t.status = DownloadStatus::Downloading;
                        if status_message.is_some() {
                            t.status_message = status_message;
                        }
                    }
                    Some(true)
                } else {
                    Some(false)
                }
            }
            DownloadStatus::Paused => Some(false),
            DownloadStatus::Failed | DownloadStatus::Completed | DownloadStatus::Scanning => None,
        }
    }

    /// Return current `(priority, id)` key for a queued/paused task, if present.
    pub fn task_priority_key(&self, task_id: &str) -> Option<(u32, String)> {
        self.tasks.get(task_id).map(|t| (t.priority, t.id.clone()))
    }

    /// Update progress / speed / status message for an active Xet delta task.
    pub fn update_xet_task(
        &mut self,
        task_id: &str,
        downloaded_bytes: u64,
        total_bytes: u64,
        speed_bps: u64,
        eta_seconds: u64,
        status_message: Option<String>,
    ) {
        if let Some(t) = self.tasks.get_mut(task_id) {
            if t.status == DownloadStatus::Failed {
                return;
            }
            t.downloaded_bytes = downloaded_bytes;
            if total_bytes > 0 {
                t.total_bytes = total_bytes;
            }
            t.speed_bps = speed_bps;
            t.eta_seconds = eta_seconds;
            if status_message.is_some() {
                t.status_message = status_message;
            }
        }
    }

    /// Mark a Xet delta task Completed or Failed.
    /// Keeps non-cancelled failures in the recovery manifest so they stay resumable across restarts.
    pub fn finish_xet_task(
        &mut self,
        task_id: &str,
        status: DownloadStatus,
        error: Option<String>,
        status_message: Option<String>,
    ) {
        self.active_xet_workers.remove(task_id);
        let keep_for_retry =
            status == DownloadStatus::Failed && error.as_deref() != Some("Cancelled");
        if !keep_for_retry {
            remove_task_from_manifest(task_id);
        }
        if let Some(t) = self.tasks.get_mut(task_id) {
            t.status = status;
            t.error = error;
            t.status_message = status_message;
            t.speed_bps = 0;
            t.eta_seconds = 0;
            if t.status == DownloadStatus::Completed && t.total_bytes > 0 {
                t.downloaded_bytes = t.total_bytes;
            }
            if keep_for_retry {
                persist_task_to_manifest(t);
            }
        }
    }

    /// True if a task was cancelled (marked Failed) or removed.
    pub fn is_task_cancelled(&self, task_id: &str) -> bool {
        self.tasks
            .get(task_id)
            .map(|t| t.status == DownloadStatus::Failed)
            .unwrap_or(true)
    }

    /// True if a task is currently Paused.
    pub fn is_task_paused(&self, task_id: &str) -> bool {
        self.tasks
            .get(task_id)
            .map(|t| t.status == DownloadStatus::Paused)
            .unwrap_or(false)
    }

    /// Start a quant batch before enqueueing per-shard tasks.
    pub fn begin_quant_batch(
        &mut self,
        hf_model_id: String,
        hf_author: String,
        quant_type: String,
        parts: Vec<QuantBatchPart>,
    ) -> String {
        let batch_id = generate_task_id();
        self.register_quant_batch(QuantDownloadBatch {
            id: batch_id.clone(),
            hf_model_id,
            quant_type,
            hf_author,
            parts,
        });
        batch_id
    }

    /// Reuse an existing quant batch covering the same destination paths, or register a new one.
    /// Prevents retrying a partially failed shard set from creating duplicate batch records.
    pub fn find_or_begin_quant_batch(
        &mut self,
        hf_model_id: String,
        hf_author: String,
        quant_type: String,
        parts: Vec<QuantBatchPart>,
    ) -> String {
        let mut target_keys: Vec<String> = parts
            .iter()
            .map(|p| canonical_dest_key(&p.dest_path))
            .collect();
        target_keys.sort();
        target_keys.dedup();

        if !target_keys.is_empty() {
            if let Some(existing_id) = self.quant_batches.iter().find_map(|(id, batch)| {
                let mut existing_keys: Vec<String> = batch
                    .parts
                    .iter()
                    .map(|p| canonical_dest_key(&p.dest_path))
                    .collect();
                existing_keys.sort();
                existing_keys.dedup();
                (existing_keys == target_keys).then(|| id.clone())
            }) {
                return existing_id;
            }
        }

        self.begin_quant_batch(hf_model_id, hf_author, quant_type, parts)
    }

    /// Remove stale in-memory Failed rows targeting the same destination path so a
    /// replacement task never coexists with a superseded failure for the same file.
    fn remove_failed_tasks_for_dest(&mut self, dest_path: &str) {
        let key = canonical_dest_key(dest_path);
        if key.is_empty() {
            return;
        }
        self.tasks.retain(|_, t| {
            !(t.status == DownloadStatus::Failed && canonical_dest_key(&t.dest_path) == key)
        });
    }

    /// Paths + shard-group keys to hide from catalog while downloads are active.
    pub fn catalog_scan_exclusions(&self) -> crate::model_catalog::CatalogScanExclusions {
        crate::model_catalog::catalog_exclusions_from_downloads(&self.tasks, &self.quant_batches)
    }

    /// Exclusions from on-disk manifests only — used when the manager write lock is held during recovery.
    pub fn catalog_exclusions_from_persisted() -> crate::model_catalog::CatalogScanExclusions {
        let mut dest_paths = HashSet::new();
        let mut shard_groups = HashSet::new();

        for entry in load_manifest().values() {
            if entry.task_kind == TASK_KIND_XET {
                continue;
            }
            let resolved = crate::config::resolve_path(&entry.dest_path)
                .to_string_lossy()
                .to_string();
            dest_paths.insert(resolved.clone());
            shard_groups.insert(crate::model_catalog::shard_group_key_from_path(&resolved));
        }

        for batch in load_quant_batches().values() {
            for part in &batch.parts {
                let resolved = crate::config::resolve_path(&part.dest_path)
                    .to_string_lossy()
                    .to_string();
                dest_paths.insert(resolved.clone());
                shard_groups.insert(crate::model_catalog::shard_group_key_from_path(&resolved));
            }
        }

        crate::model_catalog::CatalogScanExclusions {
            dest_paths,
            shard_groups,
        }
    }

    /// Create a new download task and spawn the background worker.
    ///
    /// The worker is spawned with a clone of this manager's Arc so it can
    /// independently acquire the lock to check status and update progress.
    pub async fn start_download(
        &mut self,
        hf_model_id: String,
        file_name: String,
        url: String,
        total_bytes: u64,
        dest_path: String,
        hf_author: String,
        quant_type: String,
        lfs_oid: String,
        batch_id: Option<String>,
        self_arc: Arc<RwLock<Self>>,
    ) -> Result<String, String> {
        if self.has_active_task_for_dest(&dest_path) {
            return Err("A download for this file is already in progress".to_string());
        }

        // Single-file downloads preflight here; a sharded batch preflights once
        // against its whole remaining size in the command that enqueues it.
        if batch_id.is_none() {
            ensure_space_for_download(&dest_path, total_bytes, &file_name)?;
        }

        self.remove_failed_tasks_for_dest(&dest_path);

        let task_id = generate_task_id();

        let task = DownloadTask {
            id: task_id.clone(),
            hf_model_id,
            file_name,
            download_url: url,
            total_bytes,
            downloaded_bytes: 0,
            status: DownloadStatus::Queued,
            dest_path,
            speed_bps: 0,
            pause_offset: 0,
            error: None,
            status_message: None,
            retry_count: 0,
            eta_seconds: 0,
            hf_author,
            quant_type,
            expected_sha256: expected_hex(&lfs_oid),
            source_tag: String::new(),
            lfs_oid,
            batch_id,
            task_kind: TASK_KIND_HF.to_string(),
                priority: 100,
        };

                persist_task_to_manifest(&task);
        self.tasks.insert(task_id.clone(), task);

        let worker_arc = self_arc;
        let task_id_for_worker = task_id.clone();
        tokio::spawn(async move {
            Self::download_worker(task_id_for_worker, worker_arc).await;
        });

        Ok(task_id)
    }

    pub fn set_app_handle(&mut self, handle: tauri::AppHandle) {
        self.app_update_handle = Some(handle);
    }

    /// Enqueue a vendor-direct portable SDK download & install (`runtime-*` | `build-*` | `build`).
    pub async fn start_toolchain_download(
        &mut self,
        pack: Option<String>,
        cuda_version: Option<String>,
        msvc_prefix: Option<String>,
        self_arc: Arc<RwLock<Self>>,
    ) -> Result<String, String> {
        let pack_key = pack
            .unwrap_or_else(|| "build".to_string())
            .trim()
            .to_lowercase();
        if pack_key == "ffmpeg" {
            return self
                .start_ffmpeg_download(cuda_version, msvc_prefix, self_arc)
                .await;
        }
        let (profile, scope, display_label) = crate::vendor_toolchain::resolve_pack_request(
            &pack_key,
            cuda_version.as_deref(),
            msvc_prefix.as_deref(),
        )?;
        let canonical_key = crate::vendor_toolchain::canonical_pack_key(&profile, scope);
        let covering_build_key = format!("build-{}", profile.id);

        if let Some(task_id) = self
            .tasks
            .iter()
            .find(|(_, t)| {
                is_toolchain_task(t)
                    && matches!(
                        t.status,
                        DownloadStatus::Queued
                            | DownloadStatus::Downloading
                            | DownloadStatus::Scanning
                    )
                    && (t.quant_type == canonical_key
                        || (scope == crate::vendor_toolchain::backend::ProvisionScope::RuntimeOnly
                            && t.quant_type == covering_build_key))
            })
            .map(|(id, _)| id.clone())
        {
            return Ok(task_id);
        }

        let stale_ids: Vec<String> = self
            .tasks
            .iter()
            .filter(|(_, t)| {
                is_toolchain_task(t)
                    && (t.quant_type == canonical_key || t.quant_type == pack_key)
                    && matches!(
                        t.status,
                        DownloadStatus::Completed | DownloadStatus::Failed | DownloadStatus::Paused
                    )
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale_ids {
            self.tasks.remove(&id);
            self.vendor_task_requests.remove(&id);
            remove_task_from_manifest(&id);
        }

        let sdk_root = crate::vendor_toolchain::default_sdk_dir();
        let mm = crate::vendor_toolchain::nvidia_cuda::major_minor(&profile.backend_version);
        let initial_file_name = match scope {
            crate::vendor_toolchain::backend::ProvisionScope::RuntimeOnly => {
                format!("{} · CUDA {} Runtime", profile.label, mm)
            }
            crate::vendor_toolchain::backend::ProvisionScope::BuildSdk => {
                format!("{} · CUDA {} Build SDK", profile.label, mm)
            }
        };
        let task_id = generate_task_id();
        let task = DownloadTask {
            id: task_id.clone(),
            hf_model_id: display_label,
            file_name: initial_file_name,
            download_url: "vendor-direct".to_string(),
            total_bytes: 0,
            downloaded_bytes: 0,
            status: DownloadStatus::Downloading,
            dest_path: sdk_root.to_string_lossy().to_string(),
            speed_bps: 0,
            pause_offset: 0,
            error: None,
            status_message: Some("Waiting for SDK install lock…".to_string()),
            retry_count: 0,
            eta_seconds: 0,
            hf_author: String::new(),
            quant_type: canonical_key,
            expected_sha256: None,
            source_tag: "vendor-direct".to_string(),
            lfs_oid: String::new(),
            batch_id: None,
            task_kind: TASK_KIND_TOOLCHAIN.to_string(),
            priority: 100,
        };
        self.vendor_task_requests
            .insert(task_id.clone(), (pack_key, cuda_version, msvc_prefix));
        self.tasks.insert(task_id.clone(), task);

        if let Some(handle) = self.app_update_handle.clone() {
            crate::ipc_emit::emit_guarded(
                &handle,
                "download-event",
                serde_json::json!({
                    "type": "queued",
                    "taskId": task_id,
                    "taskKind": "toolchain",
                }),
            );
        }

        let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
            flags.insert(task_id.clone(), Arc::clone(&cancel_flag));
        }

        let manager_arc = self_arc;
        let tid = task_id.clone();
        tokio::spawn(async move {
            let finish_failed = |mgr: Arc<RwLock<DownloadManager>>,
                                 id: String,
                                 err_msg: String| async move {
                if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
                    flags.remove(&id);
                }
                let app_handle = {
                    let mut dm = mgr.write().await;
                    if let Some(t) = dm.tasks.get_mut(&id) {
                        t.status = DownloadStatus::Failed;
                        t.error = Some(err_msg);
                        t.status_message = None;
                        t.speed_bps = 0;
                        t.eta_seconds = 0;
                        record_download_history(history_from_task(t, "failed"));
                    }
                    dm.app_update_handle.clone()
                };
                if let Some(handle) = app_handle {
                    crate::ipc_emit::emit_guarded(
                        &handle,
                        "download-event",
                        serde_json::json!({
                            "type": "failed",
                            "taskId": id,
                            "taskKind": "toolchain",
                        }),
                    );
                }
            };

            let finish_cancelled = |mgr: Arc<RwLock<DownloadManager>>, id: String| async move {
                if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
                    flags.remove(&id);
                }
                let app_handle = {
                    let mut dm = mgr.write().await;
                    dm.tasks.remove(&id);
                    dm.vendor_task_requests.remove(&id);
                    remove_task_from_manifest(&id);
                    dm.app_update_handle.clone()
                };
                if let Some(handle) = app_handle {
                    crate::ipc_emit::emit_guarded(
                        &handle,
                        "download-event",
                        serde_json::json!({
                            "type": "cancelled",
                            "taskId": id,
                            "taskKind": "toolchain",
                        }),
                    );
                }
            };

            // Acquire the SDK install lock BEFORE planning so concurrent installs observe
            // already-installed host components (delta skip) and never race on `.cache/`.
            let _install_guard = TOOLCHAIN_INSTALL_LOCK.lock().await;

            if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                finish_cancelled(Arc::clone(&manager_arc), tid).await;
                return;
            }

            {
                let mut dm = manager_arc.write().await;
                if let Some(t) = dm.tasks.get_mut(&tid) {
                    t.status_message = Some("Resolving official vendor manifests…".to_string());
                }
            }

            let client = match crate::vendor_toolchain::build_http_client() {
                Ok(c) => c,
                Err(e) => {
                    finish_failed(Arc::clone(&manager_arc), tid, e).await;
                    return;
                }
            };

            let (resolved_profile, plan) =
                match crate::vendor_toolchain::build_provision_plan(&client, &sdk_root, &profile, scope)
                    .await
                {
                    Ok(p) => p,
                    Err(e) => {
                        finish_failed(Arc::clone(&manager_arc), tid, e).await;
                        return;
                    }
                };

            if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                finish_cancelled(Arc::clone(&manager_arc), tid).await;
                return;
            }

            // Require roughly 2x compressed size (downloaded archives + extracted payload)
            // before writing bytes to disk.
            if let Err(space_err) = ensure_space_for_download(
                &sdk_root.to_string_lossy(),
                plan.total_download_bytes.saturating_mul(2),
                &resolved_profile.label,
            ) {
                finish_failed(Arc::clone(&manager_arc), tid, space_err).await;
                return;
            }

            {
                let mut dm = manager_arc.write().await;
                if let Some(t) = dm.tasks.get_mut(&tid) {
                    t.total_bytes = plan.total_download_bytes;
                    t.file_name = match scope {
                        crate::vendor_toolchain::backend::ProvisionScope::RuntimeOnly => format!(
                            "{} · CUDA {} Runtime",
                            resolved_profile.label, plan.backend_version
                        ),
                        crate::vendor_toolchain::backend::ProvisionScope::BuildSdk => format!(
                            "{} · CUDA {} + MSVC {}",
                            resolved_profile.label,
                            plan.backend_version,
                            plan.resolved_msvc_version
                        ),
                    };
                    t.status_message = Some("Downloading official SDK components…".to_string());
                }
            }

            let mgr_prog = Arc::clone(&manager_arc);
            let tid_prog = tid.clone();
            let rate_state = std::sync::Mutex::new((std::time::Instant::now(), 0u64, 0u64));
            let prog_cb: Arc<
                dyn Fn(crate::vendor_toolchain::downloader::ProvisionProgress) + Send + Sync,
            > = Arc::new(move |p| {
                let mgr = Arc::clone(&mgr_prog);
                let id = tid_prog.clone();
                if let Ok(mut dm) = mgr.try_write() {
                    if let Some(t) = dm.tasks.get_mut(&id) {
                        t.downloaded_bytes = p.bytes_downloaded;
                        if p.bytes_total > 0 {
                            t.total_bytes = p.bytes_total;
                        }
                        if p.stage == "extract" || p.stage == "done" {
                            t.status = DownloadStatus::Scanning;
                            t.speed_bps = 0;
                            t.eta_seconds = 0;
                            t.status_message = Some(if p.stage == "done" {
                                "Finalizing SDK manifest…".to_string()
                            } else {
                                format!(
                                    "Extracting {}/{} ({})…",
                                    (p.completed_items + 1).min(p.total_items.max(1)),
                                    p.total_items,
                                    p.item_id
                                )
                            });
                        } else {
                            t.status = DownloadStatus::Downloading;
                            if let Ok(mut st) = rate_state.lock() {
                                let now = std::time::Instant::now();
                                let elapsed = now.saturating_duration_since(st.0).as_secs_f64();
                                if elapsed >= 0.5 && p.bytes_downloaded >= st.1 {
                                    let bps = ((p.bytes_downloaded - st.1) as f64 / elapsed) as u64;
                                    st.0 = now;
                                    st.1 = p.bytes_downloaded;
                                    st.2 = bps;
                                }
                                t.speed_bps = st.2;
                                let rem = p.bytes_total.saturating_sub(p.bytes_downloaded);
                                t.eta_seconds = if st.2 > 0 { rem / st.2 } else { 0 };
                            }
                            t.status_message = Some(format!(
                                "Downloading {}/{} ({})…",
                                (p.completed_items + 1).min(p.total_items.max(1)),
                                p.total_items,
                                p.item_id
                            ));
                        }
                    }
                };
            });

            let exec_res = crate::vendor_toolchain::execute_provision_plan(
                &client,
                &plan,
                &resolved_profile,
                Some(prog_cb),
                Some(Arc::clone(&cancel_flag)),
            )
            .await;

            if exec_res.is_ok() {
                crate::vendor_toolchain::prune_extracted_archives_cache(&sdk_root);
            }

            let was_cancelled = cancel_flag.load(std::sync::atomic::Ordering::Relaxed)
                || matches!(&exec_res, Err(e) if e == "Cancelled");

            if was_cancelled {
                finish_cancelled(Arc::clone(&manager_arc), tid).await;
                return;
            }

            match exec_res {
                Ok(_) => {
                    if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
                        flags.remove(&tid);
                    }
                    let app_handle = {
                        let mut dm = manager_arc.write().await;
                        dm.vendor_task_requests.remove(&tid);
                        if let Some(t) = dm.tasks.get_mut(&tid) {
                            t.status = DownloadStatus::Completed;
                            t.downloaded_bytes = t.total_bytes;
                            t.error = None;
                            t.status_message = Some("SDK installed".to_string());
                            t.speed_bps = 0;
                            t.eta_seconds = 0;
                            record_download_history(history_from_task(t, "completed"));
                        }
                        dm.app_update_handle.clone()
                    };
                    if let Some(handle) = app_handle {
                        crate::ipc_emit::emit_guarded(
                            &handle,
                            "download-event",
                            serde_json::json!({
                                "type": "completed",
                                "taskId": tid,
                                "taskKind": "toolchain",
                            }),
                        );
                    }
                }
                Err(e) => {
                    finish_failed(Arc::clone(&manager_arc), tid, e).await;
                }
            }
        });

        Ok(task_id)
    }

    async fn start_ffmpeg_download(
        &mut self,
        cuda_version: Option<String>,
        msvc_prefix: Option<String>,
        self_arc: Arc<RwLock<Self>>,
    ) -> Result<String, String> {
        if let Some(task_id) = self
            .tasks
            .iter()
            .find(|(_, t)| {
                is_toolchain_task(t)
                    && t.quant_type == "ffmpeg"
                    && matches!(
                        t.status,
                        DownloadStatus::Queued
                            | DownloadStatus::Downloading
                            | DownloadStatus::Scanning
                    )
            })
            .map(|(id, _)| id.clone())
        {
            return Ok(task_id);
        }

        let stale_ids: Vec<String> = self
            .tasks
            .iter()
            .filter(|(_, t)| {
                is_toolchain_task(t)
                    && t.quant_type == "ffmpeg"
                    && matches!(
                        t.status,
                        DownloadStatus::Completed | DownloadStatus::Failed | DownloadStatus::Paused
                    )
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale_ids {
            self.tasks.remove(&id);
            self.vendor_task_requests.remove(&id);
            remove_task_from_manifest(&id);
        }

        let arch = crate::vendor_toolchain::oss_tools::resolve_ffmpeg_archive();
        let sdk_root = crate::vendor_toolchain::default_sdk_dir();
        let dest_dir = sdk_root.join(&arch.extract_rel_dir);
        let task_id = generate_task_id();
        let task = DownloadTask {
            id: task_id.clone(),
            hf_model_id: format!(
                "Portable FFmpeg {}",
                crate::vendor_toolchain::oss_tools::DEFAULT_FFMPEG_VERSION
            ),
            file_name: format!(
                "FFmpeg {} (NVDEC + NVENC)",
                crate::vendor_toolchain::oss_tools::DEFAULT_FFMPEG_VERSION
            ),
            download_url: "vendor-direct".to_string(),
            total_bytes: arch.size_bytes,
            downloaded_bytes: 0,
            status: DownloadStatus::Downloading,
            dest_path: dest_dir.to_string_lossy().to_string(),
            speed_bps: 0,
            pause_offset: 0,
            error: None,
            status_message: Some("Preparing FFmpeg download…".to_string()),
            retry_count: 0,
            eta_seconds: 0,
            hf_author: String::new(),
            quant_type: "ffmpeg".to_string(),
            expected_sha256: Some(arch.sha256.clone()),
            source_tag: "vendor-direct".to_string(),
            lfs_oid: String::new(),
            batch_id: None,
            task_kind: TASK_KIND_TOOLCHAIN.to_string(),
            priority: 100,
        };
        self.vendor_task_requests
            .insert(task_id.clone(), ("ffmpeg".to_string(), cuda_version, msvc_prefix));
        self.tasks.insert(task_id.clone(), task);

        if let Some(handle) = self.app_update_handle.clone() {
            crate::ipc_emit::emit_guarded(
                &handle,
                "download-event",
                serde_json::json!({
                    "type": "queued",
                    "taskId": task_id,
                    "taskKind": "toolchain",
                }),
            );
        }

        let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
            flags.insert(task_id.clone(), Arc::clone(&cancel_flag));
        }

        let manager_arc = self_arc;
        let tid = task_id.clone();
        tokio::spawn(async move {
            let finish_failed = |mgr: Arc<RwLock<DownloadManager>>,
                                 id: String,
                                 err_msg: String| async move {
                if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
                    flags.remove(&id);
                }
                let app_handle = {
                    let mut dm = mgr.write().await;
                    if let Some(t) = dm.tasks.get_mut(&id) {
                        t.status = DownloadStatus::Failed;
                        t.error = Some(err_msg);
                        t.status_message = None;
                        t.speed_bps = 0;
                        t.eta_seconds = 0;
                        record_download_history(history_from_task(t, "failed"));
                    }
                    dm.app_update_handle.clone()
                };
                if let Some(handle) = app_handle {
                    crate::ipc_emit::emit_guarded(
                        &handle,
                        "download-event",
                        serde_json::json!({
                            "type": "failed",
                            "taskId": id,
                            "taskKind": "toolchain",
                        }),
                    );
                }
            };

            let finish_cancelled = |mgr: Arc<RwLock<DownloadManager>>, id: String| async move {
                if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
                    flags.remove(&id);
                }
                let app_handle = {
                    let mut dm = mgr.write().await;
                    dm.tasks.remove(&id);
                    dm.vendor_task_requests.remove(&id);
                    remove_task_from_manifest(&id);
                    dm.app_update_handle.clone()
                };
                if let Some(handle) = app_handle {
                    crate::ipc_emit::emit_guarded(
                        &handle,
                        "download-event",
                        serde_json::json!({
                            "type": "cancelled",
                            "taskId": id,
                            "taskKind": "toolchain",
                        }),
                    );
                }
            };

            let _install_guard = crate::foundry_toolchain::ffmpeg_install_lock().lock().await;

            if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                finish_cancelled(Arc::clone(&manager_arc), tid).await;
                return;
            }

            if let Err(space_err) = ensure_space_for_download(
                &sdk_root.to_string_lossy(),
                arch.size_bytes.saturating_mul(5),
                "Portable FFmpeg",
            ) {
                finish_failed(Arc::clone(&manager_arc), tid, space_err).await;
                return;
            }

            let stage_root = sdk_root.join(".ffmpeg-stage");
            if stage_root.exists() {
                let _ = std::fs::remove_dir_all(&stage_root);
            }
            if let Err(e) = std::fs::create_dir_all(&stage_root) {
                finish_failed(
                    Arc::clone(&manager_arc),
                    tid,
                    format!("Failed to create FFmpeg staging dir: {e}"),
                )
                .await;
                return;
            }

            let archive_path = stage_root.join(&arch.filename);
            let out_dir = stage_root.join("out");
            let mgr_prog = Arc::clone(&manager_arc);
            let tid_prog = tid.clone();
            let total_expected = arch.size_bytes;
            let rate_state = std::sync::Mutex::new((std::time::Instant::now(), 0u64, 0u64));
            let on_bytes = move |dl: u64| {
                if let Ok(mut dm) = mgr_prog.try_write() {
                    if let Some(t) = dm.tasks.get_mut(&tid_prog) {
                        t.status = DownloadStatus::Downloading;
                        t.downloaded_bytes = dl;
                        t.total_bytes = total_expected;
                        if let Ok(mut st) = rate_state.lock() {
                            let now = std::time::Instant::now();
                            let elapsed = now.saturating_duration_since(st.0).as_secs_f64();
                            if elapsed >= 0.4 && dl >= st.1 {
                                let bps = ((dl - st.1) as f64 / elapsed) as u64;
                                st.0 = now;
                                st.1 = dl;
                                st.2 = bps;
                            }
                            t.speed_bps = st.2;
                            let rem = total_expected.saturating_sub(dl);
                            t.eta_seconds = if st.2 > 0 { rem / st.2 } else { 0 };
                        }
                        t.status_message = Some(format!(
                            "Downloading {}…",
                            arch.id
                        ));
                    }
                }
            };

            let install_res: Result<(), String> = async {
                let client = crate::vendor_toolchain::build_http_client()?;
                crate::vendor_toolchain::downloader::download_verified_cancellable(
                    &client,
                    &arch.url,
                    &arch.sha256,
                    &archive_path,
                    Some(&cancel_flag),
                    Some(&on_bytes),
                )
                .await?;

                if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("Cancelled".to_string());
                }

                {
                    let mut dm = manager_arc.write().await;
                    if let Some(t) = dm.tasks.get_mut(&tid) {
                        t.status = DownloadStatus::Scanning;
                        t.downloaded_bytes = t.total_bytes;
                        t.speed_bps = 0;
                        t.eta_seconds = 0;
                        t.status_message = Some("Extracting FFmpeg…".to_string());
                    }
                }

                crate::vendor_toolchain::downloader::extract_zip_or_vsix(
                    &archive_path,
                    &out_dir,
                    arch.strip_top_dir,
                    false,
                )
                .await?;

                crate::vendor_toolchain::oss_tools::prune_ffmpeg_dir(&out_dir);
                if !out_dir.join("bin").join("ffmpeg.exe").is_file() {
                    return Err("FFmpeg archive did not contain bin/ffmpeg.exe".to_string());
                }
                let ver_path = out_dir.join("version.txt");
                crate::vendor_toolchain::atomic_write_file(
                    &ver_path,
                    crate::vendor_toolchain::oss_tools::DEFAULT_FFMPEG_VERSION.as_bytes(),
                )?;

                if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("Cancelled".to_string());
                }

                crate::vendor_toolchain::atomic_swap_dir(&out_dir, &dest_dir)
            }
            .await;

            let _ = std::fs::remove_dir_all(&stage_root);

            let was_cancelled = cancel_flag.load(std::sync::atomic::Ordering::Relaxed)
                || matches!(&install_res, Err(e) if e == "Cancelled");
            if was_cancelled {
                finish_cancelled(Arc::clone(&manager_arc), tid).await;
                return;
            }

            match install_res {
                Ok(()) => {
                    crate::screen_recorder::invalidate_ffmpeg_probe_cache();
                    if let Ok(mut flags) = VENDOR_CANCEL_FLAGS.lock() {
                        flags.remove(&tid);
                    }
                    let app_handle = {
                        let mut dm = manager_arc.write().await;
                        dm.vendor_task_requests.remove(&tid);
                        if let Some(t) = dm.tasks.get_mut(&tid) {
                            t.status = DownloadStatus::Completed;
                            t.downloaded_bytes = t.total_bytes;
                            t.error = None;
                            t.status_message = Some("FFmpeg installed".to_string());
                            t.speed_bps = 0;
                            t.eta_seconds = 0;
                            record_download_history(history_from_task(t, "completed"));
                        }
                        dm.app_update_handle.clone()
                    };
                    if let Some(handle) = app_handle {
                        crate::ipc_emit::emit_guarded(
                            &handle,
                            "download-event",
                            serde_json::json!({
                                "type": "completed",
                                "taskId": tid,
                                "taskKind": "toolchain",
                            }),
                        );
                    }
                }
                Err(e) => {
                    finish_failed(Arc::clone(&manager_arc), tid, e).await;
                }
            }
        });

        Ok(task_id)
    }

    /// True when an app update download or apply is in progress.
    pub fn has_active_app_update_download(&self) -> bool {
        self.tasks.values().any(|t| {
            is_app_task(t)
                && matches!(
                    t.status,
                    DownloadStatus::Queued
                        | DownloadStatus::Downloading
                        | DownloadStatus::Paused
                        | DownloadStatus::Scanning
                )
        })
    }

    /// Enqueue download of the portable App `.7z` update from the `app` channel.
    /// The caller resolves `asset` before taking the `DownloadManager` write lock so network
    /// latency never stalls concurrent downloads or `get_download_tasks` polls.
    pub async fn start_app_update_download(
        &mut self,
        app_handle: tauri::AppHandle,
        asset: crate::github_releases::ResolvedAsset,
        self_arc: Arc<RwLock<Self>>,
    ) -> Result<String, String> {
        if self.has_active_app_update_download() {
            return Err("An app update download is already in progress.".into());
        }

        let expected_sha256 = asset.digest.as_deref().and_then(expected_hex);
        if expected_sha256.is_none() {
            return Err(format!(
                "Installer asset '{}' on release '{}' has no published SHA-256 — refusing to run \
                 unverifiable code.",
                asset.name, asset.release_tag
            ));
        }

        let dest_dir = crate::github_releases::app_update_cache_dir();
        std::fs::create_dir_all(&dest_dir)
            .map_err(|e| format!("Failed to create app update cache dir: {e}"))?;
        let dest_path = dest_dir.join(&asset.name);
        let dest_path_str = dest_path.to_string_lossy().to_string();

        if self.has_active_task_for_dest(&dest_path_str) {
            return Err("An app update download for this installer is already in progress.".into());
        }

        let stale_ids: Vec<String> = self
            .tasks
            .iter()
            .filter(|(_, t)| {
                is_app_task(t)
                    && matches!(t.status, DownloadStatus::Completed | DownloadStatus::Failed)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale_ids {
            self.tasks.remove(&id);
        }

        let partial_path = partial_download_path(&dest_path_str);
        let resume_offset = std::fs::metadata(&partial_path)
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);

        let task_id = generate_task_id();
        let task = DownloadTask {
            id: task_id.clone(),
            hf_model_id: format!("Blackwell Ops App update {}", asset.name),
            file_name: asset.name,
            download_url: asset.download_url,
            total_bytes: asset.size,
            downloaded_bytes: resume_offset,
            status: DownloadStatus::Queued,
            dest_path: dest_path_str,
            speed_bps: 0,
            pause_offset: resume_offset,
            error: None,
            status_message: None,
            retry_count: 0,
            eta_seconds: 0,
            hf_author: String::new(),
            quant_type: crate::github_releases::CHANNEL_APP_ONLY.to_string(),
            expected_sha256,
            source_tag: asset.release_tag,
            lfs_oid: String::new(),
            batch_id: None,
            task_kind: TASK_KIND_APP.to_string(),
            priority: 100,
        };

        self.app_update_handle = Some(app_handle);
                persist_task_to_manifest(&task);
        self.tasks.insert(task_id.clone(), task);

        let worker_arc = self_arc;
        let task_id_for_worker = task_id.clone();
        tokio::spawn(async move {
            Self::download_worker(task_id_for_worker, worker_arc).await;
        });

        Ok(task_id)
    }

    /// True when a provider pack download/extract is active.
    pub fn has_active_provider_download(&self, provider_id: &str, profile: &str) -> bool {
        let key = format!("{provider_id}:{profile}");
        self.tasks.values().any(|t| {
            is_provider_task(t)
                && t.quant_type == key
                && matches!(
                    t.status,
                    DownloadStatus::Queued
                        | DownloadStatus::Downloading
                        | DownloadStatus::Paused
                        | DownloadStatus::Scanning
                )
        })
    }

    /// Enqueue provider runtime pack (`{provider}-{profile}.7z`) from the latest release that has it.
    /// The caller resolves `asset` before taking the `DownloadManager` write lock.
    pub async fn start_provider_pack_download(
        &mut self,
        app_handle: tauri::AppHandle,
        provider_id: String,
        profile: String,
        asset: crate::github_releases::ResolvedAsset,
        self_arc: Arc<RwLock<Self>>,
    ) -> Result<String, String> {
        if self.has_active_provider_download(&provider_id, &profile) {
            return Err(format!(
                "A download for {provider_id}/{profile} is already in progress."
            ));
        }

        // The resolver pins the digest from the engines channel manifest (or the build-time
        // record on its offline fallback). A pack without a digest is not installable.
        let expected_sha256 = asset.digest.as_deref().and_then(expected_hex);
        if expected_sha256.is_none() {
            return Err(format!(
                "Provider pack '{}' on release '{}' has no published SHA-256 — refusing to \
                 extract unverifiable engine binaries.",
                asset.name, asset.release_tag
            ));
        }

        let dest_dir = crate::github_releases::provider_pack_cache_dir();
        std::fs::create_dir_all(&dest_dir)
            .map_err(|e| format!("Failed to create provider pack cache: {e}"))?;
        let dest_path = dest_dir.join(&asset.name);
        let dest_path_str = dest_path.to_string_lossy().to_string();

        if self.has_active_task_for_dest(&dest_path_str) {
            return Err("This provider pack is already downloading.".into());
        }

        let partial_path = partial_download_path(&dest_path_str);
        let resume_offset = std::fs::metadata(&partial_path)
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);

        let task_id = generate_task_id();
        let quant_key = format!("{provider_id}:{profile}");
        // Engine build from the channel (the resolver's offline fallback supplies the pinned
        // build too). This becomes downloadedVersionPerEnv and is compared on the next check.
        let engine_stamp = asset
            .version
            .clone()
            .unwrap_or_else(|| asset.release_tag.clone());
        let task = DownloadTask {
            id: task_id.clone(),
            hf_model_id: format!(
                "Engine {provider_id} [{profile}] {}",
                asset.version.as_deref().unwrap_or(asset.release_tag.as_str())
            ),
            file_name: asset.name,
            download_url: asset.download_url,
            total_bytes: asset.size,
            downloaded_bytes: resume_offset,
            status: DownloadStatus::Queued,
            dest_path: dest_path_str,
            speed_bps: 0,
            pause_offset: resume_offset,
            error: None,
            status_message: None,
            retry_count: 0,
            eta_seconds: 0,
            hf_author: provider_id,
            quant_type: quant_key,
            expected_sha256,
            source_tag: engine_stamp,
            lfs_oid: String::new(),
            batch_id: None,
            task_kind: TASK_KIND_PROVIDER.to_string(),
            priority: 100,
        };

        self.app_update_handle = Some(app_handle);
                persist_task_to_manifest(&task);
        self.tasks.insert(task_id.clone(), task);

        let worker_arc = self_arc;
        let task_id_for_worker = task_id.clone();
        tokio::spawn(async move {
            Self::download_worker(task_id_for_worker, worker_arc).await;
        });

        Ok(task_id)
    }

    /// Scan persisted manifest for orphaned `.part` files — safe on a blocking thread (may stat large files).
    pub fn gather_recovered_tasks() -> Vec<DownloadTask> {
        let manifest = load_manifest();
        if manifest.is_empty() {
            return Vec::new();
        }
        log::info!(
            "[download] Checking {} manifest entries for recoverable .part files",
            manifest.len()
        );

        let mut recovered = Vec::new();
        let mut stale = 0usize;

        for (task_id, entry) in manifest {
            // Xet delta updates operate on an existing local .gguf whose old file size
            // can be >= the new Hub size; NEVER run `final_file_complete`'s size fallback
            // on them or untouched shards get silently dropped on restart!
            if entry.task_kind == TASK_KIND_XET {
                let already_updated = !entry.lfs_oid.is_empty()
                    && crate::model_cache::get_hf_metadata(&entry.dest_path)
                        .is_some_and(|m| m.lfs_oid == entry.lfs_oid);
                if already_updated || !std::path::Path::new(&entry.dest_path).is_file() {
                    stale += 1;
                    remove_task_from_manifest(&task_id);
                    continue;
                }
                recovered.push(DownloadTask {
                    id: task_id.clone(),
                    hf_model_id: entry.hf_model_id,
                    file_name: entry.file_name,
                    download_url: entry.download_url,
                    total_bytes: entry.total_bytes,
                    downloaded_bytes: entry.downloaded_bytes,
                    status: DownloadStatus::Paused,
                    dest_path: entry.dest_path,
                    speed_bps: 0,
                    pause_offset: 0,
                    error: None,
                    status_message: Some("Xet delta · paused (click RESUME to continue)".to_string()),
                    retry_count: 0,
                    eta_seconds: 0,
                    hf_author: entry.hf_author,
                    quant_type: entry.quant_type,
                    lfs_oid: entry.lfs_oid,
                    source_tag: entry.source_tag,
                    expected_sha256: entry.expected_sha256,
                    batch_id: entry.batch_id,
                    task_kind: TASK_KIND_XET.to_string(),
                    priority: entry.priority,
                });
                continue;
            }

            // The final file is already in place: the row is a leftover from a
            // finalize that crashed between rename and manifest cleanup (or a
            // resurrected row). Recovering it as Paused reports "N GB already
            // downloaded" for bytes that were successfully moved.
            if final_file_complete(&entry.dest_path, entry.total_bytes, &entry.lfs_oid) {
                stale += 1;
                remove_task_from_manifest(&task_id);
                continue;
            }

            let partial_path = partial_download_path(&entry.dest_path);
            let on_disk = std::fs::metadata(&partial_path)
                .ok()
                .map(|m| m.len())
                .unwrap_or(0);

            // Nothing on disk and nothing claimed: genuinely never started.
            if on_disk == 0 && entry.downloaded_bytes == 0 {
                stale += 1;
                continue;
            }

            // A batched shard with no `.part` has nothing to resume: the batch
            // record owns the shard set and requeues a clean task at 0. Keeping
            // the row only shows a paused "18 GB already downloaded" task for
            // bytes that no longer exist.
            if on_disk == 0 && entry.batch_id.is_some() {
                stale += 1;
                remove_task_from_manifest(&task_id);
                continue;
            }

            let resume_from = resume_offset(on_disk, entry.total_bytes);
            log::info!(
                "[download] Recovering .part file: {} ({} bytes on disk, row claimed {}, resume at {})",
                partial_path,
                on_disk,
                entry.downloaded_bytes,
                resume_from
            );

            // Bytes that were already downloaded but are not where the row says they
            // are: keep the row so the loss is visible and the batch stays registered,
            // and let the worker start a clean file instead of appending at a stale offset.
            let missing = on_disk == 0;

            recovered.push(DownloadTask {
                id: task_id.clone(),
                hf_model_id: entry.hf_model_id,
                file_name: entry.file_name,
                download_url: entry.download_url,
                total_bytes: entry.total_bytes,
                downloaded_bytes: resume_from,
                status: DownloadStatus::Paused,
                dest_path: entry.dest_path,
                speed_bps: 0,
                pause_offset: resume_from,
                error: None,
                status_message: if missing {
                    Some(format!(
                        "Partial data missing at the recorded path ({} already downloaded) — will restart from 0",
                        crate::model_catalog::calc_size_str_from_bytes(entry.downloaded_bytes)
                    ))
                } else {
                    None
                },
                retry_count: 0,
                eta_seconds: 0,
                hf_author: entry.hf_author,
                quant_type: entry.quant_type,
                lfs_oid: entry.lfs_oid,
                source_tag: entry.source_tag,
                expected_sha256: entry.expected_sha256,
                batch_id: entry.batch_id,
                task_kind: entry.task_kind,
                priority: entry.priority,
            });
        }

        let (recovered, dropped_duplicates) = dedupe_recovered_tasks(recovered);
        if !dropped_duplicates.is_empty() {
            log::warn!(
                "[download] Pruned {} duplicate manifest entr(y/ies) targeting the same destination",
                dropped_duplicates.len()
            );
            remove_tasks_from_manifest(&dropped_duplicates);
        }

        if !recovered.is_empty() {
            log::info!(
                "[download] Gathered {} recoverable download(s) ({} stale manifest entries discarded)",
                recovered.len(),
                stale
            );
        }
        recovered
    }

    /// Insert tasks gathered by [`Self::gather_recovered_tasks`] — keep lock hold minimal.
    pub fn insert_recovered_tasks(&mut self, tasks: Vec<DownloadTask>) {
        if tasks.is_empty() {
            return;
        }
        let (deduped, mut dropped_ids) = dedupe_recovered_tasks(tasks);
        let mut inserted = 0usize;
        for task in deduped {
            if self.has_active_task_for_dest(&task.dest_path) {
                if !self.tasks.contains_key(&task.id) {
                    dropped_ids.push(task.id);
                }
                continue;
            }
            self.tasks.insert(task.id.clone(), task);
            inserted += 1;
        }
        if !dropped_ids.is_empty() {
            remove_tasks_from_manifest(&dropped_ids);
        }
        if inserted > 0 {
            log::info!("[download] Recovered {} orphaned download(s) into queue", inserted);
        }
    }

    /// Recreate download tasks for sharded-batch parts left incomplete after a restart.
    ///
    /// Shards are removed from `download_tasks.json` as soon as each individual shard
    /// finishes (they stay as `.part` until the whole batch is ready). If the app stops
    /// after one shard completes but before the batch finalizes, recovery finds no task
    /// for the incomplete siblings and the batch would silently vanish from the queue.
    /// This reconciles each persisted batch against on-disk progress and re-queues any
    /// part that is not already complete and does not already have a task.
    ///
    /// Returns the number of tasks created.
    pub fn requeue_orphaned_batch_parts(&mut self) -> usize {
        let mut created = 0usize;
        let batch_ids: Vec<String> = self.quant_batches.keys().cloned().collect();
        for batch_id in batch_ids {
            let Some(batch) = self.quant_batches.get(&batch_id).cloned() else {
                continue;
            };
            for part in &batch.parts {
                // Skip parts already fully on disk (`.gguf` or `.part` at expected size).
                if part_bytes_ready(&part.dest_path, part.total_bytes, &part.lfs_oid) {
                    continue;
                }
                // Skip if any active task already owns this destination (regardless of batch_id
                // or path casing/separators) or if this batch already completed it.
                let part_key = canonical_dest_key(&part.dest_path);
                if self.has_active_task_for_dest(&part.dest_path)
                    || (!part_key.is_empty()
                        && self.tasks.values().any(|t| {
                            t.batch_id.as_deref() == Some(&batch_id)
                                && t.status == DownloadStatus::Completed
                                && canonical_dest_key(&t.dest_path) == part_key
                        }))
                {
                    continue;
                }
                self.remove_failed_tasks_for_dest(&part.dest_path);
                // Resume from whatever partial bytes already exist on disk.
                let resume_from = resume_offset(partial_len(&part.dest_path), part.total_bytes);
                let task_id = generate_task_id();
                // Paused (not Queued) → UI shows "Resume" button; Queued only shows "Cancel".
                let task = DownloadTask {
                    id: task_id.clone(),
                    hf_model_id: batch.hf_model_id.clone(),
                    file_name: part.file_name.clone(),
                    download_url: part.download_url.clone(),
                    total_bytes: part.total_bytes,
                    downloaded_bytes: resume_from,
                    status: DownloadStatus::Paused,
                    dest_path: part.dest_path.clone(),
                    speed_bps: 0,
                    pause_offset: resume_from,
                    error: None,
                    status_message: None,
                    retry_count: 0,
                    eta_seconds: 0,
                    hf_author: batch.hf_author.clone(),
                    quant_type: batch.quant_type.clone(),
                    expected_sha256: expected_hex(&part.lfs_oid),
                    source_tag: String::new(),
                    lfs_oid: part.lfs_oid.clone(),
                    batch_id: Some(batch_id.clone()),
                    task_kind: TASK_KIND_HF.to_string(),
                priority: 100,
                };
                persist_task_to_manifest(&task);
                self.tasks.insert(task_id.clone(), task);
                created += 1;
                log::info!(
                    "[download] Re-queued orphaned batch part {} (resume from {} bytes)",
                    part.file_name,
                    resume_from
                );
            }
        }
        if created > 0 {
            log::info!("[download] Reconciliation: {} task(s) re-queued", created);
        }
        created
    }

    /// After recovery or when all batch parts finish — rename `.part` → `.gguf` together.
    pub fn try_finalize_pending_batches(&mut self) {
        let batch_ids: Vec<String> = self.quant_batches.keys().cloned().collect();
        for batch_id in batch_ids {
            if let Err(e) = try_finalize_quant_batch_sync(self, &batch_id) {
                log::debug!("[download] Batch {} not ready to finalize: {}", batch_id, e);
            }
        }
    }

    /// Pause a running download. Worker flushes progress and sets `pause_offset` on exit.
    pub fn pause_task(&mut self, task_id: &str) -> Result<(), String> {
        match self.tasks.get_mut(task_id) {
            Some(task) if is_toolchain_task(task) => Err(
                "SDK component installs cannot be paused; cancel and restart to reuse already-verified archives."
                    .to_string(),
            ),
            Some(task) => match task.status {
                DownloadStatus::Downloading | DownloadStatus::Queued => {
                    task.status = DownloadStatus::Paused;
                    task.speed_bps = 0;
                    task.eta_seconds = 0;
                    Ok(())
                }
                _ => Err(format!("Task {} is not downloading (status: {:?})", task_id, task.status)),
            },
            None => Err(format!("Task {} not found", task_id)),
        }
    }

    /// Cancel a download. Marks the task (and every shard in its quant batch) Failed,
    /// drops recovery manifests so restart will not re-queue, and returns `.part`
    /// paths the caller should delete after workers close their file handles.
    /// Never deletes a finished `.gguf`.
    pub fn cancel_task(&mut self, task_id: &str) -> Result<Vec<String>, String> {
        if let Ok(flags) = VENDOR_CANCEL_FLAGS.lock() {
            if let Some(flag) = flags.get(task_id) {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let Some(task) = self.tasks.get(task_id) else {
            return Err(format!("Task {} not found", task_id));
        };
        let batch_id = task.batch_id.clone();
        let dest_path = task.dest_path.clone();
        let is_tc = is_toolchain_task(task);
        let label = if task.hf_model_id.is_empty() {
            task.file_name.clone()
        } else {
            format!("{} / {}", task.hf_model_id, task.quant_type)
        };
        self.vendor_task_requests.remove(task_id);

        let mut part_paths: Vec<String> = Vec::new();
        let mut manifest_ids: Vec<String> = Vec::new();

        if let Some(bid) = batch_id {
            if let Some(batch) = self.quant_batches.remove(&bid) {
                save_quant_batches(&self.quant_batches);
                for part in &batch.parts {
                    part_paths.push(partial_download_path(&part.dest_path));
                }
                crate::output_console::emit_blackwell_output_console_utils_line(
                    format!(
                        "[download] cancel {} — dropping batch {} ({} shard(s))",
                        label,
                        bid,
                        batch.parts.len()
                    ),
                    crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
                );
            }
            for t in self.tasks.values_mut() {
                if t.batch_id.as_deref() == Some(bid.as_str()) {
                    t.status = DownloadStatus::Failed;
                    t.error = Some("Cancelled".to_string());
                    t.speed_bps = 0;
                    t.eta_seconds = 0;
                    manifest_ids.push(t.id.clone());
                    part_paths.push(partial_download_path(&t.dest_path));
                }
            }
        } else {
            if let Some(t) = self.tasks.get_mut(task_id) {
                t.status = DownloadStatus::Failed;
                t.error = Some("Cancelled".to_string());
                t.speed_bps = 0;
                t.eta_seconds = 0;
            }
            manifest_ids.push(task_id.to_string());
            if !is_tc {
                part_paths.push(partial_download_path(&dest_path));
            }
            crate::output_console::emit_blackwell_output_console_utils_line(
                format!("[download] cancel {label}"),
                crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
            );
        }

        part_paths.sort();
        part_paths.dedup();

        for id in &manifest_ids {
            remove_task_from_manifest(id);
        }

        if let Some(t) = self.tasks.get(task_id) {
            record_download_history(history_from_task(t, "cancelled"));
        }

        log::info!(
            "[download] cancelled {} — {} .part path(s) to delete, {} manifest row(s) dropped",
            task_id,
            part_paths.len(),
            manifest_ids.len()
        );
        Ok(part_paths)
    }

    /// Resume a paused download (or retry a failed app/provider/toolchain task).
    pub async fn resume_download(
        &mut self,
        task_id: String,
        self_arc: Arc<RwLock<Self>>,
    ) -> Result<(), String> {
        // Vendor-direct SDK tasks never go through single-file `download_worker`:
        // retrying replays `start_toolchain_download` with the saved pack/overrides,
        // automatically reusing any SHA-256-verified archives left in `sdk/.cache/`.
        if let Some(task) = self.tasks.get(&task_id) {
            if is_toolchain_task(task) {
                match task.status {
                    DownloadStatus::Failed if task.error.as_deref() != Some("Cancelled") => {
                        let (pack_key, cuda_ver, msvc_pref) = self
                            .vendor_task_requests
                            .remove(&task_id)
                            .unwrap_or_else(|| (task.quant_type.clone(), None, None));
                        self.tasks.remove(&task_id);
                        return self
                            .start_toolchain_download(
                                Some(pack_key),
                                cuda_ver,
                                msvc_pref,
                                self_arc,
                            )
                            .await
                            .map(|_| ());
                    }
                    DownloadStatus::Failed => {
                        return Err(
                            "Cancelled SDK download cannot be resumed; start a new install."
                                .to_string(),
                        );
                    }
                    DownloadStatus::Queued | DownloadStatus::Downloading | DownloadStatus::Scanning => {
                        return Err(format!(
                            "Task {} is already active (status: {:?})",
                            task_id, task.status
                        ));
                    }
                    _ => {
                        return Err(format!(
                            "SDK task {} cannot be resumed (status: {:?})",
                            task_id, task.status
                        ));
                    }
                }
            }
        }

        if let Some(target_dest) = self
            .tasks
            .get(&task_id)
            .filter(|t| !is_toolchain_task(t))
            .map(|t| t.dest_path.clone())
        {
            let target_key = canonical_dest_key(&target_dest);
            if !target_key.is_empty()
                && self.tasks.values().any(|other| {
                    other.id != task_id
                        && matches!(
                            other.status,
                            DownloadStatus::Queued
                                | DownloadStatus::Downloading
                                | DownloadStatus::Scanning
                        )
                        && canonical_dest_key(&other.dest_path) == target_key
                })
            {
                return Err("Another download for this file is already running".to_string());
            }
        }

        match self.tasks.get_mut(&task_id) {
            Some(task) => match task.status {
                DownloadStatus::Failed if task.error.as_deref() == Some("Cancelled") => Err(
                    "Cancelled download cannot be resumed; start a new download.".to_string(),
                ),
                DownloadStatus::Paused | DownloadStatus::Failed
                    if task.task_kind == TASK_KIND_XET =>
                {
                    let has_live_worker = self.active_xet_workers.contains(&task_id);
                    task.status = DownloadStatus::Downloading;
                    task.error = None;
                    if !has_live_worker {
                        task.status_message = Some("Xet delta planning…".to_string());
                        let dest_path = task.dest_path.clone();
                        let download_url = task.download_url.clone();
                        let lfs_oid = task.lfs_oid.clone();
                        let hf_model_id = task.hf_model_id.clone();
                        let hf_author = task.hf_author.clone();
                        let quant_type = task.quant_type.clone();
                        let file_name = task.file_name.clone();
                        let app_handle = self.app_update_handle.clone();
                        self.active_xet_workers.insert(task_id.clone());
                        tokio::spawn(async move {
                            crate::downloads::run_recovered_xet_task(
                                self_arc,
                                app_handle,
                                task_id,
                                dest_path,
                                download_url,
                                lfs_oid,
                                hf_model_id,
                                hf_author,
                                quant_type,
                                file_name,
                            )
                            .await;
                        });
                    }
                    Ok(())
                }
                DownloadStatus::Paused | DownloadStatus::Failed => {
                    // Re-derive from the file instead of trusting the row. Works for both
                    // user-paused transfers and tasks halted by a network dropout / error,
                    // resuming cleanly from on-disk bytes (or byte 0 if none arrived yet).
                    let resume_from = resume_offset(partial_len(&task.dest_path), task.total_bytes);
                    task.downloaded_bytes = resume_from;
                    task.pause_offset = resume_from;
                    task.retry_count = 0;
                    task.status = DownloadStatus::Queued;
                    task.error = None;
                    task.status_message = None;
                    task.speed_bps = 0;
                    task.eta_seconds = 0;

                    persist_task_to_manifest(task);

                    let worker_arc = self_arc;
                    tokio::spawn(async move {
                        Self::download_worker(task_id, worker_arc).await;
                    });

                    Ok(())
                }
                DownloadStatus::Queued | DownloadStatus::Downloading => {
                    Err(format!("Task {} is already active (status: {:?})", task_id, task.status))
                }
                _ => Err(format!("Task {} is not paused or failed (status: {:?})", task_id, task.status)),
            },
            None => Err(format!("Task {} not found", task_id)),
        }
    }

    /// Get all download tasks.
    pub fn get_all_tasks(&self) -> Vec<DownloadTask> {
        self.tasks.values().cloned().collect()
    }

    /// Set queue priority for a task. Returns the new priority on success.
    pub fn set_task_priority(&mut self, task_id: &str, priority: u32) -> Result<u32, String> {
        let task = self.tasks.get_mut(task_id).ok_or("Task not found")?;
        if !matches!(task.status, crate::types::DownloadStatus::Queued | crate::types::DownloadStatus::Paused) {
            return Err("Only queued or paused tasks can be reprioritized".to_string());
        }
        task.priority = priority;
        update_manifest_priorities_if_present(&[(task_id.to_string(), priority)]);
        Ok(priority)
    }

    /// Move a queued or paused task one slot up or down within its status group by
    /// normalizing that group's priorities (10, 20, 30, …) and swapping with its neighbor.
    /// Ordering matches both `can_claim_download_slot` and `ModelHubDownloads`:
    /// `(priority ASC, id ASC)` (highest priority first, FIFO tie-breaker).
    fn swap_priority_neighbor(&mut self, task_id: &str, move_up: bool) -> Result<u32, String> {
        let status = self
            .tasks
            .get(task_id)
            .ok_or_else(|| "Task not found".to_string())?
            .status
            .clone();
        if !matches!(status, DownloadStatus::Queued | DownloadStatus::Paused) {
            return Err("Only queued or paused tasks can be moved".to_string());
        }

        let mut group: Vec<(String, u32)> = self
            .tasks
            .values()
            .filter(|t| t.status == status)
            .map(|t| (t.id.clone(), t.priority))
            .collect();

        // Match slot scheduler and ModelHubDownloads queue order: priority asc, then FIFO id asc.
        group.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let Some(pos) = group.iter().position(|(id, _)| id == task_id) else {
            return Err("Task not in active queue".to_string());
        };

        let target = if move_up {
            pos.checked_sub(1)
        } else if pos + 1 < group.len() {
            Some(pos + 1)
        } else {
            None
        };

        if let Some(swap_idx) = target {
            group.swap(pos, swap_idx);
        }

        let mut new_priority = 100u32;
        let mut updates = Vec::with_capacity(group.len());
        for (idx, (id, _)) in group.iter().enumerate() {
            let p = ((idx as u32) + 1) * 10;
            if let Some(t) = self.tasks.get_mut(id) {
                t.priority = p;
                updates.push((id.clone(), p));
                if id == task_id {
                    new_priority = p;
                }
            }
        }
        update_manifest_priorities_if_present(&updates);
        Ok(new_priority)
    }

    /// True when `task_id` is `Queued`, a concurrency slot is free, and no other
    /// `Queued` task ranks ahead of it under `(priority ASC, id ASC)`.
    fn can_claim_download_slot(&self, task_id: &str) -> bool {
        if self.active_download_count() >= self.max_concurrent {
            return false;
        }
        let Some(me) = self.tasks.get(task_id) else {
            return false;
        };
        if me.status != DownloadStatus::Queued {
            return false;
        }
        !self.tasks.values().any(|other| {
            other.id != task_id
                && other.status == DownloadStatus::Queued
                && (other.priority, other.id.as_str()) < (me.priority, me.id.as_str())
        })
    }

    /// Move a task up one slot in the queue (lower priority number = higher priority).
    pub fn bump_priority_up(&mut self, task_id: &str) -> Result<u32, String> {
        self.swap_priority_neighbor(task_id, true)
    }

    /// Move a task down one slot in the queue (higher priority number = lower priority).
    pub fn bump_priority_down(&mut self, task_id: &str) -> Result<u32, String> {
        self.swap_priority_neighbor(task_id, false)
    }

    /// Remove completed/failed tasks older than the last 20 entries (keeps history).
    pub fn remove_completed(&mut self) {
        let mut sorted: Vec<&DownloadTask> = self.tasks.values().collect();
        sorted.sort_by_key(|t| match t.status {
            DownloadStatus::Completed | DownloadStatus::Failed => t.downloaded_bytes,
            _ => 0,
        });

        if sorted.len() > 20 {
            let to_remove: Vec<String> = sorted[..sorted.len() - 20]
                .iter()
                .filter(|t| matches!(t.status, DownloadStatus::Completed | DownloadStatus::Failed))
                .map(|t| t.id.clone())
                .collect();

            // In-memory removal under lock.
            for id in &to_remove {
                self.tasks.remove(id);
                self.vendor_task_requests.remove(id);
            }

            // Manifest cleanup — batch outside lock on blocking pool.
            let ids = to_remove.clone();
            std::thread::spawn(move || {
                for id in &ids {
                    remove_task_from_manifest(id);
                }
            });
        }
    }

    /// Get the count of currently downloading tasks.
    pub fn active_download_count(&self) -> usize {
        self.tasks
            .values()
            .filter(|t| matches!(t.status, DownloadStatus::Downloading))
            .count()
    }

    /// True when the same resolved destination already has a queued/active/paused/scanning task.
    pub fn has_active_task_for_dest(&self, dest_path: &str) -> bool {
        let target = canonical_dest_key(dest_path);
        if target.is_empty() {
            return false;
        }
        self.tasks.values().any(|t| {
            is_active_download_status(&t.status) && {
                let existing = canonical_dest_key(&t.dest_path);
                !existing.is_empty() && existing == target
            }
        })
    }

    /// Resolved final paths for queued/active/paused tasks — hide from model catalog until complete.
    #[allow(dead_code)]
    pub fn in_progress_dest_paths(&self) -> HashSet<String> {
        self.tasks
            .values()
            .filter(|t| {
                matches!(
                    t.status,
                    DownloadStatus::Queued | DownloadStatus::Downloading | DownloadStatus::Paused
                )
            })
            .map(|t| {
                crate::config::resolve_path(&t.dest_path)
                    .to_string_lossy()
                    .to_string()
            })
            .collect()
    }

    /// The actual download loop — runs in a spawned tokio task.
    async fn download_worker(task_id: String, manager: Arc<RwLock<Self>>) {
        // HF's /resolve/main/ returns 302 → signed CAS URL. We need Range header preserved through redirect,
        // but reqwest strips custom headers on cross-host redirects by default. Manual follow:
        let base_client = match reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(20))
            .read_timeout(std::time::Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                mark_failed(&manager, &task_id, format!("Failed to build HTTP client: {e}")).await;
                return;
            }
        };

        // Wait for a slot to open (under max_concurrent) and claim it atomically
        // under a single write lock so `(priority ASC, id ASC)` order and concurrency
        // limits hold without races.
        let (url, dest_path, partial_path, start_offset, total_bytes, use_github_auth) = loop {
            let claimed = {
                let mut dm = manager.write().await;
                let Some(status) = dm.tasks.get(&task_id).map(|t| t.status.clone()) else {
                    return;
                };
                match status {
                    DownloadStatus::Queued => {
                        if dm.can_claim_download_slot(&task_id) {
                            let task = dm.tasks.get_mut(&task_id).expect("task exists");
                            // The `.part` on disk decides where this resume starts, whatever the
                            // row claims. Opening an existing file at offset 0 would append a
                            // second copy of the whole model, pass the byte-count gate, and then
                            // be deleted by the digest gate.
                            let start_offset = resume_offset(partial_len(&task.dest_path), task.total_bytes);
                            task.status = DownloadStatus::Downloading;
                            task.downloaded_bytes = start_offset;
                            task.pause_offset = start_offset;
                            Some((
                                task.download_url.clone(),
                                task.dest_path.clone(),
                                partial_download_path(&task.dest_path),
                                start_offset,
                                task.total_bytes,
                                needs_github_auth(task),
                            ))
                        } else {
                            None
                        }
                    }
                    DownloadStatus::Downloading => {
                        log::warn!("[download] Worker skipped — task {} already downloading", task_id);
                        return;
                    }
                    _ => return,
                }
            };
            if let Some(info) = claimed {
                break info;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        };

        // Already whole on disk — a recovered row can be. Fetching would ask for a range
        // past EOF (416); go straight to the digest gate, which also finalizes the batch
        // when this was the last missing shard.
        if total_bytes > 0 && start_offset >= total_bytes {
            mark_completed_worker(&manager, &task_id, &dest_path).await;
            return;
        }

        if let Some(parent) = Path::new(&partial_path).parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = fs::create_dir_all(parent).await {
                    mark_failed(&manager, &task_id, format!("Failed to create directory: {}", e)).await;
                    return;
                }
            }
        }

        // Open the partial file at the reconciled offset — never a bare append: the
        // offset may sit behind bytes already on disk (moved file) or the file may be
        // longer than the remote, and `set_len` is what keeps the file a clean prefix.
        let mut file = match OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&partial_path)
            .await
        {
            Ok(f) => f,
            Err(e) => {
                mark_failed(&manager, &task_id, format!("Failed to open file: {}", e)).await;
                return;
            }
        };

        let mut current_offset = start_offset;
        let mut retry_count: u32 = 0;

        'transfer: loop {
            if let Err(e) = file.set_len(current_offset).await {
                mark_failed(&manager, &task_id, format!("Failed to size partial file: {}", e)).await;
                return;
            }
            if let Err(e) = file.seek(std::io::SeekFrom::Start(current_offset)).await {
                mark_failed(&manager, &task_id, format!("Failed to seek partial file: {}", e)).await;
                return;
            }

            // Build HTTP request with optional Range header for resume.
            // HF's /resolve/main/ returns 302 → signed CAS URL; always restart redirects from
            // the canonical `url` on reconnect because signed CDN URLs expire.
            let mut download_url = url.clone();
            let mut redirects: usize = 0;
            let resp: reqwest::Response = loop {
                if should_stop_worker(&manager, &task_id).await {
                    let _ = file.flush().await;
                    finalize_paused_worker(&manager, &task_id).await;
                    return;
                }

                let mut req = base_client.get(&download_url);
                if current_offset > 0 {
                    req = req.header(RANGE, format!("bytes={}-", current_offset));
                }
                if use_github_auth {
                    let is_github_host = reqwest::Url::parse(&download_url)
                        .ok()
                        .and_then(|u| {
                            u.host_str().map(|h| {
                                h.eq_ignore_ascii_case("github.com")
                                    || h.eq_ignore_ascii_case("api.github.com")
                            })
                        })
                        .unwrap_or(false);
                    if is_github_host {
                        req = crate::github_releases::apply_github_auth(req);
                    }
                }
                // Gated HF models need Bearer on hub /resolve only — not on CDN after redirect.
                req = apply_hf_auth_if_hub(req, &download_url);

                let interim = match req.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        if is_transient_reqwest_error(&e) && retry_count < MAX_RETRIES {
                            retry_count += 1;
                            let delay = retry_backoff_ms(retry_count);
                            log::warn!(
                                "[download] Transient error on task {}: {} (retry {}/{} in {}ms)",
                                task_id, e, retry_count, MAX_RETRIES, delay
                            );
                            set_retrying_status(&manager, &task_id, retry_count, "Connection issue").await;
                            if sleep_with_stop_check(&manager, &task_id, delay).await {
                                let _ = file.flush().await;
                                finalize_paused_worker(&manager, &task_id).await;
                                return;
                            }
                            continue 'transfer;
                        }
                        mark_failed(&manager, &task_id, format_network_error(&e)).await;
                        return;
                    }
                };

                let status = interim.status();
                // HF uses 302 (and sometimes 307/308) hub → signed LFS/CAS URL.
                if status.is_redirection() && redirects < 10 {
                    if let Some(loc) = interim.headers().get(reqwest::header::LOCATION) {
                        if let Ok(loc_str) = loc.to_str() {
                            download_url = reqwest::Url::parse(&download_url)
                                .and_then(|base| base.join(loc_str))
                                .map(|u| u.to_string())
                                .unwrap_or_else(|_| loc_str.to_string());
                            redirects += 1;
                            continue;
                        }
                    }
                }

                break interim;
            };

            let status_code = resp.status();
            if is_transient_http_status(status_code.as_u16()) && retry_count < MAX_RETRIES {
                retry_count += 1;
                let delay = retry_backoff_ms(retry_count);
                let code = status_code.as_u16();
                log::warn!(
                    "[download] Transient HTTP {} on task {} (retry {}/{} in {}ms)",
                    code, task_id, retry_count, MAX_RETRIES, delay
                );
                set_retrying_status(&manager, &task_id, retry_count, &format!("Server {code}")).await;
                if sleep_with_stop_check(&manager, &task_id, delay).await {
                    let _ = file.flush().await;
                    finalize_paused_worker(&manager, &task_id).await;
                    return;
                }
                continue 'transfer;
            }

            // Check response status for resume handling
            if current_offset > 0 && status_code.is_success() && status_code != reqwest::StatusCode::PARTIAL_CONTENT {
                // Server ignored the Range, so the body is the whole file and the bytes we
                // already hold are worthless: truncate and count progress from 0.
                drop(file);
                {
                    let mut dm = manager.write().await;
                    if let Some(task) = dm.tasks.get_mut(&task_id) {
                        task.downloaded_bytes = 0;
                        task.pause_offset = 0;
                    }
                }
                file = match OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&partial_path)
                    .await
                {
                    Ok(f) => f,
                    Err(e) => {
                        mark_failed(&manager, &task_id, format!("Failed to open file: {}", e)).await;
                        return;
                    }
                };
            }

            if status_code != reqwest::StatusCode::OK && status_code != reqwest::StatusCode::PARTIAL_CONTENT {
                let code = status_code.as_u16();
                let reason = status_code.canonical_reason().unwrap_or("Unknown");
                let error_msg = match code {
                    401 | 403 if use_github_auth => format!(
                        "GitHub denied access ({code} {reason}). Check rate limits or GitHub PAT in Config → SECRETS."
                    ),
                    401 | 403 => format!(
                        "HF denied access ({code} {reason}). Gated model requires a Hugging Face token \
                         in Config → SECRETS (hf_token) and accepted model access on the Hub page."
                    ),
                    _ => format!("Server error ({code} {reason}) — click RETRY to resume"),
                };
                mark_failed(&manager, &task_id, error_msg).await;
                return;
            }

            // Stream the response body — batch chunks for throughput, update progress periodically.
            let mut stream = resp.bytes_stream();
            let mut speed_samples: Vec<(u128, u64)> = Vec::new();
            let mut last_speed: f64 = 0.0;
            let mut batch_bytes: u64 = 0;
            let mut bytes_this_attempt: u64 = 0;
            let mut stream_err: Option<reqwest::Error> = None;
            let mut progress_interval = tokio::time::interval(std::time::Duration::from_millis(PROGRESS_INTERVAL_MS));
            loop {
                tokio::select! {
                    _ = progress_interval.tick() => {
                        flush_download_progress(
                            &manager,
                            &task_id,
                            &mut batch_bytes,
                            &mut speed_samples,
                            &mut last_speed,
                        )
                        .await;

                        if should_stop_worker(&manager, &task_id).await {
                            let _ = file.flush().await;
                            finalize_paused_worker(&manager, &task_id).await;
                            return;
                        }
                    }

                    chunk_result = stream.next() => {
                        let chunk = match chunk_result {
                            Some(Ok(c)) => c,
                            None => break,
                            Some(Err(e)) => {
                                stream_err = Some(e);
                                break;
                            }
                        };

                        if let Err(e) = file.write_all(&chunk).await {
                            mark_failed(&manager, &task_id, format!("Write error: {}", e)).await;
                            return;
                        }
                        let len = chunk.len() as u64;
                        batch_bytes += len;
                        bytes_this_attempt += len;
                        if retry_count > 0 && bytes_this_attempt >= RETRY_RESET_PROGRESS_BYTES {
                            retry_count = 0;
                            let mut dm = manager.write().await;
                            if let Some(task) = dm.tasks.get_mut(&task_id) {
                                task.retry_count = 0;
                                task.status_message = None;
                            }
                        }
                    }
                }
            }

            flush_download_progress(
                &manager,
                &task_id,
                &mut batch_bytes,
                &mut speed_samples,
                &mut last_speed,
            )
            .await;
            let _ = file.flush().await;

            if should_stop_worker(&manager, &task_id).await {
                finalize_paused_worker(&manager, &task_id).await;
                return;
            }

            current_offset = resume_offset(partial_len(&dest_path), total_bytes);
            {
                let mut dm = manager.write().await;
                if let Some(task) = dm.tasks.get_mut(&task_id) {
                    task.downloaded_bytes = current_offset;
                    task.pause_offset = current_offset;
                }
            }

            if let Some(e) = stream_err {
                if retry_count < MAX_RETRIES {
                    retry_count += 1;
                    let delay = retry_backoff_ms(retry_count);
                    log::warn!(
                        "[download] Stream error on task {} at {} bytes: {} (retry {}/{} in {}ms)",
                        task_id, current_offset, e, retry_count, MAX_RETRIES, delay
                    );
                    set_retrying_status(&manager, &task_id, retry_count, "Connection lost").await;
                    if sleep_with_stop_check(&manager, &task_id, delay).await {
                        finalize_paused_worker(&manager, &task_id).await;
                        return;
                    }
                    continue 'transfer;
                }
                mark_failed(&manager, &task_id, format_network_error(&e)).await;
                return;
            }

            if !download_bytes_complete(current_offset, total_bytes) {
                if retry_count < MAX_RETRIES {
                    retry_count += 1;
                    let delay = retry_backoff_ms(retry_count);
                    log::warn!(
                        "[download] Early EOF on task {} ({}/{} bytes, retry {}/{} in {}ms)",
                        task_id, current_offset, total_bytes, retry_count, MAX_RETRIES, delay
                    );
                    set_retrying_status(&manager, &task_id, retry_count, "Connection interrupted").await;
                    if sleep_with_stop_check(&manager, &task_id, delay).await {
                        finalize_paused_worker(&manager, &task_id).await;
                        return;
                    }
                    continue 'transfer;
                }
                mark_failed(
                    &manager,
                    &task_id,
                    format!(
                        "Connection closed early ({}/{}) — click RETRY to resume",
                        crate::model_catalog::calc_size_str_from_bytes(current_offset),
                        crate::model_catalog::calc_size_str_from_bytes(total_bytes),
                    ),
                )
                .await;
                return;
            }

            break 'transfer;
        }

        mark_completed_worker(&manager, &task_id, &dest_path).await;
    }
}

/// Exponential retry backoff (1s, 2s, 4s, 8s, 15s capped).
fn retry_backoff_ms(attempt: u32) -> u64 {
    let shift = attempt.saturating_sub(1).min(10);
    RETRY_BASE_DELAY_MS
        .saturating_mul(1u64 << shift)
        .min(RETRY_MAX_DELAY_MS)
}

fn is_transient_http_status(code: u16) -> bool {
    matches!(code, 408 | 429 | 500 | 502 | 503 | 504)
}

fn is_transient_reqwest_error(err: &reqwest::Error) -> bool {
    if err.is_timeout() || err.is_connect() || err.is_body() || err.is_request() {
        return true;
    }
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("connection closed")
        || msg.contains("connection reset")
        || msg.contains("broken pipe")
        || msg.contains("unexpected eof")
        || msg.contains("timed out")
        || msg.contains("dns")
        || msg.contains("network")
        || msg.contains("unreachable")
        || msg.contains("actively refused")
        || msg.contains("forcibly closed")
}

fn format_network_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        return "Connection timed out — check internet and click RETRY".to_string();
    }
    if err.is_connect() {
        return "Connection lost — check internet and click RETRY".to_string();
    }
    if err.is_body() {
        return "Connection interrupted — check internet and click RETRY".to_string();
    }
    let raw = err.to_string();
    let short = raw.split(" for url (").next().unwrap_or(&raw).trim();
    format!("Network error ({short}) — click RETRY to resume")
}

async fn set_retrying_status(
    manager: &Arc<RwLock<DownloadManager>>,
    task_id: &str,
    retry_count: u32,
    reason: &str,
) {
    let mut dm = manager.write().await;
    if let Some(task) = dm.tasks.get_mut(task_id) {
        task.retry_count = retry_count;
        task.speed_bps = 0;
        task.eta_seconds = 0;
        task.status_message = Some(format!(
            "{reason} — retrying ({retry_count}/{MAX_RETRIES})…"
        ));
    }
}

/// Sleep for `delay_ms` in short slices so PAUSE / CANCEL interrupts backoff promptly.
/// Returns `true` if the worker should stop.
async fn sleep_with_stop_check(
    manager: &Arc<RwLock<DownloadManager>>,
    task_id: &str,
    delay_ms: u64,
) -> bool {
    let mut remaining = delay_ms;
    while remaining > 0 {
        let slice = remaining.min(250);
        tokio::time::sleep(std::time::Duration::from_millis(slice)).await;
        remaining = remaining.saturating_sub(slice);
        if should_stop_worker(manager, task_id).await {
            return true;
        }
    }
    false
}

/// Flush batched bytes and update speed/ETA on the task.
async fn flush_download_progress(
    manager: &Arc<RwLock<DownloadManager>>,
    task_id: &str,
    batch_bytes: &mut u64,
    speed_samples: &mut Vec<(u128, u64)>,
    last_speed: &mut f64,
) {
    if *batch_bytes == 0 {
        return;
    }

    let now_ms = Utc::now().timestamp_millis() as u128;
    let mut dm = manager.write().await;
    let Some(task) = dm.tasks.get_mut(task_id) else {
        return;
    };

    task.downloaded_bytes += *batch_bytes;
    *batch_bytes = 0;

    speed_samples.push((now_ms, task.downloaded_bytes));
    if speed_samples.len() > SPEED_SAMPLE_COUNT {
        speed_samples.remove(0);
    }

    if speed_samples.len() >= 2 {
        let (t0, b0) = speed_samples[0];
        let (t1, b1) = *speed_samples.last().unwrap();
        let dt_sec = t1.saturating_sub(t0) as f64 / 1000.0;
        if dt_sec > 0.01 {
            let raw_speed = b1.saturating_sub(b0) as f64 / dt_sec;
            *last_speed = *last_speed * (1.0 - SPEED_SMOOTHING) + raw_speed * SPEED_SMOOTHING;
        }
    }

    task.speed_bps = *last_speed as u64;
    let remaining = task.total_bytes.saturating_sub(task.downloaded_bytes);
    task.eta_seconds = if task.speed_bps > 0 {
        (remaining as f64 / task.speed_bps as f64) as u64
    } else {
        0
    };
}

/// True when the worker should stop without marking the download complete.
async fn should_stop_worker(manager: &Arc<RwLock<DownloadManager>>, task_id: &str) -> bool {
    let dm = manager.read().await;
    matches!(
        dm.tasks.get(task_id).map(|t| &t.status),
        Some(DownloadStatus::Paused) | Some(DownloadStatus::Failed)
    )
}

/// Persist pause position after the worker stops early.
async fn finalize_paused_worker(manager: &Arc<RwLock<DownloadManager>>, task_id: &str) {
    let mut dm = manager.write().await;
    let Some(task) = dm.tasks.get_mut(task_id) else {
        return;
    };
    if matches!(task.status, DownloadStatus::Paused) {
        task.pause_offset = task.downloaded_bytes;
        task.speed_bps = 0;
        task.eta_seconds = 0;
    }
}

fn batch_has_in_flight(dm: &DownloadManager, batch_id: &str) -> bool {
    dm.tasks.values().any(|t| {
        if t.batch_id.as_deref() != Some(batch_id) {
            return false;
        }
        match t.status {
            DownloadStatus::Queued | DownloadStatus::Downloading => true,
            // A paused row whose bytes are already on disk is not work in progress.
            // Counting it blocks finalize forever, so the finished shards stay `.part`
            // and the model never reaches the catalog.
            DownloadStatus::Paused => !part_bytes_ready(&t.dest_path, t.total_bytes, &t.lfs_oid),
            _ => false,
        }
    })
}

fn part_bytes_ready(dest_path: &str, expected_size: u64, lfs_oid: &str) -> bool {
    if crate::config::quant_part_already_downloaded(dest_path, expected_size, lfs_oid) {
        return true;
    }
    let partial = partial_download_path(dest_path);
    let Ok(meta) = std::fs::metadata(&partial) else {
        return false;
    };
    download_bytes_complete(meta.len(), expected_size)
}

/// The FINAL file (not the `.part`) satisfies the expected part. Metadata can be
/// missing when a crash landed between rename and the sidecar write, so fall
/// back to the byte size.
fn final_file_complete(dest_path: &str, expected_size: u64, lfs_oid: &str) -> bool {
    if crate::config::quant_part_already_downloaded(dest_path, expected_size, lfs_oid) {
        return true;
    }
    std::fs::metadata(dest_path)
        .map(|m| download_bytes_complete(m.len(), expected_size))
        .unwrap_or(false)
}

fn save_hf_metadata_for_part(
    dest_path: &str,
    hf_model_id: &str,
    hf_author: &str,
    quant_type: &str,
    total_bytes: u64,
    lfs_oid: &str,
) {
    let repo_name = hf_model_id
        .find('/')
        .map(|pos| hf_model_id[pos + 1..].to_string())
        .unwrap_or_else(|| hf_model_id.to_string());
    let hf_meta = crate::types::HfMetadata {
        hf_model_id: hf_model_id.to_string(),
        author: hf_author.to_string(),
        repo_name,
        tags: Vec::new(),
        downloads: 0,
        likes_count: 0,
        quant_type: quant_type.to_string(),
        file_size_bytes: total_bytes,
        last_modified: String::new(),
        lfs_oid: lfs_oid.to_string(),
    };
    if let Err(e) = crate::model_cache::set_hf_metadata(dest_path, hf_meta) {
        log::warn!("[download] Failed to save HF metadata for {}: {}", dest_path, e);
    }
}

fn finalize_part_on_disk(part: &QuantBatchPart, batch: &QuantDownloadBatch) -> Result<(), String> {
    if crate::config::quant_part_already_downloaded(&part.dest_path, part.total_bytes, &part.lfs_oid) {
        return Ok(());
    }

    let partial = partial_download_path(&part.dest_path);
    if !Path::new(&partial).exists() {
        return Err(format!("Missing partial file: {}", partial));
    }

    if Path::new(&part.dest_path).exists() {
        log::info!("[download] Replacing existing model: {}", part.dest_path);
        if let Err(e) = std::fs::remove_file(&part.dest_path) {
            log::warn!("[download] Failed to remove existing model {}: {}", part.dest_path, e);
        }
    }

    std::fs::rename(&partial, &part.dest_path)
        .map_err(|e| format!("Failed to finalize {}: {}", part.dest_path, e))?;

    save_hf_metadata_for_part(
        &part.dest_path,
        &batch.hf_model_id,
        &batch.hf_author,
        &batch.quant_type,
        part.total_bytes,
        &part.lfs_oid,
    );
    log::info!("[download] Finalized shard: {}", part.dest_path);
    Ok(())
}

fn try_finalize_quant_batch_sync(dm: &mut DownloadManager, batch_id: &str) -> Result<(), String> {
    let batch = dm
        .quant_batches
        .get(batch_id)
        .cloned()
        .ok_or_else(|| "batch not found".to_string())?;

    if batch.parts.len() > 1 && batch_has_in_flight(dm, batch_id) {
        return Err("sibling shards still downloading".to_string());
    }

    if !batch
        .parts
        .iter()
        .all(|p| part_bytes_ready(&p.dest_path, p.total_bytes, &p.lfs_oid))
    {
        return Err("not all shard parts ready".to_string());
    }

    for part in &batch.parts {
        finalize_part_on_disk(part, &batch)?;
    }

    // Rows that only existed to wait for the batch are done now. Leaving them Paused
    // at 100 % shows a finished shard as unfinished forever, and hands the next start a
    // row whose `.part` no longer exists.
    let mut finished_rows: Vec<String> = Vec::new();
    for task in dm.tasks.values_mut() {
        if task.batch_id.as_deref() != Some(batch_id) {
            continue;
        }
        if !part_bytes_ready(&task.dest_path, task.total_bytes, &task.lfs_oid) {
            continue;
        }
        task.status = DownloadStatus::Completed;
        task.downloaded_bytes = task.total_bytes;
        task.pause_offset = 0;
        task.speed_bps = 0;
        task.eta_seconds = 0;
        task.status_message = None;
        finished_rows.push(task.id.clone());
    }
    remove_tasks_from_manifest(&finished_rows);

    dm.quant_batches.remove(batch_id);
    remove_quant_batch(batch_id);

    // No row for this batch may survive the finalize. A pause/fail persist that
    // landed just before the rename can leave a manifest entry with no in-memory
    // task; recovery would resurrect it as a paused shard whose `.part` is gone.
    let stale_ids: Vec<String> = load_manifest()
        .into_iter()
        .filter(|(_, entry)| entry.batch_id.as_deref() == Some(batch_id))
        .map(|(id, _)| id)
        .collect();
    remove_tasks_from_manifest(&stale_ids);

    log::info!(
        "[download] Finalized sharded quant batch {} ({} part(s))",
        batch_id,
        batch.parts.len()
    );
    Ok(())
}

/// Mark a finished download complete — sharded quants keep `.part` until the full batch is ready.
async fn mark_completed_worker(
    manager: &Arc<RwLock<DownloadManager>>,
    task_id: &str,
    dest_path: &str,
) {
    // Read what the post-download step needs. Nothing is mutated yet: a digest failure
    // below must not leave a `Completed` task — or a "completed" history row — behind.
    let (batch_id, is_app, expected_sha256) = {
        let mut dm = manager.write().await;
        let Some(task) = dm.tasks.get_mut(task_id) else {
            return;
        };

        if !matches!(task.status, DownloadStatus::Downloading) {
            return;
        }

        if !download_bytes_complete(task.downloaded_bytes, task.total_bytes) {
            task.status = DownloadStatus::Failed;
            task.error = Some(format!(
                "Download incomplete: {}/{} bytes",
                task.downloaded_bytes, task.total_bytes
            ));
            task.speed_bps = 0;
            task.eta_seconds = 0;
            remove_task_from_manifest(task_id);
            return;
        }

        let expected = task.expected_sha256.clone();
        if expected.is_some() {
            task.status_message = Some("Verifying integrity…".to_string());
        }
        (task.batch_id.clone(), is_app_task(task), expected)
    };

    // Integrity gate — the only place a finished download is accepted. Hashing happens on
    // the `.part` bytes, before any rename or extraction, so an archive that was truncated,
    // corrupted, or substituted in transit can never be applied or executed.
    // `verify_file_integrity` deletes the offending file, so a retry starts from clean bytes.
    //
    // A resumed download re-enters here: `download_worker` calls this after the stream ends
    // even when it transferred zero new bytes, and the manifest entry is removed only after
    // this gate passes — so a crash *during* verification is retried instead of trusted.
    // Only an asset with no digest published upstream gets here without one; the GitHub
    // resolvers refuse those before a single byte is fetched.
    //
    // Known residual, left deliberately: a full-size `.part` whose crash landed *inside*
    // the hash window can still be renamed by a sibling shard's batch finalize without being
    // re-hashed. Reaching it needs write access to our own cache dir, which already owns this
    // process — a corruption case, not a substitution one, and not worth a re-hash pass.
    if let Some(expected) = expected_sha256.as_deref() {
        let partial = partial_download_path(dest_path);
        let verify_path = if Path::new(&partial).exists() {
            partial
        } else {
            dest_path.to_string()
        };
        let verify_total = std::fs::metadata(&verify_path).map(|m| m.len()).unwrap_or(0);
        let hashed = Arc::new(AtomicU64::new(0));

        // Hashing 10-20 GB is a real wait on a slow disk. Feed percent and
        // throughput into the row instead of leaving "Verifying integrity…" opaque.
        let watcher = (verify_total > 0).then(|| {
            let manager = Arc::clone(manager);
            let task_id = task_id.to_string();
            let hashed = Arc::clone(&hashed);
            tokio::spawn(async move {
                let mut last_bytes = 0u64;
                let mut last_at = std::time::Instant::now();
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    let done = hashed.load(Ordering::Relaxed).min(verify_total);
                    if done >= verify_total {
                        break;
                    }
                    let now = std::time::Instant::now();
                    let dt = now.duration_since(last_at).as_secs_f64().max(0.001);
                    let bps = ((done.saturating_sub(last_bytes)) as f64 / dt) as u64;
                    last_bytes = done;
                    last_at = now;
                    let pct = done.saturating_mul(100) / verify_total;
                    let eta = if bps > 0 {
                        (verify_total - done) / bps
                    } else {
                        0
                    };
                    let mut dm = manager.write().await;
                    let Some(task) = dm.tasks.get_mut(&task_id) else {
                        break;
                    };
                    // Paused/cancelled mid-hash: stop reporting, the row is no
                    // longer verifying.
                    if !matches!(task.status, DownloadStatus::Downloading) {
                        break;
                    }
                    task.status_message = Some(format!("Verifying integrity… {pct}%"));
                    task.speed_bps = bps;
                    task.eta_seconds = eta;
                }
            })
        });

        let expected_owned = expected.to_string();
        let hashed_for_hash = Arc::clone(&hashed);
        let outcome = tokio::task::spawn_blocking(move || {
            verify_file_integrity(&verify_path, &expected_owned, &hashed_for_hash)
        })
        .await;
        if let Some(watcher) = watcher {
            watcher.abort();
        }

        let failure = match outcome {
            Ok(Ok(())) => None,
            Ok(Err(reason)) => Some(reason),
            // Panic or cancellation means the bytes are *unverified*, which is not success.
            Err(join_err) => Some(format!("Integrity check did not complete: {join_err}")),
        };

        if let Some(reason) = failure {
            log::error!("[download] Rejecting {} — {reason}", dest_path);
            mark_failed(manager, task_id, reason).await;
            return;
        }
    }

    {
        let mut dm = manager.write().await;
        let Some(task) = dm.tasks.get_mut(task_id) else {
            return;
        };
        // Paused or cancelled while the hash was running: the row must not flip
        // to Completed under the user's action.
        if !matches!(task.status, DownloadStatus::Downloading) {
            return;
        }
        if !is_app {
            task.status = DownloadStatus::Completed;
            record_download_history(history_from_task(task, "completed"));
            if task.task_kind == TASK_KIND_HF {
                let dest = task.dest_path.clone();
                let url = task.download_url.clone();
                tokio::spawn(async move {
                    crate::xet_client::record_recipe_for_completed_download(dest, url).await;
                });
            }
        }
        task.speed_bps = 0;
        task.eta_seconds = 0;
        task.pause_offset = 0;
        task.status_message = None;
    }

    if !is_app {
        remove_task_from_manifest(task_id);
    }

    if let Some(batch_id) = batch_id {
        let mut dm = manager.write().await;
        match try_finalize_quant_batch_sync(&mut dm, &batch_id) {
            Ok(()) => log::info!("[download] Batch {} finalized after {}", batch_id, dest_path),
            Err(e) => log::info!(
                "[download] Shard complete, batch {} waiting: {} ({})",
                batch_id,
                dest_path,
                e
            ),
        }
        return;
    }

    // Single-file download — rename immediately.
    let partial_path = partial_download_path(dest_path);
    let dest_to_rename = dest_path.to_string();
    let task_id_for_finalization = task_id.to_string();

    if Path::new(&dest_to_rename).exists() {
        log::info!("[download] Replacing existing file: {}", dest_to_rename);
        if let Err(e) = std::fs::remove_file(&dest_to_rename) {
            log::warn!("[download] Failed to remove existing file {}: {}", dest_to_rename, e);
        }
    }

    if let Err(e) = std::fs::rename(&partial_path, &dest_to_rename) {
        let mut dm = manager.write().await;
        if let Some(task) = dm.tasks.get_mut(&task_id_for_finalization) {
            task.status = DownloadStatus::Failed;
            task.error = Some(format!("Failed to finalize download: {}", e));
            task.speed_bps = 0;
            task.eta_seconds = 0;
        }
        return;
    }

    if is_app {
        {
            let mut dm = manager.write().await;
            if let Some(task) = dm.tasks.get_mut(&task_id_for_finalization) {
                task.status = DownloadStatus::Scanning;
                task.speed_bps = 0;
                task.eta_seconds = 0;
                task.status_message = Some("Applying portable app update…".to_string());
            }
        }
        remove_task_from_manifest(&task_id_for_finalization);
        let manager_arc = Arc::clone(manager);
        let archive = dest_to_rename.clone();
        tokio::spawn(async move {
            finalize_app_install_worker(&manager_arc, &task_id_for_finalization, &archive).await;
        });
        return;
    }

    let is_provider = {
        let dm = manager.read().await;
        dm.tasks
            .get(&task_id_for_finalization)
            .map(is_provider_task)
            .unwrap_or(false)
    };
    if is_provider {
        {
            let mut dm = manager.write().await;
            if let Some(task) = dm.tasks.get_mut(&task_id_for_finalization) {
                task.status = DownloadStatus::Scanning;
                task.speed_bps = 0;
                task.eta_seconds = 0;
                task.status_message = Some("Extracting engine pack…".to_string());
            }
        }
        remove_task_from_manifest(&task_id_for_finalization);
        let manager_arc = Arc::clone(manager);
        let archive = dest_to_rename.clone();
        tokio::spawn(async move {
            finalize_provider_pack_worker(&manager_arc, &task_id_for_finalization, &archive).await;
        });
        return;
    }

    let dm_snapshot = manager.read().await;
    let cache_data = dm_snapshot.tasks.get(&task_id_for_finalization).map(|t| {
        (
            t.hf_model_id.clone(),
            t.hf_author.clone(),
            t.quant_type.clone(),
            t.total_bytes,
            t.lfs_oid.clone(),
        )
    });
    drop(dm_snapshot);

    if let Some((hf_model_id, hf_author, quant_type, total_bytes, lfs_oid)) = cache_data {
        // Bytes were verified by the gate above; this only records provenance.
        save_hf_metadata_for_part(
            &dest_to_rename,
            &hf_model_id,
            &hf_author,
            &quant_type,
            total_bytes,
            &lfs_oid,
        );
    }

    log::info!("Download complete: {} -> {}", task_id_for_finalization, dest_to_rename);
}

async fn finalize_app_install_worker(
    manager: &Arc<RwLock<DownloadManager>>,
    task_id: &str,
    archive_path: &str,
) {
    let app_handle = {
        let dm = manager.read().await;
        dm.app_update_handle.clone()
    };

    let result = match app_handle {
        Some(handle) => crate::github_releases::apply_app_update_archive(Path::new(archive_path), &handle),
        None => Err("App update session lost — restart download.".to_string()),
    };

    let mut dm = manager.write().await;
    let Some(task) = dm.tasks.get_mut(task_id) else {
        return;
    };

    match result {
        Ok(()) => {
            task.status = DownloadStatus::Completed;
            task.error = Some("App update applied — restarting…".to_string());
            log::info!("[download] App update applied: {task_id}");
        }
        Err(e) => {
            task.status = DownloadStatus::Failed;
            task.error = Some(e);
            log::warn!(
                "[download] App install failed for {task_id}: {}",
                task.error.as_deref().unwrap_or("")
            );
        }
    }
    task.speed_bps = 0;
    task.eta_seconds = 0;
}

async fn finalize_provider_pack_worker(
    manager: &Arc<RwLock<DownloadManager>>,
    task_id: &str,
    archive_path: &str,
) {
    let (provider_id, profile, release_tag, app_handle) = {
        let dm = manager.read().await;
        let handle = dm.app_update_handle.clone();
        match dm.tasks.get(task_id) {
            Some(t) => {
                let mut parts = t.quant_type.splitn(2, ':');
                let p = parts.next().unwrap_or("").to_string();
                let prof = parts.next().unwrap_or("").to_string();
                (p, prof, t.source_tag.clone(), handle)
            }
            None => {
                return;
            }
        }
    };

    let archive = PathBuf::from(archive_path);
    let provider_for_extract = provider_id.clone();
    let profile_for_extract = profile.clone();
    let apply_result = tokio::task::spawn_blocking(move || {
        crate::github_releases::apply_provider_pack_archive(
            &archive,
            &provider_for_extract,
            &profile_for_extract,
        )
    })
    .await;

    // Activate without holding the download manager lock (avoids deadlock + panic fallout).
    let final_status = match apply_result {
        Ok(Ok(server)) => {
            log::info!(
                "[download] Provider pack extracted OK, activating {provider_id}/{profile}"
            );
            let probed = crate::engine_build_info::get_binary_build_info(
                server.to_string_lossy().into_owned(),
            )
            .await
            .ok();
            let activate = match &app_handle {
                Some(handle) => crate::binary_update::activate_provider_pack(
                    handle,
                    &provider_id,
                    &profile,
                    &server,
                    &release_tag,
                    probed,
                ),
                None => Err("App session lost — restart provider download.".into()),
            };
            match activate {
                Ok(()) => {
                    log::info!("[download] Provider pack installed: {task_id}");
                    if let Some(handle) = app_handle.as_ref() {
                        crate::ipc_emit::emit_guarded(
                            handle,
                            "binary-update:download-complete",
                            &crate::binary_update::BinaryUpdateEvent {
                                provider_id: provider_id.clone(),
                                profile: profile.clone(),
                                status: "complete".to_string(),
                                message: format!("Updated {provider_id}/{profile}"),
                            },
                        );
                        crate::ipc_emit::emit_guarded(
                            handle,
                            "download-event",
                            serde_json::json!({
                                "type": "completed",
                                "taskId": task_id,
                                "taskKind": "provider",
                            }),
                        );
                    }
                    (
                        DownloadStatus::Completed,
                        Some(format!("Installed {provider_id}/{profile}")),
                    )
                }
                Err(e) => {
                    log::error!("[download] Provider activate failed: {e}");
                    (DownloadStatus::Failed, Some(e))
                }
            }
        }
        Ok(Err(e)) => {
            log::error!("[download] Provider extract failed: {e}");
            (DownloadStatus::Failed, Some(e))
        }
        Err(e) => {
            log::error!("[download] Provider extract join failed: {e}");
            (
                DownloadStatus::Failed,
                Some(format!("Provider extract task failed: {e}")),
            )
        }
    };

    let mut dm = manager.write().await;
    if let Some(task) = dm.tasks.get_mut(task_id) {
        task.status = final_status.0;
        task.error = final_status.1;
        task.speed_bps = 0;
        task.eta_seconds = 0;
        persist_task_to_manifest(task);
    }
}

/// Normalize a published digest to bare lowercase hex — GitHub's `assets[].digest` and
/// HF's LFS OID both arrive as `sha256:<hex>`.
///
/// `None` means *no usable digest was published*, never "verification not needed":
/// the GitHub resolvers turn it into a hard error before download, and the HF path
/// only sees it for non-LFS entries, which no upstream publishes a SHA-256 for.
fn expected_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex_part = trimmed.strip_prefix("sha256:").unwrap_or(trimmed);
    let is_digest = hex_part.len() == 64 && hex_part.chars().all(|c| c.is_ascii_hexdigit());
    is_digest.then(|| hex_part.to_ascii_lowercase())
}

/// Verify a downloaded file's SHA256 matches the expected digest (bare hex, from
/// `expected_hex`), streaming so a multi-GB archive never lands in memory.
/// Returns `Err(reason)` on any failure — unreadable file, read error, or digest
/// mismatch (the corrupt file is deleted in the mismatch case). Reporting is the
/// caller's job: this runs on the blocking pool, which has **no runtime context**,
/// so reaching for `Handle::current()` here (directly or from a spawned
/// `std::thread`, which never inherits the context) panics with "there is no
/// reactor running". Under REL's `panic = "abort"` that turned a merely corrupt
/// download — or Defender holding the file we just wrote — into a dead app.
fn verify_file_integrity(
    file_path: &str,
    expected_hex: &str,
    hashed: &AtomicU64,
) -> Result<(), String> {
    use std::io::Read;

    let started = std::time::Instant::now();
    let mut hasher = Sha256::new();
    let mut file = std::fs::File::open(file_path)
        .map_err(|e| format!("Failed to open file for integrity check: {e}"))?;

    let mut buf = [0u8; 1024 * 1024]; // 1 MiB buffer for throughput
    let mut total = 0u64;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                total += n as u64;
                hashed.store(total, Ordering::Relaxed);
            }
            Err(e) => return Err(format!("Read error during integrity check: {e}")),
        }
    }

    let secs = started.elapsed().as_secs_f64().max(0.001);
    let actual_hex = hex::encode(hasher.finalize());
    if actual_hex.eq_ignore_ascii_case(expected_hex) {
        log::info!(
            "[download] Integrity OK: {} ({} in {:.1}s, {:.0} MB/s)",
            file_path,
            crate::model_catalog::calc_size_str_from_bytes(total),
            secs,
            total as f64 / 1_048_576.0 / secs,
        );
        return Ok(());
    }

    // Mismatch — remove the corrupt file, then let the caller mark the task failed.
    let err = format!(
        "Integrity check failed: expected sha256:{}, got sha256:{}",
        expected_hex, actual_hex
    );
    log::error!("[download] {}", err);
    if let Err(rm) = std::fs::remove_file(file_path) {
        log::warn!(
            "[download] Could not remove corrupt file {}: {rm}",
            file_path
        );
    }
    Err(err)
}

/// Mark a task as failed with an error message.
async fn mark_failed(manager: &Arc<RwLock<DownloadManager>>, task_id: &str, error_msg: String) {
    // Keep the manifest entry whenever resumable progress exists (any batched shard,
    // any app/provider update, or any single-file download with partial bytes on disk)
    // so a connectivity outage never drops the task on restart either.
    let keep_manifest = {
        let dm = manager.read().await;
        dm.tasks
            .get(task_id)
            .map(|t| {
                !is_toolchain_task(t)
                    && (is_post_download_task(t)
                        || t.batch_id.is_some()
                        || partial_len(&t.dest_path) > 0)
            })
            .unwrap_or(false)
    };

    // Phase 1: Update in-memory state under lock — minimal hold.
    let (app_handle, boc_label) = {
        let mut dm = manager.write().await;
        let dest_key = dm
            .tasks
            .get(task_id)
            .map(|t| canonical_dest_key(&t.dest_path))
            .unwrap_or_default();
        let other_active_owns_dest = !dest_key.is_empty()
            && dm.tasks.values().any(|other| {
                other.id != task_id
                    && is_active_download_status(&other.status)
                    && canonical_dest_key(&other.dest_path) == dest_key
            });
        let label = dm.tasks.get(task_id).map(|t| {
            if t.file_name.is_empty() {
                t.hf_model_id.clone()
            } else {
                t.file_name.clone()
            }
        });
        if let Some(task) = dm.tasks.get_mut(task_id) {
            task.status = DownloadStatus::Failed;
            task.error = Some(error_msg.clone());
            task.speed_bps = 0;
            task.eta_seconds = 0;
            task.status_message = None;
            if keep_manifest && !other_active_owns_dest {
                persist_task_to_manifest(task);
            }
        }
        (dm.app_update_handle.clone(), label)
    };

    if let Some(label) = boc_label {
        crate::output_console::emit_blackwell_output_console_utils_line(
            format!("[download] halted {label}: {error_msg}"),
            crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
        );
    }

    if let Some(handle) = app_handle {
        crate::ipc_emit::emit_guarded(
            &handle,
            "download-event",
            serde_json::json!({
                "type": "failed",
                "taskId": task_id,
            }),
        );
    }

    // Phase 2: Manifest cleanup — outside lock, on blocking pool to avoid stalling tokio workers.
    if !keep_manifest {
        let tid = task_id.to_string();
        tokio::task::spawn_blocking(move || {
            remove_task_from_manifest(&tid);
        });
    }
}

/// Delete `.part` files only. Retries because the worker may still hold the handle on Windows.
pub fn delete_partial_files(paths: &[String]) {
    for path in paths {
        if path.is_empty() {
            continue;
        }
        if !path.ends_with(".part") {
            log::warn!("[download] refuse to delete non-.part on cancel: {path}");
            continue;
        }
        for attempt in 0..12 {
            match std::fs::remove_file(path) {
                Ok(()) => {
                    log::info!("[download] deleted partial {path}");
                    crate::output_console::emit_blackwell_output_console_utils_line(
                        format!("[download] deleted {path}"),
                        crate::output_console::BlackwellOutputConsoleLineStyle::Normal,
                    );
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => {
                    if attempt == 11 {
                        log::warn!("[download] could not delete {path}: {e}");
                        crate::output_console::emit_blackwell_output_console_utils_line(
                            format!("[download] could not delete {path}: {e}"),
                            crate::output_console::BlackwellOutputConsoleLineStyle::Error,
                        );
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
            }
        }
    }
}

/// Generate a strictly monotonic unique task ID using microsecond timestamp.
/// Windows clock resolution can return identical micros in tight loops (e.g.
/// pre-registering multiple shards), so we bump past the previous ID atomically.
fn generate_task_id() -> String {
    static LAST_ID: AtomicU64 = AtomicU64::new(0);
    let now = Utc::now().timestamp_micros().max(0) as u64;
    let mut prev = LAST_ID.load(Ordering::Relaxed);
    loop {
        let next = now.max(prev.saturating_add(1));
        match LAST_ID.compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next.to_string(),
            Err(actual) => prev = actual,
        }
    }
}

/// True when the streamed byte count satisfies the declared file size.
fn download_bytes_complete(downloaded: u64, total: u64) -> bool {
    total == 0 || downloaded >= total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_bytes_complete_allows_unknown_total() {
        assert!(download_bytes_complete(1024, 0));
    }

    #[test]
    fn partial_download_path_appends_suffix() {
        assert_eq!(
            partial_download_path("models/author/repo/model.gguf"),
            "models/author/repo/model.gguf.part"
        );
    }

    #[test]
    fn huggingface_hub_url_detects_hub_not_cdn() {
        assert!(is_huggingface_hub_url(
            "https://huggingface.co/orcarouter/Qwen3.8-27B-Uncensored-GGUF/resolve/main/x.gguf"
        ));
        assert!(is_huggingface_hub_url("https://hf.co/org/repo/resolve/main/x.gguf"));
        assert!(!is_huggingface_hub_url(
            "https://cdn-lfs.huggingface.co/repos/aa/bb/oid?response-content-disposition=x"
        ));
        assert!(!is_huggingface_hub_url(
            "https://cas-server.xethub.hf.co/v1/chunk/..."
        ));
    }


    #[test]
    fn download_bytes_complete_requires_full_file_when_total_known() {
        assert!(!download_bytes_complete(100, 200));
        assert!(download_bytes_complete(200, 200));
        assert!(download_bytes_complete(250, 200));
    }

    #[test]
    fn resume_offset_follows_the_file_not_the_row() {
        // The file is ahead of what the row claims (moved/replaced .part): continue from
        // the file, or a resume would append a second copy from offset 0.
        assert_eq!(resume_offset(7, 100), 7);
        // Nothing on disk: clean start.
        assert_eq!(resume_offset(0, 100), 0);
        // Longer than the remote can never be a clean prefix; the worker truncates.
        assert_eq!(resume_offset(120, 100), 0);
        // Unknown size (no Content-Length): whatever the file holds is the prefix.
        assert_eq!(resume_offset(42, 0), 42);
    }

    #[test]
    fn paused_shard_whose_bytes_are_complete_does_not_block_finalize() {
        let dir = std::env::temp_dir().join(format!("boc-batch-{}", generate_task_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let batch_id = "batch-deepseek".to_string();
        let done_dest = dir.join("a-00001-of-00002.gguf").to_string_lossy().to_string();
        let half_dest = dir.join("a-00002-of-00002.gguf").to_string_lossy().to_string();
        std::fs::write(format!("{done_dest}.part"), vec![0u8; 100]).expect("seed full part");
        std::fs::write(format!("{half_dest}.part"), vec![0u8; 50]).expect("seed half part");

        let mut dm = DownloadManager::new();
        for (id, dest, total) in [
            ("s1", done_dest.as_str(), 100u64),
            ("s2", half_dest.as_str(), 100u64),
        ] {
            let mut task = dummy_task(id, dest, Some(batch_id.clone()), DownloadStatus::Paused);
            task.total_bytes = total;
            task.downloaded_bytes = total;
            dm.tasks.insert(id.to_string(), task);
        }

        // A paused row at 100 % is not work in progress; the unfinished sibling is.
        assert!(batch_has_in_flight(&dm, &batch_id));

        dm.tasks.get_mut("s2").unwrap().status = DownloadStatus::Completed;
        assert!(
            !batch_has_in_flight(&dm, &batch_id),
            "a finished batch must not stay blocked by a paused row whose bytes are on disk"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_task_only_from_downloading() {
        let mut dm = DownloadManager::new();
        let task_id = "test-task".to_string();
        dm.tasks.insert(
            task_id.clone(),
            DownloadTask {
                id: task_id.clone(),
                hf_model_id: "author/model".to_string(),
                file_name: "model.gguf".to_string(),
                download_url: "https://huggingface.co/x".to_string(),
                total_bytes: 1000,
                downloaded_bytes: 400,
                status: DownloadStatus::Downloading,
                dest_path: "models/model.gguf".to_string(),
                speed_bps: 0,
                pause_offset: 0,
                error: None,
                status_message: None,
                retry_count: 0,
                eta_seconds: 0,
                hf_author: "author".to_string(),
                quant_type: "Q4_K_M".to_string(),
                lfs_oid: String::new(),
                expected_sha256: None,
                source_tag: String::new(),
                batch_id: None,
                task_kind: TASK_KIND_HF.to_string(),
                priority: 100,
            },
        );

        dm.pause_task(&task_id).expect("pause should succeed");
        let task = dm.tasks.get(&task_id).unwrap();
        assert_eq!(task.status, DownloadStatus::Paused);
        assert_eq!(task.downloaded_bytes, 400);
    }

    #[test]
    fn in_progress_dest_paths_includes_active_tasks_only() {
        let mut dm = DownloadManager::new();
        dm.tasks.insert(
            "active".to_string(),
            DownloadTask {
                id: "active".to_string(),
                hf_model_id: "a/m".to_string(),
                file_name: "m.gguf".to_string(),
                download_url: "https://x".to_string(),
                total_bytes: 100,
                downloaded_bytes: 10,
                status: DownloadStatus::Downloading,
                dest_path: "models/m.gguf".to_string(),
                speed_bps: 0,
                pause_offset: 0,
                error: None,
                status_message: None,
                retry_count: 0,
                eta_seconds: 0,
                hf_author: "a".to_string(),
                quant_type: "Q4".to_string(),
                lfs_oid: String::new(),
                expected_sha256: None,
                source_tag: String::new(),
                batch_id: None,
                task_kind: TASK_KIND_HF.to_string(),
                priority: 100,
            },
        );
        dm.tasks.insert(
            "done".to_string(),
            DownloadTask {
                id: "done".to_string(),
                hf_model_id: "a/m2".to_string(),
                file_name: "m2.gguf".to_string(),
                download_url: "https://x".to_string(),
                total_bytes: 100,
                downloaded_bytes: 100,
                status: DownloadStatus::Completed,
                dest_path: "models/m2.gguf".to_string(),
                speed_bps: 0,
                pause_offset: 0,
                error: None,
                status_message: None,
                retry_count: 0,
                eta_seconds: 0,
                hf_author: "a".to_string(),
                quant_type: "Q4".to_string(),
                lfs_oid: String::new(),
                expected_sha256: None,
                source_tag: String::new(),
                batch_id: None,
                task_kind: TASK_KIND_HF.to_string(),
                priority: 100,
            },
        );

        let paths = dm.in_progress_dest_paths();
        assert_eq!(paths.len(), 1);
        assert!(paths.iter().any(|p| p.ends_with("models\\m.gguf") || p.ends_with("models/m.gguf")));
    }

    #[test]
    fn has_active_task_for_dest_matches_resolved_paths() {
        let mut dm = DownloadManager::new();
        dm.tasks.insert(
            "active".to_string(),
            DownloadTask {
                id: "active".to_string(),
                hf_model_id: "a/m".to_string(),
                file_name: "m.gguf".to_string(),
                download_url: "https://x".to_string(),
                total_bytes: 100,
                downloaded_bytes: 10,
                status: DownloadStatus::Downloading,
                dest_path: "models/m.gguf".to_string(),
                speed_bps: 0,
                pause_offset: 0,
                error: None,
                status_message: None,
                retry_count: 0,
                eta_seconds: 0,
                hf_author: "a".to_string(),
                quant_type: "Q4".to_string(),
                lfs_oid: String::new(),
                expected_sha256: None,
                source_tag: String::new(),
                batch_id: None,
                task_kind: TASK_KIND_HF.to_string(),
                priority: 100,
            },
        );

        assert!(dm.has_active_task_for_dest("models/m.gguf"));
        assert!(!dm.has_active_task_for_dest("models/other.gguf"));
    }

    #[tokio::test]
    async fn resume_task_rejects_active_states() {
        let manager = Arc::new(RwLock::new(DownloadManager::new()));
        let task_id = "active-task".to_string();
        {
            let mut dm = manager.write().await;
            dm.tasks.insert(
                task_id.clone(),
                DownloadTask {
                    id: task_id.clone(),
                    hf_model_id: "author/model".to_string(),
                    file_name: "model.gguf".to_string(),
                    download_url: "https://huggingface.co/x".to_string(),
                    total_bytes: 1000,
                    downloaded_bytes: 400,
                    status: DownloadStatus::Downloading,
                    dest_path: "models/model.gguf".to_string(),
                    speed_bps: 0,
                    pause_offset: 0,
                    error: None,
                    status_message: None,
                    retry_count: 0,
                    eta_seconds: 0,
                    hf_author: "author".to_string(),
                    quant_type: "Q4_K_M".to_string(),
                    lfs_oid: String::new(),
                    expected_sha256: None,
                    source_tag: String::new(),
                    batch_id: None,
                    task_kind: TASK_KIND_HF.to_string(),
                priority: 100,
                },
            );
        }

        let result = {
            let mut dm = manager.write().await;
            dm.resume_download(task_id, Arc::clone(&manager)).await
        };
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn resume_failed_zero_byte_provider_task_restarts_cleanly() {
        let manager = Arc::new(RwLock::new(DownloadManager::new()));
        let task_id = "failed-fw-block-provider".to_string();
        let tmp_dest = std::env::temp_dir()
            .join("blackwell_test_nonexistent_provider_pack.7z")
            .to_string_lossy()
            .to_string();
        {
            let mut dm = manager.write().await;
            dm.tasks.insert(
                task_id.clone(),
                DownloadTask {
                    id: task_id.clone(),
                    hf_model_id: "Engine ggml-master [edge]".to_string(),
                    file_name: "ENGINE_ggml-master-edge.7z".to_string(),
                    download_url: "http://127.0.0.1:1/ENGINE_ggml-master-edge.7z".to_string(),
                    total_bytes: 120_000_000,
                    downloaded_bytes: 0,
                    status: DownloadStatus::Failed,
                    dest_path: tmp_dest,
                    speed_bps: 0,
                    pause_offset: 0,
                    error: Some("connection refused (firewall)".to_string()),
                    status_message: None,
                    retry_count: 3,
                    eta_seconds: 0,
                    hf_author: "ggml-master".to_string(),
                    quant_type: "ggml-master:edge".to_string(),
                    lfs_oid: String::new(),
                    expected_sha256: Some("0".repeat(64)),
                    source_tag: "v1".to_string(),
                    batch_id: None,
                    task_kind: TASK_KIND_PROVIDER.to_string(),
                    priority: 100,
                },
            );
        }

        let result = {
            let mut dm = manager.write().await;
            let res = dm.resume_download(task_id.clone(), Arc::clone(&manager)).await;
            if res.is_ok() {
                let task = dm.tasks.get(&task_id).expect("task present");
                assert_eq!(task.status, DownloadStatus::Queued);
                assert_eq!(task.downloaded_bytes, 0);
                assert_eq!(task.pause_offset, 0);
                assert_eq!(task.retry_count, 0);
                assert!(task.error.is_none());
            }
            // Remove immediately so background worker exits without touching disk/network.
            dm.tasks.remove(&task_id);
            remove_task_from_manifest(&task_id);
            res
        };
        assert!(result.is_ok(), "0-byte failed provider task must restart cleanly: {:?}", result);
    }

    #[tokio::test]
    async fn vendor_toolchain_task_rejects_pause_and_cancelled_resume() {
        let manager = Arc::new(RwLock::new(DownloadManager::new()));
        let task_id = "vendor-tc-guard-test".to_string();
        {
            let mut dm = manager.write().await;
            dm.tasks.insert(
                task_id.clone(),
                DownloadTask {
                    id: task_id.clone(),
                    hf_model_id: "CUDA 13.4 Runtime".to_string(),
                    file_name: "EDGE · CUDA 13.4 Runtime".to_string(),
                    download_url: "vendor-direct".to_string(),
                    status: DownloadStatus::Downloading,
                    dest_path: "sdk".to_string(),
                    quant_type: "runtime-13.4".to_string(),
                    task_kind: TASK_KIND_TOOLCHAIN.to_string(),
                    ..DownloadTask::default()
                },
            );
            assert!(
                dm.pause_task(&task_id).is_err(),
                "vendor-direct SDK tasks cannot be paused"
            );
            let t = dm.tasks.get_mut(&task_id).unwrap();
            t.status = DownloadStatus::Failed;
            t.error = Some("Cancelled".to_string());
        }

        let res = {
            let mut dm = manager.write().await;
            let r = dm.resume_download(task_id.clone(), Arc::clone(&manager)).await;
            dm.tasks.remove(&task_id);
            r
        };
        assert!(res.is_err(), "cancelled vendor toolchain task must not resume");
    }

    fn dummy_task(id: &str, dest: &str, batch_id: Option<String>, status: DownloadStatus) -> DownloadTask {
        DownloadTask {
            id: id.to_string(),
            hf_model_id: "MiniMaxAI/MiniMax-M2.7-GGUF".to_string(),
            file_name: dest.rsplit(['/', '\\']).next().unwrap_or(dest).to_string(),
            download_url: "https://huggingface.co/x".to_string(),
            total_bytes: 1000,
            downloaded_bytes: 100,
            status,
            dest_path: dest.to_string(),
            speed_bps: 10,
            pause_offset: 100,
            error: None,
            status_message: None,
            retry_count: 0,
            eta_seconds: 0,
            hf_author: "MiniMaxAI".to_string(),
            quant_type: "Q4_K_M".to_string(),
            lfs_oid: String::new(),
            expected_sha256: None,
            source_tag: String::new(),
            batch_id,
            task_kind: TASK_KIND_HF.to_string(),
            priority: 100,
        }
    }

    #[test]
    fn cancel_task_returns_part_path_not_gguf() {
        let mut dm = DownloadManager::new();
        dm.tasks.insert(
            "t1".into(),
            dummy_task("t1", "models/m.gguf", None, DownloadStatus::Downloading),
        );
        let parts = dm.cancel_task("t1").expect("cancel");
        assert_eq!(parts, vec!["models/m.gguf.part".to_string()]);
        let t = dm.tasks.get("t1").unwrap();
        assert_eq!(t.status, DownloadStatus::Failed);
        assert_eq!(t.error.as_deref(), Some("Cancelled"));
    }

    #[test]
    fn cancel_one_shard_drops_whole_batch_so_restart_cannot_revive() {
        let mut dm = DownloadManager::new();
        let batch_id = "batch-minimax".to_string();
        dm.quant_batches.insert(
            batch_id.clone(),
            QuantDownloadBatch {
                id: batch_id.clone(),
                hf_model_id: "MiniMaxAI/MiniMax-M2.7-GGUF".into(),
                quant_type: "Q4_K_M".into(),
                hf_author: "MiniMaxAI".into(),
                parts: vec![
                    QuantBatchPart {
                        dest_path: "models/a-00001-of-00002.gguf".into(),
                        total_bytes: 100,
                        lfs_oid: String::new(),
                        file_name: "a-00001-of-00002.gguf".into(),
                        download_url: "https://x/1".into(),
                    },
                    QuantBatchPart {
                        dest_path: "models/a-00002-of-00002.gguf".into(),
                        total_bytes: 100,
                        lfs_oid: String::new(),
                        file_name: "a-00002-of-00002.gguf".into(),
                        download_url: "https://x/2".into(),
                    },
                ],
            },
        );
        dm.tasks.insert(
            "s1".into(),
            dummy_task(
                "s1",
                "models/a-00001-of-00002.gguf",
                Some(batch_id.clone()),
                DownloadStatus::Downloading,
            ),
        );
        dm.tasks.insert(
            "s2".into(),
            dummy_task(
                "s2",
                "models/a-00002-of-00002.gguf",
                Some(batch_id.clone()),
                DownloadStatus::Queued,
            ),
        );

        let parts = dm.cancel_task("s1").expect("cancel");
        assert!(!dm.quant_batches.contains_key(&batch_id));
        assert_eq!(dm.tasks.get("s1").unwrap().status, DownloadStatus::Failed);
        assert_eq!(dm.tasks.get("s2").unwrap().status, DownloadStatus::Failed);
        assert!(parts.iter().any(|p| p.ends_with("a-00001-of-00002.gguf.part")));
        assert!(parts.iter().any(|p| p.ends_with("a-00002-of-00002.gguf.part")));

        // Batch gone → restart reconciliation must not invent new tasks.
        let created = dm.requeue_orphaned_batch_parts();
        assert_eq!(created, 0);
    }

    #[test]
    fn delete_partial_files_skips_non_part() {
        delete_partial_files(&["models/finished.gguf".into()]);
    }

    #[test]
    fn expected_hex_accepts_only_published_sha256_digests() {
        let hex = "a".repeat(64);
        assert_eq!(expected_hex(&format!("sha256:{hex}")), Some(hex.clone()));
        assert_eq!(expected_hex(&hex.to_ascii_uppercase()), Some(hex.clone()));
        assert_eq!(expected_hex(&format!("  sha256:{hex}  ")), Some(hex.clone()));

        // No digest published, or not a digest at all. A release tag is the specific
        // value that used to arrive here via the overloaded `lfs_oid` field.
        assert_eq!(expected_hex(""), None);
        assert_eq!(expected_hex("sha256:"), None);
        assert_eq!(expected_hex("v1.1.0"), None);
        assert_eq!(expected_hex(&"a".repeat(63)), None);
        assert_eq!(expected_hex(&"z".repeat(64)), None);
    }

    #[test]
    fn verify_file_integrity_accepts_match_and_deletes_mismatch() {
        let dir = std::env::temp_dir().join(format!("boc-integrity-{}", generate_task_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let good_hex = hex::encode(Sha256::digest(b"payload"));

        let good = dir.join("good.bin");
        std::fs::write(&good, b"payload").expect("write");
        let good_str = good.to_string_lossy().to_string();
        let hashed = AtomicU64::new(0);
        assert!(verify_file_integrity(&good_str, &good_hex, &hashed).is_ok());
        assert_eq!(hashed.load(Ordering::Relaxed), 7);
        assert!(verify_file_integrity(&good_str, &good_hex.to_ascii_uppercase(), &hashed).is_ok());

        let bad = dir.join("bad.bin");
        std::fs::write(&bad, b"payload").expect("write");
        let bad_str = bad.to_string_lossy().to_string();
        assert!(verify_file_integrity(&bad_str, &"00".repeat(32), &hashed).is_err());
        assert!(!bad.exists(), "mismatched bytes must be deleted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Recovery must not turn a finalized shard (rename done, sidecar missing)
    /// back into a "partial data missing" paused row.
    #[test]
    fn final_file_complete_falls_back_to_size_without_metadata() {
        let dir = std::env::temp_dir().join(format!("boc-final-{}", generate_task_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");

        let dest = dir.join("shard.gguf");
        std::fs::write(&dest, vec![0u8; 16]).expect("write");
        let dest_str = dest.to_string_lossy().to_string();
        assert!(final_file_complete(&dest_str, 16, "deadbeef"));
        assert!(!final_file_complete(&dest_str, 32, "deadbeef"));

        // A `.part` alone is not a finalized file.
        let other = dir.join("other.gguf");
        let other_str = other.to_string_lossy().to_string();
        std::fs::write(partial_download_path(&other_str), vec![0u8; 16]).expect("write partial");
        assert!(!final_file_complete(&other_str, 16, "deadbeef"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The gate, end to end: wrong bytes never reach the destination, and the task fails
    /// instead of reporting success. Covers provider packs, toolchain archives, installers
    /// and model shards, all of which used to finalize with no digest check at all.
    #[tokio::test]
    async fn digest_mismatch_fails_task_and_never_promotes_the_bytes() {
        let dir = std::env::temp_dir().join(format!("boc-gate-{}", generate_task_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let dest = dir.join("CORE_pack.7z");
        let dest_str = dest.to_string_lossy().to_string();
        let partial = partial_download_path(&dest_str);
        let payload = b"bytes from the wrong asset";
        std::fs::write(&partial, payload).expect("seed partial");

        let manager = Arc::new(RwLock::new(DownloadManager::new()));
        {
            let mut dm = manager.write().await;
            dm.tasks.insert(
                "t-gate".to_string(),
                DownloadTask {
                    id: "t-gate".to_string(),
                    total_bytes: payload.len() as u64,
                    downloaded_bytes: payload.len() as u64,
                    status: DownloadStatus::Downloading,
                    dest_path: dest_str.clone(),
                    expected_sha256: Some("00".repeat(32)),
                    ..dummy_task("t-gate", &dest_str, None, DownloadStatus::Downloading)
                },
            );
        }

        mark_completed_worker(&manager, "t-gate", &dest_str).await;

        {
            let dm = manager.read().await;
            let task = dm.tasks.get("t-gate").expect("task retained for retry");
            assert_eq!(task.status, DownloadStatus::Failed);
            assert!(
                task.error.as_deref().unwrap_or("").contains("Integrity"),
                "failure must name the digest, got {:?}",
                task.error
            );
        }
        assert!(!Path::new(&partial).exists(), "offending .part must be deleted");
        assert!(!dest.exists(), "unverified bytes must never be promoted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slot_claim_uses_priority_then_fifo_and_respects_max_concurrent() {
        let mut dm = DownloadManager::new();
        dm.max_concurrent = 2;

        // 1 active download + 2 queued tasks with equal priority: older id ("t-02") wins.
        dm.tasks.insert(
            "t-01".to_string(),
            dummy_task("t-01", "a.gguf", None, DownloadStatus::Downloading),
        );
        dm.tasks.insert(
            "t-02".to_string(),
            dummy_task("t-02", "b.gguf", None, DownloadStatus::Queued),
        );
        dm.tasks.insert(
            "t-03".to_string(),
            dummy_task("t-03", "c.gguf", None, DownloadStatus::Queued),
        );

        assert!(dm.can_claim_download_slot("t-02"));
        assert!(!dm.can_claim_download_slot("t-03"));

        // Promoting t-03 makes it the sole winner for the free slot.
        dm.bump_priority_up("t-03").expect("promote t-03");
        assert!(dm.can_claim_download_slot("t-03"));
        assert!(!dm.can_claim_download_slot("t-02"));

        // Once max_concurrent slots are occupied, nobody can claim.
        dm.tasks.get_mut("t-03").unwrap().status = DownloadStatus::Downloading;
        assert!(!dm.can_claim_download_slot("t-02"));
    }

    #[test]
    fn bump_priority_swaps_within_queued_group_in_fifo_order() {
        let mut dm = DownloadManager::new();
        dm.tasks.insert(
            "t-01".to_string(),
            dummy_task("t-01", "active.gguf", None, DownloadStatus::Downloading),
        );
        dm.tasks.insert(
            "t-02".to_string(),
            dummy_task("t-02", "q1.gguf", None, DownloadStatus::Queued),
        );
        dm.tasks.insert(
            "t-03".to_string(),
            dummy_task("t-03", "q2.gguf", None, DownloadStatus::Queued),
        );
        dm.tasks.insert(
            "t-04".to_string(),
            dummy_task("t-04", "q3.gguf", None, DownloadStatus::Queued),
        );

        // Moving the last queued task up swaps it with t-03 (never touches Downloading t-01).
        dm.bump_priority_up("t-04").expect("move q3 up");
        assert_eq!(dm.tasks.get("t-01").unwrap().priority, 100);
        assert_eq!(dm.tasks.get("t-02").unwrap().priority, 10);
        assert_eq!(dm.tasks.get("t-04").unwrap().priority, 20);
        assert_eq!(dm.tasks.get("t-03").unwrap().priority, 30);

        // One more bump puts t-04 at #1 up-next ahead of t-02.
        dm.bump_priority_up("t-04").expect("move q3 to top");
        assert_eq!(dm.tasks.get("t-04").unwrap().priority, 10);
        assert_eq!(dm.tasks.get("t-02").unwrap().priority, 20);
        assert_eq!(dm.tasks.get("t-03").unwrap().priority, 30);
    }

    #[test]
    fn xet_slot_claim_respects_priority_and_concurrency_cap() {
        let mut dm = DownloadManager::new();
        dm.max_concurrent = 1;
        dm.tasks.insert(
            "x-01".to_string(),
            dummy_task("x-01", "a.gguf", None, DownloadStatus::Queued),
        );
        dm.tasks.insert(
            "x-02".to_string(),
            dummy_task("x-02", "b.gguf", None, DownloadStatus::Queued),
        );
        dm.set_task_priority("x-02", 10).unwrap();

        assert_eq!(dm.try_claim_xet_download_slot("x-01", None), Some(false));
        assert_eq!(
            dm.try_claim_xet_download_slot("x-02", Some("running".into())),
            Some(true)
        );
        assert_eq!(dm.tasks.get("x-02").unwrap().status, DownloadStatus::Downloading);
        // Concurrency cap=1 blocks x-01 while x-02 is active.
        assert_eq!(dm.try_claim_xet_download_slot("x-01", None), Some(false));
    }

    #[test]
    fn manifest_entry_persists_priority_and_defaults_legacy_rows() {
        let json_with_prio = serde_json::json!({
            "task_id": "t-1",
            "hfModelId": "org/repo",
            "file_name": "m.gguf",
            "download_url": "https://example.invalid/m.gguf",
            "total_bytes": 100,
            "dest_path": "C:/m.gguf",
            "quantType": "Q4_K_M",
            "priority": 20
        });
        let entry: ManifestEntry = serde_json::from_value(json_with_prio).unwrap();
        assert_eq!(entry.priority, 20);

        let json_default = serde_json::json!({
            "task_id": "t-2",
            "hfModelId": "org/repo",
            "file_name": "m.gguf",
            "download_url": "https://example.invalid/m.gguf",
            "total_bytes": 100,
            "dest_path": "C:/m.gguf",
            "quantType": "Q4_K_M"
        });
        let legacy: ManifestEntry = serde_json::from_value(json_default).unwrap();
        assert_eq!(legacy.priority, 100);
    }

    #[test]
    fn has_active_task_for_dest_normalizes_separators_case_and_scanning() {
        let mut dm = DownloadManager::new();
        dm.tasks.insert(
            "t-scan".to_string(),
            dummy_task("t-scan", "models/Author/Repo/File.gguf", None, DownloadStatus::Scanning),
        );

        assert!(dm.has_active_task_for_dest("models\\Author\\Repo\\File.gguf"));
        #[cfg(windows)]
        assert!(dm.has_active_task_for_dest("models/author/repo/file.gguf"));
        assert!(!dm.has_active_task_for_dest("models/Author/Repo/Other.gguf"));
    }

    #[test]
    fn dedupe_recovered_tasks_keeps_single_strongest_row_per_dest() {
        let mut unbatched_higher = dummy_task(
            "t-900",
            "models/a/b/shard-00001.gguf",
            None,
            DownloadStatus::Paused,
        );
        unbatched_higher.downloaded_bytes = 500;

        let mut batched_older = dummy_task(
            "t-100",
            "models\\a\\b\\shard-00001.gguf",
            Some("batch-1".into()),
            DownloadStatus::Paused,
        );
        batched_older.downloaded_bytes = 200;

        let mut batched_newer = dummy_task(
            "t-200",
            "models/a/b/shard-00001.gguf",
            Some("batch-1".into()),
            DownloadStatus::Paused,
        );
        batched_newer.downloaded_bytes = 400;

        let other = dummy_task(
            "t-300",
            "models/a/b/shard-00002.gguf",
            Some("batch-1".into()),
            DownloadStatus::Paused,
        );

        let (kept, dropped) =
            dedupe_recovered_tasks(vec![unbatched_higher, batched_older, batched_newer, other]);
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().any(|t| t.id == "t-200"));
        assert!(kept.iter().any(|t| t.id == "t-300"));
        assert_eq!(dropped.len(), 2);
        assert!(dropped.contains(&"t-900".to_string()));
        assert!(dropped.contains(&"t-100".to_string()));
    }

    #[test]
    fn insert_recovered_tasks_skips_dest_already_active_and_dedupes_input() {
        let mut dm = DownloadManager::new();
        dm.tasks.insert(
            "live-1".to_string(),
            dummy_task(
                "live-1",
                "models/org/repo/s1.gguf",
                Some("b1".into()),
                DownloadStatus::Downloading,
            ),
        );

        let dup_of_live = dummy_task(
            "stale-live-dup",
            "models\\org\\repo\\s1.gguf",
            Some("b1".into()),
            DownloadStatus::Paused,
        );
        let mut rec_a = dummy_task(
            "rec-100",
            "models/org/repo/s2.gguf",
            Some("b1".into()),
            DownloadStatus::Paused,
        );
        rec_a.downloaded_bytes = 100;
        let mut rec_b = dummy_task(
            "rec-200",
            "models\\org\\repo\\s2.gguf",
            Some("b1".into()),
            DownloadStatus::Paused,
        );
        rec_b.downloaded_bytes = 250;

        dm.insert_recovered_tasks(vec![dup_of_live, rec_a, rec_b]);

        let s1_tasks: Vec<&DownloadTask> = dm
            .tasks
            .values()
            .filter(|t| canonical_dest_key(&t.dest_path) == canonical_dest_key("models/org/repo/s1.gguf"))
            .collect();
        assert_eq!(s1_tasks.len(), 1);
        assert_eq!(s1_tasks[0].id, "live-1");

        let s2_tasks: Vec<&DownloadTask> = dm
            .tasks
            .values()
            .filter(|t| canonical_dest_key(&t.dest_path) == canonical_dest_key("models/org/repo/s2.gguf"))
            .collect();
        assert_eq!(s2_tasks.len(), 1);
        assert_eq!(s2_tasks[0].id, "rec-200");
    }

    #[test]
    fn requeue_orphaned_batch_parts_skips_active_task_of_any_batch_and_replaces_failed() {
        let dir = std::env::temp_dir().join(format!("boc-requeue-dedup-{}", generate_task_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let p1 = dir.join("m-00001-of-00002.gguf").to_string_lossy().to_string();
        let p2 = dir.join("m-00002-of-00002.gguf").to_string_lossy().to_string();
        let batch_id = format!("test-batch-{}", generate_task_id());

        let mut dm = DownloadManager::new();
        dm.quant_batches.insert(
            batch_id.clone(),
            QuantDownloadBatch {
                id: batch_id.clone(),
                hf_model_id: "org/repo".into(),
                quant_type: "IQ3_S".into(),
                hf_author: "org".into(),
                parts: vec![
                    QuantBatchPart {
                        dest_path: p1.clone(),
                        total_bytes: 1000,
                        lfs_oid: String::new(),
                        file_name: "m-00001-of-00002.gguf".into(),
                        download_url: "https://x/1".into(),
                    },
                    QuantBatchPart {
                        dest_path: p2.clone(),
                        total_bytes: 1000,
                        lfs_oid: String::new(),
                        file_name: "m-00002-of-00002.gguf".into(),
                        download_url: "https://x/2".into(),
                    },
                ],
            },
        );
        // p1 is already actively downloading with batch_id = None (e.g. restaged).
        dm.tasks.insert(
            "active-unbatched".into(),
            dummy_task("active-unbatched", &p1, None, DownloadStatus::Downloading),
        );
        // p2 previously failed in the same batch.
        dm.tasks.insert(
            "failed-p2".into(),
            dummy_task("failed-p2", &p2, Some(batch_id.clone()), DownloadStatus::Failed),
        );

        let created = dm.requeue_orphaned_batch_parts();
        assert_eq!(created, 1, "only p2 should be re-queued; p1 already has an active task");

        let p1_count = dm
            .tasks
            .values()
            .filter(|t| canonical_dest_key(&t.dest_path) == canonical_dest_key(&p1))
            .count();
        assert_eq!(p1_count, 1);

        let p2_tasks: Vec<&DownloadTask> = dm
            .tasks
            .values()
            .filter(|t| canonical_dest_key(&t.dest_path) == canonical_dest_key(&p2))
            .collect();
        assert_eq!(p2_tasks.len(), 1, "superseded failed task must be replaced, not duplicated");
        assert_eq!(p2_tasks[0].status, DownloadStatus::Paused);
        let new_p2_id = p2_tasks[0].id.clone();

        remove_task_from_manifest(&new_p2_id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_or_begin_quant_batch_reuses_existing_batch_for_same_parts() {
        let mut dm = DownloadManager::new();
        let existing_id = format!("test-existing-batch-{}", generate_task_id());
        dm.quant_batches.insert(
            existing_id.clone(),
            QuantDownloadBatch {
                id: existing_id.clone(),
                hf_model_id: "org/repo".into(),
                quant_type: "IQ3_S".into(),
                hf_author: "org".into(),
                parts: vec![
                    QuantBatchPart {
                        dest_path: "models/org/repo/a-00001-of-00002.gguf".into(),
                        total_bytes: 100,
                        lfs_oid: String::new(),
                        file_name: "a-00001-of-00002.gguf".into(),
                        download_url: "https://x/1".into(),
                    },
                    QuantBatchPart {
                        dest_path: "models/org/repo/a-00002-of-00002.gguf".into(),
                        total_bytes: 100,
                        lfs_oid: String::new(),
                        file_name: "a-00002-of-00002.gguf".into(),
                        download_url: "https://x/2".into(),
                    },
                ],
            },
        );
        let count_before = dm.quant_batches.len();

        let reused = dm.find_or_begin_quant_batch(
            "org/repo".into(),
            "org".into(),
            "IQ3_S".into(),
            vec![
                QuantBatchPart {
                    dest_path: "models\\org\\repo\\a-00002-of-00002.gguf".into(),
                    total_bytes: 100,
                    lfs_oid: String::new(),
                    file_name: "a-00002-of-00002.gguf".into(),
                    download_url: "https://x/2".into(),
                },
                QuantBatchPart {
                    dest_path: "models\\org\\repo\\a-00001-of-00002.gguf".into(),
                    total_bytes: 100,
                    lfs_oid: String::new(),
                    file_name: "a-00001-of-00002.gguf".into(),
                    download_url: "https://x/1".into(),
                },
            ],
        );

        assert_eq!(reused, existing_id);
        assert_eq!(dm.quant_batches.len(), count_before);
    }

    #[tokio::test]
    async fn start_download_and_resume_reject_duplicate_active_destination() {
        let manager = Arc::new(RwLock::new(DownloadManager::new()));
        {
            let mut dm = manager.write().await;
            dm.tasks.insert(
                "live-1".into(),
                dummy_task("live-1", "models/org/repo/m.gguf", None, DownloadStatus::Downloading),
            );
            dm.tasks.insert(
                "paused-dup".into(),
                dummy_task("paused-dup", "models\\org\\repo\\m.gguf", None, DownloadStatus::Paused),
            );
        }

        let start_res = {
            let mut dm = manager.write().await;
            dm.start_download(
                "org/repo".into(),
                "m.gguf".into(),
                "https://huggingface.co/x".into(),
                1000,
                "models\\org\\repo\\m.gguf".into(),
                "org".into(),
                "IQ3_S".into(),
                String::new(),
                None,
                Arc::clone(&manager),
            )
            .await
        };
        assert!(start_res.is_err(), "start_download must reject an already-active destination");

        let resume_res = {
            let mut dm = manager.write().await;
            dm.resume_download("paused-dup".into(), Arc::clone(&manager)).await
        };
        assert!(resume_res.is_err(), "resume_download must not run a second worker on the same file");
    }

    #[test]
    fn retry_backoff_doubles_and_caps_and_classifies_transient_http() {
        assert_eq!(retry_backoff_ms(1), 1_000);
        assert_eq!(retry_backoff_ms(2), 2_000);
        assert_eq!(retry_backoff_ms(3), 4_000);
        assert_eq!(retry_backoff_ms(4), 8_000);
        assert_eq!(retry_backoff_ms(5), 15_000);
        assert_eq!(retry_backoff_ms(6), 15_000);

        for code in [408, 429, 500, 502, 503, 504] {
            assert!(is_transient_http_status(code), "HTTP {code} should be transient");
        }
        for code in [200, 206, 400, 401, 403, 404] {
            assert!(!is_transient_http_status(code), "HTTP {code} should not be transient");
        }
    }

    #[tokio::test]
    async fn resume_failed_hf_model_resumes_from_partial_bytes_and_rejects_cancelled() {
        let dir = std::env::temp_dir().join(format!("boc-retry-hf-{}", generate_task_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let dest = dir.join("model-00001-of-00002.gguf").to_string_lossy().to_string();
        std::fs::write(partial_download_path(&dest), vec![0u8; 512]).expect("seed partial");

        let manager = Arc::new(RwLock::new(DownloadManager::new()));
        let task_id = format!("hf-net-err-{}", generate_task_id());
        let cancelled_id = format!("hf-cancelled-{}", generate_task_id());
        {
            let mut dm = manager.write().await;
            let mut failed_hf = dummy_task(&task_id, &dest, Some("batch-net".into()), DownloadStatus::Failed);
            failed_hf.total_bytes = 2048;
            failed_hf.downloaded_bytes = 256;
            failed_hf.retry_count = MAX_RETRIES;
            failed_hf.error = Some("Connection lost — check internet and click RETRY".into());
            dm.tasks.insert(task_id.clone(), failed_hf);

            let mut cancelled_hf = dummy_task(
                &cancelled_id,
                &dir.join("other.gguf").to_string_lossy(),
                None,
                DownloadStatus::Failed,
            );
            cancelled_hf.error = Some("Cancelled".into());
            dm.tasks.insert(cancelled_id.clone(), cancelled_hf);
        }

        let res = {
            let mut dm = manager.write().await;
            let r = dm.resume_download(task_id.clone(), Arc::clone(&manager)).await;
            if r.is_ok() {
                let t = dm.tasks.get(&task_id).expect("task present");
                assert_eq!(t.status, DownloadStatus::Queued);
                assert_eq!(t.downloaded_bytes, 512);
                assert_eq!(t.pause_offset, 512);
                assert_eq!(t.retry_count, 0);
                assert!(t.error.is_none());
            }
            // Drop immediately so the spawned worker exits without hitting the network.
            dm.tasks.remove(&task_id);
            remove_task_from_manifest(&task_id);
            r
        };
        assert!(res.is_ok(), "failed HF model shard must be resumable: {:?}", res);

        let cancelled_res = {
            let mut dm = manager.write().await;
            let r = dm.resume_download(cancelled_id.clone(), Arc::clone(&manager)).await;
            dm.tasks.remove(&cancelled_id);
            r
        };
        assert!(cancelled_res.is_err(), "explicitly cancelled HF download must not resume");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mark_failed_preserves_manifest_for_single_file_download_with_partial_bytes() {
        let dir = std::env::temp_dir().join(format!("boc-single-fail-{}", generate_task_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let dest = dir.join("single.gguf").to_string_lossy().to_string();
        std::fs::write(partial_download_path(&dest), vec![0u8; 1024]).expect("seed partial");

        let manager = Arc::new(RwLock::new(DownloadManager::new()));
        let task_id = format!("single-net-drop-{}", generate_task_id());
        {
            let mut dm = manager.write().await;
            let mut task = dummy_task(&task_id, &dest, None, DownloadStatus::Downloading);
            task.total_bytes = 4096;
            task.downloaded_bytes = 1024;
            dm.tasks.insert(task_id.clone(), task);
        }

        mark_failed(
            &manager,
            &task_id,
            "Connection lost — check internet and click RETRY".into(),
        )
        .await;

        {
            let dm = manager.read().await;
            let task = dm.tasks.get(&task_id).expect("task present");
            assert_eq!(task.status, DownloadStatus::Failed);
            assert!(task.error.is_some());
        }
        let manifest = load_manifest();
        assert!(
            manifest.contains_key(&task_id),
            "single-file download with partial bytes on disk must stay in manifest after network error"
        );

        remove_task_from_manifest(&task_id);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
