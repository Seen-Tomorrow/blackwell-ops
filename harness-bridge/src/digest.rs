//! Shared text distillation, log compaction, fence-safe UTF-8 truncation,
//! proportional batch budgeting, and BM25 chunk retrieval for `harness-bridge`.
//!
//! Pure Rust (`std` only, zero extra crate dependencies), keeping local-LLM
//! tool responses compact, structured, and token-efficient.

use std::collections::{HashMap, HashSet};

// ============================================================================
// 1. CommonMark Fenced Code Block State & UTF-8 Truncation
// ============================================================================

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub enum CodeFenceState {
    #[default]
    Outside,
    Inside {
        delim: char,
        width: usize,
    },
}

impl CodeFenceState {
    fn leading_fence(line: &str) -> Option<(char, usize, &str)> {
        let stripped = line.strip_suffix('\r').unwrap_or(line);
        let leading_spaces = stripped.bytes().take_while(|&b| b == b' ').count();
        if leading_spaces > 3 {
            return None;
        }
        let body = &stripped[leading_spaces..];
        let delim = body.chars().next()?;
        if delim != '`' && delim != '~' {
            return None;
        }
        let width = body.bytes().take_while(|&b| b == delim as u8).count();
        if width < 3 {
            return None;
        }
        Some((delim, width, &body[width..]))
    }

    /// Advances state by one line. Returns `true` when the line belongs to a fenced block.
    pub fn step(&mut self, line: &str) -> bool {
        match *self {
            Self::Outside => {
                if let Some((delim, width, rest)) = Self::leading_fence(line) {
                    if delim == '`' && rest.contains('`') {
                        return false;
                    }
                    *self = Self::Inside { delim, width };
                    return true;
                }
                false
            }
            Self::Inside { delim, width } => {
                if let Some((d, w, rest)) = Self::leading_fence(line) {
                    if d == delim && w >= width && rest.trim().is_empty() {
                        *self = Self::Outside;
                    }
                }
                true
            }
        }
    }

    pub fn closing_marker(&self) -> Option<String> {
        match *self {
            Self::Outside => None,
            Self::Inside { delim, width } => Some(delim.to_string().repeat(width)),
        }
    }
}

pub fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// Truncates `text` strictly within `max_bytes` on a UTF-8 boundary, closing
/// any open Markdown code fence so truncated output stays well-formed.
pub fn truncate_utf8_fence_safe(text: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if text.len() <= max_bytes {
        return text.to_string();
    }

    // Reserve a small tail room in case we must emit a closing fence.
    let probe_end = floor_char_boundary(text, max_bytes);
    let mut cut_end = probe_end;
    if let Some(nl) = text[..probe_end].rfind('\n') {
        if nl > probe_end / 2 {
            cut_end = nl;
        }
    }

    let mut fence = CodeFenceState::default();
    for line in text[..cut_end].lines() {
        fence.step(line);
    }

    if let Some(closing) = fence.closing_marker() {
        let suffix = format!("\n{closing}");
        let body_budget = max_bytes.saturating_sub(suffix.len());
        let mut safe_end = floor_char_boundary(text, body_budget);
        if let Some(nl) = text[..safe_end].rfind('\n') {
            if nl > safe_end / 2 {
                safe_end = nl;
            }
        }
        let mut recheck = CodeFenceState::default();
        for line in text[..safe_end].lines() {
            recheck.step(line);
        }
        let mut out = text[..safe_end].to_string();
        if let Some(cl) = recheck.closing_marker() {
            let sfx = format!("\n{cl}");
            if out.len() + sfx.len() <= max_bytes {
                out.push_str(&sfx);
            }
        }
        out
    } else {
        text[..cut_end].to_string()
    }
}

// ============================================================================
// 2. ANSI Stripping & Repetitive Build/Log Compaction
// ============================================================================

