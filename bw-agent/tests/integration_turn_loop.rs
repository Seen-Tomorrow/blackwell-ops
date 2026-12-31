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
