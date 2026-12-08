//! Lightweight in-process Web MCP tools for the embedded Codex harness:
//! - `web_search` — Brave Search API returning clean title/URL/snippet
//! - `web_fetch`  — Fetches a public HTTP(S) page (with SSRF guard + 2 MiB stream cap) and strips HTML
//!
//! Uses `reqwest` already in `gateway` (zero extra crates).

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::net::{IpAddr, ToSocketAddrs};
use std::time::Duration;

const DEFAULT_SEARCH_RESULTS: usize = 8;
const MAX_SEARCH_RESULTS: usize = 15;
const DEFAULT_FETCH_CHARS: usize = 16_000;
const MAX_FETCH_CHARS: usize = 32_000;
const MAX_FETCH_RAW_BYTES: usize = 2 * 1024 * 1024;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "web_search",
            "description": "Search the web via Brave Search API and return clean numbered results (title, URL, snippet). Requires a Brave Search API key in Harness ⚙ Tools or BRAVE_SEARCH_API_KEY env var. Use web_fetch to read a specific result page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query string" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 15, "description": "Maximum results to return (default 8, cap 15)" }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "web_fetch",
            "description": "Fetch an HTTP/HTTPS URL and return clean plain text (scripts/styles/HTML stripped). Capped at max_chars (default 16000, max 32000).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "HTTP or HTTPS URL to fetch" },
                    "max_chars": { "type": "integer", "minimum": 500, "maximum": 32000, "description": "Maximum characters to return (default 16000, cap 32000)" }
                },
                "required": ["url"]
            }
        }),
    ]
}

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

fn html_to_readable_text(html: &str) -> String {
    // Strip <script>, <style>, <noscript>, <svg>, and HTML comments case-insensitively.
    let mut cleaned = String::with_capacity(html.len());
    let lower = html.to_ascii_lowercase();
    let mut i = 0usize;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if lower[i..].starts_with("<!--") {
            if let Some(end) = lower[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
        }
        let mut skipped = false;
        for tag in ["script", "style", "noscript", "svg"] {
            let open = format!("<{tag}");
            if lower[i..].starts_with(&open) {
                let close = format!("</{tag}>");
                if let Some(end) = lower[i + open.len()..].find(&close) {
                    i += open.len() + end + close.len();
                    cleaned.push(' ');
                    skipped = true;
                    break;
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

    // Convert block tags into newlines, strip remaining tags.
    let mut out = String::with_capacity(cleaned.len() / 2);
    let mut in_tag = false;
    let mut tag_buf = String::new();
    for ch in cleaned.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let t = tag_buf
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(
                    t.as_str(),
                    "p" | "div" | "br" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                        | "pre" | "blockquote" | "section" | "article" | "hr"
                ) {
                    out.push('\n');
                }
            } else if tag_buf.len() < 32 {
                tag_buf.push(ch);
            }
            continue;
        }
        out.push(ch);
    }

    let unescaped = html_unescape(&out);
    let mut lines = Vec::new();
    let mut prev_blank = false;
    for raw_line in unescaped.lines() {
        let compact: String = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if compact.is_empty() {
            if !prev_blank && !lines.is_empty() {
                lines.push(String::new());
                prev_blank = true;
            }
        } else {
            lines.push(compact);
            prev_blank = false;
        }
    }
    lines.join("\n")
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
            "web_search requires a Brave Search API key — paste your key in Harness ⚙ Tools -> Web Search (or set BRAVE_SEARCH_API_KEY)."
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
    for (idx, item) in results.iter().take(max_results).enumerate() {
        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("(untitled)");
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
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!("invalid URL '{url}': must start with http:// or https://"));
    }
    validate_public_url(url)?;
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(500, MAX_FETCH_CHARS))
        .unwrap_or(DEFAULT_FETCH_CHARS);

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
        .timeout(Duration::from_secs(20))
        .user_agent(BROWSER_UA)
        .redirect(policy)
        .build()
        .map_err(|e| format!("http client build failed: {e}"))?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("web_fetch '{url}' failed: {e}"))?;
    let status = resp.status();
    let final_url = resp.url().to_string();
    validate_public_url(&final_url)?;
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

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
    let text = if content_type.contains("html") || raw.trim_start().starts_with('<') {
        html_to_readable_text(&raw)
    } else {
        raw.into_owned()
    };

    let char_count = text.chars().count();
    let body = if char_count > max_chars {
        let cut: String = text.chars().take(max_chars).collect();
        format!("{cut}\n\n[truncated to {max_chars} of {char_count} chars]")
    } else {
        text
    };

    Ok(format!("URL: {final_url}\n\n{body}"))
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
        assert!(validate_public_url("https://93.184.216.34/").is_ok());
    }

    #[test]
    fn html_to_readable_text_strips_scripts_and_styles() {
        let html = "<html><head><style>body{color:red}</style><script>alert(1)</script></head><body><h1>Hello</h1><p>World &amp; Friends</p></body></html>";
        let text = html_to_readable_text(html);
        assert!(text.contains("Hello"));
        assert!(text.contains("World & Friends"));
        assert!(!text.contains("alert(1)"));
        assert!(!text.contains("color:red"));
    }
}
