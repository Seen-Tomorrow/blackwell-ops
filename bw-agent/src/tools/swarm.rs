//! Root-only native swarm orchestration tools:
//! - `spawn_agents`: fan out 1..N typed subagents in 1 turn on sticky physical slots
//! - `wait_agents`: await structured `SubagentReport`s (`all` or `any`)
//! - `send_message`: continue an idle/finished subagent's conversation with retained state
//! - `control_agent`: inspect status, cancel, or clean up isolated worktrees

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::ToolPack;
use crate::swarm::{SpawnAgentSpec, SwarmCoordinator};
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const MAX_SPAWN_BATCH: usize = 16;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 300_000;

pub struct SpawnAgentsTool {
    coordinator: Arc<SwarmCoordinator>,
}

impl SpawnAgentsTool {
    pub fn new(coordinator: Arc<SwarmCoordinator>) -> Self {
        Self { coordinator }
    }
}

impl Tool for SpawnAgentsTool {
    fn name(&self) -> &str {
        "spawn_agents"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Swarm
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Spawn 1 to 16 parallel typed subagents ('explorer' read-only, 'worker' edit/exec on WORKER pool, 'specialist' on BRAIN spare slots). Each subagent reserves a sticky physical llama-server slot until finished; excess spawns queue cleanly with zero KV eviction. Call wait_agents to collect structured reports.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agents": {
                        "type": "array",
                        "description": "1 to 16 subagents to launch in parallel",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string", "description": "Short descriptive nickname (e.g. 'parser-fix', 'test-audit')" },
                                "role": { "type": "string", "enum": ["explorer", "worker", "specialist"], "description": "Least-privilege role and seat affinity (default 'explorer' read-only; pass 'worker' for edit/exec)" },
                                "task": { "type": "string", "description": "Clear, self-contained task brief and completion criteria" },
                                "files": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Optional list of workspace-relative focus file paths"
                                },
                                "reasoning_effort": { "type": "string", "description": "Optional reasoning effort level override if supported by target seat" },
                                "workspace": {
                                    "type": "string",
                                    "enum": ["inherit", "worktree"],
                                    "description": "Workspace isolation mode: 'inherit' shares the root workspace (default); 'worktree' runs in an isolated detached git worktree"
                                }
                            },
                            "required": ["task"]
                        }
                    }
                },
                "required": ["agents"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let n = args
            .get("agents")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        format!("spawn {n} subagent{}", if n == 1 { "" } else { "s" })
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let coord = self.coordinator.clone();
        Box::pin(async move {
            let Some(arr) = args.get("agents").and_then(Value::as_array) else {
                return ToolOutput::err("Missing required array parameter 'agents'");
            };
            if arr.is_empty() || arr.len() > MAX_SPAWN_BATCH {
                return ToolOutput::err(format!(
                    "'agents' must contain between 1 and {MAX_SPAWN_BATCH} items"
                ));
            }
            let mut specs = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                match serde_json::from_value::<SpawnAgentSpec>(item.clone()) {
                    Ok(s) if !s.task.trim().is_empty() => specs.push(s),
                    Ok(_) => return ToolOutput::err(format!("agents[{idx}].task cannot be empty")),
                    Err(e) => return ToolOutput::err(format!("Invalid agents[{idx}]: {e}")),
                }
            }
            let turn_id = format!("swarm-{}", chrono::Utc::now().timestamp_millis());
            let handles = coord.spawn_batch(turn_id, specs);
            let payload = json!({
                "spawned": handles,
                "slotCapacity": coord.capacity(),
            });
            ToolOutput::ok(serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string()))
        })
    }
}

pub struct WaitAgentsTool {
    coordinator: Arc<SwarmCoordinator>,
}

impl WaitAgentsTool {
    pub fn new(coordinator: Arc<SwarmCoordinator>) -> Self {
        Self { coordinator }
    }
}

impl Tool for WaitAgentsTool {
    fn name(&self) -> &str {
        "wait_agents"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Swarm
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Wait for spawned subagents to finish and return their structured reports (summary, files_modified, commands_run, token usage, elapsed_ms).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Specific subagent IDs to wait for (omit or pass [] to collect only undelivered/pending subagents without replaying earlier waves)"
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["all", "any"],
                        "description": "Wait for 'all' listed subagents (default) or return as soon as 'any' finishes"
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1000,
                        "maximum": 600000,
                        "description": "Maximum wait duration in milliseconds (default 300000)"
                    }
                }
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("all");
        let n = args
            .get("agent_ids")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if n == 0 {
            format!("wait {mode} subagents")
        } else {
            format!("wait {mode} ({n} agents)")
        }
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let coord = self.coordinator.clone();
        Box::pin(async move {
            let agent_ids: Vec<String> = args
                .get("agent_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let wait_any = args
                .get("mode")
                .and_then(Value::as_str)
                .is_some_and(|m| m.eq_ignore_ascii_case("any"));
            let timeout = Duration::from_millis(
                args.get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
                    .clamp(1_000, 600_000),
            );
            match coord.wait(agent_ids, wait_any, timeout, cancel).await {
                Ok(reports) => {
                    let payload = json!({
                        "reports": reports,
                        "slotCapacity": coord.capacity(),
                    });
                    ToolOutput::ok(
                        serde_json::to_string_pretty(&payload)
                            .unwrap_or_else(|_| payload.to_string()),
                    )
                }
                Err(e) => ToolOutput::err(e),
            }
        })
    }
}

