//! Fast, in-process incremental multi-language Symbol Index (<1 ms queries).
//!
//! Lazily indexes a workspace once in parallel using zero-stat `DirEntry::file_type()`
//! walks (Rust, Zig, TypeScript/JS, Python, C/C++/CUDA), keeps definitions hot in
//! RAM across turns and across all swarm subagents, and incrementally refreshes any
//! file in <1 ms whenever `edit_file` or `write_file` modifies it.

use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

const MAX_INDEX_FILES: usize = 20_000;
const MAX_SOURCE_FILE_BYTES: u64 = 1024 * 1024; // 1 MiB per source file
const DEFAULT_MAX_RESULTS: usize = 25;
const CAP_MAX_RESULTS: usize = 200;

#[derive(Debug, Clone)]
pub struct SymbolEntry {
    pub rel_path: String,
    pub name: String,
    pub name_lower: String,
    pub kind: &'static str,
    pub line: usize,
    pub signature: String,
}

#[derive(Debug, Default)]
struct WorkspaceTable {
    build_ms: u64,
    files: Vec<PathBuf>,
    by_file: HashMap<PathBuf, Vec<SymbolEntry>>,
    by_name_lower: HashMap<String, Vec<SymbolEntry>>,
}

impl WorkspaceTable {
    fn rebuild_name_map(&mut self) {
        self.by_name_lower.clear();
        for entries in self.by_file.values() {
            for e in entries {
                self.by_name_lower
                    .entry(e.name_lower.clone())
                    .or_default()
                    .push(e.clone());
            }
        }
    }

    fn total_symbols(&self) -> usize {
        self.by_file.values().map(Vec::len).sum()
    }
}

/// Thread-safe, per-workspace in-memory symbol index shared across root and subagents.
#[derive(Default)]
pub struct SymbolIndex {
    tables: RwLock<HashMap<PathBuf, WorkspaceTable>>,
}

