//! First-class native file editing (`edit_file` & `write_file`).
//!
//! `edit_file` properties:
//! - Exact-substring multi-hunk `edits: [{ old_text, new_text, start_line? }]`
//! - Unique-match enforcement (+ ±25-line `start_line` disambiguation)
//! - EOL-transparent matching that preserves original LF/CRLF file endings
//! - All-or-nothing in-memory validation before touching disk
//! - Helpful near-match diagnostic on miss so models recover in 1 turn
//! - Stale-read mtime conflict guard (`ReadTracker`) + immediate cache refresh
//! - SHA-256 before/after digests for `audit.jsonl` + compact diff preview

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::audit::sha256_hex;
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::cache::FileStamp;
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use std::path::Path;
use std::time::SystemTime;
use tokio_util::sync::CancellationToken;

const START_LINE_HINT_WINDOW: usize = 25;

pub struct EditFileTool;

impl Tool for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Edit
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Atomically apply 1 to 20 exact-substring edits to a workspace file in a single call (prefer batching all edits for a file into one edits[] array; emit parallel edit_file calls for multiple files). Validates all edits in memory before writing, preserves LF/CRLF, guards against stale reads (returning fresh content on conflict), and supports dry_run preview.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative or absolute file path" },
                    "edits": {
                        "type": "array",
                        "description": "Ordered list of exact-substring replacements to apply atomically",
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_text": { "type": "string", "description": "Exact existing text to replace (must match uniquely, or use start_line)" },
                                "new_text": { "type": "string", "description": "Replacement text (may be empty to delete)" },
                                "start_line": { "type": "integer", "minimum": 1, "description": "Optional 1-based line hint to disambiguate multiple matches within ±25 lines" }
                            },
                            "required": ["old_text", "new_text"]
                        }
                    },
                    "dry_run": { "type": "boolean", "description": "Preview the diff without writing to disk (default false)" },
                    "force": { "type": "boolean", "description": "Bypass stale-read mtime conflict guard (default false)" }
                },
                "required": ["path", "edits"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
        let count = args
            .get("edits")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        format!("{path} ({count} edit{})", if count == 1 { "" } else { "s" })
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), true) {
            return PolicyDecision::Deny {
                reason: "Tool 'edit_file' is disabled by active security policy".into(),
            };
        }
        if let Some(raw_path) = args.get("path").and_then(Value::as_str) {
            if let Err(decision) = policy.check_file_write(raw_path) {
                return decision;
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
        Box::pin(async move { run_edit_file(&args, ctx) })
    }
}

struct ParsedEdit {
    old_text: String,
    new_text: String,
    start_line: Option<usize>,
}

