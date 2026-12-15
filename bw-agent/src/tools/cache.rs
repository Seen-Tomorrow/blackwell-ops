//! Mtime-verified shared RAM file read cache + per-session stale-read tracker.
//!
//! Shared across root and all subagents via `Arc<FileReadCache>`. Any file write
//! or edit immediately invalidates/refreshes the cache entry and updates the
//! tracker so subsequent reads see fresh content in 0 ms without disk I/O.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

const FILE_CACHE_MAX_ENTRIES: usize = 512;
const FILE_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILE_READ_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified: SystemTime,
}

#[derive(Clone)]
struct CachedTextFile {
    stamp: FileStamp,
    text: Arc<String>,
    encoding_note: Option<&'static str>,
    last_used: Instant,
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<PathBuf, CachedTextFile>,
    total_bytes: usize,
}

#[derive(Default)]
pub struct FileReadCache {
    inner: Mutex<CacheInner>,
}

impl FileReadCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read_text(
        &self,
        path: &Path,
    ) -> Result<(Arc<String>, FileStamp, Option<&'static str>), String> {
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("Cannot stat {}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("Not a regular file: {}", path.display()));
        }
        let len = meta.len();
        if len > MAX_FILE_READ_BYTES {
            return Err(format!(
                "File too large ({len} B > {MAX_FILE_READ_BYTES} B limit): {}",
                path.display()
            ));
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let stamp = FileStamp { len, modified };

        {
            let mut cache = self.inner.lock();
            if let Some(entry) = cache.entries.get_mut(path) {
                if entry.stamp == stamp {
                    entry.last_used = Instant::now();
                    return Ok((entry.text.clone(), stamp, entry.encoding_note));
                }
            }
        }

        let raw = std::fs::read(path)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let (decoded, encoding_note) = decode_text_bytes(&raw)?;
        let text = Arc::new(decoded);

        self.insert_entry(path.to_path_buf(), stamp, text.clone(), encoding_note);
        Ok((text, stamp, encoding_note))
    }

    pub fn invalidate(&self, path: &Path) {
        let mut cache = self.inner.lock();
        if let Some(old) = cache.entries.remove(path) {
            cache.total_bytes = cache.total_bytes.saturating_sub(old.text.len());
        }
    }

    fn insert_entry(
        &self,
        path: PathBuf,
        stamp: FileStamp,
        text: Arc<String>,
        encoding_note: Option<&'static str>,
    ) {
        let size = text.len();
        if size > FILE_CACHE_MAX_BYTES / 4 {
            return;
        }
        let mut cache = self.inner.lock();
        if let Some(old) = cache.entries.remove(&path) {
            cache.total_bytes = cache.total_bytes.saturating_sub(old.text.len());
        }
        while (cache.entries.len() >= FILE_CACHE_MAX_ENTRIES
            || cache.total_bytes + size > FILE_CACHE_MAX_BYTES)
            && !cache.entries.is_empty()
        {
            if let Some(oldest) = cache
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            {
                if let Some(removed) = cache.entries.remove(&oldest) {
                    cache.total_bytes = cache.total_bytes.saturating_sub(removed.text.len());
                }
            } else {
                break;
            }
        }
        cache.total_bytes += size;
        cache.entries.insert(
            path,
            CachedTextFile {
                stamp,
                text,
                encoding_note,
                last_used: Instant::now(),
            },
        );
    }
}

/// Tracks the last `FileStamp` observed by an agent session when reading files,
/// enabling stale-read conflict detection before applying `edit_file`.
#[derive(Default)]
pub struct ReadTracker {
    seen: Mutex<HashMap<PathBuf, FileStamp>>,
}

impl ReadTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, path: PathBuf, stamp: FileStamp) {
        self.seen.lock().insert(path, stamp);
    }

    pub fn get(&self, path: &Path) -> Option<FileStamp> {
        self.seen.lock().get(path).copied()
    }
}

/// Decodes UTF-8 (with optional BOM), UTF-16LE/BE (with BOM), or lossy UTF-8,
/// rejecting obvious binary files containing NUL bytes.
pub fn decode_text_bytes(raw: &[u8]) -> Result<(String, Option<&'static str>), String> {
    if raw.starts_with(&[0xFF, 0xFE]) {
        let mut units = Vec::with_capacity(raw.len() / 2);
        for chunk in raw[2..].chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        return Ok((String::from_utf16_lossy(&units), Some("UTF-16LE")));
    }
    if raw.starts_with(&[0xFE, 0xFF]) {
        let mut units = Vec::with_capacity(raw.len() / 2);
        for chunk in raw[2..].chunks_exact(2) {
            units.push(u16::from_be_bytes([chunk[0], chunk[1]]));
        }
        return Ok((String::from_utf16_lossy(&units), Some("UTF-16BE")));
    }
    let slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let probe = &slice[..slice.len().min(8192)];
    if probe.contains(&0) {
        return Err(
            "Binary file detected (contains NUL bytes) — use win_diag_batch op='pe_inspect' for .exe/.dll binaries."
                .to_string(),
        );
    }
    match std::str::from_utf8(slice) {
        Ok(s) => Ok((s.to_string(), None)),
        Err(_) => Ok((String::from_utf8_lossy(slice).into_owned(), Some("UTF-8 lossy"))),
    }
}
