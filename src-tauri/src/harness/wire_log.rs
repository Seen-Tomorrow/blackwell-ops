//! DEV-only wire communication logger for the embedded Codex harness.
//! Writes `{app_root}/config/logs/harness-wire.jsonl` in debug builds.

#[cfg(debug_assertions)]
mod inner {
    use serde_json::json;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::sync::Mutex;

    static LOG_LOCK: Mutex<()> = Mutex::new(());

    fn log_path() -> std::path::PathBuf {
        crate::config::config_dir()
            .join("logs")
            .join("harness-wire.jsonl")
    }

    pub fn reset() {
        let _g = LOG_LOCK.lock();
        let path = log_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, b"");
    }

    fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
        let mut end = max_bytes.min(s.len());
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }

    pub fn log_line(channel: &str, summary: &str) {
        if summary.contains("agentMessage/delta") || summary.contains("reasoning/delta") {
            return;
        }
        let _g = LOG_LOCK.lock();
        let path = log_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let redacted = if summary.contains("data:image/") {
            "<redacted-image-payload>".to_string()
        } else if summary.len() > 2000 {
            format!("{}…", truncate_utf8(summary, 2000))
        } else {
            summary.to_string()
        };
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let entry = json!({ "tsMs": ts_ms, "channel": channel, "summary": redacted });
            let _ = writeln!(f, "{entry}");
        }
    }
}

#[cfg(not(debug_assertions))]
mod inner {
    pub fn reset() {}
    pub fn log_line(_channel: &str, _summary: &str) {}
}

pub use inner::{log_line, reset};

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::inner::*;

    #[test]
    fn log_line_handles_multibyte_char_at_2000_byte_boundary() {
        // 1998 ASCII bytes + 3-byte '–' (bytes 1998..2001) -> byte 2000 is mid-char.
        let mut s = "a".repeat(1998);
        s.push('–');
        s.push_str("tail");
        log_line("test", &s);
    }
}
