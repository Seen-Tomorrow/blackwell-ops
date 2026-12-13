//! Lightweight in-process MCP (Streamable HTTP) filesystem/search tools for the
//! embedded Codex harness:
//! - `read_file`    — BOM/UTF-16 aware reader with optional `compact` log folding + RAM cache
//! - `grep_search`  — Bundled ripgrep search with optional `counts_only` (`rg -c`)
//! - `find_files`   — Bundled ripgrep file listing
//! - `code_outline` — Multi-language symbol/heading extractor (file or directory)
//! - `fs_batch`     — Parallel read-only batch (`read`/`grep`/`find`/`outline`) under a shared budget
//!
//! Mounted at `POST /mcp` on the existing local Seat Router (`127.0.0.1:{port}`).
//! Eliminates Windows PowerShell quoting friction for local models.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use crate::digest::{self, BatchEntry, CodeFenceState};

const MAX_READ_LINES: usize = 400;
const MAX_READ_BYTES: usize = 32 * 1024;
const MAX_FILE_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_GREP_MATCHES_DEFAULT: usize = 100;
const MAX_GREP_MATCHES_CAP: usize = 200;
const MAX_GREP_COLUMNS: &str = "1000";
const MAX_FIND_FILES_DEFAULT: usize = 200;
const MAX_FIND_FILES_CAP: usize = 500;
const MAX_OUTLINE_LINES_DEFAULT: usize = 200;
const MAX_OUTLINE_LINES_CAP: usize = 500;
const MAX_OUTLINE_DIR_FILES: usize = 120;
const MAX_OUTLINE_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FS_BATCH_OPS: usize = 16;
const DEFAULT_FS_BATCH_BUDGET: usize = 32_000;
const MAX_FS_BATCH_BUDGET: usize = 64_000;

const FILE_CACHE_MAX_ENTRIES: usize = 512;
const FILE_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolsConfig {
    pub fs: bool,
    pub win: bool,
    pub net: bool,
    pub web: bool,
    pub elevated: bool,
    pub read_only: bool,
    pub brave_api_key: Option<String>,
}

impl Default for McpToolsConfig {
    fn default() -> Self {
        Self {
            fs: true,
            win: true,
            net: true,
            web: true,
            elevated: false,
            read_only: false,
            brave_api_key: None,
        }
    }
}

pub(crate) fn resolve_root_for_win(
    args: &Value,
    default_root: Option<&Path>,
) -> Result<PathBuf, String> {
    effective_workspace_root(args, default_root)
}

pub(crate) fn resolve_path_for_win(raw_path: &str, root: &Path) -> Result<PathBuf, String> {
    resolve_target_path(raw_path, root, true)
}

// ---------------------------------------------------------------------------
// Mtime-verified 32 MiB LRU RAM read cache (no open directory handles)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CachedTextFile {
    len: u64,
    modified: SystemTime,
    text: Arc<String>,
    encoding_note: Option<&'static str>,
    last_used: Instant,
}

#[derive(Default)]
struct FileReadCache {
    entries: HashMap<PathBuf, CachedTextFile>,
    total_bytes: usize,
}

impl FileReadCache {
    fn get_if_fresh(&mut self, path: &Path, len: u64, modified: SystemTime) -> Option<(Arc<String>, Option<&'static str>)> {
        if let Some(entry) = self.entries.get_mut(path) {
            if entry.len == len && entry.modified == modified {
                entry.last_used = Instant::now();
                return Some((entry.text.clone(), entry.encoding_note));
            }
        }
        None
    }

    fn insert(
        &mut self,
        path: PathBuf,
        len: u64,
        modified: SystemTime,
        text: Arc<String>,
        encoding_note: Option<&'static str>,
    ) {
        let size = text.len();
        if size > 4 * 1024 * 1024 {
            return;
        }
        if let Some(old) = self.entries.remove(&path) {
            self.total_bytes = self.total_bytes.saturating_sub(old.text.len());
        }
        while (self.entries.len() >= FILE_CACHE_MAX_ENTRIES
            || self.total_bytes + size > FILE_CACHE_MAX_BYTES)
            && !self.entries.is_empty()
        {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                if let Some(rem) = self.entries.remove(&k) {
                    self.total_bytes = self.total_bytes.saturating_sub(rem.text.len());
                }
            } else {
                break;
            }
        }
        self.total_bytes += size;
        self.entries.insert(
            path,
            CachedTextFile {
                len,
                modified,
                text,
                encoding_note,
                last_used: Instant::now(),
            },
        );
    }
}

static FILE_CACHE: OnceLock<Mutex<FileReadCache>> = OnceLock::new();

fn read_text_file_cached(
    resolved: &Path,
    max_bytes: u64,
) -> Result<(Arc<String>, Option<&'static str>), String> {
    let meta = std::fs::metadata(resolved).map_err(|e| format!("{e}"))?;
    if meta.is_dir() {
        return Err("path is a directory".to_string());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "file size ({} bytes) exceeds {} MiB limit",
            meta.len(),
            max_bytes / (1024 * 1024)
        ));
    }
    let mtime = meta.modified().ok();
    if let Some(mt) = mtime {
        if let Ok(mut guard) = FILE_CACHE.get_or_init(|| Mutex::new(FileReadCache::default())).lock() {
            if let Some(hit) = guard.get_if_fresh(resolved, meta.len(), mt) {
                return Ok(hit);
            }
        }
    }

    let mut file = std::fs::File::open(resolved).map_err(|e| format!("{e}"))?;
    let mut bytes = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    file.read_to_end(&mut bytes).map_err(|e| format!("{e}"))?;

    let (decoded, note) = decode_text_bytes(&bytes);
    let arc = Arc::new(decoded);
    if let Some(mt) = mtime {
        if let Ok(mut guard) = FILE_CACHE.get_or_init(|| Mutex::new(FileReadCache::default())).lock() {
            guard.insert(resolved.to_path_buf(), meta.len(), mt, arc.clone(), note);
        }
    }
    Ok((arc, note))
}

fn resolve_rg_binary() -> (PathBuf, bool) {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("bin").join("rg.exe");
            if bundled.is_file() {
                return (bundled, true);
            }
        }
    }
    (PathBuf::from("rg"), false)
}

