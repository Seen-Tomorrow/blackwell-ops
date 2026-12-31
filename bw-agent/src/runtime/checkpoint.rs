//! Zero-git, per-turn file checkpoint & 1-click undo manager.
//!
//! Snapshots the exact pre-turn bytes of every workspace file before the first
//! mutation in a turn (or marks it as newly created), records the latest diff,
//! and supports atomic per-turn or per-file rollback — working identically on
//! git repos and non-git Windows servicing directories.

use crate::tools::cache::FileReadCache;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_MAX_PERSISTED_SESSIONS: usize = 25;
pub const DEFAULT_MAX_BLOB_CACHE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointFileEntry {
    pub path: String,
    pub rel_path: String,
    pub existed_before: bool,
    pub reverted: bool,
    pub additions: usize,
    pub deletions: usize,
    pub diff: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCheckpointSummary {
    pub turn_id: String,
    pub ts_ms: i64,
    pub files: Vec<CheckpointFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertReport {
    pub turn_id: String,
    pub restored_files: Vec<String>,
    pub removed_new_files: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskManifest {
    session_id: String,
    updated_at_ms: i64,
    turns: Vec<DiskTurnBucket>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskTurnBucket {
    turn_id: String,
    ts_ms: i64,
    files: Vec<DiskFileSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskFileSnapshot {
    path: String,
    rel_path: String,
    existed_before: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_sha256: Option<String>,
    diff: String,
    additions: usize,
    deletions: usize,
    reverted: bool,
}

#[derive(Debug, Clone)]
struct DiskBackingConfig {
    store_root: PathBuf,
    session_id: String,
    max_sessions: usize,
    max_bytes: u64,
}

impl DiskBackingConfig {
    fn session_dir(&self) -> PathBuf {
        self.store_root.join(sanitize_session_id(&self.session_id))
    }

    fn blobs_dir(&self) -> PathBuf {
        self.session_dir().join("blobs")
    }

    fn manifest_path(&self) -> PathBuf {
        self.session_dir().join("manifest.json")
    }
}

struct StoredFileSnapshot {
    path: PathBuf,
    rel_path: String,
    existed_before: bool,
    before_sha256: Option<String>,
    /// In-memory pre-turn bytes. `None` either means newly created (`!existed_before`)
    /// or lazily backed on disk at `<session_dir>/blobs/<before_sha256>`.
    before_bytes: Option<Vec<u8>>,
    diff: String,
    additions: usize,
    deletions: usize,
    reverted: bool,
}

struct TurnBucket {
    turn_id: String,
    ts_ms: i64,
    files: BTreeMap<PathBuf, StoredFileSnapshot>,
}

#[derive(Default)]
pub struct CheckpointManager {
    workspace_root: Mutex<PathBuf>,
    turns: Mutex<Vec<TurnBucket>>,
    disk: Mutex<Option<DiskBackingConfig>>,
}

impl CheckpointManager {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: Mutex::new(workspace_root.into()),
            turns: Mutex::new(Vec::new()),
            disk: Mutex::new(None),
        }
    }

    /// Creates a checkpoint manager backed by content-addressed disk storage under
    /// `<store_root>/<session_id>/` (`manifest.json` + deduplicated `blobs/<sha256>`),
    /// loading any existing persisted state for that session immediately.
    pub fn with_disk_backing(
        workspace_root: impl Into<PathBuf>,
        store_root: impl Into<PathBuf>,
        session_id: impl Into<String>,
    ) -> Self {
        let mgr = Self::new(workspace_root);
        mgr.enable_disk_backing(store_root, session_id);
        mgr
    }

    /// Enables disk backing with default retention limits (25 sessions / 256 MiB)
    /// and loads any existing `manifest.json` from disk.
    pub fn enable_disk_backing(
        &self,
        store_root: impl Into<PathBuf>,
        session_id: impl Into<String>,
    ) {
        self.enable_disk_backing_with_limits(
            store_root,
            session_id,
            DEFAULT_MAX_PERSISTED_SESSIONS,
            DEFAULT_MAX_BLOB_CACHE_BYTES,
        );
    }

    /// Enables disk backing with custom retention limits and loads any existing state.
    pub fn enable_disk_backing_with_limits(
        &self,
        store_root: impl Into<PathBuf>,
        session_id: impl Into<String>,
        max_sessions: usize,
        max_bytes: u64,
    ) {
        let cfg = DiskBackingConfig {
            store_root: store_root.into(),
            session_id: session_id.into(),
            max_sessions: max_sessions.max(1),
            max_bytes,
        };
        let loaded = load_manifest_turns(&cfg);
        if let Some(turns) = loaded {
            *self.turns.lock() = turns;
        }
        *self.disk.lock() = Some(cfg);
    }

    /// Reloads persisted turn metadata from `<store_root>/<session_id>/manifest.json`.
    pub fn load_from_disk(&self) -> Result<usize, String> {
        let cfg = self
            .disk
            .lock()
            .clone()
            .ok_or_else(|| "Checkpoint disk backing is not configured".to_string())?;
        let turns = load_manifest_turns(&cfg).unwrap_or_default();
        let count = turns.len();
        *self.turns.lock() = turns;
        Ok(count)
    }

    /// Flushes newly captured blobs and `manifest.json` to disk and enforces retention.
    /// Returns `Ok(())` as a no-op when disk backing is not enabled.
    pub fn flush_to_disk(&self) -> Result<(), String> {
        let Some(cfg) = self.disk.lock().clone() else {
            return Ok(());
        };
        let (manifest, pending_blobs) = self.build_disk_snapshot(&cfg.session_id);
        let session_dir = cfg.session_dir();
        let blobs_dir = cfg.blobs_dir();
        std::fs::create_dir_all(&blobs_dir)
            .map_err(|e| format!("Failed to create checkpoint blobs dir: {e}"))?;

        for (hash, bytes) in pending_blobs {
            let blob_path = blobs_dir.join(&hash);
            if !blob_path.exists() {
                std::fs::write(&blob_path, &bytes)
                    .map_err(|e| format!("Failed to write checkpoint blob {hash}: {e}"))?;
            }
        }

        let json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("Failed to serialize checkpoint manifest: {e}"))?;
        let manifest_path = cfg.manifest_path();
        let tmp_path = session_dir.join("manifest.json.tmp");
        std::fs::write(&tmp_path, format!("{json}\n"))
            .map_err(|e| format!("Failed to write temp checkpoint manifest: {e}"))?;
        std::fs::rename(&tmp_path, &manifest_path)
            .map_err(|e| format!("Failed to commit checkpoint manifest: {e}"))?;

        prune_disk_store_except(
            &cfg.store_root,
            cfg.max_sessions,
            cfg.max_bytes,
            Some(&cfg.session_id),
        );
        Ok(())
    }

    fn build_disk_snapshot(&self, session_id: &str) -> (DiskManifest, Vec<(String, Vec<u8>)>) {
        let turns = self.turns.lock();
        let mut blobs = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let disk_turns = turns
            .iter()
            .map(|b| DiskTurnBucket {
                turn_id: b.turn_id.clone(),
                ts_ms: b.ts_ms,
                files: b
                    .files
                    .values()
                    .map(|s| {
                        if let (Some(ref hash), Some(ref bytes)) =
                            (&s.before_sha256, &s.before_bytes)
                        {
                            if seen.insert(hash.clone()) {
                                blobs.push((hash.clone(), bytes.clone()));
                            }
                        }
                        DiskFileSnapshot {
                            path: s.path.display().to_string(),
                            rel_path: s.rel_path.clone(),
                            existed_before: s.existed_before,
                            before_sha256: s.before_sha256.clone(),
                            diff: s.diff.clone(),
                            additions: s.additions,
                            deletions: s.deletions,
                            reverted: s.reverted,
                        }
                    })
                    .collect(),
            })
            .collect();

        let manifest = DiskManifest {
            session_id: session_id.to_string(),
            updated_at_ms: chrono::Utc::now().timestamp_millis(),
            turns: disk_turns,
        };
        (manifest, blobs)
    }

    pub fn set_workspace_root(&self, root: impl Into<PathBuf>) {
        *self.workspace_root.lock() = root.into();
    }

    /// Snapshots `path` ONCE per `(turn_id, path)` right before mutation.
    pub fn snapshot_before_write(&self, turn_id: &str, path: &Path) {
        let root = self.workspace_root.lock().clone();
        let rel = path
            .strip_prefix(&root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"));

        let mut turns = self.turns.lock();
        let bucket = match turns.iter_mut().find(|t| t.turn_id == turn_id) {
            Some(b) => b,
            None => {
                turns.push(TurnBucket {
                    turn_id: turn_id.to_string(),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                    files: BTreeMap::new(),
                });
                turns.last_mut().unwrap()
            }
        };

        if bucket.files.contains_key(path) {
            return;
        }
        let before_bytes = if path.is_file() {
            std::fs::read(path).ok()
        } else {
            None
        };
        let existed_before = before_bytes.is_some();
        let before_sha256 = before_bytes.as_deref().map(sha256_hex);
        bucket.files.insert(
            path.to_path_buf(),
            StoredFileSnapshot {
                path: path.to_path_buf(),
                rel_path: rel,
                existed_before,
                before_sha256,
                before_bytes,
                diff: String::new(),
                additions: 0,
                deletions: 0,
                reverted: false,
            },
        );
    }

    /// Updates the diff metadata for `(turn_id, path)` after a successful edit/write
    /// and flushes persisted checkpoints if disk backing is enabled.
    pub fn record_after_write(&self, turn_id: &str, path: &Path, diff: Option<&str>) {
        let updated = {
            let mut turns = self.turns.lock();
            let Some(bucket) = turns.iter_mut().find(|t| t.turn_id == turn_id) else {
                return;
            };
            let Some(snap) = bucket.files.get_mut(path) else {
                return;
            };
            snap.reverted = false;
            if let Some(d) = diff {
                let (adds, dels) = count_diff_lines(d);
                snap.diff = d.to_string();
                snap.additions = adds;
                snap.deletions = dels;
            } else if !snap.existed_before {
                if let Ok(text) = std::fs::read_to_string(path) {
                    let lines = text.lines().count();
                    snap.additions = lines;
                    snap.deletions = 0;
                    snap.diff = format!("+++ b/{} (new file, {lines} lines)", snap.rel_path);
                }
            }
            true
        };
        if updated {
            let _ = self.flush_to_disk();
        }
    }

    pub fn turn_summary(&self, turn_id: &str) -> Option<TurnCheckpointSummary> {
        let turns = self.turns.lock();
        turns.iter().find(|t| t.turn_id == turn_id).map(to_summary)
    }

    pub fn list_turns(&self) -> Vec<TurnCheckpointSummary> {
        let turns = self.turns.lock();
        turns.iter().rev().map(to_summary).collect()
    }

    /// Reverts every file modified in `turn_id` back to its pre-turn state.
    pub fn revert_turn(&self, turn_id: &str, cache: &FileReadCache) -> Result<RevertReport, String> {
        let disk_cfg = self.disk.lock().clone();
        let report = {
            let mut turns = self.turns.lock();
            let Some(bucket) = turns.iter_mut().find(|t| t.turn_id == turn_id) else {
                return Err(format!("No checkpoint found for turn '{turn_id}'"));
            };

            let mut report = RevertReport {
                turn_id: turn_id.to_string(),
                restored_files: Vec::new(),
                removed_new_files: Vec::new(),
                errors: Vec::new(),
            };

            for snap in bucket.files.values_mut() {
                if snap.reverted {
                    continue;
                }
                match resolve_before_bytes(snap, disk_cfg.as_ref()) {
                    Ok(Some(bytes)) => {
                        if let Some(parent) = snap.path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        match std::fs::write(&snap.path, &bytes) {
                            Ok(()) => {
                                cache.invalidate(&snap.path);
                                snap.reverted = true;
                                report.restored_files.push(snap.rel_path.clone());
                            }
                            Err(e) => report
                                .errors
                                .push(format!("Failed to restore {}: {e}", snap.rel_path)),
                        }
                    }
                    Ok(None) => {
                        if snap.path.exists() {
                            match std::fs::remove_file(&snap.path) {
                                Ok(()) => {
                                    cache.invalidate(&snap.path);
                                    snap.reverted = true;
                                    report.removed_new_files.push(snap.rel_path.clone());
                                }
                                Err(e) => report
                                    .errors
                                    .push(format!("Failed to remove {}: {e}", snap.rel_path)),
                            }
                        } else {
                            snap.reverted = true;
                        }
                    }
                    Err(e) => report
                        .errors
                        .push(format!("Failed to load checkpoint for {}: {e}", snap.rel_path)),
                }
            }
            report
        };
        let _ = self.flush_to_disk();
        Ok(report)
    }

    /// Reverts a single file within `turn_id`.
    pub fn revert_file(
        &self,
        turn_id: &str,
        raw_path: &str,
        cache: &FileReadCache,
    ) -> Result<String, String> {
        let disk_cfg = self.disk.lock().clone();
        let message = {
            let mut turns = self.turns.lock();
            let Some(bucket) = turns.iter_mut().find(|t| t.turn_id == turn_id) else {
                return Err(format!("No checkpoint found for turn '{turn_id}'"));
            };
            let norm_target = raw_path.replace('\\', "/").to_ascii_lowercase();
            let Some(snap) = bucket.files.values_mut().find(|s| {
                s.rel_path.to_ascii_lowercase() == norm_target
                    || s.path
                        .to_string_lossy()
                        .replace('\\', "/")
                        .to_ascii_lowercase()
                        == norm_target
            }) else {
                return Err(format!("File '{raw_path}' not found in checkpoint '{turn_id}'"));
            };

            match resolve_before_bytes(snap, disk_cfg.as_ref())? {
                Some(bytes) => {
                    if let Some(parent) = snap.path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    std::fs::write(&snap.path, &bytes)
                        .map_err(|e| format!("Failed to restore {}: {e}", snap.rel_path))?;
                    cache.invalidate(&snap.path);
                    snap.reverted = true;
                    format!("Restored {}", snap.rel_path)
                }
                None => {
                    if snap.path.exists() {
                        std::fs::remove_file(&snap.path)
                            .map_err(|e| format!("Failed to remove {}: {e}", snap.rel_path))?;
                    }
                    cache.invalidate(&snap.path);
                    snap.reverted = true;
                    format!("Removed newly created file {}", snap.rel_path)
                }
            }
        };
        let _ = self.flush_to_disk();
        Ok(message)
    }
}

/// Prunes persisted checkpoint session directories under `store_root` oldest-first
/// until both `session_count <= max_sessions` and `total_blob_bytes <= max_bytes`.
pub fn prune_disk_store(store_root: &Path, max_sessions: usize, max_bytes: u64) {
    prune_disk_store_except(store_root, max_sessions, max_bytes, None);
}

fn prune_disk_store_except(
    store_root: &Path,
    max_sessions: usize,
    max_bytes: u64,
    keep_session_id: Option<&str>,
) {
    let Ok(rd) = std::fs::read_dir(store_root) else {
        return;
    };
    let keep_dir = keep_session_id.map(sanitize_session_id);

    struct SessionEntry {
        dir: PathBuf,
        name: String,
        sort_ts_ms: i64,
        mtime_ms: i64,
        blob_bytes: u64,
    }

    let mut entries = Vec::new();
    for item in rd.flatten() {
        let dir = item.path();
        if !dir.is_dir() {
            continue;
        }
        let name = item.file_name().to_string_lossy().to_string();
        let manifest_path = dir.join("manifest.json");
        let manifest_ts = std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|s| serde_json::from_str::<DiskManifest>(&s).ok())
            .map(|m| m.updated_at_ms);
        let mtime_ms = std::fs::metadata(&manifest_path)
            .or_else(|_| std::fs::metadata(&dir))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let sort_ts_ms = manifest_ts.unwrap_or(mtime_ms);
        let blob_bytes = dir_size_bytes(&dir.join("blobs"));
        entries.push(SessionEntry {
            dir,
            name,
            sort_ts_ms,
            mtime_ms,
            blob_bytes,
        });
    }

    entries.sort_by(|a, b| {
        (a.sort_ts_ms, a.mtime_ms, &a.name).cmp(&(b.sort_ts_ms, b.mtime_ms, &b.name))
    });

    let mut remaining_sessions = entries.len();
    let mut remaining_bytes: u64 = entries.iter().map(|e| e.blob_bytes).sum();

    for entry in entries {
        if remaining_sessions <= max_sessions && remaining_bytes <= max_bytes {
            break;
        }
        if keep_dir.as_deref() == Some(entry.name.as_str()) {
            continue;
        }
        if std::fs::remove_dir_all(&entry.dir).is_ok() {
            remaining_sessions = remaining_sessions.saturating_sub(1);
            remaining_bytes = remaining_bytes.saturating_sub(entry.blob_bytes);
        }
    }
}

fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn resolve_before_bytes(
    snap: &StoredFileSnapshot,
    disk_cfg: Option<&DiskBackingConfig>,
) -> Result<Option<Vec<u8>>, String> {
    if !snap.existed_before {
        return Ok(None);
    }
    if let Some(ref bytes) = snap.before_bytes {
        return Ok(Some(bytes.clone()));
    }
    if let (Some(cfg), Some(ref hash)) = (disk_cfg, &snap.before_sha256) {
        let blob_path = cfg.blobs_dir().join(hash);
        let bytes = std::fs::read(&blob_path)
            .map_err(|e| format!("Missing persisted blob '{hash}': {e}"))?;
        return Ok(Some(bytes));
    }
    Err("Checkpoint pre-turn snapshot bytes are unavailable".to_string())
}

fn load_manifest_turns(cfg: &DiskBackingConfig) -> Option<Vec<TurnBucket>> {
    let raw = std::fs::read_to_string(cfg.manifest_path()).ok()?;
    let manifest: DiskManifest = serde_json::from_str(&raw).ok()?;
    let mut turns = Vec::with_capacity(manifest.turns.len());
    for t in manifest.turns {
        let mut files = BTreeMap::new();
        for f in t.files {
            let pb = PathBuf::from(&f.path);
            files.insert(
                pb.clone(),
                StoredFileSnapshot {
                    path: pb,
                    rel_path: f.rel_path,
                    existed_before: f.existed_before,
                    before_sha256: f.before_sha256,
                    before_bytes: None,
                    diff: f.diff,
                    additions: f.additions,
                    deletions: f.deletions,
                    reverted: f.reverted,
                },
            );
        }
        turns.push(TurnBucket {
            turn_id: t.turn_id,
            ts_ms: t.ts_ms,
            files,
        });
    }
    Some(turns)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn sanitize_session_id(session_id: &str) -> String {
    let clean: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        "session".to_string()
    } else {
        clean
    }
}

fn to_summary(bucket: &TurnBucket) -> TurnCheckpointSummary {
    TurnCheckpointSummary {
        turn_id: bucket.turn_id.clone(),
        ts_ms: bucket.ts_ms,
        files: bucket
            .files
            .values()
            .map(|s| CheckpointFileEntry {
                path: s.path.display().to_string(),
                rel_path: s.rel_path.clone(),
                existed_before: s.existed_before,
                reverted: s.reverted,
                additions: s.additions,
                deletions: s.deletions,
                diff: s.diff.clone(),
            })
            .collect(),
    }
}

fn count_diff_lines(diff: &str) -> (usize, usize) {
    let mut adds = 0usize;
    let mut dels = 0usize;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            adds += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            dels += 1;
        }
    }
    (adds, dels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bw-agent-ckpt-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn checkpoint_snapshots_once_and_reverts_edits_and_new_files() {
        let dir = unique_tmp_dir("mem");

        let existing = dir.join("a.txt");
        let created = dir.join("b.txt");
        std::fs::write(&existing, "original\n").unwrap();

        let ckpt = CheckpointManager::new(&dir);
        let cache = FileReadCache::new();

        ckpt.snapshot_before_write("t1", &existing);
        std::fs::write(&existing, "changed-1\n").unwrap();
        // Second snapshot in same turn must preserve "original\n", not "changed-1\n"!
        ckpt.snapshot_before_write("t1", &existing);
        std::fs::write(&existing, "changed-2\n").unwrap();
        ckpt.record_after_write("t1", &existing, Some("--- a/a.txt\n+++ b/a.txt\n-original\n+changed-2\n"));

        ckpt.snapshot_before_write("t1", &created);
        std::fs::write(&created, "brand new\n").unwrap();
        ckpt.record_after_write("t1", &created, None);

        let list = ckpt.list_turns();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].files.len(), 2);

        let report = ckpt.revert_turn("t1", &cache).unwrap();
        assert_eq!(report.restored_files, vec!["a.txt"]);
        assert_eq!(report.removed_new_files, vec!["b.txt"]);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "original\n");
        assert!(!created.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_backed_checkpoint_persists_reloads_and_reverts_via_blobs() {
        let root = unique_tmp_dir("disk-reload");
        let ws = root.join("ws");
        let store = root.join("store");
        std::fs::create_dir_all(&ws).unwrap();

        let existing = ws.join("config.toml");
        let created = ws.join("new.txt");
        std::fs::write(&existing, "port = 8080\n").unwrap();

        {
            let ckpt = CheckpointManager::with_disk_backing(&ws, &store, "sess-alpha");
            ckpt.snapshot_before_write("t1", &existing);
            std::fs::write(&existing, "port = 9999\n").unwrap();
            ckpt.record_after_write(
                "t1",
                &existing,
                Some("--- a/config.toml\n+++ b/config.toml\n-port = 8080\n+port = 9999\n"),
            );

            ckpt.snapshot_before_write("t1", &created);
            std::fs::write(&created, "temp file\n").unwrap();
            ckpt.record_after_write("t1", &created, None);
        }

        let manifest_path = store.join("sess-alpha").join("manifest.json");
        assert!(manifest_path.is_file());
        let expected_hash = sha256_hex(b"port = 8080\n");
        assert!(store.join("sess-alpha").join("blobs").join(&expected_hash).is_file());

        // Reload a fresh CheckpointManager instance and revert using persisted blobs.
        let reloaded = CheckpointManager::with_disk_backing(&ws, &store, "sess-alpha");
        let turns = reloaded.list_turns();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].turn_id, "t1");
        assert_eq!(turns[0].files.len(), 2);
        let cfg_entry = turns[0]
            .files
            .iter()
            .find(|f| f.rel_path == "config.toml")
            .unwrap();
        assert!(cfg_entry.existed_before);
        assert!(!cfg_entry.reverted);

        let cache = FileReadCache::new();
        let report = reloaded.revert_turn("t1", &cache).unwrap();
        assert!(report.errors.is_empty());
        assert_eq!(report.restored_files, vec!["config.toml"]);
        assert_eq!(report.removed_new_files, vec!["new.txt"]);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "port = 8080\n");
        assert!(!created.exists());

        // Persisted reverted flag survives a third reload.
        let third = CheckpointManager::with_disk_backing(&ws, &store, "sess-alpha");
        let summary = third.turn_summary("t1").unwrap();
        assert!(summary.files.iter().all(|f| f.reverted));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disk_backed_blobs_are_deduplicated_across_turns() {
        let root = unique_tmp_dir("disk-dedup");
        let ws = root.join("ws");
        let store = root.join("store");
        std::fs::create_dir_all(&ws).unwrap();

        let file_a = ws.join("a.txt");
        let file_b = ws.join("b.txt");
        let shared = b"identical-pre-turn-bytes\n";
        std::fs::write(&file_a, shared).unwrap();
        std::fs::write(&file_b, shared).unwrap();

        let ckpt = CheckpointManager::with_disk_backing(&ws, &store, "sess-dedup");
        ckpt.snapshot_before_write("t1", &file_a);
        std::fs::write(&file_a, "modified-a\n").unwrap();
        ckpt.record_after_write("t1", &file_a, None);

        ckpt.snapshot_before_write("t2", &file_b);
        std::fs::write(&file_b, "modified-b\n").unwrap();
        ckpt.record_after_write("t2", &file_b, None);

        // Even modifying file_a back to shared bytes in t3 must reuse the same blob.
        std::fs::write(&file_a, shared).unwrap();
        ckpt.snapshot_before_write("t3", &file_a);
        std::fs::write(&file_a, "modified-a-again\n").unwrap();
        ckpt.record_after_write("t3", &file_a, None);

        let blobs: Vec<_> = std::fs::read_dir(store.join("sess-dedup").join("blobs"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(blobs.len(), 1, "expected 1 deduplicated blob across 3 turns");

        let cache = FileReadCache::new();
        let reloaded = CheckpointManager::with_disk_backing(&ws, &store, "sess-dedup");
        let msg = reloaded.revert_file("t2", "b.txt", &cache).unwrap();
        assert!(msg.contains("b.txt"));
        assert_eq!(std::fs::read(&file_b).unwrap(), shared);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disk_store_prunes_oldest_sessions_by_count_and_byte_budget() {
        let root = unique_tmp_dir("disk-prune");
        let store = root.join("store");
        std::fs::create_dir_all(&store).unwrap();

        let write_fake_session = |id: &str, updated_at_ms: i64, blob_size: usize| {
            let dir = store.join(id);
            let blobs = dir.join("blobs");
            std::fs::create_dir_all(&blobs).unwrap();
            std::fs::write(blobs.join("deadbeef"), vec![b'x'; blob_size]).unwrap();
            let manifest = DiskManifest {
                session_id: id.to_string(),
                updated_at_ms,
                turns: Vec::new(),
            };
            std::fs::write(
                dir.join("manifest.json"),
                serde_json::to_string(&manifest).unwrap(),
            )
            .unwrap();
        };

        write_fake_session("s1", 1000, 100);
        write_fake_session("s2", 2000, 100);
        write_fake_session("s3", 3000, 100);
        write_fake_session("s4", 4000, 100);

        // Cap by session count = 2 -> s1 and s2 pruned.
        prune_disk_store(&store, 2, 10_000);
        assert!(!store.join("s1").exists());
        assert!(!store.join("s2").exists());
        assert!(store.join("s3").exists());
        assert!(store.join("s4").exists());

        // Cap by byte budget = 120 -> s3 pruned, s4 kept.
        prune_disk_store(&store, 10, 120);
        assert!(!store.join("s3").exists());
        assert!(store.join("s4").exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
