//! In-process Web MCP tools for the embedded Codex harness:
//! - `web_search` — Brave Search API with optional parallel `fetch_top` (1-4) smart-digested previews
//! - `web_fetch`  — SSRF-guarded HTTP(S) fetcher with structure-preserving HTML->Markdown,
//!                  1-hour RAM LRU cache (ETag 304 support), bot/JS-wall detection, compact
//!                  `smart_digest` maps, and instant (<1 ms) drill-down via `section`, `query`
//!                  (BM25), `find`, or `start_line`/`end_line`.
//!
//! Zero extra crate dependencies; zero disk cache pollution outside process memory.

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::tools::digest_full as digest;
use crate::tools::digest_full::BatchEntry;

const DEFAULT_SEARCH_RESULTS: usize = 8;
const MAX_SEARCH_RESULTS: usize = 15;
const MAX_FETCH_TOP: usize = 4;
const DEFAULT_FETCH_BUDGET: usize = 9_000;
const MAX_FETCH_BUDGET: usize = 32_000;
const MAX_FETCH_RAW_BYTES: usize = 2 * 1024 * 1024;
const CACHE_TTL_SECS: u64 = 3600;
const MAX_CACHE_ENTRIES: usize = 64;
const MAX_CACHE_TOTAL_BYTES: usize = 16 * 1024 * 1024;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "web_search",
            "description": "Search the web via Brave Search API and return clean numbered results (title, URL, snippet). Set fetch_top (1-4) to also fetch and smart-digest the top results in parallel in a single call (cached in RAM for instant web_fetch drill-down). Requires a Brave Search API key in Harness Tools or BRAVE_SEARCH_API_KEY env var.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query string" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 15, "description": "Maximum search results to list (default 8, cap 15)" },
                    "fetch_top": { "type": "integer", "minimum": 0, "maximum": 4, "description": "Optional: fetch and smart-digest the top N result pages in parallel (0-4, default 0)" },
                    "max_chars": { "type": "integer", "minimum": 1000, "maximum": 24000, "description": "Total byte budget for fetched page digests when fetch_top > 0 (default 10000, cap 24000)" }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "web_fetch",
            "description": "Fetch an HTTP/HTTPS URL into clean Markdown with a 1-hour RAM cache. Large pages return a compact line-numbered structural map (smart digest); re-call the same URL with `section`, `query` (BM25 passage ranking), `find` (literal match + breadcrumbs), or `start_line`/`end_line` to drill down in <1 ms without re-downloading.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "HTTP or HTTPS URL to fetch" },
                    "section": { "type": "string", "description": "Drill-down: extract section(s) whose heading/breadcrumb matches this substring" },
                    "query": { "type": "string", "description": "Drill-down: BM25-ranked passage retrieval for natural-language keywords" },
                    "find": { "type": "string", "description": "Drill-down: case-insensitive literal search with surrounding context and section headings" },
                    "start_line": { "type": "integer", "minimum": 1, "description": "Drill-down: 1-based inclusive start line" },
                    "end_line": { "type": "integer", "minimum": 1, "description": "Drill-down: 1-based inclusive end line" },
                    "max_chars": { "type": "integer", "minimum": 500, "maximum": 32000, "description": "Maximum response budget in bytes (default 9000, cap 32000)" },
                    "raw": { "type": "boolean", "description": "Return head-truncated line-numbered content instead of smart digest map (default false)" },
                    "fresh": { "type": "boolean", "description": "Bypass 1-hour RAM cache and re-fetch from network (default false)" }
                },
                "required": ["url"]
            }
        }),
    ]
}

// ---------------------------------------------------------------------------
// In-memory 1-hour LRU page cache
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CachedPage {
    final_url: String,
    markdown: String,
    etag: Option<String>,
    fetched_at: Instant,
    last_used: Instant,
    bot_wall_note: Option<String>,
}

#[derive(Default)]
struct WebPageCache {
    entries: HashMap<String, CachedPage>,
    total_bytes: usize,
}

impl WebPageCache {
    fn get_fresh(&mut self, url: &str) -> Option<CachedPage> {
        let now = Instant::now();
        let ttl = Duration::from_secs(CACHE_TTL_SECS);
        if let Some(entry) = self.entries.get_mut(url) {
            if now.saturating_duration_since(entry.fetched_at) < ttl {
                entry.last_used = now;
                return Some(entry.clone());
            }
        }
        None
    }

