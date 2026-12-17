//! Model metadata cache — persists scanned GGUF headers and HF API data to {exe_parent}/config(-dev)/cache/model_cache.json.
//! GGUF entries have no TTL — invalidated only when file mtime changes.
//! HF entries are persistent — set once at download time, never expire.

use crate::gguf_shape::GgufShape;
use crate::types::{HfMetadata, ModelMetadata};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const CACHE_FILE: &str = "model_cache.json";

/// In-memory mirror of `model_cache.json`, populated lazily once from disk and updated
/// atomically under `CACHE_WRITE_LOCK` on every write/clear. Avoids re-reading and
/// re-parsing the full ~342 KB JSON file on every metadata/HF lookup.
static MEM_CACHE: LazyLock<parking_lot::RwLock<Option<HashMap<String, CachedEntry>>>> =
    LazyLock::new(|| parking_lot::RwLock::new(None));

fn ensure_mem_cache() {
    if MEM_CACHE.read().is_some() {
        return;
    }
    let loaded = load_cache_from(&cache_path());
    let mut guard = MEM_CACHE.write();
    if guard.is_none() {
        *guard = Some(loaded);
    }
}

/// Unified cache entry — HF metadata (persistent) + GGUF scan metadata (no TTL, mtime-only invalidation).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedEntry {
    /// Persistent HF API metadata — set once at download time, never expires.
    #[serde(default, rename = "hfMeta")]
    pub hf_meta: Option<HfMetadata>,
    /// GGUF binary scan results — no TTL, invalidated only when file mtime changes.
    #[serde(default, rename = "ggufMeta")]
    pub gguf_meta: Option<ModelMetadata>,
    /// Header tensor-table facts, read without an engine spawn. A **sibling** of
    /// `gguf_meta`, not a field inside it: mtime is the only invalidation signal, so
    /// anything nested under a value written by an older scan would stay stale forever.
    #[serde(default, rename = "ggufShape")]
    pub gguf_shape: Option<GgufShape>,
    /// File modification time in milliseconds (from std::fs::metadata)
    #[serde(rename = "file_mtime_ms")]
    pub file_mtime_ms: u64,
}

/// Load the entire cache (served from the in-memory mirror after the first disk read).
pub fn load_cache() -> HashMap<String, CachedEntry> {
    ensure_mem_cache();
    MEM_CACHE
        .read()
        .as_ref()
        .cloned()
        .unwrap_or_default()
}

/// Load from an explicit file — the test seam. See [`cache_path_in`].
fn load_cache_from(path: &Path) -> HashMap<String, CachedEntry> {
    if !path.exists() {
        return HashMap::new();
    }

    if let Ok(content) = std::fs::read_to_string(path) {
        if let Ok(cache) = serde_json::from_str::<HashMap<String, CachedEntry>>(&content) {
            return cache;
        }
    }

    HashMap::new()
}

/// Save the entire cache to disk.
pub fn save_cache(cache: &HashMap<String, CachedEntry>) -> Result<(), String> {
    save_cache_to(cache, &cache_path())
}

/// Save to an explicit file — the test seam. See [`cache_path_in`].
fn save_cache_to(cache: &HashMap<String, CachedEntry>, path: &Path) -> Result<(), String> {
    crate::fs_util::write_json_atomic(path, cache)
}

fn storage_key_for(model_path: &str) -> String {
    let key = crate::config::model_file_cache_key(model_path);
    if key.is_empty() {
        model_path.to_string()
    } else {
        key
    }
}

fn keys_for_same_file(cache: &HashMap<String, CachedEntry>, model_path: &str) -> Vec<String> {
    let target = storage_key_for(model_path);
    cache
        .keys()
        .filter(|k| storage_key_for(k) == target)
        .cloned()
        .collect()
}

