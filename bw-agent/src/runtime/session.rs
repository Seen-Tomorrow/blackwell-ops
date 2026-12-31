//! Append-only JSONL session persistence (`sessions/<id>.jsonl`).
//!
//! Zero SQLite, zero migration shims: each session is a human-inspectable JSONL
//! stream of typed records (header, messages, turn metrics, compaction checkpoints).

use crate::events::TurnMetricsPayload;
use crate::llm::ChatMessage;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMeta {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub seat_id: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub message_count: usize,
    pub last_prompt_tokens: u64,
    pub last_cached_tokens: u64,
    pub slot_ctx: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "recordType", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SessionRecord {
    Header {
        id: String,
        title: String,
        cwd: String,
        seat_id: String,
        created_at_ms: i64,
    },
    Message {
        ts_ms: i64,
        message: ChatMessage,
    },
    TurnMetrics {
        ts_ms: i64,
        turn_id: String,
        metrics: TurnMetricsPayload,
    },
    TitleUpdate {
        ts_ms: i64,
        title: String,
    },
    CompactionCheckpoint {
        ts_ms: i64,
        tier: u8,
        before_tokens: u64,
        after_tokens: u64,
        pruned_entries: usize,
        messages_snapshot: Vec<ChatMessage>,
    },
}

#[derive(Debug, Clone)]
pub struct SessionState {
    pub meta: SessionMeta,
    pub messages: Vec<ChatMessage>,
    pub last_metrics: Option<TurnMetricsPayload>,
}

#[derive(Clone)]
pub struct SessionStore {
    root_dir: PathBuf,
}

impl SessionStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Result<Self, String> {
        let root_dir = root_dir.into();
        std::fs::create_dir_all(&root_dir).map_err(|e| {
            format!(
                "Failed to create session store dir {}: {e}",
                root_dir.display()
            )
        })?;
        Ok(Self { root_dir })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn session_path(&self, id: &str) -> PathBuf {
        let safe: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        self.root_dir.join(format!("{safe}.jsonl"))
    }

    pub fn create(
        &self,
        id: String,
        title: String,
        cwd: String,
        seat_id: String,
        system_prompt: String,
        slot_ctx: u64,
    ) -> Result<SessionState, String> {
        let now = chrono::Utc::now().timestamp_millis();
        let header = SessionRecord::Header {
            id: id.clone(),
            title: title.clone(),
            cwd: cwd.clone(),
            seat_id: seat_id.clone(),
            created_at_ms: now,
        };
        let sys_msg = ChatMessage::System {
            content: system_prompt,
        };
        self.append_record(&id, &header)?;
        self.append_record(
            &id,
            &SessionRecord::Message {
                ts_ms: now,
                message: sys_msg.clone(),
            },
        )?;
        Ok(SessionState {
            meta: SessionMeta {
                id,
                title,
                cwd,
                seat_id,
                created_at_ms: now,
                updated_at_ms: now,
                message_count: 1,
                last_prompt_tokens: 0,
                last_cached_tokens: 0,
                slot_ctx,
            },
            messages: vec![sys_msg],
            last_metrics: None,
        })
    }

    pub fn append_record(&self, session_id: &str, record: &SessionRecord) -> Result<(), String> {
        let path = self.session_path(session_id);
        let line = serde_json::to_string(record)
            .map_err(|e| format!("Failed to serialize session record: {e}"))?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("Failed to open session file {}: {e}", path.display()))?;
        writeln!(file, "{line}")
            .map_err(|e| format!("Failed to write session record {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn load(&self, session_id: &str) -> Result<SessionState, String> {
        let path = self.session_path(session_id);
        if !path.is_file() {
            return Err(format!("Session not found: {session_id}"));
        }
        let file = std::fs::File::open(&path)
            .map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
        let mut meta: Option<SessionMeta> = None;
        let mut messages: Vec<ChatMessage> = Vec::new();
        let mut last_metrics: Option<TurnMetricsPayload> = None;

        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(rec) = serde_json::from_str::<SessionRecord>(trimmed) else {
                continue;
            };
            match rec {
                SessionRecord::Header {
                    id,
                    title,
                    cwd,
                    seat_id,
                    created_at_ms,
                } => {
                    meta = Some(SessionMeta {
                        id,
                        title,
                        cwd,
                        seat_id,
                        created_at_ms,
                        updated_at_ms: created_at_ms,
                        message_count: 0,
                        last_prompt_tokens: 0,
                        last_cached_tokens: 0,
                        slot_ctx: 0,
                    });
                }
                SessionRecord::Message { ts_ms, message } => {
                    messages.push(message);
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.message_count = messages.len();
                    }
                }
                SessionRecord::TurnMetrics { ts_ms, metrics, .. } => {
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.last_prompt_tokens = metrics.prompt_tokens;
                        m.last_cached_tokens = metrics.cached_tokens;
                        m.slot_ctx = metrics.slot_ctx;
                    }
                    last_metrics = Some(metrics);
                }
                SessionRecord::TitleUpdate { ts_ms, title } => {
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.title = title;
                    }
                }
                SessionRecord::CompactionCheckpoint {
                    ts_ms,
                    messages_snapshot,
                    ..
                } => {
                    messages = messages_snapshot;
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.message_count = messages.len();
                    }
                }
            }
        }

        let meta = meta.ok_or_else(|| format!("Session file missing header: {session_id}"))?;
        Ok(SessionState {
            meta,
            messages,
            last_metrics,
        })
    }

    /// Lightweight metadata-only scan of one session JSONL file — skips deserializing
    /// full message payloads, tool outputs, media attachments, and compaction snapshots.
    fn load_meta(&self, session_id: &str) -> Result<SessionMeta, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct MetaTurnMetrics {
            prompt_tokens: u64,
            cached_tokens: u64,
            slot_ctx: u64,
        }

        #[derive(Deserialize)]
        #[serde(tag = "recordType", rename_all = "camelCase", rename_all_fields = "camelCase")]
        enum MetaOnlyRecord {
            Header {
                id: String,
                title: String,
                cwd: String,
                seat_id: String,
                created_at_ms: i64,
            },
            Message {
                ts_ms: i64,
                #[allow(dead_code)]
                message: serde::de::IgnoredAny,
            },
            TurnMetrics {
                ts_ms: i64,
                metrics: MetaTurnMetrics,
            },
            TitleUpdate {
                ts_ms: i64,
                title: String,
            },
            CompactionCheckpoint {
                ts_ms: i64,
                messages_snapshot: Vec<serde::de::IgnoredAny>,
            },
        }

        let path = self.session_path(session_id);
        let file = std::fs::File::open(&path)
            .map_err(|e| format!("Failed to open session {session_id}: {e}"))?;
        let reader = BufReader::new(file);

        let mut meta: Option<SessionMeta> = None;
        for line in reader.lines() {
            let line = line.map_err(|e| format!("Read error in {session_id}: {e}"))?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(rec) = serde_json::from_str::<MetaOnlyRecord>(trimmed) else {
                continue;
            };
            match rec {
                MetaOnlyRecord::Header {
                    id,
                    title,
                    cwd,
                    seat_id,
                    created_at_ms,
                } => {
                    meta = Some(SessionMeta {
                        id,
                        title,
                        cwd,
                        seat_id,
                        created_at_ms,
                        updated_at_ms: created_at_ms,
                        message_count: 0,
                        last_prompt_tokens: 0,
                        last_cached_tokens: 0,
                        slot_ctx: 0,
                    });
                }
                MetaOnlyRecord::Message { ts_ms, .. } => {
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.message_count += 1;
                    }
                }
                MetaOnlyRecord::TurnMetrics { ts_ms, metrics } => {
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.last_prompt_tokens = metrics.prompt_tokens;
                        m.last_cached_tokens = metrics.cached_tokens;
                        if metrics.slot_ctx > 0 {
                            m.slot_ctx = metrics.slot_ctx;
                        }
                    }
                }
                MetaOnlyRecord::TitleUpdate { ts_ms, title } => {
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.title = title;
                    }
                }
                MetaOnlyRecord::CompactionCheckpoint {
                    ts_ms,
                    messages_snapshot,
                } => {
                    if let Some(ref mut m) = meta {
                        m.updated_at_ms = ts_ms;
                        m.message_count = messages_snapshot.len();
                    }
                }
            }
        }

        meta.ok_or_else(|| format!("Session file missing header: {session_id}"))
    }

    pub fn list(&self) -> Vec<SessionMeta> {
        let Ok(rd) = std::fs::read_dir(&self.root_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            // Subagent transcripts live alongside parent sessions as `<parent>__<agent_id>.jsonl`.
            if stem.contains("__") {
                continue;
            }
            if let Ok(meta) = self.load_meta(stem) {
                out.push(meta);
            }
        }
        out.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        out
    }

    pub fn delete(&self, session_id: &str) -> Result<(), String> {
        let path = self.session_path(session_id);
        if path.is_file() {
            std::fs::remove_file(&path)
                .map_err(|e| format!("Failed to delete session {session_id}: {e}"))?;
        }
        // Clean up any child subagent transcripts `<session_id>__<agent_id>.jsonl`.
        let safe: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let prefix = format!("{safe}__");
        if let Ok(rd) = std::fs::read_dir(&self.root_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    if stem.starts_with(&prefix) {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn fork(&self, source_id: &str, new_id: String) -> Result<SessionState, String> {
        let source = self.load(source_id)?;
        let now = chrono::Utc::now().timestamp_millis();
        let base_title = source.meta.title.trim_end_matches(" (fork)");
        let title = format!("{base_title} (fork)");
        self.append_record(
            &new_id,
            &SessionRecord::Header {
                id: new_id.clone(),
                title: title.clone(),
                cwd: source.meta.cwd.clone(),
                seat_id: source.meta.seat_id.clone(),
                created_at_ms: now,
            },
        )?;
        for msg in &source.messages {
            self.append_record(
                &new_id,
                &SessionRecord::Message {
                    ts_ms: now,
                    message: msg.clone(),
                },
            )?;
        }
        if let Some(ref metrics) = source.last_metrics {
            self.append_record(
                &new_id,
                &SessionRecord::TurnMetrics {
                    ts_ms: now,
                    turn_id: "fork".to_string(),
                    metrics: metrics.clone(),
                },
            )?;
        }
        Ok(SessionState {
            meta: SessionMeta {
                id: new_id,
                title,
                cwd: source.meta.cwd,
                seat_id: source.meta.seat_id,
                created_at_ms: now,
                updated_at_ms: now,
                message_count: source.messages.len(),
                last_prompt_tokens: source.meta.last_prompt_tokens,
                last_cached_tokens: source.meta.last_cached_tokens,
                slot_ctx: source.meta.slot_ctx,
            },
            messages: source.messages,
            last_metrics: source.last_metrics,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_copies_messages_and_metrics_independently() {
        let dir = std::env::temp_dir().join(format!(
            "bw-session-fork-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let store = SessionStore::new(&dir).unwrap();
        let parent = store
            .create(
                "nat-parent".into(),
                "Original".into(),
                "C:\\repo".into(),
                "seat:0".into(),
                "sys".into(),
                65_536,
            )
            .unwrap();
        store
            .append_record(
                &parent.meta.id,
                &SessionRecord::Message {
                    ts_ms: 10,
                    message: ChatMessage::User {
                        content: "hello".into(),
                        attachments: Vec::new(),
                    },
                },
            )
            .unwrap();
        store
            .append_record(
                &parent.meta.id,
                &SessionRecord::TurnMetrics {
                    ts_ms: 11,
                    turn_id: "t1".into(),
                    metrics: TurnMetricsPayload {
                        turn_index: 1,
                        prompt_tokens: 1200,
                        cached_tokens: 900,
                        completion_tokens: 45,
                        reasoning_tokens: 10,
                        cache_hit_pct: 75.0,
                        prompt_tps: Some(2000.0),
                        decode_tps: Some(140.0),
                        slot_id: Some(0),
                        slot_ctx: 65_536,
                        recovered_raw_tool_call: false,
                        elapsed_ms: 300,
                    },
                },
            )
            .unwrap();

        let forked = store.fork("nat-parent", "nat-fork".into()).unwrap();
        assert_eq!(forked.meta.id, "nat-fork");
        assert_eq!(forked.meta.title, "Original (fork)");
        assert_eq!(forked.meta.cwd, "C:\\repo");
        assert_eq!(forked.meta.seat_id, "seat:0");
        assert_eq!(forked.messages.len(), 2);
        assert_eq!(forked.last_metrics.as_ref().unwrap().prompt_tokens, 1200);

        store
            .append_record(
                "nat-fork",
                &SessionRecord::Message {
                    ts_ms: 20,
                    message: ChatMessage::User {
                        content: "fork-only".into(),
                        attachments: Vec::new(),
                    },
                },
            )
            .unwrap();

        let parent_after = store.load("nat-parent").unwrap();
        let fork_after = store.load("nat-fork").unwrap();
        assert_eq!(parent_after.messages.len(), 2);
        assert_eq!(fork_after.messages.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