pub struct SendMessageTool {
    coordinator: Arc<SwarmCoordinator>,
}

impl SendMessageTool {
    pub fn new(coordinator: Arc<SwarmCoordinator>) -> Self {
        Self { coordinator }
    }
}

impl Tool for SendMessageTool {
    fn name(&self) -> &str {
        "send_message"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Swarm
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Send a follow-up message to an idle/finished subagent to continue its retained conversation with full prior context. Re-acquires a slot lease for the turn and releases it on completion.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent_id": {
                        "type": "string",
                        "description": "ID of an idle/finished subagent returned by spawn_agents"
                    },
                    "message": {
                        "type": "string",
                        "description": "Follow-up prompt or instruction for the subagent"
                    }
                },
                "required": ["agent_id", "message"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let id = args.get("agent_id").and_then(Value::as_str).unwrap_or("?");
        format!("message {id}")
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let coord = self.coordinator.clone();
        Box::pin(async move {
            let Some(agent_id) = args
                .get("agent_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ToolOutput::err("Missing required non-empty parameter 'agent_id'");
            };
            let Some(message) = args
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ToolOutput::err("Missing required non-empty parameter 'message'");
            };
            match coord
                .send_message(agent_id, message.to_string(), cancel)
                .await
            {
                Ok(report) => {
                    let payload = json!({
                        "report": report,
                        "slotCapacity": coord.capacity(),
                    });
                    ToolOutput::ok(
                        serde_json::to_string_pretty(&payload)
                            .unwrap_or_else(|_| payload.to_string()),
                    )
                }
                Err(e) => ToolOutput::err(e),
            }
        })
    }
}

pub struct ControlAgentTool {
    coordinator: Arc<SwarmCoordinator>,
}

impl ControlAgentTool {
    pub fn new(coordinator: Arc<SwarmCoordinator>) -> Self {
        Self { coordinator }
    }
}