fn run_edit_file(args: &Value, ctx: &ToolContext) -> ToolOutput {
    let Some(raw_path) = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolOutput::err("Missing required string parameter 'path'");
    };

    let resolved = match ctx.policy.check_file_write(raw_path) {
        Ok(p) => p,
        Err(PolicyDecision::Deny { reason }) => return ToolOutput::err(reason),
        Err(_) => return ToolOutput::err("Write denied by security policy"),
    };

    let Some(edits_arr) = args.get("edits").and_then(Value::as_array) else {
        return ToolOutput::err("Missing required array parameter 'edits'");
    };
    if edits_arr.is_empty() {
        return ToolOutput::err("'edits' must contain at least 1 edit");
    }

    let mut parsed_edits = Vec::with_capacity(edits_arr.len());
    for (idx, item) in edits_arr.iter().enumerate() {
        let Some(old_text) = item.get("old_text").and_then(Value::as_str) else {
            return ToolOutput::err(format!("edits[{idx}] missing string 'old_text'"));
        };
        let Some(new_text) = item.get("new_text").and_then(Value::as_str) else {
            return ToolOutput::err(format!("edits[{idx}] missing string 'new_text'"));
        };
        if old_text.is_empty() {
            return ToolOutput::err(format!(
                "edits[{idx}].old_text cannot be empty (use write_file to create a file)"
            ));
        }
        let start_line = item
            .get("start_line")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        parsed_edits.push(ParsedEdit {
            old_text: old_text.to_string(),
            new_text: new_text.to_string(),
            start_line,
        });
    }

    let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
    let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);

    let meta = match std::fs::metadata(&resolved) {
        Ok(m) => m,
        Err(e) => return ToolOutput::err(format!("Cannot stat {}: {e}", resolved.display())),
    };
    let current_stamp = FileStamp {
        len: meta.len(),
        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
    };

    if !force {
        if let Some(seen) = ctx.read_tracker.get(&resolved) {
            if seen != current_stamp {
                // Include fresh numbered content (or relevant window) right in the conflict error
                // and refresh read_tracker so the model can immediately retry edit_file without
                // wasting an extra read_file turn.
                let snapshot = format_stale_refresh_snippet(
                    &resolved,
                    parsed_edits.first().and_then(|e| e.start_line),
                    ctx,
                );
                return ToolOutput::err(format!(
                    "Stale-read conflict: {} changed on disk since last read. Read tracker refreshed with current file state below — verify and re-issue edit_file directly:\n{snapshot}",
                    resolved.display()
                ));
            }
        }
    }

    let raw_bytes = match std::fs::read(&resolved) {
        Ok(b) => b,
        Err(e) => return ToolOutput::err(format!("Cannot read {}: {e}", resolved.display())),
    };
    let before_hash = sha256_hex(&raw_bytes);
    let has_utf8_bom = raw_bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
    let (decoded, _) = match crate::tools::cache::decode_text_bytes(&raw_bytes) {
        Ok(pair) => pair,
        Err(e) => return ToolOutput::err(e),
    };

    let uses_crlf = decoded.contains("\r\n");
    let norm_before = decoded.replace("\r\n", "\n");

    // Validate and locate every edit against the pre-edit snapshot (non-overlapping).
    let mut planned: Vec<(usize, usize, String, usize)> = Vec::with_capacity(parsed_edits.len());
    for (idx, edit) in parsed_edits.iter().enumerate() {
        let needle = edit.old_text.replace("\r\n", "\n");
        let replacement = edit.new_text.replace("\r\n", "\n");
        let matches: Vec<usize> = norm_before.match_indices(&needle).map(|(pos, _)| pos).collect();

        let chosen_pos = match matches.len() {
            0 => {
                let hint = build_miss_diagnostic(&norm_before, &needle, edit.start_line);
                return ToolOutput::err(format!(
                    "edits[{idx}] failed: exact old_text not found in {}.\n{hint}",
                    resolved.display()
                ));
            }
            1 => matches[0],
            _ => {
                let line_nums: Vec<usize> = matches
                    .iter()
                    .map(|&p| byte_offset_to_line(&norm_before, p))
                    .collect();
                if let Some(hint_line) = edit.start_line {
                    let exact: Vec<usize> = matches
                        .iter()
                        .copied()
                        .filter(|&p| byte_offset_to_line(&norm_before, p) == hint_line)
                        .collect();
                    if exact.len() == 1 {
                        exact[0]
                    } else {
                        let near: Vec<usize> = matches
                            .iter()
                            .copied()
                            .filter(|&p| {
                                let ln = byte_offset_to_line(&norm_before, p);
                                ln.abs_diff(hint_line) <= START_LINE_HINT_WINDOW
                            })
                            .collect();
                        if near.len() == 1 {
                            near[0]
                        } else {
                            return ToolOutput::err(format!(
                                "edits[{idx}] ambiguous: old_text matched {} times at lines {:?} (start_line={hint_line} did not isolate a single match). Add 1-2 surrounding context lines.",
                                matches.len(),
                                line_nums
                            ));
                        }
                    }
                } else {
                    return ToolOutput::err(format!(
                        "edits[{idx}] ambiguous: old_text matched {} times at lines {:?}. Provide start_line or add surrounding context.",
                        matches.len(),
                        line_nums
                    ));
                }
            }
        };

        let end_pos = chosen_pos + needle.len();
        planned.push((chosen_pos, end_pos, replacement, idx));
    }

    // Sort by start offset and reject overlapping edits before applying.
    planned.sort_by_key(|&(start, _, _, _)| start);
    for pair in planned.windows(2) {
        if pair[0].1 > pair[1].0 {
            return ToolOutput::err(format!(
                "edits[{}] and edits[{}] overlap in {}; combine them into a single edit.",
                pair[0].3,
                pair[1].3,
                resolved.display()
            ));
        }
    }

    // Apply from end to start so earlier byte offsets stay valid.
    let mut norm_after = norm_before.clone();
    for (start, end, replacement, _) in planned.iter().rev() {
        norm_after.replace_range(*start..*end, replacement);
    }

    let diff = render_compact_diff(&resolved, &ctx.workspace_root, &norm_before, &norm_after);

    if dry_run {
        return ToolOutput {
            ok: true,
            content: format!("[dry_run] {} edit(s) validated cleanly.\n{diff}", planned.len()),
            diff: Some(diff),
            file_path: Some(resolved.display().to_string()),
            file_sha256_before: Some(before_hash),
            ..Default::default()
        };
    }

    let final_text = if uses_crlf {
        norm_after.replace('\n', "\r\n")
    } else {
        norm_after
    };
    let mut out_bytes = Vec::with_capacity(final_text.len() + 3);
    if has_utf8_bom {
        out_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    out_bytes.extend_from_slice(final_text.as_bytes());
    let after_hash = sha256_hex(&out_bytes);

    if let Err(e) = write_file_safely(&resolved, &out_bytes) {
        return ToolOutput::err(e);
    }

    ctx.read_cache.invalidate(&resolved);
    ctx.symbol_index.refresh_file(&ctx.workspace_root, &resolved);
    if let Ok(new_meta) = std::fs::metadata(&resolved) {
        ctx.read_tracker.record(
            resolved.clone(),
            FileStamp {
                len: new_meta.len(),
                modified: new_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            },
        );
    }

    ToolOutput {
        ok: true,
        content: format!(
            "Applied {} edit(s) to {}.\n{diff}",
            planned.len(),
            resolved.display()
        ),
        diff: Some(diff),
        file_path: Some(resolved.display().to_string()),
        file_sha256_before: Some(before_hash),
        file_sha256_after: Some(after_hash),
        ..Default::default()
    }
}