impl SymbolIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Process-wide shared index keyed by canonical workspace root so root,
    /// swarm subagents, and follow-up turns reuse the exact same warm index.
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<SymbolIndex>> = OnceLock::new();
        SHARED.get_or_init(|| Arc::new(Self::new())).clone()
    }

    fn canonical_root(root: &Path) -> PathBuf {
        std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
    }

    fn ensure_built(&self, root: &Path) -> (PathBuf, bool) {
        let key = Self::canonical_root(root);
        if self.tables.read().contains_key(&key) {
            return (key, false);
        }
        let table = build_workspace_table(&key);
        let mut guard = self.tables.write();
        guard.entry(key.clone()).or_insert(table);
        (key, true)
    }

    /// Incrementally re-indexes a single modified/created file in <1 ms if its
    /// workspace is already indexed.
    pub fn refresh_file(&self, root: &Path, abs_path: &Path) {
        let key = Self::canonical_root(root);
        let mut guard = self.tables.write();
        let Some(table) = guard.get_mut(&key) else {
            return;
        };
        let norm_file = std::fs::canonicalize(abs_path).unwrap_or_else(|_| abs_path.to_path_buf());
        if !is_indexable_source(&norm_file) {
            return;
        }

        // Remove old name entries belonging to this file.
        if let Some(old_entries) = table.by_file.remove(&norm_file) {
            for old in old_entries {
                if let Some(bucket) = table.by_name_lower.get_mut(&old.name_lower) {
                    bucket.retain(|e| e.rel_path != old.rel_path);
                    if bucket.is_empty() {
                        table.by_name_lower.remove(&old.name_lower);
                    }
                }
            }
        }

        if norm_file.is_file() {
            if !table.files.contains(&norm_file) {
                table.files.push(norm_file.clone());
            }
            let fresh = index_single_file(&norm_file, &key);
            for e in &fresh {
                table
                    .by_name_lower
                    .entry(e.name_lower.clone())
                    .or_default()
                    .push(e.clone());
            }
            table.by_file.insert(norm_file, fresh);
        } else {
            table.files.retain(|p| p != &norm_file);
        }
    }

    /// Query symbol definitions by name (exact > prefix > substring) in <1 ms.
    pub fn query_definitions(
        &self,
        root: &Path,
        query: &str,
        scope_prefix: Option<&str>,
        max_results: usize,
    ) -> String {
        let (key, was_cold) = self.ensure_built(root);
        let cap = max_results.clamp(1, CAP_MAX_RESULTS);
        let q_raw = query.trim();
        // Support qualified queries like `engine.open` or `Engine::open` by matching the leaf too.
        let q_leaf_orig = q_raw
            .rsplit(|c| c == '.' || c == ':')
            .next()
            .unwrap_or(q_raw)
            .trim();
        let query_is_type_like = q_leaf_orig
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase());
        let q_full = q_raw.to_ascii_lowercase();
        let q_leaf = q_leaf_orig.to_ascii_lowercase();
        let scope = scope_prefix.map(normalize_scope_prefix);

        let guard = self.tables.read();
        let Some(table) = guard.get(&key) else {
            return "[symbol index unavailable]".to_string();
        };

        let in_scope = |rel: &str| -> bool {
            match &scope {
                Some(prefix) if !prefix.is_empty() => rel.starts_with(prefix.as_str()),
                _ => true,
            }
        };

        let mut exact = Vec::new();
        let mut prefix = Vec::new();
        let mut substr = Vec::new();

        // Fast O(1) exact lookup first.
        if let Some(hits) = table.by_name_lower.get(&q_full) {
            for e in hits {
                if in_scope(&e.rel_path) {
                    exact.push(e);
                }
            }
        }
        if q_leaf != q_full {
            if let Some(hits) = table.by_name_lower.get(&q_leaf) {
                for e in hits {
                    if in_scope(&e.rel_path) && !exact.iter().any(|x| x.rel_path == e.rel_path && x.line == e.line) {
                        exact.push(e);
                    }
                }
            }
        }

        if exact.len() < cap {
            for (name_low, hits) in &table.by_name_lower {
                if name_low == &q_full || name_low == &q_leaf {
                    continue;
                }
                if name_low.starts_with(&q_leaf) {
                    for e in hits {
                        if in_scope(&e.rel_path) {
                            prefix.push(e);
                        }
                    }
                } else if name_low.contains(&q_leaf) {
                    for e in hits {
                        if in_scope(&e.rel_path) {
                            substr.push(e);
                        }
                    }
                }
            }
        }

        exact.sort_by(|a, b| {
            (a.name != q_leaf_orig)
                .cmp(&(b.name != q_leaf_orig))
                .then(
                    symbol_kind_rank(a.kind, query_is_type_like)
                        .cmp(&symbol_kind_rank(b.kind, query_is_type_like)),
                )
                .then(a.rel_path.matches('/').count().cmp(&b.rel_path.matches('/').count()))
                .then(a.rel_path.cmp(&b.rel_path))
                .then(a.line.cmp(&b.line))
        });
        prefix.sort_by(|a, b| {
            (!a.name.starts_with(q_leaf_orig))
                .cmp(&(!b.name.starts_with(q_leaf_orig)))
                .then(
                    symbol_kind_rank(a.kind, query_is_type_like)
                        .cmp(&symbol_kind_rank(b.kind, query_is_type_like)),
                )
                .then(a.name_lower.len().cmp(&b.name_lower.len()))
                .then(a.rel_path.matches('/').count().cmp(&b.rel_path.matches('/').count()))
                .then(a.rel_path.cmp(&b.rel_path))
                .then(a.line.cmp(&b.line))
        });
        substr.sort_by(|a, b| {
            (!a.name.contains(q_leaf_orig))
                .cmp(&(!b.name.contains(q_leaf_orig)))
                .then(
                    symbol_kind_rank(a.kind, query_is_type_like)
                        .cmp(&symbol_kind_rank(b.kind, query_is_type_like)),
                )
                .then(a.name_lower.len().cmp(&b.name_lower.len()))
                .then(a.rel_path.matches('/').count().cmp(&b.rel_path.matches('/').count()))
                .then(a.rel_path.cmp(&b.rel_path))
                .then(a.line.cmp(&b.line))
        });

        let build_tag = if was_cold {
            format!("built in {}ms", table.build_ms)
        } else {
            "cached".to_string()
        };
        let total_matches = exact.len() + prefix.len() + substr.len();
        if total_matches == 0 {
            return format!(
                "[no symbol definitions matching '{q_raw}' across {} indexed files ({} symbols, {build_tag})]",
                table.files.len(),
                table.total_symbols()
            );
        }

        let mut lines = Vec::with_capacity(cap.min(total_matches) + 2);
        lines.push(format!(
            "Symbol index ({} files, {} symbols, {build_tag}) — {} match(es) for '{q_raw}':",
            table.files.len(),
            table.total_symbols(),
            total_matches
        ));
        for e in exact.into_iter().chain(prefix).chain(substr).take(cap) {
            lines.push(format!("{}:{} [{}] {}", e.rel_path, e.line, e.kind, e.signature));
        }
        if total_matches > cap {
            lines.push(format!("... [truncated at {cap} of {total_matches} matches]"));
        }
        lines.join("\n")
    }

    /// Lists all indexed symbols in a single file (or files under a small directory) in <1 ms.
    pub fn list_file_symbols(&self, root: &Path, target: &Path, max_results: usize) -> String {
        let (key, _) = self.ensure_built(root);
        let cap = max_results.clamp(1, CAP_MAX_RESULTS);
        let norm_target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());

        let guard = self.tables.read();
        let Some(table) = guard.get(&key) else {
            return "[symbol index unavailable]".to_string();
        };

        if norm_target.is_file() {
            let entries = table
                .by_file
                .get(&norm_target)
                .cloned()
                .unwrap_or_else(|| index_single_file(&norm_target, &key));
            if entries.is_empty() {
                return format!("[no symbols extracted in {}]", display_rel(&norm_target, &key));
            }
            let total = entries.len();
            let mut lines = Vec::with_capacity(cap.min(total) + 2);
            lines.push(format!(
                "Symbols in {} ({total} total):",
                display_rel(&norm_target, &key)
            ));
            for e in entries.into_iter().take(cap) {
                lines.push(format!("  L{:<4} [{}] {}", e.line, e.kind, e.signature));
            }
            if total > cap {
                lines.push(format!("... [truncated at {cap} of {total} symbols]"));
            }
            return lines.join("\n");
        }

        let scope = normalize_scope_prefix(&display_rel(&norm_target, &key));
        let mut hits: Vec<&SymbolEntry> = table
            .by_file
            .values()
            .flatten()
            .filter(|e| scope.is_empty() || e.rel_path.starts_with(&scope))
            .collect();
        hits.sort_by(|a, b| a.rel_path.cmp(&b.rel_path).then(a.line.cmp(&b.line)));
        let total = hits.len();
        if total == 0 {
            return "[no symbols found in target scope]".to_string();
        }
        let mut lines = Vec::with_capacity(cap.min(total) + 2);
        lines.push(format!("Symbols under {} ({total} total):", display_rel(&norm_target, &key)));
        for e in hits.into_iter().take(cap) {
            lines.push(format!("{}:{} [{}] {}", e.rel_path, e.line, e.kind, e.signature));
        }
        if total > cap {
            lines.push(format!("... [truncated at {cap} of {total} symbols — pass query to narrow]"));
        }
        lines.join("\n")
    }

    /// Parallel word-boundary caller/reference lookup across indexed source files.
    pub fn find_callers(
        &self,
        root: &Path,
        symbol: &str,
        scope_prefix: Option<&str>,
        max_results: usize,
    ) -> String {
        let (key, _) = self.ensure_built(root);
        let cap = max_results.clamp(1, CAP_MAX_RESULTS);
        let raw = symbol.trim();
        let ident = raw
            .rsplit(|c| c == '.' || c == ':')
            .next()
            .unwrap_or(raw)
            .trim();
        if ident.is_empty() {
            return "[callers query cannot be empty]".to_string();
        }

        let scope = scope_prefix.map(normalize_scope_prefix);
        let files: Vec<PathBuf> = {
            let guard = self.tables.read();
            let Some(table) = guard.get(&key) else {
                return "[symbol index unavailable]".to_string();
            };
            table
                .files
                .iter()
                .filter(|f| match &scope {
                    Some(prefix) if !prefix.is_empty() => display_rel(f, &key).starts_with(prefix),
                    _ => true,
                })
                .cloned()
                .collect()
        };

        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8)
            .min(files.len().max(1));
        let chunk_size = (files.len() + workers - 1) / workers;
        let hit_counter = std::sync::atomic::AtomicUsize::new(0);
        let collect_cap = cap * 2;

        let chunks: Vec<Vec<(bool, String)>> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in files.chunks(chunk_size.max(1)) {
                let root_ref = &key;
                let hits_ref = &hit_counter;
                handles.push(s.spawn(move || {
                    let mut local = Vec::new();
                    for file in chunk {
                        if hits_ref.load(std::sync::atomic::Ordering::Relaxed) >= collect_cap {
                            break;
                        }
                        let Ok(raw_bytes) = std::fs::read(file) else {
                            continue;
                        };
                        if raw_bytes.len() as u64 > MAX_SOURCE_FILE_BYTES
                            || raw_bytes.iter().take(256).any(|&b| b == 0)
                        {
                            continue;
                        }
                        let Ok(text) = std::str::from_utf8(&raw_bytes) else {
                            continue;
                        };
                        if !text.contains(ident) {
                            continue;
                        }
                        let rel = display_rel(file, root_ref);
                        for (idx, line) in text.lines().enumerate() {
                            if !line.contains(ident) {
                                continue;
                            }
                            let trimmed = line.trim();
                            if trimmed.starts_with("//")
                                || trimmed.starts_with('#')
                                || trimmed.starts_with('*')
                                || trimmed.starts_with("/*")
                            {
                                continue;
                            }
                            if !contains_word_boundary(trimmed, ident) {
                                continue;
                            }
                            // Skip obvious definition lines when searching for callers.
                            if is_definition_line_for(trimmed, ident) {
                                continue;
                            }
                            let is_call = trimmed.contains(&format!("{ident}("))
                                || trimmed.contains(&format!(".{ident}"))
                                || trimmed.contains(&format!("::{ident}"));
                            let snippet = if trimmed.len() > 140 {
                                format!("{}...", &trimmed[..crate::tools::digest::floor_char_boundary(trimmed, 137)])
                            } else {
                                trimmed.to_string()
                            };
                            local.push((is_call, format!("{rel}:{}: {snippet}", idx + 1)));
                            if hits_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
                                >= collect_cap
                            {
                                break;
                            }
                        }
                    }
                    local
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });

        let mut call_sites = Vec::new();
        let mut refs = Vec::new();
        for batch in chunks {
            for (is_call, line) in batch {
                if is_call {
                    call_sites.push(line);
                } else {
                    refs.push(line);
                }
            }
        }
        call_sites.sort();
        refs.sort();

        let total = call_sites.len() + refs.len();
        if total == 0 {
            return format!("[no callers/references found for '{raw}']");
        }
        let mut lines = Vec::with_capacity(cap.min(total) + 2);
        lines.push(format!(
            "Callers/references for '{raw}' ({} direct call-site(s), {} other ref(s)):",
            call_sites.len(),
            refs.len()
        ));
        for line in call_sites.into_iter().chain(refs).take(cap) {
            lines.push(line);
        }
        if total > cap {
            lines.push(format!("... [truncated at {cap} matches]"));
        }
        lines.join("\n")
    }
}