    fn get_stale_etag(&self, url: &str) -> Option<(String, CachedPage)> {
        self.entries
            .get(url)
            .and_then(|e| e.etag.clone().map(|tag| (tag, e.clone())))
    }

    fn insert(&mut self, key: String, entry: CachedPage) {
        let entry_bytes = entry.markdown.len() + entry.final_url.len() + 128;
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(old.markdown.len() + old.final_url.len() + 128);
        }
        while (self.entries.len() >= MAX_CACHE_ENTRIES
            || self.total_bytes + entry_bytes > MAX_CACHE_TOTAL_BYTES)
            && !self.entries.is_empty()
        {
            let oldest_key = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_key {
                if let Some(rem) = self.entries.remove(&k) {
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(rem.markdown.len() + rem.final_url.len() + 128);
                }
            } else {
                break;
            }
        }
        self.total_bytes += entry_bytes;
        self.entries.insert(key, entry);
    }
}

static WEB_CACHE: OnceLock<Mutex<WebPageCache>> = OnceLock::new();

fn web_cache() -> &'static Mutex<WebPageCache> {
    WEB_CACHE.get_or_init(|| Mutex::new(WebPageCache::default()))
}

// ---------------------------------------------------------------------------
// SSRF protection (strict: blocks loopback, RFC1918, CGNAT, link-local, IMDS)
// ---------------------------------------------------------------------------

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 64) // CGNAT 100.64.0.0/10
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || (v6.segments()[0] & 0xFFC0) == 0xFE80 // link-local fe80::/10
        }
    }
}

