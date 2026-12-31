//! Wave 4 Sub-wave 4A: 10-point deterministic Antigravity-parity integration matrix.
//!
//! Covers all Wave 1–3 capabilities with zero external network access and no live
//! `llama-server` dependency (mock `ModelClient`s, local loopback TCP/HTTP/WS
//! listeners on `127.0.0.1:0`, and temp dirs / git repos):
//!
//! 1. Dual-model `BRAIN` -> `WORKER` Plan hand-off + `Revise` loop + 2x-failure
//!    automatic hand-back + read-only Planning lock (byte-identical tool schemas).
//! 2. `exec_batch` async promotion (`wait_ms_before_async`) + `manage_task`
//!    (`list`/`status`/`send_input`/`kill`) + daemon `Drop` cleanup.
//! 3. Stdio MCP JSON-RPC mock round-trip (`initialize` -> `notifications/initialized`
//!    -> `tools/list` -> `tools/call`) + `McpManager` zero-leak reload.
//! 4. `SKILL.md` frontmatter workspace-over-global precedence + nested `AGENTS.md`
//!    one-shot injection (strictly excluding `workspace_root`).
//! 5. Omni audio `input_audio` wire payload (`caps.audio = true` vs `false`) +
//!    multimodal `read_file` PNG/WAV `ToolOutput.attachments`.
//! 6. Disk checkpoint persistence (`CheckpointManager::with_disk_backing`) across
//!    reload + SHA-256 blob deduplication + file/turn revert.
//! 7. Resumable `send_message` subagent (slot released between calls) + isolated
//!    `git worktree` creation, diff capture, and cleanup.
//! 8. `ask_question` pause/resume with mock `InteractionGate` answers + cancel path.
//! 9. `max_steps` `StepLimitReached` continuation + 503 pre-stream backoff retry
//!    + 3-strike `[LOOP GUARD]` stall guard.
//! 10. `RemoteApiClient` SSE mock + loopback CDP WebSocket mock (`eval_js` +
//!     `screenshot` attachment).

use bw_agent::events::{AgentEvent, EventEnvelope, QuestionAnswer};
use bw_agent::llm::cloud::RemoteApiClient;
use bw_agent::llm::llama::{build_chat_completions_body, LlamaServerClient};
use bw_agent::llm::media::{self, MediaAttachment, MediaKind};
use bw_agent::llm::{
    BoxFuture, ChatMessage, LlmError, LlmEvent, LlmRequest, ModelCaps, ModelClient,
    ModelProviderKind,
};
use bw_agent::policy::{AutoDenyGate, PolicyMode, SecurityPolicy, WorkspacePolicy};
use bw_agent::runtime::checkpoint::CheckpointManager;
use bw_agent::runtime::loop_runner::SeenInstructionDirs;
use bw_agent::runtime::plan_mode::{
    PlanApprovalAction, PlanApprovalGate, PlanApprovalOutcome, PlanApprovalRequest,
};
use bw_agent::runtime::prompt::{build_system_prompt_with_skills, PromptContext};
use bw_agent::runtime::skills::{discover_nested_agents_md, discover_skills};
use bw_agent::runtime::{AgentRuntime, RunTurnConfig, SessionStore};
use bw_agent::swarm::coordinator::{ModelClientFactory, SpawnAgentSpec, SubagentWorkspaceMode};
use bw_agent::swarm::{SeatSpec, SlotLeasePool, SwarmCoordinator, SwarmMode};
use bw_agent::tools::browser_cdp::{compute_ws_accept_key, BrowserCdpTool};
use bw_agent::tools::cache::{FileReadCache, ReadTracker};
use bw_agent::tools::interaction::{
    AskQuestionTool, AutoCancelInteractionGate, InteractionGate, QuestionRequest, QuestionResponse,
};
use bw_agent::tools::mcp_client::{McpManager, McpServerConfig, McpTransport};
use bw_agent::tools::mcp_stdio::StdioMcpClient;
use bw_agent::tools::symbols::SymbolIndex;
use bw_agent::tools::tasks::{TaskManager, TaskStatus};
use bw_agent::tools::{Tool, ToolContext, ToolRegistry};
use futures_util::stream::{self, BoxStream};
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify};
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bw-parity-{tag}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_tool_ctx(
    ws: &Path,
    policy: Arc<SecurityPolicy>,
    tasks: Option<Arc<TaskManager>>,
    interaction_gate: Option<Arc<dyn InteractionGate>>,
) -> ToolContext {
    ToolContext {
        workspace_root: ws.to_path_buf(),
        policy,
        read_cache: Arc::new(FileReadCache::new()),
        read_tracker: Arc::new(ReadTracker::new()),
        symbol_index: SymbolIndex::shared(),
        bundled_bin_dir: None,
        brave_api_key: None,
        elevated_executor: None,
        artifacts_dir: None,
        tasks,
        interaction_gate,
    }
}

fn make_runtime(
    registry: Arc<ToolRegistry>,
    policy: Arc<SecurityPolicy>,
    events: Arc<Mutex<Vec<EventEnvelope>>>,
) -> AgentRuntime {
    AgentRuntime {
        registry,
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
        event_sink: Arc::new(move |env| events.lock().push(env)),
    }
}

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
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<LlmEvent, LlmError>>, LlmError>> {
        let steps = self.steps.clone();
        let seen = self.seen_requests.clone();
        let name = self.name.clone();
        Box::pin(async move {
            seen.lock().push(req);
            let evs = steps.lock().pop_front().unwrap_or_else(|| {
                vec![
                    LlmEvent::TextDelta(format!("[{name}] done")),
                    LlmEvent::Done {
                        finish_reason: Some("stop".into()),
                    },
                ]
            });
            let s = stream::iter(evs.into_iter().map(Ok));
            Ok(Box::pin(s) as BoxStream<'static, Result<LlmEvent, LlmError>>)
        })
    }

    fn cancel_slot<'a>(&'a self, _slot_id: i32) -> BoxFuture<'a, ()> {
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
    ) -> BoxFuture<'a, PlanApprovalOutcome> {
        let outcomes = self.outcomes.clone();
        Box::pin(async move {
            outcomes.lock().pop_front().unwrap_or(PlanApprovalOutcome {
                action: PlanApprovalAction::Cancel,
                feedback: Some("no scripted plan outcome".into()),
            })
        })
    }
}

fn tiny_png_bytes() -> &'static [u8] {
    // Minimal valid 1x1 transparent PNG.
    &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