fn build_workspace_table(root: &Path) -> WorkspaceTable {
    let t0 = Instant::now();
    let mut files = Vec::new();
    collect_source_files(root, MAX_INDEX_FILES, &mut files);

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8)
        .min(files.len().max(1));
    let chunk_size = (files.len() + workers - 1) / workers;

    let parsed_chunks: Vec<Vec<(PathBuf, Vec<SymbolEntry>)>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in files.chunks(chunk_size.max(1)) {
            handles.push(s.spawn(move || {
                let mut out = Vec::with_capacity(chunk.len());
                for file in chunk {
                    let syms = index_single_file(file, root);
                    out.push((file.clone(), syms));
                }
                out
            }));
        }
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    });

    let mut by_file = HashMap::with_capacity(files.len());
    for chunk in parsed_chunks {
        for (path, syms) in chunk {
            if !syms.is_empty() {
                by_file.insert(path, syms);
            }
        }
    }

    let mut table = WorkspaceTable {
        build_ms: t0.elapsed().as_millis() as u64,
        files,
        by_file,
        by_name_lower: HashMap::new(),
    };
    table.rebuild_name_map();
    table
}

pub fn is_indexable_source(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "rs" | "zig"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "hpp"
            | "cu"
            | "cuh"
            | "go"
    )
}

