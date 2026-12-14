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
    let body = out.join("\n");
    if let Some(diag) = extract_structured_diagnostics(&clean) {
        format!("{diag}\n---\n{body}")
    } else {
        body
    }
}

/// Automatically detects compiler errors, warnings, and test pass/fail summaries
/// across Rust/Cargo, Zig, TypeScript (`tsc`), Vitest/Jest, Pytest, and C/C++/CUDA,
/// prepending a compact structured summary right at line 1 of `exec_batch` output
/// so models never waste turns parsing raw logs and key errors are never truncated.
pub fn extract_structured_diagnostics(clean: &str) -> Option<String> {
    const MAX_ERRORS: usize = 16;
    const MAX_FAILS: usize = 16;

    let lines: Vec<&str> = clean.lines().collect();
    let mut errors: Vec<String> = Vec::new();
    let mut warning_count: usize = 0;
    let mut failing_tests: Vec<String> = Vec::new();
    let mut passed_total: usize = 0;
    let mut failed_total: usize = 0;
    let mut saw_test_summary = false;

    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim();

        // 1. Rust / Cargo errors & warnings (`error[E0308]: msg` + next `--> file:line:col`)
        if (trimmed.starts_with("error[") || trimmed.starts_with("error:"))
            && !trimmed.starts_with("error: could not compile")
            && !trimmed.starts_with("error: aborting due to")
            && !trimmed.starts_with("error: process didn't exit")
        {
            let loc = find_rust_arrow_location(&lines, i + 1);
            let entry = match loc {
                Some(l) => format!("ERROR {l} — {trimmed}"),
                None => format!("ERROR {trimmed}"),
            };
            push_unique_capped(&mut errors, entry, MAX_ERRORS);
            i += 1;
            continue;
        }
        if trimmed.starts_with("warning:") && !trimmed.starts_with("warning: `") {
            warning_count += 1;
            i += 1;
            continue;
        }

        // 2. Zig / GCC / Clang / tsc colon format: `path:line:col: error: msg` or `path:line:col - error TSxxxx: msg`
        if let Some((sev, loc, msg)) = parse_colon_diagnostic(trimmed) {
            if sev == "error" {
                push_unique_capped(&mut errors, format!("ERROR {loc} — {msg}"), MAX_ERRORS);
            } else if sev == "warning" {
                warning_count += 1;
            }
            i += 1;
            continue;
        }

        // 3. TypeScript / MSVC / NVCC paren format: `file(line,col): error TS1234: msg`
        if let Some((sev, loc, msg)) = parse_paren_diagnostic(trimmed) {
            if sev == "error" {
                push_unique_capped(&mut errors, format!("ERROR {loc} — {msg}"), MAX_ERRORS);
            } else if sev == "warning" {
                warning_count += 1;
            }
            i += 1;
            continue;
        }

        // 4. Cargo test failure line: `test foo::bar ... FAILED`
        if let Some(rest) = trimmed.strip_prefix("test ") {
            if let Some(name) = rest.strip_suffix(" ... FAILED") {
                push_unique_capped(&mut failing_tests, name.trim().to_string(), MAX_FAILS);
            }
        }

        // 5. Cargo test summary: `test result: FAILED. 10 passed; 2 failed; 0 ignored`
        if trimmed.starts_with("test result:") {
            if let Some((p, f)) = parse_passed_failed_counts(trimmed) {
                passed_total += p;
                failed_total += f;
                saw_test_summary = true;
            }
            i += 1;
            continue;
        }

        // 6. Zig test failures & summaries (`1/5 test.foo...FAIL (Error)` / `All N tests passed.` / `N passed; M skipped; K failed.`)
        if trimmed.contains("...FAIL") || trimmed.starts_with("FAIL (") {
            push_unique_capped(&mut failing_tests, trimmed.to_string(), MAX_FAILS);
        }
        if let Some(rest) = trimmed.strip_prefix("All ") {
            if let Some(num_str) = rest.strip_suffix(" tests passed.") {
                if let Ok(n) = num_str.trim().parse::<usize>() {
                    passed_total += n;
                    saw_test_summary = true;
                }
            }
        } else if trimmed.contains(" passed;") && trimmed.contains(" failed") {
            if let Some((p, f)) = parse_passed_failed_counts(trimmed) {
                passed_total += p;
                failed_total += f;
                saw_test_summary = true;
            }
        }

        // 7. Pytest (`FAILED path::test_fn ...` / `2 failed, 15 passed in 0.4s`)
        if let Some(rest) = trimmed.strip_prefix("FAILED ") {
            if !rest.is_empty() {
                push_unique_capped(&mut failing_tests, rest.to_string(), MAX_FAILS);
            }
        }
        if (trimmed.starts_with('=') && trimmed.ends_with('='))
            || trimmed.starts_with("Tests ")
            || trimmed.starts_with("Test Files ")
        {
            if let Some((p, f)) = parse_passed_failed_counts(trimmed) {
                if !trimmed.starts_with("Test Files ") {
                    passed_total += p;
                    failed_total += f;
                    saw_test_summary = true;
                }
            }
        }

        // 8. Vitest / Jest failing spec header (`FAIL  src/foo.test.ts > ...` or `× test name`)
        if let Some(rest) = trimmed.strip_prefix("FAIL  ") {
            if !rest.is_empty() {
                push_unique_capped(&mut failing_tests, rest.trim().to_string(), MAX_FAILS);
            }
        }

        i += 1;
    }

    if errors.is_empty() && failing_tests.is_empty() && !saw_test_summary {
        return None;
    }

    let mut header_parts = Vec::new();
    if !errors.is_empty() || warning_count > 0 {
        header_parts.push(format!(
            "{} error(s), {} warning(s)",
            errors.len(),
            warning_count
        ));
    }
    if saw_test_summary || !failing_tests.is_empty() {
        let eff_failed = failed_total.max(failing_tests.len());
        header_parts.push(format!("tests: {passed_total} passed, {eff_failed} failed"));
    }

    let mut out = Vec::with_capacity(1 + errors.len() + failing_tests.len());
    out.push(format!("[DIAGNOSTICS: {}]", header_parts.join(" | ")));
    for e in errors {
        out.push(format!("  {e}"));
    }
    for f in failing_tests {
        out.push(format!("  FAIL  {f}"));
    }
    Some(out.join("\n"))
}

