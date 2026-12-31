//! Native filesystem & search tools (`read_file`, `grep_search`, `fs_batch`).
//!
//! Uses `std::process::Command` + `CREATE_NO_WINDOW` for bundled `rg.exe`
//! (release-safe on Windows) and shares the mtime-verified `FileReadCache`.

use crate::llm::media::{self, MediaAttachment, MediaKind};
use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::digest::{self, BatchEntry};
use crate::tools::doc_extract::{self, DocExtractOptions};
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tokio_util::sync::CancellationToken;

const MAX_READ_LINES: usize = 400;
const MAX_READ_BYTES: usize = 32 * 1024;
const MAX_GREP_DEFAULT: usize = 100;
const MAX_GREP_COUNTS_DEFAULT: usize = 25;
const MAX_GREP_CAP: usize = 200;
const MAX_FIND_DEFAULT: usize = 500;
const MAX_FIND_CAP: usize = 1_500;
const MAX_OUTLINE_DEFAULT: usize = 200;
const MAX_OUTLINE_CAP: usize = 500;
const MAX_FS_BATCH_OPS: usize = 16;
const DEFAULT_FS_BATCH_BUDGET: usize = 32_000;
const MAX_FS_BATCH_BUDGET: usize = 96_000;
const DEFAULT_NOISE_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    ".cargo",
    "tmp",
    ".zig-cache",
    "zig-out",
    ".tmpnvcc",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    ".cache",
    ".idea",
    ".vscode",
];

fn apply_default_rg_ignores(cmd: &mut Command, target: &Path, root: &Path, user_glob: Option<&str>) {
    let rel_low = display_rel(target, root).to_ascii_lowercase();
    let glob_low = user_glob.unwrap_or("").to_ascii_lowercase();
    for dir in DEFAULT_NOISE_DIRS {
        if rel_low.split('/').any(|seg| seg == *dir) || glob_low.contains(dir) {
            continue;
        }
        cmd.arg("--glob").arg(format!("!**/{dir}/**"));
    }
}

#[cfg(windows)]
fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn apply_no_window(_cmd: &mut Command) {}

fn find_rg_binary(ctx: &ToolContext) -> PathBuf {
    if let Some(ref bin_dir) = ctx.bundled_bin_dir {
        let bundled = bin_dir.join("rg.exe");
        if bundled.is_file() {
            return bundled;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("bin").join("rg.exe");
            if bundled.is_file() {
                return bundled;
            }
        }
    }
    PathBuf::from("rg")
}

// ============================================================================
// 1. read_file
// ============================================================================

pub struct ReadFileTool;

impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Read a text file with 1-based line numbers (mtime-verified RAM cache), or inspect a supported image/video/audio media file as an attachment. Supports UTF-8/UTF-16 and LF/CRLF. Prefer fs_batch when reading multiple text files.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative or absolute file path" },
                    "start_line": { "type": "integer", "minimum": 1, "description": "1-based inclusive start line (default 1)" },
                    "end_line": { "type": "integer", "minimum": 1, "description": "1-based inclusive end line (capped at 400 lines per call)" },
                    "start_page": { "type": "integer", "minimum": 1, "description": "1-based inclusive start page for PDF extraction (default 1)" },
                    "end_page": { "type": "integer", "minimum": 1, "description": "1-based inclusive end page for PDF extraction (default start+19, cap 50 pages)" },
                    "compact": { "type": "boolean", "description": "Strip ANSI escapes and fold repetitive log lines (default false)" }
                },
                "required": ["path"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
        match (
            args.get("start_line").and_then(Value::as_u64),
            args.get("end_line").and_then(Value::as_u64),
        ) {
            (Some(s), Some(e)) => format!("{path}:{s}-{e}"),
            (Some(s), None) => format!("{path}:{s}-"),
            _ => path.to_string(),
        }
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            match run_read_file_op(&args, ctx) {
                Ok(out) => out,
                Err(e) => ToolOutput::err(e),
            }
        })
    }
}

fn build_media_read_output(
    resolved: &Path,
    kind: MediaKind,
    mime: &'static str,
) -> Result<ToolOutput, String> {
    let meta = std::fs::metadata(resolved)
        .map_err(|e| format!("Cannot stat '{}': {e}", resolved.display()))?;
    if !meta.is_file() {
        return Err(format!("Not a regular file: '{}'", resolved.display()));
    }
    let size_bytes = meta.len();
    media::validate_media_size(size_bytes)?;

    let name = resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "media".to_string());
    let abs_path = resolved.display().to_string();
    let kind_label = match kind {
        MediaKind::Image => "image",
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
    };
    let text = format!(
        "Media file: {abs_path} (kind={kind_label}, mime={mime}, size={} ({size_bytes} bytes))",
        media::format_human_bytes(size_bytes)
    );
    Ok(ToolOutput {
        ok: true,
        content: text,
        file_path: Some(abs_path.clone()),
        attachments: vec![MediaAttachment {
            kind,
            mime: mime.to_string(),
            name,
            size_bytes,
            source: abs_path,
        }],
        ..Default::default()
    })
}

fn doc_extract_opts_from_args(args: &Value) -> DocExtractOptions {
    DocExtractOptions {
        start_page: args.get("start_page").and_then(Value::as_u64).map(|v| v as usize),
        end_page: args.get("end_page").and_then(Value::as_u64).map(|v| v as usize),
    }
}

fn run_read_file_op(args: &Value, ctx: &ToolContext) -> Result<ToolOutput, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required string parameter 'path'".to_string())?;
    let resolved = ctx.policy.resolve_file_read(raw_path)?;
    if let Some((kind, mime)) = media::classify_media_path(&resolved) {
        return build_media_read_output(&resolved, kind, mime);
    }
    if doc_extract::is_supported_document_path(&resolved) {
        let opts = doc_extract_opts_from_args(args);
        let text = doc_extract::extract_document_text(&resolved, &opts)?;
        return Ok(ToolOutput {
            ok: true,
            content: text,
            file_path: Some(resolved.display().to_string()),
            ..Default::default()
        });
    }
    let (text, resolved) = run_read_text_resolved(args, resolved, ctx)?;
    Ok(ToolOutput {
        ok: true,
        content: text,
        file_path: Some(resolved.display().to_string()),
        ..Default::default()
    })
}

pub(crate) fn run_read_op(args: &Value, ctx: &ToolContext) -> Result<(String, PathBuf), String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required string parameter 'path'".to_string())?;
    let resolved = ctx.policy.resolve_file_read(raw_path)?;
    if doc_extract::is_supported_document_path(&resolved) {
        let opts = doc_extract_opts_from_args(args);
        let text = doc_extract::extract_document_text(&resolved, &opts)?;
        return Ok((text, resolved));
    }
    run_read_text_resolved(args, resolved, ctx)
}