// ============================================================================
// 2. write_file
// ============================================================================

pub struct WriteFileTool;

impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Edit
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Create a new file or overwrite an existing workspace file (UTF-8 / LF by default). Automatically creates parent directories. Set create_only=true to fail if the file already exists.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative or absolute file path" },
                    "content": { "type": "string", "description": "Full UTF-8 file contents to write" },
                    "create_only": { "type": "boolean", "description": "Refuse to overwrite an existing file (default false)" }
                },
                "required": ["path", "content"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
        let bytes = args
            .get("content")
            .and_then(Value::as_str)
            .map(str::len)
            .unwrap_or(0);
        format!("{path} ({bytes} B)")
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), true) {
            return PolicyDecision::Deny {
                reason: "Tool 'write_file' is disabled by active security policy".into(),
            };
        }
        if let Some(raw_path) = args.get("path").and_then(Value::as_str) {
            if let Err(decision) = policy.check_file_write(raw_path) {
                return decision;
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
        Box::pin(async move {
            let Some(raw_path) = args
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ToolOutput::err("Missing required string parameter 'path'");
            };
            let Some(content) = args.get("content").and_then(Value::as_str) else {
                return ToolOutput::err("Missing required string parameter 'content'");
            };
            let create_only = args
                .get("create_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let resolved = match ctx.policy.check_file_write(raw_path) {
                Ok(p) => p,
                Err(PolicyDecision::Deny { reason }) => return ToolOutput::err(reason),
                Err(_) => return ToolOutput::err("Write denied by security policy"),
            };

            if create_only && resolved.exists() {
                return ToolOutput::err(format!(
                    "File already exists and create_only=true: {}",
                    resolved.display()
                ));
            }

            let before_hash = std::fs::read(&resolved).ok().map(|b| sha256_hex(&b));
            if let Some(parent) = resolved.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return ToolOutput::err(format!(
                        "Failed to create parent directory {}: {e}",
                        parent.display()
                    ));
                }
            }

            // Normalize to LF unless the target is a Windows batch script.
            let is_batch = resolved
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"));
            let normalized = if is_batch {
                content.replace("\r\n", "\n").replace('\n', "\r\n")
            } else {
                content.replace("\r\n", "\n")
            };
            let bytes = normalized.as_bytes();
            let after_hash = sha256_hex(bytes);

            if let Err(e) = write_file_safely(&resolved, bytes) {
                return ToolOutput::err(e);
            }

            ctx.read_cache.invalidate(&resolved);
            ctx.symbol_index.refresh_file(&ctx.workspace_root, &resolved);
            if let Ok(meta) = std::fs::metadata(&resolved) {
                ctx.read_tracker.record(
                    resolved.clone(),
                    FileStamp {
                        len: meta.len(),
                        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    },
                );
            }

            let line_count = normalized.lines().count();
            ToolOutput {
                ok: true,
                content: format!(
                    "Wrote {} ({line_count} lines, {} bytes).",
                    resolved.display(),
                    bytes.len()
                ),
                file_path: Some(resolved.display().to_string()),
                file_sha256_before: before_hash,
                file_sha256_after: Some(after_hash),
                ..Default::default()
            }
        })
    }
}

