//! Root-level tool for managing persistent one-shot timers and 5-field cron
//! automations (`schedule`).

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, PolicyMode, SecurityPolicy, ToolPack};
use crate::runtime::scheduler::{AutomationScheduler, SchedulePolicyMode};
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub struct ScheduleTool {
    scheduler: Arc<AutomationScheduler>,
}

impl ScheduleTool {
    pub fn new(scheduler: Arc<AutomationScheduler>) -> Self {
        Self { scheduler }
    }
}

impl Tool for ScheduleTool {
    fn name(&self) -> &str {
        "schedule"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        // `list` is read-only; mutating actions (`create`, `toggle`, `delete`)
        // are enforced inside `check_policy`.
        false
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), false) {
            return PolicyDecision::Deny {
                reason: format!("Tool '{}' is disabled by active security policy", self.name()),
            };
        }

        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();

        if action == "list" {
            return PolicyDecision::Allow;
        }

        if policy.mode() == PolicyMode::ReadOnly {
            return PolicyDecision::Deny {
                reason: "Tool 'schedule' mutating actions are disabled in ReadOnly mode".into(),
            };
        }

        if policy.is_planning_read_only() {
            return PolicyDecision::Deny {
                reason: "Tool 'schedule' mutating actions are disabled while in read-only Plan Mode".into(),
            };
        }

        PolicyDecision::Allow
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Create, list, toggle, or delete persistent scheduled automations (one-shot timers via duration_seconds or recurring 5-field cron via cron_expression). Unattended runs strictly default to readonly/block policy modes.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["create", "list", "toggle", "delete"],
                        "description": "Action to perform on automations"
                    },
                    "id": {
                        "type": "string",
                        "description": "Schedule ID (required for toggle and delete)"
                    },
                    "enabled": {
                        "type": "boolean",
                        "description": "Target enabled state (required for toggle)"
                    },
                    "name": {
                        "type": "string",
                        "description": "Human-readable schedule name (required for create)"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Prompt text to execute when triggered (required for create)"
                    },
                    "duration_seconds": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "One-shot delay in seconds (mutually exclusive with cron_expression)"
                    },
                    "cron_expression": {
                        "type": "string",
                        "description": "5-field cron expression 'minute hour dom month dow' (mutually exclusive with duration_seconds)"
                    },
                    "max_iterations": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum run count for cron schedules"
                    },
                    "policy_mode": {
                        "type": "string",
                        "enum": ["readonly", "block"],
                        "description": "Unattended execution policy mode (default: readonly)"
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        match action {
            "create" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or("unnamed");
                format!("schedule create '{name}'")
            }
            "toggle" => {
                let id = args.get("id").and_then(Value::as_str).unwrap_or("?");
                let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                format!("schedule toggle '{id}' -> {enabled}")
            }
            "delete" => {
                let id = args.get("id").and_then(Value::as_str).unwrap_or("?");
                format!("schedule delete '{id}'")
            }
            _ => format!("schedule {action}"),
        }
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { run_schedule_action(&self.scheduler, &args) })
    }
}

fn run_schedule_action(scheduler: &AutomationScheduler, args: &Value) -> ToolOutput {
    let Some(action) = args
        .get("action")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    else {
        return ToolOutput::err("Missing required string parameter 'action'");
    };

    match action.as_str() {
        "list" => {
            let entries = scheduler.list();
            match serde_json::to_string_pretty(&json!({ "schedules": entries })) {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(format!("Failed to serialize schedules: {e}")),
            }
        }
        "create" => run_create(scheduler, args),
        "toggle" => {
            let Some(id) = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ToolOutput::err("Missing required non-empty string parameter 'id'");
            };
            let Some(enabled) = args.get("enabled").and_then(Value::as_bool) else {
                return ToolOutput::err("Missing required boolean parameter 'enabled'");
            };
            match scheduler.toggle(id, enabled) {
                Ok(entry) => match serde_json::to_string_pretty(&entry) {
                    Ok(text) => ToolOutput::ok(text),
                    Err(e) => ToolOutput::err(format!("Failed to serialize schedule: {e}")),
                },
                Err(e) => ToolOutput::err(e),
            }
        }
        "delete" => {
            let Some(id) = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ToolOutput::err("Missing required non-empty string parameter 'id'");
            };
            match scheduler.delete(id) {
                Ok(deleted) => match serde_json::to_string_pretty(&json!({
                    "id": id,
                    "deleted": deleted
                })) {
                    Ok(text) => ToolOutput::ok(text),
                    Err(e) => ToolOutput::err(format!("Failed to serialize result: {e}")),
                },
                Err(e) => ToolOutput::err(e),
            }
        }
        other => ToolOutput::err(format!(
            "Unknown schedule action '{other}': expected one of create, list, toggle, delete"
        )),
    }
}

