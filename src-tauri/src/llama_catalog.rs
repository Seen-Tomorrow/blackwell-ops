//! Live `llama-server --help` parser.
//!
//! Runs the provider's binary with `--help`, parses plain text output,
//! and returns structured catalog entries for UI discovery.
//! No caching — always fresh on every open.

use serde::Serialize;
use std::process::Command;
use std::sync::Arc;

use crate::config::AppConfig;

/// A single parseable parameter from `llama-server --help` output.
#[derive(Debug, Clone, Serialize)]
pub struct LlamaCatalogEntry {
    /// The primary long flag (e.g. "--temp")
    pub flag: String,
    /// Short alias if any (e.g. "-t")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    /// Alternate long flags (e.g. "--n-predict" for "-n, --predict, --n-predict N")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternates: Option<Vec<String>>,
    /// Derived parameter key (flag stripped of dashes, hyphens → camelCase)
    pub key: String,
    /// Human-readable label (PascalCase of key)
    pub label: String,
    /// Parameter type inferred from help text
    pub ptype: String,
    /// Parsed default value (machine-usable scalar when available)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    /// Human-readable default phrase from `--help` (e.g. "-1", "same as --threads",
    /// "empty", "layer", "loaded from model"), for catalog UI display.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_display: Option<String>,
    /// Allowed/discrete values extracted from help text
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<serde_json::Value>>,
    /// 5 smart presets for numeric parameters
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presets: Option<Vec<serde_json::Value>>,
    /// Full description text (wrapped prose joined, structured blocks preserved)
    pub description: String,
    /// Environment variable override, if documented
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
}

/// Skip list — flags that should never appear in the catalog UI.
/// These are server config, model loading, deprecated, or meta params.
const SKIP_PREFIXES: &[&str] = &[
    // Meta / help
    "--help", "--usage", "--version", "--license", "--cache-list", "--completion-",
    // Model loading
    "-m", "--model", "--lora", "--control-", "--hf-", "--ngl", "--tensor-split",
    "--mmap", "--numa", "--gpu-device", "--mmproj", "-ngl",
    // Server config
    "--host", "--port", "--api-", "--ssl-", "--timeout", "--threads-http",
    "--webui", "--ui-", "--tools", "--embedding", "--rerank", "--cache-prompt",
    "--metrics", "--props", "--slots", "--slot-", "--models-", "--sleep-idle-",
    "--api-prefix", "--path", "--reuse-port", "--media-path",
    // Chat template
    "--chat-template", "--jinja", "--skip-chat-parsing", "--prefill-assistant",
    "--reasoning-format",
    // Model presets (auto-download)
    "--embd-gemma-", "--fim-qwen-", "--gpt-oss-", "--vision-gemma-", "--spec-default",
    // Prompt / interactive mode
    "--prompt", "--prompt-template", "-in-prefix", "--reverse-prompt",
    "--interactive-first", "--log-disable", "--suppress-grammar-warning",
    // Vision / image
    "--image-min-tokens", "--image-max-tokens",
    // Alias / tags
    "-a", "--alias", "--tags",
    // TTS / audio
    "--model-vocoder", "--tts-use-guide",
    // LoRA init
    "--lora-init",
];

/// Check whether a flag should be skipped.
fn should_skip(flag: &str) -> bool {
    let f = flag.trim_start_matches('-');
    SKIP_PREFIXES.iter().any(|&p| {
        let p_trimmed = p.trim_start_matches('-');
        f == p_trimmed || f.starts_with(p_trimmed)
    })
}

/// True when a line is a primary `--help` flag definition, not a wrapped continuation reference.
/// `max_indent` comes from provider `spawn_profile.help_flag_max_indent` (0 = column-0 only).
fn is_primary_flag_line(line: &str, max_indent: u8) -> bool {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('-') {
        return false;
    }
    let indent = line.len().saturating_sub(trimmed.len());
    indent <= max_indent as usize
}

/// Drop duplicate keys and empty keys while preserving first-seen order.
fn dedupe_catalog_entries(entries: Vec<LlamaCatalogEntry>) -> Vec<LlamaCatalogEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut deduped = Vec::with_capacity(entries.len());

    for entry in entries {
        if entry.key.is_empty() || !seen.insert(entry.key.clone()) {
            continue;
        }
        deduped.push(entry);
    }

    deduped
}

