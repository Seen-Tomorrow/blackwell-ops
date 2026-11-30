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
            format!("{}…", &summary[..2000])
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