fn collect_source_files(dir: &Path, limit: usize, out: &mut Vec<PathBuf>) {
    if out.len() >= limit {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if matches!(
                name.as_str(),
                ".git"
                    | "node_modules"
                    | "target"
                    | "dist"
                    | ".cargo"
                    | "tmp"
                    | ".zig-cache"
                    | "zig-out"
                    | ".tmpnvcc"
                    | "__pycache__"
                    | ".venv"
                    | "venv"
                    | ".next"
                    | ".cache"
                    | ".idea"
                    | ".vscode"
            ) {
                continue;
            }
            subdirs.push(path);
        } else if ft.is_file() && is_indexable_source(&path) {
            out.push(path);
            if out.len() >= limit {
                return;
            }
        }
    }
    for sub in subdirs {
        if out.len() >= limit {
            break;
        }
        collect_source_files(&sub, limit, out);
    }
}

fn index_single_file(file: &Path, root: &Path) -> Vec<SymbolEntry> {
    let Ok(raw) = std::fs::read(file) else {
        return Vec::new();
    };
    if raw.len() as u64 > MAX_SOURCE_FILE_BYTES || raw.iter().take(256).any(|&b| b == 0) {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(&raw) else {
        return Vec::new();
    };
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let rel = display_rel(file, root);
    let mut out = Vec::new();

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('#')
            || trimmed.starts_with('*')
            || trimmed.starts_with("/*")
        {
            continue;
        }
        if let Some((kind, name)) = extract_line_symbol(&ext, trimmed) {
            let sig = compact_signature(trimmed);
            out.push(SymbolEntry {
                rel_path: rel.clone(),
                name_lower: name.to_ascii_lowercase(),
                name,
                kind,
                line: idx + 1,
                signature: sig,
            });
        }
    }
    out
}

