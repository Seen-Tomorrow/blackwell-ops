//! In-process Rust Tool trait & deterministic `ToolRegistry` (0 ms IPC).

pub mod browser_cdp;
pub mod cache;
pub mod digest;
#[allow(dead_code)]
pub mod digest_full;
pub mod doc_extract;
pub mod edit;
pub mod elevated;
pub mod exec;
pub mod fs;
pub mod interaction;
pub mod mcp_client;
pub mod mcp_stdio;
#[allow(dead_code)]
mod net_core;
pub mod plan;
pub mod schedule;
pub mod swarm;
pub mod symbols;
pub mod tasks;
pub mod web;
#[allow(dead_code)]
mod web_core;
#[allow(dead_code)]
pub mod win32_native;
#[allow(dead_code)]
mod win_core;
pub mod win_diag;
pub mod win_maint;

use crate::events::PlanStep;
use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::cache::{FileReadCache, ReadTracker};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanUpdatePayload {
    pub explanation: Option<String>,
    pub steps: Vec<PlanStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanHandoffPayload {
    pub plan: String,
    pub summary: String,
    pub target_role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanReviewRequestPayload {
    pub reason: String,
    pub status_report: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutput {
    pub ok: bool,
    pub content: String,
    pub diff: Option<String>,
    pub file_path: Option<String>,
    pub exit_code: Option<i32>,
    pub file_sha256_before: Option<String>,
    pub file_sha256_after: Option<String>,
    pub plan_update: Option<PlanUpdatePayload>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::llm::MediaAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_handoff: Option<PlanHandoffPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_review_request: Option<PlanReviewRequestPayload>,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            ok: true,
            content: content.into(),
            ..Default::default()
        }
    }

    pub fn err(content: impl Into<String>) -> Self {
        Self {
            ok: false,
            content: content.into(),
            ..Default::default()
        }
    }
}

pub struct ToolContext {
    pub workspace_root: PathBuf,
    pub policy: Arc<SecurityPolicy>,
    pub read_cache: Arc<FileReadCache>,
    pub read_tracker: Arc<ReadTracker>,
    /// Shared per-workspace incremental multi-language symbol index.
    pub symbol_index: Arc<symbols::SymbolIndex>,
    /// Optional bundled `bin/` directory containing `rg.exe` / `git`.
    pub bundled_bin_dir: Option<PathBuf>,
    /// Optional Brave Search API key for `web_search`.
    pub brave_api_key: Option<String>,
    /// Optional authenticated elevated worker for Windows Admin execution.
    pub elevated_executor: Option<Arc<dyn elevated::ElevatedToolExecutor>>,
    /// Optional per-session artifacts directory.
    pub artifacts_dir: Option<PathBuf>,
    /// Optional background task manager for async commands and daemons.
    pub tasks: Option<Arc<tasks::TaskManager>>,
    /// Optional structured user clarification gate (`ask_question`).
    pub interaction_gate: Option<Arc<dyn interaction::InteractionGate>>,
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn pack(&self) -> ToolPack;
    fn is_mutating(&self) -> bool;
    fn schema(&self) -> ToolSchema;

    /// Short human-readable summary for UI timeline cards & approval banners.
    fn summarize_call(&self, args: &Value) -> String {
        let raw = args.to_string();
        if raw.len() <= 140 {
            raw
        } else {
            format!("{}...", &raw[..digest::floor_char_boundary(&raw, 137)])
        }
    }

    /// Pre-execution typed security check (runs before `execute`).
    fn check_policy(&self, _args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), self.is_mutating()) {
            return PolicyDecision::Deny {
                reason: format!("Tool '{}' is disabled by active security policy", self.name()),
            };
        }
        if policy.is_planning_read_only()
            && (self.is_mutating()
                || matches!(
                    self.pack(),
                    ToolPack::Exec | ToolPack::Edit | ToolPack::WinAdmin | ToolPack::Browser
                ))
        {
            return PolicyDecision::Deny {
                reason: format!("Tool '{}' is disabled while in read-only Plan Mode", self.name()),
            };
        }
        PolicyDecision::Allow
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput>;
}

