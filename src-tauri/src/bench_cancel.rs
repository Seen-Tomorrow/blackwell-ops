//! Per-port bench session control — STOP aborts in-flight `/completion`.
//!
//! llama-server only observes client disconnect while writing a response.
//! `stream: false` writes nothing until generation finishes, so dropping the
//! socket is invisible. Completions therefore use SSE (`stream: true`).
//!
//! STOP:
//! 1. Latches a watch flag (survives a race with `begin`)
//! 2. `AbortHandle::abort()` on every in-flight request task (drops reqwest,
//!    closing the SSE socket so llama-server cancels the slot on the next token)

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex};

use futures_util::StreamExt;
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// Returned when the user hits STOP (UI treats as cancelled, not a hard failure).
pub const STOPPED_ERR: &str = "Stopped";

/// Streaming token progress callback: `(tokens_predicted_so_far, is_final_stop)`.
pub type TokenProgressCb = Box<dyn FnMut(u64, bool) + Send>;

struct PortStop {
    tx: watch::Sender<bool>,
    /// Kept alive so `send` cannot fail before waiters subscribe.
    _rx: watch::Receiver<bool>,
    aborts: Mutex<Vec<AbortHandle>>,
}

static BENCH_STOP: LazyLock<Mutex<HashMap<u16, Arc<PortStop>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn fresh_stop() -> Arc<PortStop> {
    let (tx, rx) = watch::channel(false);
    Arc::new(PortStop {
        tx,
        _rx: rx,
        aborts: Mutex::new(Vec::new()),
    })
}

fn get_stop(port: u16) -> Option<Arc<PortStop>> {
    BENCH_STOP.lock().ok()?.get(&port).cloned()
}

fn ensure_stop(port: u16) -> Option<Arc<PortStop>> {
    let mut map = BENCH_STOP.lock().ok()?;
    Some(map.entry(port).or_insert_with(fresh_stop).clone())
}

fn register_abort(port: u16, handle: AbortHandle) {
    if let Some(slot) = get_stop(port) {
        if let Ok(mut aborts) = slot.aborts.lock() {
            aborts.push(handle);
        }
    }
}

fn abort_inflight(slot: &PortStop) {
    if let Ok(mut aborts) = slot.aborts.lock() {
        let n = aborts.len();
        for handle in aborts.drain(..) {
            handle.abort();
        }
        if n > 0 {
            log::debug!("[BENCH] aborted {n} in-flight HTTP task(s)");
        }
    }
}

/// Start a bench session on this port. Keeps a STOP that already landed during startup.
pub fn begin(port: u16) {
    let Ok(mut map) = BENCH_STOP.lock() else {
        return;
    };
    if let Some(existing) = map.get(&port) {
        if *existing.tx.borrow() {
            return;
        }
    }
    map.insert(port, fresh_stop());
}

/// User pressed STOP — abort in-flight HTTP and skip remaining runs.
/// Always inserts the flag so a STOP that races `begin` is not a no-op.
pub fn request_stop_after_current(port: u16) -> bool {
    let Some(slot) = ensure_stop(port) else {
        return false;
    };
    slot.tx.send_replace(true);
    abort_inflight(&slot);
    true
}

pub fn stop_after_current_requested(port: u16) -> bool {
    get_stop(port)
        .map(|s| *s.tx.borrow())
        .unwrap_or(false)
}

pub fn end(port: u16) {
    if let Ok(mut map) = BENCH_STOP.lock() {
        if let Some(slot) = map.remove(&port) {
            abort_inflight(&slot);
        }
    }
}

pub fn is_stopped_err(err: &str) -> bool {
    err == STOPPED_ERR || err == "Cancelled"
}

/// Run `fut` on a child task so STOP can `abort()` it from another command.
pub async fn race_stop<T, F>(port: u16, fut: F) -> Result<T, String>
where
    F: Future<Output = Result<T, String>> + Send + 'static,
    T: Send + 'static,
{
    if stop_after_current_requested(port) {
        return Err(STOPPED_ERR.into());
    }
    let handle = tokio::spawn(fut);
    register_abort(port, handle.abort_handle());
    let joined = handle.await;
    if stop_after_current_requested(port) {
        return Err(STOPPED_ERR.into());
    }
    match joined {
        Ok(result) => result,
        Err(e) if e.is_cancelled() => Err(STOPPED_ERR.into()),
        Err(e) => Err(format!("Bench task failed: {e}")),
    }
}

