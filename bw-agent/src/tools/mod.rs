//! In-process Rust Tool trait & deterministic `ToolRegistry` (0 ms IPC).

pub mod cache;
pub mod digest;
#[allow(dead_code)]
pub mod digest_full;
pub mod edit;
pub mod elevated;
pub mod exec;
pub mod fs;
pub mod mcp_client;
#[allow(dead_code)]
mod net_core;
pub mod plan;
pub mod swarm;
pub mod symbols;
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
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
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
    tools: BTreeMap<&'static str, Arc<dyn Tool>>,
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
    /// `win_maint`, `web_search`, `web_fetch`). Visible schemas are filtered at
    /// runtime by `SecurityPolicy` pack toggles & `PolicyMode`.
    pub fn with_standard_tools() -> Self {
        let mut reg = Self::with_core_coding_tools();
        reg.register(Arc::new(win_diag::WinDiagBatchTool));
        reg.register(Arc::new(win_maint::WinMaintTool));
        reg.register(Arc::new(web::WebSearchTool));
        reg.register(Arc::new(web::WebFetchTool));
        reg
    }

    /// Returns a copy of this registry augmented with the root-only swarm tools
    /// (`spawn_agents`, `wait_agents`, `control_agent`).
    pub fn with_swarm_tools(&self, coordinator: Arc<crate::swarm::SwarmCoordinator>) -> Self {
        let mut next = self.clone();
        next.register(Arc::new(swarm::SpawnAgentsTool::new(coordinator.clone())));
        next.register(Arc::new(swarm::WaitAgentsTool::new(coordinator.clone())));
        next.register(Arc::new(swarm::ControlAgentTool::new(coordinator)));
        next
    }

    /// Returns a copy of this registry augmented with the root-only `update_plan` tool.
    pub fn with_plan_tool(&self) -> Self {
        let mut next = self.clone();
        next.register(Arc::new(plan::UpdatePlanTool));
        next
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name(), tool);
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
