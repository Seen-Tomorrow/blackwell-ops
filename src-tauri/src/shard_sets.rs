//! Shard-set completeness and external-shard pairing.
//!
//! A "set" is what the engine loads as one model: one file, or several shards that
//! declare `split.count`. The old check counted `-0000i-of-0000N` files in one folder
//! and dropped the whole set on any mismatch — which hid two legitimate layouts:
//!
//! * a set whose tail is a separately published PLE/Engram table (the Coder ships 5
//!   shards plus `DeepSeek-V4.1-Flash-Engram-IQ4_NL.gguf` as its shard 6), and
//! * shards that drifted out of the folder (moved, renamed, on another drive).
//!
//! Both are the same thing to llama.cpp: `--shard`/`--ple` takes extra GGUF paths, and
//! the loader places them by `split.no`. So completeness is bookkeeping, not filenames:
//!
//! * **complete** — the found `split.no` values cover `0..split.count`,
//! * **external** — the gap is filled by a PLE table found elsewhere (path attached),
//! * **incomplete** — a gap remains.
//!
//! The declared `split.tensors.count` is checked too: a set that has every index but
//! too few tensors is not complete, whatever its filenames say.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::file_role::FileRole;

/// One file's contribution to a set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardFact {
    pub path: String,
    pub split_no: Option<u32>,
    pub split_count: Option<u32>,
    pub tensors_declared: Option<u64>,
    /// Number of tensors actually inside this file (from GGUF header), when known.
    pub tensor_count: Option<u64>,
    pub role: FileRole,
}

impl ShardFact {
    /// What the caller knows about one file, without reading anything else.
    pub fn new(
        path: impl Into<String>,
        split_no: Option<u32>,
        split_count: Option<u32>,
        tensors_declared: Option<u64>,
        role: FileRole,
    ) -> Self {
        Self {
            path: path.into(),
            split_no,
            split_count,
            tensors_declared,
            tensor_count: None,
            role,
        }
    }

    pub fn with_tensor_count(mut self, count: Option<u64>) -> Self {
        self.tensor_count = count;
        self
    }
}

