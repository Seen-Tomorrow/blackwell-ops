//! Lightweight in-process planning and dual-model Plan -> Execute hand-off tools
//! (`update_plan`, `exit_plan_mode`, `request_plan_review`).
//!
//! Registered on the root agent only so worker subagent schemas stay minimal.

use crate::events::{PlanStep, PlanStepStatus};
use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::{
    digest, PlanHandoffPayload, PlanReviewRequestPayload, PlanUpdatePayload, Tool, ToolContext,
    ToolOutput,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

const MAX_PLAN_STEPS: usize = 12;

fn truncate_summary(text: &str, fallback: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    if trimmed.len() <= 140 {
        trimmed.to_string()
    } else {
        format!("{}...", &trimmed[..digest::floor_char_boundary(trimmed, 137)])
    }
}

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
    fn name(&self) -> &str {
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

/// Root-only tool invoked by `BRAIN` in read-only Plan Mode to submit an
/// executable plan and request hand-off to `WORKER`.
pub struct ExitPlanModeTool;

impl Tool for ExitPlanModeTool {
    fn name(&self) -> &str {
        "exit_plan_mode"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn check_policy(&self, _args: &Value, _policy: &SecurityPolicy) -> PolicyDecision {
        // Hand-off signaling is pure control flow and must stay allowed in ReadOnly and Planning modes.
        PolicyDecision::Allow
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Submit a finished executable plan from read-only Plan Mode to request hand-off to the worker seat for execution.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "string",
                        "description": "Complete step-by-step execution plan for the worker seat"
                    },
                    "summary": {
                        "type": "string",
                        "description": "Concise summary of the plan shown for approval"
                    },
                    "target_role": {
                        "type": "string",
                        "description": "Optional preferred worker role for execution"
                    }
                },
                "required": ["plan", "summary"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        args.get("summary")
            .and_then(Value::as_str)
            .map(|s| truncate_summary(s, "exit_plan_mode"))
            .unwrap_or_else(|| "exit_plan_mode".into())
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { run_exit_plan_mode(&args) })
    }
}

fn run_exit_plan_mode(args: &Value) -> ToolOutput {
    let Some(plan) = args
        .get("plan")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolOutput::err("Missing required non-empty string parameter 'plan'");
    };

    let Some(summary) = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolOutput::err("Missing required non-empty string parameter 'summary'");
    };

    let target_role = args
        .get("target_role")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    ToolOutput {
        ok: true,
        content: format!("Plan hand-off requested: {summary}"),
        plan_handoff: Some(PlanHandoffPayload {
            plan: plan.to_string(),
            summary: summary.to_string(),
            target_role,
        }),
        ..Default::default()
    }
}

/// Root-only tool invoked by `WORKER` during execution to hand control back to
/// `BRAIN` when assumptions break or progress is blocked.
pub struct RequestPlanReviewTool;

impl Tool for RequestPlanReviewTool {
    fn name(&self) -> &str {
        "request_plan_review"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn check_policy(&self, _args: &Value, _policy: &SecurityPolicy) -> PolicyDecision {
        // Control-flow hand-back is non-mutating and always safe in Executing/Ask/Allow/ReadOnly/Planning.
        PolicyDecision::Allow
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Hand control back from execution to Plan Mode when assumptions break, requirements are ambiguous, or progress is blocked.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "Concise explanation of why plan review is needed"
                    },
                    "status_report": {
                        "type": "string",
                        "description": "Summary of completed steps, observations, and current blocker"
                    }
                },
                "required": ["reason", "status_report"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        args.get("reason")
            .and_then(Value::as_str)
            .map(|s| truncate_summary(s, "request_plan_review"))
            .unwrap_or_else(|| "request_plan_review".into())
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move { run_request_plan_review(&args) })
    }
}