fn validate_public_url(url_str: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url_str)
        .map_err(|e| format!("invalid URL '{url_str}': {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => return Err(format!("blocked URL scheme '{other}': only http/https allowed")),
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("invalid URL '{url_str}': missing host"))?;
    let lower_host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if lower_host == "localhost"
        || lower_host.ends_with(".localhost")
        || lower_host.ends_with(".local")
        || lower_host.ends_with(".internal")
        || lower_host.starts_with("metadata.")
        || lower_host == "metadata"
    {
        return Err(format!("blocked local/private host '{host}'"));
    }
    if let Ok(ip) = lower_host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err(format!("blocked non-public IP '{ip}'"));
        }
        return Ok(());
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    if let Ok(addrs) = (host, port).to_socket_addrs() {
        for addr in addrs {
            if is_blocked_ip(addr.ip()) {
                return Err(format!(
                    "blocked host '{host}' resolving to non-public IP {}",
                    addr.ip()
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Structure-preserving HTML -> Markdown converter & bot-wall detection
// ---------------------------------------------------------------------------

fn html_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rem = s;
    while let Some(amp) = rem.find('&') {
        out.push_str(&rem[..amp]);
        let after = &rem[amp + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            let decoded = match ent {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "amp" => Some('&'),
                "nbsp" => Some(' '),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "hellip" => Some('…'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rem = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rem = after;
    }
    out.push_str(rem);
    out
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    html_unescape(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_html_title(html: &str) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let start = low.find("<title")?;
    let gt = low[start..].find('>')? + start + 1;
    let end = low[gt..].find("</title>")? + gt;
    let title = strip_tags(&html[gt..end]);
    let trimmed = title.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn extract_primary_region(html: &str) -> &str {
    // Prefer <main> or <article> when it contains a substantive chunk of the page,
    // dropping header/sidebar navigation noise automatically.
    let low = html.to_ascii_lowercase();
    for tag in ["main", "article"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        if let Some(start) = low.find(&open) {
            let after_tag = low.as_bytes().get(start + open.len()).copied();
            if matches!(after_tag, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
                if let Some(gt_rel) = low[start..].find('>') {
                    let body_start = start + gt_rel + 1;
                    if let Some(end_rel) = low[body_start..].rfind(&close) {
                        let slice = &html[body_start..body_start + end_rel];
                        if slice.len() >= 300 {
                            return slice;
                        }
                    }
                }
            }
        }
    }
    html
}

fn strip_ignored_blocks(html: &str) -> String {
    // Strips HTML comments plus script/style/noscript/svg/nav/footer/aside/template blocks.
    const SKIP_TAGS: &[&str] = &[
        "script", "style", "noscript", "svg", "nav", "footer", "aside", "template",
    ];
    let mut cleaned = String::with_capacity(html.len());
    let low = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if low[i..].starts_with("<!--") {
            if let Some(end) = low[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
        }
        let mut skipped = false;
        if bytes[i] == b'<' {
            for tag in SKIP_TAGS {
                let open = format!("<{tag}");
                if low[i..].starts_with(&open) {
                    let next_b = low.as_bytes().get(i + open.len()).copied();
                    if matches!(next_b, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
                        let close = format!("</{tag}>");
                        if let Some(end) = low[i + open.len()..].find(&close) {
                            i += open.len() + end + close.len();
                            cleaned.push('\n');
                            skipped = true;
                            break;
                        }
                    }
                }
            }
        }
        if skipped {
            continue;
        }
        let ch = html[i..].chars().next().unwrap();
        cleaned.push(ch);
        i += ch.len_utf8();
    }
    cleaned
}

fn html_to_markdown(html: &str) -> String {
    let title = extract_html_title(html);
    let region = extract_primary_region(html);
    let cleaned = strip_ignored_blocks(region);

    let mut out = String::with_capacity(cleaned.len() / 2);
    let mut in_tag = false;
    let mut tag_buf = String::new();
    let mut in_pre = false;
    let mut in_inline_code = false;
    let mut active_heading: Option<u8> = None;
    let mut heading_text = String::new();

    for ch in cleaned.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let raw_tag = tag_buf.trim();
                let is_closing = raw_tag.starts_with('/');
                let t = raw_tag
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('/')
                    .to_ascii_lowercase();

                match t.as_str() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        let lvl = t.as_bytes()[1] - b'0';
                        if !is_closing {
                            active_heading = Some(lvl);
                            heading_text.clear();
                        } else {
                            let h = html_unescape(&heading_text)
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                            if !h.is_empty() {
                                if !out.ends_with('\n') && !out.is_empty() {
                                    out.push('\n');
                                }
                                out.push('\n');
                                out.push_str(&"#".repeat(lvl as usize));
                                out.push(' ');
                                out.push_str(&h);
                                out.push_str("\n\n");
                            }
                            active_heading = None;
                            heading_text.clear();
                        }
                    }
                    "pre" => {
                        if !is_closing && !in_pre {
                            in_pre = true;
                            if !out.ends_with('\n') && !out.is_empty() {
                                out.push('\n');
                            }
                            out.push_str("\n```\n");
                        } else if is_closing && in_pre {
                            in_pre = false;
                            if !out.ends_with('\n') {
                                out.push('\n');
                            }
                            out.push_str("```\n\n");
                        }
                    }
                    "code" if !in_pre && active_heading.is_none() => {
                        if !is_closing && !in_inline_code {
                            in_inline_code = true;
                            out.push('`');
                        } else if is_closing && in_inline_code {
                            in_inline_code = false;
                            out.push('`');
                        }
                    }
                    "li" => {
                        if !is_closing {
                            if !out.ends_with('\n') && !out.is_empty() {
                                out.push('\n');
                            }
                            out.push_str("- ");
                        } else {
                            out.push('\n');
                        }
                    }
                    "blockquote" => {
                        if !is_closing {
                            if !out.ends_with('\n') && !out.is_empty() {
                                out.push('\n');
                            }
                            out.push_str("> ");
                        } else {
                            out.push('\n');
                        }
                    }
                    "td" | "th" => {
                        if is_closing {
                            out.push_str(" | ");
                        }
                    }
                    "p" | "div" | "br" | "tr" | "section" | "article" | "hr" | "dt" | "dd" => {
                        if active_heading.is_some() {
                            heading_text.push(' ');
                        } else if !in_pre {
                            out.push('\n');
                        }
                    }
                    _ => {}
                }
            } else if tag_buf.len() < 48 {
                tag_buf.push(ch);
            }
            continue;
        }

        if active_heading.is_some() {
            heading_text.push(ch);
        } else {
            out.push(ch);
        }
    }

    if in_pre {
        out.push_str("\n```\n");
    }

    // Normalize lines outside fenced code blocks while keeping code indentation intact.
    let mut lines: Vec<String> = Vec::new();
    let mut fence = digest::CodeFenceState::default();
    let mut prev_blank = false;
    for raw_line in out.lines() {
        let in_fence = fence.step(raw_line);
        if in_fence {
            lines.push(html_unescape(raw_line));
            prev_blank = false;
            continue;
        }
        let unescaped = html_unescape(raw_line);
        let trimmed = unescaped.trim();
        if trimmed.is_empty() {
            if !prev_blank && !lines.is_empty() {
                lines.push(String::new());
                prev_blank = true;
            }
            continue;
        }
        // Preserve leading Markdown prefixes (`# `, `- `, `> `) while collapsing runs of spaces.
        let compact = if trimmed.starts_with('#') || trimmed.starts_with("- ") || trimmed.starts_with("> ") {
            trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            let cleaned_row = trimmed.trim_end_matches(" |").trim();
            cleaned_row.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        if !compact.is_empty() {
            lines.push(compact);
            prev_blank = false;
        }
    }

    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }

    let mut md = lines.join("\n");
    if let Some(t) = title {
        let has_h1 = md.lines().take(5).any(|l| l.starts_with("# "));
        if !has_h1 {
            md = format!("# {t}\n\n{md}");
        }
    }
    md
}

fn detect_bot_or_js_wall(raw_html: &str, markdown: &str) -> Option<String> {
    let low_html = raw_html.to_ascii_lowercase();
    let low_md = markdown.to_ascii_lowercase();
    let known_gates = [
        "just a moment...",
        "enable javascript and cookies to continue",
        "cf-browser-verification",
        "challenge-platform",
        "please enable javascript to view",
        "you need to enable javascript to run this app",
    ];
    if known_gates.iter().any(|g| low_html.contains(g) || low_md.contains(g)) && markdown.len() < 1500
    {
        return Some(
            "page appears to be behind a JavaScript or bot-protection challenge; consider an alternate docs/raw URL"
                .to_string(),
        );
    }
    if raw_html.len() > 8_000 && markdown.trim().len() < 250 {
        return Some(
            "extracted very little readable text from a large HTML payload (likely client-side JS-rendered page)"
                .to_string(),
        );
    }
    None
}

// ---------------------------------------------------------------------------
// Core fetch + cache helper shared by `web_fetch` and `web_search(fetch_top)`
// ---------------------------------------------------------------------------

async fn fetch_or_get_cached(url: &str, fresh: bool) -> Result<(CachedPage, bool), String> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!(
            "invalid URL '{url}': must start with http:// or https://"
        ));
    }
    validate_public_url(url)?;

    if !fresh {
        if let Ok(mut guard) = web_cache().lock() {
            if let Some(hit) = guard.get_fresh(url) {
                return Ok((hit, true));
            }
        }
    }

    let stale_etag = if !fresh {
        web_cache()
            .lock()
            .ok()
            .and_then(|g| g.get_stale_etag(url))
    } else {
        None
    };

    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("too many redirects");
        }
        if let Err(reason) = validate_public_url(attempt.url().as_str()) {
            return attempt.error(reason);
        }
        attempt.follow()
    });

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(20))
        .user_agent(BROWSER_UA)
        .redirect(policy)
        .build()
        .map_err(|e| format!("http client build failed: {e}"))?;

    let mut req = client.get(url);
    if let Some((ref etag, _)) = stale_etag {
        req = req.header(reqwest::header::IF_NONE_MATCH, etag);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("web_fetch '{url}' failed: {e}"))?;
    let status = resp.status();

    if status == reqwest::StatusCode::NOT_MODIFIED {
        if let Some((_, mut cached)) = stale_etag {
            let now = Instant::now();
            cached.fetched_at = now;
            cached.last_used = now;
            if let Ok(mut guard) = web_cache().lock() {
                guard.insert(url.to_string(), cached.clone());
            }
            return Ok((cached, true));
        }
    }

    let final_url = resp.url().to_string();
    validate_public_url(&final_url)?;
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    if !status.is_success() {
        return Err(format!("web_fetch '{final_url}' returned HTTP {status}"));
    }

    let mut raw_bytes: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("web_fetch read failed: {e}"))?;
        let remaining = MAX_FETCH_RAW_BYTES.saturating_sub(raw_bytes.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        raw_bytes.extend_from_slice(&chunk[..take]);
        if raw_bytes.len() >= MAX_FETCH_RAW_BYTES {
            break;
        }
    }

    let raw = String::from_utf8_lossy(&raw_bytes);
    let is_html = content_type.contains("html") || raw.trim_start().starts_with('<');
    let (markdown, bot_wall_note) = if is_html {
        let md = html_to_markdown(&raw);
        let note = detect_bot_or_js_wall(&raw, &md);
        (md, note)
    } else {
        (raw.into_owned(), None)
    };

    let now = Instant::now();
    let page = CachedPage {
        final_url: final_url.clone(),
        markdown,
        etag,
        fetched_at: now,
        last_used: now,
        bot_wall_note,
    };

    if let Ok(mut guard) = web_cache().lock() {
        guard.insert(url.to_string(), page.clone());
        if final_url != url {
            guard.insert(final_url, page.clone());
        }
    }

    Ok((page, false))
}