fn extract_server_error_message(body: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(body).ok()?;
    if let Some(msg) = parsed.get("message").and_then(|v| v.as_str()) {
        return Some(msg.to_string());
    }
    parsed
        .pointer("/error/message")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn truncate_detail(msg: &str, max_len: usize) -> String {
    if msg.chars().count() <= max_len {
        return msg.to_string();
    }
    let end = msg
        .char_indices()
        .nth(max_len.saturating_sub(1))
        .map(|(i, _)| i)
        .unwrap_or(msg.len());
    format!("{}…", &msg[..end])
}

/// Turn llama-server HTTP failures into bench-friendly copy (engine-owned failures).
fn friendly_bench_http_error(status: reqwest::StatusCode, server_message: Option<&str>) -> String {
    let code = status.as_u16();
    let msg = server_message.unwrap_or("");
    let lower = msg.to_ascii_lowercase();

    if code == 400 {
        if lower.contains("context") || lower.contains("exceed") {
            return "Prompt exceeded context size".to_string();
        }
        if !msg.is_empty() {
            return format!("Bad request: {}", truncate_detail(msg, 140));
        }
        return "Bad request".to_string();
    }

    if lower.contains("does not match the expected")
        || lower.contains("content-only")
        || lower.contains("chat_peg_parse")
        || lower.contains("unparsed")
    {
        return "Model output didn't match the engine chat parser. Reasoning or chat-heavy models can fail Code bench — try Prose mode or a base instruct model.".to_string();
    }

    if !msg.is_empty() {
        return format!(
            "Engine error (HTTP {}): {}",
            code,
            truncate_detail(msg, 140)
        );
    }

    format!("Engine returned HTTP {code} — see engine log for details")
}

fn is_completion_result(v: &serde_json::Value) -> bool {
    v.get("timings").is_some()
        || v.get("tokens_evaluated").is_some()
        || v.get("tokens_predicted").is_some()
        || v.get("stop").and_then(|s| s.as_bool()) == Some(true)
}

fn take_sse_objects(
    buf: &mut String,
    last: &mut Option<serde_json::Value>,
    seen_decoded: &mut u64,
    mut progress: Option<&mut TokenProgressCb>,
) {
    while let Some(pos) = buf.find('\n') {
        let mut line = buf[..pos].to_string();
        *buf = buf[pos + 1..].to_string();
        if line.ends_with('\r') {
            line.pop();
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let data = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(data) {
            if let Some(cb) = progress.as_deref_mut() {
                let is_stop = v.get("stop").and_then(|s| s.as_bool()) == Some(true);
                if let Some(d) = v.get("tokens_predicted").and_then(|n| n.as_u64()).filter(|&d| d > 0) {
                    *seen_decoded = (*seen_decoded).max(d);
                    cb(*seen_decoded, is_stop);
                } else if is_stop {
                    cb(*seen_decoded, true);
                } else if v.get("prompt_progress").is_none()
                    && v
                        .get("content")
                        .and_then(|c| c.as_str())
                        .is_some_and(|s| !s.is_empty())
                {
                    *seen_decoded += 1;
                    cb(*seen_decoded, false);
                }
            }
            if is_completion_result(&v) {
                *last = Some(v);
            }
        }
    }
}

async fn collect_sse_json(
    resp: reqwest::Response,
    mut progress: Option<TokenProgressCb>,
) -> Result<serde_json::Value, String> {
    let mut buf = String::new();
    let mut last = None;
    let mut seen_decoded = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Request failed: {e}"))?;
        buf.push_str(&String::from_utf8_lossy(&chunk));
        take_sse_objects(&mut buf, &mut last, &mut seen_decoded, progress.as_mut());
    }
    take_sse_objects(&mut buf, &mut last, &mut seen_decoded, progress.as_mut());
    if !buf.trim().is_empty() {
        let data = buf.trim().strip_prefix("data:").map(str::trim).unwrap_or(buf.trim());
        if data != "[DONE]" {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(data) {
                last = Some(v);
            }
        }
    }
    last.ok_or_else(|| "Empty completion stream".into())
}

async fn send_completion(
    client: reqwest::Client,
    url: String,
    body: serde_json::Value,
    progress: Option<TokenProgressCb>,
) -> Result<serde_json::Value, String> {
    let stream = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Connection", "close")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let server_msg = extract_server_error_message(&text);
        return Err(friendly_bench_http_error(status, server_msg.as_deref()));
    }
    if stream {
        collect_sse_json(resp, progress).await
    } else {
        resp.json().await.map_err(|e| e.to_string())
    }
}