fn compact_signature(trimmed: &str) -> String {
    let clean = trimmed
        .trim_end_matches('{')
        .trim_end_matches(';')
        .trim();
    if clean.len() <= 120 {
        clean.to_string()
    } else {
        format!(
            "{}...",
            &clean[..crate::tools::digest::floor_char_boundary(clean, 117)]
        )
    }
}

fn take_ident(s: &str) -> Option<String> {
    let ident: String = s
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() || ident.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        None
    } else {
        Some(ident)
    }
}

fn strip_rust_vis(mut s: &str) -> &str {
    if let Some(rest) = s.strip_prefix("pub(") {
        if let Some(close) = rest.find(')') {
            s = rest[close + 1..].trim_start();
        }
    } else if let Some(rest) = s.strip_prefix("pub ") {
        s = rest.trim_start();
    }
    for kw in ["default ", "async ", "unsafe ", "const ", "extern \"C\" ", "extern "] {
        if let Some(rest) = s.strip_prefix(kw) {
            s = rest.trim_start();
        }
    }
    s
}

fn extract_line_symbol(ext: &str, trimmed: &str) -> Option<(&'static str, String)> {
    match ext {
        "rs" => {
            let s = strip_rust_vis(trimmed);
            if let Some(rest) = s.strip_prefix("fn ") {
                return take_ident(rest).map(|n| ("fn", n));
            }
            if let Some(rest) = s.strip_prefix("struct ") {
                return take_ident(rest).map(|n| ("struct", n));
            }
            if let Some(rest) = s.strip_prefix("enum ") {
                return take_ident(rest).map(|n| ("enum", n));
            }
            if let Some(rest) = s.strip_prefix("trait ") {
                return take_ident(rest).map(|n| ("trait", n));
            }
            if let Some(rest) = s.strip_prefix("type ") {
                return take_ident(rest).map(|n| ("type", n));
            }
            if let Some(rest) = s.strip_prefix("mod ") {
                return take_ident(rest).map(|n| ("mod", n));
            }
            if let Some(rest) = s.strip_prefix("macro_rules! ") {
                return take_ident(rest).map(|n| ("macro", n));
            }
            if let Some(rest) = s.strip_prefix("impl") {
                if rest.starts_with(' ') || rest.starts_with('<') {
                    // Extract target type name (last ident before '{' or 'where' or 'for')
                    let head = rest.split('{').next().unwrap_or(rest).split(" where ").next().unwrap_or(rest);
                    let target = head.rsplit(" for ").next().unwrap_or(head);
                    let clean_target = target.split('<').next().unwrap_or(target).trim();
                    let name = clean_target.rsplit("::").next().unwrap_or(clean_target);
                    return take_ident(name).map(|n| ("impl", n));
                }
            }
            None
        }
        "zig" => {
            let mut s = trimmed;
            for kw in ["pub ", "export ", "extern ", "inline ", "noinline "] {
                if let Some(rest) = s.strip_prefix(kw) {
                    s = rest.trim_start();
                }
            }
            if let Some(rest) = s.strip_prefix("fn ") {
                return take_ident(rest).map(|n| ("fn", n));
            }
            if let Some(rest) = s.strip_prefix("const ") {
                if let Some(name) = take_ident(rest) {
                    if rest.contains("= struct")
                        || rest.contains("= packed struct")
                        || rest.contains("= extern struct")
                    {
                        return Some(("struct", name));
                    }
                    if rest.contains("= enum") {
                        return Some(("enum", name));
                    }
                    if rest.contains("= union") {
                        return Some(("union", name));
                    }
                    if rest.contains("= error{") || rest.contains("= error {") {
                        return Some(("error", name));
                    }
                }
            }
            if let Some(rest) = s.strip_prefix("test \"") {
                if let Some(end) = rest.find('"') {
                    let name = rest[..end].trim();
                    if !name.is_empty() {
                        return Some(("test", name.to_string()));
                    }
                }
            }
            None
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            let mut s = trimmed;
            for kw in ["export ", "default ", "declare ", "async ", "abstract "] {
                if let Some(rest) = s.strip_prefix(kw) {
                    s = rest.trim_start();
                }
            }
            if let Some(rest) = s.strip_prefix("function ") {
                return take_ident(rest).map(|n| ("fn", n));
            }
            if let Some(rest) = s.strip_prefix("class ") {
                return take_ident(rest).map(|n| ("class", n));
            }
            if let Some(rest) = s.strip_prefix("interface ") {
                return take_ident(rest).map(|n| ("interface", n));
            }
            if let Some(rest) = s.strip_prefix("type ") {
                return take_ident(rest).map(|n| ("type", n));
            }
            if let Some(rest) = s.strip_prefix("enum ") {
                return take_ident(rest).map(|n| ("enum", n));
            }
            if trimmed.starts_with("export const ") || trimmed.starts_with("export let ") {
                let rest = trimmed
                    .trim_start_matches("export const ")
                    .trim_start_matches("export let ");
                return take_ident(rest).map(|n| ("const", n));
            }
            None
        }
        "py" => {
            let s = trimmed.strip_prefix("async ").unwrap_or(trimmed);
            if let Some(rest) = s.strip_prefix("def ") {
                return take_ident(rest).map(|n| ("fn", n));
            }
            if let Some(rest) = s.strip_prefix("class ") {
                return take_ident(rest).map(|n| ("class", n));
            }
            None
        }
        "c" | "h" | "cc" | "cpp" | "hpp" | "cu" | "cuh" => {
            let mut s = trimmed;
            for kw in [
                "__global__ ",
                "__device__ ",
                "__host__ ",
                "__forceinline__ ",
                "__noinline__ ",
                "static ",
                "inline ",
                "extern \"C\" ",
            ] {
                while let Some(rest) = s.strip_prefix(kw) {
                    s = rest.trim_start();
                }
            }
            if let Some(rest) = s.strip_prefix("struct ") {
                return take_ident(rest).map(|n| ("struct", n));
            }
            if let Some(rest) = s.strip_prefix("class ") {
                return take_ident(rest).map(|n| ("class", n));
            }
            if let Some(rest) = s.strip_prefix("enum ") {
                let rest = rest.strip_prefix("class ").unwrap_or(rest);
                return take_ident(rest).map(|n| ("enum", n));
            }
            if let Some(rest) = s.strip_prefix("namespace ") {
                return take_ident(rest).map(|n| ("namespace", n));
            }
            if trimmed.contains("__global__") || trimmed.contains("__device__") {
                if let Some(paren) = s.find('(') {
                    let before = s[..paren].trim_end();
                    let name = before.rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("");
                    if !name.is_empty() {
                        return Some(("kernel", name.to_string()));
                    }
                }
            }
            None
        }
        "go" => {
            if let Some(rest) = trimmed.strip_prefix("func ") {
                let rest = if let Some(after_recv) = rest.strip_prefix('(') {
                    after_recv.split_once(')').map(|(_, r)| r.trim_start()).unwrap_or(rest)
                } else {
                    rest
                };
                return take_ident(rest).map(|n| ("fn", n));
            }
            if let Some(rest) = trimmed.strip_prefix("type ") {
                return take_ident(rest).map(|n| ("type", n));
            }
            None
        }
        _ => None,
    }
}