#[cfg(windows)]
fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn apply_no_window(_cmd: &mut Command) {}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "read_file",
            "description": "Read a text file with 1-based line numbers (mtime-verified RAM cache). Supports UTF-8 (strips BOM), UTF-16LE/BE (with BOM), lossy UTF-8 fallback, and LF/CRLF/lone-CR line endings. Set compact=true to strip ANSI escapes and fold repetitive build/log lines. Capped at 400 lines and 32 KB per call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or workspace-relative file path" },
                    "root": { "type": "string", "description": "Optional explicit workspace root for resolving relative paths" },
                    "start_line": { "type": "integer", "minimum": 1, "description": "1-based inclusive start line (default 1)" },
                    "end_line": { "type": "integer", "minimum": 1, "description": "1-based inclusive end line (must be >= start_line)" },
                    "compact": { "type": "boolean", "description": "Strip ANSI escapes and fold repetitive build/log lines (default false)" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "grep_search",
            "description": "Fast regex search via bundled ripgrep (--crlf, --no-config, --max-columns 1000). Set counts_only=true for compact per-file match counts (rg -c). Respects .gitignore and skips hidden files unless hidden/no_ignore are true. Default max_results=100 (cap 200).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regex (or literal when fixed_strings=true) pattern to search for" },
                    "path": { "type": "string", "description": "Directory or file path to search (default '.')" },
                    "root": { "type": "string", "description": "Optional explicit workspace root for resolving relative paths" },
                    "glob": { "type": "string", "description": "Optional file glob filter, e.g. '*.ts' or 'src/**/*.rs'" },
                    "glob_case_insensitive": { "type": "boolean", "description": "Case-insensitive glob matching (default true on Windows)" },
                    "case_insensitive": { "type": "boolean", "description": "Case-insensitive pattern search (default false)" },
                    "fixed_strings": { "type": "boolean", "description": "Treat pattern as literal string (-F, default false)" },
                    "word_regexp": { "type": "boolean", "description": "Match whole words only (-w, default false)" },
                    "multiline": { "type": "boolean", "description": "Enable multiline matching (--multiline --multiline-dotall, default false)" },
                    "pcre2": { "type": "boolean", "description": "Enable PCRE2 engine for lookarounds/backreferences (--pcre2, default false)" },
                    "counts_only": { "type": "boolean", "description": "Return compact file:count summary instead of matching lines (default false)" },
                    "hidden": { "type": "boolean", "description": "Search hidden files and directories (--hidden, default false)" },
                    "no_ignore": { "type": "boolean", "description": "Ignore .gitignore/.ignore files (--no-ignore, default false)" },
                    "follow": { "type": "boolean", "description": "Follow symlinks/junctions (--follow, default false)" },
                    "text": { "type": "boolean", "description": "Search binary files as text (--text, default false)" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum matching lines or files (default 100, cap 200)" }
                },
                "required": ["pattern"]
            }
        },
        {
            "name": "find_files",
            "description": "List files via bundled ripgrep (--files --no-config). Respects .gitignore and skips hidden files unless hidden/no_ignore are true. Default max_results=200 (cap 500).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Root directory or file path to search (default '.')" },
                    "root": { "type": "string", "description": "Optional explicit workspace root for resolving relative paths" },
                    "glob": { "type": "string", "description": "Optional glob filter, e.g. '*.tsx' or '*theme*'" },
                    "glob_case_insensitive": { "type": "boolean", "description": "Case-insensitive glob matching (default true on Windows)" },
                    "hidden": { "type": "boolean", "description": "Include hidden files and directories (--hidden, default false)" },
                    "no_ignore": { "type": "boolean", "description": "Ignore .gitignore/.ignore files (--no-ignore, default false)" },
                    "follow": { "type": "boolean", "description": "Follow symlinks/junctions (--follow, default false)" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum files to return (default 200, cap 500)" }
                }
            }
        },
        {
            "name": "code_outline",
            "description": "Extract compact symbol/heading outlines (file:line: declaration) for Rust, TS/JS/TSX, Python, Go, C/C++/CUDA, C#, Java, PowerShell, Markdown, TOML, and CSS. Works on a single file or a directory (respecting .gitignore). Use before read_file to map large files in ~1 KB.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File or directory path (default '.')" },
                    "root": { "type": "string", "description": "Optional explicit workspace root for resolving relative paths" },
                    "glob": { "type": "string", "description": "Optional file glob when path is a directory (e.g. '*.rs', 'src/**/*.ts')" },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on matched declarations" },
                    "max_lines": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum outline entries to return (default 200, cap 500)" }
                }
            }
        },
        {
            "name": "fs_batch",
            "description": "Execute 1 to 16 read-only filesystem operations (`read`, `grep`, `find`, `outline`) in parallel in a single call, enforcing a shared byte budget (default 32000 B, cap 64000 B) so multi-file exploration takes 1 turn instead of many.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "description": "List of 1 to 16 read-only operations to run concurrently",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": { "type": "string", "enum": ["read", "grep", "find", "outline"], "description": "Operation kind" },
                                "path": { "type": "string", "description": "File or directory path" },
                                "pattern": { "type": "string", "description": "Search pattern (required for op='grep')" },
                                "glob": { "type": "string", "description": "Optional glob filter (grep/find/outline)" },
                                "filter": { "type": "string", "description": "Optional declaration filter (outline)" },
                                "start_line": { "type": "integer", "minimum": 1, "description": "Start line (read)" },
                                "end_line": { "type": "integer", "minimum": 1, "description": "End line (read)" },
                                "case_insensitive": { "type": "boolean", "description": "Case-insensitive grep" },
                                "fixed_strings": { "type": "boolean", "description": "Literal grep (-F)" },
                                "counts_only": { "type": "boolean", "description": "Per-file match counts (grep)" },
                                "compact": { "type": "boolean", "description": "Compact log folding (read)" },
                                "max_results": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Per-op line/result limit" }
                            },
                            "required": ["op"]
                        }
                    },
                    "root": { "type": "string", "description": "Optional explicit workspace root for all ops" },
                    "max_output_bytes": { "type": "integer", "minimum": 1000, "maximum": 64000, "description": "Shared response byte budget across all ops (default 32000, cap 64000)" }
                },
                "required": ["ops"]
            }
        }
    ])
}

fn parse_optional_usize(
    args: &Value,
    key: &str,
    min: usize,
    max: usize,
) -> Result<Option<usize>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_u64() else {
        return Err(format!(
            "invalid integer argument '{key}': expected positive integer in {min}..={max}, got {val}"
        ));
    };
    let n_usize = usize::try_from(n).map_err(|_| format!("argument '{key}' out of range"))?;
    if n_usize < min || n_usize > max {
        return Err(format!(
            "argument '{key}' out of range: got {n_usize}, expected {min}..={max}"
        ));
    }
    Ok(Some(n_usize))
}

fn parse_optional_bool(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    let Some(val) = args.get(key) else {
        return Ok(default);
    };
    if val.is_null() {
        return Ok(default);
    }
    val.as_bool()
        .ok_or_else(|| format!("invalid boolean argument '{key}': expected true/false, got {val}"))
}

