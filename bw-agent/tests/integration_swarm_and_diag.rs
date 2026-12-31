//! Milestone 2 integration tests:
//! 1. Multi-engine native swarm (BRAIN parallel=2 + WORKER parallel=2) with sticky
//!    id_slot pinning, zero S0 displacement, and structured SubagentReports.
//! 2. Pure-Rust Win32 `win_diag_batch` parallel diagnostics.
//! 3. Tier-2 structured LLM compaction.

use bw_agent::events::{AgentEvent, EventEnvelope, EventSink};
use bw_agent::llm::llama::LlamaServerClient;
use bw_agent::llm::ChatMessage;
use bw_agent::policy::{AutoDenyGate, SecurityPolicy, WorkspacePolicy};
use bw_agent::runtime::context::maybe_compact_tier2;
use bw_agent::runtime::prompt::{build_system_prompt, PromptContext};
use bw_agent::runtime::{AgentRuntime, FileLockMap, RunTurnConfig, SessionStore};
use bw_agent::swarm::coordinator::default_llama_client_factory;
use bw_agent::swarm::{SeatSpec, SlotLeasePool, SwarmCoordinator, SwarmMode};
use bw_agent::tools::cache::{FileReadCache, ReadTracker};
use bw_agent::tools::{ToolContext, ToolRegistry};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Mock llama-server that inspects `id_slot` on each `/v1/chat/completions` request
/// and dispatches per-slot SSE responses.
async fn spawn_slot_aware_mock(
    per_slot_responses: HashMap<i64, Vec<String>>,
) -> (u16, Arc<Mutex<Vec<(i64, Value)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<(i64, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let counters: Arc<Mutex<HashMap<i64, Arc<AtomicUsize>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let responses = Arc::new(per_slot_responses);

    let seen_c = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let seen_c = seen_c.clone();
            let counters = counters.clone();
            let responses = responses.clone();

            tokio::spawn(async move {
                let mut buf = vec![0u8; 128 * 1024];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");

                if first_line.starts_with("POST /v1/chat/completions ") {
                    let body_str = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("{}");
                    let body_json: Value = serde_json::from_str(body_str).unwrap_or(json!({}));
                    let slot_id = body_json.get("id_slot").and_then(Value::as_i64).unwrap_or(-1);
                    seen_c.lock().push((slot_id, body_json));

                    let counter = {
                        let mut map = counters.lock();
                        map.entry(slot_id)
                            .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
                            .clone()
                    };
                    let step = counter.fetch_add(1, Ordering::SeqCst);

                    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(header.as_bytes()).await;

                    let sse = responses
                        .get(&slot_id)
                        .and_then(|list| list.get(step))
                        .or_else(|| responses.get(&-1).and_then(|list| list.get(step)))
                        .cloned()
                        .unwrap_or_else(|| {
                            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string()
                        });
                    let _ = socket.write_all(sse.as_bytes()).await;
                    let _ = socket.flush().await;
                }
            });
        }
    });

    (port, seen)
}