fn contains_word_boundary(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    for (idx, _) in haystack.match_indices(needle) {
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let after_ok = idx + nlen >= bytes.len() || !is_ident_byte(bytes[idx + nlen]);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_definition_line_for(trimmed: &str, ident: &str) -> bool {
    for kw in ["fn ", "def ", "function ", "struct ", "enum ", "trait ", "class ", "interface ", "type "] {
        if trimmed.contains(&format!("{kw}{ident}")) {
            return true;
        }
    }
    false
}

fn display_rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

fn normalize_scope_prefix(rel: &str) -> String {
    let clean = rel.replace('\\', "/").trim_matches('/').to_string();
    if clean.is_empty() || clean == "." {
        String::new()
    } else {
        format!("{clean}/")
    }
}

fn symbol_kind_rank(kind: &str, prefer_types: bool) -> u8 {
    let is_type = matches!(
        kind,
        "struct" | "enum" | "trait" | "interface" | "class" | "union" | "type"
    );
    let is_fn = matches!(kind, "fn" | "method");
    if prefer_types {
        if is_type {
            0
        } else if is_fn {
            1
        } else {
            2
        }
    } else if is_fn {
        0
    } else if is_type {
        1
    } else {
        2
    }
}

pub fn default_symbol_max_results() -> usize {
    DEFAULT_MAX_RESULTS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_index_extracts_rust_zig_ts_finds_callers_and_refreshes_incrementally() {
        let dir = std::env::temp_dir().join(format!("bw-agent-sym-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("zig")).unwrap();

        let rs_file = dir.join("src/engine.rs");
        std::fs::write(
            &rs_file,
            "pub struct EngineHost {\n    port: u16,\n}\n\npub async fn open_engine(port: u16) -> bool {\n    port > 0\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/main.rs"),
            "fn main() {\n    let _ = open_engine(8080);\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("zig/kv.zig"),
            "pub const KvPool = struct { cap: usize };\npub fn leaseSlot(pool: *KvPool) void {}\ntest \"lease basic\" {}\n",
        )
        .unwrap();

        let idx = SymbolIndex::new();
        let def_hit = idx.query_definitions(&dir, "open_engine", None, 20);
        assert!(def_hit.contains("src/engine.rs:5 [fn] pub async fn open_engine"), "{def_hit}");

        let zig_hit = idx.query_definitions(&dir, "KvPool", None, 20);
        assert!(zig_hit.contains("zig/kv.zig:1 [struct]"), "{zig_hit}");
        assert!(zig_hit.contains("cached"), "warm query should say cached: {zig_hit}");

        // CUDA __device__ __forceinline__ extraction
        let cu_file = dir.join("zig/argmax.cu");
        std::fs::write(
            &cu_file,
            "__device__ __forceinline__ int tf_max_warp(int x) { return x; }\n__global__ void tf_argmax_kernel(float* out) {}\n",
        )
        .unwrap();
        idx.refresh_file(&dir, &cu_file);
        let cu_list = idx.list_file_symbols(&dir, &cu_file, 20);
        assert!(cu_list.contains("tf_max_warp"), "{cu_list}");
        assert!(cu_list.contains("tf_argmax_kernel"), "{cu_list}");

        let callers = idx.find_callers(&dir, "open_engine", None, 20);
        assert!(callers.contains("src/main.rs:2:"), "{callers}");
        assert!(!callers.contains("src/engine.rs:5:"), "should exclude def line: {callers}");

        // Incremental refresh after edit
        std::fs::write(
            &rs_file,
            "pub struct EngineHost {}\npub fn launch_fast_slot() {}\n",
        )
        .unwrap();
        idx.refresh_file(&dir, &rs_file);
        let refreshed = idx.query_definitions(&dir, "launch_fast_slot", None, 20);
        assert!(refreshed.contains("src/engine.rs:2 [fn]"), "{refreshed}");
        let gone = idx.query_definitions(&dir, "open_engine", None, 20);
        assert!(gone.contains("no symbol definitions"), "{gone}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_definitions_ranks_exact_case_type_above_lowercase_script_symbol() {
        let dir = std::env::temp_dir().join(format!("bw-agent-sym-rank-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("zig")).unwrap();
        std::fs::write(dir.join("a_helper.py"), "def evented():\n    pass\n").unwrap();
        std::fs::write(
            dir.join("zig/evented.zig"),
            "pub const Evented = struct {};\n",
        )
        .unwrap();

        let idx = SymbolIndex::new();
        let out = idx.query_definitions(&dir, "Evented", None, 10);
        let first_hit = out.lines().nth(1).unwrap_or("");
        assert!(
            first_hit.starts_with("zig/evented.zig:1 [struct]"),
            "expected zig/evented.zig first, got:\n{out}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