/// Slash- and case-insensitive path comparison (does not hit the filesystem, so
/// synthetic paths in unit tests and forward/backslash Windows paths all agree).
fn same_path_key(a: &str, b: &str) -> bool {
    a.replace('/', "\\").eq_ignore_ascii_case(&b.replace('/', "\\"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SwapAffinity {
    Conflict = 0,
    Neutral = 1,
    SameModel = 2,
    SameRepo = 3,
}

fn compact_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Extract `<author>__<repo>` (lowercased) from a SWAP store filename like
/// `unsloth__DeepSeek-V4.1-Flash-1214-GGUF__DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file`.
fn swap_repo_tag(path: &str) -> Option<(String, String)> {
    let fname = std::path::Path::new(path).file_name()?.to_str()?;
    let mut parts = fname.splitn(3, "__");
    let author = parts.next()?.trim();
    let repo = parts.next()?.trim();
    let _rest = parts.next()?;
    if author.is_empty() || repo.is_empty() {
        return None;
    }
    Some((author.to_ascii_lowercase(), repo.to_ascii_lowercase()))
}

/// Extract the model-name prefix before `-engram` / `-ple` in a swap filename, e.g.
/// `DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file` → `DeepSeek-V4.1-Flash-1214`.
/// Returns `None` for generic names like `engram-Q8_0.gguf_file`.
fn swap_model_stem(path: &str) -> Option<String> {
    let fname = std::path::Path::new(path).file_name()?.to_str()?;
    // Strip `<author>__<repo>__` provenance prefix if present.
    let base = fname.rsplit("__").next().unwrap_or(fname);
    let lower = base.to_ascii_lowercase();
    for marker in ["-engram", "_engram", "-ple", "_ple"] {
        if let Some(pos) = lower.find(marker) {
            let prefix = base[..pos].trim_matches(['-', '_', ' ']);
            if !prefix.is_empty() {
                return Some(prefix.to_string());
            }
        }
    }
    None
}

/// True when `candidate_path` lives in a sibling quant folder under the exact same
/// repo directory as `files[0]` (e.g. `.../<author>/<repo>/UD-Q2_K_XL/shard.gguf`
/// beside `.../<author>/<repo>/UD-Q4_K_XL/shard.gguf`).
///
/// Requires at least 4 path segments so short synthetic paths like `C:/m/a.gguf` and
/// `C:/other/b.gguf` cannot accidentally share a drive root as a "repo".
fn same_repo_sibling_dir(files: &[ShardFact], candidate_path: &str) -> bool {
    let Some(first) = files.first() else {
        return false;
    };
    let model_norm = first.path.replace('\\', "/");
    let cand_norm = candidate_path.replace('\\', "/");
    let model_segs: Vec<&str> = model_norm.split('/').filter(|s| !s.is_empty()).collect();
    let cand_segs: Vec<&str> = cand_norm.split('/').filter(|s| !s.is_empty()).collect();
    if model_segs.len() < 4 || cand_segs.len() != model_segs.len() {
        return false;
    }
    let repo_prefix_len = model_segs.len() - 2;
    let same_repo = model_segs[..repo_prefix_len]
        .iter()
        .zip(cand_segs[..repo_prefix_len].iter())
        .all(|(a, b)| a.eq_ignore_ascii_case(b));
    let diff_quant_folder = !model_segs[repo_prefix_len].eq_ignore_ascii_case(cand_segs[repo_prefix_len]);
    same_repo && diff_quant_folder
}

/// Check how closely a standalone swap table matches a model's path/repo identity.
///
/// Prevents a standalone table from one checkpoint (e.g. `DeepSeek-V4.1-Flash-1017`)
/// from silently auto-completing a different checkpoint (`DeepSeek-V4.1-Flash-1214`)
/// that happens to share `split.tensors.count`, while still allowing generic filenames
/// and same-model cross-publisher tables.
fn standalone_swap_affinity(files: &[ShardFact], candidate_path: &str) -> SwapAffinity {
    let Some(first) = files.first() else {
        return SwapAffinity::Neutral;
    };
    let model_norm = first.path.replace('\\', "/");
    let cand_norm = candidate_path.replace('\\', "/");
    let model_segs: Vec<&str> = model_norm.split('/').filter(|s| !s.is_empty()).collect();
    let cand_segs: Vec<&str> = cand_norm.split('/').filter(|s| !s.is_empty()).collect();

    // Same repo directory (`.../<author>/<repo>/<quant>/...` and `.../<author>/<repo>/engram/...`).
    if model_segs.len() >= 3 && cand_segs.len() >= 3 {
        let model_repo = model_segs[model_segs.len() - 3];
        let cand_parent = cand_segs[cand_segs.len() - 2];
        let cand_repo = cand_segs[cand_segs.len() - 3];
        if cand_parent.eq_ignore_ascii_case("engram") && model_repo.eq_ignore_ascii_case(cand_repo)
        {
            return SwapAffinity::SameRepo;
        }
        // Direct sibling in the same folder.
        if model_segs[..model_segs.len() - 1]
            .iter()
            .zip(cand_segs[..cand_segs.len() - 1].iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
            && model_segs.len() == cand_segs.len()
        {
            return SwapAffinity::SameRepo;
        }
    }

    // SWAP store provenance prefix `<author>__<repo>__...` matching `<author>/<repo>` in model path.
    if let Some((swap_author, swap_repo)) = swap_repo_tag(candidate_path) {
        let has_pair = model_segs.windows(2).any(|w| {
            w[0].eq_ignore_ascii_case(&swap_author) && w[1].eq_ignore_ascii_case(&swap_repo)
        });
        if has_pair {
            return SwapAffinity::SameRepo;
        }
    }

    // Compare the swap's model stem (`DeepSeek-V4.1-Flash-1214`) against the model path.
    if let Some(stem) = swap_model_stem(candidate_path) {
        let stem_c = compact_alnum(&stem);
        let model_c = compact_alnum(&first.path);
        if !stem_c.is_empty() {
            if model_c.contains(&stem_c) {
                return SwapAffinity::SameModel;
            }
            // The swap explicitly names a different model/checkpoint (e.g. 1017 vs 1214).
            return SwapAffinity::Conflict;
        }
    }

    SwapAffinity::Neutral
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    /// Single file, or every declared shard is present in the folder.
    Complete,
    /// Every shard index is covered — some of them by a file outside the folder.
    External,
    /// At least one index has no file at all.
    Incomplete,
}

impl Completeness {
    pub fn as_str(self) -> &'static str {
        match self {
            Completeness::Complete => "complete",
            Completeness::External => "external",
            Completeness::Incomplete => "incomplete",
        }
    }
}

/// Resolved state of one set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetStatus {
    pub completeness: Completeness,
    /// `split.count`, or 1 when the file declares none.
    pub declared: u32,
    /// `split.no` values found inside the folder, ascending.
    pub present: Vec<u32>,
    /// Indices with no file at all.
    pub missing: Vec<u32>,
    /// Files outside the folder that fill an index, aligned with the indices they
    /// fill (`external_indexes[i]` ← `external[i]`).
    pub external: Vec<String>,
    pub external_indexes: Vec<u32>,
}

impl SetStatus {
    /// A single file that is simply complete.
    pub fn single() -> Self {
        Self {
            completeness: Completeness::Complete,
            declared: 1,
            present: Vec::new(),
            missing: Vec::new(),
            external: Vec::new(),
            external_indexes: Vec::new(),
        }
    }

    pub fn is_launchable(&self) -> bool {
        self.completeness != Completeness::Incomplete
    }

    /// `--ple` / `--shard` value: the external files in index order, comma-joined.
    pub fn shard_arg(&self) -> Option<String> {
        if self.external.is_empty() {
            None
        } else {
            Some(self.external.join(","))
        }
    }
}

/// Resolve one set (without an explicit companion pin).
pub fn set_status(files: &[ShardFact], pool: &[ShardFact]) -> SetStatus {
    set_status_with_pin(files, pool, None)
}

/// Resolve one set.
///
/// `files` are the files found beside the model (the model file itself included).
/// `pool` is every candidate attachment found elsewhere — its entries are matched by
/// index, declared count and declared tensor count, then by role (`PleTable` only: a
/// missing transformer shard is never silently replaced by a lookup table).
///
/// Standalone swap tables (Unsloth `engram/*.gguf_file`, stamped `split.count = 1`)
/// also fill a single missing slot when the folder does not already hold a `PleTable`
/// shard — either via the user's explicit `pinned_engram` override, or by matching
/// `split.tensors.count`.
pub fn set_status_with_pin(
    files: &[ShardFact],
    pool: &[ShardFact],
    pinned_engram: Option<&str>,
) -> SetStatus {
    if files.is_empty() {
        return SetStatus::single();
    }

    // No split bookkeeping anywhere: a lone model, or a model beside attachments
    // (drafts, projectors) that share the folder. Not a set.
    if !files
        .iter()
        .any(|f| f.split_count.is_some() || f.split_no.is_some())
    {
        return SetStatus::single();
    }

    let declared = files
        .iter()
        .filter_map(|f| f.split_count)
        .max()
        .unwrap_or(1)
        .max(1);

    let present: BTreeSet<u32> = files.iter().filter_map(|f| f.split_no).collect();
    let present: Vec<u32> = present.into_iter().collect();

    // Every declared index that no local file occupies.
    let mut missing: Vec<u32> = (0..declared)
        .filter(|i| !present.contains(i))
        .collect();

    let declared_tensors: Option<u64> = files.iter().filter_map(|f| f.tensors_declared).max();
    let local_tensors: Option<u64> = if files.iter().all(|f| f.tensor_count.is_some()) {
        Some(files.iter().filter_map(|f| f.tensor_count).sum())
    } else {
        None
    };
    let missing_tensors: Option<u64> = declared_tensors
        .and_then(|decl| local_tensors.and_then(|loc| decl.checked_sub(loc)));
    let has_local_ple = files.iter().any(|f| f.role == FileRole::PleTable);
    let can_fill_standalone_ple = missing.len() == 1 && !has_local_ple;
    let tensor_gap_matches = |c: &ShardFact| match (missing_tensors, c.tensor_count) {
        (Some(gap), Some(ct)) => ct == gap,
        _ => true,
    };
    let mut external = Vec::new();
    let mut external_indexes = Vec::new();

    for index in missing.clone() {
        let not_local = |c: &&ShardFact| !files.iter().any(|f| same_path_key(&f.path, &c.path));
        // 1. User's explicit Engram pin wins when the folder is missing its table slot.
        let pinned_candidate = if can_fill_standalone_ple {
            pinned_engram.and_then(|pin| {
                pool.iter().find(|c| {
                    c.role == FileRole::PleTable
                        && same_path_key(&c.path, pin)
                        && tensor_gap_matches(c)
                        && not_local(c)
                })
            })
        } else {
            None
        };
        // 2. Exact split-index match (a PLE shard cut from the same set).
        let exact_candidate = pinned_candidate.or_else(|| {
            pool.iter().find(|c| {
                c.split_no == Some(index)
                    && c.role == FileRole::PleTable
                    && c.split_count.map(|n| n == declared).unwrap_or(true)
                    && match (declared_tensors, c.tensors_declared) {
                        // A PLE table cut from a set declares the set's tensor count; when
                        // both sides say so they must agree, or it belongs to another model.
                        (Some(a), Some(b)) => a == b,
                        _ => true,
                    }
                    && tensor_gap_matches(c)
                    && not_local(c)
            })
        });
        // 3. Standalone swap table (`split.count <= 1`, e.g. Unsloth `engram/*.gguf_file`)
        //    whose tensor count closes the gap and whose declared tensor count (or exact
        //    repo/model identity, for baked-MTP sets whose standalone table carries the
        //    non-MTP base tensor count) matches this model's set.
        let candidate = exact_candidate.or_else(|| {
            if !can_fill_standalone_ple {
                return None;
            }
            let expected_tensors = declared_tensors?;
            pool.iter()
                .filter_map(|c| {
                    if c.role != FileRole::PleTable
                        || c.split_count.unwrap_or(1) > 1
                        || !not_local(&c)
                        || !tensor_gap_matches(c)
                    {
                        return None;
                    }
                    let affinity = standalone_swap_affinity(files, &c.path);
                    if affinity == SwapAffinity::Conflict {
                        return None;
                    }
                    let tensors_match = c.tensors_declared == Some(expected_tensors)
                        || (missing_tensors == Some(1)
                            && matches!(affinity, SwapAffinity::SameRepo | SwapAffinity::SameModel));
                    tensors_match.then_some((affinity, c))
                })
                .max_by_key(|(affinity, _)| *affinity)
                .map(|(_, c)| c)
        });
        // 4. Same-repo sibling quant's bundled PLE shard (`split.count > 1`, e.g.
        //    `UD-Q2_K_XL/...-00007-of-00007.gguf` completing `UD-Q4_K_XL` downloaded with
        //    its bundled Engram shard skipped). Runs only when no pin, exact split match,
        //    or standalone SWAP table matched.
        let candidate = candidate.or_else(|| {
            if !can_fill_standalone_ple {
                return None;
            }
            let expected_tensors = declared_tensors?;
            pool.iter()
                .filter(|c| {
                    c.role == FileRole::PleTable
                        && c.split_count.unwrap_or(1) > 1
                        && not_local(c)
                        && tensor_gap_matches(c)
                        && same_repo_sibling_dir(files, &c.path)
                        && (c.tensors_declared == Some(expected_tensors)
                            || missing_tensors == Some(1))
                })
                .min_by(|a, b| a.path.cmp(&b.path))
        });
        if let Some(c) = candidate {
            external.push(c.path.clone());
            external_indexes.push(index);
        }
    }

    if external_indexes.len() == missing.len() {
        missing.clear();
    } else {
        // Keep only the gaps that stayed open.
        missing.retain(|i| !external_indexes.contains(i));
    }

    let completeness = if missing.is_empty() {
        if external.is_empty() {
            Completeness::Complete
        } else {
            Completeness::External
        }
    } else {
        Completeness::Incomplete
    };

    SetStatus {
        completeness,
        declared,
        present,
        missing,
        external,
        external_indexes,
    }
}

// ── Catalog resolution (filesystem side) ────────────────────────────────

/// What the catalog needs after `merge_catalogs`: one status per model path, the
/// attachments discovered in extras roots, and the pool used for pairing.
#[derive(Debug, Default)]
pub struct CatalogResolution {
    /// Keyed by lowercased resolved model path.
    pub statuses: std::collections::HashMap<String, SetStatus>,
    pub extras: Vec<crate::types::ExtraFileEntry>,
    /// Every lookup table seen anywhere — the pairing pool.
    pub pool: Vec<ShardFact>,
}

fn shape_for(
    cache: &std::collections::HashMap<String, crate::model_cache::CachedEntry>,
    sc: &mut ShapeCache,
    path: &str,
) -> Option<crate::gguf_shape::GgufShape> {
    if let Some(shape) = sc.get(path) {
        return Some(shape);
    }
    if let Some(shape) = crate::model_cache::get_cached_with_cache_and_shape(cache, path)
        .and_then(|(_, shape)| shape)
    {
        sc.put(path, &shape);
        return Some(shape);
    }
    let shape = crate::gguf_shape::read_shape_for_path(path).ok()?;
    sc.put(path, &shape);
    Some(shape)
}

fn fact_for(
    cache: &std::collections::HashMap<String, crate::model_cache::CachedEntry>,
    sc: &mut ShapeCache,
    path: &str,
    draft_hint: &str,
) -> (ShardFact, Option<crate::gguf_shape::GgufShape>, crate::file_role::RoleVerdict) {
    let shape = shape_for(cache, sc, path);
    let verdict = crate::file_role::classify(shape.as_ref(), draft_hint, path);
    // Header bookkeeping first; the filename is the fallback for converters that write
    // no `split.*` KVs. Never the other way round.
    let fname = std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let split_no = shape
        .as_ref()
        .and_then(|s| s.split_no)
        .or_else(|| crate::model_catalog::parse_shard_index(fname));
    let split_count = shape
        .as_ref()
        .and_then(|s| s.split_count)
        .or_else(|| crate::model_catalog::parse_shard_expected_total(fname));
    let fact = ShardFact::new(
        path.to_string(),
        split_no,
        split_count,
        shape.as_ref().and_then(|s| s.tensors_declared),
        verdict.role,
    )
    .with_tensor_count(shape.as_ref().map(|s| s.tensor_count));
    (fact, shape, verdict)
}

/// Header facts for files the metadata cache does not know (every shard after the
/// first is such a file). `path + size + mtime` makes the second scan a stat call:
/// reading 6 MB of tokenizer arrays off a spinning drive on every catalog refresh is
/// exactly the kind of cost that turns a 1 s scan into a 5 s one.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct ShapeCache {
    #[serde(default)]
    entries: std::collections::HashMap<String, CachedShape>,
    #[serde(skip)]
    dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedShape {
    size: u64,
    mtime_ms: u64,
    shape: crate::gguf_shape::GgufShape,
}

fn stat_key(path: &str) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

impl ShapeCache {
    pub(crate) fn load() -> Self {
        let path = shape_cache_path();
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn get(&self, path: &str) -> Option<crate::gguf_shape::GgufShape> {
        let (size, mtime_ms) = stat_key(path)?;
        let hit = self.entries.get(&path.to_ascii_lowercase())?;
        (hit.size == size && hit.mtime_ms == mtime_ms).then(|| hit.shape.clone())
    }

    fn put(&mut self, path: &str, shape: &crate::gguf_shape::GgufShape) {
        let Some((size, mtime_ms)) = stat_key(path) else {
            return;
        };
        self.entries.insert(
            path.to_ascii_lowercase(),
            CachedShape {
                size,
                mtime_ms,
                shape: shape.clone(),
            },
        );
        self.dirty = true;
    }

    fn save(&self) {
        if !self.dirty {
            return;
        }
        let path = shape_cache_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = crate::fs_util::write_json_atomic(&path, self) {
            log::debug!("[shard_sets] shape cache not written: {e}");
        }
    }
}

fn shape_cache_path() -> std::path::PathBuf {
    crate::config::config_dir().join("cache").join("shard_shapes.json")
}

fn is_gguf_magic(path: &std::path::Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && &magic == b"GGUF"
}

/// Complete GGUF artifact filename (`.gguf` or `.gguf_file`, never `.part`/`.tmp`
/// and never a file with an active sibling `.part` download).
fn is_complete_gguf_artifact(path: &std::path::Path) -> bool {
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf") || e.eq_ignore_ascii_case("gguf_file"));
    if !ext_ok {
        return false;
    }
    let partial = std::path::PathBuf::from(format!("{}.part", path.display()));
    !partial.exists()
}

pub(crate) fn walk_gguf_files(root: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_gguf_files(&path, out);
        } else if path.is_file() && is_complete_gguf_artifact(&path) && is_gguf_magic(&path) {
            out.push(path);
        }
    }
}

/// Resolve every model's shard set and collect the attachment pool.
///
/// One cache load, one sibling walk per model (the walk already exists for size
/// accounting), and header reads only for files the metadata cache does not know.
pub fn resolve_catalog(
    entries: &[crate::types::ModelEntry],
    extras_roots: &[crate::types::ModelPathEntry],
) -> CatalogResolution {
    let cache = crate::model_cache::load_cache();
    let mut shapes = ShapeCache::load();
    let mut resolution = CatalogResolution::default();
    let mut pool_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut extras_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut scanned_engram_dirs: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Facts are collected once and reused for the final pass — a second sibling walk
    // per model would double the header I/O, and the scan budget is ~1 s.
    let mut per_entry: Vec<(String, Option<String>, Vec<ShardFact>)> = Vec::with_capacity(entries.len());

    for entry in entries {
        let siblings = crate::model_catalog::shard_sibling_paths(&entry.path);
        let mut facts: Vec<ShardFact> = Vec::with_capacity(siblings.len());
        for sibling in &siblings {
            let path = sibling.to_string_lossy().to_string();
            let hint = if path.eq_ignore_ascii_case(&entry.path) {
                entry.draft_role_hint.as_str()
            } else {
                ""
            };
            let (fact, shape, verdict) = fact_for(&cache, &mut shapes, &path, hint);
            if fact.role == FileRole::PleTable && pool_seen.insert(path.to_ascii_lowercase()) {
                resolution.pool.push(fact.clone());
            }
            // A lookup table inside a set's own folder is still an attachment worth
            // listing: it is the table every sibling quant of this family can share.
            if fact.role == FileRole::PleTable && extras_seen.insert(path.to_ascii_lowercase()) {
                resolution.extras.push(extra_entry_from_fact(
                    &path,
                    &fact,
                    shape.as_ref(),
                    verdict,
                    "beside model",
                ));
            }
            facts.push(fact);
        }
        // Discover standalone `.gguf_file` swap tables placed either alongside the model
        // or in a sibling `<repo>/engram/` folder (manual HF pulls, LM Studio, older runs).
        if let Some(parent) = std::path::Path::new(&entry.path).parent() {
            let parent_key = parent.to_string_lossy().to_ascii_lowercase();
            if scanned_engram_dirs.insert(parent_key) {
                if let Ok(dir_entries) = std::fs::read_dir(parent) {
                    let mut swap_files: Vec<std::path::PathBuf> = dir_entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.is_file()
                                && p.extension()
                                    .and_then(|e| e.to_str())
                                    .is_some_and(|e| e.eq_ignore_ascii_case("gguf_file"))
                                && is_complete_gguf_artifact(p)
                                && is_gguf_magic(p)
                        })
                        .collect();
                    swap_files.sort();
                    for file in swap_files {
                        let path = file.to_string_lossy().to_string();
                        let (fact, shape, verdict) = fact_for(&cache, &mut shapes, &path, "");
                        if fact.role == FileRole::PleTable {
                            if pool_seen.insert(path.to_ascii_lowercase()) {
                                resolution.pool.push(fact.clone());
                            }
                            if extras_seen.insert(path.to_ascii_lowercase()) {
                                resolution.extras.push(extra_entry_from_fact(
                                    &path,
                                    &fact,
                                    shape.as_ref(),
                                    verdict,
                                    "beside model",
                                ));
                            }
                        }
                    }
                }
            }
            if let Some(repo_dir) = parent.parent() {
                let engram_dir = repo_dir.join("engram");
                let engram_key = engram_dir.to_string_lossy().to_ascii_lowercase();
                if engram_dir.is_dir() && scanned_engram_dirs.insert(engram_key) {
                    let mut files = Vec::new();
                    walk_gguf_files(&engram_dir, &mut files);
                    files.sort();
                    for file in files {
                        let path = file.to_string_lossy().to_string();
                        let (fact, shape, verdict) = fact_for(&cache, &mut shapes, &path, "");
                        if fact.role == FileRole::PleTable {
                            if pool_seen.insert(path.to_ascii_lowercase()) {
                                resolution.pool.push(fact.clone());
                            }
                            if extras_seen.insert(path.to_ascii_lowercase()) {
                                resolution.extras.push(extra_entry_from_fact(
                                    &path,
                                    &fact,
                                    shape.as_ref(),
                                    verdict,
                                    "beside model",
                                ));
                            }
                        }
                    }
                }
            }
        }
        if facts.is_empty() {
            facts.push(ShardFact::new(
                entry.path.clone(),
                None,
                None,
                None,
                FileRole::Model,
            ));
        }
        // The vision projector is deliberately excluded from the model walk
        // (`collect_gguf_files` skips `mmproj`), so it never becomes a row — but it is
        // exactly the kind of attachment the EXTRAS view exists to show.
        if let Some(mmproj) = entry.mmproj.as_deref() {
            if let Some(parent) = std::path::Path::new(&entry.path).parent() {
                let path = parent.join(mmproj).to_string_lossy().to_string();
                if extras_seen.insert(path.to_ascii_lowercase()) && std::path::Path::new(&path).is_file() {
                    let (fact, shape, verdict) = fact_for(&cache, &mut shapes, &path, "");
                    resolution.extras.push(extra_entry_from_fact(
                        &path,
                        &fact,
                        shape.as_ref(),
                        verdict,
                        "beside model",
                    ));
                }
            }
        }
        let pinned_engram =
            crate::companions::pinned_raw(&entry.path, crate::companions::CompanionRole::Engram)
                .filter(|p| {
                    let path = std::path::Path::new(p);
                    path.is_file() && is_complete_gguf_artifact(path)
                });
        per_entry.push((normalize_key(&entry.path), pinned_engram, facts));
    }

    // Extras roots: every complete GGUF artifact, classified, never a model row.
    for root in extras_roots {
        let mut files = Vec::new();
        walk_gguf_files(std::path::Path::new(&root.path), &mut files);
        files.sort();
        for file in files {
            let path = file.to_string_lossy().to_string();
            if !extras_seen.insert(path.to_ascii_lowercase()) {
                continue;
            }
            let (fact, shape, verdict) = fact_for(&cache, &mut shapes, &path, "");
            if fact.role == FileRole::PleTable && pool_seen.insert(path.to_ascii_lowercase()) {
                resolution.pool.push(fact.clone());
            }
            resolution.extras.push(extra_entry_from_fact(
                &path,
                &fact,
                shape.as_ref(),
                verdict,
                &root.label,
            ));
        }
    }

    // Any live pinned Engram sitting outside the scanned model/extras roots still joins
    // the pool and extras index so set completion and LOADOUT stay consistent.
    for (_, pinned_engram, _) in &per_entry {
        if let Some(pin_path) = pinned_engram.as_deref() {
            let pin_key = pin_path.to_ascii_lowercase();
            let need_pool = pool_seen.insert(pin_key.clone());
            let need_extra = extras_seen.insert(pin_key);
            if need_pool || need_extra {
                let (fact, shape, verdict) = fact_for(&cache, &mut shapes, pin_path, "");
                if fact.role == FileRole::PleTable {
                    if need_pool {
                        resolution.pool.push(fact.clone());
                    }
                    if need_extra {
                        resolution.extras.push(extra_entry_from_fact(
                            pin_path,
                            &fact,
                            shape.as_ref(),
                            verdict,
                            "pinned",
                        ));
                    }
                }
            }
        }
    }

    // Final pass against the complete pool: a table can live in a folder visited
    // after the model that needs it.
    for (key, pinned_engram, facts) in per_entry {
        let status = set_status_with_pin(&facts, &resolution.pool, pinned_engram.as_deref());
        resolution.statuses.insert(key, status);
    }
    shapes.save();

    resolution
}

