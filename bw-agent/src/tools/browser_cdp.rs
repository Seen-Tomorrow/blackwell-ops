//! Opt-in loopback-only Chrome DevTools Protocol (CDP) browser tool.
//!
//! Zero extra crates: implements a minimal FIPS 180-4 SHA-1 helper for the
//! RFC 6455 `Sec-WebSocket-Accept` handshake and a strict loopback-only
//! WebSocket client directly over `tokio::net::TcpStream`.
//!
//! Pack membership: `ToolPack::Browser` (default OFF in `ToolPackPolicy`).

use crate::llm::media::{self, MediaAttachment, MediaKind};
use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

const WS_ACCEPT_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const DEFAULT_CDP_PORT: u16 = 9222;
const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 32 * 1024 * 1024;

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

const COMPACT_DOM_SNAPSHOT_JS: &str = r#"(() => {
  const title = document.title || '';
  const url = location.href || '';
  const interactive = Array.from(document.querySelectorAll('a,button,input,select,textarea,[role="button"],[role="link"]'))
    .slice(0, 60)
    .map((el, i) => {
      const tag = el.tagName.toLowerCase();
      const id = el.id ? '#' + el.id : '';
      const role = el.getAttribute('role') ? '[' + el.getAttribute('role') + ']' : '';
      const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || '')
        .replace(/\s+/g, ' ')
        .trim()
        .slice(0, 80);
      return `${i + 1}. <${tag}${id}${role}> ${text}`;
    });
  const bodyText = (document.body && document.body.innerText ? document.body.innerText : '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 3000);
  return JSON.stringify({ title, url, interactive, text: bodyText });
})()"#;

// ---------------------------------------------------------------------------
// FIPS 180-4 SHA-1 (RFC 6455 Sec-WebSocket-Accept only — zero new crates)
// ---------------------------------------------------------------------------

pub(crate) fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for block in padded.chunks_exact(64) {
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];

        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn compute_ws_accept_key(client_key: &str) -> String {
    let mut input = String::with_capacity(client_key.len() + WS_ACCEPT_GUID.len());
    input.push_str(client_key.trim());
    input.push_str(WS_ACCEPT_GUID);
    let digest = sha1_digest(input.as_bytes());
    media::encode_base64(&digest)
}

fn next_random_bytes<const N: usize>(seed_tag: u64) -> [u8; N] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let mut hasher = Sha256::new();
    hasher.update(nanos.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    hasher.update(seed_tag.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; N];
    out.copy_from_slice(&digest[..N]);
    out
}

// ---------------------------------------------------------------------------
// Strict Loopback Guard
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedLoopbackEndpoint {
    pub addr: SocketAddr,
    pub host_header: String,
    pub path: String,
    pub port: u16,
}

pub fn validate_loopback_port(port: u16, allowed_ports: Option<&[u16]>) -> Result<u16, String> {
    if port == 0 {
        return Err("CDP port must be between 1 and 65535".to_string());
    }
    if let Some(allowed) = allowed_ports {
        if !allowed.contains(&port) {
            return Err(format!(
                "CDP port {port} is not in the configured loopback allowlist"
            ));
        }
    }
    Ok(port)
}

/// Validates a `Page.navigate` target URL. Allows only `http://`, `https://`,
/// or exact `about:blank` (case-insensitive) and rejects `file://`, `javascript:`,
/// `data:`, `chrome://`, `edge://`, `vbscript:`, etc.
pub fn validate_navigate_url(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Action 'navigate' requires a non-empty 'url'".to_string());
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return Ok(trimmed);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(trimmed);
    }
    Err(format!(
        "Disallowed navigate URL scheme in '{trimmed}'; only http://, https://, or about:blank are permitted"
    ))
}