/// Resolve a model path to its canonical cache key.
fn resolve_cache_key(cache: &HashMap<String, CachedEntry>, model_path: &str) -> Option<String> {
    let target = storage_key_for(model_path);
    if target.is_empty() {
        return None;
    }
    if cache.contains_key(&target) {
        return Some(target);
    }
    cache.keys().find(|k| storage_key_for(k) == target).cloned()
}

fn current_mtime_ms(model_path: &str) -> Option<u64> {
    std::fs::metadata(model_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

/// Shared validity gate: has GGUF scan data, a real file size, and an unchanged mtime.
fn entry_is_fresh<'a>(
    entry: &'a CachedEntry,
    model_path: &str,
    require_shape: bool,
) -> Option<&'a CachedEntry> {
    let gguf_meta = entry.gguf_meta.as_ref()?;

    if gguf_meta.file_size_bytes == 0 {
        log::warn!("[Cache] INVALID — file_size_bytes is 0 for {}, forcing re-scan", model_path);
        return None;
    }

    if require_shape && entry.gguf_shape.is_none() {
        return None;
    }

    if let Some(mtime) = current_mtime_ms(model_path) {
        if mtime != entry.file_mtime_ms {
            log::debug!("[Cache] MISS — file changed (mtime {} vs cached {})", mtime, entry.file_mtime_ms);
            return None;
        }
    }

    Some(entry)
}

/// Read the header tensor table for a model file. Header-only — no engine spawn.
/// Sharded sets are merged so a nextn tensor living in a later split is still seen.
fn read_shape_for_model(model_path: &str) -> Option<GgufShape> {
    let shards = crate::model_catalog::shard_sibling_paths(model_path);
    if shards.len() > 1 {
        return crate::gguf_shape::read_shape_sharded(&shards)
            .map(|mut shape| {
                shape.shard_count = shards.len() as u32;
                shape
            })
            .ok();
    }
    crate::gguf_shape::read_shape_for_path(model_path).ok()
}

/// Get cached GGUF metadata **and** the cached `GgufShape` for a model path.
///
/// Self-healing, no migration: an entry that has `gguf_meta` but no `gguf_shape`
/// (written before the shape field existed) gets its header read here — cheap, no
/// engine spawn — and the shape is written back. That is the whole mechanism.
pub fn get_cached_with_shape(model_path: &str) -> (Option<ModelMetadata>, Option<GgufShape>) {
    ensure_mem_cache();
    log::debug!("[Cache] Lookup key: {}", model_path);

    let (meta, mut shape) = {
        let guard = MEM_CACHE.read();
        let Some(cache) = guard.as_ref() else {
            return (None, None);
        };
        let Some(entry_key) = resolve_cache_key(cache, model_path) else {
            log::debug!("[Cache] MISS for {}", model_path);
            return (None, None);
        };
        let Some(entry) = entry_is_fresh(&cache[&entry_key], model_path, false) else {
            log::debug!("[Cache] MISS for {}", model_path);
            return (None, None);
        };
        (entry.gguf_meta.clone(), entry.gguf_shape.clone())
    };

    if shape.is_none() {
        shape = read_shape_for_model(model_path);
        if let Some(ref shape) = shape {
            // Persist just this shape — a whole-snapshot save here would drop
            // entries a concurrent metadata scan has written since we loaded.
            if let Err(e) = apply_shapes(&[(model_path.to_string(), shape.clone())]) {
                log::warn!("[Cache] Failed to persist shape for {}: {}", model_path, e);
            }
        }
    }

    log::debug!("[Cache] HIT for {}", model_path);
    (meta, shape)
}

/// Serializes every read-modify-write of the cache file.
///
/// These writers all mutate the cache under this lock and persist atomically to disk,
/// keeping the in-memory mirror and on-disk file in lockstep.
static CACHE_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_cache_write<F>(f: F) -> Result<(), String>
where
    F: FnOnce(&mut HashMap<String, CachedEntry>),
{
    let _guard = CACHE_WRITE_LOCK.lock().map_err(|e| e.to_string())?;
    ensure_mem_cache();
    let mut cache = MEM_CACHE
        .read()
        .as_ref()
        .cloned()
        .unwrap_or_default();
    f(&mut cache);
    save_cache(&cache)?;
    *MEM_CACHE.write() = Some(cache);
    Ok(())
}

