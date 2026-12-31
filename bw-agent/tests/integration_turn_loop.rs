//! End-to-end integration tests for `bw-agent` against a real local TCP mock
//! `llama-server` speaking `/props`, `/slots`, `/slots/{id}/release`, and SSE
//! `/v1/chat/completions`.

use bw_agent::events::{AgentEvent, EventEnvelope};
use bw_agent::llm::llama::LlamaServerClient;
use bw_agent::llm::ModelClient;
use bw_agent::policy::audit::{verify_audit_chain, AuditLog};
use bw_agent::policy::{AutoDenyGate, PolicyMode, SecurityPolicy, WorkspacePolicy};
use bw_agent::runtime::prompt::{build_system_prompt, PromptContext};
use bw_agent::runtime::{AgentRuntime, RunTurnConfig, SessionStore};
use bw_agent::tools::cache::{FileReadCache, ReadTracker};
use bw_agent::tools::ToolRegistry;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

async fn spawn_mock_llama_server(
    responses: Vec<String>,
    stall_step: Option<usize>,
) -> (u16, Arc<AtomicBool>, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let step_counter = Arc::new(AtomicUsize::new(0));
    let slot_released = Arc::new(AtomicBool::new(false));
    let seen_bodies = Arc::new(Mutex::new(Vec::new()));

    let sr = slot_released.clone();
    let sb = seen_bodies.clone();
    let responses = Arc::new(responses);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let step_counter = step_counter.clone();
            let sr = sr.clone();
            let sb = sb.clone();
            let responses = responses.clone();

            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");

                if first_line.starts_with("GET /props ") {
                    let body = r#"{"default_generation_settings":{"n_ctx":65536},"chat_template_caps":{"supports_reasoning_effort":true,"reasoning_effort_levels":["low","medium","high"]}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                if first_line.starts_with("GET /slots ") {
                    let body = r#"[{"id":0,"n_ctx":65536,"is_processing":false},{"id":1,"n_ctx":65536,"is_processing":false}]"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                if first_line.starts_with("POST /slots/") && first_line.contains("/release") {
                    sr.store(true, Ordering::SeqCst);
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                        .await;
                    return;
                }

                if first_line.starts_with("POST /v1/chat/completions ") {
                    if let Some((_, body_part)) = req.split_once("\r\n\r\n") {
                        sb.lock().push(body_part.to_string());
                    }
                    let idx = step_counter.fetch_add(1, Ordering::SeqCst);
                    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(header.as_bytes()).await;

                    if stall_step == Some(idx) {
                        let chunk = "data: {\"choices\":[{\"delta\":{\"content\":\"thinking...\"},\"finish_reason\":null}]}\n\n";
                        let _ = socket.write_all(chunk.as_bytes()).await;
                        let _ = socket.flush().await;
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        return;
                    }

                    if let Some(sse) = responses.get(idx) {
                        let _ = socket.write_all(sse.as_bytes()).await;
                        let _ = socket.flush().await;
                    }
                }
            });
        }
    });

    (port, slot_released, seen_bodies)
}

