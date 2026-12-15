//! Root-only native swarm orchestration tools:
//! - `spawn_agents`: fan out 1..N typed subagents in 1 turn on sticky physical slots
//! - `wait_agents`: await structured `SubagentReport`s (`all` or `any`)
//! - `control_agent`: inspect status or cancel a running subagent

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
    fn name(&self) -> &'static str {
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
                                "role": { "type": "string", "enum": ["explorer", "worker", "specialist"], "description": "Least-privilege role and seat affinity (default 'worker')" },
                                "task": { "type": "string", "description": "Clear, self-contained task brief and completion criteria" },
                                "files": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Optional list of workspace-relative focus file paths"
                                },
                                "reasoning_effort": { "type": "string", "description": "Optional reasoning effort level override if supported by target seat" }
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
    fn name(&self) -> &'static str {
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
                        "description": "Specific subagent IDs to wait for (omit or pass [] to wait for all active subagents)"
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

pub struct ControlAgentTool {
    coordinator: Arc<SwarmCoordinator>,
}

impl ControlAgentTool {
    pub fn new(coordinator: Arc<SwarmCoordinator>) -> Self {
        Self { coordinator }
    }
}

impl Tool for ControlAgentTool {
    fn name(&self) -> &'static str {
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
            description: "Inspect live subagent & physical slot pool status ('status'), cancel one subagent ('cancel'), or cancel all running/queued subagents ('cancel_all').".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "cancel", "cancel_all"] },
                    "agent_id": { "type": "string", "description": "Target subagent ID (required for 'cancel', optional for 'status')" }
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
                        Ok(msg) => ToolOutput::ok(msg),
                        Err(e) => ToolOutput::err(e),
                    }
                }
                "cancel_all" => {
                    let n = coord.cancel_all();
                    ToolOutput::ok(format!("Cancelled {n} active/queued subagent(s)"))
                }
                other => ToolOutput::err(format!("Unsupported action '{other}'")),
            }
        })
    }
}