/// Key form for status/pair/pin lookups: resolved, lowercased, canonical separator.
pub fn normalize_key(path: &str) -> String {
    let raw = crate::config::resolve_path(path)
        .to_string_lossy()
        .to_ascii_lowercase();
    #[cfg(windows)]
    {
        raw.replace('/', "\\")
    }
    #[cfg(not(windows))]
    {
        raw
    }
}

/// True when a catalog row's `fileRole` is an attachment (not a model row).
pub fn is_attachment_role(role: &str) -> bool {
    FileRole::from_wire(role)
        .map(|r| r.is_attachment())
        .unwrap_or(false)
}

/// Persist the attachment inventory from the last catalog pass so the LOADOUT rail can
/// offer companions that live in *other* model folders (a table inside another set),
/// without re-walking the library every time a slot is opened.
pub fn persist_extras(extras: &[crate::types::ExtraFileEntry]) {
    let path = crate::config::config_dir()
        .join("cache")
        .join("extras_index.json");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = extras.to_vec();
    if let Err(e) = crate::fs_util::write_json_atomic(&path, &payload) {
        log::debug!("[shard_sets] extras index not written: {e}");
    }
}

/// Attachments known from the last catalog pass (empty when no scan has run yet).
pub fn load_extras() -> Vec<crate::types::ExtraFileEntry> {
    let path = crate::config::config_dir()
        .join("cache")
        .join("extras_index.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Build an extras row from a classified file.
fn extra_entry_from_fact(
    path: &str,
    fact: &ShardFact,
    shape: Option<&crate::gguf_shape::GgufShape>,
    verdict: crate::file_role::RoleVerdict,
    root_label: &str,
) -> crate::types::ExtraFileEntry {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    crate::types::ExtraFileEntry {
        path: path.to_string(),
        file_name: std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        role: verdict.role.as_str().to_string(),
        role_evidence: verdict.evidence.as_str().to_string(),
        size_bytes: size,
        size_str: crate::model_catalog::calc_size_str_from_bytes(size),
        lookup_dims: shape.and_then(|s| s.lookup_dims.clone()),
        split_no: fact.split_no,
        split_count: fact.split_count,
        tensors_declared: fact.tensors_declared,
        root_label: root_label.to_string(),
    }
}

/// Present an attachment found as a catalog row in the extras list instead.
pub fn extra_entry_from_model(entry: &crate::types::ModelEntry) -> crate::types::ExtraFileEntry {
    let size = std::fs::metadata(&entry.path).map(|m| m.len()).unwrap_or(0);
    let shape = entry.gguf_shape.as_ref();
    crate::types::ExtraFileEntry {
        path: entry.path.clone(),
        file_name: std::path::Path::new(&entry.path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        role: entry.file_role.clone(),
        role_evidence: entry.role_evidence.clone(),
        size_bytes: size,
        size_str: crate::model_catalog::calc_size_str_from_bytes(size),
        lookup_dims: shape.and_then(|s| s.lookup_dims.clone()),
        split_no: shape.and_then(|s| s.split_no),
        split_count: shape.and_then(|s| s.split_count),
        tensors_declared: shape.and_then(|s| s.tensors_declared),
        root_label: entry.source_path_label.clone(),
    }
}

fn pairs_path() -> std::path::PathBuf {
    pairs_path_in(&crate::config::config_dir().join("cache"))
}

fn pairs_path_in(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("shard_pairs.json")
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PairCache {
    /// lowercased resolved model path → external shard paths, index order.
    #[serde(default)]
    pairs: std::collections::HashMap<String, Vec<String>>,
}

/// Persist the resolved pairs so launch does not re-walk the library.
pub fn persist_pairs(entries: &[crate::types::ModelEntry], resolution: &CatalogResolution) {
    persist_pairs_at(&pairs_path(), entries, resolution);
}

fn persist_pairs_at(
    path: &std::path::Path,
    entries: &[crate::types::ModelEntry],
    resolution: &CatalogResolution,
) {
    let mut cache = PairCache::default();
    for entry in entries {
        if let Some(status) = resolution.statuses.get(&normalize_key(&entry.path)) {
            if !status.external.is_empty() {
                cache
                    .pairs
                    .insert(normalize_key(&entry.path), status.external.clone());
            }
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = crate::fs_util::write_json_atomic(path, &cache) {
        log::debug!("[shard_sets] pair cache not written: {e}");
    }
}

/// External shards to pass to `--ple`/`--shard` for one model, if any.
/// Only paths that still exist are returned — a stale cache entry must never reach
/// the engine.
pub fn launch_externals(model_path: &str) -> Vec<String> {
    launch_externals_at(&pairs_path(), model_path)
}

fn launch_externals_at(path: &std::path::Path, model_path: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(cache) = serde_json::from_str::<PairCache>(&text) else {
        return Vec::new();
    };
    cache
        .pairs
        .get(&normalize_key(model_path))
        .map(|paths| {
            paths
                .iter()
                .filter(|p| std::path::Path::new(p).is_file())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {

    use super::*;

    fn model(idx: u32, total: u32, tensors: u64) -> ShardFact {
        ShardFact::new(
            format!("C:/m/shard-{idx:05}-of-{total:05}.gguf"),
            Some(idx),
            Some(total),
            Some(tensors),
            FileRole::Model,
        )
    }

    fn ple(path: &str, idx: u32, total: u32, tensors: u64) -> ShardFact {
        ShardFact::new(path, Some(idx), Some(total), Some(tensors), FileRole::PleTable)
    }

    fn model_entry(path: &str) -> crate::types::ModelEntry {
        crate::types::ModelEntry {
            path: path.to_string(),
            author: "test".into(),
            name: "test".into(),
            quant: "IQ2_XXS".into(),
            size_str: String::new(),
            vision: false,
            mmproj: None,
            mmproj_size_mib: None,
            backend_type: String::new(),
            source_path_label: "test".into(),
            metadata: None,
            gguf_shape: None,
            hf_meta: None,
            hf_model_id: None,
            draft_role_hint: String::new(),
            vision_capable: false,
            file_role: "model".into(),
            role_evidence: String::new(),
            completeness: "complete".into(),
            declared_shards: 1,
            missing_shards: Vec::new(),
            external_shards: Vec::new(),
        }
    }

    /// The pair cache is what launch reads, so it must round-trip and must never hand
    /// the engine a path that has since disappeared.
    #[test]
    fn pair_cache_round_trips_and_drops_missing_files() {
        let dir = std::env::temp_dir().join(format!("boc-shard-pairs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let live = dir.join("table.gguf");
        std::fs::write(&live, b"GGUF").expect("live file");
        let gone = dir.join("gone.gguf");

        let model_path = dir.join("model-00001-of-00006.gguf");
        std::fs::write(&model_path, b"GGUF").expect("model file");
        let entry = model_entry(&model_path.to_string_lossy());

        let mut resolution = CatalogResolution::default();
        resolution.statuses.insert(
            normalize_key(&entry.path),
            SetStatus {
                completeness: Completeness::External,
                declared: 6,
                present: (0..5).collect(),
                missing: Vec::new(),
                external: vec![
                    live.to_string_lossy().to_string(),
                    gone.to_string_lossy().to_string(),
                ],
                external_indexes: vec![5],
            },
        );

        let cache = dir.join("shard_pairs.json");
        persist_pairs_at(&cache, std::slice::from_ref(&entry), &resolution);
        let got = launch_externals_at(&cache, &entry.path);
        assert_eq!(got, vec![live.to_string_lossy().to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_file_is_complete() {
        let files = vec![ShardFact::new("C:/m/model.gguf", None, None, None, FileRole::Model)];
        let status = set_status(&files, &[]);
        assert_eq!(status.completeness, Completeness::Complete);
        assert!(status.is_launchable());
        assert_eq!(status.shard_arg(), None);
    }

    #[test]
    fn fully_present_set_is_complete_and_needs_no_arg() {
        let files: Vec<_> = (0..3).map(|i| model(i, 3, 900)).collect();
        let status = set_status(&files, &[]);
        assert_eq!(status.completeness, Completeness::Complete);
        assert_eq!(status.declared, 3);
        assert_eq!(status.present, vec![0, 1, 2]);
        assert_eq!(status.shard_arg(), None);
    }

    /// The Coder shape: 5 of 6 shards on disk, the table published separately.
    #[test]
    fn missing_tail_filled_by_published_ple_table_is_external() {
        let files: Vec<_> = (0..5).map(|i| model(i, 6, 1043)).collect();
        let pool = vec![ple("D:/engram/DeepSeek-V4.1-Flash-Engram-IQ4_NL.gguf", 5, 6, 1043)];
        let status = set_status(&files, &pool);
        assert_eq!(status.completeness, Completeness::External);
        assert!(status.missing.is_empty());
        assert_eq!(status.external_indexes, vec![5]);
        assert_eq!(
            status.shard_arg().as_deref(),
            Some("D:/engram/DeepSeek-V4.1-Flash-Engram-IQ4_NL.gguf")
        );
    }

    /// Same gap, but the only table in the pool was cut from another set
    /// (`split.tensors.count` disagrees) — pairing it would load wrong rows.
    #[test]
    fn table_from_another_set_is_not_paired() {
        let files: Vec<_> = (0..5).map(|i| model(i, 6, 1043)).collect();
        let pool = vec![ple("D:/other/qwen-engram.gguf", 5, 6, 1224)];
        let status = set_status(&files, &pool);
        assert_eq!(status.completeness, Completeness::Incomplete);
        assert_eq!(status.missing, vec![5]);
        assert!(!status.is_launchable());
        assert_eq!(status.shard_arg(), None);
    }

    /// Only a lookup table may fill a gap — a stray model file must never be spliced
    /// into another model's shard set.
    #[test]
    fn non_lookup_candidate_never_fills_a_gap() {
        let files: Vec<_> = (0..5).map(|i| model(i, 6, 1043)).collect();
        let stray = ShardFact::new(
            "D:/elsewhere/other-model-00006-of-00006.gguf",
            Some(5),
            Some(6),
            Some(1043),
            FileRole::Model,
        );
        let status = set_status(&files, &[stray]);
        assert_eq!(status.completeness, Completeness::Incomplete);
        assert_eq!(status.missing, vec![5]);
        assert!(status.external.is_empty());
    }

    /// Shards scattered but all present by index: complete, no arg needed.
    #[test]
    fn renamed_shards_still_complete() {
        let files = vec![
            ShardFact::new("C:/m/a.gguf", Some(0), Some(2), Some(10), FileRole::Model),
            ShardFact::new("C:/m/b.gguf", Some(1), Some(2), Some(10), FileRole::Model),
        ];
        assert_eq!(set_status(&files, &[]).completeness, Completeness::Complete);
    }

    /// No split metadata at all on a multi-file folder: not a set (drafts, projectors).
    #[test]
    fn parallel_non_shard_files_are_a_single_model() {
        let files = vec![
            ShardFact::new("C:/m/model.gguf", None, None, None, FileRole::Model),
            ShardFact::new("C:/m/mmproj.gguf", None, None, None, FileRole::Mmproj),
        ];
        assert_eq!(set_status(&files, &[]).completeness, Completeness::Complete);
    }

    /// Unsloth swap table (`split.no = 0, split.count = 1`, matching `split.tensors.count`)
    /// completes a set whose bundled Engram shard was skipped — even when it is a middle
    /// slot like shard 8 of 9 (`UD-Q4_K_XL`).
    #[test]
    fn standalone_swap_table_completes_missing_engram_slot() {
        let files: Vec<_> = [0, 1, 2, 3, 4, 5, 6, 8]
            .into_iter()
            .map(|i| model(i, 9, 1043))
            .collect();
        let swap = ple("D:/extras/engram/engram-Q8_0.gguf_file", 0, 1, 1043);
        let status = set_status(&files, &[swap]);
        assert_eq!(status.completeness, Completeness::External);
        assert!(status.missing.is_empty());
        assert_eq!(status.external_indexes, vec![7]);
        assert_eq!(
            status.shard_arg().as_deref(),
            Some("D:/extras/engram/engram-Q8_0.gguf_file")
        );
    }

    /// When multiple swap precisions live in the pool, the user's explicit pin wins.
    #[test]
    fn pinned_swap_table_wins_over_other_pool_entries() {
        let files: Vec<_> = (0..6).map(|i| model(i, 7, 1043)).collect();
        let pool = vec![
            ple("D:/extras/engram/engram-IQ4_NL.gguf_file", 0, 1, 1043),
            ple("D:/extras/engram/engram-Q8_0.gguf_file", 0, 1, 1043),
        ];
        let status = set_status_with_pin(
            &files,
            &pool,
            Some("D:/extras/engram/engram-Q8_0.gguf_file"),
        );
        assert_eq!(status.completeness, Completeness::External);
        assert_eq!(
            status.shard_arg().as_deref(),
            Some("D:/extras/engram/engram-Q8_0.gguf_file")
        );
    }

    /// If the folder already contains its bundled PLE shard, a single missing index is a
    /// transformer shard — a standalone swap table must NOT mask that gap.
    #[test]
    fn standalone_swap_table_does_not_mask_missing_model_shard() {
        let mut files: Vec<_> = [0, 1, 2, 4, 5].into_iter().map(|i| model(i, 7, 1043)).collect();
        files.push(ple("C:/m/shard-00007-of-00007.gguf", 6, 7, 1043));
        let swap = ple("D:/extras/engram/engram-Q8_0.gguf_file", 0, 1, 1043);
        let status = set_status_with_pin(
            &files,
            &[swap],
            Some("D:/extras/engram/engram-Q8_0.gguf_file"),
        );
        assert_eq!(status.completeness, Completeness::Incomplete);
        assert_eq!(status.missing, vec![3]);
    }

    /// A 1-tensor standalone Engram table must NOT mask a missing multi-tensor transformer
    /// shard even when no local PLE shard is present (e.g. a non-Engram model missing a
    /// weight shard that happens to declare the same total tensor count).
    #[test]
    fn standalone_swap_does_not_fill_multi_tensor_gap() {
        let files = vec![
            ShardFact::new("C:/m/a-00001-of-00003.gguf", Some(0), Some(3), Some(1043), FileRole::Model)
                .with_tensor_count(Some(400)),
            ShardFact::new("C:/m/a-00002-of-00003.gguf", Some(1), Some(3), Some(1043), FileRole::Model)
                .with_tensor_count(Some(400)),
        ];
        // Missing shard 3 holds 243 tensors, not 1.
        let swap = ple("D:/extras/engram/engram-Q8_0.gguf_file", 0, 1, 1043)
            .with_tensor_count(Some(1));
        let status = set_status_with_pin(&files, &[swap], Some("D:/extras/engram/engram-Q8_0.gguf_file"));
        assert_eq!(status.completeness, Completeness::Incomplete);
        assert_eq!(status.missing, vec![2]);
    }

    /// Pin matching must not care about `/` vs `\` path separators on Windows.
    #[test]
    fn pinned_swap_matches_across_slash_styles() {
        let files: Vec<_> = [
            (0, 0),
            (1, 305),
            (2, 265),
            (3, 231),
            (4, 233),
            (5, 8),
        ]
        .into_iter()
        .map(|(i, tc)| model(i, 7, 1043).with_tensor_count(Some(tc)))
        .collect();
        let swap = ple(
            r"C:\AI-MASTER\models\model_EXTRAS\engram\unsloth__DeepSeek-V4.1-Flash-1214-GGUF__DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file",
            0,
            1,
            1043,
        )
        .with_tensor_count(Some(1));
        let status = set_status_with_pin(
            &files,
            &[swap],
            Some("C:/AI-MASTER/models/model_EXTRAS/engram/unsloth__DeepSeek-V4.1-Flash-1214-GGUF__DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file"),
        );
        assert_eq!(status.completeness, Completeness::External);
        assert!(status.missing.is_empty());
    }

    /// Without a pin, a standalone swap from checkpoint 1017 must NOT auto-complete
    /// checkpoint 1214, and when both exist, 1214 must pick its own table.
    #[test]
    fn unpinned_swap_respects_checkpoint_identity() {
        let files: Vec<_> = [
            (0, 0),
            (1, 305),
            (2, 265),
            (3, 231),
            (4, 233),
            (5, 8),
        ]
        .into_iter()
        .map(|(i, tc)| {
            ShardFact::new(
                format!(
                    r"C:\models\unsloth\DeepSeek-V4.1-Flash-1214-GGUF\UD-Q2_K_XL\DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-{:05}-of-00007.gguf",
                    i + 1
                ),
                Some(i),
                Some(7),
                Some(1043),
                FileRole::Model,
            )
            .with_tensor_count(Some(tc))
        })
        .collect();
        let wrong_ckpt = ple(
            r"C:\models\model_EXTRAS\engram\unsloth__DeepSeek-V4.1-Flash-1017-GGUF__DeepSeek-V4.1-Flash-1017-engram-Q8_0.gguf_file",
            0,
            1,
            1043,
        )
        .with_tensor_count(Some(1));
        // Only wrong checkpoint present -> stays Incomplete.
        assert_eq!(
            set_status(&files, std::slice::from_ref(&wrong_ckpt)).completeness,
            Completeness::Incomplete
        );
        // Both present -> picks 1214's table, regardless of pool order.
        let right_ckpt = ple(
            r"C:\models\model_EXTRAS\engram\unsloth__DeepSeek-V4.1-Flash-1214-GGUF__DeepSeek-V4.1-Flash-1214-engram-Q8_0.gguf_file",
            0,
            1,
            1043,
        )
        .with_tensor_count(Some(1));
        let status = set_status(&files, &[wrong_ckpt, right_ckpt.clone()]);
        assert_eq!(status.completeness, Completeness::External);
        assert_eq!(status.shard_arg().as_deref(), Some(right_ckpt.path.as_str()));
    }

    /// Baked-MTP sets (e.g. Qwen4-35B-A3B UD-Q8_K_XL: 911/912 tensors) can still complete
    /// with their same-repo standalone Engram table whose header declares the non-MTP base
    /// tensor count (882), because the 1-tensor gap and repo identity both agree.
    #[test]
    fn same_repo_swap_completes_baked_mtp_tensor_count_offset() {
        let files = vec![ShardFact::new(
            r"C:\models\unsloth\Qwen4-35B-A3B-GGUF\UD-Q8_K_XL\Qwen4-35B-A3B-UD-Q8_K_XL-00001-of-00002.gguf",
            Some(0),
            Some(2),
            Some(912),
            FileRole::Model,
        )
        .with_tensor_count(Some(911))];
        let swap = ple(
            r"C:\models\model_EXTRAS\engram\unsloth__Qwen4-35B-A3B-GGUF__Qwen4-35B-A3B-engram-BF16.gguf_file",
            0,
            1,
            882,
        )
        .with_tensor_count(Some(1));
        let status = set_status(&files, &[swap.clone()]);
        assert_eq!(status.completeness, Completeness::External);
        assert_eq!(status.shard_arg().as_deref(), Some(swap.path.as_str()));
    }

    /// When a user skips the bundled Engram shard in full on a second quant in the same
    /// repo (`UD-Q4_K_XL`, 8 of 9 shards), an already-downloaded sibling quant's bundled
    /// PLE shard (`UD-Q2_K_XL`, shard 7 of 7) completes it via `--ple` — while a standalone
    /// SWAP still wins when present, and a different repo never auto-pairs.
    #[test]
    fn same_repo_sibling_quant_ple_shard_completes_skipped_engram_set() {
        let q4_files: Vec<_> = [
            (0, 0),
            (1, 150),
            (2, 150),
            (3, 150),
            (4, 150),
            (5, 150),
            (6, 150),
            (8, 142),
        ]
        .into_iter()
        .map(|(i, tc)| {
            ShardFact::new(
                format!(
                    r"C:\models\unsloth\DeepSeek-V4.1-Flash-1214-GGUF\UD-Q4_K_XL\DeepSeek-V4.1-Flash-1214-UD-Q4_K_XL-{:05}-of-00009.gguf",
                    i + 1
                ),
                Some(i),
                Some(9),
                Some(1043),
                FileRole::Model,
            )
            .with_tensor_count(Some(tc))
        })
        .collect();

        let sibling_q2_ple = ple(
            r"C:\models\unsloth\DeepSeek-V4.1-Flash-1214-GGUF\UD-Q2_K_XL\DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00007-of-00007.gguf",
            6,
            7,
            1043,
        )
        .with_tensor_count(Some(1));
        let other_repo_ple = ple(
            r"C:\models\unsloth\DeepSeek-V4.1-Flash-1017-GGUF\UD-Q2_K_XL\DeepSeek-V4.1-Flash-1017-UD-Q2_K_XL-00007-of-00007.gguf",
            6,
            7,
            1043,
        )
        .with_tensor_count(Some(1));

        // Different repo sibling must NOT auto-pair.
        assert_eq!(
            set_status(&q4_files, std::slice::from_ref(&other_repo_ple)).completeness,
            Completeness::Incomplete
        );

        // Same-repo sibling quant's bundled PLE shard completes the skipped-engram set.
        let via_sibling = set_status(&q4_files, &[other_repo_ple, sibling_q2_ple.clone()]);
        assert_eq!(via_sibling.completeness, Completeness::External);
        assert_eq!(via_sibling.external_indexes, vec![7]);
        assert_eq!(
            via_sibling.shard_arg().as_deref(),
            Some(sibling_q2_ple.path.as_str())
        );

        // Standalone SWAP table still takes priority over a sibling quant's bundled shard.
        let standalone_swap = ple(
            r"C:\models\model_EXTRAS\engram\unsloth__DeepSeek-V4.1-Flash-1214-GGUF__DeepSeek-V4.1-Flash-1214-engram-IQ4_NL.gguf_file",
            0,
            1,
            1043,
        )
        .with_tensor_count(Some(1));
        let via_swap = set_status(&q4_files, &[sibling_q2_ple, standalone_swap.clone()]);
        assert_eq!(via_swap.completeness, Completeness::External);
        assert_eq!(
            via_swap.shard_arg().as_deref(),
            Some(standalone_swap.path.as_str())
        );
    }

    /// Partial downloads (`.part`) must never enter the attachment pool even though their
    /// first 4 bytes are valid `GGUF` magic.
    #[test]
    fn walk_gguf_files_skips_part_downloads() {
        let dir = std::env::temp_dir().join(format!("boc-walk-gguf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let good_gguf = dir.join("table.gguf");
        let good_swap = dir.join("engram-Q8_0.gguf_file");
        let part_swap = dir.join("engram-BF16.gguf_file.part");
        let active_target = dir.join("updating.gguf");
        let active_part = dir.join("updating.gguf.part");
        for p in [&good_gguf, &good_swap, &part_swap, &active_target, &active_part] {
            std::fs::write(p, b"GGUF\x03\x00\x00\x00").expect("write");
        }
        let mut found = Vec::new();
        walk_gguf_files(&dir, &mut found);
        found.sort();
        let names: Vec<String> = found
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names, vec!["engram-Q8_0.gguf_file", "table.gguf"]);
    }
}

