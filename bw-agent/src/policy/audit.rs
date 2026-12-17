//! Tamper-evident, append-only SHA-256 hash-chained audit trail (`audit.jsonl`).
//!
//! Each entry hashes `(prev_hash || canonical payload)` so B2B customers can
//! verify no lines were deleted or altered post-execution.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRecord {
    pub seq: u64,
    pub ts_ms: i64,
    pub session_id: String,
    pub agent_id: String,
    pub kind: String,
    pub tool: Option<String>,
    pub args_summary: Option<String>,
    pub policy_verdict: String,
    pub ok: Option<bool>,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub file_sha256_before: Option<String>,
    pub file_sha256_after: Option<String>,
    pub prev_hash: String,
    pub entry_hash: String,
}

#[derive(Debug, Clone, Default)]
pub struct AuditInput {
    pub session_id: String,
    pub agent_id: String,
    pub kind: String,
    pub tool: Option<String>,
    pub args_summary: Option<String>,
    pub policy_verdict: String,
    pub ok: Option<bool>,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub file_sha256_before: Option<String>,
    pub file_sha256_after: Option<String>,
}

struct AuditState {
    seq: u64,
    last_hash: String,
}

pub struct AuditLog {
    path: PathBuf,
    state: Mutex<AuditState>,
}

impl AuditLog {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create audit dir {}: {e}", parent.display()))?;
        }

        let mut seq = 0u64;
        let mut last_hash = GENESIS_HASH.to_string();

        if path.is_file() {
            let file = std::fs::File::open(&path)
                .map_err(|e| format!("Failed to open audit log {}: {e}", path.display()))?;
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(rec) = serde_json::from_str::<AuditRecord>(trimmed) {
                    seq = rec.seq;
                    last_hash = rec.entry_hash;
                }
            }
        }

        Ok(Self {
            path,
            state: Mutex::new(AuditState { seq, last_hash }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, input: AuditInput) -> Result<AuditRecord, String> {
        let mut st = self.state.lock();
        let next_seq = st.seq + 1;
        let ts_ms = chrono::Utc::now().timestamp_millis();
        let prev_hash = st.last_hash.clone();

        let mut rec = AuditRecord {
            seq: next_seq,
            ts_ms,
            session_id: input.session_id,
            agent_id: input.agent_id,
            kind: input.kind,
            tool: input.tool,
            args_summary: input.args_summary,
            policy_verdict: input.policy_verdict,
            ok: input.ok,
            duration_ms: input.duration_ms,
            exit_code: input.exit_code,
            file_sha256_before: input.file_sha256_before,
            file_sha256_after: input.file_sha256_after,
            prev_hash,
            entry_hash: String::new(),
        };
        rec.entry_hash = compute_record_hash(&rec);

        let line = serde_json::to_string(&rec)
            .map_err(|e| format!("Audit JSON serialization failed: {e}"))?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("Failed to open audit log for append: {e}"))?;
        writeln!(file, "{line}").map_err(|e| format!("Failed to write audit record: {e}"))?;

        st.seq = next_seq;
        st.last_hash = rec.entry_hash.clone();
        Ok(rec)
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

fn compute_record_hash(rec: &AuditRecord) -> String {
    let mut h = Sha256::new();
    h.update(rec.prev_hash.as_bytes());
    h.update(b"|");
    h.update(rec.seq.to_string().as_bytes());
    h.update(b"|");
    h.update(rec.ts_ms.to_string().as_bytes());
    h.update(b"|");
    h.update(rec.session_id.as_bytes());
    h.update(b"|");
    h.update(rec.agent_id.as_bytes());
    h.update(b"|");
    h.update(rec.kind.as_bytes());
    h.update(b"|");
    h.update(rec.tool.as_deref().unwrap_or("").as_bytes());
    h.update(b"|");
    h.update(rec.args_summary.as_deref().unwrap_or("").as_bytes());
    h.update(b"|");
    h.update(rec.policy_verdict.as_bytes());
    h.update(b"|");
    h.update(rec.file_sha256_before.as_deref().unwrap_or("").as_bytes());
    h.update(b"|");
    h.update(rec.file_sha256_after.as_deref().unwrap_or("").as_bytes());
    hex::encode(h.finalize())
}

/// Verifies every record's `prev_hash` linkage and `entry_hash` digest.
pub fn verify_audit_chain(path: &Path) -> Result<usize, String> {
    if !path.is_file() {
        return Ok(0);
    }
    let file = std::fs::File::open(path)
        .map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
    let mut expected_prev = GENESIS_HASH.to_string();
    let mut count = 0usize;
    for (idx, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("Read error on line {}: {e}", idx + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: AuditRecord = serde_json::from_str(trimmed)
            .map_err(|e| format!("Invalid JSON on line {}: {e}", idx + 1))?;
        if rec.prev_hash != expected_prev {
            return Err(format!(
                "Hash chain broken at seq {} (line {})",
                rec.seq,
                idx + 1
            ));
        }
        let expected_hash = compute_record_hash(&rec);
        if rec.entry_hash != expected_hash {
            return Err(format!(
                "Entry digest mismatch at seq {} (line {})",
                rec.seq,
                idx + 1
            ));
        }
        expected_prev = rec.entry_hash;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_chain_validates_and_detects_tampering() {
        let path = std::env::temp_dir().join(format!(
            "bw-agent-audit-test-{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let log = AuditLog::open(&path).unwrap();
        log.append(AuditInput {
            session_id: "s1".into(),
            agent_id: "root".into(),
            kind: "tool_exec".into(),
            tool: Some("edit_file".into()),
            args_summary: Some("src/main.rs".into()),
            policy_verdict: "allow".into(),
            ok: Some(true),
            duration_ms: Some(4),
            file_sha256_before: Some(sha256_hex(b"old")),
            file_sha256_after: Some(sha256_hex(b"new")),
            ..Default::default()
        })
        .unwrap();
        log.append(AuditInput {
            session_id: "s1".into(),
            agent_id: "root".into(),
            kind: "tool_exec".into(),
            tool: Some("exec_batch".into()),
            args_summary: Some("cargo test".into()),
            policy_verdict: "prompted_approved".into(),
            ok: Some(true),
            duration_ms: Some(1200),
            exit_code: Some(0),
            ..Default::default()
        })
        .unwrap();

        assert_eq!(verify_audit_chain(&path).unwrap(), 2);

        // Tamper with a single character in the file and verify failure.
        let tampered = std::fs::read_to_string(&path)
            .unwrap()
            .replace("prompted_approved", "allow");
        std::fs::write(&path, tampered).unwrap();
        assert!(verify_audit_chain(&path).is_err());

        let _ = std::fs::remove_file(&path);
    }
}
