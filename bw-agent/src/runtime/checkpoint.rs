//! Zero-git, per-turn file checkpoint & 1-click undo manager.
//!
//! Snapshots the exact pre-turn bytes of every workspace file before the first
//! mutation in a turn (or marks it as newly created), records the latest diff,
//! and supports atomic per-turn or per-file rollback — working identically on
//! git repos and non-git Windows servicing directories.

use crate::tools::cache::FileReadCache;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

struct StoredFileSnapshot {
    path: PathBuf,
    rel_path: String,
    /// `None` means the file did not exist prior to this turn (created during turn).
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
}

impl CheckpointManager {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: Mutex::new(workspace_root.into()),
            turns: Mutex::new(Vec::new()),
        }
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
        bucket.files.insert(
            path.to_path_buf(),
            StoredFileSnapshot {
                path: path.to_path_buf(),
                rel_path: rel,
                before_bytes,
                diff: String::new(),
                additions: 0,
                deletions: 0,
                reverted: false,
            },
        );
    }

    /// Updates the diff metadata for `(turn_id, path)` after a successful edit/write.
    pub fn record_after_write(&self, turn_id: &str, path: &Path, diff: Option<&str>) {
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
        } else if snap.before_bytes.is_none() {
            if let Ok(text) = std::fs::read_to_string(path) {
                let lines = text.lines().count();
                snap.additions = lines;
                snap.deletions = 0;
                snap.diff = format!("+++ b/{} (new file, {lines} lines)", snap.rel_path);
            }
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
            match &snap.before_bytes {
                Some(bytes) => {
                    if let Some(parent) = snap.path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match std::fs::write(&snap.path, bytes) {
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
                None => {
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
            }
        }
        Ok(report)
    }

    /// Reverts a single file within `turn_id`.
    pub fn revert_file(
        &self,
        turn_id: &str,
        raw_path: &str,
        cache: &FileReadCache,
    ) -> Result<String, String> {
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

        match &snap.before_bytes {
            Some(bytes) => {
                std::fs::write(&snap.path, bytes)
                    .map_err(|e| format!("Failed to restore {}: {e}", snap.rel_path))?;
                cache.invalidate(&snap.path);
                snap.reverted = true;
                Ok(format!("Restored {}", snap.rel_path))
            }
            None => {
                if snap.path.exists() {
                    std::fs::remove_file(&snap.path)
                        .map_err(|e| format!("Failed to remove {}: {e}", snap.rel_path))?;
                }
                cache.invalidate(&snap.path);
                snap.reverted = true;
                Ok(format!("Removed newly created file {}", snap.rel_path))
            }
        }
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
                existed_before: s.before_bytes.is_some(),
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

    #[test]
    fn checkpoint_snapshots_once_and_reverts_edits_and_new_files() {
        let dir = std::env::temp_dir().join(format!("bw-agent-ckpt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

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
}