/// Persist header shapes healed during a catalog merge.
///
/// Re-reads the cache under the write lock and only adds the shapes — it must
/// never write back the merge's snapshot, which is older than any metadata a
/// concurrent scan has already stored.
pub fn apply_shapes(shapes: &[(String, GgufShape)]) -> Result<(), String> {
    if shapes.is_empty() {
        return Ok(());
    }
    with_cache_write(|cache| {
        for (path, shape) in shapes {
            if let Some(key) = resolve_cache_key(cache, path) {
                cache
                    .entry(key)
                    .and_modify(|e| e.gguf_shape = Some(shape.clone()));
            }
        }
    })
}

/// Insert one entry into an already-loaded cache. Callers must hold `CACHE_WRITE_LOCK`.
fn insert_cached(cache: &mut HashMap<String, CachedEntry>, model_path: &str, metadata: ModelMetadata) {
    let storage_key = storage_key_for(model_path);
    let file_mtime_ms = current_mtime_ms(model_path).unwrap_or(0);

    log::debug!(
        "[Cache] SAVE key: {} (mtime {}, arch: {})",
        storage_key,
        file_mtime_ms,
        metadata.architecture
    );

    // Preserve existing hf_meta from any alias key.
    let existing_hf = keys_for_same_file(cache, model_path)
        .iter()
        .find_map(|k| cache.get(k).and_then(|e| e.hf_meta.clone()));
    // A fresh engine scan says nothing about the tensor table — keep any shape we have.
    let existing_shape = keys_for_same_file(cache, model_path)
        .iter()
        .find_map(|k| cache.get(k).and_then(|e| e.gguf_shape.clone()));

    for alias in keys_for_same_file(cache, model_path) {
        if alias != storage_key {
            cache.remove(&alias);
        }
    }

    cache.insert(
        storage_key,
        CachedEntry {
            hf_meta: existing_hf,
            gguf_meta: Some(metadata),
            gguf_shape: existing_shape,
            file_mtime_ms,
        },
    );
}

/// Insert or update GGUF scan metadata for a model path.
/// Preserves existing hf_meta if the entry already exists.
pub fn set_cached(model_path: &str, metadata: ModelMetadata) -> Result<(), String> {
    with_cache_write(|cache| insert_cached(cache, model_path, metadata))
}

/// Cache many scans with ONE load and ONE save.
///
/// A library scan used to rewrite the whole cache file per model. Once the header reader
/// made scanning cheap, that bookkeeping cost more than the scanning itself.
pub fn set_cached_batch(entries: Vec<(String, ModelMetadata)>) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    with_cache_write(|cache| {
        for (path, metadata) in entries {
            insert_cached(cache, &path, metadata);
        }
    })
}

/// Scan results waiting to be written. The library job scans one model per Tauri call,
/// so without this each of the 76 scans paid a full 342 KB cache parse + rewrite
/// (~10 ms each, serialised on the cache lock).
static PENDING_SCANS: std::sync::Mutex<Vec<(String, ModelMetadata)>> = std::sync::Mutex::new(Vec::new());

/// Queue a scan result for a batched write. Flushes automatically at 32 entries.
pub fn set_cached_buffered(model_path: &str, metadata: ModelMetadata) -> Result<(), String> {
    let mut pending = PENDING_SCANS.lock().map_err(|e| e.to_string())?;
    pending.push((model_path.to_string(), metadata));
    if pending.len() < 32 {
        return Ok(());
    }
    let batch = std::mem::take(&mut *pending);
    drop(pending);
    set_cached_batch(batch)
}