fn strip_outer_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn expand_env_and_tilde(raw: &str) -> String {
    let mut s = raw.to_string();
    if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
        if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
            let rest = &s[1..];
            s = format!("{home}{rest}");
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let mut var = String::new();
            let mut closed = false;
            while let Some(&nc) = chars.peek() {
                chars.next();
                if nc == '%' {
                    closed = true;
                    break;
                }
                var.push(nc);
            }
            if closed && !var.is_empty() {
                if let Ok(val) = std::env::var(&var) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(&var);
                    out.push('%');
                }
            } else {
                out.push('%');
                out.push_str(&var);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn effective_workspace_root(args: &Value, default_root: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(root_val) = args.get("root") {
        if !root_val.is_null() {
            let root_str = root_val
                .as_str()
                .ok_or_else(|| format!("invalid string argument 'root': got {root_val}"))?;
            let cleaned = strip_outer_quotes(root_str);
            if cleaned.is_empty() {
                return Err("argument 'root' must not be empty".to_string());
            }
            let expanded = expand_env_and_tilde(cleaned);
            let p = PathBuf::from(expanded);
            if p.is_absolute() {
                return Ok(p);
            }
            if let Some(base) = default_root {
                return Ok(base.join(p));
            }
            return Ok(p);
        }
    }
    if let Some(root) = default_root {
        return Ok(root.to_path_buf());
    }
    std::env::current_dir().map_err(|e| format!("failed to determine working directory: {e}"))
}

fn resolve_target_path(
    raw_path: &str,
    effective_root: &Path,
    strip_file_trailing_sep: bool,
) -> Result<PathBuf, String> {
    let cleaned = strip_outer_quotes(raw_path);
    if cleaned.is_empty() {
        return Err("argument 'path' must not be empty or whitespace".to_string());
    }
    let mut expanded = expand_env_and_tilde(cleaned);
    if strip_file_trailing_sep && expanded.len() > 3 {
        while expanded.ends_with('/') || expanded.ends_with('\\') {
            if expanded.len() <= 3 && expanded.as_bytes().get(1) == Some(&b':') {
                break;
            }
            expanded.pop();
        }
    }
    let p = PathBuf::from(&expanded);
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(effective_root.join(p))
    }
}

fn decode_text_bytes(bytes: &[u8]) -> (String, Option<&'static str>) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return match std::str::from_utf8(rest) {
            Ok(s) => (s.to_string(), None),
            Err(_) => (
                String::from_utf8_lossy(rest).into_owned(),
                Some("decoded with UTF-8 lossy fallback"),
            ),
        };
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return (String::from_utf16_lossy(&units), None);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return (String::from_utf16_lossy(&units), None);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_string(), None),
        Err(_) => (
            String::from_utf8_lossy(bytes).into_owned(),
            Some("decoded with UTF-8 lossy fallback"),
        ),
    }
}

/// Splits on CRLF (`\r\n`), LF (`\n`), and lone CR (`\r`).
fn split_lines_all_endings(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let bytes = s.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push(&s[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                lines.push(&s[start..i]);
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 2;
                } else {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        lines.push(&s[start..]);
    }
    lines
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn run_read_file(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing required string argument 'path'".to_string())?;
    let root = effective_workspace_root(args, default_root)?;
    let resolved = resolve_target_path(raw_path, &root, true)?;

    let start_line = parse_optional_usize(args, "start_line", 1, usize::MAX)?.unwrap_or(1);
    let requested_end = parse_optional_usize(args, "end_line", 1, usize::MAX)?;
    let compact = parse_optional_bool(args, "compact", false)?;
    if let Some(end) = requested_end {
        if end < start_line {
            return Err(format!(
                "invalid line range: end_line ({end}) < start_line ({start_line})"
            ));
        }
    }

    let (decoded_arc, encoding_note) = read_text_file_cached(&resolved, MAX_FILE_READ_BYTES)
        .map_err(|e| {
            if e == "path is a directory" {
                format!(
                    "read_file '{raw_path}' failed: path is a directory, use find_files instead (resolved: {}, root: {})",
                    resolved.display(),
                    root.display()
                )
            } else {
                format!(
                    "read_file '{raw_path}' failed: {e} (resolved: {}, root: {})",
                    resolved.display(),
                    root.display()
                )
            }
        })?;

    let compacted_owned: String;
    let source_text: &str = if compact {
        compacted_owned = digest::compact_log(decoded_arc.as_str());
        &compacted_owned
    } else {
        decoded_arc.as_str()
    };

    let lines = split_lines_all_endings(source_text);
    let total = lines.len();
    if total == 0 {
        return Ok(format!("[{raw_path}: empty file]"));
    }
    if start_line > total {
        return Ok(format!(
            "[{raw_path}: start_line {start_line} exceeds file length ({total} lines)]"
        ));
    }

    let end_line = requested_end
        .unwrap_or(total)
        .min(total)
        .min(start_line.saturating_add(MAX_READ_LINES - 1));
    let count = end_line.saturating_sub(start_line).saturating_add(1);

    let mut out = String::new();
    let mut shown_end = start_line - 1;
    let mut truncated_single_line = false;

    for (idx, line) in lines.iter().enumerate().skip(start_line - 1).take(count) {
        let formatted = format!("{}: {}\n", idx + 1, line);
        if out.len() + formatted.len() > MAX_READ_BYTES {
            if out.is_empty() {
                let prefix = format!("{}: ", idx + 1);
                let avail = MAX_READ_BYTES.saturating_sub(prefix.len());
                out.push_str(&prefix);
                out.push_str(truncate_utf8(line, avail));
                out.push_str("\n[line truncated at 32 KB]");
                shown_end = idx + 1;
                truncated_single_line = true;
            }
            break;
        }
        out.push_str(&formatted);
        shown_end = idx + 1;
    }

    if let Some(note) = encoding_note {
        out.push_str(&format!("\n[note: {note}]"));
    }
    if shown_end < total && !truncated_single_line {
        out.push_str(&format!(
            "\n[showing lines {start_line}-{shown_end} of {total}; pass start_line/end_line to read more]"
        ));
    }
    Ok(out)
}

fn normalize_glob(raw: &str) -> String {
    raw.replace('\\', "/")
}

struct StreamedRgResult {
    lines: Vec<String>,
    truncated: bool,
    stderr: String,
    exit_code: Option<i32>,
    success: bool,
}

fn run_rg_streamed(
    mut cmd: Command,
    max_lines: usize,
) -> Result<StreamedRgResult, String> {
    apply_no_window(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("rg failed to spawn: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "rg stdout unavailable".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "rg stderr unavailable".to_string())?;

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let mut reader = BufReader::new(stderr);
        let _ = reader.read_to_string(&mut buf);
        buf
    });

    let mut lines = Vec::with_capacity(max_lines.min(256));
    let mut truncated = false;
    let reader = BufReader::new(stdout);
    for line_res in reader.lines() {
        let Ok(line) = line_res else { break };
        if lines.len() < max_lines {
            lines.push(line);
        } else {
            truncated = true;
            let _ = child.kill();
            break;
        }
    }

    let status = child
        .wait()
        .map_err(|e| format!("rg wait failed: {e}"))?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    Ok(StreamedRgResult {
        lines,
        truncated,
        stderr: stderr_text.trim().to_string(),
        exit_code: status.code(),
        success: status.success(),
    })
}

fn run_grep_search(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required non-empty string argument 'pattern'".to_string())?;

    let root = effective_workspace_root(args, default_root)?;
    let raw_path = match args.get("path") {
        None | Some(Value::Null) => ".",
        Some(v) => v
            .as_str()
            .ok_or_else(|| format!("invalid string argument 'path': got {v}"))?,
    };
    let resolved = resolve_target_path(raw_path, &root, false)?;

    let glob = match args.get("glob") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| format!("invalid string argument 'glob': got {v}"))?,
        ),
    };
    let glob_ci = parse_optional_bool(args, "glob_case_insensitive", cfg!(windows))?;
    let case_insensitive = parse_optional_bool(args, "case_insensitive", false)?;
    let fixed_strings = parse_optional_bool(args, "fixed_strings", false)?;
    let word_regexp = parse_optional_bool(args, "word_regexp", false)?;
    let multiline = parse_optional_bool(args, "multiline", false)?;
    let pcre2 = parse_optional_bool(args, "pcre2", false)?;
    let counts_only = parse_optional_bool(args, "counts_only", false)?;
    let hidden = parse_optional_bool(args, "hidden", false)?;
    let no_ignore = parse_optional_bool(args, "no_ignore", false)?;
    let follow = parse_optional_bool(args, "follow", false)?;
    let text_mode = parse_optional_bool(args, "text", false)?;
    let max_results =
        parse_optional_usize(args, "max_results", 1, MAX_GREP_MATCHES_CAP)?
            .unwrap_or(MAX_GREP_MATCHES_DEFAULT);

    let (rg_bin, _is_bundled) = resolve_rg_binary();
    let mut cmd = Command::new(rg_bin);
    if counts_only {
        cmd.args(["--count", "--color=never", "--crlf", "--no-config"]);
    } else {
        cmd.args([
            "-n",
            "--no-heading",
            "--color=never",
            "--crlf",
            "--no-config",
            "--max-columns",
            MAX_GREP_COLUMNS,
            "--max-columns-preview",
        ]);
    }
    if case_insensitive {
        cmd.arg("-i");
    }
    if fixed_strings {
        cmd.arg("-F");
    }
    if word_regexp {
        cmd.arg("-w");
    }
    if multiline {
        cmd.args(["--multiline", "--multiline-dotall"]);
    }
    if pcre2 {
        cmd.arg("--pcre2");
    }
    if hidden {
        cmd.arg("--hidden");
    }
    if no_ignore {
        cmd.arg("--no-ignore");
    }
    if follow {
        cmd.arg("--follow");
    }
    if text_mode {
        cmd.arg("--text");
    }
    if glob_ci {
        cmd.arg("--glob-case-insensitive");
    }
    if let Some(g) = glob.filter(|s| !s.trim().is_empty()) {
        cmd.args(["-g", &normalize_glob(g)]);
    }
    cmd.arg("--").arg(pattern).arg(&resolved);

    let res = run_rg_streamed(cmd, max_results)?;
    if res.lines.is_empty() {
        if !res.stderr.is_empty() && res.exit_code != Some(1) {
            return Err(format!(
                "{} (resolved: {}, root: {})",
                res.stderr,
                resolved.display(),
                root.display()
            ));
        }
        if !res.success && res.exit_code != Some(1) {
            return Err(format!(
                "rg exited with code {:?} (resolved: {}, root: {})",
                res.exit_code,
                resolved.display(),
                root.display()
            ));
        }
        return Ok("[no matches]".to_string());
    }

    let mut out = res.lines.join("\n");
    if res.truncated {
        out.push_str(&format!(
            "\n[truncated to {max_results} {}; narrow path/glob or raise max_results]",
            if counts_only { "files" } else { "matches" }
        ));
    }
    if !res.stderr.is_empty() {
        out.push_str(&format!("\n[warnings]\n{}", res.stderr));
    }
    Ok(out)
}