fn tiny_wav_bytes() -> Vec<u8> {
    let samples = 64u32;
    let data_bytes = samples * 2;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&8000u32.to_le_bytes());
    buf.extend_from_slice(&16000u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    buf.resize(44 + data_bytes as usize, 0);
    buf
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    pred()
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION};
    // Per AGENTS.md: PROCESS_QUERY_INFORMATION only; NULL/ERROR_INVALID_PARAMETER = dead,
    // ERROR_ACCESS_DENIED = alive.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
        if handle.is_null() {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
            if err == ERROR_ACCESS_DENIED {
                return true;
            }
            if err == ERROR_INVALID_PARAMETER {
                return false;
            }
            return false;
        }
        CloseHandle(handle);
        true
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}\n{}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

// ===========================================================================
// 1. Dual-model BRAIN -> WORKER Plan hand-off, Revise loop, 2x hand-back,
//    and byte-identical schema lock across Planning and Executing.
// ===========================================================================

#[tokio::test]
async fn p01_dual_model_plan_handoff_revise_handback_and_schema_lock() {
    let dir = temp_dir("p01-plan");
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    policy.set_mode(PolicyMode::Allow);
    let registry = Arc::new(ToolRegistry::with_core_coding_tools().with_plan_tool());
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = make_runtime(registry.clone(), policy.clone(), events.clone());
    let store = SessionStore::new(dir.join("sessions")).unwrap();

    // Capture exact byte-serialized tool schemas across Normal -> Planning -> Executing.
    let normal_schema_bytes = serde_json::to_vec(&registry.visible_schemas(&policy)).unwrap();
    policy.set_planning_read_only(true);
    let planning_schema_bytes = serde_json::to_vec(&registry.visible_schemas(&policy)).unwrap();
    policy.set_planning_read_only(false);
    assert_eq!(
        normal_schema_bytes, planning_schema_bytes,
        "visible_schemas must be byte-identical between Normal and Planning"
    );

    // Part A: Revise -> Proceed -> WORKER executes write_file.
    let brain = MockModelClient::new(
        "brain",
        vec![
            tool_call_step("b_mut", "write_file", r#"{"path":"blocked.txt","content":"nope"}"#),
            tool_call_step(
                "b_exit1",
                "exit_plan_mode",
                r#"{"plan":"1. Large refactor","summary":"Draft v1"}"#,
            ),
            tool_call_step(
                "b_exit2",
                "exit_plan_mode",
                r#"{"plan":"1. Write target.txt","summary":"Minimal v2"}"#,
            ),
        ],
    );
    let worker = Arc::new(MockModelClient::new(
        "worker",
        vec![
            tool_call_step("w_write", "write_file", r#"{"path":"target.txt","content":"ok\n"}"#),
            final_text_step("Worker finished minimal v2."),
        ],
    ));
    let gate = Arc::new(SequencePlanGate {
        outcomes: Arc::new(Mutex::new(VecDeque::from([
            PlanApprovalOutcome {
                action: PlanApprovalAction::Revise,
                feedback: Some("Keep it minimal".into()),
            },
            PlanApprovalOutcome {
                action: PlanApprovalAction::Proceed,
                feedback: None,
            },
        ]))),
    });

    let mut session = store
        .create(
            "p01-a".into(),
            "Plan A".into(),
            ws.display().to_string(),
            "brain:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let out = runtime
        .run_turn(
            &brain,
            &mut session,
            "root",
            "t-p01-a".into(),
            "Create target.txt".into(),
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

    assert_eq!(out.final_text, "Worker finished minimal v2.");
    assert!(!ws.join("blocked.txt").exists(), "Planning must block mutating write_file");
    assert_eq!(std::fs::read_to_string(ws.join("target.txt")).unwrap(), "ok\n");
    assert!(!policy.is_planning_read_only());

    // Assert byte-identical schemas between BRAIN (Planning) and WORKER (Executing).
    let brain_tools_bytes = serde_json::to_vec(&brain.seen_requests()[0].tools).unwrap();
    let worker_tools_bytes = serde_json::to_vec(&worker.seen_requests()[0].tools).unwrap();
    assert_eq!(
        brain_tools_bytes, worker_tools_bytes,
        "wire tool schemas must be byte-identical between Planning and Executing"
    );

    // Assert Revise feedback reached BRAIN before Proceed.
    assert!(brain.seen_requests()[2].messages.iter().any(|m| match m {
        ChatMessage::User { content, .. } => content.contains("Keep it minimal"),
        _ => false,
    }));

    // Part B: 2 consecutive WORKER failures auto hand-back to BRAIN.
    events.lock().clear();
    let brain_hb = MockModelClient::new(
        "brain-hb",
        vec![
            tool_call_step(
                "bh_exit",
                "exit_plan_mode",
                r#"{"plan":"1. Read missing","summary":"Inspect missing"}"#,
            ),
            final_text_step("BRAIN resumed review."),
        ],
    );
    let worker_hb = Arc::new(MockModelClient::new(
        "worker-hb",
        vec![
            tool_call_step("wf1", "read_file", r#"{"path":"nope_1.txt"}"#),
            tool_call_step("wf2", "read_file", r#"{"path":"nope_2.txt"}"#),
        ],
    ));
    let mut sess_hb = store
        .create(
            "p01-b".into(),
            "Plan B".into(),
            ws.display().to_string(),
            "brain:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();

    let hb_out = runtime
        .run_turn(
            &brain_hb,
            &mut sess_hb,
            "root",
            "t-p01-b".into(),
            "Execute plan".into(),
            RunTurnConfig {
                seat_id: "brain:0".into(),
                plan_mode: true,
                auto_approve_plan: true,
                worker_client: Some(worker_hb.clone()),
                worker_seat_id: Some("worker:1".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(hb_out.final_text, "BRAIN resumed review.");
    assert_eq!(worker_hb.call_count(), 2);
    assert_eq!(brain_hb.call_count(), 2);
    let phases: Vec<String> = events
        .lock()
        .iter()
        .filter_map(|e| match &e.event {
            AgentEvent::PlanPhaseChanged { phase, .. } => Some(phase.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(phases, vec!["planning", "executing", "planning"]);

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 2. exec_batch async promotion + manage_task + daemon Drop cleanup
// ===========================================================================

#[cfg(windows)]
#[tokio::test]
async fn p02_exec_batch_async_promotion_manage_task_and_daemon_drop_cleanup() {
    let dir = temp_dir("p02-tasks");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
    policy.set_mode(PolicyMode::Allow);
    let tasks = Arc::new(TaskManager::new());
    let reg = ToolRegistry::with_core_coding_tools().with_task_tool();
    let exec_tool = reg.get("exec_batch").unwrap();
    let manage_tool = reg.get("manage_task").unwrap();
    let ctx = make_tool_ctx(&dir, policy, Some(tasks.clone()), None);

    // 1) Slow command promotes past wait_ms_before_async=500 and emits completion notification.
    let slow_out = exec_tool
        .execute(
            json!({
                "cmds": ["powershell.exe -NoLogo -NoProfile -NonInteractive -Command \"Start-Sleep -Milliseconds 1200; Write-Output PARITY_BG_OK\""],
                "wait_ms_before_async": 500
            }),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(slow_out.ok, "slow exec failed: {}", slow_out.content);
    let promoted: Value = serde_json::from_str(&slow_out.content).unwrap();
    let slow_id = promoted["taskId"].as_str().expect("taskId present").to_string();
    assert_eq!(promoted["status"], "running");

    // Verify manage_task list sees it.
    let list_out = manage_tool
        .execute(json!({ "action": "list" }), &ctx, CancellationToken::new())
        .await;
    assert!(list_out.ok);
    assert!(list_out.content.contains(&slow_id));

    // Wait for completion and verify status + notification queue.
    assert!(wait_until(Duration::from_secs(10), || {
        tasks
            .status(&slow_id, None)
            .is_some_and(|s| s.status == TaskStatus::Exited)
    }));
    let status_out = manage_tool
        .execute(
            json!({ "action": "status", "task_id": slow_id }),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(status_out.ok);
    assert!(status_out.content.contains("PARITY_BG_OK"));
    let notifs = tasks.drain_notifications();
    assert!(notifs.iter().any(|n| n.task_id == slow_id));

    // 2) Interactive daemon: send_input round-trip + kill.
    let echo_script = dir.join("echo.ps1");
    std::fs::write(
        &echo_script,
        "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         while ($null -ne ($l = [Console]::In.ReadLine())) {\n\
             [Console]::Out.WriteLine(\"ECHO:$l\")\n\
             [Console]::Out.Flush()\n\
         }\n",
    )
    .unwrap();
    let echo_cmd = format!(
        "powershell.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
        echo_script.display()
    );
    let echo_out = exec_tool
        .execute(
            json!({
                "cmds": [echo_cmd],
                "is_daemon": true,
                "wait_ms_before_async": 500
            }),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(echo_out.ok, "echo daemon failed: {}", echo_out.content);
    let echo_val: Value = serde_json::from_str(&echo_out.content).unwrap();
    let echo_id = echo_val["taskId"].as_str().unwrap().to_string();

    let send_res = manage_tool
        .execute(
            json!({ "action": "send_input", "task_id": echo_id, "input": "ping-parity\n" }),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(send_res.ok, "send_input failed: {}", send_res.content);
    let echoed = wait_until(Duration::from_secs(8), || {
        tasks
            .status(&echo_id, None)
            .is_some_and(|s| s.output_tail.contains("ECHO:ping-parity"))
    });
    assert!(
        echoed,
        "expected ECHO:ping-parity in daemon output, got: {:?}",
        tasks.status(&echo_id, None)
    );

    let kill_res = manage_tool
        .execute(
            json!({ "action": "kill", "task_id": echo_id }),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(kill_res.ok, "kill failed: {}", kill_res.content);
    assert_eq!(tasks.status(&echo_id, None).unwrap().status, TaskStatus::Killed);

    // 3) Daemon Drop cleanup reaps OS process.
    let pid_file = dir.join("daemon_drop.pid");
    let daemon_script = dir.join("daemon.ps1");
    std::fs::write(
        &daemon_script,
        format!(
            "[IO.File]::WriteAllText('{}', $PID.ToString())\nStart-Sleep -Seconds 60\n",
            pid_file.display().to_string().replace('\'', "''")
        ),
    )
    .unwrap();
    let pid_cmd = format!(
        "powershell.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
        daemon_script.display()
    );
    let daemon_pid: u32;
    {
        let drop_mgr = TaskManager::new();
        let _ = drop_mgr
            .spawn_with_wait(&pid_cmd, &dir, true, 500, None, &CancellationToken::new())
            .expect("spawn drop daemon");
        assert!(wait_until(Duration::from_secs(8), || pid_file.exists()));
        daemon_pid = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(is_pid_alive(daemon_pid), "daemon must be alive before Drop");
    }
    assert!(
        wait_until(Duration::from_secs(6), || !is_pid_alive(daemon_pid)),
        "daemon pid {daemon_pid} must be reaped when TaskManager drops"
    );

    tasks.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 3. Stdio MCP JSON-RPC mock round-trip + McpManager zero-leak reload
// ===========================================================================

#[cfg(windows)]
#[tokio::test]
async fn p03_stdio_mcp_jsonrpc_roundtrip_and_zero_leak_reload() {
    let dir = temp_dir("p03-mcp");
    let script = dir.join("mock_mcp.ps1");
    std::fs::write(
        &script,
        r#"[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$tools = if ($env:MOCK_TOOLS) { $env:MOCK_TOOLS -split ',' } else { @('echo') }
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $msg = $line | ConvertFrom-Json
    if ($msg.method -eq 'initialize') {
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ protocolVersion = '2025-03-26'; capabilities = @{ tools = @{} }; serverInfo = @{ name = 'parity-mock'; version = '1.0' } } } | ConvertTo-Json -Compress -Depth 6
        [Console]::Out.WriteLine($resp); [Console]::Out.Flush()
    } elseif ($msg.method -eq 'notifications/initialized') {
        $notif = @{ jsonrpc = '2.0'; method = 'notifications/message'; params = @{ data = 'init-ok' } } | ConvertTo-Json -Compress -Depth 4
        [Console]::Out.WriteLine($notif); [Console]::Out.Flush()
    } elseif ($msg.method -eq 'tools/list') {
        $list = @()
        foreach ($t in $tools) {
            if (-not [string]::IsNullOrWhiteSpace($t)) {
                $list += @{ name = $t; description = "tool $t"; inputSchema = @{ type = 'object'; properties = @{ text = @{ type = 'string' } } } }
            }
        }
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ tools = $list } } | ConvertTo-Json -Compress -Depth 8
        [Console]::Out.WriteLine($resp); [Console]::Out.Flush()
    } elseif ($msg.method -eq 'tools/call') {
        $text = $msg.params.arguments.text
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ content = @(@{ type = 'text'; text = "mcp-echo:$text" }); isError = $false } } | ConvertTo-Json -Compress -Depth 8
        [Console]::Out.WriteLine($resp); [Console]::Out.Flush()
    }
}
"#,
    )
    .unwrap();

    let ps_args = vec![
        "-NoLogo".to_string(),
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-ExecutionPolicy".to_string(),
        "Bypass".to_string(),
        "-File".to_string(),
        script.to_string_lossy().to_string(),
    ];

    // Direct StdioMcpClient handshake + tools/list + tools/call.
    let client = StdioMcpClient::connect(
        "powershell.exe",
        &ps_args,
        &BTreeMap::new(),
        Duration::from_secs(10),
    )
    .await
    .expect("StdioMcpClient connect");
    let tools = client
        .list_tools(Duration::from_secs(10), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo");
    let call_val = client
        .call_tool(
            "echo",
            json!({ "text": "parity-4a" }),
            Duration::from_secs(10),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(call_val["content"][0]["text"], "mcp-echo:parity-4a");
    client.shutdown();
    assert!(!client.is_alive());

    // McpManager zero-leak hot-reload.
    let make_cfg = |id: &str, csv: &str| {
        let mut env = BTreeMap::new();
        env.insert("MOCK_TOOLS".to_string(), csv.to_string());
        McpServerConfig {
            id: id.to_string(),
            enabled: true,
            require_approval: false,
            transport: McpTransport::Stdio {
                command: "powershell.exe".to_string(),
                args: ps_args.clone(),
                env,
            },
        }
    };

    let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None);
    let mgr = McpManager::new();
    let mut reg = ToolRegistry::new();

    let r1 = mgr
        .reload_into(&[make_cfg("srv1", "zeta,alpha")], &mut reg, |_| None)
        .await;
    assert_eq!(r1.registered_tools, 2);
    assert!(r1.errors.is_empty());
    let names1: Vec<String> = reg
        .visible_schemas(&policy)
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names1, vec!["mcp__srv1__alpha", "mcp__srv1__zeta"]);

    let r2 = mgr
        .reload_into(&[make_cfg("srv2", "beta")], &mut reg, |_| None)
        .await;
    assert_eq!(r2.removed_tools, 2);
    assert_eq!(r2.registered_tools, 1);
    let names2: Vec<String> = reg
        .visible_schemas(&policy)
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names2, vec!["mcp__srv2__beta"]);
    assert!(!names2.iter().any(|n| n.contains("srv1")));

    let r3 = mgr.reload_into(&[], &mut reg, |_| None).await;
    assert_eq!(r3.removed_tools, 1);
    assert_eq!(r3.registered_tools, 0);
    assert_eq!(mgr.active_stdio_count(), 0);
    assert!(reg.visible_schemas(&policy).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 4. SKILL.md frontmatter precedence + nested AGENTS.md one-shot injection
// ===========================================================================

#[tokio::test]
async fn p04_skill_frontmatter_precedence_and_nested_agents_md_one_shot() {
    let dir = temp_dir("p04-skills");
    let global_root = dir.join("global");
    let ws = dir.join("ws");

    // Global skill "shared" and "global-only".
    let g_shared = global_root.join("skills").join("shared");
    let g_only = global_root.join("skills").join("global-only");
    std::fs::create_dir_all(&g_shared).unwrap();
    std::fs::create_dir_all(&g_only).unwrap();
    std::fs::write(
        g_shared.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: GLOBAL_DESC\n---\nGlobal body\n",
    )
    .unwrap();
    std::fs::write(
        g_only.join("SKILL.md"),
        "---\nname: global-only\ndescription: Global only desc\n---\nBody\n",
    )
    .unwrap();

    // Workspace overrides "shared-skill".
    let w_shared = ws.join(".agents").join("skills").join("shared");
    std::fs::create_dir_all(&w_shared).unwrap();
    std::fs::write(
        w_shared.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: WORKSPACE_DESC\n---\nWorkspace body\n",
    )
    .unwrap();

    let skills = discover_skills(Some(&global_root), Some(&ws));
    assert_eq!(skills.len(), 2);
    let shared = skills.iter().find(|s| s.name == "shared-skill").unwrap();
    assert_eq!(shared.scope, "workspace");
    assert_eq!(shared.description, "WORKSPACE_DESC");

    let prompt = build_system_prompt_with_skills(
        &PromptContext {
            workspace_root: &ws,
            seat_alias: "BRAIN",
            slot_ctx: 65_536,
            read_only: false,
            swarm_capacity: None,
        },
        &skills,
    );
    assert!(prompt.contains("<available_skills>"));
    assert!(prompt.contains("WORKSPACE_DESC"));
    assert!(!prompt.contains("GLOBAL_DESC"));

    // Nested AGENTS.md strictly excludes workspace_root and injects only once.
    std::fs::write(ws.join("AGENTS.md"), "ROOT_ONLY_RULE_99").unwrap();
    let sub = ws.join("pkg").join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("AGENTS.md"), "NESTED_ONCE_RULE_77").unwrap();
    std::fs::write(ws.join("root.rs"), "fn root() {}\n").unwrap();
    std::fs::write(sub.join("one.rs"), "fn one() {}\n").unwrap();
    std::fs::write(sub.join("two.rs"), "fn two() {}\n").unwrap();

    let mut direct_seen = HashSet::new();
    assert!(
        discover_nested_agents_md(&ws, &ws.join("root.rs"), &mut direct_seen).is_empty(),
        "workspace_root AGENTS.md must be strictly excluded from nested discovery"
    );

    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let runtime = make_runtime(
        Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        Arc::new(Mutex::new(Vec::new())),
    );
    let client = MockModelClient::new(
        "nested",
        vec![
            tool_call_step("r0", "read_file", r#"{"path":"root.rs"}"#),
            tool_call_step("r1", "read_file", r#"{"path":"pkg/sub/one.rs"}"#),
            tool_call_step("r2", "read_file", r#"{"path":"pkg/sub/two.rs"}"#),
            final_text_step("done"),
        ],
    );
    let store = SessionStore::new(dir.join("sessions")).unwrap();
    let mut session = store
        .create(
            "p04-sess".into(),
            "Nested".into(),
            ws.display().to_string(),
            "seat:0".into(),
            prompt,
            65_536,
        )
        .unwrap();
    let seen: SeenInstructionDirs = Arc::new(Mutex::new(HashSet::new()));
    runtime
        .run_turn(
            &client,
            &mut session,
            "root",
            "t-p04".into(),
            "Read files".into(),
            RunTurnConfig {
                seen_instruction_dirs: Some(seen),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let tool_msgs: Vec<&str> = session
        .messages
        .iter()
        .filter_map(|m| match m {
            ChatMessage::Tool { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tool_msgs.len(), 3);
    assert!(!tool_msgs[0].contains("ROOT_ONLY_RULE_99"));
    assert!(tool_msgs[1].contains("NESTED_ONCE_RULE_77"));
    assert!(tool_msgs[1].contains("[DIRECTORY INSTRUCTIONS]"));
    assert!(!tool_msgs[2].contains("NESTED_ONCE_RULE_77"));

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 5. Omni audio input_audio wire payload + multimodal read_file PNG/WAV
// ===========================================================================

#[tokio::test]
async fn p05_omni_audio_wire_payload_and_multimodal_read_file() {
    let dir = temp_dir("p05-media");
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let png_path = ws.join("pixel.png");
    let wav_path = ws.join("tone.wav");
    let wav_bytes = tiny_wav_bytes();
    std::fs::write(&png_path, tiny_png_bytes()).unwrap();
    std::fs::write(&wav_path, &wav_bytes).unwrap();

    let audio_att = MediaAttachment {
        kind: MediaKind::Audio,
        mime: "audio/wav".into(),
        name: "tone.wav".into(),
        size_bytes: wav_bytes.len() as u64,
        source: wav_path.display().to_string(),
    };
    let req = LlmRequest {
        model: "omni".into(),
        messages: vec![ChatMessage::User {
            content: "Listen".into(),
            attachments: vec![audio_att],
        }],
        tools: Vec::new(),
        id_slot: Some(0),
        cache_prompt: true,
        reasoning_effort: None,
        reasoning_budget_tokens: None,
        reasoning_budget_message: None,
        enable_thinking: None,
        temperature: None,
        top_p: None,
        max_tokens: None,
    };

    // caps.audio = true -> input_audio part with raw base64 and format="wav".
    let caps_on = ModelCaps {
        audio: true,
        ..Default::default()
    };
    let body_on = build_chat_completions_body(&req, &caps_on).unwrap();
    let parts_on = body_on["messages"][0]["content"].as_array().unwrap();
    assert_eq!(parts_on[0]["type"], "input_audio");
    assert_eq!(parts_on[0]["input_audio"]["format"], "wav");
    assert_eq!(
        parts_on[0]["input_audio"]["data"],
        media::encode_base64(&wav_bytes)
    );

    // caps.audio = false -> fallback omits input_audio and includes concise notice.
    let caps_off = ModelCaps {
        audio: false,
        ..Default::default()
    };
    let body_off = build_chat_completions_body(&req, &caps_off).unwrap();
    let parts_off = body_off["messages"][0]["content"].as_array().unwrap();
    assert!(!parts_off.iter().any(|p| p["type"] == "input_audio"));
    let text_off = parts_off
        .iter()
        .find_map(|p| p.get("text").and_then(Value::as_str))
        .unwrap();
    assert!(text_off.contains("audio disabled") || text_off.contains("omitted"));

    // Multimodal read_file returns ToolOutput.attachments for PNG and WAV.
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let reg = ToolRegistry::with_core_coding_tools();
    let read_file = reg.get("read_file").unwrap();
    let ctx = make_tool_ctx(&ws, policy, None, None);

    let png_out = read_file
        .execute(json!({ "path": "pixel.png" }), &ctx, CancellationToken::new())
        .await;
    assert!(png_out.ok, "read_file PNG failed: {}", png_out.content);
    assert_eq!(png_out.attachments.len(), 1);
    assert_eq!(png_out.attachments[0].kind, MediaKind::Image);
    assert_eq!(png_out.attachments[0].mime, "image/png");

    let wav_out = read_file
        .execute(json!({ "path": "tone.wav" }), &ctx, CancellationToken::new())
        .await;
    assert!(wav_out.ok, "read_file WAV failed: {}", wav_out.content);
    assert_eq!(wav_out.attachments.len(), 1);
    assert_eq!(wav_out.attachments[0].kind, MediaKind::Audio);
    assert_eq!(wav_out.attachments[0].mime, "audio/wav");

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 6. Disk checkpoint persistence, SHA-256 blob dedup & file/turn revert
// ===========================================================================

#[test]
fn p06_disk_checkpoint_persistence_sha256_dedup_and_revert() {
    let dir = temp_dir("p06-ckpt");
    let ws = dir.join("ws");
    let store_root = dir.join("checkpoints");
    std::fs::create_dir_all(&ws).unwrap();

    let file_a = ws.join("a.txt");
    let file_b = ws.join("b.txt");
    let file_new = ws.join("created.txt");
    let shared_bytes = b"IDENTICAL_PRE_TURN_CONTENT_FOR_DEDUP\n";
    std::fs::write(&file_a, shared_bytes).unwrap();
    std::fs::write(&file_b, shared_bytes).unwrap();

    {
        let mgr = CheckpointManager::with_disk_backing(&ws, &store_root, "sess-ckpt");
        mgr.snapshot_before_write("turn-1", &file_a);
        std::fs::write(&file_a, b"MODIFIED_A\n").unwrap();
        mgr.record_after_write("turn-1", &file_a, Some("-old\n+new\n"));

        // Second file with identical pre-turn bytes must deduplicate to the same SHA-256 blob.
        mgr.snapshot_before_write("turn-1", &file_b);
        std::fs::write(&file_b, b"MODIFIED_B\n").unwrap();
        mgr.record_after_write("turn-1", &file_b, Some("-old\n+new\n"));

        // Newly created file in same turn.
        mgr.snapshot_before_write("turn-1", &file_new);
        std::fs::write(&file_new, b"NEW_FILE\n").unwrap();
        mgr.record_after_write("turn-1", &file_new, None);
    }

    // Verify SHA-256 content-addressed dedup: exactly 1 blob on disk.
    let blobs_dir = store_root.join("sess-ckpt").join("blobs");
    let blob_count = std::fs::read_dir(&blobs_dir).unwrap().count();
    assert_eq!(blob_count, 1, "identical pre-turn bytes must dedup to 1 blob");

    // Reload fresh CheckpointManager from disk and revert file then turn.
    let reloaded = CheckpointManager::with_disk_backing(&ws, &store_root, "sess-ckpt");
    let turns = reloaded.list_turns();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].turn_id, "turn-1");
    assert_eq!(turns[0].files.len(), 3);

    let cache = FileReadCache::new();
    reloaded.revert_file("turn-1", "a.txt", &cache).unwrap();
    assert_eq!(std::fs::read(&file_a).unwrap(), shared_bytes);
    assert_eq!(std::fs::read(&file_b).unwrap(), b"MODIFIED_B\n");

    let report = reloaded.revert_turn("turn-1", &cache).unwrap();
    assert!(report.errors.is_empty());
    assert_eq!(std::fs::read(&file_b).unwrap(), shared_bytes);
    assert!(!file_new.exists(), "revert_turn must remove newly created files");

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 7. Resumable send_message subagent (slot released between calls) +
//    isolated git worktree creation, diff capture, and cleanup.
// ===========================================================================

#[tokio::test]
async fn p07_resumable_subagent_send_message_and_git_worktree_lifecycle() {
    let dir = temp_dir("p07-swarm-wt");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    run_git(&repo, &["init"]);
    run_git(&repo, &["config", "user.name", "BW Parity"]);
    run_git(&repo, &["config", "user.email", "parity@local"]);
    std::fs::write(repo.join("tracked.txt"), "INITIAL\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    let seen_prompts: Arc<Mutex<Vec<Vec<ChatMessage>>>> = Arc::new(Mutex::new(Vec::new()));
    let sp_clone = seen_prompts.clone();
    let call_idx = Arc::new(AtomicUsize::new(0));
    let ci_clone = call_idx.clone();

    struct RecordingSubagentClient {
        seen: Arc<Mutex<Vec<Vec<ChatMessage>>>>,
        idx: Arc<AtomicUsize>,
    }

    impl ModelClient for RecordingSubagentClient {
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
        ) -> BoxFuture<'a, Result<BoxStream<'static, Result<LlmEvent, LlmError>>, LlmError>>
        {
            let seen = self.seen.clone();
            let idx = self.idx.clone();
            Box::pin(async move {
                seen.lock().push(req.messages);
                let step = idx.fetch_add(1, Ordering::SeqCst);
                let evs = match step {
                    0 => tool_call_step(
                        "wt_edit",
                        "write_file",
                        r#"{"path":"tracked.txt","content":"WORKTREE_UPDATED\n"}"#,
                    ),
                    1 => final_text_step("First turn done in worktree."),
                    _ => final_text_step("Follow-up turn preserved context."),
                };
                Ok(Box::pin(stream::iter(evs.into_iter().map(Ok)))
                    as BoxStream<'static, Result<LlmEvent, LlmError>>)
            })
        }

        fn cancel_slot<'a>(&'a self, _slot_id: i32) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    let factory: ModelClientFactory = Arc::new(move |_seat| {
        Ok(Arc::new(RecordingSubagentClient {
            seen: sp_clone.clone(),
            idx: ci_clone.clone(),
        }) as Arc<dyn ModelClient>)
    });

    let seat = SeatSpec {
        seat_id: "worker:0".into(),
        alias: "WORKER".into(),
        role: "worker".into(),
        port: 0,
        model_name: "mock-worker".into(),
        parallel: 1,
        slot_ctx: 65_536,
        reasoning_levels: vec![],
        vision: false,
        video: false,
        audio: false,
    };
    let pool = Arc::new(SlotLeasePool::new(vec![seat], SwarmMode::WorkerPool));
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&repo), None));
    policy.set_mode(PolicyMode::Allow);

    let coord = Arc::new(SwarmCoordinator::new(
        "p07-parent".into(),
        repo.clone(),
        pool.clone(),
        factory,
        Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        Arc::new(AutoDenyGate),
        None,
        Arc::new(FileReadCache::new()),
        None,
        None,
        None,
        None,
        None,
        Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new())),
        Arc::new(|_| {}),
        CancellationToken::new(),
    ));

    let spawned = coord.spawn_batch(
        "t-wt".into(),
        vec![SpawnAgentSpec {
            name: Some("wt-worker".into()),
            role: Some("worker".into()),
            task: "Update tracked.txt to WORKTREE_UPDATED".into(),
            files: vec!["tracked.txt".into()],
            reasoning_effort: None,
            workspace: SubagentWorkspaceMode::Worktree,
        }],
    );
    let agent_id = spawned[0].agent_id.clone();

    let reports = coord
        .wait(
            vec![agent_id.clone()],
            false,
            Duration::from_secs(15),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(reports.len(), 1);
    let r1 = &reports[0];
    assert_eq!(r1.status, "completed", "err={:?}", r1.error);
    assert_eq!(pool.capacity_snapshot().active_leases, 0, "slot must be released when idle");

    let wt_path = PathBuf::from(r1.worktree_path.as_ref().expect("worktree path recorded"));
    assert!(wt_path.is_dir());
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).unwrap(),
        "INITIAL\n",
        "main repo must stay untouched while subagent edits worktree"
    );
    assert_eq!(
        std::fs::read_to_string(wt_path.join("tracked.txt")).unwrap(),
        "WORKTREE_UPDATED\n"
    );
    assert!(
        r1.diff_stat.as_deref().unwrap_or("").contains("tracked.txt"),
        "expected diff_stat to mention tracked.txt, got {:?}",
        r1.diff_stat
    );

    // Resume idle subagent via send_message (re-acquires slot, keeps context, releases slot again).
    let r2 = coord
        .send_message(
            &agent_id,
            "FOLLOWUP_CODEWORD_88".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status, "completed");
    assert_eq!(pool.capacity_snapshot().active_leases, 0);
    let followup_msgs = seen_prompts.lock().last().unwrap().clone();
    assert!(followup_msgs.iter().any(|m| match m {
        ChatMessage::User { content, .. } => content.contains("Update tracked.txt"),
        _ => false,
    }));
    assert!(followup_msgs.iter().any(|m| match m {
        ChatMessage::User { content, .. } => content.contains("FOLLOWUP_CODEWORD_88"),
        _ => false,
    }));

    // Cleanup removes worktree directory and deregisters it from git.
    coord.cleanup_agent_worktree(&agent_id).unwrap();
    assert!(!wt_path.exists());
    let wt_list = run_git(&repo, &["worktree", "list"]);
    assert!(!wt_list.contains(&wt_path.display().to_string()));

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 8. ask_question pause/resume with mock InteractionGate + cancellation path
// ===========================================================================

#[tokio::test]
async fn p08_ask_question_pause_resume_and_cancel() {
    let dir = temp_dir("p08-ask");
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    struct PauseResumeGate {
        entered: Arc<Notify>,
        answer_rx: Mutex<Option<oneshot::Receiver<QuestionResponse>>>,
    }

    impl InteractionGate for PauseResumeGate {
        fn request_questions<'a>(
            &'a self,
            _req: QuestionRequest,
        ) -> BoxFuture<'a, QuestionResponse> {
            let entered = self.entered.clone();
            let rx = self.answer_rx.lock().take();
            Box::pin(async move {
                entered.notify_waiters();
                match rx {
                    Some(r) => r.await.unwrap_or(QuestionResponse {
                        answers: Vec::new(),
                        cancelled: true,
                    }),
                    None => QuestionResponse {
                        answers: Vec::new(),
                        cancelled: true,
                    },
                }
            })
        }
    }

    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    policy.set_mode(PolicyMode::ReadOnly);
    policy.set_planning_read_only(true);

    let entered = Arc::new(Notify::new());
    let (tx, rx) = oneshot::channel();
    let gate = Arc::new(PauseResumeGate {
        entered: entered.clone(),
        answer_rx: Mutex::new(Some(rx)),
    });

    let ctx = make_tool_ctx(&ws, policy, None, Some(gate));
    let tool = AskQuestionTool;
    let args = json!({
        "questions": [{
            "question": "Which build profile?",
            "options": ["debug", "release"]
        }]
    });

    let fut = tokio::spawn({
        let tool_args = args.clone();
        async move { tool.execute(tool_args, &ctx, CancellationToken::new()).await }
    });

    // Deterministically prove pause until caller supplies answer.
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("ask_question should pause awaiting InteractionGate");
    assert!(!fut.is_finished(), "ask_question must stay paused before answer arrives");

    tx.send(QuestionResponse {
        cancelled: false,
        answers: vec![QuestionAnswer {
            question: "Which build profile?".into(),
            selected: vec!["release".into()],
            other_text: Some("with logs".into()),
        }],
    })
    .unwrap();

    let out = fut.await.unwrap();
    assert!(out.ok, "unexpected error: {}", out.content);
    assert!(out.content.contains("Selected: release"));
    assert!(out.content.contains("Other: with logs"));

    // Cancellation path via AutoCancelInteractionGate.
    let cancel_policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let cancel_ctx = make_tool_ctx(
        &ws,
        cancel_policy,
        None,
        Some(Arc::new(AutoCancelInteractionGate)),
    );
    let cancel_out = AskQuestionTool
        .execute(args, &cancel_ctx, CancellationToken::new())
        .await;
    assert!(!cancel_out.ok);
    assert!(cancel_out.content.to_ascii_lowercase().contains("cancel"));

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 9. max_steps StepLimitReached continuation + 503 pre-stream backoff retry
//    + 3-strike [LOOP GUARD] stall guard
// ===========================================================================

#[tokio::test]
async fn p09_max_steps_continuation_503_backoff_and_loop_guard() {
    let dir = temp_dir("p09-resilience");
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = make_runtime(
        Arc::new(ToolRegistry::with_core_coding_tools()),
        policy,
        events.clone(),
    );
    let store = SessionStore::new(dir.join("sessions")).unwrap();

    // A) max_steps -> StepLimitReached -> Continue turn succeeds cleanly.
    let mut steps: Vec<Vec<LlmEvent>> = (0..16)
        .map(|i| tool_call_step(&format!("s{i}"), "read_file", r#"{"path":"missing.txt"}"#))
        .collect();
    steps.push(final_text_step("Continued to completion."));
    let limit_client = MockModelClient::new("limit", steps);

    let mut sess = store
        .create(
            "p09-limit".into(),
            "Limit".into(),
            ws.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();
    let first = runtime
        .run_turn(
            &limit_client,
            &mut sess,
            "root",
            "t-limit-1".into(),
            "Work".into(),
            RunTurnConfig {
                max_steps: 16,
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(first.steps, 16);
    assert!(events.lock().iter().any(|e| matches!(
        &e.event,
        AgentEvent::StepLimitReached { steps: 16, max_steps: 16, .. }
    )));
    let cont = runtime
        .run_turn(
            &limit_client,
            &mut sess,
            "root",
            "t-limit-2".into(),
            "Continue".into(),
            RunTurnConfig {
                max_steps: 16,
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(cont.final_text, "Continued to completion.");

    // B) 503 pre-stream backoff retry: loopback server returns 503 twice, then valid SSE.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_srv = attempts.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let attempts_c = attempts_srv.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let Ok(n) = sock.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                if first.starts_with("GET /props ") {
                    let body = r#"{"default_generation_settings":{"n_ctx":65536}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                if first.starts_with("POST /v1/chat/completions ") {
                    let n_attempt = attempts_c.fetch_add(1, Ordering::SeqCst);
                    if n_attempt < 2 {
                        let body = r#"{"error":{"message":"slot busy"}}"#;
                        let resp = format!(
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"RETRY_OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            });
        }
    });

    let llama = LlamaServerClient::probe_and_connect(format!("http://127.0.0.1:{port}"), false)
        .await
        .unwrap();
    let mut stream = llama
        .complete_stream(
            LlmRequest {
                model: "local".into(),
                messages: vec![ChatMessage::User {
                    content: "hi".into(),
                    attachments: vec![],
                }],
                tools: vec![],
                id_slot: Some(0),
                cache_prompt: true,
                reasoning_effort: None,
                reasoning_budget_tokens: None,
                reasoning_budget_message: None,
                enable_thinking: None,
                temperature: None,
                top_p: None,
                max_tokens: None,
            },
            CancellationToken::new(),
        )
        .await
        .expect("should succeed after two 503 retries");
    let mut text = String::new();
    while let Some(ev) = stream.next().await {
        if let Ok(LlmEvent::TextDelta(t)) = ev {
            text.push_str(&t);
        }
    }
    assert_eq!(text, "RETRY_OK");
    assert_eq!(attempts.load(Ordering::SeqCst), 3);

    // C) 3-strike identical failure injects [LOOP GUARD] after strike 3.
    let stall_client = MockModelClient::new(
        "stall",
        vec![
            tool_call_step("c1", "read_file", r#"{"path":"missing.txt"}"#),
            tool_call_step("c2", "read_file", r#"{"path":"missing.txt"}"#),
            tool_call_step("c3", "read_file", r#"{"path":"missing.txt"}"#),
            final_text_step("Pivoting."),
        ],
    );
    let mut stall_sess = store
        .create(
            "p09-stall".into(),
            "Stall".into(),
            ws.display().to_string(),
            "seat:0".into(),
            "sys".into(),
            65_536,
        )
        .unwrap();
    runtime
        .run_turn(
            &stall_client,
            &mut stall_sess,
            "root",
            "t-stall".into(),
            "Try".into(),
            RunTurnConfig::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let reqs = stall_client.seen_requests();
    assert!(!reqs[2].messages.iter().any(|m| match m {
        ChatMessage::User { content, .. } => content.contains("[LOOP GUARD]"),
        _ => false,
    }));
    assert!(reqs[3].messages.iter().any(|m| match m {
        ChatMessage::User { content, .. } => content.contains("[LOOP GUARD]"),
        _ => false,
    }));

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// 10. RemoteApiClient SSE mock + loopback CDP WebSocket mock
// ===========================================================================

async fn read_ws_client_frame(sock: &mut TcpStream) -> (bool, u8, Vec<u8>) {
    let mut hdr = [0u8; 2];
    sock.read_exact(&mut hdr).await.unwrap();
    let fin = (hdr[0] & 0x80) != 0;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    assert!(masked, "client WS frames must be masked");
    let len_code = hdr[1] & 0x7F;
    let len = match len_code {
        0..=125 => len_code as usize,
        126 => {
            let mut ext = [0u8; 2];
            sock.read_exact(&mut ext).await.unwrap();
            u16::from_be_bytes(ext) as usize
        }
        _ => {
            let mut ext = [0u8; 8];
            sock.read_exact(&mut ext).await.unwrap();
            u64::from_be_bytes(ext) as usize
        }
    };
    let mut mask = [0u8; 4];
    sock.read_exact(&mut mask).await.unwrap();
    let mut payload = vec![0u8; len];
    sock.read_exact(&mut payload).await.unwrap();
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    (fin, opcode, payload)
}

fn encode_server_ws_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push((if fin { 0x80 } else { 0 }) | (opcode & 0x0F));
    if payload.len() <= 125 {
        frame.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    frame
}

#[tokio::test]
async fn p10_remote_api_client_sse_and_loopback_cdp_mock() {
    // A) RemoteApiClient (OpenAI-compatible SSE on local loopback HTTP listener).
    let cloud_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cloud_port = cloud_listener.local_addr().unwrap().port();
    let cloud_srv = tokio::spawn(async move {
        let (mut sock, _) = cloud_listener.accept().await.unwrap();
        let mut buf = vec![0u8; 16 * 1024];
        let n = sock.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]);
        assert!(req.starts_with("POST /chat/completions HTTP/1.1"));
        assert!(req.to_ascii_lowercase().contains("authorization: bearer sk-test"));
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\",\"content\":\"CLOUD_\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse}"
        );
        sock.write_all(resp.as_bytes()).await.unwrap();
    });

    let remote = RemoteApiClient::new(
        ModelProviderKind::CloudOpenAi,
        format!("http://127.0.0.1:{cloud_port}"),
        "sk-test".into(),
        "gpt-test".into(),
        128_000,
    )
    .unwrap();
    assert!(!remote.capabilities().supports_slot_pinning);
    assert!(!remote.capabilities().supports_cache_prompt);

    let mut rstream = remote
        .complete_stream(
            LlmRequest {
                model: "gpt-test".into(),
                messages: vec![ChatMessage::User {
                    content: "hello".into(),
                    attachments: vec![],
                }],
                tools: vec![],
                id_slot: None,
                cache_prompt: false,
                reasoning_effort: None,
                reasoning_budget_tokens: None,
                reasoning_budget_message: None,
                enable_thinking: None,
                temperature: None,
                top_p: None,
                max_tokens: None,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut cloud_text = String::new();
    let mut saw_reasoning = false;
    let mut saw_usage = false;
    while let Some(ev) = rstream.next().await {
        match ev.unwrap() {
            LlmEvent::TextDelta(t) => cloud_text.push_str(&t),
            LlmEvent::ReasoningDelta(_) => saw_reasoning = true,
            LlmEvent::Usage(u) => saw_usage = u.prompt_tokens == 10 && u.completion_tokens == 2,
            _ => {}
        }
    }
    assert_eq!(cloud_text, "CLOUD_OK");
    assert!(saw_reasoning);
    assert!(saw_usage);
    cloud_srv.await.unwrap();

    // B) Loopback CDP WebSocket mock (eval_js + screenshot attachment).
    let cdp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdp_port = cdp_listener.local_addr().unwrap().port();
    let png_b64 = media::encode_base64(tiny_png_bytes());
    let png_b64_srv = png_b64.clone();

    let cdp_srv = tokio::spawn(async move {
        for expected_method in ["Runtime.evaluate", "Page.captureScreenshot"] {
            let (mut http_sock, _) = cdp_listener.accept().await.unwrap();
            let mut hbuf = vec![0u8; 2048];
            let _ = http_sock.read(&mut hbuf).await.unwrap();
            let body = json!([{
                "id": "p1",
                "type": "page",
                "title": "Parity Mock",
                "url": "http://127.0.0.1/mock",
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{cdp_port}/devtools/page/p1")
            }])
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            http_sock.write_all(resp.as_bytes()).await.unwrap();
            drop(http_sock);

            let (mut ws_sock, _) = cdp_listener.accept().await.unwrap();
            let mut hs = vec![0u8; 2048];
            let n = ws_sock.read(&mut hs).await.unwrap();
            let hs_text = String::from_utf8_lossy(&hs[..n]);
            let key = hs_text
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_string())
                })
                .unwrap();
            let accept = compute_ws_accept_key(&key);
            let upgrade = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            ws_sock.write_all(upgrade.as_bytes()).await.unwrap();

            let (fin, op, payload) = read_ws_client_frame(&mut ws_sock).await;
            assert!(fin && op == 0x1);
            let rpc: Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(rpc["method"], expected_method);
            let id = rpc["id"].as_u64().unwrap();

            let reply = if expected_method == "Runtime.evaluate" {
                json!({ "id": id, "result": { "result": { "type": "number", "value": 99 } } })
            } else {
                json!({ "id": id, "result": { "data": png_b64_srv } })
            }
            .to_string();
            ws_sock
                .write_all(&encode_server_ws_frame(true, 0x1, reply.as_bytes()))
                .await
                .unwrap();
            let (_, close_op, _) = read_ws_client_frame(&mut ws_sock).await;
            assert_eq!(close_op, 0x8);
        }
    });

    let dir = temp_dir("p10-cdp");
    let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None));
    let ctx = make_tool_ctx(&dir, policy, None, None);
    let cdp = BrowserCdpTool::with_allowed_ports(vec![cdp_port]);

    let eval_out = cdp
        .execute(
            json!({ "action": "eval_js", "script": "33 * 3" }),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(eval_out.ok, "eval_js failed: {}", eval_out.content);
    assert_eq!(eval_out.content, "99");

    let shot_out = cdp
        .execute(
            json!({ "action": "screenshot" }),
            &ctx,
            CancellationToken::new(),
        )
        .await;
    assert!(shot_out.ok, "screenshot failed: {}", shot_out.content);
    assert_eq!(shot_out.attachments.len(), 1);
    assert_eq!(shot_out.attachments[0].kind, MediaKind::Image);
    assert_eq!(shot_out.attachments[0].mime, "image/png");
    assert_eq!(
        shot_out.attachments[0].source,
        format!("data:image/png;base64,{png_b64}")
    );

    cdp_srv.await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