/// Deterministic, alphabetically ordered in-process tool registry.
/// Ordering tools via `BTreeMap` ensures identical JSON schema serialization
/// across every turn so `llama-server` KV prefix stays 100% cached.
#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds the core coding registry (`fs_batch`, `read_file`, `grep_search`,
    /// `edit_file`, `write_file`, `exec_batch`).
    pub fn with_core_coding_tools() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(fs::FsBatchTool));
        reg.register(Arc::new(fs::ReadFileTool));
        reg.register(Arc::new(fs::GrepSearchTool));
        reg.register(Arc::new(edit::EditFileTool));
        reg.register(Arc::new(edit::WriteFileTool));
        reg.register(Arc::new(exec::ExecBatchTool));
        reg
    }

    /// Builds the full standard registry (core coding + `win_diag_batch`,
    /// `win_maint`, `web_search`, `web_fetch`, `browser_cdp`). Visible schemas
    /// are filtered at runtime by `SecurityPolicy` pack toggles & `PolicyMode`
    /// (`ToolPack::Browser` defaults to OFF).
    pub fn with_standard_tools() -> Self {
        let mut reg = Self::with_core_coding_tools();
        reg.register(Arc::new(win_diag::WinDiagBatchTool));
        reg.register(Arc::new(win_maint::WinMaintTool));
        reg.register(Arc::new(web::WebSearchTool));
        reg.register(Arc::new(web::WebFetchTool));
        reg.register(Arc::new(browser_cdp::BrowserCdpTool::new()));
        reg
    }

    /// Returns a copy of this registry augmented with the root-only swarm tools
    /// (`spawn_agents`, `wait_agents`, `send_message`, `control_agent`).
    pub fn with_swarm_tools(&self, coordinator: Arc<crate::swarm::SwarmCoordinator>) -> Self {
        let mut next = self.clone();
        next.register(Arc::new(swarm::SpawnAgentsTool::new(coordinator.clone())));
        next.register(Arc::new(swarm::WaitAgentsTool::new(coordinator.clone())));
        next.register(Arc::new(swarm::SendMessageTool::new(coordinator.clone())));
        next.register(Arc::new(swarm::ControlAgentTool::new(coordinator)));
        next
    }

    /// Returns a copy of this registry augmented with the root-only planning and
    /// dual-model hand-off tools (`update_plan`, `exit_plan_mode`, `request_plan_review`).
    pub fn with_plan_tool(&self) -> Self {
        let mut next = self.clone();
        next.register(Arc::new(plan::UpdatePlanTool));
        next.register(Arc::new(plan::ExitPlanModeTool));
        next.register(Arc::new(plan::RequestPlanReviewTool));
        next
    }

    /// Returns a copy of this registry augmented with `manage_task` for
    /// inspecting, sending input to, and terminating background tasks/daemons.
    pub fn with_task_tool(&self) -> Self {
        let mut next = self.clone();
        next.register(Arc::new(tasks::ManageTaskTool));
        next
    }

    /// Returns a copy of this registry augmented with `ask_question` for
    /// structured mid-turn user clarification.
    pub fn with_interaction_tool(&self) -> Self {
        let mut next = self.clone();
        next.register(Arc::new(interaction::AskQuestionTool));
        next
    }

    /// Returns a copy of this registry augmented with `schedule` for
    /// persistent one-shot timers and 5-field cron automations.
    pub fn with_schedule_tool(
        &self,
        scheduler: Arc<crate::runtime::scheduler::AutomationScheduler>,
    ) -> Self {
        let mut next = self.clone();
        next.register(Arc::new(schedule::ScheduleTool::new(scheduler)));
        next
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    pub fn remove(&mut self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.remove(name)
    }

    pub fn remove_prefix(&mut self, prefix: &str) -> usize {
        let keys: Vec<String> = self
            .tools
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect();
        let count = keys.len();
        for key in keys {
            self.tools.remove(&key);
        }
        count
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn visible_schemas(&self, policy: &SecurityPolicy) -> Vec<ToolSchema> {
        self.tools
            .values()
            .filter(|t| policy.is_tool_visible(t.pack(), t.is_mutating()))
            .map(|t| t.schema())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WorkspacePolicy;
    use serde_json::json;

    struct DummyTool {
        name: String,
    }

    impl Tool for DummyTool {
        fn name(&self) -> &str {
            &self.name
        }

        fn pack(&self) -> ToolPack {
            ToolPack::Mcp
        }

        fn is_mutating(&self) -> bool {
            false
        }

        fn schema(&self) -> ToolSchema {
            ToolSchema {
                name: self.name.clone(),
                description: "dummy".into(),
                parameters: json!({ "type": "object" }),
            }
        }

        fn execute<'a>(
            &'a self,
            _args: Value,
            _ctx: &'a ToolContext,
            _cancel: CancellationToken,
        ) -> BoxFuture<'a, ToolOutput> {
            Box::pin(async { ToolOutput::ok("ok") })
        }
    }

    #[test]
    fn registry_supports_dynamic_names_remove_remove_prefix_and_alphabetical_order() {
        let tmp = std::env::temp_dir().join(format!("bw-agent-reg-{}", std::process::id()));
        let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None);
        let mut reg = ToolRegistry::new();
        for n in ["z_tool", "mcp_a_two", "mcp_a_one", "a_tool", "mcp_b_one"] {
            reg.register(Arc::new(DummyTool {
                name: n.to_string(),
            }));
        }

        let names: Vec<String> = reg
            .visible_schemas(&policy)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(
            names,
            vec!["a_tool", "mcp_a_one", "mcp_a_two", "mcp_b_one", "z_tool"]
        );

        assert!(reg.remove("z_tool").is_some());
        assert!(reg.remove("missing").is_none());
        assert_eq!(reg.remove_prefix("mcp_a_"), 2);
        assert_eq!(reg.remove_prefix("mcp_a_"), 0);

        let remaining: Vec<String> = reg
            .visible_schemas(&policy)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(remaining, vec!["a_tool", "mcp_b_one"]);
    }

    #[test]
    fn standard_registry_includes_browser_cdp_gated_by_browser_pack() {
        let tmp = std::env::temp_dir().join(format!("bw-agent-browser-pack-{}", std::process::id()));
        let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None);
        let reg = ToolRegistry::with_standard_tools();

        assert!(reg.get("browser_cdp").is_some());
        let default_names: Vec<String> = reg
            .visible_schemas(&policy)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!default_names.iter().any(|n| n == "browser_cdp"));

        let mut packs = policy.packs();
        packs.browser = true;
        policy.set_packs(packs);
        let enabled_names: Vec<String> = reg
            .visible_schemas(&policy)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(enabled_names.iter().any(|n| n == "browser_cdp"));
    }
}