fn run_find_files(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let root = effective_workspace_root(args, default_root)?;
    let raw_path = match args.get("path") {
        None | Some(Value::Null) => ".",
        Some(v) => v
            .as_str()
            .ok_or_else(|| format!("invalid string argument 'path': got {v}"))?,
    };
    let resolved = resolve_target_path(raw_path, &root, false)?;

    let glob = match args.get("glob") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| format!("invalid string argument 'glob': got {v}"))?,
        ),
    };
    let glob_ci = parse_optional_bool(args, "glob_case_insensitive", cfg!(windows))?;
    let hidden = parse_optional_bool(args, "hidden", false)?;
    let no_ignore = parse_optional_bool(args, "no_ignore", false)?;
    let follow = parse_optional_bool(args, "follow", false)?;
    let max_results =
        parse_optional_usize(args, "max_results", 1, MAX_FIND_FILES_CAP)?
            .unwrap_or(MAX_FIND_FILES_DEFAULT);

    let (rg_bin, _is_bundled) = resolve_rg_binary();
    let mut cmd = Command::new(rg_bin);
    cmd.args(["--files", "--color=never", "--no-config"]);
    if hidden {
        cmd.arg("--hidden");
    }
    if no_ignore {
        cmd.arg("--no-ignore");
    }
    if follow {
        cmd.arg("--follow");
    }
    if glob_ci {
        cmd.arg("--glob-case-insensitive");
    }
    if let Some(g) = glob.filter(|s| !s.trim().is_empty()) {
        cmd.args(["-g", &normalize_glob(g)]);
        if !hidden {
            cmd.args(["-g", "!.*", "-g", "!.*/**"]);
        }
    }
    cmd.arg(&resolved);

    let res = run_rg_streamed(cmd, max_results)?;
    if res.lines.is_empty() {
        if !res.stderr.is_empty() {
            return Err(format!(
                "{} (resolved: {}, root: {})",
                res.stderr,
                resolved.display(),
                root.display()
            ));
        }
        if !res.success && res.exit_code != Some(1) {
            return Err(format!(
                "rg --files exited with code {:?} (resolved: {}, root: {})",
                res.exit_code,
                resolved.display(),
                root.display()
            ));
        }
        return Ok("[no files found]".to_string());
    }

    let mut out = res.lines.join("\n");
    if res.truncated {
        out.push_str(&format!(
            "\n[truncated to {max_results} files; narrow path/glob or raise max_results]"
        ));
    }
    if !res.stderr.is_empty() {
        out.push_str(&format!("\n[warnings]\n{}", res.stderr));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// `code_outline` — Multi-language symbol / heading outline extractor
// ---------------------------------------------------------------------------

fn starts_with_keyword(s: &str, kw: &str) -> bool {
    if let Some(rest) = s.strip_prefix(kw) {
        rest.is_empty()
            || rest.starts_with([' ', '\t', '(', '<', ':', '{', '!'])
    } else {
        false
    }
}

fn is_outline_line(ext: &str, line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return false;
    }
    let indent = line.len() - trimmed.len();

    match ext {
        "rs" => {
            if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
                return false;
            }
            let mut s = trimmed;
            if let Some(rest) = s.strip_prefix("pub") {
                if rest.starts_with('(') {
                    if let Some(close) = rest.find(')') {
                        s = rest[close + 1..].trim_start();
                    }
                } else if rest.starts_with([' ', '\t']) {
                    s = rest.trim_start();
                }
            }
            for qual in ["default ", "async ", "unsafe ", "const "] {
                if let Some(r) = s.strip_prefix(qual) {
                    s = r.trim_start();
                }
            }
            if let Some(r) = s.strip_prefix("extern ") {
                if let Some(fn_pos) = r.find("fn ") {
                    s = &r[fn_pos..];
                }
            }
            // Limit nested `const`/`static` noise to top-level or lightly indented items.
            if (starts_with_keyword(s, "const") || starts_with_keyword(s, "static")) && indent <= 4 {
                return s.contains(':');
            }
            starts_with_keyword(s, "fn")
                || starts_with_keyword(s, "struct")
                || starts_with_keyword(s, "enum")
                || starts_with_keyword(s, "trait")
                || starts_with_keyword(s, "impl")
                || starts_with_keyword(s, "mod")
                || starts_with_keyword(s, "type")
                || trimmed.starts_with("macro_rules!")
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
                return false;
            }
            let mut s = trimmed;
            for qual in ["export ", "default ", "declare ", "abstract ", "async "] {
                if let Some(r) = s.strip_prefix(qual) {
                    s = r.trim_start();
                }
            }
            if starts_with_keyword(s, "function")
                || starts_with_keyword(s, "class")
                || starts_with_keyword(s, "interface")
                || starts_with_keyword(s, "type")
                || starts_with_keyword(s, "enum")
                || starts_with_keyword(s, "namespace")
            {
                return true;
            }
            // Top-level exported or arrow function consts (`export const Foo = ...`)
            if indent == 0 && (trimmed.starts_with("export const ") || trimmed.starts_with("export let ")) {
                return true;
            }
            if indent == 0 && starts_with_keyword(s, "const") && s.contains("=>") {
                return true;
            }
            false
        }
        "py" | "pyi" => {
            if trimmed.starts_with('#') {
                return false;
            }
            indent <= 4
                && (starts_with_keyword(trimmed, "def")
                    || trimmed.starts_with("async def ")
                    || starts_with_keyword(trimmed, "class"))
        }
        "go" => {
            if trimmed.starts_with("//") {
                return false;
            }
            starts_with_keyword(trimmed, "func")
                || (starts_with_keyword(trimmed, "type")
                    && (trimmed.contains(" struct") || trimmed.contains(" interface")))
        }
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "cu" | "cuh" => {
            if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
                return false;
            }
            if indent > 4 {
                return false;
            }
            if trimmed.starts_with("#define ") {
                return indent == 0;
            }
            if starts_with_keyword(trimmed, "struct")
                || starts_with_keyword(trimmed, "class")
                || starts_with_keyword(trimmed, "enum")
                || starts_with_keyword(trimmed, "namespace")
                || trimmed.starts_with("template<")
                || trimmed.starts_with("template <")
            {
                return !trimmed.ends_with(';');
            }
            // Column-0 C/C++ function definition heuristic.
            indent == 0
                && trimmed.contains('(')
                && (trimmed.ends_with('{') || trimmed.ends_with(')'))
                && !trimmed.starts_with("if ")
                && !trimmed.starts_with("for ")
                && !trimmed.starts_with("while ")
                && !trimmed.starts_with("switch ")
                && !trimmed.starts_with("return ")
        }
        "cs" | "java" | "kt" | "swift" => {
            if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
                return false;
            }
            if indent > 8 {
                return false;
            }
            let mut s = trimmed;
            for qual in [
                "public ", "private ", "protected ", "internal ", "static ", "final ", "sealed ",
                "abstract ", "override ", "virtual ", "async ", "suspend ", "open ", "data ",
            ] {
                while let Some(r) = s.strip_prefix(qual) {
                    s = r.trim_start();
                }
            }
            starts_with_keyword(s, "class")
                || starts_with_keyword(s, "interface")
                || starts_with_keyword(s, "struct")
                || starts_with_keyword(s, "enum")
                || starts_with_keyword(s, "record")
                || starts_with_keyword(s, "namespace")
                || starts_with_keyword(s, "fun")
                || starts_with_keyword(s, "func")
                || starts_with_keyword(s, "protocol")
        }
        "ps1" | "psm1" | "psd1" => {
            if trimmed.starts_with('#') {
                return false;
            }
            let low = trimmed.to_ascii_lowercase();
            starts_with_keyword(&low, "function")
                || starts_with_keyword(&low, "filter")
                || starts_with_keyword(&low, "class")
                || starts_with_keyword(&low, "enum")
        }
        "toml" | "ini" => indent == 0 && trimmed.starts_with('[') && trimmed.ends_with(']'),
        "css" => {
            if trimmed.starts_with("/*") || trimmed.starts_with('*') {
                return false;
            }
            indent == 0
                && (trimmed.starts_with("@media")
                    || trimmed.starts_with("@keyframes")
                    || trimmed.starts_with("@layer")
                    || (trimmed.ends_with('{') && trimmed.len() <= 100))
        }
        _ => false,
    }
}