fn push_unique_capped(list: &mut Vec<String>, item: String, cap: usize) {
    if list.len() < cap && !list.contains(&item) {
        list.push(item);
    }
}

fn find_rust_arrow_location(lines: &[&str], start: usize) -> Option<String> {
    for line in lines.iter().skip(start).take(3) {
        let t = line.trim();
        if let Some(loc) = t.strip_prefix("--> ") {
            return Some(loc.trim().to_string());
        }
    }
    None
}

fn parse_colon_diagnostic(line: &str) -> Option<(&'static str, String, String)> {
    // Handles `path:line:col: error: msg`, `path:line:col: warning: msg`,
    // and `path:line:col - error TS2345: msg`.
    for (needle, sev) in [
        (": error:", "error"),
        (": fatal error:", "error"),
        (" - error ", "error"),
        (": warning:", "warning"),
        (" - warning ", "warning"),
    ] {
        if let Some(idx) = line.find(needle) {
            let loc = line[..idx].trim();
            let msg = line[idx + needle.len()..].trim();
            // Validate loc has at least `file:digits` (avoid false positives on prose/JSON).
            if looks_like_file_loc(loc) && !msg.is_empty() {
                return Some((sev, loc.to_string(), msg.to_string()));
            }
        }
    }
    None
}

fn parse_paren_diagnostic(line: &str) -> Option<(&'static str, String, String)> {
    // Handles `src/app.ts(42,8): error TS2345: msg` and `kernel.cu(42): error: msg`
    let close = line.find("):")?;
    let open = line[..close].rfind('(')?;
    let file = line[..open].trim();
    let coords = line[open + 1..close].trim();
    if file.is_empty()
        || file.contains(' ')
        || !coords
            .chars()
            .all(|c| c.is_ascii_digit() || c == ',' || c == ' ')
        || !coords.chars().any(|c| c.is_ascii_digit())
    {
        return None;
    }
    let rest = line[close + 2..].trim();
    let (sev, msg) = if let Some(m) = rest.strip_prefix("error") {
        ("error", m.trim_start_matches(':').trim())
    } else if let Some(m) = rest.strip_prefix("warning") {
        ("warning", m.trim_start_matches(':').trim())
    } else {
        return None;
    };
    let loc = format!("{file}:{}", coords.replace(',', ":").replace(' ', ""));
    Some((sev, loc, msg.to_string()))
}

