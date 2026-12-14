//! Text distillation, fence-safe UTF-8 truncation, ANSI stripping, build-log
//! compaction, and proportional water-filling batch budgets for `bw-agent`.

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

pub fn truncate_utf8_fence_safe(text: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if text.len() <= max_bytes {
        return text.to_string();
    }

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
            out.push('\n');
            out.push_str(&cl);
        }
        out
    } else {
        text[..cut_end].to_string()
    }
}

/// Strips ANSI CSI/OSC escape sequences and resolves `\r` progress overwrites.
pub fn strip_ansi_and_progress(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i < bytes.len() && bytes[i] == b'[' {
                i += 1;
                while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else if i < bytes.len() && bytes[i] == b']' {
                i += 1;
                while i < bytes.len() && bytes[i] != 0x07 {
                    if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == 0x07 {
                    i += 1;
                }
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    // Collapse carriage-return overwrite bars on each line.
    out.lines()
        .map(|line| {
            if line.contains('\r') {
                line.rsplit('\r')
                    .find(|seg| !seg.trim().is_empty())
                    .unwrap_or("")
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Compacts repetitive compiler / test output (`Compiling ...`, `Downloading ...`,
/// consecutive duplicate lines) while preserving errors, warnings, and summary lines.
pub fn compact_build_log(raw: &str) -> String {
    let clean = strip_ansi_and_progress(raw);
    let mut out: Vec<String> = Vec::new();
    let mut compiling_run = 0usize;
    let mut last_line: Option<String> = None;
    let mut dup_count = 0usize;

    let flush_dups = |out: &mut Vec<String>, dup_count: &mut usize| {
        if *dup_count > 0 {
            out.push(format!("  ... (repeated {} more times)", *dup_count));
            *dup_count = 0;
        }
    };
    let flush_compiling = |out: &mut Vec<String>, compiling_run: &mut usize| {
        if *compiling_run > 3 {
            out.push(format!("  ... ({} crates compiled/downloaded)", *compiling_run));
        }
        *compiling_run = 0;
    };

    for line in clean.lines() {
        let trimmed = line.trim();
        let is_noisy_progress = trimmed.starts_with("Compiling ")
            || trimmed.starts_with("Downloading ")
            || trimmed.starts_with("Downloaded ")
            || trimmed.starts_with("Checking ")
            || trimmed.starts_with("Fresh ");
        if is_noisy_progress {
            flush_dups(&mut out, &mut dup_count);
            compiling_run += 1;
            if compiling_run <= 3 {
                out.push(line.to_string());
            }
            last_line = None;
            continue;
        }
        flush_compiling(&mut out, &mut compiling_run);

        if last_line.as_deref() == Some(line) && !trimmed.is_empty() {
            dup_count += 1;
            continue;
        }
        flush_dups(&mut out, &mut dup_count);
        out.push(line.to_string());
        last_line = Some(line.to_string());
    }

    flush_compiling(&mut out, &mut compiling_run);
    flush_dups(&mut out, &mut dup_count);
    out.join("\n")
}

#[derive(Debug, Clone)]
pub struct BatchEntry {
    pub header: String,
    pub body: String,
}

/// Formats multiple batch outputs under `total_budget` bytes using proportional
/// water-filling: short entries keep 100% of their output while surplus budget
/// flows evenly to larger entries.
pub fn format_batch_waterfill(entries: Vec<BatchEntry>, total_budget: usize) -> String {
    if entries.is_empty() {
        return String::new();
    }

    let n = entries.len();
    let header_overhead: usize = entries.iter().map(|e| e.header.len() + 4).sum();
    let body_budget = total_budget.saturating_sub(header_overhead);

    let mut caps = vec![0usize; n];
    let mut remaining_budget = body_budget;
    let mut active: Vec<usize> = (0..n).collect();

    while !active.is_empty() && remaining_budget > 0 {
        let share = (remaining_budget / active.len()).max(1);
        let mut next_active = Vec::new();
        let mut progress = false;

        for idx in active {
            let need = entries[idx].body.len().saturating_sub(caps[idx]);
            if need == 0 {
                continue;
            }
            let grant = need.min(share).min(remaining_budget);
            if grant == 0 {
                continue;
            }
            caps[idx] += grant;
            remaining_budget = remaining_budget.saturating_sub(grant);
            progress = true;
            if caps[idx] < entries[idx].body.len() {
                next_active.push(idx);
            }
        }
        if !progress {
            break;
        }
        active = next_active;
    }

    let mut sections = Vec::with_capacity(n);
    for (idx, entry) in entries.into_iter().enumerate() {
        let rendered = if entry.body.len() <= caps[idx] {
            entry.body
        } else {
            let note = format!(
                "\n... [truncated to {} / {} B]",
                caps[idx],
                entry.body.len()
            );
            let inner = truncate_utf8_fence_safe(
                &entry.body,
                caps[idx].saturating_sub(note.len()),
            );
            format!("{inner}{note}")
        };
        sections.push(format!("{}\n{}", entry.header, rendered));
    }

    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waterfill_gives_short_entries_full_body_and_splits_surplus() {
        let entries = vec![
            BatchEntry {
                header: "=== A ===".into(),
                body: "short".into(),
            },
            BatchEntry {
                header: "=== B ===".into(),
                body: "x".repeat(500),
            },
        ];
        let out = format_batch_waterfill(entries, 300);
        assert!(out.contains("short"));
        assert!(out.contains("[truncated to"));
        assert!(out.len() <= 350);
    }

    #[test]
    fn strip_ansi_clears_color_codes() {
        let raw = "\x1b[31merror[E0308]\x1b[0m: mismatched types";
        assert_eq!(strip_ansi_and_progress(raw), "error[E0308]: mismatched types");
    }
}