/// Validates that `raw_url` is a plain `ws://` endpoint strictly bound to
/// `127.0.0.1`, `[::1]`, or `localhost` (resolving exclusively to loopback IPs).
/// Rejects arbitrary hosts, `0.0.0.0`, LAN/link-local IPs, userinfo, and
/// non-allowlisted ports.
pub fn parse_and_validate_loopback_ws_url(
    raw_url: &str,
    allowed_ports: Option<&[u16]>,
) -> Result<ValidatedLoopbackEndpoint, String> {
    let trimmed = raw_url.trim();
    let rest = trimmed
        .strip_prefix("ws://")
        .ok_or_else(|| format!("Only loopback ws:// CDP URLs are allowed (got '{trimmed}')"))?;

    let (authority, path) = match rest.find(['/', '?']) {
        Some(idx) => {
            let tail = &rest[idx..];
            let norm_path = if tail.starts_with('?') {
                format!("/{tail}")
            } else {
                tail.to_string()
            };
            (&rest[..idx], norm_path)
        }
        None => (rest, "/".to_string()),
    };

    if authority.is_empty() {
        return Err("CDP URL is missing host and port".to_string());
    }
    if authority.contains('@') {
        return Err("CDP URL must not contain userinfo".to_string());
    }

    let (host, port_str) = if let Some(bracketed) = authority.strip_prefix('[') {
        let end = bracketed
            .find(']')
            .ok_or_else(|| "Malformed IPv6 host in CDP URL".to_string())?;
        let ipv6_host = &bracketed[..end];
        let after = &bracketed[end + 1..];
        let p = after
            .strip_prefix(':')
            .ok_or_else(|| "CDP URL must include an explicit port".to_string())?;
        (ipv6_host, p)
    } else {
        authority
            .rsplit_once(':')
            .ok_or_else(|| "CDP URL must include an explicit port".to_string())?
    };

    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("Invalid port in CDP URL: '{port_str}'"))?;
    validate_loopback_port(port, allowed_ports)?;

    let (addr, host_header) = if host == "127.0.0.1" {
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        (SocketAddr::new(ip, port), format!("127.0.0.1:{port}"))
    } else if host == "::1" {
        let ip = IpAddr::V6(std::net::Ipv6Addr::LOCALHOST);
        (SocketAddr::new(ip, port), format!("[::1]:{port}"))
    } else if host.eq_ignore_ascii_case("localhost") {
        let resolved: Vec<SocketAddr> = ("localhost", port)
            .to_socket_addrs()
            .map_err(|e| format!("Failed to resolve 'localhost': {e}"))?
            .collect();
        if resolved.is_empty() {
            return Err("'localhost' resolved to no addresses".to_string());
        }
        if resolved.iter().any(|sa| !sa.ip().is_loopback()) {
            return Err("Refusing 'localhost': resolved to a non-loopback IP".to_string());
        }
        let chosen = resolved
            .iter()
            .copied()
            .find(|sa| sa.is_ipv4())
            .unwrap_or(resolved[0]);
        (chosen, format!("localhost:{port}"))
    } else {
        return Err(format!(
            "Refusing non-loopback CDP host '{host}'; only 127.0.0.1, ::1, or localhost are allowed"
        ));
    };

    Ok(ValidatedLoopbackEndpoint {
        addr,
        host_header,
        path,
        port,
    })
}

// ---------------------------------------------------------------------------
// Cancellation + Timeout Helpers
// ---------------------------------------------------------------------------

async fn with_timeout_and_cancel<T, F>(
    timeout: Duration,
    cancel: &CancellationToken,
    fut: F,
    label: &str,
) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    tokio::select! {
        _ = cancel.cancelled() => Err("CDP operation cancelled".to_string()),
        res = tokio::time::timeout(timeout, fut) => {
            match res {
                Ok(inner) => inner,
                Err(_) => Err(format!("CDP operation timed out after {} ms ({label})", timeout.as_millis())),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Loopback HTTP/1.1 GET (bypasses proxies & redirects)
// ---------------------------------------------------------------------------

async fn loopback_http_get_json(
    port: u16,
    path: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let fut = async {
        let mut stream = TcpStream::connect(addr)
            .await
            .map_err(|e| format!("Failed to connect to CDP at {addr}: {e}"))?;
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("Failed to send CDP HTTP request: {e}"))?;

        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("Failed reading CDP HTTP response: {e}"))?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if raw.len() > MAX_HTTP_BODY_BYTES + MAX_HTTP_HEADER_BYTES {
                return Err("CDP HTTP response exceeded size cap".to_string());
            }
        }

        let split = find_header_end(&raw)
            .ok_or_else(|| "Malformed HTTP response from CDP endpoint".to_string())?;
        let header_str = String::from_utf8_lossy(&raw[..split]);
        let body_bytes = &raw[split + 4..];

        let status_line = header_str.lines().next().unwrap_or("");
        let status_code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if !(200..300).contains(&status_code) {
            return Err(format!("CDP HTTP GET {path} returned status {status_code}"));
        }

        let is_chunked = header_str.lines().any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
            })
        });

        let decoded_body = if is_chunked {
            decode_chunked_body(body_bytes)?
        } else {
            body_bytes.to_vec()
        };

        serde_json::from_slice(&decoded_body)
            .map_err(|e| format!("CDP HTTP GET {path} returned invalid JSON: {e}"))
    };

    with_timeout_and_cancel(timeout, cancel, fut, path).await
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn decode_chunked_body(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < input.len() {
        let rel_end = input[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "Malformed chunked HTTP encoding".to_string())?;
        let size_line = std::str::from_utf8(&input[pos..pos + rel_end])
            .map_err(|_| "Invalid UTF-8 in chunk size".to_string())?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("Invalid chunk size '{size_hex}'"))?;
        pos += rel_end + 2;
        if size == 0 {
            break;
        }
        if pos + size > input.len() {
            return Err("Truncated chunked HTTP body".to_string());
        }
        out.extend_from_slice(&input[pos..pos + size]);
        pos += size;
        if input.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Minimal RFC 6455 WebSocket Client
// ---------------------------------------------------------------------------

pub(crate) fn encode_ws_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | (opcode & 0x0F)); // FIN=1

    let len = payload.len();
    if len < 126 {
        frame.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }

    frame.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i & 3]);
    }
    frame
}

struct WsClient {
    stream: TcpStream,
    read_buf: Vec<u8>,
    timeout: Duration,
}

