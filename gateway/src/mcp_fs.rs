//! Lightweight in-process MCP (Streamable HTTP) filesystem/search tools for the
//! embedded Codex harness: `read_file`, `grep_search`, and `find_files`.
//!
//! Mounted at `POST /mcp` on the existing local Seat Router (`127.0.0.1:{port}`).
//! Eliminates Windows PowerShell quoting friction for local models.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MAX_READ_LINES: usize = 400;
const MAX_READ_BYTES: usize = 32 * 1024;
const MAX_FILE_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_GREP_MATCHES_DEFAULT: usize = 100;
const MAX_GREP_MATCHES_CAP: usize = 200;
const MAX_GREP_COLUMNS: &str = "1000";
const MAX_FIND_FILES_DEFAULT: usize = 200;
const MAX_FIND_FILES_CAP: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolsConfig {
    pub fs: bool,
    pub win: bool,
    pub net: bool,
    pub web: bool,
    pub elevated: bool,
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
            "description": "Read a text file with 1-based line numbers. Supports UTF-8 (strips BOM), UTF-16LE/BE (with BOM), lossy UTF-8 fallback, and LF/CRLF/lone-CR line endings. Capped at 400 lines and 32 KB per call (long single lines truncated at 32 KB). Relative paths resolve against `root` or the active workspace root. Rejects reversed ranges (end_line < start_line).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or workspace-relative file path" },
                    "root": { "type": "string", "description": "Optional explicit workspace root for resolving relative paths" },
                    "start_line": { "type": "integer", "minimum": 1, "description": "1-based inclusive start line (default 1)" },
                    "end_line": { "type": "integer", "minimum": 1, "description": "1-based inclusive end line (must be >= start_line)" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "grep_search",
            "description": "Fast regex search via bundled ripgrep (--crlf, --no-config, --max-columns 1000). Respects .gitignore and skips hidden files unless hidden/no_ignore are true. Globs normalize '\\' to '/' and are case-insensitive on Windows by default. Relative paths resolve against `root` or the active workspace root. Default max_results=100 (cap 200).",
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
                    "hidden": { "type": "boolean", "description": "Search hidden files and directories (--hidden, default false)" },
                    "no_ignore": { "type": "boolean", "description": "Ignore .gitignore/.ignore files (--no-ignore, default false)" },
                    "follow": { "type": "boolean", "description": "Follow symlinks/junctions (--follow, default false)" },
                    "text": { "type": "boolean", "description": "Search binary files as text (--text, default false)" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum matching lines (default 100, cap 200)" }
                },
                "required": ["pattern"]
            }
        },
        {
            "name": "find_files",
            "description": "List files via bundled ripgrep (--files --no-config). Respects .gitignore and skips hidden files unless hidden/no_ignore are true. Globs normalize '\\' to '/' and are case-insensitive on Windows by default. Relative paths resolve against `root` or the active workspace root. Default max_results=200 (cap 500).",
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
    // Expand Windows %VAR% tokens.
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
            return Ok(PathBuf::from(expanded));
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
    if let Some(end) = requested_end {
        if end < start_line {
            return Err(format!(
                "invalid line range: end_line ({end}) < start_line ({start_line})"
            ));
        }
    }

    let meta = std::fs::metadata(&resolved).map_err(|e| {
        format!(
            "read_file '{raw_path}' failed: {e} (resolved: {}, root: {})",
            resolved.display(),
            root.display()
        )
    })?;
    if meta.is_dir() {
        return Err(format!(
            "read_file '{raw_path}' failed: path is a directory, use find_files instead (resolved: {}, root: {})",
            resolved.display(),
            root.display()
        ));
    }
    if meta.len() > MAX_FILE_READ_BYTES {
        return Err(format!(
            "read_file '{raw_path}' failed: file size ({} bytes) exceeds 16 MiB limit (resolved: {})",
            meta.len(),
            resolved.display()
        ));
    }

    let mut file = std::fs::File::open(&resolved).map_err(|e| {
        format!(
            "read_file '{raw_path}' failed: {e} (resolved: {}, root: {})",
            resolved.display(),
            root.display()
        )
    })?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_FILE_READ_BYTES) as usize);
    file.read_to_end(&mut bytes).map_err(|e| {
        format!(
            "read_file '{raw_path}' read error: {e} (resolved: {})",
            resolved.display()
        )
    })?;

    let (decoded, encoding_note) = decode_text_bytes(&bytes);
    let lines = split_lines_all_endings(&decoded);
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
    let hidden = parse_optional_bool(args, "hidden", false)?;
    let no_ignore = parse_optional_bool(args, "no_ignore", false)?;
    let follow = parse_optional_bool(args, "follow", false)?;
    let text_mode = parse_optional_bool(args, "text", false)?;
    let max_results =
        parse_optional_usize(args, "max_results", 1, MAX_GREP_MATCHES_CAP)?
            .unwrap_or(MAX_GREP_MATCHES_DEFAULT);

    let (rg_bin, _is_bundled) = resolve_rg_binary();
    let mut cmd = Command::new(rg_bin);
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
        // Exit code 1 = normal "no matches" in ripgrep.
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
            "\n[truncated to {max_results} matches; narrow path/glob or raise max_results]"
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
            "serverInfo": { "name": "blackwell-fs", "version": "0.3.0" }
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
            }
            if mcp_cfg.net {
                tools.extend(crate::mcp_net::tool_definitions());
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
                        "read_file" | "grep_search" | "find_files" if !mcp_cfg.fs => Err(format!(
                            "tool '{name}' is disabled in Harness config (Filesystem MCP is OFF)"
                        )),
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
                            if !mcp_cfg.win =>
                        {
                            Err(format!(
                                "tool '{name}' is disabled in Harness config (Windows Service MCP is OFF)"
                            ))
                        }
                        "win_net_adapters" | "win_net_diag" | "win_firewall_rules"
                            if !mcp_cfg.net =>
                        {
                            Err(format!(
                                "tool '{name}' is disabled in Harness config (Network Servicing MCP is OFF)"
                            ))
                        }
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
    fn read_file_handles_bom_utf16_lone_cr_reversed_range_and_long_first_line() {
        let dir = temp_fixture_dir("read");

        // UTF-8 BOM stripped
        let utf8_bom = dir.join("bom.txt");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"bom-alpha\nsecond\n");
        std::fs::write(&utf8_bom, bytes).unwrap();
        let out = run_read_file(&json!({ "path": "bom.txt" }), Some(&dir)).unwrap();
        assert!(out.starts_with("1: bom-alpha\n"), "got: {out:?}");
        assert!(!out.contains('\u{feff}'));

        // UTF-16LE with BOM
        let utf16 = dir.join("utf16.txt");
        let mut u16_bytes = vec![0xFF, 0xFE];
        for cu in "hello\r\nworld".encode_utf16() {
            u16_bytes.extend_from_slice(&cu.to_le_bytes());
        }
        std::fs::write(&utf16, u16_bytes).unwrap();
        let out = run_read_file(&json!({ "path": "utf16.txt" }), Some(&dir)).unwrap();
        assert_eq!(out, "1: hello\n2: world\n");

        // Lone CR normalized
        let lone_cr = dir.join("cr.txt");
        std::fs::write(&lone_cr, b"one\rtwo\rthree").unwrap();
        let out = run_read_file(&json!({ "path": "cr.txt" }), Some(&dir)).unwrap();
        assert_eq!(out, "1: one\n2: two\n3: three\n");

        // Reversed range returns clear error (no panic)
        let err = run_read_file(
            &json!({ "path": "cr.txt", "start_line": 3, "end_line": 1 }),
            Some(&dir),
        )
        .unwrap_err();
        assert!(err.contains("end_line (1) < start_line (3)"));

        // First line > 32 KB is truncated cleanly
        let huge = dir.join("huge.txt");
        std::fs::write(&huge, "x".repeat(45_000)).unwrap();
        let out = run_read_file(&json!({ "path": "huge.txt" }), Some(&dir)).unwrap();
        assert!(out.len() <= MAX_READ_BYTES + 64);
        assert!(out.contains("[line truncated at 32 KB]"));

        // Strict numeric validation rejects string/float/negative
        assert!(run_read_file(&json!({ "path": "cr.txt", "start_line": "2" }), Some(&dir)).is_err());
        assert!(run_read_file(&json!({ "path": "cr.txt", "start_line": -1 }), Some(&dir)).is_err());

        // Quoted path works
        let quoted = format!("\"{}\"", lone_cr.display());
        let out = run_read_file(&json!({ "path": quoted }), Some(&dir)).unwrap();
        assert!(out.contains("1: one"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_and_find_handle_crlf_errors_globs_and_options() {
        ensure_rg_on_path();
        let dir = temp_fixture_dir("rg");

        // CRLF file
        std::fs::write(dir.join("crlf.txt"), b"alpha\r\nbeta\r\n").unwrap();
        let out = run_grep_search(
            &json!({ "pattern": "^alpha$", "path": "crlf.txt" }),
            Some(&dir),
        )
        .unwrap();
        assert!(out.contains("1:alpha"), "got: {out}");

        // Multiline + PCRE2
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

        // find_files propagates nonexistent path & bad glob as errors (not [no files found])
        assert!(run_find_files(&json!({ "path": "does-not-exist-xyz" }), Some(&dir)).is_err());
        assert!(run_find_files(&json!({ "path": ".", "glob": "[" }), Some(&dir)).is_err());

        // Strict bool validation rejects string "true"
        assert!(run_grep_search(
            &json!({ "pattern": "alpha", "case_insensitive": "true" }),
            Some(&dir)
        )
        .is_err());

        // Hidden file found only when hidden=true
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

        // Hidden file excluded by default in find_files (even with glob) unless hidden=true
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

        // Relative read_file resolves against workspace_root (not process CWD)
        let read_res: Value = client
            .post(&url)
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

        // Relative find_files with glob
        let find_res: Value = client
            .post(&url)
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
}