fn percent_encode_form(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Public MCP tool entrypoints
// ---------------------------------------------------------------------------

pub async fn run_web_search(args: &Value, brave_api_key: Option<&str>) -> Result<String, String> {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required non-empty string argument 'query'".to_string())?;
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, MAX_SEARCH_RESULTS))
        .unwrap_or(DEFAULT_SEARCH_RESULTS);
    let fetch_top = args
        .get("fetch_top")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(MAX_FETCH_TOP))
        .unwrap_or(0);
    let fetch_budget = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1_000, 24_000))
        .unwrap_or(10_000);

    let key = brave_api_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("BRAVE_SEARCH_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            "web_search requires a Brave Search API key — paste your key in Harness Tools -> Web Search (or set BRAVE_SEARCH_API_KEY)."
                .to_string()
        })?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("http client build failed: {e}"))?;

    let url = format!(
        "https://api.search.brave.com/res/v1/web/search?q={}&count={}",
        percent_encode_form(query),
        max_results
    );
    let resp = client
        .get(&url)
        .header("Accept", "application/json")
        .header("X-Subscription-Token", &key)
        .send()
        .await
        .map_err(|e| format!("Brave Search request failed: {e}"))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Brave Search read body failed: {e}"))?;

    if !status.is_success() {
        return Err(format!("Brave Search API returned HTTP {status}: {body}"));
    }

    let json_val: Value =
        serde_json::from_str(&body).map_err(|e| format!("Brave Search JSON parse error: {e}"))?;
    let results = json_val
        .pointer("/web/results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if results.is_empty() {
        return Ok(format!("[no web search results for '{query}']"));
    }

    let mut out = vec![format!(
        "Brave Search '{}' ({} results):",
        query,
        results.len()
    )];
    let mut top_urls: Vec<String> = Vec::new();
    for (idx, item) in results.iter().take(max_results).enumerate() {
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("(untitled)");
        let res_url = item.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let desc = item
            .get("description")
            .and_then(|v| v.as_str())
            .map(strip_tags)
            .unwrap_or_default();
        out.push(format!("{}. {title}\n   {res_url}", idx + 1));
        if !desc.is_empty() {
            out.push(format!("   {desc}"));
        }
        if top_urls.len() < fetch_top && (res_url.starts_with("http://") || res_url.starts_with("https://")) {
            top_urls.push(res_url.to_string());
        }
    }

    if !top_urls.is_empty() {
        let per_page_budget = (fetch_budget / top_urls.len()).clamp(1_200, 4_500);
        let futs = top_urls.into_iter().map(|u| async move {
            let t0 = Instant::now();
            match fetch_or_get_cached(&u, false).await {
                Ok((page, cached)) => {
                    let hint = format!(
                        "Drill down (<1ms cached): web_fetch(url=\"{}\", query|section|find|start_line)",
                        page.final_url
                    );
                    let mut body = digest::smart_digest(&page.markdown, per_page_budget, &hint);
                    if let Some(note) = page.bot_wall_note {
                        body.push_str(&format!("\n[note: {note}]"));
                    }
                    let label = if cached {
                        format!("{} [cached]", page.final_url)
                    } else {
                        page.final_url
                    };
                    BatchEntry {
                        label,
                        ok: true,
                        body,
                        elapsed_ms: t0.elapsed().as_millis(),
                    }
                }
                Err(e) => BatchEntry {
                    label: u,
                    ok: false,
                    body: e,
                    elapsed_ms: t0.elapsed().as_millis(),
                },
            }
        });
        let entries = futures_util::future::join_all(futs).await;
        out.push(String::new());
        out.push(digest::format_budgeted_batch(&entries, fetch_budget));
    }

    Ok(out.join("\n"))
}