/// Write whatever is queued. Called at the end of a library scan.
pub fn flush_cached() -> Result<(), String> {
    let batch = {
        let mut pending = PENDING_SCANS.lock().map_err(|e| e.to_string())?;
        std::mem::take(&mut *pending)
    };
    set_cached_batch(batch)
}
fn insert_hf_metadata(
    cache: &mut HashMap<String, CachedEntry>,
    model_path: &str,
    hf_meta: HfMetadata,
) {
    let storage_key = storage_key_for(model_path);
    log::debug!(
        "[Cache] SET HF meta for {} (model_id: {})",
        storage_key,
        hf_meta.hf_model_id
    );
    let aliases = keys_for_same_file(cache, model_path);
    let existing_gguf = aliases
        .iter()
        .find_map(|k| cache.get(k).and_then(|e| e.gguf_meta.clone()));
    let existing_shape = aliases
        .iter()
        .find_map(|k| cache.get(k).and_then(|e| e.gguf_shape.clone()));
    let existing_mtime = aliases
        .iter()
        .find_map(|k| cache.get(k).map(|e| e.file_mtime_ms))
        .unwrap_or(0);

    for alias in aliases {
        if alias != storage_key {
            cache.remove(&alias);
        }
    }

    cache.insert(
        storage_key,
        CachedEntry {
            hf_meta: Some(hf_meta),
            gguf_meta: existing_gguf,
            gguf_shape: existing_shape,
            file_mtime_ms: existing_mtime,
        },
    );
}

/// Set HF metadata for a model path. Preserves existing gguf_meta / gguf_shape if present.
pub fn set_hf_metadata(model_path: &str, hf_meta: HfMetadata) -> Result<(), String> {
    with_cache_write(|cache| insert_hf_metadata(cache, model_path, hf_meta))
}

/// Persist many HF pairings with ONE atomic write instead of O(N) cache rewrites.
pub fn set_hf_metadata_batch(entries: Vec<(String, HfMetadata)>) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    with_cache_write(|cache| {
        for (path, hf_meta) in entries {
            insert_hf_metadata(cache, &path, hf_meta);
        }
    })
}

/// Get HF metadata for a model path regardless of GGUF scan state.
pub fn get_hf_metadata(model_path: &str) -> Option<HfMetadata> {
    ensure_mem_cache();
    let guard = MEM_CACHE.read();
    let cache = guard.as_ref()?;
    let entry_key = resolve_cache_key(cache, model_path)?;
    cache.get(&entry_key)?.hf_meta.clone()
}

/// Get cached GGUF metadata using a pre-loaded cache (avoids redundant disk reads).
pub fn get_cached_with_cache(cache: &HashMap<String, CachedEntry>, model_path: &str) -> Option<ModelMetadata> {
    get_cached_with_cache_and_shape(cache, model_path).and_then(|(meta, _)| meta)
}

/// Get cached GGUF metadata **and** shape using a pre-loaded cache.
///
/// Read-only: this never touches the header. Callers that need a shape for an entry
/// written before the field existed use [`get_cached_with_shape`], which self-heals.
pub fn get_cached_with_cache_and_shape(
    cache: &HashMap<String, CachedEntry>,
    model_path: &str,
) -> Option<(Option<ModelMetadata>, Option<GgufShape>)> {
    let entry_key = resolve_cache_key(cache, model_path)?;
    let entry = cache.get(&entry_key)?;
    let entry = entry_is_fresh(entry, model_path, false)?;
    Some((entry.gguf_meta.clone(), entry.gguf_shape.clone()))
}