fn run_request_plan_review(args: &Value) -> ToolOutput {
    let Some(reason) = args
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolOutput::err("Missing required non-empty string parameter 'reason'");
    };

    let status_report = args
        .get("status_report")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    ToolOutput {
        ok: true,
        content: format!("Plan review requested: {reason}"),
        plan_review_request: Some(PlanReviewRequestPayload {
            reason: reason.to_string(),
            status_report,
        }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{PolicyMode, WorkspacePolicy};

    fn test_policy() -> SecurityPolicy {
        let tmp = std::env::temp_dir().join(format!("bw-agent-plan-tools-{}", std::process::id()));
        SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None)
    }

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

    #[test]
    fn plan_tools_allowed_in_readonly_and_planning_modes() {
        let policy = test_policy();
        policy.set_mode(PolicyMode::ReadOnly);
        policy.set_planning_read_only(true);

        let update = UpdatePlanTool;
        let exit = ExitPlanModeTool;
        let review = RequestPlanReviewTool;

        assert_eq!(update.check_policy(&json!({}), &policy), PolicyDecision::Allow);
        assert_eq!(exit.check_policy(&json!({}), &policy), PolicyDecision::Allow);
        assert_eq!(review.check_policy(&json!({}), &policy), PolicyDecision::Allow);

        policy.set_mode(PolicyMode::Allow);
        policy.set_planning_read_only(false);
        assert_eq!(exit.check_policy(&json!({}), &policy), PolicyDecision::Allow);
        assert_eq!(review.check_policy(&json!({}), &policy), PolicyDecision::Allow);

        assert_eq!(exit.name(), "exit_plan_mode");
        assert_eq!(exit.pack(), ToolPack::Fs);
        assert!(!exit.is_mutating());

        assert_eq!(review.name(), "request_plan_review");
        assert_eq!(review.pack(), ToolPack::Fs);
        assert!(!review.is_mutating());
    }

    #[test]
    fn exit_plan_mode_validates_and_emits_handoff_payload() {
        assert!(!run_exit_plan_mode(&json!({})).ok);
        assert!(!run_exit_plan_mode(&json!({ "plan": "   ", "summary": "ok" })).ok);
        assert!(!run_exit_plan_mode(&json!({ "plan": "1. Do it", "summary": "" })).ok);

        let out = run_exit_plan_mode(&json!({
            "plan": "  1. Edit file\n2. Run tests  ",
            "summary": "  Apply fix  ",
            "target_role": "  worker  "
        }));
        assert!(out.ok, "expected ok: {}", out.content);
        let payload = out.plan_handoff.expect("plan_handoff payload");
        assert_eq!(payload.plan, "1. Edit file\n2. Run tests");
        assert_eq!(payload.summary, "Apply fix");
        assert_eq!(payload.target_role.as_deref(), Some("worker"));

        let no_role = run_exit_plan_mode(&json!({
            "plan": "1. Edit file",
            "summary": "Apply fix",
            "target_role": "   "
        }));
        assert!(no_role.ok);
        assert!(no_role.plan_handoff.unwrap().target_role.is_none());
    }

    #[test]
    fn request_plan_review_validates_and_emits_review_payload() {
        assert!(!run_request_plan_review(&json!({})).ok);
        assert!(!run_request_plan_review(&json!({ "reason": "  " })).ok);

        let out = run_request_plan_review(&json!({
            "reason": "  API signature mismatch  ",
            "status_report": "  Inspected foo.rs  "
        }));
        assert!(out.ok, "expected ok: {}", out.content);
        let payload = out
            .plan_review_request
            .expect("plan_review_request payload");
        assert_eq!(payload.reason, "API signature mismatch");
        assert_eq!(payload.status_report, "Inspected foo.rs");

        let no_report = run_request_plan_review(&json!({
            "reason": "Blocked by missing file"
        }));
        assert!(no_report.ok);
        assert_eq!(
            no_report.plan_review_request.unwrap().status_report,
            ""
        );
    }
}