fn outline_single_file(
    resolved: &Path,
    display_name: &str,
    filter_lower: Option<&str>,
    max_lines: usize,
    out: &mut Vec<String>,
    truncated: &mut bool,
) -> Result<(), String> {
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let (text, _) = read_text_file_cached(resolved, MAX_OUTLINE_FILE_BYTES)?;
    let is_md = ext == "md" || ext == "mdx";
    let mut fence = CodeFenceState::default();

    for (idx, line) in split_lines_all_endings(&text).iter().enumerate() {
        let matched = if is_md {
            if fence.step(line) {
                false
            } else {
                let t = line.trim_start();
                let hashes = t.bytes().take_while(|&b| b == b'#').count();
                (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ')
            }
        } else {
            is_outline_line(&ext, line)
        };

        if !matched {
            continue;
        }
        let decl = line.trim();
        if let Some(flt) = filter_lower {
            if !decl.to_ascii_lowercase().contains(flt) {
                continue;
            }
        }
        if out.len() >= max_lines {
            *truncated = true;
            return Ok(());
        }
        let clean_decl = if decl.len() > 160 {
            format!("{}...", truncate_utf8(decl, 157))
        } else {
            decl.to_string()
        };
        out.push(format!("{display_name}:{}: {clean_decl}", idx + 1));
    }
    Ok(())
}

fn run_code_outline(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let root = effective_workspace_root(args, default_root)?;
    let raw_path = match args.get("path") {
        None | Some(Value::Null) => ".",
        Some(v) => v
            .as_str()
            .ok_or_else(|| format!("invalid string argument 'path': got {v}"))?,
    };
    let resolved = resolve_target_path(raw_path, &root, false)?;
    let glob = match args.get("glob") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| format!("invalid string argument 'glob': got {v}"))?,
        ),
    };
    let filter_lower = args
        .get("filter")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());
    let max_lines = parse_optional_usize(args, "max_lines", 1, MAX_OUTLINE_LINES_CAP)?
        .unwrap_or(MAX_OUTLINE_LINES_DEFAULT);

    let meta = std::fs::metadata(&resolved).map_err(|e| {
        format!(
            "code_outline '{raw_path}' failed: {e} (resolved: {}, root: {})",
            resolved.display(),
            root.display()
        )
    })?;

    let mut out = Vec::new();
    let mut truncated = false;

    if meta.is_file() {
        let display = resolved
            .strip_prefix(&root)
            .unwrap_or(&resolved)
            .to_string_lossy()
            .replace('\\', "/");
        outline_single_file(
            &resolved,
            &display,
            filter_lower.as_deref(),
            max_lines,
            &mut out,
            &mut truncated,
        )
        .map_err(|e| format!("code_outline '{raw_path}' failed: {e}"))?;
    } else {
        let (rg_bin, _) = resolve_rg_binary();
        let mut cmd = Command::new(rg_bin);
        cmd.args(["--files", "--color=never", "--no-config"]);
        if cfg!(windows) {
            cmd.arg("--glob-case-insensitive");
        }
        if let Some(g) = glob.filter(|s| !s.trim().is_empty()) {
            cmd.args(["-g", &normalize_glob(g), "-g", "!.*", "-g", "!.*/**"]);
        }
        cmd.arg(&resolved);
        let listed = run_rg_streamed(cmd, MAX_OUTLINE_DIR_FILES)?;
        for file_line in listed.lines {
            let fp = PathBuf::from(&file_line);
            let display = fp
                .strip_prefix(&root)
                .unwrap_or(&fp)
                .to_string_lossy()
                .replace('\\', "/");
            let _ = outline_single_file(
                &fp,
                &display,
                filter_lower.as_deref(),
                max_lines,
                &mut out,
                &mut truncated,
            );
            if truncated {
                break;
            }
        }
    }

    if out.is_empty() {
        return Ok("[no outline declarations found]".to_string());
    }

    let mut text = out.join("\n");
    if truncated {
        text.push_str(&format!(
            "\n[truncated to {max_lines} declarations; narrow path/glob/filter or raise max_lines]"
        ));
    }
    Ok(text)
}