fn write_file_safely(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

fn byte_offset_to_line(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1
}

fn build_miss_diagnostic(haystack: &str, needle: &str, start_line: Option<usize>) -> String {
    let lines: Vec<&str> = haystack.lines().collect();
    if let Some(hint) = start_line {
        let from = hint.saturating_sub(4).max(1);
        let to = (hint + 6).min(lines.len());
        if from <= to && !lines.is_empty() {
            let mut snippet = format!("Context around start_line={hint}:\n");
            for ln in from..=to {
                snippet.push_str(&format!("{ln:>4}: {}\n", lines[ln - 1]));
            }
            return snippet;
        }
    }
    if let Some(first_trimmed) = needle.lines().map(str::trim).find(|l| l.len() >= 6) {
        if let Some((idx, _)) = lines
            .iter()
            .enumerate()
            .find(|(_, l)| l.trim() == first_trimmed)
        {
            let from = idx.saturating_sub(2);
            let to = (idx + 4).min(lines.len().saturating_sub(1));
            let mut snippet = format!(
                "Closest trimmed-whitespace line match near line {}:\n",
                idx + 1
            );
            for i in from..=to {
                snippet.push_str(&format!("{:>4}: {}\n", i + 1, lines[i]));
            }
            return snippet;
        }
    }
    "Re-read the target line range with read_file to inspect exact whitespace and text.".to_string()
}

fn render_compact_diff(path: &Path, root: &Path, before: &str, after: &str) -> String {
    let rel = path
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"));
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix
        && new_end > prefix
        && old_lines[old_end - 1] == new_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    let mut out = format!("--- a/{rel}\n+++ b/{rel}\n");
    if prefix == old_end && prefix == new_end {
        out.push_str("(no textual changes)");
        return out;
    }

    let ctx_before = prefix.saturating_sub(2);
    let ctx_after = (old_end + 2).min(old_lines.len());
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_before + 1,
        ctx_after.saturating_sub(ctx_before),
        ctx_before + 1,
        (new_end + (ctx_after - old_end)).saturating_sub(ctx_before)
    ));
    for l in &old_lines[ctx_before..prefix] {
        out.push_str(&format!(" {l}\n"));
    }
    let max_hunk_lines = 40;
    let mut shown = 0;
    for l in &old_lines[prefix..old_end] {
        if shown >= max_hunk_lines {
            out.push_str(" ... (removed lines truncated)\n");
            break;
        }
        out.push_str(&format!("-{l}\n"));
        shown += 1;
    }
    shown = 0;
    for l in &new_lines[prefix..new_end] {
        if shown >= max_hunk_lines {
            out.push_str(" ... (added lines truncated)\n");
            break;
        }
        out.push_str(&format!("+{l}\n"));
        shown += 1;
    }
    for l in &old_lines[old_end..ctx_after] {
        out.push_str(&format!(" {l}\n"));
    }
    out
}