#[tokio::test]
async fn end_to_end_turn_loop_reads_edits_audits_and_reports_kv_metrics() {
    let dir = std::env::temp_dir().join(format!("bw-agent-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ws = dir.join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let target = ws.join("hello.rs");
    std::fs::write(&target, "pub fn greeting() -> &'static str {\n    \"old\"\n}\n").unwrap();

    // Step 0: model calls fs_batch to read hello.rs
    let sse_step0 = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Check file first.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"fs_batch\",\"arguments\":\"{\\\"ops\\\":[{\\\"op\\\":\\\"read\\\",\\\"path\\\":\\\"hello.rs\\\"}]}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":30,\"prompt_tokens_details\":{\"cached_tokens\":800}},\"timings\":{\"cache_n\":800,\"prompt_n\":200,\"prompt_per_second\":2500.0,\"predicted_n\":30,\"predicted_per_second\":120.0}}\n\n",
        "data: [DONE]\n\n"
    );

    // Step 1: model calls edit_file to update "old" -> "native"
    let sse_step1 = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_2\",\"function\":{\"name\":\"edit_file\",\"arguments\":\"{\\\"path\\\":\\\"hello.rs\\\",\\\"edits\\\":[{\\\"old_text\\\":\\\"\\\\\\\"old\\\\\\\"\\\",\\\"new_text\\\":\\\"\\\\\\\"native\\\\\\\"\\\"}]}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":1200,\"completion_tokens\":40,\"prompt_tokens_details\":{\"cached_tokens\":1050}},\"timings\":{\"cache_n\":1050,\"prompt_n\":150,\"prompt_per_second\":2600.0,\"predicted_n\":40,\"predicted_per_second\":125.0}}\n\n",
        "data: [DONE]\n\n"
    );

    // Step 2: final answer
    let sse_step2 = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Updated hello.rs to return native.\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1400,\"completion_tokens\":12,\"prompt_tokens_details\":{\"cached_tokens\":1330}},\"timings\":{\"cache_n\":1330,\"prompt_n\":70,\"prompt_per_second\":3000.0,\"predicted_n\":12,\"predicted_per_second\":130.0}}\n\n",
        "data: [DONE]\n\n"
    );

    let (port, _, seen_bodies) = spawn_mock_llama_server(
        vec![sse_step0.into(), sse_step1.into(), sse_step2.into()],
        None,
    )
    .await;

    let client = LlamaServerClient::probe_and_connect(format!("http://127.0.0.1:{port}"), false)
        .await
        .expect("probe_and_connect should succeed");
    assert_eq!(client.capabilities().max_ctx, 65_536);
    assert_eq!(
        client.capabilities().reasoning_levels,
        vec!["low", "medium", "high"]
    );

    let policy = Arc::new(SecurityPolicy::new(
        WorkspacePolicy::single_root(&ws),
        Some(dir.join("guard.json")),
    ));
    let audit_path = dir.join("audit.jsonl");
    let audit = Arc::new(AuditLog::open(&audit_path).unwrap());
    let store = SessionStore::new(dir.join("sessions")).unwrap();

    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy: policy.clone(),
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: Some(audit),
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: Some(store.clone()),
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    let sys_prompt = build_system_prompt(&PromptContext {
        workspace_root: &ws,
        seat_alias: "BRAIN",
        slot_ctx: 65_536,
        read_only: false,
        swarm_capacity: None,
    });
    let mut session = store
        .create(
            "sess-1".into(),
            "New Session".into(),
            ws.display().to_string(),
            "seat:0".into(),
            sys_prompt,
            65_536,
        )
        .unwrap();

    let outcome = runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "turn-1".into(),
            "Update greeting to native".into(),
            RunTurnConfig {
                model_name: "local-brain".into(),
                seat_id: "seat:0".into(),
                id_slot: Some(0),
                reasoning_effort: Some("medium".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .expect("turn should succeed");

    assert!(!outcome.cancelled);
    assert_eq!(outcome.steps, 3);
    assert!(outcome.final_text.contains("native"));
    let metrics = outcome.last_metrics.expect("metrics present");
    assert_eq!(metrics.prompt_tokens, 1400);
    assert_eq!(metrics.cached_tokens, 1330);
    assert!(metrics.cache_hit_pct >= 94.9);

    // Verify file actually changed on disk.
    let updated = std::fs::read_to_string(&target).unwrap();
    assert!(updated.contains("\"native\""));

    // Verify llama-server requests carried id_slot=0, cache_prompt=true, reasoning_effort=medium.
    let bodies = seen_bodies.lock();
    assert_eq!(bodies.len(), 3);
    assert!(bodies[0].contains("\"id_slot\":0"));
    assert!(bodies[0].contains("\"cache_prompt\":true"));
    assert!(bodies[0].contains("\"reasoning_effort\":\"medium\""));

    // Verify hash-chained audit log integrity (2 tool executions).
    assert_eq!(verify_audit_chain(&audit_path).unwrap(), 2);

    // Verify session reloads cleanly from JSONL.
    let reloaded = store.load("sess-1").unwrap();
    assert_eq!(reloaded.meta.last_prompt_tokens, 1400);
    assert!(reloaded.messages.len() >= 6);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn hard_cancel_aborts_stream_and_releases_llama_slot() {
    let dir = std::env::temp_dir().join(format!("bw-agent-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let (port, slot_released, _) = spawn_mock_llama_server(vec![], Some(0)).await;
    let client = LlamaServerClient::probe_and_connect(format!("http://127.0.0.1:{port}"), false)
        .await
        .unwrap();

    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "sess-cancel".into(),
            "Cancel Test".into(),
            dir.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        cancel_trigger.cancel();
    });

    let outcome = runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "turn-cancel".into(),
            "Run forever".into(),
            RunTurnConfig {
                id_slot: Some(0),
                ..Default::default()
            },
            cancel,
        )
        .await
        .unwrap();

    assert!(outcome.cancelled);
    assert!(slot_released.load(Ordering::SeqCst), "should call POST /slots/0/release");
    assert!(events
        .lock()
        .iter()
        .any(|e| matches!(e.event, AgentEvent::TurnCancelled { .. })));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ask_policy_intercepts_destructive_exec_and_auto_deny_blocks_execution() {
    let dir = std::env::temp_dir().join(format!("bw-agent-ask-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let sse_step0 = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_d1\",\"function\":{\"name\":\"exec_batch\",\"arguments\":\"{\\\"cmds\\\":[\\\"git reset --hard HEAD\\\"]}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let sse_step1 = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Understood, cancelled.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );

    let (port, _, _) = spawn_mock_llama_server(vec![sse_step0.into(), sse_step1.into()], None).await;
    let client = LlamaServerClient::probe_and_connect(format!("http://127.0.0.1:{port}"), false)
        .await
        .unwrap();

    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
    policy.set_mode(PolicyMode::Ask);
    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "sess-ask".into(),
            "Ask Test".into(),
            dir.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let outcome = runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "turn-ask".into(),
            "Reset git".into(),
            RunTurnConfig::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(!outcome.cancelled);
    let evs = events.lock();
    assert!(evs
        .iter()
        .any(|e| matches!(e.event, AgentEvent::ApprovalRequested { .. })));
    assert!(evs.iter().any(|e| matches!(
        e.event,
        AgentEvent::ApprovalResolved { approved: false, .. }
    )));

    let _ = std::fs::remove_dir_all(&dir);
}

struct ScriptedGate {
    calls: Arc<AtomicUsize>,
    approved: bool,
    apply_to_turn: bool,
}

impl bw_agent::policy::ApprovalGate for ScriptedGate {
    fn request_approval<'a>(
        &'a self,
        _req: bw_agent::policy::ApprovalRequest,
    ) -> bw_agent::llm::BoxFuture<'a, bw_agent::policy::ApprovalOutcome> {
        let calls = self.calls.clone();
        let approved = self.approved;
        let apply_to_turn = self.apply_to_turn;
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            bw_agent::policy::ApprovalOutcome {
                approved,
                reason: if approved {
                    None
                } else {
                    Some("No thanks".into())
                },
                apply_to_turn,
            }
        })
    }
}

