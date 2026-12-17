//! Lightweight in-process `update_plan` / todo checklist tool (0 ms IPC).
//!
//! Keeps local models anchored across long multi-step coding or diagnostic
//! tasks and streams live checklist updates to the host UI via
//! `AgentEvent::PlanUpdated`. Registered on the root agent only so worker
//! subagent schemas stay minimal.

use crate::events::{PlanStep, PlanStepStatus};
use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::{PlanUpdatePayload, Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

const MAX_PLAN_STEPS: usize = 12;

pub struct UpdatePlanTool;

fn parse_status(raw: &str) -> PlanStepStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "in_progress" | "in-progress" | "inprogress" | "active" | "running" | "wip" => {
            PlanStepStatus::InProgress
        }
        "completed" | "complete" | "done" | "finished" | "passed" | "ok" => {
            PlanStepStatus::Completed
        }
        "blocked" | "failed" | "skipped" | "error" => PlanStepStatus::Blocked,
        _ => PlanStepStatus::Pending,
    }
}

impl Tool for UpdatePlanTool {
    fn name(&self) -> &'static str {
        "update_plan"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn check_policy(&self, _args: &Value, _policy: &SecurityPolicy) -> PolicyDecision {
        // Planning/checklist tracking is pure state and always safe (even in RO mode).
        PolicyDecision::Allow
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Create or replace the live task checklist (1-12 steps) shown to the user. Use on multi-step tasks (3+ steps) to stay organized and mark steps in_progress/completed as you verify them. Always send the full ordered list.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "explanation": {
                        "type": "string",
                        "description": "Optional brief note explaining what changed in the plan"
                    },
                    "steps": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 12,
                        "description": "Full ordered list of plan steps",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string", "description": "Short imperative step title (2-8 words)" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed", "blocked"] }
                            },
                            "required": ["title", "status"]
                        }
                    }
                },
                "required": ["steps"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let Some(arr) = args.get("steps").and_then(Value::as_array) else {
            return "update_plan".into();
        };
        let done = arr
            .iter()
            .filter(|s| {
                s.get("status")
                    .and_then(Value::as_str)
                    .map(parse_status)
                    == Some(PlanStepStatus::Completed)
            })
            .count();
        format!("{done}/{} completed", arr.len())
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { run_update_plan(&args) })
    }
}

fn run_update_plan(args: &Value) -> ToolOutput {
    let Some(raw_steps) = args.get("steps").and_then(Value::as_array) else {
        return ToolOutput::err("Missing required array parameter 'steps'");
    };
    if raw_steps.is_empty() {
        return ToolOutput::err("'steps' must contain at least 1 step");
    }
    if raw_steps.len() > MAX_PLAN_STEPS {
        return ToolOutput::err(format!(
            "'steps' exceeds maximum of {MAX_PLAN_STEPS} items — group smaller tasks together"
        ));
    }

    let explanation = args
        .get("explanation")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut steps = Vec::with_capacity(raw_steps.len());
    for (idx, item) in raw_steps.iter().enumerate() {
        // Accept `title` (canonical) or `step` (common model synonym) so models never trip.
        let title = item
            .get("title")
            .or_else(|| item.get("step"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(title) = title else {
            return ToolOutput::err(format!("steps[{idx}] missing non-empty string 'title'"));
        };
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .map(parse_status)
            .unwrap_or(PlanStepStatus::Pending);
        steps.push(PlanStep {
            title: title.to_string(),
            status,
        });
    }

    let done = steps
        .iter()
        .filter(|s| s.status == PlanStepStatus::Completed)
        .count();
    let mut lines = Vec::with_capacity(steps.len() + 2);
    lines.push(format!("Plan updated ({done}/{} completed):", steps.len()));
    for s in &steps {
        let mark = match s.status {
            PlanStepStatus::Completed => "[x]",
            PlanStepStatus::InProgress => "[>]",
            PlanStepStatus::Blocked => "[!]",
            PlanStepStatus::Pending => "[ ]",
        };
        lines.push(format!("  {mark} {}", s.title));
    }

    ToolOutput {
        ok: true,
        content: lines.join("\n"),
        plan_update: Some(PlanUpdatePayload { explanation, steps }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_plan_normalizes_statuses_and_emits_payload() {
        let out = run_update_plan(&json!({
            "explanation": "Finished step 1",
            "steps": [
                { "title": "Inspect codebase", "status": "done" },
                { "step": "Implement fix", "status": "in_progress" },
                { "title": "Run cargo test", "status": "pending" }
            ]
        }));
        assert!(out.ok, "expected ok: {}", out.content);
        let payload = out.plan_update.expect("plan_update payload");
        assert_eq!(payload.explanation.as_deref(), Some("Finished step 1"));
        assert_eq!(payload.steps.len(), 3);
        assert_eq!(payload.steps[0].status, PlanStepStatus::Completed);
        assert_eq!(payload.steps[1].status, PlanStepStatus::InProgress);
        assert_eq!(payload.steps[1].title, "Implement fix");
        assert_eq!(payload.steps[2].status, PlanStepStatus::Pending);
        assert!(out.content.contains("1/3 completed"));
    }

    #[test]
    fn update_plan_rejects_empty_or_oversized_lists() {
        assert!(!run_update_plan(&json!({ "steps": [] })).ok);
        let too_many: Vec<Value> = (0..13)
            .map(|i| json!({ "title": format!("Step {i}"), "status": "pending" }))
            .collect();
        assert!(!run_update_plan(&json!({ "steps": too_many })).ok);
    }
}