/// POST JSON to llama-server. Honours STOP by aborting the HTTP request mid-flight.
pub async fn post_json(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    port: u16,
) -> Result<serde_json::Value, String> {
    let client = client.clone();
    let url = url.to_string();
    let body = body.clone();
    race_stop(port, async move { send_completion(client, url, body, None).await }).await
}

/// POST JSON to llama-server with a streaming token progress callback.
pub async fn post_json_with_progress(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    port: u16,
    on_progress: TokenProgressCb,
) -> Result<serde_json::Value, String> {
    let client = client.clone();
    let url = url.to_string();
    let body = body.clone();
    race_stop(port, async move {
        send_completion(client, url, body, Some(on_progress)).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parses_llama_server_error_json() {
        let body = r#"{"code":500,"message":"The model produced output that does not match the expected Content-only format","type":"server_error"}"#;
        let msg = extract_server_error_message(body).unwrap();
        assert!(msg.contains("Content-only"));
    }

    #[test]
    fn chat_parser_mismatch_gets_friendly_copy() {
        let err = friendly_bench_http_error(
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            Some("The model produced output that does not match the expected Content-only format"),
        );
        assert!(err.contains("chat parser"));
        assert!(err.contains("Prose mode"));
    }

    #[test]
    fn bare_500_without_body_is_actionable() {
        let err = friendly_bench_http_error(reqwest::StatusCode::INTERNAL_SERVER_ERROR, None);
        assert!(err.contains("HTTP 500"));
        assert!(err.contains("engine log"));
    }

    #[test]
    fn stop_without_begin_is_not_noop() {
        let port = 59_901;
        end(port);
        assert!(!stop_after_current_requested(port));
        assert!(request_stop_after_current(port));
        assert!(stop_after_current_requested(port));
        begin(port);
        assert!(
            stop_after_current_requested(port),
            "begin must not clear a STOP that already landed"
        );
        end(port);
    }

    #[tokio::test]
    async fn race_stop_returns_immediately_when_already_flagged() {
        let port = 59_902;
        end(port);
        begin(port);
        assert!(request_stop_after_current(port));
        let start = std::time::Instant::now();
        let result = race_stop(port, async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok::<(), String>(())
        })
        .await;
        assert!(is_stopped_err(&result.unwrap_err()));
        assert!(start.elapsed() < Duration::from_millis(500));
        end(port);
    }

    #[tokio::test]
    async fn race_stop_wakes_when_stop_arrives_mid_wait() {
        let port = 59_903;
        end(port);
        begin(port);
        let stopper = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(request_stop_after_current(port));
        });
        let start = std::time::Instant::now();
        let result = race_stop(port, async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok::<(), String>(())
        })
        .await;
        let _ = stopper.await;
        assert!(is_stopped_err(&result.unwrap_err()));
        assert!(start.elapsed() < Duration::from_millis(500));
        end(port);
    }

    #[test]
    fn sse_keeps_last_completion_object() {
        let mut buf = String::from(
            "data: {\"content\":\"a\",\"stop\":false}\n\
             data: {\"tokens_predicted\":64,\"tokens_evaluated\":12,\"timings\":{\"prompt_ms\":10.0,\"predicted_ms\":20.0},\"stop\":true}\n\
             data: [DONE]\n",
        );
        let mut last = None;
        let mut seen = 0u64;
        take_sse_objects(&mut buf, &mut last, &mut seen, None);
        let v = last.expect("final SSE object");
        assert_eq!(v["tokens_predicted"], 64);
        assert_eq!(v["timings"]["predicted_ms"], 20.0);
    }

    #[test]
    fn sse_skips_prompt_progress_events() {
        let mut buf = String::from(
            "data: {\"prompt_progress\":{\"total\":8000,\"processed\":512}}\n\
             data: {\"tokens_evaluated\":8000,\"timings\":{\"prompt_ms\":40.0},\"stop\":true}\n",
        );
        let mut last = None;
        let mut seen = 0u64;
        take_sse_objects(&mut buf, &mut last, &mut seen, None);
        let v = last.expect("completion after progress");
        assert_eq!(v["tokens_evaluated"], 8000);
        assert!(v.get("prompt_progress").is_none());
    }

    #[test]
    fn sse_progress_reports_monotonic_tokens_and_stop() {
        let mut buf = String::from(
            "data: {\"prompt_progress\":{\"total\":625,\"processed\":625}}\n\
             data: {\"tokens_predicted\":1,\"content\":\"a\",\"stop\":false}\n\
             data: {\"tokens_predicted\":2,\"content\":\"b\",\"stop\":false}\n\
             data: {\"tokens_predicted\":2,\"timings\":{\"predicted_ms\":20.0},\"stop\":true}\n",
        );
        let mut last = None;
        let mut seen = 0u64;
        let events: Arc<Mutex<Vec<(u64, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let mut cb: TokenProgressCb = Box::new(move |d, stop| {
            events_cb.lock().unwrap().push((d, stop));
        });
        take_sse_objects(&mut buf, &mut last, &mut seen, Some(&mut cb));
        assert_eq!(*events.lock().unwrap(), vec![(1, false), (2, false), (2, true)]);
    }
}