fn run_read_text_resolved(
    args: &Value,
    resolved: PathBuf,
    ctx: &ToolContext,
) -> Result<(String, PathBuf), String> {
    let (text_arc, stamp, enc_note) = ctx.read_cache.read_text(&resolved)?;
    ctx.read_tracker.record(resolved.clone(), stamp);

    let compact = args.get("compact").and_then(Value::as_bool).unwrap_or(false);
    let owned_compact;
    let body: &str = if compact {
        owned_compact = digest::compact_build_log(&text_arc);
        &owned_compact
    } else {
        &text_arc
    };

    let lines: Vec<&str> = body.lines().collect();
    let total_lines = lines.len();
    let start_line = args
        .get("start_line")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let req_end = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or_else(|| start_line.saturating_add(MAX_READ_LINES - 1));
    if req_end < start_line {
        return Err(format!("end_line ({req_end}) must be >= start_line ({start_line})"));
    }
    let end_line = req_end
        .min(start_line.saturating_add(MAX_READ_LINES - 1))
        .min(total_lines.max(1));

    let rel_display = display_rel(&resolved, &ctx.workspace_root);
    let enc_suffix = enc_note.map(|e| format!(" [{e}]")).unwrap_or_default();

    if total_lines == 0 {
        return Ok((format!("[{rel_display}: empty file (0 lines){enc_suffix}]"), resolved));
    }
    if start_line > total_lines {
        return Ok((
            format!("[{rel_display}: start_line {start_line} exceeds file length ({total_lines} lines)]"),
            resolved,
        ));
    }

    let mut out = String::new();
    let mut rendered_end = start_line - 1;
    let mut byte_truncated = false;
    for line_no in start_line..=end_line {
        let line_str = lines[line_no - 1].strip_suffix('\r').unwrap_or(lines[line_no - 1]);
        let formatted = format!("{line_no:>4}: {line_str}\n");
        if out.len() + formatted.len() > MAX_READ_BYTES && rendered_end >= start_line {
            byte_truncated = true;
            break;
        }
        out.push_str(&formatted);
        rendered_end = line_no;
    }

    let mut header = format!(
        "File: {rel_display} (lines {start_line}-{rendered_end} of {total_lines}{enc_suffix})"
    );
    if byte_truncated || rendered_end < total_lines {
        header.push_str(&format!(
            " — call with start_line={} for more",
            rendered_end + 1
        ));
    }
    Ok((format!("{header}\n{out}"), resolved))
}

// ============================================================================
// 2. grep_search
// ============================================================================

pub struct GrepSearchTool;

impl Tool for GrepSearchTool {
    fn name(&self) -> &str {
        "grep_search"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Fast regex/literal code search via ripgrep (respects .gitignore and skips dotfiles by default; pass hidden=true or no_ignore=true to include them). Set counts_only=true for compact per-file hit counts. Prefer fs_batch for multiple searches.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regex or literal search pattern" },
                    "path": { "type": "string", "description": "Directory or file to search (default '.')" },
                    "glob": { "type": "string", "description": "Optional glob filter (e.g. '*.rs', 'src/**/*.tsx')" },
                    "counts_only": { "type": "boolean", "description": "Return per-file match counts only (-c, default false)" },
                    "case_insensitive": { "type": "boolean", "description": "Case-insensitive search (default false)" },
                    "fixed_strings": { "type": "boolean", "description": "Treat pattern as literal text (-F, default false)" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max result lines (default 100, cap 200)" },
                    "hidden": { "type": "boolean", "description": "Include dotfiles/hidden entries during directory walks (default false)" },
                    "no_ignore": { "type": "boolean", "description": "Do not respect .gitignore rules (default false)" }
                },
                "required": ["pattern"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let pat = args.get("pattern").and_then(Value::as_str).unwrap_or("?");
        let path = args.get("path").and_then(Value::as_str).unwrap_or(".");
        format!("/{pat}/ in {path}")
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let rg = find_rg_binary(ctx);
        Box::pin(async move {
            let root = ctx.workspace_root.clone();
            let resolved = match ctx
                .policy
                .resolve_file_read(args.get("path").and_then(Value::as_str).unwrap_or("."))
            {
                Ok(p) => p,
                Err(e) => return ToolOutput::err(e),
            };
            let res = tokio::task::spawn_blocking(move || run_grep_op(&args, &resolved, &root, &rg))
                .await
                .unwrap_or_else(|e| Err(format!("grep task panicked: {e}")));
            match res {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(e),
            }
        })
    }
}

fn run_grep_op(args: &Value, target: &Path, root: &Path, rg_bin: &Path) -> Result<String, String> {
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            let has_filter_or_query = args
                .get("filter")
                .or_else(|| args.get("query"))
                .and_then(Value::as_str)
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            if has_filter_or_query {
                "Missing required non-empty 'pattern' (for op='grep', pass search regex in 'pattern' and filename glob in 'glob', not 'filter')".to_string()
            } else {
                "Missing required non-empty 'pattern'".to_string()
            }
        })?;
    let counts_only = args.get("counts_only").and_then(Value::as_bool).unwrap_or(false);
    let default_max = if counts_only {
        MAX_GREP_COUNTS_DEFAULT
    } else {
        MAX_GREP_DEFAULT
    };
    let max_results = args
        .get("max_results")
        .and_then(Value::as_u64)
        .unwrap_or(default_max as u64)
        .clamp(1, MAX_GREP_CAP as u64) as usize;
    let case_insensitive = args
        .get("case_insensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let fixed_strings = args
        .get("fixed_strings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let hidden = args.get("hidden").and_then(Value::as_bool).unwrap_or(false);
    let no_ignore = args
        .get("no_ignore")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let glob_arg = args.get("glob").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let filter_arg = args.get("filter").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    if let (Some(g), Some(f)) = (glob_arg, filter_arg) {
        if g != f {
            return Err("op='grep': pass only 'glob' for file filtering (do not combine with 'filter')".to_string());
        }
    }
    let glob = glob_arg.or(filter_arg);

    let mut cmd = Command::new(rg_bin);
    apply_no_window(&mut cmd);
    cmd.current_dir(root)
        .arg("--no-config")
        .arg("--crlf")
        .arg("--color=never")
        .arg("--max-columns")
        .arg("1000")
        .arg("--max-columns-preview");
    if counts_only {
        cmd.arg("--count");
    } else {
        cmd.arg("--line-number").arg("--with-filename");
    }
    if case_insensitive {
        cmd.arg("--ignore-case");
    }
    if fixed_strings {
        cmd.arg("--fixed-strings");
    }
    if hidden {
        cmd.arg("--hidden");
    }
    if no_ignore {
        cmd.arg("--no-ignore");
    }
    if let Some(g) = glob {
        cmd.arg("--iglob").arg(g);
    }
    apply_default_rg_ignores(&mut cmd, target, root, glob);
    cmd.arg("--").arg(pattern).arg(target);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = match cmd.output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Pure-Rust parallel fallback if rg.exe isn't on PATH or bundled.
            return fallback_rust_grep(
                pattern,
                target,
                root,
                glob,
                case_insensitive,
                fixed_strings,
                counts_only,
                max_results,
                hidden,
            );
        }
        Err(e) => return Err(format!("Failed to execute rg: {e}")),
    };

    let code = output.status.code().unwrap_or(-1);
    if code == 1 {
        return Ok("[no matches]".to_string());
    }
    if code != 0 && code != 1 {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("rg error (exit {code}): {}", stderr.trim()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    if counts_only {
        return Ok(format_grep_counts_summary(
            stdout.lines().map(|l| normalize_rel_prefix(l, root)),
            max_results,
        ));
    }
    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;
    for line in stdout.lines() {
        if lines.len() >= max_results {
            truncated = true;
            break;
        }
        lines.push(normalize_rel_prefix(line, root));
    }
    if lines.is_empty() {
        return Ok("[no matches]".to_string());
    }
    if truncated {
        lines.push(format!(
            "... [truncated at {max_results} matches — tip: pass counts_only=true, narrow path/glob, or use fs_batch op='symbol' for <1ms definitions]"
        ));
    }
    Ok(lines.join("\n"))
}

fn format_grep_counts_summary<I: Iterator<Item = String>>(lines: I, max_results: usize) -> String {
    let mut rows: Vec<(String, usize)> = Vec::new();
    let mut total_matches: usize = 0;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((file, cnt_str)) = trimmed.rsplit_once(':') {
            if let Ok(cnt) = cnt_str.trim().parse::<usize>() {
                total_matches += cnt;
                rows.push((file.to_string(), cnt));
                continue;
            }
        }
        if let Ok(cnt) = trimmed.parse::<usize>() {
            total_matches += cnt;
            rows.push(("(target)".to_string(), cnt));
        }
    }
    if rows.is_empty() {
        return "[no matches]".to_string();
    }
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total_files = rows.len();
    let mut out = Vec::with_capacity(max_results.min(total_files) + 2);
    out.push(format!(
        "total: {total_matches} match(es) across {total_files} file(s)"
    ));
    for (file, cnt) in rows.into_iter().take(max_results) {
        out.push(format!("{file}:{cnt}"));
    }
    if total_files > max_results {
        out.push(format!(
            "... [showing top {max_results} of {total_files} matching files — pass max_results to see more]"
        ));
    }
    out.join("\n")
}