impl WsClient {
    async fn connect(
        endpoint: &ValidatedLoopbackEndpoint,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let key_bytes = next_random_bytes::<16>(endpoint.port as u64);
        let client_key = media::encode_base64(&key_bytes);
        let expected_accept = compute_ws_accept_key(&client_key);

        let fut = async {
            let mut stream = TcpStream::connect(endpoint.addr)
                .await
                .map_err(|e| format!("CDP WebSocket connect failed ({}): {e}", endpoint.addr))?;

            let req = format!(
                "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
                endpoint.path, endpoint.host_header, client_key
            );
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| format!("Failed sending WebSocket upgrade request: {e}"))?;

            let mut buf = Vec::with_capacity(1024);
            let mut tmp = [0u8; 1024];
            let header_end = loop {
                if let Some(pos) = find_header_end(&buf) {
                    break pos;
                }
                if buf.len() > MAX_HTTP_HEADER_BYTES {
                    return Err("WebSocket upgrade response headers too large".to_string());
                }
                let n = stream
                    .read(&mut tmp)
                    .await
                    .map_err(|e| format!("Failed reading WebSocket upgrade response: {e}"))?;
                if n == 0 {
                    return Err("Peer closed connection during WebSocket handshake".to_string());
                }
                buf.extend_from_slice(&tmp[..n]);
            };

            let header_text = String::from_utf8_lossy(&buf[..header_end]);
            let status_line = header_text.lines().next().unwrap_or("");
            if !status_line.contains(" 101 ") && !status_line.ends_with(" 101") {
                return Err(format!("WebSocket upgrade rejected: {status_line}"));
            }

            let mut has_upgrade = false;
            let mut has_connection_upgrade = false;
            let mut accept_val: Option<String> = None;

            for line in header_text.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':') {
                    let key_lower = k.trim().to_ascii_lowercase();
                    let val_trim = v.trim();
                    match key_lower.as_str() {
                        "upgrade" => has_upgrade = val_trim.eq_ignore_ascii_case("websocket"),
                        "connection" => {
                            has_connection_upgrade = val_trim
                                .split(',')
                                .any(|p| p.trim().eq_ignore_ascii_case("upgrade"));
                        }
                        "sec-websocket-accept" => accept_val = Some(val_trim.to_string()),
                        _ => {}
                    }
                }
            }

            if !has_upgrade || !has_connection_upgrade {
                return Err("WebSocket upgrade response missing Upgrade/Connection headers".to_string());
            }
            if accept_val.as_deref() != Some(expected_accept.as_str()) {
                return Err(format!(
                    "Invalid Sec-WebSocket-Accept header (expected '{expected_accept}', got {:?})",
                    accept_val
                ));
            }

            let leftover = buf[header_end + 4..].to_vec();
            Ok(Self {
                stream,
                read_buf: leftover,
                timeout,
            })
        };

        with_timeout_and_cancel(timeout, cancel, fut, "ws connect").await
    }

    async fn read_exact_bytes(&mut self, n: usize) -> Result<Vec<u8>, String> {
        while self.read_buf.len() < n {
            let mut tmp = [0u8; 4096];
            let read = self
                .stream
                .read(&mut tmp)
                .await
                .map_err(|e| format!("WebSocket read error: {e}"))?;
            if read == 0 {
                return Err("WebSocket connection closed unexpectedly".to_string());
            }
            self.read_buf.extend_from_slice(&tmp[..read]);
        }
        let out: Vec<u8> = self.read_buf.drain(..n).collect();
        Ok(out)
    }

    async fn read_frame(&mut self) -> Result<(bool, u8, Vec<u8>), String> {
        let hdr = self.read_exact_bytes(2).await?;
        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        let len_code = hdr[1] & 0x7F;

        let payload_len: usize = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let ext = self.read_exact_bytes(2).await?;
                u16::from_be_bytes([ext[0], ext[1]]) as usize
            }
            127 => {
                let ext = self.read_exact_bytes(8).await?;
                let raw = u64::from_be_bytes([
                    ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                ]);
                if raw > MAX_WS_FRAME_BYTES as u64 {
                    return Err(format!("WebSocket frame exceeds {MAX_WS_FRAME_BYTES} byte limit"));
                }
                raw as usize
            }
            _ => unreachable!(),
        };

        if payload_len > MAX_WS_FRAME_BYTES {
            return Err(format!("WebSocket frame exceeds {MAX_WS_FRAME_BYTES} byte limit"));
        }

        let mask = if masked {
            let m = self.read_exact_bytes(4).await?;
            Some([m[0], m[1], m[2], m[3]])
        } else {
            None
        };

        let mut payload = self.read_exact_bytes(payload_len).await?;
        if let Some(m) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= m[i & 3];
            }
        }
        Ok((fin, opcode, payload))
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mask = next_random_bytes::<4>(payload.len() as u64);
        let frame = encode_ws_frame(opcode, payload, mask);
        self.stream
            .write_all(&frame)
            .await
            .map_err(|e| format!("WebSocket write error: {e}"))
    }

    async fn send_text(&mut self, text: &str, cancel: &CancellationToken) -> Result<(), String> {
        let timeout = self.timeout;
        let bytes = text.as_bytes();
        tokio::select! {
            _ = cancel.cancelled() => Err("CDP operation cancelled".to_string()),
            res = tokio::time::timeout(timeout, self.send_frame(0x1, bytes)) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(format!("CDP WebSocket send timed out after {} ms", timeout.as_millis())),
                }
            }
        }
    }

    async fn recv_text(&mut self, cancel: &CancellationToken) -> Result<String, String> {
        let timeout = self.timeout;
        let fut = async {
            let mut msg_opcode: Option<u8> = None;
            let mut acc = Vec::new();
            loop {
                let (fin, opcode, payload) = self.read_frame().await?;
                match opcode {
                    0x9 => {
                        // Ping -> respond immediately with masked Pong (even mid-fragment).
                        self.send_frame(0xA, &payload).await?;
                    }
                    0xA => {
                        // Pong -> ignore.
                    }
                    0x8 => {
                        let _ = self.send_frame(0x8, &[]).await;
                        return Err("CDP WebSocket closed by remote peer".to_string());
                    }
                    0x1 | 0x2 => {
                        if msg_opcode.is_some() {
                            return Err("Protocol error: overlapping WebSocket data frame".to_string());
                        }
                        msg_opcode = Some(opcode);
                        acc = payload;
                        if acc.len() > MAX_WS_FRAME_BYTES {
                            return Err("Reassembled WebSocket message exceeds size cap".to_string());
                        }
                        if fin {
                            if opcode == 0x1 {
                                return String::from_utf8(acc)
                                    .map_err(|e| format!("Invalid UTF-8 in CDP text frame: {e}"));
                            }
                            msg_opcode = None;
                            acc.clear();
                        }
                    }
                    0x0 => {
                        if msg_opcode.is_none() {
                            return Err("Protocol error: unexpected continuation frame".to_string());
                        }
                        if acc.len() + payload.len() > MAX_WS_FRAME_BYTES {
                            return Err("Reassembled WebSocket message exceeds size cap".to_string());
                        }
                        acc.extend_from_slice(&payload);
                        if fin {
                            let op = msg_opcode.take().unwrap_or(0x1);
                            if op == 0x1 {
                                return String::from_utf8(acc)
                                    .map_err(|e| format!("Invalid UTF-8 in CDP text frame: {e}"));
                            }
                            acc.clear();
                        }
                    }
                    other => {
                        return Err(format!("Unsupported WebSocket opcode 0x{other:x}"));
                    }
                }
            }
        };

        tokio::select! {
            _ = cancel.cancelled() => Err("CDP operation cancelled".to_string()),
            res = tokio::time::timeout(timeout, fut) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(format!("CDP WebSocket receive timed out after {} ms", timeout.as_millis())),
                }
            }
        }
    }

    async fn close(&mut self) {
        let _ = self.send_frame(0x8, &[]).await;
    }
}