/// Read (and persist) the shape for one path against a pre-loaded cache.
/// Returns the shape whether it came from the cache or from a fresh header read.
/// Mutates `cache` in place; the caller decides when to [`save_cache`].
pub fn ensure_shape_in_cache(
    cache: &mut HashMap<String, CachedEntry>,
    model_path: &str,
) -> Option<GgufShape> {
    let entry_key = resolve_cache_key(cache, model_path)?;
    if let Some(shape) = cache.get(&entry_key)?.gguf_shape.clone() {
        return Some(shape);
    }
    // Nothing scanned yet — a shape alone would not be a valid entry to write back.
    cache.get(&entry_key)?.gguf_meta.as_ref()?;
    let shape = read_shape_for_model(model_path)?;
    cache.entry(entry_key).and_modify(|e| e.gguf_shape = Some(shape.clone()));
    Some(shape)
}

/// Get HF metadata using a pre-loaded cache.
pub fn get_hf_metadata_with_cache(cache: &HashMap<String, CachedEntry>, model_path: &str) -> Option<HfMetadata> {
    let entry_key = resolve_cache_key(cache, model_path)?;
    cache.get(&entry_key)?.hf_meta.clone()
}

/// Drop cached metadata for one model file (all path aliases).
pub fn remove_cached(model_path: &str) -> Result<(), String> {
    with_cache_write(|cache| {
        for key in keys_for_same_file(cache, model_path) {
            cache.remove(&key);
        }
    })
}

/// Move cached metadata when a model file is renamed.
pub fn rename_cached_path(old_path: &str, new_path: &str) -> Result<(), String> {
    with_cache_write(|cache| {
        let Some(old_key) = resolve_cache_key(cache, old_path) else {
            return;
        };
        let Some(entry) = cache.remove(&old_key) else {
            return;
        };
        for alias in keys_for_same_file(cache, old_path) {
            cache.remove(&alias);
        }
        cache.insert(storage_key_for(new_path), entry);
    })
}

/// Clear the entire cache.
pub fn clear_cache() -> Result<(), String> {
    let _guard = CACHE_WRITE_LOCK.lock().map_err(|e| e.to_string())?;
    if let Ok(mut pending) = PENDING_SCANS.lock() {
        pending.clear();
    }
    let path = cache_path();
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    *MEM_CACHE.write() = Some(HashMap::new());
    Ok(())
}

/// Get path to model_cache.json — portable: {exe_parent}/config(-dev)/cache/model_cache.json.
fn cache_path() -> PathBuf {
    cache_path_in(&crate::config::cache_dir())
}