// ---------------------------------------------------------------------------
// `fs_batch` — Parallel read-only FS batch with shared water-filling budget
// ---------------------------------------------------------------------------

fn run_single_fs_op(op_val: &Value, shared_root: Option<&Path>) -> BatchEntry {
    let t0 = Instant::now();
    let op = op_val
        .get("op")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let path_hint = op_val
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or(".");
    let label = match op.as_str() {
        "grep" => {
            let pat = op_val.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
            format!("grep '{}' in {}", pat, path_hint)
        }
        "read" => {
            let s = op_val.get("start_line").and_then(|v| v.as_u64());
            let e = op_val.get("end_line").and_then(|v| v.as_u64());
            match (s, e) {
                (Some(a), Some(b)) => format!("read {}:{}-{}", path_hint, a, b),
                (Some(a), None) => format!("read {}:{}-", path_hint, a),
                _ => format!("read {}", path_hint),
            }
        }
        "find" => {
            let g = op_val.get("glob").and_then(|v| v.as_str()).unwrap_or("*");
            format!("find {} ({})", path_hint, g)
        }
        "outline" => format!("outline {}", path_hint),
        other => format!("unknown op '{}'", other),
    };

    let res = match op.as_str() {
        "read" => run_read_file(op_val, shared_root),
        "grep" => run_grep_search(op_val, shared_root),
        "find" => run_find_files(op_val, shared_root),
        "outline" => {
            // Map optional `max_results` alias to `max_lines` for convenience.
            if op_val.get("max_lines").is_none() && op_val.get("max_results").is_some() {
                let mut cloned = op_val.clone();
                if let Some(obj) = cloned.as_object_mut() {
                    if let Some(mr) = obj.get("max_results").cloned() {
                        obj.insert("max_lines".to_string(), mr);
                    }
                }
                run_code_outline(&cloned, shared_root)
            } else {
                run_code_outline(op_val, shared_root)
            }
        }
        other => Err(format!(
            "unsupported fs_batch op '{other}' (expected read|grep|find|outline)"
        )),
    };

    let elapsed_ms = t0.elapsed().as_millis();
    match res {
        Ok(body) => BatchEntry {
            label,
            ok: true,
            body,
            elapsed_ms,
        },
        Err(err) => BatchEntry {
            label,
            ok: false,
            body: err,
            elapsed_ms,
        },
    }
}

fn run_fs_batch(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let ops = args
        .get("ops")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing required array argument 'ops'".to_string())?;
    if ops.is_empty() {
        return Err("argument 'ops' must contain at least 1 operation".to_string());
    }
    if ops.len() > MAX_FS_BATCH_OPS {
        return Err(format!(
            "fs_batch accepts at most {MAX_FS_BATCH_OPS} operations per call (got {})",
            ops.len()
        ));
    }

    let root = effective_workspace_root(args, default_root)?;
    let budget = parse_optional_usize(args, "max_output_bytes", 1_000, MAX_FS_BATCH_BUDGET)?
        .unwrap_or(DEFAULT_FS_BATCH_BUDGET);

    let root_ref = root.as_path();
    let entries: Vec<BatchEntry> = std::thread::scope(|scope| {
        let handles: Vec<_> = ops
            .iter()
            .map(|op_val| scope.spawn(move || run_single_fs_op(op_val, Some(root_ref))))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| BatchEntry {
                    label: "fs_batch op".into(),
                    ok: false,
                    body: "worker thread panicked".into(),
                    elapsed_ms: 0,
                })
            })
            .collect()
    });

    Ok(digest::format_budgeted_batch(&entries, budget))
}

// ---------------------------------------------------------------------------
// MCP Streamable HTTP JSON-RPC Router
// ---------------------------------------------------------------------------

pub async fn handle_mcp(Json(req): Json<Value>) -> Response {
    handle_mcp_with_config(req, None, McpToolsConfig::default()).await
}