#[tokio::test]
async fn approval_allow_for_turn_and_deny_lock_are_scoped_to_turn() {
    let dir = std::env::temp_dir().join(format!(
        "bw-agent-turn-scope-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // Case 1: approve with apply_to_turn=true -> second call skips ApprovalGate.
    let sse_call0 = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"exec_batch\",\"arguments\":\"{\\\"cmds\\\":[\\\"git reset --hard HEAD\\\"]}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let sse_call1 = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c2\",\"function\":{\"name\":\"exec_batch\",\"arguments\":\"{\\\"cmds\\\":[\\\"git reset --hard HEAD\\\"]}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let sse_done = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );

    let (port_allow, _, _) =
        spawn_mock_llama_server(vec![sse_call0.into(), sse_call1.into(), sse_done.into()], None)
            .await;
    let client_allow =
        LlamaServerClient::probe_and_connect(format!("http://127.0.0.1:{port_allow}"), false)
            .await
            .unwrap();
    let allow_calls = Arc::new(AtomicUsize::new(0));
    let policy_allow = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
    policy_allow.set_mode(PolicyMode::Ask);
    let rt_allow = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy: policy_allow,
        approval_gate: Arc::new(ScriptedGate {
            calls: allow_calls.clone(),
            approved: true,
            apply_to_turn: true,
        }),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(|_| {}),
    };
    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut sess_allow = store
        .create(
            "s-allow".into(),
            "Allow".into(),
            dir.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();
    rt_allow
        .run_turn(
            &client_allow,
            &mut sess_allow,
            "root",
            "t-allow".into(),
            "go".into(),
            RunTurnConfig::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        allow_calls.load(Ordering::SeqCst),
        1,
        "allow-for-turn should skip second prompt for same tool"
    );

    // Case 2: deny -> retry in same turn is immediately blocked without re-prompting.
    let (port_deny, _, _) =
        spawn_mock_llama_server(vec![sse_call0.into(), sse_call1.into(), sse_done.into()], None)
            .await;
    let client_deny =
        LlamaServerClient::probe_and_connect(format!("http://127.0.0.1:{port_deny}"), false)
            .await
            .unwrap();
    let deny_calls = Arc::new(AtomicUsize::new(0));
    let events_deny: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_deny_clone = events_deny.clone();
    let policy_deny = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
    policy_deny.set_mode(PolicyMode::Ask);
    let rt_deny = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy: policy_deny,
        approval_gate: Arc::new(ScriptedGate {
            calls: deny_calls.clone(),
            approved: false,
            apply_to_turn: false,
        }),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_deny_clone.lock().push(env)),
    };
    let mut sess_deny = store
        .create(
            "s-deny".into(),
            "Deny".into(),
            dir.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();
    rt_deny
        .run_turn(
            &client_deny,
            &mut sess_deny,
            "root",
            "t-deny".into(),
            "go".into(),
            RunTurnConfig::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        deny_calls.load(Ordering::SeqCst),
        1,
        "decline should lock retries for the rest of the turn"
    );
    let locked_hit = events_deny.lock().iter().any(|e| match &e.event {
        AgentEvent::ToolExecutionFinished {
            guard_reason: Some(r), ..
        } => r.contains("Declined earlier in this turn"),
        _ => false,
    });
    assert!(locked_hit, "second call should report turn-decline lock");

    let _ = std::fs::remove_dir_all(&dir);
}

// ── Wave 2 Integration Tests: Dual-model Plan->Execute, Resilience, Nested AGENTS.md ──

use bw_agent::llm::{ChatMessage, LlmError, LlmEvent, LlmRequest, ModelCaps};
use bw_agent::runtime::plan_mode::{
    PlanApprovalAction, PlanApprovalGate, PlanApprovalOutcome, PlanApprovalRequest,
};
use bw_agent::runtime::loop_runner::SeenInstructionDirs;
use futures_util::stream;
use std::collections::{HashSet, VecDeque};

struct MockModelClient {
    name: String,
    steps: Arc<Mutex<VecDeque<Vec<LlmEvent>>>>,
    seen_requests: Arc<Mutex<Vec<LlmRequest>>>,
}

impl MockModelClient {
    fn new(name: &str, steps: Vec<Vec<LlmEvent>>) -> Self {
        Self {
            name: name.to_string(),
            steps: Arc::new(Mutex::new(VecDeque::from(steps))),
            seen_requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn call_count(&self) -> usize {
        self.seen_requests.lock().len()
    }

    fn seen_requests(&self) -> Vec<LlmRequest> {
        self.seen_requests.lock().clone()
    }
}

impl ModelClient for MockModelClient {
    fn capabilities(&self) -> ModelCaps {
        ModelCaps {
            max_ctx: 65_536,
            supports_slot_pinning: true,
            supports_cache_prompt: true,
            ..Default::default()
        }
    }

    fn complete_stream<'a>(
        &'a self,
        req: LlmRequest,
        _cancel: CancellationToken,
    ) -> bw_agent::llm::BoxFuture<
        'a,
        Result<futures_util::stream::BoxStream<'static, Result<LlmEvent, LlmError>>, LlmError>,
    > {
        let steps = self.steps.clone();
        let seen = self.seen_requests.clone();
        let name = self.name.clone();
        Box::pin(async move {
            seen.lock().push(req);
            let evs = steps.lock().pop_front().unwrap_or_else(|| {
                vec![
                    LlmEvent::TextDelta(format!("[{name}] default done")),
                    LlmEvent::Done {
                        finish_reason: Some("stop".into()),
                    },
                ]
            });
            let s = stream::iter(evs.into_iter().map(Ok));
            Ok(Box::pin(s) as futures_util::stream::BoxStream<'static, Result<LlmEvent, LlmError>>)
        })
    }

    fn cancel_slot<'a>(&'a self, _slot_id: i32) -> bw_agent::llm::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

fn tool_call_step(id: &str, name: &str, args_json: &str) -> Vec<LlmEvent> {
    vec![
        LlmEvent::ToolCallDelta {
            index: 0,
            id: Some(id.to_string()),
            name: Some(name.to_string()),
            arguments_chunk: Some(args_json.to_string()),
        },
        LlmEvent::Done {
            finish_reason: Some("tool_calls".into()),
        },
    ]
}

fn final_text_step(text: &str) -> Vec<LlmEvent> {
    vec![
        LlmEvent::TextDelta(text.to_string()),
        LlmEvent::Done {
            finish_reason: Some("stop".into()),
        },
    ]
}

struct SequencePlanGate {
    outcomes: Arc<Mutex<VecDeque<PlanApprovalOutcome>>>,
}

impl PlanApprovalGate for SequencePlanGate {
    fn request_plan_approval<'a>(
        &'a self,
        _req: PlanApprovalRequest,
    ) -> bw_agent::llm::BoxFuture<'a, PlanApprovalOutcome> {
        let outcomes = self.outcomes.clone();
        Box::pin(async move {
            outcomes.lock().pop_front().unwrap_or(PlanApprovalOutcome {
                action: PlanApprovalAction::Cancel,
                feedback: Some("no scripted plan outcome".into()),
            })
        })
    }
}

fn make_temp_ws(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bw-agent-w2-{tag}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(dir.join("ws")).unwrap();
    dir
}

#[tokio::test]
async fn plan_mode_denies_mutations_keeps_schemas_immutable_and_hands_off_to_worker() {
    let dir = make_temp_ws("handoff");
    let ws = dir.join("ws");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    policy.set_mode(PolicyMode::Allow);

    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();
    let registry = Arc::new(ToolRegistry::with_core_coding_tools().with_plan_tool());
    let runtime = AgentRuntime {
        registry: registry.clone(),
        policy: policy.clone(),
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    // BRAIN tries a mutating edit (must be denied while schemas stay identical!), then calls exit_plan_mode.
    let brain = MockModelClient::new(
        "brain",
        vec![
            tool_call_step(
                "c_edit",
                "edit_file",
                r#"{"path":"foo.rs","edits":[{"old_text":"a","new_text":"b"}]}"#,
            ),
            tool_call_step(
                "c_exec",
                "exec_batch",
                r#"{"cmds":["echo hi"]}"#,
            ),
            tool_call_step(
                "c_exit",
                "exit_plan_mode",
                r#"{"plan":"1. Write foo.rs","summary":"Create foo.rs"}"#,
            ),
        ],
    );
    // WORKER creates foo.rs and finishes.
    let worker = Arc::new(MockModelClient::new(
        "worker",
        vec![
            tool_call_step("w_write", "write_file", r#"{"path":"foo.rs","content":"ok\n"}"#),
            final_text_step("Worker completed plan."),
        ],
    ));

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "s-plan".into(),
            "Plan".into(),
            ws.display().to_string(),
            "brain:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let gate = Arc::new(SequencePlanGate {
        outcomes: Arc::new(Mutex::new(VecDeque::from([PlanApprovalOutcome {
            action: PlanApprovalAction::Proceed,
            feedback: None,
        }]))),
    });

    let outcome = runtime
        .run_turn(
            &brain,
            &mut session,
            "root",
            "t-plan".into(),
            "Create foo.rs".into(),
            RunTurnConfig {
                model_name: "brain-model".into(),
                seat_id: "brain:0".into(),
                plan_mode: true,
                auto_approve_plan: false,
                worker_client: Some(worker.clone()),
                worker_seat_id: Some("worker:1".into()),
                worker_model: Some("worker-model".into()),
                plan_approval_gate: Some(gate),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .expect("plan hand-off turn should succeed");

    assert!(!outcome.cancelled);
    assert_eq!(outcome.final_text, "Worker completed plan.");
    assert!(!policy.is_planning_read_only(), "guard must clear planning_read_only on exit");
    assert_eq!(std::fs::read_to_string(ws.join("foo.rs")).unwrap(), "ok\n");

    // Schemas sent to BRAIN (planning) and WORKER (executing) must be byte-identical.
    let brain_reqs = brain.seen_requests();
    let worker_reqs = worker.seen_requests();
    assert_eq!(brain_reqs.len(), 3);
    assert_eq!(worker_reqs.len(), 2);
    let brain_schema_names: Vec<String> = brain_reqs[0].tools.iter().map(|t| t.name.clone()).collect();
    let worker_schema_names: Vec<String> = worker_reqs[0].tools.iter().map(|t| t.name.clone()).collect();
    assert_eq!(brain_schema_names, worker_schema_names);
    assert!(brain_schema_names.contains(&"edit_file".to_string()));
    assert!(brain_schema_names.contains(&"exec_batch".to_string()));

    let evs = events.lock();
    let blocked_edit = evs.iter().any(|e| match &e.event {
        AgentEvent::ToolExecutionFinished {
            tool_name, ok, output, ..
        } => tool_name == "edit_file" && !ok && output.contains("Plan Mode"),
        _ => false,
    });
    let blocked_exec = evs.iter().any(|e| match &e.event {
        AgentEvent::ToolExecutionFinished {
            tool_name, ok, output, ..
        } => tool_name == "exec_batch" && !ok && output.contains("Plan Mode"),
        _ => false,
    });
    assert!(blocked_edit, "edit_file must be denied during Planning");
    assert!(blocked_exec, "exec_batch must be denied during Planning");

    let phases: Vec<(String, String)> = evs
        .iter()
        .filter_map(|e| match &e.event {
            AgentEvent::PlanPhaseChanged { phase, seat_id, .. } => {
                Some((phase.clone(), seat_id.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        phases,
        vec![
            ("planning".to_string(), "brain:0".to_string()),
            ("executing".to_string(), "worker:1".to_string()),
        ]
    );
    assert!(evs.iter().any(|e| matches!(
        &e.event,
        AgentEvent::PlanApprovalResolved { action, .. } if action == "proceed"
    )));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn plan_revise_loops_back_to_brain_without_switching_to_worker() {
    let dir = make_temp_ws("revise");
    let ws = dir.join("ws");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools().with_plan_tool()),
        policy: policy.clone(),
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    let brain = MockModelClient::new(
        "brain",
        vec![
            tool_call_step(
                "c_exit",
                "exit_plan_mode",
                r#"{"plan":"1. Big refactor","summary":"Refactor"}"#,
            ),
            final_text_step("Revised plan ready for your review."),
        ],
    );
    let worker = Arc::new(MockModelClient::new("worker", vec![final_text_step("should not run")]));
    let gate = Arc::new(SequencePlanGate {
        outcomes: Arc::new(Mutex::new(VecDeque::from([PlanApprovalOutcome {
            action: PlanApprovalAction::Revise,
            feedback: Some("Keep it minimal".into()),
        }]))),
    });

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "s-revise".into(),
            "Revise".into(),
            ws.display().to_string(),
            "brain:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let outcome = runtime
        .run_turn(
            &brain,
            &mut session,
            "root",
            "t-revise".into(),
            "Plan a change".into(),
            RunTurnConfig {
                seat_id: "brain:0".into(),
                plan_mode: true,
                auto_approve_plan: false,
                worker_client: Some(worker.clone()),
                worker_seat_id: Some("worker:1".into()),
                plan_approval_gate: Some(gate),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert!(!outcome.cancelled);
    assert_eq!(worker.call_count(), 0, "WORKER must not be called on Revise");
    assert_eq!(brain.call_count(), 2);
    assert!(
        brain.seen_requests()[1].messages.iter().any(|m| match m {
            ChatMessage::User { content, .. } => content.contains("Keep it minimal"),
            _ => false,
        }),
        "Revise feedback must be injected back to BRAIN"
    );
    assert!(events.lock().iter().any(|e| matches!(
        &e.event,
        AgentEvent::PlanApprovalResolved { action, .. } if action == "revise"
    )));
    assert!(!policy.is_planning_read_only());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn executing_two_consecutive_failures_auto_hand_back_to_brain() {
    let dir = make_temp_ws("handback");
    let ws = dir.join("ws");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    policy.set_mode(PolicyMode::Allow);
    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools().with_plan_tool()),
        policy: policy.clone(),
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    let brain = MockModelClient::new(
        "brain",
        vec![
            tool_call_step(
                "c_exit",
                "exit_plan_mode",
                r#"{"plan":"1. Read missing","summary":"Inspect missing files"}"#,
            ),
            final_text_step("BRAIN received plan review."),
        ],
    );
    let worker = Arc::new(MockModelClient::new(
        "worker",
        vec![
            tool_call_step("w1", "read_file", r#"{"path":"does_not_exist_1.rs"}"#),
            tool_call_step("w2", "read_file", r#"{"path":"does_not_exist_2.rs"}"#),
        ],
    ));

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "s-hb".into(),
            "Handback".into(),
            ws.display().to_string(),
            "brain:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let outcome = runtime
        .run_turn(
            &brain,
            &mut session,
            "root",
            "t-hb".into(),
            "Try execution".into(),
            RunTurnConfig {
                seat_id: "brain:0".into(),
                plan_mode: true,
                auto_approve_plan: true,
                worker_client: Some(worker.clone()),
                worker_seat_id: Some("worker:1".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.final_text, "BRAIN received plan review.");
    assert_eq!(worker.call_count(), 2);
    assert_eq!(brain.call_count(), 2);

    let phases: Vec<String> = events
        .lock()
        .iter()
        .filter_map(|e| match &e.event {
            AgentEvent::PlanPhaseChanged { phase, .. } => Some(phase.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(phases, vec!["planning", "executing", "planning"]);
    assert!(
        brain.seen_requests()[1].messages.iter().any(|m| match m {
            ChatMessage::User { content, .. } => content.contains("[plan review]"),
            _ => false,
        }),
        "hand-back must inject [plan review] message to BRAIN"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn step_limit_emits_event_instead_of_error() {
    let dir = make_temp_ws("limit");
    let ws = dir.join("ws");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    // 16 tool-calling steps hits the clamped MIN_MAX_STEPS (16).
    let steps: Vec<Vec<LlmEvent>> = (0..20)
        .map(|i| tool_call_step(&format!("c{i}"), "read_file", r#"{"path":"missing.txt"}"#))
        .collect();
    let client = MockModelClient::new("loop", steps);

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "s-limit".into(),
            "Limit".into(),
            ws.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let outcome = runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "t-limit".into(),
            "Loop forever".into(),
            RunTurnConfig {
                max_steps: 4, // clamps up to MIN_MAX_STEPS = 16
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .expect("step limit must return Ok, not Err");

    assert!(!outcome.cancelled);
    assert_eq!(outcome.steps, 16);
    assert!(events.lock().iter().any(|e| matches!(
        &e.event,
        AgentEvent::StepLimitReached { steps: 16, max_steps: 16, .. }
    )));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn three_strike_identical_failure_injects_loop_guard_in_normal_mode() {
    let dir = make_temp_ws("stall");
    let ws = dir.join("ws");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(|_| {}),
    };

    let client = MockModelClient::new(
        "stall",
        vec![
            tool_call_step("c1", "read_file", r#"{"path":"missing.txt"}"#),
            tool_call_step("c2", "read_file", r#"{"path":"missing.txt"}"#),
            tool_call_step("c3", "read_file", r#"{"path":"missing.txt"}"#),
            final_text_step("Changing approach."),
        ],
    );

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "s-stall".into(),
            "Stall".into(),
            ws.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let outcome = runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "t-stall".into(),
            "Read missing".into(),
            RunTurnConfig::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(outcome.final_text, "Changing approach.");
    let reqs = client.seen_requests();
    assert!(
        !reqs[2].messages.iter().any(|m| match m {
            ChatMessage::User { content, .. } => content.contains("[LOOP GUARD]"),
            _ => false,
        }),
        "guard must not fire before 3rd identical failure"
    );
    assert!(
        reqs[3].messages.iter().any(|m| match m {
            ChatMessage::User { content, .. } => content.contains("[LOOP GUARD]"),
            _ => false,
        }),
        "guard must inject [LOOP GUARD] after 3rd identical failure"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn nested_agents_md_injected_once_per_directory() {
    let dir = make_temp_ws("nested");
    let ws = dir.join("ws");
    let sub = ws.join("pkg").join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("AGENTS.md"), "NESTED_UNIQUE_RULE_42").unwrap();
    std::fs::write(sub.join("a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(sub.join("b.rs"), "fn b() {}\n").unwrap();

    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(|_| {}),
    };

    let client = MockModelClient::new(
        "nested",
        vec![
            tool_call_step("r1", "read_file", r#"{"path":"pkg/sub/a.rs"}"#),
            tool_call_step("r2", "read_file", r#"{"path":"pkg/sub/b.rs"}"#),
            final_text_step("Read both files."),
        ],
    );

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "s-nested".into(),
            "Nested".into(),
            ws.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let seen: SeenInstructionDirs = Arc::new(parking_lot::Mutex::new(HashSet::new()));
    runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "t-nested".into(),
            "Read a and b".into(),
            RunTurnConfig {
                seen_instruction_dirs: Some(seen),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let tool_msgs: Vec<(&str, &str)> = session
        .messages
        .iter()
        .filter_map(|m| match m {
            ChatMessage::Tool {
                tool_call_id,
                content,
                ..
            } => Some((tool_call_id.as_str(), content.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(tool_msgs.len(), 2);
    assert!(
        tool_msgs[0].1.contains("NESTED_UNIQUE_RULE_42"),
        "first read in directory must include nested AGENTS.md"
    );
    assert!(
        tool_msgs[0].1.contains("[DIRECTORY INSTRUCTIONS]"),
        "nested instructions must be tagged [DIRECTORY INSTRUCTIONS]"
    );
    assert!(
        !tool_msgs[1].1.contains("NESTED_UNIQUE_RULE_42"),
        "second read in same directory must NOT duplicate nested AGENTS.md"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn exec_batch_daemon_emits_background_task_updated_on_spawn() {
    let dir = make_temp_ws("daemon-emit");
    let ws = dir.join("ws");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    policy.set_mode(PolicyMode::Allow);
    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let runtime = AgentRuntime {
        registry: Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: None,
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: None,
        event_sink: Arc::new(move |env| ev_clone.lock().push(env)),
    };

    let tasks = Arc::new(bw_agent::tools::tasks::TaskManager::new());
    let client = MockModelClient::new(
        "daemon",
        vec![
            tool_call_step(
                "c-daemon",
                "exec_batch",
                r#"{"cmds":["ping -n 20 127.0.0.1"],"wait_ms_before_async":500,"is_daemon":true}"#,
            ),
            final_text_step("Started daemon."),
        ],
    );

    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "s-daemon".into(),
            "Daemon".into(),
            ws.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let outcome = runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "t-daemon".into(),
            "Start ping daemon".into(),
            RunTurnConfig {
                tasks: Some(tasks.clone()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .expect("daemon turn must succeed");

    assert_eq!(outcome.final_text, "Started daemon.");
    let spawned_event = events.lock().iter().find_map(|e| match &e.event {
        AgentEvent::BackgroundTaskUpdated {
            task_id,
            status,
            is_daemon,
            ..
        } => Some((task_id.clone(), status.clone(), *is_daemon)),
        _ => None,
    });
    let (task_id, status, is_daemon) =
        spawned_event.expect("expected BackgroundTaskUpdated immediately on daemon spawn");
    assert_eq!(status, "running");
    assert!(is_daemon);

    let _ = tasks.kill(&task_id);
    tasks.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}