/// Parse a `--help` text output into structured catalog entries.
/// When `filter_system_params` is true, server/meta/model-loading flags are excluded.
/// `help_flag_max_indent` controls how far flag lines may be indented (see `SpawnProfile`).
pub fn parse_help_output(
    text: &str,
    filter_system_params: bool,
    help_flag_max_indent: u8,
) -> Vec<LlamaCatalogEntry> {
    let lines: Vec<&str> = text.lines().collect();
    let mut entries: Vec<LlamaCatalogEntry> = Vec::new();

    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];

        // Only parse primary flag lines at column 0. Indented continuation lines often
        // mention other flags (e.g. "--logit-bias EOS-inf") and must not become entries.
        if is_primary_flag_line(raw, help_flag_max_indent) {
            let entry = parse_flag_line(&lines, &mut i, help_flag_max_indent);
            if let Some(e) = entry {
                if !e.key.is_empty() && (!filter_system_params || !should_skip(&e.flag)) {
                    entries.push(e);
                }
            }
        }

        i += 1;
    }

    dedupe_catalog_entries(entries)
}

/// Parse a single flag line and its indented continuation lines.
fn parse_flag_line(
    lines: &[&str],
    idx: &mut usize,
    help_flag_max_indent: u8,
) -> Option<LlamaCatalogEntry> {
    let trimmed = lines[*idx].trim();
    let (flags, arg_token, line1_desc) = split_flag_line(trimmed)?;
    let has_arg_token = arg_token.is_some();

    // Collect continuation lines whose leading indent exceeds `help_flag_max_indent`.
    // Do not stop on lines starting with `-` (indented bullets and wrapped `--flag` refs),
    // and bridge blank lines when the next non-empty line is still indented.
    let max_indent = help_flag_max_indent as usize;
    let mut cont_lines: Vec<&str> = Vec::new();
    let mut ci = *idx + 1;
    while ci < lines.len() {
        let cl = lines[ci];
        let trimmed_cl = cl.trim();
        if trimmed_cl.is_empty() {
            let mut next = ci + 1;
            while next < lines.len() && lines[next].trim().is_empty() {
                next += 1;
            }
            if next < lines.len() {
                let next_line = lines[next];
                let next_trimmed = next_line.trim_start();
                let next_indent = next_line.len().saturating_sub(next_trimmed.len());
                if next_indent > max_indent && !next_trimmed.starts_with("---") {
                    ci = next;
                    continue;
                }
            }
            break;
        }
        let trimmed_start = cl.trim_start();
        let indent = cl.len().saturating_sub(trimmed_start.len());
        if indent <= max_indent || trimmed_start.starts_with("---") {
            break;
        }
        cont_lines.push(trimmed_cl);
        ci += 1;
    }
    *idx = ci.saturating_sub(1);

    // Combine raw description lines (line 1 + continuations) for env/default extraction.
    let mut raw_desc_lines: Vec<&str> = Vec::with_capacity(cont_lines.len() + 1);
    if !line1_desc.is_empty() {
        raw_desc_lines.push(line1_desc);
    }
    raw_desc_lines.extend(cont_lines.iter().copied());

    let raw_for_parse = raw_desc_lines.join(" ");
    let env_var = extract_env(&raw_for_parse);
    let raw_without_env = strip_env_tags(&raw_for_parse);
    let desc = format_help_description(&raw_desc_lines);

    // Determine primary flag (prefer long form)
    let primary_flag = flags.iter()
        .find(|f| f.starts_with("--"))
        .unwrap_or(&flags[0])
        .clone();

    // Short alias
    let short = flags.iter()
        .find(|f| f.starts_with("-") && !f.starts_with("--"))
        .cloned();

    // Alternates (other long flags)
    let alternates: Vec<String> = flags.iter()
        .filter(|f| f.starts_with("--") && **f != primary_flag)
        .cloned()
        .collect();

    // Build key and label from primary flag
    let key = flag_to_key(&primary_flag);
    let label = key_to_label(&key);

    // Extract machine-usable default value and human-readable display string
    let (default_value, default_display) = extract_default_info(&raw_without_env, &raw_desc_lines);

    // Determine ptype and values
    let (ptype, values, presets) = determine_ptype(
        &primary_flag, &raw_for_parse, arg_token.as_deref(), has_arg_token, &default_value,
    );

    Some(LlamaCatalogEntry {
        flag: primary_flag,
        short,
        alternates: if alternates.is_empty() { None } else { Some(alternates) },
        key,
        label,
        ptype,
        default_value,
        default_display,
        values: if values.is_empty() { None } else { Some(values) },
        presets: if presets.is_empty() { None } else { Some(presets) },
        description: desc,
        env_var,
    })
}