pub async fn run_web_fetch(args: &Value) -> Result<String, String> {
    let url = args
        .get("url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required string argument 'url'".to_string())?;
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(500, MAX_FETCH_BUDGET))
        .unwrap_or(DEFAULT_FETCH_BUDGET);
    let raw_mode = args.get("raw").and_then(|v| v.as_bool()).unwrap_or(false);
    let fresh = args.get("fresh").and_then(|v| v.as_bool()).unwrap_or(false);

    let section = args
        .get("section")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let find = args
        .get("find")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let start_line = args
        .get("start_line")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let end_line = args
        .get("end_line")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);

    let t0 = Instant::now();
    let (page, from_cache) = fetch_or_get_cached(url, fresh).await?;
    let elapsed_ms = t0.elapsed().as_millis();

    let body = if let Some(sec) = section {
        digest::extract_section(&page.markdown, sec, max_chars)?
    } else if let Some(q) = query {
        digest::extract_query_bm25(&page.markdown, q, max_chars)?
    } else if let Some(f) = find {
        digest::extract_find_matches(&page.markdown, f, max_chars)?
    } else if let Some(s) = start_line {
        digest::extract_line_range(&page.markdown, s, end_line, max_chars)?
    } else if raw_mode {
        let lines: Vec<&str> = page.markdown.lines().collect();
        let numbered = digest::format_numbered_lines(&lines, 1, lines.len());
        if numbered.len() > max_chars {
            let cut = digest::truncate_utf8_fence_safe(&numbered, max_chars.saturating_sub(80));
            format!(
                "{cut}\n[truncated to ~{max_chars} of {} bytes; use start_line/end_line or query]",
                numbered.len()
            )
        } else {
            numbered
        }
    } else {
        let hint = format!(
            "Drill down (<1 ms from 1h RAM cache): re-call web_fetch with url=\"{}\" and one of: section=\"...\", query=\"...\", find=\"...\", or start_line/end_line.",
            page.final_url
        );
        digest::smart_digest(&page.markdown, max_chars, &hint)
    };

    let cache_tag = if from_cache {
        format!("RAM cache hit · {elapsed_ms} ms")
    } else {
        format!("network · {elapsed_ms} ms")
    };
    let mut header = format!("URL: {} ({cache_tag})\n\n", page.final_url);
    header.push_str(&body);
    if let Some(note) = page.bot_wall_note {
        header.push_str(&format!("\n\n[note: {note}]"));
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_guard_blocks_loopback_and_private_targets() {
        assert!(validate_public_url("http://127.0.0.1:8888/v1/models").is_err());
        assert!(validate_public_url("http://localhost:17777/mcp").is_err());
        assert!(validate_public_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(validate_public_url("http://192.168.1.1/admin").is_err());
        assert!(validate_public_url("http://10.0.0.5/").is_err());
        assert!(validate_public_url("https://[::1]/").is_err());
        assert!(validate_public_url("http://metadata.google.internal/").is_err());
        assert!(validate_public_url("https://93.184.216.34/").is_ok());
    }

    #[test]
    fn html_to_markdown_preserves_headings_code_and_strips_nav() {
        let html = "<html><head><title>Docs</title><style>body{color:red}</style><script>alert(1)</script></head>\
                    <body><nav>Home About Pricing</nav><main><h1>Intro</h1><p>Hello &amp; <code>world</code></p>\
                    <h2>Code</h2><pre><code>fn main() {\n    println!(\"ok\");\n}</code></pre></main>\
                    <footer>Copyright 2026</footer></body></html>";
        let md = html_to_markdown(html);
        assert!(md.contains("# Intro"), "got: {md}");
        assert!(md.contains("## Code"), "got: {md}");
        assert!(md.contains("`world`"), "got: {md}");
        assert!(md.contains("```"), "got: {md}");
        assert!(md.contains("fn main()"), "got: {md}");
        assert!(!md.contains("alert(1)"));
        assert!(!md.contains("color:red"));
        assert!(!md.contains("Home About Pricing"));
        assert!(!md.contains("Copyright 2026"));
    }

    #[test]
    fn bot_wall_detector_flags_cloudflare_js_gate() {
        let html = "<html><head><title>Just a moment...</title></head><body>Enable JavaScript and cookies to continue</body></html>";
        let md = html_to_markdown(html);
        assert!(detect_bot_or_js_wall(html, &md).is_some());
    }
}