impl Tool for ControlAgentTool {
    fn name(&self) -> &str {
        "control_agent"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Swarm
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Inspect live subagent & physical slot pool status ('status'), cancel one subagent ('cancel'), cancel all running/queued subagents ('cancel_all'), remove one agent's isolated git worktree ('cleanup'), or remove all idle worktrees ('cleanup_worktrees').".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "cancel", "cancel_all", "cleanup", "cleanup_worktrees"] },
                    "agent_id": { "type": "string", "description": "Target subagent ID (required for 'cancel'/'cleanup', optional for 'status')" }
                },
                "required": ["action"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("status");
        let id = args.get("agent_id").and_then(Value::as_str).unwrap_or("all");
        format!("{action} {id}")
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let coord = self.coordinator.clone();
        Box::pin(async move {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("status");
            let agent_id = args.get("agent_id").and_then(Value::as_str);
            match action {
                "status" => {
                    let v = coord.status_of(agent_id);
                    ToolOutput::ok(
                        serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string()),
                    )
                }
                "cancel" => {
                    let Some(id) = agent_id.filter(|s| !s.trim().is_empty()) else {
                        return ToolOutput::err("Missing required 'agent_id' for action='cancel'");
                    };
                    match coord.cancel_agent(id) {
                        Ok(res) => ToolOutput::ok(
                            serde_json::to_string_pretty(&res)
                                .unwrap_or_else(|_| res.message.clone()),
                        ),
                        Err(e) => ToolOutput::err(e),
                    }
                }
                "cancel_all" => {
                    let n = coord.cancel_all();
                    ToolOutput::ok(format!("Cancelled {n} active/queued subagent(s)"))
                }
                "cleanup" => {
                    let Some(id) = agent_id.filter(|s| !s.trim().is_empty()) else {
                        return ToolOutput::err("Missing required 'agent_id' for action='cleanup'");
                    };
                    match coord.cleanup_agent_worktree(id) {
                        Ok(msg) => ToolOutput::ok(msg),
                        Err(e) => ToolOutput::err(e),
                    }
                }
                "cleanup_worktrees" => {
                    let n = coord.cleanup_worktrees();
                    ToolOutput::ok(format!("Removed {n} isolated worktree(s)"))
                }
                other => ToolOutput::err(format!("Unsupported action '{other}'")),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{LlmError, LlmEvent, LlmEventStream, LlmRequest, ModelCaps, ModelClient};
    use crate::policy::{AutoDenyGate, PolicyMode, SecurityPolicy, WorkspacePolicy};
    use crate::swarm::{SeatSpec, SlotLeasePool, SwarmMode};
    use crate::tools::cache::{FileReadCache, ReadTracker};
    use crate::tools::ToolRegistry;
    use std::collections::HashMap;

    struct EchoMockClient;

    impl ModelClient for EchoMockClient {
        fn capabilities(&self) -> ModelCaps {
            ModelCaps {
                max_ctx: 32_768,
                ..Default::default()
            }
        }

        fn complete_stream<'a>(
            &'a self,
            _req: LlmRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'a, Result<LlmEventStream, LlmError>> {
            let stream = futures_util::stream::iter([
                Ok(LlmEvent::TextDelta("pong".into())),
                Ok(LlmEvent::Done {
                    finish_reason: Some("stop".into()),
                }),
            ]);
            Box::pin(async move { Ok(Box::pin(stream) as LlmEventStream) })
        }

        fn cancel_slot<'a>(&'a self, _slot_id: i32) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    fn make_coord_and_ctx() -> (Arc<SwarmCoordinator>, ToolContext) {
        let ws = std::env::temp_dir().join(format!("bw-agent-swarm-tool-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let pool = Arc::new(SlotLeasePool::new(
            vec![SeatSpec {
                seat_id: "seat:1".into(),
                alias: "WORKER".into(),
                role: "worker".into(),
                port: 0,
                model_name: "mock".into(),
                parallel: 1,
                slot_ctx: 32_768,
                reasoning_levels: vec![],
                vision: false,
                video: false,
                audio: false,
            }],
            SwarmMode::WorkerPool,
        ));
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&ws), None));
        let coord = Arc::new(SwarmCoordinator::new(
            "sess-tool".into(),
            ws.clone(),
            pool,
            Arc::new(|_| Ok(Arc::new(EchoMockClient) as Arc<dyn ModelClient>)),
            Arc::new(ToolRegistry::new()),
            policy.clone(),
            Arc::new(AutoDenyGate),
            None,
            Arc::new(FileReadCache::new()),
            None,
            None,
            None,
            None,
            None,
            Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            Arc::new(|_| {}),
            CancellationToken::new(),
        ));
        let ctx = ToolContext {
            workspace_root: ws,
            policy,
            read_cache: Arc::new(FileReadCache::new()),
            read_tracker: Arc::new(ReadTracker::new()),
            symbol_index: crate::tools::symbols::SymbolIndex::shared(),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: None,
        };
        (coord, ctx)
    }

    #[tokio::test]
    async fn send_message_tool_and_spawn_workspace_schema_work() {
        let (coord, ctx) = make_coord_and_ctx();
        let spawn = SpawnAgentsTool::new(coord.clone());
        let schema = spawn.schema();
        assert!(schema.parameters["properties"]["agents"]["items"]["properties"]["workspace"].is_object());

        let send = SendMessageTool::new(coord.clone());
        assert_eq!(send.name(), "send_message");
        assert_eq!(send.pack(), ToolPack::Swarm);
        assert!(!send.is_mutating());

        // Policy blocks send_message when swarm pack is disabled.
        let mut packs = ctx.policy.packs();
        packs.swarm = false;
        ctx.policy.set_packs(packs);
        assert!(matches!(
            send.check_policy(&json!({}), &ctx.policy),
            crate::policy::PolicyDecision::Deny { .. }
        ));
        let mut packs = ctx.policy.packs();
        packs.swarm = true;
        ctx.policy.set_packs(packs);
        ctx.policy.set_mode(PolicyMode::Ask);
        assert_eq!(
            send.check_policy(&json!({}), &ctx.policy),
            crate::policy::PolicyDecision::Allow
        );

        // Spawn and wait, then continue via SendMessageTool.
        let out = spawn
            .execute(
                json!({ "agents": [{ "name": "ping", "task": "hello", "workspace": "inherit" }] }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.ok, "{}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let agent_id = parsed["spawned"][0]["agentId"].as_str().unwrap().to_string();

        let _ = coord
            .wait(vec![agent_id.clone()], false, Duration::from_secs(5), CancellationToken::new())
            .await
            .unwrap();

        let bad = send
            .execute(json!({ "agent_id": agent_id, "message": "   " }), &ctx, CancellationToken::new())
            .await;
        assert!(!bad.ok);

        let reply = send
            .execute(
                json!({ "agent_id": agent_id, "message": "ping again" }),
                &ctx,
                CancellationToken::new(),
            )
            .await;
        assert!(reply.ok, "{}", reply.content);
        let rep_json: Value = serde_json::from_str(&reply.content).unwrap();
        assert_eq!(rep_json["report"]["summary"], "pong");

        let _ = std::fs::remove_dir_all(&ctx.workspace_root);
    }
}