#[tokio::test]
async fn native_swarm_pins_root_s0_specialist_s1_and_workers_on_worker_engine() {
    let dir = std::env::temp_dir().join(format!("bw-agent-swarm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let wfile = ws.join("worker_target.rs");
    std::fs::write(&wfile, "pub const VALUE: i32 = 1;\n").unwrap();

    // BRAIN engine responses:
    // - slot 0 (root): step 0 spawns 1 specialist + 2 workers; step 1 waits for all; step 2 summarizes
    // - slot 1 (specialist): returns architectural review immediately
    let mut brain_map = HashMap::new();
    let spawn_args = json!({
        "agents": [
            { "name": "arch-spec", "role": "specialist", "task": "Review architecture" },
            { "name": "edit-w1", "role": "worker", "task": "Update VALUE to 99 in worker_target.rs" },
            { "name": "recon-w2", "role": "explorer", "task": "Inspect workspace" }
        ]
    })
    .to_string();
    let brain_s0_step0 = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_spawn",
                        "function": { "name": "spawn_agents", "arguments": spawn_args }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
    );
    let brain_s0_step1 = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_wait",
                        "function": { "name": "wait_agents", "arguments": "{\"mode\":\"all\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
    );
    let brain_s0_step2 = "data: {\"choices\":[{\"delta\":{\"content\":\"All 3 subagents finished cleanly.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string();
    brain_map.insert(0, vec![brain_s0_step0, brain_s0_step1, brain_s0_step2]);
    brain_map.insert(
        1,
        vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"Architecture verified on BRAIN S1.\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":500,\"completion_tokens\":10,\"prompt_tokens_details\":{\"cached_tokens\":400}}}\n\ndata: [DONE]\n\n".to_string()
        ],
    );

    // WORKER engine responses (slots 0 and 1):
    // - slot 0: edits worker_target.rs, then finishes
    // - slot 1: returns explorer summary (also verify explorer has no edit_file tool in schema!)
    let mut worker_map = HashMap::new();
    let edit_args = json!({
        "path": "worker_target.rs",
        "edits": [{ "old_text": "VALUE: i32 = 1", "new_text": "VALUE: i32 = 99" }]
    })
    .to_string();
    let worker_edit_step0 = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_w_edit",
                        "function": { "name": "edit_file", "arguments": edit_args }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
    );
    let worker_done = "data: {\"choices\":[{\"delta\":{\"content\":\"Worker completed.\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":300,\"completion_tokens\":8,\"prompt_tokens_details\":{\"cached_tokens\":250}}}\n\ndata: [DONE]\n\n".to_string();
    worker_map.insert(0, vec![worker_edit_step0, worker_done.clone()]);
    worker_map.insert(1, vec![worker_done]);

    let (brain_port, brain_seen) = spawn_slot_aware_mock(brain_map).await;
    let (worker_port, worker_seen) = spawn_slot_aware_mock(worker_map).await;

    let seats = vec![
        SeatSpec {
            seat_id: "seat:0".into(),
            alias: "BRAIN".into(),
            role: "brain".into(),
            port: brain_port,
            model_name: "brain-model".into(),
            parallel: 2,
            slot_ctx: 65_536,
            reasoning_levels: vec![],
            vision: false,
            video: false,
            audio: false,
        },
        SeatSpec {
            seat_id: "seat:1".into(),
            alias: "WORKER".into(),
            role: "worker".into(),
            port: worker_port,
            model_name: "worker-model".into(),
            parallel: 2,
            slot_ctx: 32_768,
            reasoning_levels: vec![],
            vision: false,
            video: false,
            audio: false,
        },
    ];

    let pool = Arc::new(SlotLeasePool::new(seats.clone(), SwarmMode::Tiered));
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let read_cache = Arc::new(FileReadCache::new());
    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let events: Arc<Mutex<Vec<EventEnvelope>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_c = events.clone();
    let event_sink: EventSink = Arc::new(move |e| ev_c.lock().push(e));
    let base_reg = Arc::new(ToolRegistry::with_standard_tools());
    let root_cancel = CancellationToken::new();

    let shared_locks: FileLockMap = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let coordinator = Arc::new(SwarmCoordinator::new(
        "sess-swarm".into(),
        ws.clone(),
        pool.clone(),
        default_llama_client_factory(),
        base_reg.clone(),
        policy.clone(),
        Arc::new(AutoDenyGate),
        None,
        read_cache.clone(),
        Some(store.clone()),
        None,
        None,
        None,
        None,
        shared_locks.clone(),
        event_sink.clone(),
        root_cancel.clone(),
    ));

    let root_reg = Arc::new(base_reg.with_swarm_tools(coordinator.clone()));
    let runtime = AgentRuntime {
        registry: root_reg,
        policy,
        approval_gate: Arc::new(AutoDenyGate),
        audit_log: None,
        read_cache,
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: Some(store.clone()),
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        checkpoints: None,
        steer_queue: None,
        shared_file_locks: Some(shared_locks),
        event_sink,
    };

    let sys = build_system_prompt(&PromptContext {
        workspace_root: &ws,
        seat_alias: "BRAIN",
        slot_ctx: 65_536,
        read_only: false,
        swarm_capacity: Some(pool.capacity_snapshot()),
    });
    let mut session = store
        .create(
            "sess-swarm".into(),
            "Swarm E2E".into(),
            ws.display().to_string(),
            "seat:0".into(),
            sys,
            65_536,
        )
        .unwrap();

    let brain_client = LlamaServerClient::from_port(
        brain_port,
        bw_agent::llm::ModelCaps {
            max_ctx: 65_536,
            ..Default::default()
        },
    )
    .unwrap();

    let outcome = runtime
        .run_turn(
            &brain_client,
            &mut session,
            "root",
            "turn-swarm".into(),
            "Fan out work across BRAIN and WORKER".into(),
            RunTurnConfig {
                model_name: "brain-model".into(),
                seat_id: "seat:0".into(),
                id_slot: Some(0),
                ..Default::default()
            },
            root_cancel,
        )
        .await
        .expect("swarm turn should succeed");

    assert!(!outcome.cancelled);
    assert!(outcome.final_text.contains("3 subagents"));

    // Verify specialist ran on BRAIN slot 1 while root used slot 0.
    let b_reqs = brain_seen.lock();
    assert!(b_reqs.iter().any(|(slot, _)| *slot == 0));
    assert!(b_reqs.iter().any(|(slot, _)| *slot == 1));

    // Verify workers ran on WORKER engine slots 0 and 1.
    let w_reqs = worker_seen.lock();
    assert!(w_reqs.iter().any(|(slot, _)| *slot == 0));
    assert!(w_reqs.iter().any(|(slot, _)| *slot == 1));

    // Verify all leases returned to 0 after completion.
    assert_eq!(pool.capacity_snapshot().active_leases, 0);

    // Verify SubagentCompleted events emitted for all 3 subagents.
    let completed_count = events
        .lock()
        .iter()
        .filter(|e| matches!(e.event, AgentEvent::SubagentCompleted { .. }))
        .count();
    assert_eq!(completed_count, 3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn win_diag_batch_runs_native_win32_ops_in_parallel() {
    let dir = std::env::temp_dir().join(format!("bw-agent-diag-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let reg = ToolRegistry::with_standard_tools();
    let diag = reg.get("win_diag_batch").expect("win_diag_batch registered");

    let ctx = ToolContext {
        workspace_root: dir.clone(),
        policy: Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None)),
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        symbol_index: Arc::new(bw_agent::tools::symbols::SymbolIndex::new()),
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        artifacts_dir: None,
        tasks: None,
        interaction_gate: None,
    };

    let out = diag
        .execute(
            json!({
                "ops": [
                    { "op": "net_adapters" },
                    { "op": "ports", "limit": 10 },
                    { "op": "reg_read", "key": "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "value": "ProductName" }
                ]
            }),
            &ctx,
            CancellationToken::new(),
        )
        .await;

    assert!(out.ok, "win_diag_batch failed: {}", out.content);
    assert!(out.content.contains("win_diag:net_adapters"));
    assert!(out.content.contains("win_diag:ports"));
    assert!(out.content.contains("win_diag:reg_read"));
    assert!(out.content.contains("Windows"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tier2_llm_compaction_summarizes_middle_history_preserving_system_and_tail() {
    let mut map = HashMap::new();
    map.insert(
        -1,
        vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"Goal: Fix parser\\nFiles Modified: src/lib.rs\\nRemaining Steps: Run tests\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string()
        ],
    );
    let (port, _) = spawn_slot_aware_mock(map).await;
    let client = LlamaServerClient::from_port(
        port,
        bw_agent::llm::ModelCaps {
            max_ctx: 10_000,
            ..Default::default()
        },
    )
    .unwrap();

    let mut msgs = vec![ChatMessage::System {
        content: "immutable system prefix".into(),
    }];
    for i in 0..10 {
        msgs.push(ChatMessage::User {
            content: format!("step {i} user message"),
            attachments: Vec::new(),
        });
        msgs.push(ChatMessage::Assistant {
            content: Some(format!("step {i} assistant answer")),
            reasoning_content: None,
            tool_calls: vec![],
        });
    }
    let orig_len = msgs.len();

    let comp = maybe_compact_tier2(
        &client,
        "local",
        None,
        &mut msgs,
        9_000, // 90% of 10_000 -> triggers Tier 2
        10_000,
        CancellationToken::new(),
    )
    .await
    .expect("Tier 2 compaction should trigger at 90%");

    assert!(comp.pruned_entries > 0);
    assert!(msgs.len() < orig_len);
    assert!(matches!(&msgs[0], ChatMessage::System { content } if content == "immutable system prefix"));
    assert!(matches!(&msgs[1], ChatMessage::User { content, .. } if content.contains("SESSION COMPACTION SUMMARY") && content.contains("Fix parser")));
}
