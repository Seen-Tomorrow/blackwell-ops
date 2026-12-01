//! Lightweight in-process Web MCP tools for the embedded Codex harness:
//! - `web_search` — Zero-config DuckDuckGo HTML search returning clean title/URL/snippet
//! - `web_fetch`  — Fetches an HTTP(S) page and strips HTML into readable plain text
//!
//! Uses `reqwest` already in `gateway` (zero extra crates).

use serde_json::{json, Value};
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

#[cfg(test)]
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex_str, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
fn unwrap_ddg_url(href: &str) -> String {
    let decoded_href = html_unescape(href);
    if let Some(idx) = decoded_href.find("uddg=") {
        let rest = &decoded_href[idx + 5..];
        let end = rest.find('&').unwrap_or(rest.len());
        return percent_decode(&rest[..end]);
    }
    if decoded_href.starts_with("//") {
        return format!("https:{decoded_href}");
    }
    decoded_href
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

#[cfg(test)]
fn parse_ddg_html(html: &str, max_results: usize) -> Vec<(String, String, String)> {
    let mut results = Vec::new();
    let mut rem = html;
    while results.len() < max_results {
        let Some(pos) = rem.find("class=\"result__a\"") else {
            break;
        };
        // Find the enclosing <a ...> tag start before `class="result__a"`
        let before = &rem[..pos];
        let a_start = before.rfind("<a").unwrap_or(pos);
        let after_a = &rem[a_start..];
        let Some(tag_end) = after_a.find('>') else {
            break;
        };
        let tag_attrs = &after_a[..tag_end];
        let href = tag_attrs
            .find("href=\"")
            .and_then(|h| {
                let s = &tag_attrs[h + 6..];
                s.find('"').map(|e| &s[..e])
            })
            .unwrap_or("");
        let url = unwrap_ddg_url(href);

        let title_start = &after_a[tag_end + 1..];
        let Some(a_close) = title_start.find("</a>") else {
            break;
        };
        let title = strip_tags(&title_start[..a_close]);

        // Advance past </a> and look for result__snippet before the next result__a
        let after_link = &title_start[a_close + 4..];
        let next_result_pos = after_link
            .find("class=\"result__a\"")
            .unwrap_or(after_link.len());
        let chunk = &after_link[..next_result_pos];
        let snippet = chunk
            .find("class=\"result__snippet\"")
            .and_then(|sp| {
                let s = &chunk[sp..];
                let gt = s.find('>')?;
                let body = &s[gt + 1..];
                let end = body.find("</a>").or_else(|| body.find("</div>"))?;
                Some(strip_tags(&body[..end]))
            })
            .unwrap_or_default();

        if !title.is_empty() && !url.is_empty() {
            results.push((title, url, snippet));
        }
        rem = after_link;
    }
    results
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
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(500, MAX_FETCH_CHARS))
        .unwrap_or(DEFAULT_FETCH_CHARS);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(BROWSER_UA)
        .build()
        .map_err(|e| format!("http client build failed: {e}"))?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("web_fetch '{url}' failed: {e}"))?;
    let status = resp.status();
    let final_url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if !status.is_success() {
        return Err(format!("web_fetch '{final_url}' returned HTTP {status}"));
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("web_fetch read failed: {e}"))?;
    let slice = if bytes.len() > MAX_FETCH_RAW_BYTES {
        &bytes[..MAX_FETCH_RAW_BYTES]
    } else {
        &bytes[..]
    };
    let raw = String::from_utf8_lossy(slice);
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
    fn parses_ddg_html_and_unwraps_redirect_urls() {
        let sample = r##"
          <div class="result">
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fdriver%3Fv%3D1&amp;rut=abc">Realtek <b>RTL8127</b> Driver</a>
            <a class="result__snippet" href="#">Fix Windows 11 &amp; Ethernet link drops.</a>
          </div>
        "##;
        let parsed = parse_ddg_html(sample, 5);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "Realtek RTL8127 Driver");
        assert_eq!(parsed[0].1, "https://example.com/driver?v=1");
        assert_eq!(parsed[0].2, "Fix Windows 11 & Ethernet link drops.");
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