async fn cdp_call(
    ws: &mut WsClient,
    id: u64,
    method: &str,
    params: Value,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let payload = json!({
        "id": id,
        "method": method,
        "params": params,
    });
    ws.send_text(&payload.to_string(), cancel).await?;

    loop {
        let raw = ws.recv_text(cancel).await?;
        let val: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid JSON from CDP WebSocket: {e}"))?;
        if val.get("id").and_then(Value::as_u64) != Some(id) {
            // Skip asynchronous CDP domain events.
            continue;
        }
        if let Some(err) = val.get("error") {
            return Err(format!("CDP {method} error: {err}"));
        }
        return Ok(val.get("result").cloned().unwrap_or_else(|| json!({})));
    }
}

fn format_eval_result(result: &Value) -> Result<String, String> {
    if let Some(exc) = result.get("exceptionDetails") {
        let desc = exc
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(Value::as_str)
            .or_else(|| exc.get("text").and_then(Value::as_str))
            .unwrap_or("JavaScript exception");
        return Err(format!("JS evaluation failed: {desc}"));
    }
    let inner = result.get("result").unwrap_or(result);
    if let Some(val) = inner.get("value") {
        return match val {
            Value::String(s) => Ok(s.clone()),
            other => serde_json::to_string_pretty(other)
                .map_err(|e| format!("Failed formatting JS result: {e}")),
        };
    }
    if let Some(desc) = inner.get("description").and_then(Value::as_str) {
        return Ok(desc.to_string());
    }
    let t = inner.get("type").and_then(Value::as_str).unwrap_or("undefined");
    Ok(t.to_string())
}

fn decoded_base64_len(b64: &str) -> u64 {
    let mut clean_len: usize = 0;
    let mut tail = [0u8; 2];
    for b in b64.bytes() {
        if !b.is_ascii_whitespace() {
            tail[0] = tail[1];
            tail[1] = b;
            clean_len += 1;
        }
    }
    if clean_len == 0 {
        return 0;
    }
    let pad = tail.iter().filter(|&&b| b == b'=').count();
    ((clean_len / 4) * 3).saturating_sub(pad) as u64
}

fn select_target<'a>(
    targets: &'a [Value],
    target_id: Option<&str>,
) -> Result<&'a Value, String> {
    if let Some(id) = target_id.map(str::trim).filter(|s| !s.is_empty()) {
        return targets
            .iter()
            .find(|t| t.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("No CDP target found with id '{id}'"));
    }
    targets
        .iter()
        .find(|t| {
            t.get("type").and_then(Value::as_str) == Some("page")
                && t.get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        })
        .or_else(|| {
            targets.iter().find(|t| {
                t.get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            })
        })
        .ok_or_else(|| "No debuggable CDP target with webSocketDebuggerUrl found".to_string())
}

// ---------------------------------------------------------------------------
// BrowserCdpTool
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct BrowserCdpTool {
    default_port: u16,
    allowed_ports: Option<Vec<u16>>,
    timeout: Duration,
}

impl Default for BrowserCdpTool {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserCdpTool {
    pub fn new() -> Self {
        Self {
            default_port: DEFAULT_CDP_PORT,
            allowed_ports: None,
            timeout: DEFAULT_CDP_TIMEOUT,
        }
    }