fn run_create(scheduler: &AutomationScheduler, args: &Value) -> ToolOutput {
    let name = match args
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) => v.to_string(),
        None => return ToolOutput::err("Missing required non-empty string parameter 'name'"),
    };
    let prompt = match args
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) => v.to_string(),
        None => return ToolOutput::err("Missing required non-empty string parameter 'prompt'"),
    };

    let duration_raw = args.get("duration_seconds").filter(|v| !v.is_null());
    let cron_raw = args.get("cron_expression").filter(|v| !v.is_null());

    match (duration_raw, cron_raw) {
        (Some(_), Some(_)) => {
            return ToolOutput::err(
                "Specify exactly one of 'duration_seconds' or 'cron_expression', not both",
            );
        }
        (None, None) => {
            return ToolOutput::err(
                "Must specify either 'duration_seconds' (one-shot) or 'cron_expression' (recurring)",
            );
        }
        _ => {}
    }

    let policy_mode = match args.get("policy_mode").filter(|v| !v.is_null()) {
        None => SchedulePolicyMode::ReadOnly,
        Some(v) => match v.as_str() {
            Some(s) => match SchedulePolicyMode::parse(s) {
                Ok(m) => m,
                Err(e) => return ToolOutput::err(e),
            },
            None => return ToolOutput::err("'policy_mode' must be a string ('readonly' or 'block')"),
        },
    };

    let max_iterations = match args.get("max_iterations").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => match v.as_u64() {
            Some(n) => match u32::try_from(n) {
                Ok(max) if max >= 1 => Some(max),
                _ => return ToolOutput::err("'max_iterations' must be an integer >= 1"),
            },
            None => return ToolOutput::err("'max_iterations' must be a positive integer"),
        },
    };

    let result = if let Some(dur_val) = duration_raw {
        let Some(duration_seconds) = dur_val.as_u64() else {
            return ToolOutput::err("'duration_seconds' must be a positive integer");
        };
        if max_iterations.is_some() {
            return ToolOutput::err(
                "'max_iterations' is only valid with 'cron_expression', not 'duration_seconds'",
            );
        }
        scheduler.add_one_shot(name, prompt, duration_seconds, policy_mode)
    } else {
        let Some(expr) = cron_raw
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolOutput::err("'cron_expression' must be a non-empty string");
        };
        scheduler.add_cron(name, prompt, expr.to_string(), max_iterations, policy_mode)
    };

    match result {
        Ok(entry) => match serde_json::to_string_pretty(&entry) {
            Ok(text) => ToolOutput::ok(text),
            Err(e) => ToolOutput::err(format!("Failed to serialize created schedule: {e}")),
        },
        Err(e) => ToolOutput::err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WorkspacePolicy;
    use crate::runtime::scheduler::ScheduleTriggerFn;
    use crate::tools::cache::{FileReadCache, ReadTracker};
    use crate::tools::symbols::SymbolIndex;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_ctx(root: &PathBuf) -> ToolContext {
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(root), None));
        ToolContext {
            workspace_root: root.clone(),
            policy,
            read_cache: Arc::new(FileReadCache::default()),
            read_tracker: Arc::new(ReadTracker::default()),
            symbol_index: Arc::new(SymbolIndex::new()),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: None,
        }
    }

    fn make_tool(label: &str) -> (ScheduleTool, PathBuf) {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bw-agent-sched-tool-{label}-{}-{seq}",
            std::process::id()
        ));
        let store_path = dir.join("automations.json");
        let trigger: ScheduleTriggerFn = Arc::new(|_, _| Box::pin(async { Ok("ok".into()) }));
        let scheduler = Arc::new(AutomationScheduler::new(store_path, trigger));
        (ScheduleTool::new(scheduler), dir)
    }

    #[test]
    fn policy_allows_list_and_denies_mutations_in_readonly_and_planning() {
        let (tool, dir) = make_tool("policy");
        let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None);

        // ReadOnly mode
        policy.set_mode(PolicyMode::ReadOnly);
        assert_eq!(
            tool.check_policy(&json!({ "action": "list" }), &policy),
            PolicyDecision::Allow
        );
        for action in ["create", "toggle", "delete"] {
            assert!(
                matches!(
                    tool.check_policy(&json!({ "action": action }), &policy),
                    PolicyDecision::Deny { .. }
                ),
                "expected {action} to be denied in ReadOnly mode"
            );
        }

        // Planning read-only mode
        policy.set_mode(PolicyMode::Allow);
        policy.set_planning_read_only(true);
        assert_eq!(
            tool.check_policy(&json!({ "action": "list" }), &policy),
            PolicyDecision::Allow
        );
        for action in ["create", "toggle", "delete"] {
            assert!(
                matches!(
                    tool.check_policy(&json!({ "action": action }), &policy),
                    PolicyDecision::Deny { .. }
                ),
                "expected {action} to be denied in planning_read_only mode"
            );
        }

        // Normal mode allows mutations
        policy.set_planning_read_only(false);
        for action in ["list", "create", "toggle", "delete"] {
            assert_eq!(
                tool.check_policy(&json!({ "action": action }), &policy),
                PolicyDecision::Allow
            );
        }

        assert_eq!(tool.name(), "schedule");
        assert_eq!(tool.pack(), ToolPack::Fs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn schedule_tool_crud_and_xor_validation() {
        let (tool, dir) = make_tool("crud");
        let ctx = make_ctx(&dir);
        let cancel = CancellationToken::new();

        // XOR validation: neither and both rejected
        let neither = tool
            .execute(
                json!({ "action": "create", "name": "bad", "prompt": "noop" }),
                &ctx,
                cancel.clone(),
            )
            .await;
        assert!(!neither.ok);

        let both = tool
            .execute(
                json!({
                    "action": "create",
                    "name": "bad",
                    "prompt": "noop",
                    "duration_seconds": 30,
                    "cron_expression": "* * * * *"
                }),
                &ctx,
                cancel.clone(),
            )
            .await;
        assert!(!both.ok);

        // Unattended policy rejects "allow"
        let bad_policy = tool
            .execute(
                json!({
                    "action": "create",
                    "name": "bad-policy",
                    "prompt": "noop",
                    "duration_seconds": 30,
                    "policy_mode": "allow"
                }),
                &ctx,
                cancel.clone(),
            )
            .await;
        assert!(!bad_policy.ok);

        // Create one-shot
        let created = tool
            .execute(
                json!({
                    "action": "create",
                    "name": "reminder",
                    "prompt": "check logs",
                    "duration_seconds": 60
                }),
                &ctx,
                cancel.clone(),
            )
            .await;
        assert!(created.ok, "create failed: {}", created.content);
        let created_json: Value = serde_json::from_str(&created.content).unwrap();
        let id = created_json["id"].as_str().unwrap().to_string();
        assert_eq!(created_json["policyMode"], "readonly");

        // List
        let listed = tool
            .execute(json!({ "action": "list" }), &ctx, cancel.clone())
            .await;
        assert!(listed.ok);
        let list_json: Value = serde_json::from_str(&listed.content).unwrap();
        assert_eq!(list_json["schedules"].as_array().unwrap().len(), 1);

        // Toggle
        let toggled = tool
            .execute(
                json!({ "action": "toggle", "id": id, "enabled": false }),
                &ctx,
                cancel.clone(),
            )
            .await;
        assert!(toggled.ok);
        let toggled_json: Value = serde_json::from_str(&toggled.content).unwrap();
        assert_eq!(toggled_json["enabled"], false);

        // Delete
        let deleted = tool
            .execute(
                json!({ "action": "delete", "id": id }),
                &ctx,
                cancel.clone(),
            )
            .await;
        assert!(deleted.ok);
        let deleted_json: Value = serde_json::from_str(&deleted.content).unwrap();
        assert_eq!(deleted_json["deleted"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