/// RAII guard — drops `bench_cancel::end(port)` when the bench scope exits.
pub struct BenchPortGuard(pub u16);

impl Drop for BenchPortGuard {
    fn drop(&mut self) {
        end(self.0);
    }
}

/// Bench HTTP client. No idle pool — dropped requests must close TCP.
pub fn bench_http_client(_max_parallel: usize) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .tcp_nodelay(true)
        .build()
        .map_err(|e| format!("HTTP client: {}", e))
}

#[tauri::command]
pub async fn cmd_cancel_bench(port: u16) -> Result<bool, String> {
    let flagged = request_stop_after_current(port);
    log::info!("[BENCH] STOP port={port} flag={flagged}");
    Ok(flagged)
}

/// Instantly erase KV cache + prompt state across all idle slots on `port` in a single
/// `POST /slots/all?action=erase` call (<1 ms even at 128 slots). Requires an engine built
/// with the `unlock-slot-erase` core patch (or `llama.cpp-blackwell` >= fe8cad420).
#[tauri::command]
pub async fn cmd_clear_bench_kv(port: u16) -> Result<usize, String> {
    let client = bench_http_client(1)?;
    let url = format!("http://127.0.0.1:{port}/slots/all?action=erase");
    let started = std::time::Instant::now();
    let resp = client
        .post(&url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("KV clear request failed: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message").and_then(|m| m.as_str()).or_else(|| e.as_str()))
                    .map(|s| s.to_string())
            })
            .unwrap_or(text);
        if status.as_u16() == 501 || detail.contains("--slot-save-path") || detail.contains("Invalid slot ID") {
            return Err(
                "Instant KV clear needs an updated engine build (rebuild in Foundry to enable)."
                    .to_string(),
            );
        }
        return Err(format!("KV clear failed (HTTP {}): {detail}", status.as_u16()));
    }

    let n_erased = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("n_erased").and_then(|n| n.as_u64()))
        .unwrap_or(0) as usize;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let line = format!("[BENCH_KV] cleared all idle slots on port={port} (n_erased={n_erased}) in {ms:.1} ms");
    log::info!("{line}");
    crate::session_log::append_session_line(&line);
    Ok(n_erased)
}