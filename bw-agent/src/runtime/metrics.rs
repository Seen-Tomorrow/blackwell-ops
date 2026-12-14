//! Structured per-run `BenchmarkSummary` collector for apples-to-apples A/B
//! testing (BW Native vs Codex, model sweeps, and automated regression suites).

use crate::events::{AgentEvent, EventEnvelope, EventSink};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkSummary {
    pub session_id: String,
    pub wall_clock_ms: u64,
    pub root_steps: u32,
    pub total_llm_calls: u32,
    pub root_prompt_tokens: u64,
    pub root_cached_tokens: u64,
    pub root_completion_tokens: u64,
    pub avg_cache_hit_pct: f64,
    pub last_decode_tps: Option<f64>,
    pub last_prompt_tps: Option<f64>,
    pub subagent_count: u32,
    pub subagent_completed: u32,
    pub subagent_failed: u32,
    pub subagent_cancelled: u32,
    pub subagent_prompt_tokens: u64,
    pub subagent_cached_tokens: u64,
    pub subagent_completion_tokens: u64,
    pub tool_calls_total: u32,
    pub tool_calls_ok: u32,
    pub tool_calls_failed: u32,
    pub tool_calls_blocked: u32,
    pub tool_first_try_success_pct: f64,
    pub tool_counts_by_name: BTreeMap<String, u32>,
    pub approvals_requested: u32,
    pub approvals_approved: u32,
    pub approvals_denied: u32,
    pub compactions_tier1: u32,
    pub compactions_tier2: u32,
    pub recovered_raw_tool_calls: u32,
    pub files_modified: Vec<String>,
    pub cancelled: bool,
    pub errors: Vec<String>,
    pub audit_chain_verified: Option<bool>,
    pub audit_record_count: Option<usize>,
}

struct CollectorInner {
    started_at: Instant,
    summary: BenchmarkSummary,
    cache_pct_sum: f64,
    cache_pct_samples: u32,
}

pub struct BenchmarkCollector {
    inner: Mutex<CollectorInner>,
}

impl BenchmarkCollector {
    pub fn new(session_id: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(CollectorInner {
                started_at: Instant::now(),
                summary: BenchmarkSummary {
                    session_id: session_id.into(),
                    ..Default::default()
                },
                cache_pct_sum: 0.0,
                cache_pct_samples: 0,
            }),
        })
    }

    /// Wraps an existing `EventSink` so every emitted `EventEnvelope` is
    /// recorded in-memory with zero extra overhead before forwarding downstream.
    pub fn wrap_sink(self: &Arc<Self>, downstream: EventSink) -> EventSink {
        let this = self.clone();
        Arc::new(move |env: EventEnvelope| {
            this.record(&env);
            (downstream)(env);
        })
    }

    pub fn record(&self, env: &EventEnvelope) {
        let mut st = self.inner.lock();
        let is_root = env.agent_id == "root";

        match &env.event {
            AgentEvent::TurnMetrics { metrics, .. } => {
                st.summary.total_llm_calls += 1;
                if metrics.recovered_raw_tool_call {
                    st.summary.recovered_raw_tool_calls += 1;
                }
                if metrics.prompt_tokens > 0 {
                    st.cache_pct_sum += metrics.cache_hit_pct;
                    st.cache_pct_samples += 1;
                }
                if is_root {
                    st.summary.root_steps += 1;
                    st.summary.root_prompt_tokens += metrics.prompt_tokens;
                    st.summary.root_cached_tokens += metrics.cached_tokens;
                    st.summary.root_completion_tokens += metrics.completion_tokens;
                    if metrics.decode_tps.is_some() {
                        st.summary.last_decode_tps = metrics.decode_tps;
                    }
                    if metrics.prompt_tps.is_some() {
                        st.summary.last_prompt_tps = metrics.prompt_tps;
                    }
                }
            }
            AgentEvent::ToolExecutionFinished {
                tool_name,
                ok,
                file_path,
                guard_action,
                ..
            } => {
                st.summary.tool_calls_total += 1;
                *st
                    .summary
                    .tool_counts_by_name
                    .entry(tool_name.clone())
                    .or_insert(0) += 1;
                if guard_action.as_deref() == Some("blocked") {
                    st.summary.tool_calls_blocked += 1;
                } else if *ok {
                    st.summary.tool_calls_ok += 1;
                    if (tool_name == "edit_file" || tool_name == "write_file")
                        && file_path.is_some()
                    {
                        let fp = file_path.clone().unwrap();
                        if !st.summary.files_modified.contains(&fp) {
                            st.summary.files_modified.push(fp);
                        }
                    }
                } else {
                    st.summary.tool_calls_failed += 1;
                }
            }
            AgentEvent::ApprovalRequested { .. } => {
                st.summary.approvals_requested += 1;
            }
            AgentEvent::ApprovalResolved { approved, .. } => {
                if *approved {
                    st.summary.approvals_approved += 1;
                } else {
                    st.summary.approvals_denied += 1;
                }
            }
            AgentEvent::ContextCompacted { tier, .. } => {
                if *tier <= 1 {
                    st.summary.compactions_tier1 += 1;
                } else {
                    st.summary.compactions_tier2 += 1;
                }
            }
            AgentEvent::SubagentSpawned { .. } => {
                st.summary.subagent_count += 1;
            }
            AgentEvent::SubagentCompleted {
                status,
                files_modified,
                prompt_tokens,
                cached_tokens,
                completion_tokens,
                ..
            } => {
                match status.as_str() {
                    "completed" => st.summary.subagent_completed += 1,
                    "cancelled" => st.summary.subagent_cancelled += 1,
                    _ => st.summary.subagent_failed += 1,
                }
                st.summary.subagent_prompt_tokens += *prompt_tokens;
                st.summary.subagent_cached_tokens += *cached_tokens;
                st.summary.subagent_completion_tokens += *completion_tokens;
                for f in files_modified {
                    if !st.summary.files_modified.contains(f) {
                        st.summary.files_modified.push(f.clone());
                    }
                }
            }
            AgentEvent::TurnCancelled { .. } if is_root => {
                st.summary.cancelled = true;
            }
            AgentEvent::Error { message, .. } => {
                st.summary.errors.push(message.clone());
            }
            _ => {}
        }
    }

    pub fn snapshot(&self, audit_check: Option<Result<usize, String>>) -> BenchmarkSummary {
        let st = self.inner.lock();
        let mut out = st.summary.clone();
        out.wall_clock_ms = st.started_at.elapsed().as_millis() as u64;
        if st.cache_pct_samples > 0 {
            out.avg_cache_hit_pct = st.cache_pct_sum / (st.cache_pct_samples as f64);
        }
        let non_blocked = out.tool_calls_total.saturating_sub(out.tool_calls_blocked);
        if non_blocked > 0 {
            out.tool_first_try_success_pct =
                (out.tool_calls_ok as f64) * 100.0 / (non_blocked as f64);
        }
        if let Some(res) = audit_check {
            match res {
                Ok(count) => {
                    out.audit_chain_verified = Some(true);
                    out.audit_record_count = Some(count);
                }
                Err(_) => {
                    out.audit_chain_verified = Some(false);
                }
            }
        }
        out
    }
}