/// Strips ANSI CSI (`\x1b[...]`), OSC (`\x1b]...\x07` / ST), and 2-byte ESC sequences.
pub fn strip_ansi(input: &str) -> String {
    if !input.as_bytes().contains(&0x1b) {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    // CSI: ESC [ params intermediates final(0x40..=0x7E)
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' => {
                    // OSC: terminated by BEL (0x07) or ST (ESC \)
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'P' | b'X' | b'^' | b'_' => {
                    // DCS / SOS / PM / APC: terminated by ST (ESC \)
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    // 2-byte ESC sequence
                    i += 1;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_build_progress_chatter(trimmed: &str) -> bool {
    let prefixes = [
        "Compiling ",
        "Downloading ",
        "Downloaded ",
        "Fresh ",
        "Checking ",
        "Updating ",
        "Locking ",
        "Adding ",
        "Packaging ",
        "Documenting ",
        "Fetching ",
        "Building [",
        "npm http fetch ",
        "added ",
        "audited ",
    ];
    prefixes.iter().any(|p| trimmed.starts_with(p))
}

fn is_diagnostic_line(trimmed: &str) -> bool {
    let low = trimmed.to_ascii_lowercase();
    low.starts_with("error")
        || low.starts_with("warning")
        || low.starts_with("fatal")
        || low.starts_with("failed")
        || low.starts_with("panicked")
        || low.contains("error[e")
        || low.contains(": error:")
        || low.contains("thread '")
        || low.contains("test result:")
        || low.contains("failures:")
        || low.contains("--> ")
}

/// Cleans terminal output: strips ANSI escapes, resolves `\r` progress-bar overwrites,
/// collapses runs of repetitive build progress chatter, and folds consecutive duplicate lines.
pub fn compact_log(raw: &str) -> String {
    let cleaned = strip_ansi(raw);
    let mut logical_lines: Vec<String> = Vec::new();
    for segment in cleaned.split('\n') {
        let seg = segment.strip_suffix('\r').unwrap_or(segment);
        // Terminal carriage-return overwrite: keep only the last non-empty segment after `\r`.
        let effective = if seg.contains('\r') {
            seg.rsplit('\r')
                .find(|part| !part.trim().is_empty())
                .unwrap_or("")
        } else {
            seg
        };
        logical_lines.push(effective.to_string());
    }

    // Pass 1: fold runs of >= 4 build-progress chatter lines.
    let mut pass1: Vec<String> = Vec::with_capacity(logical_lines.len());
    let mut chatter_run: Vec<String> = Vec::new();
    let flush_chatter = |run: &mut Vec<String>, out: &mut Vec<String>| {
        if run.len() >= 4 {
            out.push(run[0].clone());
            out.push(format!(
                "[... {} similar build progress lines folded ...]",
                run.len() - 2
            ));
            out.push(run[run.len() - 1].clone());
        } else {
            out.append(run);
        }
        run.clear();
    };

    for line in logical_lines {
        let trimmed = line.trim();
        if !trimmed.is_empty() && is_build_progress_chatter(trimmed) && !is_diagnostic_line(trimmed)
        {
            chatter_run.push(line);
        } else {
            flush_chatter(&mut chatter_run, &mut pass1);
            pass1.push(line);
        }
    }
    flush_chatter(&mut chatter_run, &mut pass1);

    // Pass 2: fold consecutive identical lines (preserving blank line runs up to 1).
    let mut out: Vec<String> = Vec::with_capacity(pass1.len());
    let mut i = 0usize;
    while i < pass1.len() {
        let cur = &pass1[i];
        let mut count = 1usize;
        while i + count < pass1.len() && pass1[i + count] == *cur {
            count += 1;
        }
        if cur.trim().is_empty() {
            if !out.is_empty() && !out.last().is_some_and(|l| l.trim().is_empty()) {
                out.push(String::new());
            }
        } else if count >= 3 {
            out.push(format!("{cur}  [x{count}]"));
        } else {
            for _ in 0..count {
                out.push(cur.clone());
            }
        }
        i += count;
    }

    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

// ============================================================================
// 3. Proportional Water-Filling Batch Formatter
// ============================================================================

pub struct BatchEntry {
    pub label: String,
    pub ok: bool,
    pub body: String,
    pub elapsed_ms: u128,
}

/// Formats multiple tool/command outputs inside a strict total byte budget using
/// water-filling allocation so short results never get clipped by one verbose sibling.
pub fn format_budgeted_batch(entries: &[BatchEntry], total_budget_bytes: usize) -> String {
    if entries.is_empty() {
        return "[empty batch]".to_string();
    }
    let n = entries.len();
    let headers: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(idx, e)| {
            let status = if e.ok { "OK" } else { "ERR" };
            format!(
                "=== [{}/{}] {} ({}, {} ms) ===",
                idx + 1,
                n,
                e.label,
                status,
                e.elapsed_ms
            )
        })
        .collect();

    let header_bytes: usize = headers.iter().map(|h| h.len() + 2).sum::<usize>() + 96;
    let body_budget = total_budget_bytes.saturating_sub(header_bytes).max(n * 160);

    // Water-filling allocation across entries.
    let mut caps = vec![0usize; n];
    let mut undecided: Vec<usize> = (0..n).collect();
    let mut remaining = body_budget;

    while !undecided.is_empty() {
        let share = (remaining / undecided.len()).max(1);
        let mut next_undecided = Vec::new();
        let mut progressed = false;
        for idx in undecided {
            let need = entries[idx].body.len();
            if need <= share {
                caps[idx] = need;
                remaining = remaining.saturating_sub(need);
                progressed = true;
            } else {
                next_undecided.push(idx);
            }
        }
        if !progressed {
            let final_share = remaining / next_undecided.len().max(1);
            for idx in next_undecided {
                caps[idx] = final_share.max(120);
            }
            break;
        }
        undecided = next_undecided;
    }

    let mut sections = Vec::with_capacity(n);
    for (idx, e) in entries.iter().enumerate() {
        let cap = caps[idx];
        let body = if e.body.len() <= cap {
            e.body.clone()
        } else {
            let note_room = 88;
            let trimmed = truncate_utf8_fence_safe(&e.body, cap.saturating_sub(note_room));
            let omitted = e.body.len().saturating_sub(trimmed.len());
            format!("{trimmed}\n[... truncated {omitted} bytes to fit batch budget ...]")
        };
        sections.push(format!("{}\n{}", headers[idx], body));
    }

    sections.join("\n\n")
}

// ============================================================================
// 4. Structured Document Chunks, BM25 Retrieval, and Smart Digest
// ============================================================================

#[derive(Debug, Clone)]
pub struct DocChunk {
    pub start_line: usize,
    pub end_line: usize,
    pub level: u8,
    pub heading: String,
    pub breadcrumb: String,
    pub preview: String,
    pub is_boilerplate: bool,
}

fn markdown_heading(line: &str) -> Option<(u8, String)> {
    let raw = line.strip_suffix('\r').unwrap_or(line);
    let indent = raw.bytes().take_while(|&b| b == b' ').count();
    if indent > 3 {
        return None;
    }
    let s = &raw[indent..];
    let level = s.bytes().take_while(|&b| b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let after = &s[level..];
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let clean = after.trim().trim_end_matches('#').trim();
    if clean.is_empty() {
        return None;
    }
    Some((level as u8, clean.to_string()))
}

fn is_low_value_section(title: &str) -> bool {
    const LOW_VALUE_EXACT: &[&str] = &[
        "references",
        "bibliography",
        "footnotes",
        "see also",
        "external links",
        "table of contents",
        "navigation",
        "cookie policy",
        "privacy policy",
    ];
    const LOW_VALUE_PREFIXES: &[&str] = &[
        "trait implementations",
        "auto trait implementations",
        "blanket implementations",
    ];
    let norm = title.trim().to_ascii_lowercase();
    LOW_VALUE_EXACT.contains(&norm.as_str())
        || LOW_VALUE_PREFIXES.iter().any(|p| norm.starts_with(p))
}

fn preview_for_lines(lines: &[&str], start_idx: usize, end_idx: usize, heading_line: bool) -> String {
    let mut fence = CodeFenceState::default();
    let skip_first = if heading_line { 1 } else { 0 };
    for line in lines
        .iter()
        .take(end_idx)
        .skip(start_idx.saturating_add(skip_first))
    {
        if fence.step(line) {
            continue;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with("---") || t.starts_with("===") {
            continue;
        }
        let compact: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
        if compact.len() <= 120 {
            return compact;
        }
        let cut = floor_char_boundary(&compact, 117);
        return format!("{}...", &compact[..cut]);
    }
    String::new()
}

pub fn parse_markdown_chunks(text: &str) -> Vec<DocChunk> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let mut headings: Vec<(usize, u8, String)> = Vec::new();
    let mut fence = CodeFenceState::default();
    for (idx, line) in lines.iter().enumerate() {
        if fence.step(line) {
            continue;
        }
        if let Some((lvl, title)) = markdown_heading(line) {
            headings.push((idx, lvl, title));
        }
    }

    if headings.is_empty() {
        // Fallback: split flat text into ~80-line chunks for BM25 and overview.
        let step = 80usize;
        let mut out = Vec::new();
        let mut start = 0usize;
        while start < lines.len() {
            let end = (start + step).min(lines.len());
            let preview = preview_for_lines(&lines, start, end, false);
            out.push(DocChunk {
                start_line: start + 1,
                end_line: end,
                level: 1,
                heading: format!("Lines {}-{}", start + 1, end),
                breadcrumb: format!("Lines {}-{}", start + 1, end),
                preview,
                is_boilerplate: false,
            });
            start = end;
        }
        return out;
    }

    let mut chunks = Vec::with_capacity(headings.len() + 1);
    if headings[0].0 > 0 {
        let end = headings[0].0;
        let preview = preview_for_lines(&lines, 0, end, false);
        chunks.push(DocChunk {
            start_line: 1,
            end_line: end,
            level: 0,
            heading: "(Intro)".to_string(),
            breadcrumb: "(Intro)".to_string(),
            preview,
            is_boilerplate: false,
        });
    }

    let mut stack: Vec<(u8, String)> = Vec::new();
    for (pos, (line_idx, level, title)) in headings.iter().enumerate() {
        let end_idx = headings
            .get(pos + 1)
            .map(|(next_i, _, _)| *next_i)
            .unwrap_or(lines.len());
        while stack.last().is_some_and(|(l, _)| *l >= *level) {
            stack.pop();
        }
        stack.push((*level, title.clone()));
        let breadcrumb = stack
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join(" > ");
        let preview = preview_for_lines(&lines, *line_idx, end_idx, true);
        chunks.push(DocChunk {
            start_line: line_idx + 1,
            end_line: end_idx,
            level: *level,
            heading: title.clone(),
            breadcrumb,
            preview,
            is_boilerplate: is_low_value_section(title),
        });
    }

    chunks
}

pub fn format_numbered_lines(lines: &[&str], start_line: usize, end_line: usize) -> String {
    let start_idx = start_line.saturating_sub(1).min(lines.len());
    let end_idx = end_line.min(lines.len());
    let mut out = String::new();
    for (offset, line) in lines[start_idx..end_idx].iter().enumerate() {
        out.push_str(&format!("L{}: {}\n", start_idx + offset + 1, line));
    }
    out
}

/// Returns a compact line-numbered structural map when `text` exceeds `budget_bytes`,
/// or the line-numbered document directly when it already fits.
pub fn smart_digest(text: &str, budget_bytes: usize, drilldown_hint: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len();
    if total_lines == 0 {
        return "[empty document]".to_string();
    }

    // Fast path: full document fits within budget.
    if text.len() + total_lines * 6 <= budget_bytes {
        return format_numbered_lines(&lines, 1, total_lines);
    }

    let chunks = parse_markdown_chunks(text);
    let mut out = String::new();
    out.push_str(&format!(
        "[SMART DIGEST: {} lines, {} bytes, {} sections — condensed to fit {} B]\n",
        total_lines,
        text.len(),
        chunks.len(),
        budget_bytes
    ));

    // Include a short intro snippet (up to ~18% of budget) so the agent gets immediate context.
    let intro_budget = (budget_bytes / 5).clamp(600, 2000);
    let mut intro = String::new();
    let mut intro_shown = 0usize;
    for (idx, line) in lines.iter().enumerate().take(35) {
        let formatted = format!("L{}: {}\n", idx + 1, line);
        if intro.len() + formatted.len() > intro_budget {
            break;
        }
        intro.push_str(&formatted);
        intro_shown = idx + 1;
    }
    if !intro.is_empty() {
        out.push_str("\n--- TOP PREVIEW (L1-L");
        out.push_str(&intro_shown.to_string());
        out.push_str(") ---\n");
        out.push_str(&intro);
    }

    out.push_str("\n--- STRUCTURAL MAP ---\n");
    let hint_block = format!("\n{drilldown_hint}\n");
    let map_limit = budget_bytes.saturating_sub(hint_block.len() + 96);

    let mut omitted_sections = 0usize;
    let mut boilerplate_count = 0usize;
    for c in &chunks {
        if c.is_boilerplate {
            boilerplate_count += 1;
            continue;
        }
        let hashes = "#".repeat(c.level.clamp(1, 6) as usize);
        let entry = if c.preview.is_empty() {
            format!("L{}-L{}  {} {}\n", c.start_line, c.end_line, hashes, c.heading)
        } else {
            format!(
                "L{}-L{}  {} {} — {}\n",
                c.start_line, c.end_line, hashes, c.heading, c.preview
            )
        };
        if out.len() + entry.len() > map_limit {
            omitted_sections += 1;
            continue;
        }
        out.push_str(&entry);
    }

    if omitted_sections > 0 {
        out.push_str(&format!(
            "[... {omitted_sections} additional sections omitted from map; use query/find to jump ...]\n"
        ));
    }
    if boilerplate_count > 0 {
        out.push_str(&format!(
            "[skipped {boilerplate_count} boilerplate section(s) e.g. References/Trait Impls; use section/lines to read]\n"
        ));
    }
    out.push_str(&hint_block);
    truncate_utf8_fence_safe(&out, budget_bytes)
}

/// Extracts sections whose heading or breadcrumb matches `section_query` (case-insensitive).
pub fn extract_section(text: &str, section_query: &str, budget_bytes: usize) -> Result<String, String> {
    let q = section_query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Err("argument 'section' must not be empty".to_string());
    }
    let lines: Vec<&str> = text.lines().collect();
    let chunks = parse_markdown_chunks(text);

    // Prefer exact heading matches first, then substring matches on heading/breadcrumb.
    let mut matched: Vec<&DocChunk> = chunks
        .iter()
        .filter(|c| c.heading.to_ascii_lowercase() == q)
        .collect();
    if matched.is_empty() {
        matched = chunks
            .iter()
            .filter(|c| {
                c.heading.to_ascii_lowercase().contains(&q)
                    || c.breadcrumb.to_ascii_lowercase().contains(&q)
            })
            .collect();
    }
    if matched.is_empty() {
        let available: Vec<String> = chunks
            .iter()
            .filter(|c| !c.is_boilerplate)
            .take(12)
            .map(|c| format!("{} (L{}-L{})", c.heading, c.start_line, c.end_line))
            .collect();
        return Err(format!(
            "no section matched '{section_query}'. Available headings: {}",
            available.join(", ")
        ));
    }

    let mut out = String::new();
    for c in matched {
        let header = format!(
            "=== {} (L{}-L{}) ===\n",
            c.breadcrumb, c.start_line, c.end_line
        );
        if out.len() + header.len() >= budget_bytes {
            break;
        }
        out.push_str(&header);
        let body = format_numbered_lines(&lines, c.start_line, c.end_line);
        let avail = budget_bytes.saturating_sub(out.len());
        if body.len() <= avail {
            out.push_str(&body);
        } else {
            out.push_str(&truncate_utf8_fence_safe(&body, avail.saturating_sub(64)));
            out.push_str("\n[... section truncated; narrow with start_line/end_line ...]\n");
            break;
        }
        out.push('\n');
    }
    Ok(out.trim_end().to_string())
}

pub fn tokenize_bm25(text: &str) -> Vec<String> {
    const STOPWORDS: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "are", "was", "were", "have", "has",
        "not", "but", "you", "your", "can", "will", "all", "any", "into", "about", "more", "than",
        "also", "its", "use", "using", "used",
    ];
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            cur.push(ch.to_ascii_lowercase());
        } else if !cur.is_empty() {
            if cur.len() >= 2 && !STOPWORDS.contains(&cur.as_str()) {
                tokens.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 2 && !STOPWORDS.contains(&cur.as_str()) {
        tokens.push(cur);
    }
    tokens
}

/// BM25-ranked chunk retrieval over structured Markdown/text sections.
pub fn extract_query_bm25(text: &str, query: &str, budget_bytes: usize) -> Result<String, String> {
    let q_tokens = tokenize_bm25(query);
    if q_tokens.is_empty() {
        return Err("argument 'query' produced no searchable terms".to_string());
    }
    let lines: Vec<&str> = text.lines().collect();
    let base_chunks = parse_markdown_chunks(text);

    // Sub-split large chunks (> 55 lines) so BM25 pinpoints exact paragraphs instead of giant chapters.
    let mut subchunks: Vec<(usize, usize, String, bool)> = Vec::new();
    for c in &base_chunks {
        let len = c.end_line.saturating_sub(c.start_line).saturating_add(1);
        if len <= 55 {
            subchunks.push((c.start_line, c.end_line, c.breadcrumb.clone(), c.is_boilerplate));
        } else {
            let mut s = c.start_line;
            while s <= c.end_line {
                let e = (s + 44).min(c.end_line);
                subchunks.push((s, e, c.breadcrumb.clone(), c.is_boilerplate));
                if e == c.end_line {
                    break;
                }
                s += 36; // 8-line overlap
            }
        }
    }

    if subchunks.is_empty() {
        return Ok("[no matching passages]".to_string());
    }

    let n_docs = subchunks.len() as f64;
    let mut doc_tf: Vec<HashMap<String, usize>> = Vec::with_capacity(subchunks.len());
    let mut doc_lens: Vec<usize> = Vec::with_capacity(subchunks.len());
    let mut heading_sets: Vec<HashSet<String>> = Vec::with_capacity(subchunks.len());
    let mut df: HashMap<String, usize> = HashMap::new();

    for (start, end, breadcrumb, _) in &subchunks {
        let s_idx = start.saturating_sub(1).min(lines.len());
        let e_idx = (*end).min(lines.len());
        let body = lines[s_idx..e_idx].join("\n");
        let toks = tokenize_bm25(&body);
        doc_lens.push(toks.len().max(1));
        let mut tf: HashMap<String, usize> = HashMap::new();
        for t in toks {
            *tf.entry(t).or_insert(0) += 1;
        }
        for k in tf.keys() {
            *df.entry(k.clone()).or_insert(0) += 1;
        }
        doc_tf.push(tf);
        heading_sets.push(tokenize_bm25(breadcrumb).into_iter().collect());
    }

    let avgdl = doc_lens.iter().sum::<usize>() as f64 / n_docs.max(1.0);
    let k1 = 1.5_f64;
    let b = 0.75_f64;

    let unique_q: HashSet<&str> = q_tokens.iter().map(String::as_str).collect();
    let mut scored: Vec<(usize, f64)> = Vec::new();
    for (idx, (_, _, _, is_boiler)) in subchunks.iter().enumerate() {
        let dl = doc_lens[idx] as f64;
        let tf_map = &doc_tf[idx];
        let mut score = 0.0_f64;
        for qt in &unique_q {
            if let Some(&tf) = tf_map.get(*qt) {
                let df_val = *df.get(*qt).unwrap_or(&0) as f64;
                let idf = ((n_docs - df_val + 0.5) / (df_val + 0.5) + 1.0).ln();
                let tf_f = tf as f64;
                score += idf * ((tf_f * (k1 + 1.0)) / (tf_f + k1 * (1.0 - b + b * dl / avgdl)));
            }
            if heading_sets[idx].contains(*qt) {
                score += 1.25;
            }
        }
        if *is_boiler {
            score *= 0.4;
        }
        if score > 0.0 {
            scored.push((idx, score));
        }
    }

    if scored.is_empty() {
        return Ok(format!("[no passages matched query '{query}']"));
    }

    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut out = format!("[BM25 matches for '{query}']\n\n");
    let mut used_ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, score) in scored.into_iter().take(10) {
        let (start, end, ref breadcrumb, _) = subchunks[idx];
        if used_ranges
            .iter()
            .any(|&(s, e)| start <= e && end >= s)
        {
            continue;
        }
        let header = format!(
            "=== {} (L{}-L{}, score {:.2}) ===\n",
            breadcrumb, start, end, score
        );
        let body = format_numbered_lines(&lines, start, end);
        if out.len() + header.len() + 120 > budget_bytes {
            break;
        }
        out.push_str(&header);
        let avail = budget_bytes.saturating_sub(out.len());
        if body.len() <= avail {
            out.push_str(&body);
        } else {
            out.push_str(&truncate_utf8_fence_safe(&body, avail.saturating_sub(48)));
            out.push('\n');
            break;
        }
        out.push('\n');
        used_ranges.push((start, end));
    }

    Ok(out.trim_end().to_string())
}

/// Case-insensitive literal search with enclosing heading breadcrumb and ±2 context lines.
pub fn extract_find_matches(text: &str, needle: &str, budget_bytes: usize) -> Result<String, String> {
    let q = needle.trim();
    if q.is_empty() {
        return Err("argument 'find' must not be empty".to_string());
    }
    let q_low = q.to_ascii_lowercase();
    let lines: Vec<&str> = text.lines().collect();
    let chunks = parse_markdown_chunks(text);

    let mut hit_lines: Vec<usize> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if line.to_ascii_lowercase().contains(&q_low) {
            hit_lines.push(idx + 1);
            if hit_lines.len() >= 80 {
                break;
            }
        }
    }

    if hit_lines.is_empty() {
        return Ok(format!("[no occurrences of '{q}']"));
    }

    // Merge overlapping ±2 context windows.
    let mut windows: Vec<(usize, usize)> = Vec::new();
    for ln in hit_lines {
        let s = ln.saturating_sub(2).max(1);
        let e = (ln + 2).min(lines.len());
        if let Some(last) = windows.last_mut() {
            if s <= last.1 + 1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        windows.push((s, e));
    }

    let mut out = format!("[matches for '{q}']\n\n");
    for (s, e) in windows {
        let crumb = chunks
            .iter()
            .find(|c| s >= c.start_line && s <= c.end_line)
            .map(|c| c.breadcrumb.as_str())
            .unwrap_or("(document)");
        let block = format!(
            "=== {} (L{}-L{}) ===\n{}\n",
            crumb,
            s,
            e,
            format_numbered_lines(&lines, s, e)
        );
        if out.len() + block.len() > budget_bytes {
            out.push_str("[... additional matches truncated to fit budget ...]");
            break;
        }
        out.push_str(&block);
    }
    Ok(out.trim_end().to_string())
}

/// Returns an exact 1-based inclusive line slice bounded by `budget_bytes`.
pub fn extract_line_range(
    text: &str,
    start_line: usize,
    end_line: Option<usize>,
    budget_bytes: usize,
) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total == 0 {
        return Ok("[empty document]".to_string());
    }
    if start_line == 0 || start_line > total {
        return Err(format!(
            "start_line ({start_line}) out of bounds (document has {total} lines)"
        ));
    }
    let end = end_line.unwrap_or(total).min(total);
    if end < start_line {
        return Err(format!(
            "invalid line range: end_line ({end}) < start_line ({start_line})"
        ));
    }
    let mut out = String::new();
    let mut shown_end = start_line - 1;
    for ln in start_line..=end {
        let formatted = format!("L{ln}: {}\n", lines[ln - 1]);
        if out.len() + formatted.len() > budget_bytes.saturating_sub(72) {
            break;
        }
        out.push_str(&formatted);
        shown_end = ln;
    }
    if shown_end < end {
        out.push_str(&format!(
            "[showing L{start_line}-L{shown_end} of {total}; pass start_line={} to continue]",
            shown_end + 1
        ));
    }
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_and_compact_log_fold_noise_but_keep_errors() {
        let raw = "\x1b[32mCompiling\x1b[0m a v0.1\n\
                   Compiling b v0.1\n\
                   Compiling c v0.1\n\
                   Compiling d v0.1\n\
                   Compiling e v0.1\n\
                   \x1b[31merror[E0308]\x1b[0m: mismatched types\n\
                   repeat line\nrepeat line\nrepeat line\nrepeat line\n";
        let out = compact_log(raw);
        assert!(!out.contains('\x1b'));
        assert!(out.contains("similar build progress lines folded"));
        assert!(out.contains("error[E0308]: mismatched types"));
        assert!(out.contains("repeat line  [x4]"));
    }

    #[test]
    fn truncate_utf8_fence_safe_closes_open_fence_within_budget() {
        let md = "Intro\n```rust\nfn alpha() {}\nfn beta() {}\nfn gamma() {}\n```\nTail";
        let cut = truncate_utf8_fence_safe(md, 42);
        assert!(cut.len() <= 42);
        assert_eq!(cut.matches("```").count() % 2, 0, "unclosed fence in: {cut:?}");
    }

    #[test]
    fn smart_digest_and_bm25_find_buried_chapter() {
        let mut doc = String::from("# Guide\nIntro paragraph about setup.\n\n");
        for i in 1..=12 {
            doc.push_str(&format!("## Chapter {i}\n"));
            for j in 1..=25 {
                doc.push_str(&format!("Filler sentence {j} in chapter {i} about generic things.\n"));
            }
        }
        doc.push_str("## Chapter 13: Blackwell Tensor Cores\n");
        doc.push_str("FP4 NVFP4 quantization doubles throughput on SM120 Blackwell GPUs.\n");
        doc.push_str("## Trait Implementations\nNoise impl line.\n");

        let digest = smart_digest(&doc, 2200, "HINT: use section/query");
        assert!(digest.len() <= 2200);
        assert!(digest.contains("Chapter 13: Blackwell Tensor Cores"));
        assert!(digest.contains("skipped 1 boilerplate"));

        let bm25 = extract_query_bm25(&doc, "NVFP4 SM120 throughput", 2000).unwrap();
        assert!(bm25.contains("FP4 NVFP4 quantization doubles throughput"), "got: {bm25}");

        let sec = extract_section(&doc, "Blackwell Tensor", 2000).unwrap();
        assert!(sec.contains("SM120 Blackwell GPUs"), "got: {sec}");
    }

    #[test]
    fn proportional_batch_preserves_short_items_when_one_is_huge() {
        let entries = vec![
            BatchEntry {
                label: "tiny.rs".into(),
                ok: true,
                body: "fn ok() {}".into(),
                elapsed_ms: 1,
            },
            BatchEntry {
                label: "huge.log".into(),
                ok: true,
                body: "x".repeat(20_000),
                elapsed_ms: 5,
            },
        ];
        let out = format_budgeted_batch(&entries, 2000);
        assert!(out.contains("fn ok() {}"));
        assert!(out.contains("truncated"));
        assert!(out.len() <= 2400);
    }
}