fn looks_like_file_loc(loc: &str) -> bool {
    if loc.is_empty() || loc.contains('"') || loc.contains('{') {
        return false;
    }
    let parts: Vec<&str> = loc.rsplitn(3, ':').collect();
    // Expect at least `path:line` or `path:line:col` where the last segment is digits.
    if parts.len() < 2 {
        return false;
    }
    parts[0].chars().all(|c| c.is_ascii_digit()) && !parts[0].is_empty()
}

fn parse_passed_failed_counts(line: &str) -> Option<(usize, usize)> {
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut found = false;
    let tokens: Vec<&str> = line
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | ',' | '|' | '=' | '(' | ')'))
        .filter(|s| !s.is_empty())
        .collect();
    for win in tokens.windows(2) {
        if let Ok(n) = win[0].parse::<usize>() {
            match win[1] {
                "passed" | "passed." => {
                    passed += n;
                    found = true;
                }
                "failed" | "failed." => {
                    failed += n;
                    found = true;
                }
                _ => {}
            }
        }
    }
    if found {
        Some((passed, failed))
    } else {
        None
    }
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

    #[test]
    fn structured_diagnostics_summarizes_rust_zig_tsc_and_pytest() {
        let rust_log = "\
Compiling foo v0.1.0\n\
error[E0308]: mismatched types\n\
 --> src/lib.rs:42:12\n\
warning: unused variable `x`\n\
 --> src/lib.rs:10:9\n\
test tests::add_works ... ok\n\
test tests::sub_broken ... FAILED\n\
test result: FAILED. 1 passed; 1 failed; 0 ignored;\n";
        let out = compact_build_log(rust_log);
        assert!(out.starts_with("[DIAGNOSTICS: 1 error(s), 1 warning(s) | tests: 1 passed, 1 failed]"), "{out}");
        assert!(out.contains("ERROR src/lib.rs:42:12 — error[E0308]: mismatched types"));
        assert!(out.contains("FAIL  tests::sub_broken"));

        let zig_log = "zig/src/kv_pool.zig:88:13: error: unused local constant 'tmp'\n1/3 test.cache...FAIL (TestUnexpectedResult)\n2 passed; 0 skipped; 1 failed.\n";
        let zig_out = compact_build_log(zig_log);
        assert!(zig_out.contains("1 error(s), 0 warning(s) | tests: 2 passed, 1 failed"), "{zig_out}");
        assert!(zig_out.contains("ERROR zig/src/kv_pool.zig:88:13 — unused local constant 'tmp'"));

        let tsc_log = "src/App.tsx(19,5): error TS2322: Type 'number' is not assignable to type 'string'.\n";
        let tsc_out = compact_build_log(tsc_log);
        assert!(tsc_out.contains("ERROR src/App.tsx:19:5 — TS2322:"), "{tsc_out}");

        // Plain non-build command output should NOT get a diagnostics header.
        assert!(!compact_build_log("hello world\n").contains("[DIAGNOSTICS:"));
    }
}