pub async fn handle_mcp_with_config(
    req: Value,
    default_root: Option<PathBuf>,
    mcp_cfg: McpToolsConfig,
) -> Response {
    let id = req.get("id").cloned();
    let method = req
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or_default();

    // JSON-RPC notifications (no `id`) get 202 Accepted.
    if id.is_none() || method.starts_with("notifications/") {
        return StatusCode::ACCEPTED.into_response();
    }
    let id = id.unwrap();

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2025-03-26",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "blackwell-fs", "version": "0.4.0" }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let mut tools: Vec<Value> = Vec::new();
            if mcp_cfg.fs {
                if let Some(arr) = tool_definitions().as_array() {
                    tools.extend(arr.iter().cloned());
                }
            }
            if mcp_cfg.win {
                tools.extend(crate::mcp_win::tool_definitions());
                tools.push(crate::runner_win::tool_definition());
            }
            if mcp_cfg.net {
                tools.extend(crate::mcp_net::tool_definitions());
            }
            if mcp_cfg.web {
                tools.extend(crate::mcp_web::tool_definitions());
            }
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let res = match name.as_str() {
                "web_search" | "web_fetch" if !mcp_cfg.web => Err(format!(
                    "tool '{name}' is disabled in Harness config (Web MCP is OFF)"
                )),
                "web_search" => {
                    crate::mcp_web::run_web_search(&args, mcp_cfg.brave_api_key.as_deref()).await
                }
                "web_fetch" => crate::mcp_web::run_web_fetch(&args).await,
                _ => tokio::task::spawn_blocking(move || {
                    let root_ref = default_root.as_deref();
                    match name.as_str() {
                        "read_file" | "grep_search" | "find_files" | "code_outline"
                        | "fs_batch"
                            if !mcp_cfg.fs =>
                        {
                            Err(format!(
                                "tool '{name}' is disabled in Harness config (Filesystem MCP is OFF)"
                            ))
                        }
                        "win_who_locks"
                        | "win_events"
                        | "win_hw_tree"
                        | "win_services_ports"
                        | "win_pe_inspect"
                        | "win_autoruns"
                        | "win_reg_read"
                        | "win_reg_snapshot"
                        | "win_disk_health"
                        | "win_recycle"
                        | "win_run_batch"
                            if !mcp_cfg.win =>
                        {
                            Err(format!(
                                "tool '{name}' is disabled in Harness config (Windows Service MCP is OFF)"
                            ))
                        }
                        "win_run_batch" if mcp_cfg.read_only => Err(
                            "win_run_batch is blocked in Read-Only mode (Harness Delete Guard)"
                                .to_string(),
                        ),
                        "win_net_adapters" | "win_net_diag" | "win_firewall_rules"
                            if !mcp_cfg.net =>
                        {
                            Err(format!(
                                "tool '{name}' is disabled in Harness config (Network Servicing MCP is OFF)"
                            ))
                        }
                        "read_file" => run_read_file(&args, root_ref),
                        "grep_search" => run_grep_search(&args, root_ref),
                        "find_files" => run_find_files(&args, root_ref),
                        "code_outline" => run_code_outline(&args, root_ref),
                        "fs_batch" => run_fs_batch(&args, root_ref),
                        "win_who_locks" => crate::mcp_win::run_win_who_locks(&args, root_ref),
                        "win_events" => crate::mcp_win::run_win_events(&args),
                        "win_hw_tree" => crate::mcp_win::run_win_hw_tree(&args),
                        "win_services_ports" => crate::mcp_win::run_win_services_ports(&args),
                        "win_pe_inspect" => crate::mcp_win::run_win_pe_inspect(&args, root_ref),
                        "win_autoruns" => crate::mcp_win::run_win_autoruns(&args),
                        "win_reg_read" => crate::mcp_win::run_win_reg_read(&args),
                        "win_reg_snapshot" => crate::mcp_win::run_win_reg_snapshot(&args),
                        "win_disk_health" => crate::mcp_win::run_win_disk_health(),
                        "win_recycle" => crate::mcp_win::run_win_recycle(&args, root_ref),
                        "win_run_batch" => crate::runner_win::run_win_run_batch(&args, root_ref),
                        "win_net_adapters" => crate::mcp_net::run_win_net_adapters(&args),
                        "win_net_diag" => crate::mcp_net::run_win_net_diag(&args),
                        "win_firewall_rules" => crate::mcp_net::run_win_firewall_rules(&args),
                        other => Err(format!("unknown tool '{other}'")),
                    }
                })
                .await
                .unwrap_or_else(|e| Err(format!("tool task failed: {e}"))),
            };

            match res {
                Ok(text) => Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                })),
                Err(err) => Ok(json!({
                    "content": [{ "type": "text", "text": err }],
                    "isError": true
                })),
            }
        }
        other => Err((-32601, format!("method not found: {other}"))),
    };

    match result {
        Ok(res) => Json(json!({ "jsonrpc": "2.0", "id": id, "result": res })).into_response(),
        Err((code, message)) => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }))
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ensure_rg_on_path() {
        let repo_bin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("src-tauri")
            .join("bin");
        if repo_bin.join("rg.exe").is_file() {
            let mut paths = vec![repo_bin];
            if let Some(existing) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(paths) {
                std::env::set_var("PATH", joined);
            }
        }
    }

    fn temp_fixture_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blackwell-mcp-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_file_handles_bom_utf16_lone_cr_compact_and_long_first_line() {
        let dir = temp_fixture_dir("read");

        let utf8_bom = dir.join("bom.txt");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"bom-alpha\nsecond\n");
        std::fs::write(&utf8_bom, bytes).unwrap();
        let out = run_read_file(&json!({ "path": "bom.txt" }), Some(&dir)).unwrap();
        assert!(out.starts_with("1: bom-alpha\n"), "got: {out:?}");
        assert!(!out.contains('\u{feff}'));

        let utf16 = dir.join("utf16.txt");
        let mut u16_bytes = vec![0xFF, 0xFE];
        for cu in "hello\r\nworld".encode_utf16() {
            u16_bytes.extend_from_slice(&cu.to_le_bytes());
        }
        std::fs::write(&utf16, u16_bytes).unwrap();
        let out = run_read_file(&json!({ "path": "utf16.txt" }), Some(&dir)).unwrap();
        assert_eq!(out, "1: hello\n2: world\n");

        let lone_cr = dir.join("cr.txt");
        std::fs::write(&lone_cr, b"one\rtwo\rthree").unwrap();
        let out = run_read_file(&json!({ "path": "cr.txt" }), Some(&dir)).unwrap();
        assert_eq!(out, "1: one\n2: two\n3: three\n");

        let noisy = dir.join("build.log");
        std::fs::write(
            &noisy,
            "\x1b[32mCompiling\x1b[0m a\nCompiling b\nCompiling c\nCompiling d\nCompiling e\nrepeat\nrepeat\nrepeat\n",
        )
        .unwrap();
        let compact_out =
            run_read_file(&json!({ "path": "build.log", "compact": true }), Some(&dir)).unwrap();
        assert!(!compact_out.contains('\x1b'));
        assert!(compact_out.contains("repeat  [x3]"), "got: {compact_out}");

        let err = run_read_file(
            &json!({ "path": "cr.txt", "start_line": 3, "end_line": 1 }),
            Some(&dir),
        )
        .unwrap_err();
        assert!(err.contains("end_line (1) < start_line (3)"));

        let huge = dir.join("huge.txt");
        std::fs::write(&huge, "x".repeat(45_000)).unwrap();
        let out = run_read_file(&json!({ "path": "huge.txt" }), Some(&dir)).unwrap();
        assert!(out.len() <= MAX_READ_BYTES + 64);
        assert!(out.contains("[line truncated at 32 KB]"));

        assert!(run_read_file(&json!({ "path": "cr.txt", "start_line": "2" }), Some(&dir)).is_err());
        assert!(run_read_file(&json!({ "path": "cr.txt", "start_line": -1 }), Some(&dir)).is_err());

        let quoted = format!("\"{}\"", lone_cr.display());
        let out = run_read_file(&json!({ "path": quoted }), Some(&dir)).unwrap();
        assert!(out.contains("1: one"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn code_outline_and_fs_batch_work_across_languages() {
        ensure_rg_on_path();
        let dir = temp_fixture_dir("outline_batch");
        std::fs::write(
            dir.join("lib.rs"),
            "pub struct Engine;\npub async fn start_engine() {}\nfn internal_helper() {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("app.tsx"),
            "export interface Props { id: string }\nexport function AppView() { return null; }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("README.md"),
            "# Title\n```sh\n# not a heading\n```\n## Section Two\nBody\n",
        )
        .unwrap();

        let rs_out = run_code_outline(&json!({ "path": "lib.rs" }), Some(&dir)).unwrap();
        assert!(rs_out.contains("lib.rs:1: pub struct Engine;"), "got: {rs_out}");
        assert!(rs_out.contains("lib.rs:2: pub async fn start_engine()"), "got: {rs_out}");

        let md_out = run_code_outline(&json!({ "path": "README.md" }), Some(&dir)).unwrap();
        assert!(md_out.contains("# Title"));
        assert!(md_out.contains("## Section Two"));
        assert!(!md_out.contains("# not a heading"));

        let batch = run_fs_batch(
            &json!({
                "ops": [
                    { "op": "outline", "path": "app.tsx" },
                    { "op": "grep", "pattern": "start_engine", "counts_only": true },
                    { "op": "read", "path": "lib.rs", "start_line": 1, "end_line": 2 },
                    { "op": "find", "glob": "*.rs" }
                ]
            }),
            Some(&dir),
        )
        .unwrap();
        assert!(batch.contains("export function AppView"), "got: {batch}");
        assert!(batch.contains("lib.rs:1"), "got: {batch}");
        assert!(batch.contains("pub struct Engine"), "got: {batch}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_and_find_handle_crlf_errors_globs_and_options() {
        ensure_rg_on_path();
        let dir = temp_fixture_dir("rg");

        std::fs::write(dir.join("crlf.txt"), b"alpha\r\nbeta\r\n").unwrap();
        let out = run_grep_search(
            &json!({ "pattern": "^alpha$", "path": "crlf.txt" }),
            Some(&dir),
        )
        .unwrap();
        assert!(out.contains("1:alpha"), "got: {out}");

        let counts = run_grep_search(
            &json!({ "pattern": "alpha|beta", "path": "crlf.txt", "counts_only": true }),
            Some(&dir),
        )
        .unwrap();
        assert!(counts.contains('2'), "got: {counts}");

        let multi = run_grep_search(
            &json!({ "pattern": "alpha.*beta", "path": "crlf.txt", "multiline": true }),
            Some(&dir),
        )
        .unwrap();
        assert!(multi.contains("alpha"));

        let pcre = run_grep_search(
            &json!({ "pattern": "alp(?=ha)", "path": "crlf.txt", "pcre2": true }),
            Some(&dir),
        )
        .unwrap();
        assert!(pcre.contains("1:alpha"));

        assert!(run_find_files(&json!({ "path": "does-not-exist-xyz" }), Some(&dir)).is_err());
        assert!(run_find_files(&json!({ "path": ".", "glob": "[" }), Some(&dir)).is_err());

        assert!(run_grep_search(
            &json!({ "pattern": "alpha", "case_insensitive": "true" }),
            Some(&dir)
        )
        .is_err());

        std::fs::write(dir.join(".secret"), "hidden-needle\n").unwrap();
        let no_hidden =
            run_grep_search(&json!({ "pattern": "hidden-needle" }), Some(&dir)).unwrap();
        assert_eq!(no_hidden, "[no matches]");
        let with_hidden = run_grep_search(
            &json!({ "pattern": "hidden-needle", "hidden": true }),
            Some(&dir),
        )
        .unwrap();
        assert!(with_hidden.contains("hidden-needle"));

        std::fs::write(dir.join(".hidden-file.txt"), "secret\n").unwrap();
        let find_default = run_find_files(&json!({ "glob": "*.txt" }), Some(&dir)).unwrap();
        assert!(!find_default.contains(".hidden-file.txt"), "got: {find_default}");
        let find_hidden = run_find_files(&json!({ "glob": "*.txt", "hidden": true }), Some(&dir)).unwrap();
        assert!(find_hidden.contains(".hidden-file.txt"), "got: {find_hidden}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mcp_http_end_to_end_uses_workspace_root() {
        ensure_rg_on_path();
        let dir = temp_fixture_dir("e2e");
        std::fs::write(
            dir.join("alpha.rs"),
            "fn hello() {\n    println!(\"needle_value\");\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("beta.txt"), "plain text line\n").unwrap();

        let router = crate::seat_router::start_seat_router().await.unwrap();
        router.set_workspace_root(dir.clone());
        let url = format!("http://127.0.0.1:{}/mcp", router.port());
        let client = reqwest::Client::new();

        let unauth = client
            .post(&url)
            .json(&json!({ "jsonrpc": "2.0", "id": 0, "method": "ping" }))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), axum::http::StatusCode::UNAUTHORIZED);

        let read_res: Value = client
            .post(&url)
            .bearer_auth(router.auth_token())
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "read_file", "arguments": { "path": "alpha.rs", "start_line": 2, "end_line": 2 } }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(read_res["result"]["isError"], false);
        assert!(read_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("2:     println!(\"needle_value\");"));

        let find_res: Value = client
            .post(&url)
            .bearer_auth(router.auth_token())
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "find_files", "arguments": { "glob": "*.RS" } }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(find_res["result"]["isError"], false);
        let find_text = find_res["result"]["content"][0]["text"].as_str().unwrap();
        assert!(find_text.contains("alpha.rs") && !find_text.contains("beta.txt"));

        router.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_root_joins_onto_default_root() {
        let dir = temp_fixture_dir("relroot");
        let sub = dir.join("crates").join("worker");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("lib.rs"), "pub fn ok() -> u32 { 42 }\n").unwrap();

        let out = run_read_file(
            &json!({ "root": "crates/worker", "path": "lib.rs" }),
            Some(&dir),
        )
        .unwrap();
        assert!(out.contains("pub fn ok() -> u32 { 42 }"), "got: {out}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