/// Split a trimmed primary `--help` flag line into `(flags, arg_token, line1_desc)`.
/// Walks comma-separated `-flag` aliases first, then uses the 2+ space column gap
/// to separate any argument placeholder (including `{a,b}`, `<x,y>`, `lo-hi`) from prose.
fn split_flag_line(trimmed: &str) -> Option<(Vec<String>, Option<String>, &str)> {
    if trimmed.starts_with("---") {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let mut flags: Vec<String> = Vec::new();
    let mut pos = 0;

    while pos < bytes.len() {
        if bytes[pos] != b'-' {
            break;
        }
        let start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b',' {
            pos += 1;
        }
        let tok = &trimmed[start..pos];
        if tok.len() >= 2 && !tok.chars().all(|c| c == '-') {
            flags.push(tok.to_string());
        }

        let mut peek = pos;
        while peek < bytes.len() && bytes[peek].is_ascii_whitespace() {
            peek += 1;
        }
        if peek < bytes.len() && bytes[peek] == b',' {
            let mut after_comma = peek + 1;
            while after_comma < bytes.len() && bytes[after_comma].is_ascii_whitespace() {
                after_comma += 1;
            }
            if after_comma < bytes.len() && bytes[after_comma] == b'-' {
                pos = after_comma;
                continue;
            }
        }
        break;
    }

    if flags.is_empty() {
        return None;
    }

    let tail = &trimmed[pos..];
    if tail.is_empty() {
        return Some((flags, None, ""));
    }
    if tail.starts_with("  ") {
        return Some((flags, None, tail.trim()));
    }
    if let Some(after_sp) = tail.strip_prefix(' ') {
        if let Some(gap) = after_sp.find("  ") {
            let arg = after_sp[..gap].trim();
            let desc = after_sp[gap..].trim();
            let arg_opt = if arg.is_empty() { None } else { Some(arg.to_string()) };
            return Some((flags, arg_opt, desc));
        }
        let arg = after_sp.trim();
        let arg_opt = if arg.is_empty() { None } else { Some(arg.to_string()) };
        return Some((flags, arg_opt, ""));
    }

    Some((flags, None, tail.trim()))
}

fn starts_new_desc_block(line: &str) -> bool {
    if line.starts_with("- ") {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    [
        "allowed values:",
        "types:",
        "list of ",
        "use --",
        "see http",
        "for schemas",
        "when this flag",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
}

/// Remove `(env: VAR_NAME)` tags from a help text fragment.
fn strip_env_tags(text: &str) -> String {
    let mut out = text.to_string();
    loop {
        let lower = out.to_ascii_lowercase();
        let Some(pos) = lower.find("(env: ") else {
            break;
        };
        let Some(rel_end) = out[pos..].find(')') else {
            break;
        };
        let end = pos + rel_end + 1;
        out.replace_range(pos..end, "");
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Join hard-wrapped prose lines while keeping bullets and structured blocks on separate lines.
fn format_help_description(raw_lines: &[&str]) -> String {
    let mut blocks: Vec<String> = Vec::new();

    for raw in raw_lines {
        let cleaned = strip_env_tags(raw);
        if cleaned.is_empty() {
            continue;
        }
        if blocks.is_empty() || starts_new_desc_block(&cleaned) {
            blocks.push(cleaned);
        } else if let Some(last) = blocks.last_mut() {
            last.push(' ');
            last.push_str(&cleaned);
        }
    }

    blocks.join("\n")
}

/// Extract `(env: VAR_NAME)` from text.
fn extract_env(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let needle = "(env: ";
    if let Some(pos) = lower.find(needle) {
        let rest = text.get(pos + needle.len()..)?;
        if let Some(end) = rest.find(')') {
            let var = rest[..end].trim();
            if !var.is_empty() {
                return Some(var.to_string());
            }
        }
    }
    None
}

/// Extract text up to a matching closing `)` (starting with `depth = 1`).
fn slice_until_matching_paren(s: &str) -> &str {
    let mut depth = 1usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &s[..i];
                }
            }
            _ => {}
        }
    }
    s
}

/// True when there is an unclosed `(` in the slice preceding a match position.
fn has_unclosed_paren(prefix: &str) -> bool {
    let mut depth = 0isize;
    for ch in prefix.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ => {}
        }
    }
    depth > 0
}