    pub fn with_allowed_ports(ports: Vec<u16>) -> Self {
        let default_port = ports.first().copied().unwrap_or(DEFAULT_CDP_PORT);
        Self {
            default_port,
            allowed_ports: Some(ports),
            timeout: DEFAULT_CDP_TIMEOUT,
        }
    }

    pub fn with_default_port(mut self, port: u16) -> Self {
        self.default_port = port;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn run_action(&self, args: &Value, cancel: &CancellationToken) -> ToolOutput {
        let action = match args.get("action").and_then(Value::as_str).map(str::trim) {
            Some(a) if !a.is_empty() => a,
            _ => return ToolOutput::err("Missing required string argument 'action'"),
        };

        let port = match args.get("port") {
            Some(v) => match v.as_u64().and_then(|n| u16::try_from(n).ok()) {
                Some(p) => p,
                None => return ToolOutput::err("Argument 'port' must be an integer 1..=65535"),
            },
            None => self.default_port,
        };
        if let Err(e) = validate_loopback_port(port, self.allowed_ports.as_deref()) {
            return ToolOutput::err(e);
        }

        let target_list_val = match loopback_http_get_json(port, "/json/list", self.timeout, cancel).await {
            Ok(v) => v,
            Err(e) => return ToolOutput::err(e),
        };
        let Some(targets) = target_list_val.as_array() else {
            return ToolOutput::err("CDP /json/list did not return a JSON array");
        };

        if action == "list_targets" {
            let compact: Vec<Value> = targets
                .iter()
                .map(|t| {
                    json!({
                        "id": t.get("id").and_then(Value::as_str).unwrap_or(""),
                        "type": t.get("type").and_then(Value::as_str).unwrap_or(""),
                        "title": t.get("title").and_then(Value::as_str).unwrap_or(""),
                        "url": t.get("url").and_then(Value::as_str).unwrap_or(""),
                        "webSocketDebuggerUrl": t.get("webSocketDebuggerUrl").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect();
            return match serde_json::to_string_pretty(&compact) {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(format!("Failed serializing target list: {e}")),
            };
        }

        let target_id = args.get("target_id").and_then(Value::as_str);
        let target = match select_target(targets, target_id) {
            Ok(t) => t,
            Err(e) => return ToolOutput::err(e),
        };
        let ws_url = match target.get("webSocketDebuggerUrl").and_then(Value::as_str) {
            Some(u) if !u.trim().is_empty() => u,
            _ => return ToolOutput::err("Selected CDP target is missing webSocketDebuggerUrl"),
        };
        let endpoint = match parse_and_validate_loopback_ws_url(ws_url, self.allowed_ports.as_deref()) {
            Ok(ep) => ep,
            Err(e) => return ToolOutput::err(e),
        };

        let mut ws = match WsClient::connect(&endpoint, self.timeout, cancel).await {
            Ok(c) => c,
            Err(e) => return ToolOutput::err(e),
        };

        let output = match action {
            "navigate" => {
                let raw_url = match args.get("url").and_then(Value::as_str) {
                    Some(u) if !u.trim().is_empty() => u,
                    _ => {
                        ws.close().await;
                        return ToolOutput::err("Action 'navigate' requires 'url'");
                    }
                };
                let url = match validate_navigate_url(raw_url) {
                    Ok(u) => u,
                    Err(e) => {
                        ws.close().await;
                        return ToolOutput::err(e);
                    }
                };
                match cdp_call(&mut ws, 1, "Page.navigate", json!({ "url": url }), cancel).await {
                    Ok(res) => ToolOutput::ok(
                        serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string()),
                    ),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "snapshot_dom" => {
                match cdp_call(
                    &mut ws,
                    1,
                    "Runtime.evaluate",
                    json!({ "expression": COMPACT_DOM_SNAPSHOT_JS, "returnByValue": true }),
                    cancel,
                )
                .await
                {
                    Ok(res) => match format_eval_result(&res) {
                        Ok(text) => ToolOutput::ok(text),
                        Err(e) => ToolOutput::err(e),
                    },
                    Err(e) => ToolOutput::err(e),
                }
            }
            "eval_js" => {
                let script = match args.get("script").and_then(Value::as_str) {
                    Some(s) if !s.trim().is_empty() => s,
                    _ => {
                        ws.close().await;
                        return ToolOutput::err("Action 'eval_js' requires 'script'");
                    }
                };
                match cdp_call(
                    &mut ws,
                    1,
                    "Runtime.evaluate",
                    json!({
                        "expression": script,
                        "returnByValue": true,
                        "awaitPromise": true,
                    }),
                    cancel,
                )
                .await
                {
                    Ok(res) => match format_eval_result(&res) {
                        Ok(text) => ToolOutput::ok(text),
                        Err(e) => ToolOutput::err(e),
                    },
                    Err(e) => ToolOutput::err(e),
                }
            }
            "click" => {
                let selector = match args.get("selector").and_then(Value::as_str).map(str::trim) {
                    Some(s) if !s.is_empty() => s,
                    _ => {
                        ws.close().await;
                        return ToolOutput::err("Action 'click' requires 'selector'");
                    }
                };
                let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
                let expr = format!(
                    "(() => {{ const el = document.querySelector({sel_json}); if (!el) return 'not_found'; el.scrollIntoView({{ block: 'center' }}); el.click(); return 'clicked'; }})()"
                );
                match cdp_call(
                    &mut ws,
                    1,
                    "Runtime.evaluate",
                    json!({ "expression": expr, "returnByValue": true }),
                    cancel,
                )
                .await
                {
                    Ok(res) => match format_eval_result(&res) {
                        Ok(s) if s == "not_found" => {
                            ToolOutput::err(format!("Selector not found: {selector}"))
                        }
                        Ok(s) => ToolOutput::ok(format!("{s}: {selector}")),
                        Err(e) => ToolOutput::err(e),
                    },
                    Err(e) => ToolOutput::err(e),
                }
            }
            "type_text" => {
                let selector = match args.get("selector").and_then(Value::as_str).map(str::trim) {
                    Some(s) if !s.is_empty() => s,
                    _ => {
                        ws.close().await;
                        return ToolOutput::err("Action 'type_text' requires 'selector'");
                    }
                };
                let text = match args.get("text").and_then(Value::as_str) {
                    Some(t) => t,
                    None => {
                        ws.close().await;
                        return ToolOutput::err("Action 'type_text' requires 'text'");
                    }
                };
                let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
                let text_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
                let expr = format!(
                    "(() => {{ const el = document.querySelector({sel_json}); if (!el) return 'not_found'; el.focus(); const val = {text_json}; if ('value' in el) {{ const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype; const desc = Object.getOwnPropertyDescriptor(proto, 'value'); if (desc && desc.set) desc.set.call(el, val); else el.value = val; }} else {{ el.textContent = val; }} el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); return 'typed'; }})()"
                );
                match cdp_call(
                    &mut ws,
                    1,
                    "Runtime.evaluate",
                    json!({ "expression": expr, "returnByValue": true }),
                    cancel,
                )
                .await
                {
                    Ok(res) => match format_eval_result(&res) {
                        Ok(s) if s == "not_found" => {
                            ToolOutput::err(format!("Selector not found: {selector}"))
                        }
                        Ok(s) => ToolOutput::ok(format!("{s} into {selector} ({} chars)", text.chars().count())),
                        Err(e) => ToolOutput::err(e),
                    },
                    Err(e) => ToolOutput::err(e),
                }
            }
            "screenshot" => {
                match cdp_call(
                    &mut ws,
                    1,
                    "Page.captureScreenshot",
                    json!({ "format": "png" }),
                    cancel,
                )
                .await
                {
                    Ok(res) => {
                        let Some(data) = res.get("data").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                            ws.close().await;
                            return ToolOutput::err("CDP Page.captureScreenshot returned no image data");
                        };
                        let size_bytes = decoded_base64_len(data);
                        let mut out = ToolOutput::ok(format!(
                            "Captured CDP screenshot (cdp-screenshot.png, image/png, {})",
                            media::format_human_bytes(size_bytes)
                        ));
                        out.attachments = vec![MediaAttachment {
                            kind: MediaKind::Image,
                            mime: "image/png".to_string(),
                            name: "cdp-screenshot.png".to_string(),
                            size_bytes,
                            source: format!("data:image/png;base64,{data}"),
                        }];
                        out
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            other => ToolOutput::err(format!("Unknown browser_cdp action: '{other}'")),
        };

        ws.close().await;
        output
    }
}

impl Tool for BrowserCdpTool {
    fn name(&self) -> &str {
        "browser_cdp"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Browser
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Control a loopback-only Chrome/WebView2 DevTools Protocol (CDP) target (default port 9222). Opt-in Browser pack; rejects all non-loopback hosts.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Loopback CDP port (default 9222)" },
                    "target_id": { "type": "string", "description": "Optional CDP target id from list_targets" },
                    "action": {
                        "type": "string",
                        "enum": ["list_targets", "navigate", "snapshot_dom", "eval_js", "click", "type_text", "screenshot"],
                        "description": "CDP operation to perform"
                    },
                    "url": { "type": "string", "description": "URL for navigate" },
                    "selector": { "type": "string", "description": "CSS selector for click/type_text" },
                    "text": { "type": "string", "description": "Text for type_text" },
                    "script": { "type": "string", "description": "JavaScript expression for eval_js" }
                },
                "required": ["action"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("cdp");
        let port = args
            .get("port")
            .and_then(Value::as_u64)
            .unwrap_or(self.default_port as u64);
        format!("browser_cdp {action} (:{port})")
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), self.is_mutating()) {
            return PolicyDecision::Deny {
                reason: "Tool 'browser_cdp' is disabled by active security policy".into(),
            };
        }
        if policy.is_planning_read_only() {
            return PolicyDecision::Deny {
                reason: "Tool 'browser_cdp' is disabled while in read-only Plan Mode".into(),
            };
        }
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        if action == "navigate" {
            let raw_url = args.get("url").and_then(Value::as_str).unwrap_or("");
            if let Err(reason) = validate_navigate_url(raw_url) {
                return PolicyDecision::Deny { reason };
            }
        }
        let is_mutating_action = matches!(action, "navigate" | "eval_js" | "click" | "type_text");
        if is_mutating_action {
            match policy.mode() {
                crate::policy::PolicyMode::ReadOnly => PolicyDecision::Deny {
                    reason: format!("Browser CDP action '{action}' is disabled in Read-Only mode"),
                },
                crate::policy::PolicyMode::Block => PolicyDecision::Deny {
                    reason: format!("Browser CDP action '{action}' blocked by policy"),
                },
                crate::policy::PolicyMode::Ask => PolicyDecision::Ask {
                    reason: format!("Browser CDP action '{action}'"),
                    summary: self.summarize_call(args),
                },
                crate::policy::PolicyMode::Allow => PolicyDecision::Allow,
            }
        } else {
            PolicyDecision::Allow
        }
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { self.run_action(&args, &cancel).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{SecurityPolicy, WorkspacePolicy};
    use crate::tools::cache::{FileReadCache, ReadTracker};
    use crate::tools::symbols::SymbolIndex;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    fn dummy_ctx() -> ToolContext {
        let tmp = std::env::temp_dir().join(format!("bw-cdp-test-{}", std::process::id()));
        ToolContext {
            workspace_root: tmp.clone(),
            policy: Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None)),
            read_cache: Arc::new(FileReadCache::default()),
            read_tracker: Arc::new(ReadTracker::default()),
            symbol_index: Arc::new(SymbolIndex::new()),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: None,
        }
    }

    async fn read_ws_client_frame(sock: &mut TcpStream) -> (bool, u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        sock.read_exact(&mut hdr).await.unwrap();
        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        assert!(masked, "RFC 6455 requires client-to-server frames to be masked");
        let len_code = hdr[1] & 0x7F;
        let len = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                sock.read_exact(&mut ext).await.unwrap();
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                sock.read_exact(&mut ext).await.unwrap();
                u64::from_be_bytes(ext) as usize
            }
            _ => unreachable!(),
        };
        let mut mask = [0u8; 4];
        sock.read_exact(&mut mask).await.unwrap();
        let mut payload = vec![0u8; len];
        sock.read_exact(&mut payload).await.unwrap();
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        (fin, opcode, payload)
    }

    fn encode_server_ws_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(payload.len() + 10);
        frame.push(if fin { 0x80 } else { 0x00 } | (opcode & 0x0F));
        let len = payload.len();
        if len < 126 {
            frame.push(len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn rfc6455_sha1_sec_websocket_accept_vector() {
        assert_eq!(
            compute_ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn loopback_guard_rejects_external_hosts_and_allows_loopback() {
        for bad in [
            "ws://example.com:9222/devtools/page/1",
            "ws://0.0.0.0:9222/devtools/page/1",
            "ws://192.168.1.10:9222/devtools/page/1",
            "ws://169.254.169.254:80/latest/meta-data",
            "ws://127.0.0.1.evil.com:9222/x",
            "wss://127.0.0.1:9222/devtools/page/1",
            "ws://user:pass@127.0.0.1:9222/devtools/page/1",
            "ws://127.0.0.1/no-port",
        ] {
            assert!(
                parse_and_validate_loopback_ws_url(bad, None).is_err(),
                "expected reject for {bad}"
            );
        }

        let ok = parse_and_validate_loopback_ws_url(
            "ws://127.0.0.1:9222/devtools/page/ABC",
            None,
        )
        .unwrap();
        assert_eq!(ok.port, 9222);
        assert_eq!(ok.path, "/devtools/page/ABC");
        assert!(ok.addr.ip().is_loopback());

        assert!(parse_and_validate_loopback_ws_url(
            "ws://127.0.0.1:9222/devtools/page/ABC",
            Some(&[9223])
        )
        .is_err());
        assert!(parse_and_validate_loopback_ws_url(
            "ws://127.0.0.1:9222/devtools/page/ABC",
            Some(&[9222])
        )
        .is_ok());
    }

    #[test]
    fn tool_metadata_uses_browser_pack_and_defaults_off() {
        let tool = BrowserCdpTool::new();
        assert_eq!(tool.name(), "browser_cdp");
        assert_eq!(tool.pack(), ToolPack::Browser);
        assert!(tool.is_mutating());
        let policy = SecurityPolicy::new(
            WorkspacePolicy::single_root(std::env::temp_dir()),
            None,
        );
        assert!(!policy.packs().browser);
        assert!(!policy.is_tool_visible(tool.pack(), tool.is_mutating()));
    }

    #[test]
    fn navigate_url_validation_and_policy_gates_work() {
        for bad in [
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "data:text/html,<h1>x</h1>",
            "chrome://settings",
            "edge://flags",
            "vbscript:msgbox(1)",
            "",
        ] {
            assert!(validate_navigate_url(bad).is_err(), "expected reject for {bad}");
        }
        for good in ["http://127.0.0.1:9222", "https://example.com/a", "about:blank", "ABOUT:BLANK"]
        {
            assert!(validate_navigate_url(good).is_ok(), "expected allow for {good}");
        }

        let tool = BrowserCdpTool::new();
        let policy = SecurityPolicy::new(
            WorkspacePolicy::single_root(std::env::temp_dir()),
            None,
        );
        let mut packs = policy.packs();
        packs.browser = true;
        policy.set_packs(packs);
        policy.set_mode(crate::policy::PolicyMode::Ask);

        assert!(matches!(
            tool.check_policy(&json!({ "action": "navigate", "url": "file:///C:/a" }), &policy),
            PolicyDecision::Deny { .. }
        ));
        assert!(matches!(
            tool.check_policy(&json!({ "action": "navigate", "url": "javascript:alert(1)" }), &policy),
            PolicyDecision::Deny { .. }
        ));
        assert!(matches!(
            tool.check_policy(&json!({ "action": "navigate", "url": "http://127.0.0.1:9222" }), &policy),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            tool.check_policy(&json!({ "action": "eval_js", "script": "1+1" }), &policy),
            PolicyDecision::Ask { .. }
        ));
        assert_eq!(
            tool.check_policy(&json!({ "action": "snapshot_dom" }), &policy),
            PolicyDecision::Allow
        );

        policy.set_mode(crate::policy::PolicyMode::Block);
        assert!(matches!(
            tool.check_policy(&json!({ "action": "click", "selector": "#btn" }), &policy),
            PolicyDecision::Deny { .. }
        ));
        policy.set_mode(crate::policy::PolicyMode::Allow);
        policy.set_planning_read_only(true);
        assert!(matches!(
            tool.check_policy(&json!({ "action": "snapshot_dom" }), &policy),
            PolicyDecision::Deny { .. }
        ));
    }

    #[tokio::test]
    async fn mock_loopback_cdp_server_handles_handshake_eval_js_and_screenshot() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let png_bytes = b"\x89PNG\r\n\x1a\nmock";
        let png_b64 = media::encode_base64(png_bytes);
        let png_b64_server = png_b64.clone();

        let server = tokio::spawn(async move {
            // Two tool calls: eval_js and screenshot, each doing GET /json/list + WS upgrade.
            for expected_method in ["Runtime.evaluate", "Page.captureScreenshot"] {
                // 1) GET /json/list
                let (mut http_sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 2048];
                let n = http_sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.starts_with("GET /json/list HTTP/1.1"));
                let body = json!([{
                    "id": "page-1",
                    "type": "page",
                    "title": "Mock Page",
                    "url": "http://127.0.0.1/app",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/page-1")
                }])
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                http_sock.write_all(resp.as_bytes()).await.unwrap();
                drop(http_sock);

                // 2) WebSocket upgrade + CDP RPC
                let (mut ws_sock, _) = listener.accept().await.unwrap();
                let mut hs = vec![0u8; 2048];
                let n = ws_sock.read(&mut hs).await.unwrap();
                let hs_text = String::from_utf8_lossy(&hs[..n]);
                let client_key = hs_text
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                            Some(v.trim().to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap();
                let accept = compute_ws_accept_key(&client_key);
                let upgrade = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                ws_sock.write_all(upgrade.as_bytes()).await.unwrap();

                let (fin, opcode, payload) = read_ws_client_frame(&mut ws_sock).await;
                assert!(fin);
                assert_eq!(opcode, 0x1);
                let rpc: Value = serde_json::from_slice(&payload).unwrap();
                assert_eq!(rpc["method"], expected_method);
                let id = rpc["id"].as_u64().unwrap();

                // Send a Ping before the response to verify ping/pong handling.
                ws_sock
                    .write_all(&encode_server_ws_frame(true, 0x9, b"hi"))
                    .await
                    .unwrap();
                let (_, pong_op, pong_payload) = read_ws_client_frame(&mut ws_sock).await;
                assert_eq!(pong_op, 0xA);
                assert_eq!(pong_payload, b"hi");

                // Send an async event that client must skip.
                let async_evt = json!({ "method": "Page.frameNavigated", "params": {} }).to_string();
                ws_sock
                    .write_all(&encode_server_ws_frame(true, 0x1, async_evt.as_bytes()))
                    .await
                    .unwrap();

                // Send fragmented response payload.
                let reply = if expected_method == "Runtime.evaluate" {
                    json!({
                        "id": id,
                        "result": { "result": { "type": "number", "value": 42 } }
                    })
                    .to_string()
                } else {
                    json!({
                        "id": id,
                        "result": { "data": png_b64_server }
                    })
                    .to_string()
                };
                let mid = reply.len() / 2;
                ws_sock
                    .write_all(&encode_server_ws_frame(false, 0x1, &reply.as_bytes()[..mid]))
                    .await
                    .unwrap();
                ws_sock
                    .write_all(&encode_server_ws_frame(true, 0x0, &reply.as_bytes()[mid..]))
                    .await
                    .unwrap();

                // Consume client close frame.
                let (_, close_op, _) = read_ws_client_frame(&mut ws_sock).await;
                assert_eq!(close_op, 0x8);
            }
        });

        let tool = BrowserCdpTool::with_allowed_ports(vec![port]);
        let ctx = dummy_ctx();

        let eval_out = tool
            .execute(
                json!({ "action": "eval_js", "script": "21 * 2" }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(eval_out.ok, "eval_js failed: {}", eval_out.content);
        assert_eq!(eval_out.content, "42");

        let shot_out = tool
            .execute(
                json!({ "action": "screenshot" }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(shot_out.ok, "screenshot failed: {}", shot_out.content);
        assert_eq!(shot_out.attachments.len(), 1);
        let att = &shot_out.attachments[0];
        assert_eq!(att.kind, MediaKind::Image);
        assert_eq!(att.mime, "image/png");
        assert_eq!(att.name, "cdp-screenshot.png");
        assert_eq!(att.size_bytes, png_bytes.len() as u64);
        assert_eq!(att.source, format!("data:image/png;base64,{png_b64}"));

        server.await.unwrap();
    }
}