fn format_stale_refresh_snippet(
    resolved: &Path,
    hint_line: Option<usize>,
    ctx: &ToolContext,
) -> String {
    const MAX_INLINE_BYTES: usize = 8 * 1024;
    const MAX_INLINE_LINES: usize = 200;
    let Ok((text_arc, stamp, _)) = ctx.read_cache.read_text(resolved) else {
        return "[unable to read updated file]".to_string();
    };
    ctx.read_tracker.record(resolved.to_path_buf(), stamp);

    let lines: Vec<&str> = text_arc.lines().collect();
    if lines.is_empty() {
        return "[file is now empty]".to_string();
    }
    let (start_idx, end_idx) = if text_arc.len() <= MAX_INLINE_BYTES && lines.len() <= MAX_INLINE_LINES {
        (0usize, lines.len())
    } else if let Some(hint) = hint_line {
        let center = hint.saturating_sub(1).min(lines.len().saturating_sub(1));
        let lo = center.saturating_sub(30);
        let hi = (center + 31).min(lines.len());
        (lo, hi)
    } else {
        (0usize, lines.len().min(80))
    };

    let mut out = format!(
        "Current file ({} lines, showing {}-{}):\n",
        lines.len(),
        start_idx + 1,
        end_idx
    );
    for (offset, line) in lines[start_idx..end_idx].iter().enumerate() {
        let line_no = start_idx + offset + 1;
        let clean = line.strip_suffix('\r').unwrap_or(line);
        let formatted = format!("{line_no:>4}: {clean}\n");
        if out.len() + formatted.len() > MAX_INLINE_BYTES {
            out.push_str("... [truncated]\n");
            break;
        }
        out.push_str(&formatted);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WorkspacePolicy;
    use crate::tools::cache::{FileReadCache, ReadTracker};
    use std::sync::Arc;

    fn make_ctx(dir: &Path) -> ToolContext {
        ToolContext {
            workspace_root: dir.to_path_buf(),
            policy: Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(dir), None)),
            read_cache: Arc::new(FileReadCache::new()),
            read_tracker: Arc::new(ReadTracker::new()),
            symbol_index: Arc::new(crate::tools::symbols::SymbolIndex::new()),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: None,
        }
    }

    #[test]
    fn edit_file_preserves_crlf_validates_atomically_and_guards_stale_reads() {
        let dir = std::env::temp_dir().join(format!("bw-agent-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.rs");
        std::fs::write(&file, "fn a() -> i32 {\r\n    1\r\n}\r\nfn b() -> i32 {\r\n    1\r\n}\r\n")
            .unwrap();

        let ctx = make_ctx(&dir);
        // Read first to populate cache + ReadTracker.
        let (_, stamp, _) = ctx.read_cache.read_text(&file).unwrap();
        ctx.read_tracker.record(file.clone(), stamp);

        // Ambiguous without start_line must fail atomically.
        let ambig = run_edit_file(
            &json!({
                "path": "sample.rs",
                "edits": [{ "old_text": "    1", "new_text": "    2" }]
            }),
            &ctx,
        );
        assert!(!ambig.ok);
        assert!(ambig.content.contains("ambiguous"));

        // With start_line=5 it disambiguates fn b() and preserves CRLF.
        let ok_res = run_edit_file(
            &json!({
                "path": "sample.rs",
                "edits": [{ "old_text": "    1", "new_text": "    42", "start_line": 5 }]
            }),
            &ctx,
        );
        assert!(ok_res.ok, "expected ok: {}", ok_res.content);
        let disk = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            disk,
            "fn a() -> i32 {\r\n    1\r\n}\r\nfn b() -> i32 {\r\n    42\r\n}\r\n"
        );
        assert!(ok_res.file_sha256_before.is_some());
        assert!(ok_res.file_sha256_after.is_some());

        // External write changes length -> stale-read conflict rejected WITH current content
        // and refreshed read_tracker so immediate retry succeeds without a separate read_file.
        std::fs::write(&file, "fn external_change() {}\r\n").unwrap();
        let stale = run_edit_file(
            &json!({
                "path": "sample.rs",
                "edits": [{ "old_text": "external_change", "new_text": "x" }]
            }),
            &ctx,
        );
        assert!(!stale.ok);
        assert!(stale.content.contains("Stale-read conflict"));
        assert!(stale.content.contains("fn external_change() {}"));

        let retry = run_edit_file(
            &json!({
                "path": "sample.rs",
                "edits": [{ "old_text": "external_change", "new_text": "updated_fn" }]
            }),
            &ctx,
        );
        assert!(retry.ok, "immediate retry after stale refresh should succeed: {}", retry.content);
        assert!(std::fs::read_to_string(&file).unwrap().contains("updated_fn"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