/// Extract `(default_value, default_display)` from help text.
fn extract_default_info(
    raw_without_env: &str,
    raw_desc_lines: &[&str],
) -> (Option<serde_json::Value>, Option<String>) {
    let lower = raw_without_env.to_ascii_lowercase();

    let raw_phrase = if let Some(pos) = lower.find("(default: ") {
        let rest = &raw_without_env[pos + "(default: ".len()..];
        Some(slice_until_matching_paren(rest).trim().to_string())
    } else if let Some(pos) = lower.find(", default: ") {
        let rest = &raw_without_env[pos + ", default: ".len()..];
        let phrase = if has_unclosed_paren(&raw_without_env[..pos]) {
            slice_until_matching_paren(rest)
        } else {
            rest.split(['\n', '(']).next().unwrap_or(rest)
        };
        Some(phrase.trim().trim_end_matches('.').trim().to_string())
    } else if let Some(pos) = lower.find("default: ") {
        let rest = &raw_without_env[pos + "default: ".len()..];
        let phrase = rest.split([')', '\n', '(']).next().unwrap_or(rest);
        Some(phrase.trim().trim_end_matches('.').trim().to_string())
    } else if let Some(pos) = lower.find("defaults to ") {
        let rest = &raw_without_env[pos + "defaults to ".len()..];
        let phrase = rest.split(['.', '\n', '(']).next().unwrap_or(rest);
        Some(phrase.trim().to_string())
    } else {
        None
    };

    if let Some(phrase) = raw_phrase {
        if !phrase.is_empty() {
            return classify_default_phrase(&phrase);
        }
    }

    // Bullet default: `- layer (default): split layers and KV across GPUs`
    for line in raw_desc_lines {
        if let Some(after_dash) = line.strip_prefix("- ") {
            let mut parts = after_dash.split_whitespace();
            if let (Some(tok), Some(next)) = (parts.next(), parts.next()) {
                if next.starts_with("(default)") {
                    let clean_tok = tok.trim_end_matches(':');
                    if !clean_tok.is_empty() {
                        return (
                            Some(serde_json::json!(clean_tok)),
                            Some(clean_tok.to_string()),
                        );
                    }
                }
            }
        }
    }

    (None, None)
}

fn is_token_boundary(ch: Option<char>) -> bool {
    ch.map(|c| c.is_whitespace() || c == ')' || c == ',' || c == ';')
        .unwrap_or(true)
}

fn is_descriptive_default(lower: &str) -> bool {
    lower.starts_with("same as")
        || lower.starts_with("loaded from")
        || lower.starts_with("read from")
        || lower.starts_with("value from")
        || lower.starts_with("unused")
        || lower.starts_with("--")
        || lower.contains(" if ")
        || lower.contains(" for ")
}