/// Seam for tests: the cache lives under the app root, and a test that wrote through
/// the real path would corrupt the owner's live model cache.
fn cache_path_in(dir: &Path) -> PathBuf {
    dir.join(CACHE_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        // This session runs at Low integrity and cannot write std::env::temp_dir();
        // app_root_dir() is target/debug, which is writable. See gguf_shape::scratch_dir.
        let dir = crate::config::app_root_dir().join(format!(
            "gguf-shape-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn stub_meta(path: &str) -> ModelMetadata {
        ModelMetadata {
            architecture: "qwen35".into(),
            model_type_label: String::new(),
            n_layer: 48,
            n_ctx_train: 0,
            n_embd: 0,
            n_head: 0,
            n_head_kv: 0,
            n_expert: 0,
            n_expert_used: 0,
            rope_freq_base: 0.0,
            rope_dim: 0,
            feed_forward_length: 0,
            expert_feed_forward_length: 0,
            file_type_str: String::new(),
            bpw: 0.0,
            tensor_counts: HashMap::new(),
            total_params_str: String::new(),
            vocab_size: 0,
            general_name: String::new(),
            rope_scaling_type: String::new(),
            tokenizer_model: String::new(),
            file_size_bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            scan_timestamp: 0,
            file_created: 0,
            nextn_predict_layers: 0,
            raw_kvs: HashMap::new(),
            general_author: String::new(),
            general_repo_url: String::new(),
            general_basename: String::new(),
            general_quantized_by: String::new(),
            general_license: String::new(),
            general_tags: Vec::new(),
            base_models: Vec::new(),
        }
    }

    fn fresh_entry_for(model_path: &str) -> CachedEntry {
        CachedEntry {
            hf_meta: None,
            gguf_meta: Some(stub_meta(model_path)),
            gguf_shape: None,
            file_mtime_ms: current_mtime_ms(model_path).unwrap_or(0),
        }
    }

    /// A `ggufMeta` entry with no `ggufShape` is healed by a header read, not migrated.
    #[test]
    fn shape_self_heals_from_a_meta_only_entry() {
        let dir = scratch_dir("heal");
        let model = crate::gguf_shape::tests::write_minimal_gguf(
            &dir,
            "Qwen3.5-4B-Q4_K_M.gguf",
            "qwen35",
            2,
            &["blk.0.attn_q.weight", "token_embd.weight"],
        );
        let model_path = model.to_string_lossy().to_string();
        // Never through the real cache file — that is the owner's live data.
        let cache_file = cache_path_in(&dir);

        let key = storage_key_for(&model_path);
        let mut cache: HashMap<String, CachedEntry> = HashMap::new();
        cache.insert(key.clone(), fresh_entry_for(&model_path));
        save_cache_to(&cache, &cache_file).expect("seed cache");

        let mut cache = load_cache_from(&cache_file);
        assert!(cache[&key].gguf_shape.is_none(), "seeded without a shape");

        let shape = ensure_shape_in_cache(&mut cache, &model_path);
        assert!(shape.is_some(), "header read should have produced a shape");
        assert_eq!(shape.unwrap().architecture, "qwen35");
        assert!(cache[&key].gguf_shape.is_some(), "shape now sits beside ggufMeta");

        // Second call is a cache hit — no second header read needed.
        let again = ensure_shape_in_cache(&mut cache, &model_path);
        assert_eq!(again.unwrap().architecture, "qwen35");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// mtime is the only invalidation signal, so a changed file drops both halves.
    /// Asserted through `entry_is_fresh` directly — the public getters read the real
    /// cache file, which is the owner's live data.
    #[test]
    fn changed_mtime_drops_meta_and_shape_together() {
        let dir = scratch_dir("mtime");
        let model = crate::gguf_shape::tests::write_minimal_gguf(
            &dir,
            "plain.gguf",
            "llama",
            1,
            &["token_embd.weight"],
        );
        let model_path = model.to_string_lossy().to_string();

        let shape = GgufShape {
            architecture: "llama".into(),
            block_count: 1,
            nextn_layers: 0,
            dflash_variant: None,
            has_trunk: true,
            has_vocab: true,
            shard_count: 1,
            tensor_count: 1,
            alignment: 32,
            arch_mismatch: false,
            header_end: 0,
            lookup_table_bytes: 0,
            sampling_temp: None,
            sampling_top_p: None,
            sampling_top_k: None,
            sampling_min_p: None,
            ..Default::default()
        };

        // Fresh mtime → the entry survives, both halves present.
        let fresh = CachedEntry {
            gguf_shape: Some(shape.clone()),
            ..fresh_entry_for(&model_path)
        };
        let hit = entry_is_fresh(&fresh, &model_path, true).expect("fresh entry");
        assert!(hit.gguf_meta.is_some());
        assert_eq!(hit.gguf_shape.as_ref().unwrap().architecture, "llama");

        // Stale mtime → neither half survives. The shape must not outlive the metadata.
        let stale = CachedEntry {
            file_mtime_ms: 1,
            ..fresh.clone()
        };
        assert!(entry_is_fresh(&stale, &model_path, true).is_none());
        assert!(entry_is_fresh(&stale, &model_path, false).is_none());

        // A meta-only entry fails the shape-required gate but stays a valid metadata hit.
        let meta_only = CachedEntry {
            gguf_shape: None,
            ..fresh.clone()
        };
        assert!(entry_is_fresh(&meta_only, &model_path, true).is_none());
        assert!(entry_is_fresh(&meta_only, &model_path, false).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