fn is_binary_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "fatbin"
            | "cubin"
            | "ptx"
            | "o"
            | "obj"
            | "lib"
            | "dll"
            | "exe"
            | "pdb"
            | "gguf"
            | "safetensors"
            | "bin"
            | "wasm"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "ico"
            | "pdf"
            | "zip"
            | "tar"
            | "gz"
            | "7z"
            | "pyc"
            | "pyd"
            | "so"
            | "dylib"
            | "a"
            | "ttf"
            | "woff"
            | "woff2"
            | "mp4"
            | "wav"
            | "mp3"
    )
}

fn glob_to_regex_body(glob: &str) -> String {
    let chars: Vec<char> = glob.chars().collect();
    let mut out = String::with_capacity(glob.len() * 2);
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    if i + 2 < chars.len() && chars[i + 2] == '/' {
                        out.push_str("(?:.*/)?");
                        i += 3;
                    } else {
                        out.push_str(".*");
                        i += 2;
                    }
                } else {
                    out.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                i += 1;
            }
            c if matches!(
                c,
                '.' | '+' | '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\'
            ) =>
            {
                out.push('\\');
                out.push(c);
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn matches_simple_glob(rel: &str, glob: &str) -> bool {
    let g = glob.trim().replace('\\', "/").to_ascii_lowercase();
    if g.is_empty() || g == "*" || g == "**" || g == "**/*" {
        return true;
    }
    let rel_low = rel.replace('\\', "/").to_ascii_lowercase();
    let body = glob_to_regex_body(&g);

    if g.contains('/') {
        let pat = if g.starts_with('*') {
            format!("^{body}$")
        } else {
            format!("(?:^|/){body}$")
        };
        return regex::Regex::new(&pat)
            .map(|rx| rx.is_match(&rel_low))
            .unwrap_or(false);
    }

    let Ok(rx) = regex::Regex::new(&format!("^{body}$")) else {
        return false;
    };
    let basename = rel_low.rsplit('/').next().unwrap_or(&rel_low);
    if rx.is_match(basename) {
        return true;
    }
    // Allow non-extension folder prefixes like `harness-probe*` to match files inside matching directories.
    if !g.starts_with("*.") {
        if let Some((parent, _)) = rel_low.rsplit_once('/') {
            return parent.split('/').any(|seg| rx.is_match(seg));
        }
    }
    false
}

fn fallback_rust_grep(
    pattern: &str,
    target: &Path,
    root: &Path,
    glob: Option<&str>,
    case_insensitive: bool,
    fixed_strings: bool,
    counts_only: bool,
    max_results: usize,
    include_hidden: bool,
) -> Result<String, String> {
    const MAX_GREP_FILE_BYTES: u64 = 2 * 1024 * 1024;
    let rx_pat = if fixed_strings {
        regex::escape(pattern)
    } else {
        pattern.to_string()
    };
    let rx_str = if case_insensitive {
        format!("(?i){rx_pat}")
    } else {
        rx_pat
    };
    let rx = regex::Regex::new(&rx_str).map_err(|e| format!("Invalid regex: {e}"))?;

    let mut files = Vec::new();
    collect_files_walk(target, 12_000, true, None, include_hidden, &mut files);
    if let Some(g) = glob {
        files.retain(|f| matches_simple_glob(&display_rel(f, root), g));
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8)
        .min(files.len().max(1));
    let chunk_size = (files.len() + workers - 1) / workers;
    let total_hits = std::sync::atomic::AtomicUsize::new(0);

    let per_chunk: Vec<Vec<String>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in files.chunks(chunk_size.max(1)) {
            let rx_ref = &rx;
            let hits_ref = &total_hits;
            handles.push(s.spawn(move || {
                let mut local = Vec::new();
                for f in chunk {
                    if hits_ref.load(std::sync::atomic::Ordering::Relaxed) >= max_results {
                        break;
                    }
                    let Ok(raw) = std::fs::read(f) else { continue };
                    if raw.len() as u64 > MAX_GREP_FILE_BYTES {
                        continue;
                    }
                    // Fast binary check on first 512 bytes (skip NUL-bearing files without UTF-8 decode).
                    if raw.iter().take(512).any(|&b| b == 0) {
                        continue;
                    }
                    let Ok((text, _)) = crate::tools::cache::decode_text_bytes(&raw) else {
                        continue;
                    };
                    let rel = display_rel(f, root);
                    if counts_only {
                        let count = text.lines().filter(|l| rx_ref.is_match(l)).count();
                        if count > 0 {
                            local.push(format!("{rel}:{count}"));
                            hits_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    } else {
                        for (idx, line) in text.lines().enumerate() {
                            if rx_ref.is_match(line) {
                                local.push(format!(
                                    "{rel}:{}:{}",
                                    idx + 1,
                                    line.trim_end_matches('\r')
                                ));
                                if hits_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
                                    >= max_results
                                {
                                    break;
                                }
                            }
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

    let mut out = Vec::new();
    let mut truncated = false;
    if counts_only {
        return Ok(format_grep_counts_summary(
            per_chunk.into_iter().flatten(),
            max_results,
        ));
    }
    for chunk_res in per_chunk {
        for line in chunk_res {
            if out.len() >= max_results {
                truncated = true;
                break;
            }
            out.push(line);
        }
        if truncated {
            break;
        }
    }

    if out.is_empty() {
        Ok("[no matches]".to_string())
    } else {
        if truncated {
            out.push(format!(
                "... [truncated at {max_results} matches — tip: pass counts_only=true, narrow path/glob, or use fs_batch op='symbol' for <1ms definitions]"
            ));
        }
        Ok(out.join("\n"))
    }
}

fn run_find_op(args: &Value, target: &Path, root: &Path, rg_bin: &Path) -> Result<String, String> {
    for bad_key in ["callers", "query", "start_line", "end_line"] {
        if args.get(bad_key).is_some_and(|v| !v.is_null()) {
            return Err(format!(
                "op='find' does not accept '{bad_key}' (use 'glob' to filter files)"
            ));
        }
    }

    let counts_only = args.get("counts_only").and_then(Value::as_bool).unwrap_or(false);
    let max_depth = args
        .get("max_depth")
        .and_then(Value::as_u64)
        .map(|d| d.clamp(1, 32) as usize);
    let max_results = args
        .get("max_results")
        .and_then(Value::as_u64)
        .unwrap_or(MAX_FIND_DEFAULT as u64)
        .clamp(1, MAX_FIND_CAP as u64) as usize;
    let glob_arg = args.get("glob").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let filter_arg = args.get("filter").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let pattern_arg = args.get("pattern").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());

    let mut distinct: Vec<&str> = Vec::new();
    for val in [glob_arg, filter_arg, pattern_arg].into_iter().flatten() {
        if !distinct.contains(&val) {
            distinct.push(val);
        }
    }
    if distinct.len() > 1 {
        return Err(
            "op='find': specify only 'glob' (do not combine with 'filter' or 'pattern')".to_string(),
        );
    }
    let glob = distinct.first().copied();
    let hidden = args.get("hidden").and_then(Value::as_bool).unwrap_or(false);
    let no_ignore = args
        .get("no_ignore")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut cmd = Command::new(rg_bin);
    apply_no_window(&mut cmd);
    cmd.current_dir(root)
        .arg("--files")
        .arg("--no-config")
        .arg("--color=never");
    if hidden {
        cmd.arg("--hidden");
    }
    if no_ignore {
        cmd.arg("--no-ignore");
    }
    if let Some(d) = max_depth {
        cmd.arg("--max-depth").arg(d.to_string());
    }
    if let Some(g) = glob {
        cmd.arg("--iglob").arg(g);
        if !g.contains('/') && !g.contains('\\') && !g.starts_with("*.") {
            cmd.arg("--iglob").arg(format!("**/{g}/**"));
        }
    }
    apply_default_rg_ignores(&mut cmd, target, root, glob);
    cmd.arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let all_rel: Vec<String> = match cmd.output() {
        Ok(o) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            stdout
                .lines()
                .map(|line| normalize_rel_prefix(line, root))
                .collect()
        }
        Ok(o) if o.status.code() == Some(1) => Vec::new(),
        _ => {
            let walk_cap = if counts_only { 50_000 } else { max_results + 1 };
            let mut files = Vec::new();
            collect_files_walk(target, walk_cap, false, max_depth, hidden, &mut files);
            let mut out: Vec<String> = files
                .into_iter()
                .map(|p| display_rel(&p, root))
                .collect();
            if let Some(g) = glob {
                out.retain(|s| matches_simple_glob(s, g));
            }
            out
        }
    };

    if all_rel.is_empty() {
        return Ok("[no files]".to_string());
    }

    if counts_only {
        let base_rel = display_rel(target, root);
        let base_prefix = if base_rel.is_empty() || base_rel == "." {
            String::new()
        } else {
            format!("{}/", base_rel.trim_end_matches('/'))
        };
        let mut by_dir: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for rel in &all_rel {
            let sub = rel.strip_prefix(&base_prefix).unwrap_or(rel.as_str());
            let bucket = match sub.split_once('/') {
                Some((dir, _)) => format!("{dir}/"),
                None => "(root)".to_string(),
            };
            *by_dir.entry(bucket).or_insert(0) += 1;
        }
        let mut rows: Vec<(String, usize)> = by_dir.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut lines = Vec::with_capacity(rows.len() + 1);
        for (dir, count) in rows.into_iter().take(max_results) {
            lines.push(format!("{dir}: {count} file(s)"));
        }
        if !no_ignore && !hidden {
            lines.push(format!(
                "total: {} file(s) (gitignore/hidden defaults; pass no_ignore=true or hidden=true for raw tree)",
                all_rel.len()
            ));
        } else {
            lines.push(format!("total: {} file(s)", all_rel.len()));
        }
        return Ok(lines.join("\n"));
    }

    let total = all_rel.len();
    let mut files: Vec<String> = all_rel.into_iter().take(max_results).collect();
    if total > max_results {
        files.push(format!(
            "... [truncated at {max_results} of {total} files — pass counts_only=true, max_depth, or a subdir path]"
        ));
    }
    Ok(files.join("\n"))
}

fn run_outline_op(args: &Value, target: &Path, ctx: &ToolContext) -> Result<String, String> {
    let max_lines = args
        .get("max_lines")
        .and_then(Value::as_u64)
        .unwrap_or(MAX_OUTLINE_DEFAULT as u64)
        .clamp(1, MAX_OUTLINE_CAP as u64) as usize;
    let filter = args
        .get("filter")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    // Delegate indexed source files (Rust/Zig/TS/JS/Py/C/C++/CUDA/Go) directly to the
    // multi-language SymbolIndex (0 ms from RAM) when no markdown-only outline is requested.
    if target.is_file()
        && filter.is_none()
        && crate::tools::symbols::is_indexable_source(target)
    {
        return Ok(ctx
            .symbol_index
            .list_file_symbols(&ctx.workspace_root, target, max_lines));
    }

    let mut targets = Vec::new();
    if target.is_file() {
        targets.push(target.to_path_buf());
    } else if target.is_dir() {
        collect_files_walk(target, 120, true, None, false, &mut targets);
    } else {
        return Err(format!("Path does not exist: {}", target.display()));
    }

    let mut entries = Vec::new();
    for file in targets {
        if entries.len() >= max_lines {
            break;
        }
        let Ok((text, _, _)) = ctx.read_cache.read_text(&file) else {
            continue;
        };
        let rel = display_rel(&file, &ctx.workspace_root);
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if is_outline_line(trimmed) {
                if let Some(ref f) = filter {
                    if !trimmed.to_ascii_lowercase().contains(f) {
                        continue;
                    }
                }
                entries.push(format!("{rel}:{}: {trimmed}", idx + 1));
                if entries.len() >= max_lines {
                    break;
                }
            }
        }
    }

    if entries.is_empty() {
        Ok("[no outline symbols found]".to_string())
    } else {
        Ok(entries.join("\n"))
    }
}

fn is_outline_line(t: &str) -> bool {
    t.starts_with("pub fn ")
        || t.starts_with("pub async fn ")
        || t.starts_with("fn ")
        || t.starts_with("async fn ")
        || t.starts_with("pub struct ")
        || t.starts_with("struct ")
        || t.starts_with("pub enum ")
        || t.starts_with("enum ")
        || t.starts_with("pub trait ")
        || t.starts_with("trait ")
        || t.starts_with("impl ")
        || t.starts_with("impl<")
        || t.starts_with("export function ")
        || t.starts_with("export async function ")
        || t.starts_with("export default function ")
        || t.starts_with("export class ")
        || t.starts_with("export interface ")
        || t.starts_with("export type ")
        || t.starts_with("function ")
        || t.starts_with("class ")
        || t.starts_with("def ")
        || t.starts_with("async def ")
        || t.starts_with("# ")
        || t.starts_with("## ")
        || t.starts_with("### ")
}

fn collect_files_walk(
    dir: &Path,
    limit: usize,
    skip_binaries: bool,
    max_depth: Option<usize>,
    include_hidden: bool,
    out: &mut Vec<PathBuf>,
) {
    if out.len() >= limit {
        return;
    }
    if dir.is_file() {
        if !skip_binaries || !is_binary_ext(dir) {
            out.push(dir.to_path_buf());
        }
        return;
    }
    if matches!(max_depth, Some(0)) {
        return;
    }
    let next_depth = max_depth.map(|d| d.saturating_sub(1));
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    // Use DirEntry::file_type() which reads WIN32_FIND_DATA directly with zero extra stat syscalls.
    let mut entries: Vec<(PathBuf, bool)> = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        if !include_hidden && raw_name.starts_with('.') {
            continue;
        }
        if ft.is_dir() {
            let name = raw_name.to_ascii_lowercase();
            if DEFAULT_NOISE_DIRS.contains(&name.as_str()) {
                continue;
            }
            entries.push((path, true));
        } else if ft.is_file() {
            if skip_binaries && is_binary_ext(&path) {
                continue;
            }
            entries.push((path, false));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (p, is_dir) in entries {
        if out.len() >= limit {
            break;
        }
        if is_dir {
            collect_files_walk(&p, limit, skip_binaries, next_depth, include_hidden, out);
        } else {
            out.push(p);
        }
    }
}

// ============================================================================
// 3. fs_batch
// ============================================================================

pub struct FsBatchTool;

impl Tool for FsBatchTool {
    fn name(&self) -> &str {
        "fs_batch"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Execute 1 to 16 read-only filesystem & code-intel operations ('symbol', 'read', 'grep', 'find', 'outline') in parallel in a single turn under an auto-scaled water-filling byte budget. ALWAYS prefer fs_batch over multiple sequential read/grep calls. Example: {\"ops\":[{\"op\":\"symbol\",\"query\":\"Engine\"},{\"op\":\"symbol\",\"callers\":\"open_slot\"},{\"op\":\"find\",\"path\":\"zig\",\"counts_only\":true},{\"op\":\"read\",\"path\":\"src/lib.rs\",\"start_line\":1,\"end_line\":120}]}.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "description": "1 to 16 read-only operations to execute concurrently",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": { "type": "string", "enum": ["symbol", "read", "grep", "find", "outline"] },
                                "path": { "type": "string", "description": "File or directory scope (default '.')" },
                                "pattern": { "type": "string", "description": "For op='grep': required regex/literal search pattern (also fallback query for op='symbol')" },
                                "query": { "type": "string", "description": "For op='symbol': find definitions matching symbol name in <1ms (Rust/Zig/TS/Py/C/CUDA)" },
                                "callers": { "type": "string", "description": "For op='symbol': find call-sites/references to identifier across indexed source files" },
                                "glob": { "type": "string", "description": "For op='find' or 'grep': file glob filter (e.g. '*.rs', 'src/**/*.tsx', 'harness-probe*')" },
                                "start_line": { "type": "integer", "minimum": 1 },
                                "end_line": { "type": "integer", "minimum": 1 },
                                "counts_only": { "type": "boolean", "description": "For op='find' or 'grep': return compact per-directory/per-file counts instead of full listings" },
                                "case_insensitive": { "type": "boolean" },
                                "fixed_strings": { "type": "boolean" },
                                "max_depth": { "type": "integer", "minimum": 1, "maximum": 32 },
                                "max_results": { "type": "integer", "minimum": 1 },
                                "max_lines": { "type": "integer", "minimum": 1 },
                                "compact": { "type": "boolean" },
                                "filter": { "type": "string", "description": "For op='outline': substring filter (for op='find'/'grep', prefer 'glob')" },
                                "hidden": { "type": "boolean", "description": "For op='find' or 'grep': include dotfiles/hidden entries (default false)" },
                                "no_ignore": { "type": "boolean", "description": "For op='find' or 'grep': do not respect .gitignore rules (default false)" }
                            },
                            "required": ["op"]
                        }
                    },
                    "max_output_bytes": { "type": "integer", "minimum": 2000, "maximum": 96000, "description": "Total shared output byte budget (auto-scales 32000..96000 by op count, cap 96000)" }
                },
                "required": ["ops"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let count = args
            .get("ops")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        format!("{count} parallel fs ops")
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), false) {
            return PolicyDecision::Deny {
                reason: "Tool 'fs_batch' is disabled by security policy".into(),
            };
        }
        if let Some(ops) = args.get("ops").and_then(Value::as_array) {
            if ops.is_empty() || ops.len() > MAX_FS_BATCH_OPS {
                return PolicyDecision::Allow; // Let execute return clear validation error.
            }
        }
        PolicyDecision::Allow
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let rg = find_rg_binary(ctx);
        Box::pin(async move {
            let Some(ops) = args.get("ops").and_then(Value::as_array).cloned() else {
                return ToolOutput::err("Missing required array parameter 'ops'");
            };
            if ops.is_empty() {
                return ToolOutput::err("'ops' must contain at least 1 operation");
            }
            if ops.len() > MAX_FS_BATCH_OPS {
                return ToolOutput::err(format!(
                    "'ops' exceeds maximum of {MAX_FS_BATCH_OPS} operations per batch"
                ));
            }
            let auto_budget = (DEFAULT_FS_BATCH_BUDGET + ops.len().saturating_sub(4) * 6_000)
                .min(MAX_FS_BATCH_BUDGET);
            let budget = args
                .get("max_output_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(auto_budget as u64)
                .clamp(2_000, MAX_FS_BATCH_BUDGET as u64) as usize;

            let total_ops = ops.len();
            let mut handles = Vec::with_capacity(total_ops);
            for (idx, op_val) in ops.into_iter().enumerate() {
                let policy = ctx.policy.clone();
                let read_cache = ctx.read_cache.clone();
                let read_tracker = ctx.read_tracker.clone();
                let symbol_index = ctx.symbol_index.clone();
                let workspace_root = ctx.workspace_root.clone();
                let bundled_bin_dir = ctx.bundled_bin_dir.clone();
                let artifacts_dir = ctx.artifacts_dir.clone();
                let rg_bin = rg.clone();

                handles.push(tokio::task::spawn_blocking(move || {
                    let op_t0 = std::time::Instant::now();
                    let sub_ctx = ToolContext {
                        workspace_root: workspace_root.clone(),
                        policy,
                        read_cache,
                        read_tracker,
                        symbol_index,
                        bundled_bin_dir,
                        brave_api_key: None,
                        elevated_executor: None,
                        artifacts_dir,
                        tasks: None,
                        interaction_gate: None,
                    };
                    let kind = op_val
                        .get("op")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let path_label = op_val.get("path").and_then(Value::as_str).unwrap_or(".");
                    let res: Result<String, String> = match kind {
                        "symbol" => run_symbol_op(&op_val, &sub_ctx),
                        "read" => run_read_op(&op_val, &sub_ctx).map(|(t, _)| t),
                        "grep" => sub_ctx
                            .policy
                            .resolve_file_read(path_label)
                            .and_then(|target| {
                                run_grep_op(&op_val, &target, &workspace_root, &rg_bin)
                            }),
                        "find" => sub_ctx
                            .policy
                            .resolve_file_read(path_label)
                            .and_then(|target| {
                                run_find_op(&op_val, &target, &workspace_root, &rg_bin)
                            }),
                        "outline" => sub_ctx
                            .policy
                            .resolve_file_read(path_label)
                            .and_then(|target| run_outline_op(&op_val, &target, &sub_ctx)),
                        other => Err(format!("unsupported op '{other}'")),
                    };
                    let (ok, body) = match res {
                        Ok(text) => (true, text),
                        Err(e) => (false, format!("[error: {e}]")),
                    };
                    let elapsed = op_t0.elapsed().as_millis();
                    let header = if ok {
                        format!("=== [{idx}] {kind} ({path_label}, {elapsed}ms) ===")
                    } else {
                        format!("=== [{idx}] {kind} ({path_label}, ERROR, {elapsed}ms) ===")
                    };
                    (idx, ok, BatchEntry { header, body })
                }));
            }

            let mut entries = Vec::with_capacity(handles.len());
            let mut failed_ops: Vec<usize> = Vec::new();
            for (fallback_idx, h) in handles.into_iter().enumerate() {
                match h.await {
                    Ok((idx, ok, entry)) => {
                        if !ok {
                            failed_ops.push(idx);
                        }
                        entries.push(entry);
                    }
                    Err(e) => {
                        failed_ops.push(fallback_idx);
                        entries.push(BatchEntry {
                            header: format!("=== [{fallback_idx}] (ERROR, panic) ==="),
                            body: format!("[error: {e}]"),
                        });
                    }
                }
            }

            let formatted = digest::format_batch_waterfill(entries, budget);
            if failed_ops.is_empty() {
                ToolOutput::ok(formatted)
            } else {
                let failed_list = failed_ops
                    .iter()
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let content = format!(
                    "[fs_batch: {}/{total_ops} op(s) failed — failed_ops: [{failed_list}]]\n\n{formatted}",
                    failed_ops.len()
                );
                ToolOutput {
                    ok: false,
                    content,
                    ..Default::default()
                }
            }
        })
    }
}

fn run_symbol_op(args: &Value, ctx: &ToolContext) -> Result<String, String> {
    let max_results = args
        .get("max_results")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or_else(crate::tools::symbols::default_symbol_max_results);
    let raw_path = args.get("path").and_then(Value::as_str).map(str::trim);
    let scope_rel: Option<String> = match raw_path {
        Some(p) if !p.is_empty() && p != "." => {
            let resolved = ctx.policy.resolve_file_read(p)?;
            Some(display_rel(&resolved, &ctx.workspace_root))
        }
        _ => None,
    };

    if let Some(callers) = args
        .get("callers")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(ctx.symbol_index.find_callers(
            &ctx.workspace_root,
            callers,
            scope_rel.as_deref(),
            max_results,
        ));
    }

    if let Some(query) = args
        .get("query")
        .or_else(|| args.get("pattern"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(ctx.symbol_index.query_definitions(
            &ctx.workspace_root,
            query,
            scope_rel.as_deref(),
            max_results,
        ));
    }

    let target = ctx.policy.resolve_file_read(raw_path.unwrap_or("."))?;
    Ok(ctx
        .symbol_index
        .list_file_symbols(&ctx.workspace_root, &target, max_results))
}

fn display_rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

fn normalize_rel_prefix(line: &str, root: &Path) -> String {
    let root_norm = root.to_string_lossy().replace('\\', "/");
    let line_norm = line.replace('\\', "/");
    if let Some(rest) = line_norm.strip_prefix(&format!("{root_norm}/")) {
        rest.to_string()
    } else {
        line_norm
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_counts_only_and_max_depth_summarize_directory_tree() {
        let dir = std::env::temp_dir().join(format!("bw-agent-fs-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/nested")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("README.md"), "root").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "lib").unwrap();
        std::fs::write(dir.join("src/nested/deep.rs"), "deep").unwrap();
        std::fs::write(dir.join("docs/guide.md"), "guide").unwrap();

        let bogus_rg = PathBuf::from("rg-nonexistent-for-test");
        let summary = run_find_op(&json!({ "counts_only": true }), &dir, &dir, &bogus_rg).unwrap();
        assert!(summary.contains("src/: 2 file(s)"), "summary was:\n{summary}");
        assert!(summary.contains("docs/: 1 file(s)"), "summary was:\n{summary}");
        assert!(summary.contains("total: 4 file(s)"), "summary was:\n{summary}");

        let shallow = run_find_op(&json!({ "max_depth": 1 }), &dir, &dir, &bogus_rg).unwrap();
        assert!(shallow.contains("README.md"));
        assert!(!shallow.contains("deep.rs"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_batch_schema_preserves_natural_gbnf_key_order() {
        let s = serde_json::to_string(&FsBatchTool.schema().parameters).unwrap();
        let pos = |k: &str| s.find(&format!("\"{k}\"")).unwrap_or_else(|| panic!("missing {k}"));
        assert!(pos("op") < pos("path"));
        assert!(pos("path") < pos("pattern"));
        assert!(pos("pattern") < pos("glob"));
        assert!(pos("start_line") < pos("end_line"));
        assert!(pos("path") < pos("counts_only"));
        assert!(pos("counts_only") < pos("max_results"));

        let summary = format_grep_counts_summary(
            vec!["a.rs:3".into(), "b.rs:15".into(), "c.rs:7".into()].into_iter(),
            2,
        );
        assert!(summary.starts_with("total: 25 match(es) across 3 file(s)"), "{summary}");
        assert!(summary.contains("b.rs:15\nc.rs:7"), "{summary}");
        assert!(summary.contains("showing top 2 of 3"), "{summary}");
    }

    fn make_test_ctx(root: &Path) -> ToolContext {
        ToolContext {
            workspace_root: root.to_path_buf(),
            policy: std::sync::Arc::new(SecurityPolicy::new(
                crate::policy::WorkspacePolicy::single_root(root),
                None,
            )),
            read_cache: std::sync::Arc::new(crate::tools::cache::FileReadCache::new()),
            read_tracker: std::sync::Arc::new(crate::tools::cache::ReadTracker::new()),
            symbol_index: std::sync::Arc::new(crate::tools::symbols::SymbolIndex::new()),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: None,
        }
    }

    #[tokio::test]
    async fn read_file_returns_media_attachments_for_png_and_wav_and_preserves_text() {
        let dir = std::env::temp_dir().join(format!("bw-agent-fs-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("shot.png");
        let wav = dir.join("clip.wav");
        let empty = dir.join("empty.wav");
        let txt = dir.join("notes.txt");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\npayload").unwrap();
        std::fs::write(&wav, b"RIFFdemoWAVE").unwrap();
        std::fs::write(&empty, b"").unwrap();
        std::fs::write(&txt, "line1\nline2\n").unwrap();

        let ctx = make_test_ctx(&dir);
        let tool = ReadFileTool;

        let png_out = tool
            .execute(json!({ "path": "shot.png" }), &ctx, CancellationToken::new())
            .await;
        assert!(png_out.ok, "png failed: {}", png_out.content);
        assert_eq!(png_out.attachments.len(), 1);
        assert_eq!(png_out.attachments[0].kind, MediaKind::Image);
        assert_eq!(png_out.attachments[0].mime, "image/png");
        assert_eq!(png_out.attachments[0].name, "shot.png");
        assert_eq!(png_out.attachments[0].size_bytes, 15);
        assert!(png_out.content.contains("kind=image"));
        assert!(png_out.content.contains("image/png"));

        let wav_out = tool
            .execute(json!({ "path": "clip.wav" }), &ctx, CancellationToken::new())
            .await;
        assert!(wav_out.ok, "wav failed: {}", wav_out.content);
        assert_eq!(wav_out.attachments.len(), 1);
        assert_eq!(wav_out.attachments[0].kind, MediaKind::Audio);
        assert_eq!(wav_out.attachments[0].mime, "audio/wav");
        assert_eq!(wav_out.attachments[0].name, "clip.wav");
        assert_eq!(wav_out.attachments[0].size_bytes, 12);
        assert!(wav_out.content.contains("kind=audio"));
        assert!(wav_out.content.contains("audio/wav"));

        let empty_out = tool
            .execute(
                json!({ "path": "empty.wav" }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(!empty_out.ok);
        assert!(empty_out.content.contains("empty"), "got: {}", empty_out.content);
        assert!(empty_out.attachments.is_empty());

        assert!(media::validate_media_size(media::MAX_MEDIA_BYTES + 1).is_err());

        let txt_out = tool
            .execute(json!({ "path": "notes.txt" }), &ctx, CancellationToken::new())
            .await;
        assert!(txt_out.ok, "txt failed: {}", txt_out.content);
        assert!(txt_out.attachments.is_empty());
        assert!(txt_out.content.contains("1: line1"));
        assert!(txt_out.content.contains("2: line2"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_honors_filter_and_glob_without_silent_noop() {
        let dir = std::env::temp_dir().join(format!("bw-agent-fs-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("harness-probe")).unwrap();
        std::fs::write(dir.join("doc.pdf"), "pdf").unwrap();
        std::fs::write(dir.join("notes.txt"), "txt").unwrap();
        std::fs::write(dir.join("lib.rs"), "rs").unwrap();
        std::fs::write(dir.join("harness-probe/alpha.txt"), "a").unwrap();
        std::fs::write(dir.join("harness-probe/beta.txt"), "b").unwrap();
        std::fs::write(dir.join("harness-probe/gamma.txt"), "c").unwrap();

        let bogus_rg = PathBuf::from("rg-nonexistent-for-test");
        let pdfs = run_find_op(&json!({ "filter": "*.pdf" }), &dir, &dir, &bogus_rg).unwrap();
        assert_eq!(pdfs.lines().collect::<Vec<_>>(), vec!["doc.pdf"]);

        let txts = run_find_op(&json!({ "filter": "*.txt" }), &dir, &dir, &bogus_rg).unwrap();
        assert!(txts.contains("notes.txt"), "{txts}");
        assert!(txts.contains("harness-probe/alpha.txt"), "{txts}");
        assert!(!txts.contains("doc.pdf"), "{txts}");
        assert!(!txts.contains("lib.rs"), "{txts}");

        let probe = run_find_op(&json!({ "filter": "harness-probe*" }), &dir, &dir, &bogus_rg).unwrap();
        let probe_lines: Vec<&str> = probe.lines().collect();
        assert_eq!(probe_lines.len(), 3, "{probe}");
        assert!(probe.contains("harness-probe/alpha.txt"), "{probe}");
        assert!(probe.contains("harness-probe/beta.txt"), "{probe}");
        assert!(probe.contains("harness-probe/gamma.txt"), "{probe}");

        let none = run_find_op(&json!({ "glob": "*.nonexistent" }), &dir, &dir, &bogus_rg).unwrap();
        assert_eq!(none, "[no files]");

        let conflict = run_find_op(
            &json!({ "glob": "*.pdf", "filter": "*.txt" }),
            &dir,
            &dir,
            &bogus_rg,
        );
        assert!(conflict.is_err(), "expected conflict error");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn fs_batch_surfaces_partial_failure_at_batch_level() {
        let dir = std::env::temp_dir().join(format!("bw-agent-fs-batch-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.zig"), "pub fn main() void {}\n").unwrap();

        let ctx = make_test_ctx(&dir);
        let out = FsBatchTool
            .execute(
                json!({
                    "ops": [
                        { "op": "find", "path": ".", "filter": "*.zig" },
                        { "op": "grep", "path": ".", "filter": "*.zig" }
                    ]
                }),
                &ctx,
                CancellationToken::new(),
            )
            .await;

        assert!(!out.ok, "expected batch ok=false, got: {}", out.content);
        assert!(
            out.content
                .starts_with("[fs_batch: 1/2 op(s) failed — failed_ops: [1]]"),
            "unexpected header:\n{}",
            out.content
        );
        assert!(out.content.contains("main.zig"), "sibling find missing:\n{}", out.content);
        assert!(
            out.content.contains("ERROR"),
            "per-op ERROR tag missing:\n{}",
            out.content
        );
        assert!(
            out.content.contains("'pattern'") && out.content.contains("'glob'"),
            "helpful hint missing:\n{}",
            out.content
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_and_grep_skip_pycache_by_default_unless_explicitly_targeted() {
        let dir = std::env::temp_dir().join(format!("bw-agent-fs-noise-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("__pycache__")).unwrap();
        std::fs::write(dir.join("app.py"), "def main():\n    pass\n").unwrap();
        std::fs::write(
            dir.join("__pycache__/app.cpython-312.py"),
            "def main():\n    pass\n",
        )
        .unwrap();

        let bogus_rg = PathBuf::from("rg-nonexistent-for-test");
        let mut rg_candidates = vec![bogus_rg];
        let real_rg = PathBuf::from("rg");
        if Command::new(&real_rg)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            rg_candidates.push(real_rg);
        }

        for rg_bin in rg_candidates {
            let found = run_find_op(&json!({ "glob": "*.py" }), &dir, &dir, &rg_bin).unwrap();
            assert!(found.contains("app.py"), "[{rg_bin:?}] missing app.py:\n{found}");
            assert!(
                !found.contains("__pycache__"),
                "[{rg_bin:?}] should skip __pycache__ by default:\n{found}"
            );

            let grepped = run_grep_op(
                &json!({ "pattern": "def main", "glob": "*.py" }),
                &dir,
                &dir,
                &rg_bin,
            )
            .unwrap();
            assert!(grepped.contains("app.py"), "[{rg_bin:?}] missing app.py:\n{grepped}");
            assert!(
                !grepped.contains("__pycache__"),
                "[{rg_bin:?}] should skip __pycache__ by default:\n{grepped}"
            );

            let explicit = run_find_op(
                &json!({ "glob": "*.py" }),
                &dir.join("__pycache__"),
                &dir,
                &rg_bin,
            )
            .unwrap();
            assert!(
                explicit.contains("app.cpython-312.py"),
                "[{rg_bin:?}] explicit __pycache__ target should still list file:\n{explicit}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_nested_dir_glob_and_hidden_no_ignore_flags() {
        let dir = std::env::temp_dir().join(format!("bw-agent-fs-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs/sub/bt-111")).unwrap();
        std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(dir.join("docs/sub/bt-111/a.txt"), "ok").unwrap();
        std::fs::write(dir.join("docs/sub/bt-111/b.log"), "ignored").unwrap();
        std::fs::write(dir.join("docs/.secret"), "hidden").unwrap();

        let bogus_rg = PathBuf::from("rg-nonexistent-for-test");
        let mut rg_candidates = vec![(bogus_rg, false)];
        let real_rg = PathBuf::from("rg");
        if Command::new(&real_rg)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            rg_candidates.push((real_rg, true));
        }

        for (rg_bin, is_real_rg) in rg_candidates {
            let nested = run_find_op(&json!({ "filter": "bt-111" }), &dir, &dir, &rg_bin).unwrap();
            assert!(
                nested.contains("docs/sub/bt-111/a.txt"),
                "[{rg_bin:?}] expected nested bt-111 match:\n{nested}"
            );

            let default_docs = run_find_op(&json!({}), &dir.join("docs"), &dir, &rg_bin).unwrap();
            assert!(
                !default_docs.contains(".secret"),
                "[{rg_bin:?}] default find should skip .secret:\n{default_docs}"
            );

            let with_hidden =
                run_find_op(&json!({ "hidden": true }), &dir.join("docs"), &dir, &rg_bin).unwrap();
            assert!(
                with_hidden.contains(".secret"),
                "[{rg_bin:?}] hidden=true should include .secret:\n{with_hidden}"
            );

            if is_real_rg {
                assert!(
                    !default_docs.contains("b.log"),
                    "default rg find should honor .gitignore:\n{default_docs}"
                );
                let with_no_ignore = run_find_op(
                    &json!({ "no_ignore": true }),
                    &dir.join("docs"),
                    &dir,
                    &rg_bin,
                )
                .unwrap();
                assert!(
                    with_no_ignore.contains("b.log"),
                    "no_ignore=true should include .log:\n{with_no_ignore}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