/// Classify a raw default phrase into `(machine_value, display_string)`.
fn classify_default_phrase(raw: &str) -> (Option<serde_json::Value>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }

    // Empty quoted string: `""` or `''`
    if trimmed == "\"\"" || trimmed == "''" {
        return (None, Some("empty".to_string()));
    }

    // Quoted string: 'value' or "value"
    if let Some(first) = trimmed.chars().next() {
        if first == '\'' || first == '"' {
            if let Some(end) = trimmed[1..].find(first) {
                let val = trimmed[1..1 + end].trim();
                if val.is_empty() {
                    return (None, Some("empty".to_string()));
                }
                let val_lower = val.to_ascii_lowercase();
                if is_descriptive_default(&val_lower) {
                    return (None, Some(val.to_string()));
                }
                return (Some(serde_json::json!(val)), Some(val.to_string()));
            }
        }
    }

    let lower = trimmed.to_ascii_lowercase();

    // Relative / descriptive / non-CLI phrases stay display-only
    if is_descriptive_default(&lower) {
        return (None, Some(trimmed.to_string()));
    }

    if lower.starts_with("prefill enabled") {
        return (Some(serde_json::json!(true)), Some(trimmed.to_string()));
    }
    if let Some(rest) = lower.strip_prefix("disabled") {
        if is_token_boundary(rest.chars().next()) {
            return (Some(serde_json::json!(false)), Some(trimmed.to_string()));
        }
    }
    if let Some(rest) = lower.strip_prefix("false") {
        if is_token_boundary(rest.chars().next()) {
            return (Some(serde_json::json!(false)), Some(trimmed.to_string()));
        }
    }
    if let Some(rest) = lower.strip_prefix("enabled") {
        if is_token_boundary(rest.chars().next()) {
            return (Some(serde_json::json!(true)), Some(trimmed.to_string()));
        }
    }
    if let Some(rest) = lower.strip_prefix("true") {
        if is_token_boundary(rest.chars().next()) {
            return (Some(serde_json::json!(true)), Some(trimmed.to_string()));
        }
    }
    if let Some(rest) = lower.strip_prefix("none") {
        if is_token_boundary(rest.chars().next()) {
            return (Some(serde_json::json!("none")), Some(trimmed.to_string()));
        }
    }
    if let Some(rest) = lower.strip_prefix("auto") {
        if is_token_boundary(rest.chars().next()) {
            return (Some(serde_json::json!("auto")), Some(trimmed.to_string()));
        }
    }
    if lower.starts_with("infinity") || lower.starts_with("unlimited") {
        return (Some(serde_json::json!("-1")), Some(trimmed.to_string()));
    }

    // Leading integer or float (preserve full explanation in display string)
    let mut num_len = 0usize;
    for (i, ch) in trimmed.char_indices() {
        if ch.is_ascii_digit() || (i == 0 && ch == '-') || ch == '.' {
            num_len = i + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_len > 0 {
        let num_str = &trimmed[..num_len];
        if let Ok(n) = num_str.parse::<i64>() {
            return (Some(serde_json::json!(n)), Some(trimmed.to_string()));
        }
        if let Ok(f) = num_str.parse::<f64>() {
            return (Some(serde_json::json!(f)), Some(trimmed.to_string()));
        }
    }

    // Fallback single identifier token
    if let Some(word) = trimmed
        .split(|c: char| c.is_whitespace() || c == ')' || c == ',' || c == ';')
        .next()
    {
        let word = word.trim();
        if !word.is_empty() {
            return (Some(serde_json::json!(word)), Some(trimmed.to_string()));
        }
    }

    (None, None)
}

/// Determine ptype, values, and presets from help text and arg token.
fn determine_ptype(
    flag: &str,
    text: &str,
    arg_token: Option<&str>,
    has_arg: bool,
    default_value: &Option<serde_json::Value>,
) -> (String, Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let lower = text.to_lowercase();

    // ── Switch types ──

    // [on|off|auto] → switch_onoff
    if let Some(token) = arg_token {
        let t = token.trim();
        if t.contains("on|off") || t.contains("on/off") {
            let vals = if t.contains("auto") {
                vec!["on", "off", "auto"]
            } else {
                vec!["on", "off"]
            };
            return ("switch_onoff".to_string(),
                vals.iter().map(|v| serde_json::json!(v)).collect(),
                Vec::new());
        }
        // <0|1> → switch_onoff
        if t == "<0|1>" || t == "<0...1>" {
            return ("switch_onoff".to_string(),
                vec![serde_json::json!(0), serde_json::json!(1)],
                Vec::new());
        }
        // {a,b,c} → arg_select with discrete values
        if t.starts_with('{') && t.ends_with('}') {
            let vals: Vec<serde_json::Value> = t[1..t.len()-1].split(',')
                .map(|v| serde_json::json!(v.trim()))
                .collect();
            return ("arg_select".to_string(), vals, Vec::new());
        }
    }

    // --flag, --no-flag pattern → switch_inverted
    if lower.contains("--no-") || flag.contains("--no-") {
        return ("switch_inverted".to_string(),
            vec![serde_json::json!(true), serde_json::json!(false)],
            Vec::new());
    }

    // "default: false" / "default: true" without arg → switch_onoff
    if !has_arg && default_value.is_some() {
        let dv = default_value.as_ref().unwrap();
        if dv == &serde_json::json!(true) || dv == &serde_json::json!(false) {
            return ("switch_onoff".to_string(),
                vec![serde_json::json!(true), serde_json::json!(false)],
                Vec::new());
        }
    }

    // ── Numeric types — default only; no auto-generated preset ladders ──
    if let Some(dv) = default_value {
        if dv.as_i64().is_some() || dv.as_f64().is_some() {
            return (
                "arg_select".to_string(),
                vec![dv.clone()],
                Vec::new(),
            );
        }
    }

    // ── String arg types ──
    if has_arg {
        // If arg token is like PATH, URL, STRING, JSON, FORMAT → arg_select
        if let Some(token) = arg_token {
            let t = token.to_uppercase();
            if ["PATH", "URL", "STRING", "JSON", "FORMAT", "FNAME", "PREFIX", "HOST", "PORT", "SIMILARITY", "SECONDS", "MESSAGE"].iter().any(|&s| t.contains(s)) {
                return ("arg_select".to_string(), Vec::new(), Vec::new());
            }
        }
        // Generic N/M numeric arg without help default — empty values; user adds manually
        if let Some(token) = arg_token {
            if token == "N" || token == "M" {
                return ("arg_select".to_string(), Vec::new(), Vec::new());
            }
        }
    }

    // ── Fallback ──
    ("arg_select".to_string(), Vec::new(), Vec::new())
}

/// Convert flag like `--threads-batch` → key `"threads_batch"`.
fn flag_to_key(flag: &str) -> String {
    let cleaned = flag.trim_start_matches('-').replace(['-', '_'], "_");
    cleaned
}

/// Convert key like `threads_batch` → label `"Threads Batch"`.
fn key_to_label(key: &str) -> String {
    key.split('_')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(c) => {
                    let mut result = c.to_uppercase().to_string();
                    result.push_str(&chars.as_str().to_lowercase());
                    result
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Tauri command: parse `llama-server --help` for the given provider.
/// Pass `include_all: true` (power-user mode) to bypass system/server param filtering.
#[tauri::command]
pub async fn get_llama_catalog(
    config: tauri::State<'_, Arc<std::sync::Mutex<AppConfig>>>,
    provider_id: String,
    include_all: Option<bool>,
) -> Result<Vec<LlamaCatalogEntry>, String> {
    let binary_path = {
        let cfg = config.lock().map_err(|e| e.to_string())?;
        crate::engine_utils::find_provider_binary(&cfg, &provider_id, "")?
    };

    // Run binary --help (blocking std::process — not tokio::process + CREATE_NO_WINDOW)
    let binary_path_for_help = binary_path.clone();
    let work_dir = binary_path.parent().map(|p| p.to_path_buf());
    {
        let mut preflight = Command::new(&binary_path_for_help);
        crate::engine_utils::apply_cuda_toolchain_for_binary(&mut preflight, &binary_path_for_help)?;
    }
    let output = tokio::task::spawn_blocking(move || {
        crate::engine_utils::run_hidden_output(|| {
            let mut cmd = Command::new(&binary_path_for_help);
            cmd.arg("--help");
            if let Some(ref dir) = work_dir {
                cmd.current_dir(dir);
            }
            let _ = crate::engine_utils::apply_cuda_toolchain_for_binary(&mut cmd, &binary_path_for_help);
            cmd
        })
    })
    .await
    .map_err(|e| format!("Help probe task failed: {}", e))?
    .map_err(|e| format!("Failed to run {}: {}", binary_path.display(), e))?;

    // Combine stdout + stderr, decode as UTF-8 (lossy)
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{}\n{}", stdout, stderr);

    // Indent tolerance from factory spawn_profile (IK indents flags; GGML uses column 0).
    let help_flag_max_indent = crate::templates::load_provider_defaults(&provider_id)
        .map(|t| t.spawn_profile.help_flag_max_indent)
        .unwrap_or(0);

    // Parse — filter server/meta params unless power-user requests full catalog
    let filter_system_params = !include_all.unwrap_or(false);
    let entries = parse_help_output(&combined, filter_system_params, help_flag_max_indent);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_help_ignores_indented_flag_references() {
        let text = r#"
--ignore-eos                            ignore end of stream token and continue generating (implies
                                        --logit-bias EOS-inf)
-l,    --logit-bias TOKEN_ID(+/-)BIAS   modifies the likelihood of token appearing in the completion
--spec-ngram-mod-n-max N                maximum number of ngram tokens (default: 64)
--draft, --draft-n, --draft-max N       the argument has been removed. use --spec-draft-n-max or
                                        --spec-ngram-mod-n-max
--spec-ngram-mod-n-min N                minimum number of ngram tokens (default: 48)
--draft-min, --draft-n-min N            the argument has been removed. use --spec-draft-n-min or
                                        --spec-ngram-mod-n-min
"#;

        let entries = parse_help_output(text, true, 0);
        let keys: Vec<&str> = entries.iter().map(|e| e.key.as_str()).collect();

        assert_eq!(keys.iter().filter(|&&k| k == "logit_bias").count(), 1);
        assert_eq!(keys.iter().filter(|&&k| k == "spec_ngram_mod_n_max").count(), 1);
        assert_eq!(keys.iter().filter(|&&k| k == "spec_ngram_mod_n_min").count(), 1);
        assert!(!keys.contains(&"ignore_eos") || keys.iter().filter(|&&k| k == "ignore_eos").count() <= 1);
    }

    #[test]
    fn parse_help_can_include_system_params_when_unfiltered() {
        let text = r#"
-h,    --help, --usage                  print usage and exit
--host HOST                             ip address to listen on (default: 127.0.0.1)
--temp, --temperature N                 temperature (default: 0.80)
"#;

        let filtered = parse_help_output(text, true, 0);
        let filtered_keys: Vec<&str> = filtered.iter().map(|e| e.key.as_str()).collect();
        assert!(!filtered_keys.contains(&"help"));
        assert!(!filtered_keys.contains(&"host"));
        assert!(filtered_keys.contains(&"temp"));

        let full = parse_help_output(text, false, 0);
        let full_keys: Vec<&str> = full.iter().map(|e| e.key.as_str()).collect();
        assert!(full_keys.contains(&"help"));
        assert!(full_keys.contains(&"host"));
        assert!(full_keys.contains(&"temp"));
    }

    #[test]
    fn parse_help_accepts_indented_ik_style_flags() {
        let text = r#"
general:

  -h,    --help, --usage          print usage and exit
         --version                show version and build info
  -t,    --threads N              number of threads to use during generation (default: 16)
         --temp N                 temperature (default: 0.8)
  -fa, --flash-attn (auto|on|off|0|1)
                                  set Flash Attention (default: on)
"#;

        let none = parse_help_output(text, true, 0);
        assert!(none.is_empty(), "column-0 parser must ignore IK-indented flags");

        let ik = parse_help_output(text, true, 12);
        let keys: Vec<&str> = ik.iter().map(|e| e.key.as_str()).collect();
        assert!(keys.contains(&"threads"));
        assert!(keys.contains(&"temp"));
        assert!(keys.contains(&"flash_attn"));
        assert!(!keys.contains(&"help"));
    }

    #[test]
    fn dedupe_catalog_entries_drops_empty_and_duplicate_keys() {
        let entries = vec![
            LlamaCatalogEntry {
                flag: "--alpha".into(),
                short: None,
                alternates: None,
                key: "alpha".into(),
                label: "Alpha".into(),
                ptype: "slider".into(),
                default_value: None,
                default_display: None,
                values: None,
                presets: None,
                description: "first".into(),
                env_var: None,
            },
            LlamaCatalogEntry {
                flag: "--alpha".into(),
                short: None,
                alternates: None,
                key: "alpha".into(),
                label: "Alpha".into(),
                ptype: "slider".into(),
                default_value: None,
                default_display: None,
                values: None,
                presets: None,
                description: "duplicate".into(),
                env_var: None,
            },
            LlamaCatalogEntry {
                flag: "--".into(),
                short: None,
                alternates: None,
                key: "".into(),
                label: "".into(),
                ptype: "slider".into(),
                default_value: None,
                default_display: None,
                values: None,
                presets: None,
                description: "empty key".into(),
                env_var: None,
            },
        ];

        let deduped = dedupe_catalog_entries(entries);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].key, "alpha");
        assert_eq!(deduped[0].description, "first");
    }

    #[test]
    fn parse_help_preserves_full_multiline_descriptions_and_word_prefixes() {
        let text = r#"
-tb,   --threads-batch N                number of threads to use during batch and prompt processing (default:
                                        same as --threads)
-C,    --cpu-mask M                     CPU affinity mask: arbitrarily long hex. Complements cpu-range
                                        (default: "")
-Cr,   --cpu-range lo-hi                range of CPUs for affinity. Complements --cpu-mask
--prio N                                set process/thread priority : low(-1), normal(0), medium(1), high(2),
                                        realtime(3) (default: 0)
--ignore-eos                            ignore end of stream token and continue generating (implies
                                        --logit-bias EOS-inf)
-kvo,  --kv-offload, -nkvo, --no-kv-offload
                                        whether to enable KV cache offloading (default: enabled)
                                        (env: LLAMA_ARG_KV_OFFLOAD)
-lm,   --load-mode MODE                 model loading mode (default: mmap)
                                        - none: no special loading mode
                                        - mmap: memory-map model
                                        
                                        (env: LLAMA_ARG_LOAD_MODE)
-ctk,  --cache-type-k TYPE              KV cache data type for K
                                        allowed values: f32, f16, bf16, q8_0
                                        (default: f16)
                                        (env: LLAMA_ARG_CACHE_TYPE_K)
"#;

        let entries = parse_help_output(text, false, 0);
        let by_key = |k: &str| entries.iter().find(|e| e.key == k).unwrap_or_else(|| panic!("missing {k}"));

        let tb = by_key("threads_batch");
        assert!(tb.description.contains("same as --threads"));
        assert!(tb.default_value.is_none());
        assert_eq!(tb.default_display.as_deref(), Some("same as --threads"));

        let cpu_mask = by_key("cpu_mask");
        assert!(cpu_mask.description.starts_with("CPU affinity mask:"));
        assert!(cpu_mask.default_value.is_none());
        assert_eq!(cpu_mask.default_display.as_deref(), Some("empty"));

        let cpu_range = by_key("cpu_range");
        assert!(cpu_range.description.starts_with("range of CPUs"));

        let prio = by_key("prio");
        assert!(prio.description.contains("realtime(3) (default: 0)"));
        assert_eq!(prio.default_value, Some(serde_json::json!(0)));
        assert_eq!(prio.default_display.as_deref(), Some("0"));

        let ignore_eos = by_key("ignore_eos");
        assert!(ignore_eos.description.contains("--logit-bias EOS-inf)"));

        let kvo = by_key("kv_offload");
        assert!(kvo.description.starts_with("whether to enable KV cache offloading"));
        assert!(!kvo.description.contains("env:"));
        assert_eq!(kvo.env_var.as_deref(), Some("LLAMA_ARG_KV_OFFLOAD"));
        assert_eq!(kvo.default_value, Some(serde_json::json!(true)));

        let lm = by_key("load_mode");
        assert!(lm.description.contains("\n- none: no special loading mode"));
        assert!(lm.description.contains("\n- mmap: memory-map model"));
        assert!(!lm.description.contains("env:"));
        assert_eq!(lm.env_var.as_deref(), Some("LLAMA_ARG_LOAD_MODE"));
        assert_eq!(lm.default_value, Some(serde_json::json!("mmap")));

        let ctk = by_key("cache_type_k");
        assert!(ctk.description.starts_with("KV cache data type for K"));
        assert!(ctk.description.contains("\nallowed values: f32, f16, bf16, q8_0"));
        assert_eq!(ctk.env_var.as_deref(), Some("LLAMA_ARG_CACHE_TYPE_K"));
        assert_eq!(ctk.default_value, Some(serde_json::json!("f16")));
    }

    #[test]
    fn parse_help_handles_enum_braces_bullet_defaults_and_special_defaults() {
        let text = r#"
-sm,   --split-mode {none,layer,row,tensor}
                                        how to split the model across multiple GPUs, one of:
                                        - none: use one GPU only
                                        - layer (default): split layers and KV across GPUs
                                        - row: split weight across GPUs by rows
                                        (env: LLAMA_ARG_SPLIT_MODE)
-c,    --ctx-size N                     size of the prompt context (default: 0, 0 = loaded from model)
-fitt, --fit-target MiB0,MiB1,MiB2,...
                                        target margin per device for --fit, comma-separated list of values,
                                        single value is broadcast across all devices, default: 1024
                                        (env: LLAMA_ARG_FIT_TARGET)
--spec-type none,draft-simple,draft-mtp
                                        comma-separated list of types of speculative decoding to use (default:
                                        none)
                                        (env: LLAMA_ARG_SPEC_TYPE)
--spec-draft-model, -md, --model-draft FNAME
                                        draft model for speculative decoding (default: unused)
-hft,  --hf-token TOKEN                 Hugging Face token (default: value from HF_TOKEN environment variable)
-kvu,  --kv-unified                     unified KV cache (default: enabled if number of slots is auto)
"#;

        let entries = parse_help_output(text, false, 0);
        let by_key = |k: &str| entries.iter().find(|e| e.key == k).unwrap_or_else(|| panic!("missing {k}"));

        let sm = by_key("split_mode");
        assert_eq!(
            sm.values,
            Some(vec![
                serde_json::json!("none"),
                serde_json::json!("layer"),
                serde_json::json!("row"),
                serde_json::json!("tensor"),
            ])
        );
        assert_eq!(sm.default_value, Some(serde_json::json!("layer")));
        assert_eq!(sm.default_display.as_deref(), Some("layer"));

        let ctx = by_key("ctx_size");
        assert_eq!(ctx.default_value, Some(serde_json::json!(0)));
        assert_eq!(ctx.default_display.as_deref(), Some("0, 0 = loaded from model"));

        let fitt = by_key("fit_target");
        assert_eq!(fitt.default_value, Some(serde_json::json!(1024)));
        assert_eq!(fitt.default_display.as_deref(), Some("1024"));
        assert_eq!(fitt.env_var.as_deref(), Some("LLAMA_ARG_FIT_TARGET"));

        let spec_type = by_key("spec_type");
        assert_eq!(spec_type.default_value, Some(serde_json::json!("none")));
        assert_eq!(spec_type.default_display.as_deref(), Some("none"));

        let draft = by_key("spec_draft_model");
        assert!(draft.default_value.is_none());
        assert_eq!(draft.default_display.as_deref(), Some("unused"));

        let hft = by_key("hf_token");
        assert!(hft.default_value.is_none());
        assert_eq!(hft.default_display.as_deref(), Some("value from HF_TOKEN environment variable"));

        let kvu = by_key("kv_unified");
        assert!(kvu.default_value.is_none());
        assert_eq!(kvu.default_display.as_deref(), Some("enabled if number of slots is auto"));
    }
}
