//! Dual-model `BRAIN` -> `WORKER` Plan Mode state machine and approval gate
//! contracts (Wave 1 Track 1).

use crate::llm::BoxFuture;
use serde::{Deserialize, Serialize};

/// Number of consecutive tool failures during `TurnPhase::Executing` before
/// control automatically hands back to `BRAIN` for plan review.
pub const HAND_BACK_FAILURE_THRESHOLD: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnPhase {
    #[default]
    Normal,
    Planning,
    Executing,
}

impl TurnPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Planning => "planning",
            Self::Executing => "executing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanApprovalAction {
    Proceed,
    Revise,
    Cancel,
}

impl PlanApprovalAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proceed => "proceed",
            Self::Revise => "revise",
            Self::Cancel => "cancel",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "proceed" | "approve" | "approved" => Self::Proceed,
            "revise" | "revision" => Self::Revise,
            _ => Self::Cancel,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanApprovalRequest {
    pub request_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub plan: String,
    pub summary: String,
    pub target_seat_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanApprovalOutcome {
    pub action: PlanApprovalAction,
    pub feedback: Option<String>,
}

pub trait PlanApprovalGate: Send + Sync {
    fn request_plan_approval<'a>(
        &'a self,
        req: PlanApprovalRequest,
    ) -> BoxFuture<'a, PlanApprovalOutcome>;
}

/// Non-interactive gate that immediately proceeds with the proposed plan.
pub struct AutoProceedPlanGate;

impl PlanApprovalGate for AutoProceedPlanGate {
    fn request_plan_approval<'a>(
        &'a self,
        _req: PlanApprovalRequest,
    ) -> BoxFuture<'a, PlanApprovalOutcome> {
        Box::pin(async move {
            PlanApprovalOutcome {
                action: PlanApprovalAction::Proceed,
                feedback: None,
            }
        })
    }
}

/// Non-interactive gate that cancels execution when no user approval UI exists.
pub struct AutoCancelPlanGate;

impl PlanApprovalGate for AutoCancelPlanGate {
    fn request_plan_approval<'a>(
        &'a self,
        _req: PlanApprovalRequest,
    ) -> BoxFuture<'a, PlanApprovalOutcome> {
        Box::pin(async move {
            PlanApprovalOutcome {
                action: PlanApprovalAction::Cancel,
                feedback: Some("No interactive plan approval gate".to_string()),
            }
        })
    }
}

/// Tracks the active dual-model Plan -> Execute lifecycle for a single turn.
#[derive(Debug, Clone)]
pub struct PlanModeController {
    phase: TurnPhase,
    plan: Option<String>,
    summary: Option<String>,
    target_role: Option<String>,
    brain_seat_id: String,
    worker_seat_id: String,
    consecutive_failures: u32,
    review_reason: Option<String>,
}

impl PlanModeController {
    pub fn new(
        initial_phase: TurnPhase,
        brain_seat_id: impl Into<String>,
        worker_seat_id: impl Into<String>,
    ) -> Self {
        Self {
            phase: initial_phase,
            plan: None,
            summary: None,
            target_role: None,
            brain_seat_id: brain_seat_id.into(),
            worker_seat_id: worker_seat_id.into(),
            consecutive_failures: 0,
            review_reason: None,
        }
    }

    pub fn phase(&self) -> TurnPhase {
        self.phase
    }

    pub fn set_phase(&mut self, phase: TurnPhase) {
        if self.phase != phase {
            self.consecutive_failures = 0;
        }
        self.phase = phase;
    }

    pub fn brain_seat_id(&self) -> &str {
        &self.brain_seat_id
    }

    pub fn worker_seat_id(&self) -> &str {
        &self.worker_seat_id
    }

    pub fn active_seat_id(&self) -> &str {
        match self.phase {
            TurnPhase::Executing => &self.worker_seat_id,
            TurnPhase::Normal | TurnPhase::Planning => &self.brain_seat_id,
        }
    }

    pub fn plan(&self) -> Option<&str> {
        self.plan.as_deref()
    }

    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    pub fn target_role(&self) -> Option<&str> {
        self.target_role.as_deref()
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    pub fn has_review_due(&self) -> bool {
        self.review_reason.is_some()
    }

    /// Records the outcome of a tool call. Returns `true` when the turn is in
    /// `TurnPhase::Executing` and consecutive failures have reached
    /// `HAND_BACK_FAILURE_THRESHOLD`.
    pub fn record_tool_result(&mut self, ok: bool) -> bool {
        if ok {
            self.consecutive_failures = 0;
            return false;
        }
        if self.phase != TurnPhase::Executing {
            return false;
        }
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.consecutive_failures >= HAND_BACK_FAILURE_THRESHOLD
    }

    pub fn reset_failures(&mut self) {
        self.consecutive_failures = 0;
    }

    pub fn record_plan_handoff(
        &mut self,
        plan: impl Into<String>,
        summary: impl Into<String>,
        target_role: Option<String>,
    ) {
        self.plan = Some(plan.into());
        self.summary = Some(summary.into());
        self.target_role = target_role
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
    }

    pub fn begin_execution(&mut self) {
        self.phase = TurnPhase::Executing;
        self.consecutive_failures = 0;
        self.review_reason = None;
    }

    pub fn hand_back_to_planning(&mut self, reason: impl Into<String>) {
        self.phase = TurnPhase::Planning;
        self.consecutive_failures = 0;
        let trimmed = reason.into();
        let cleaned = trimmed.trim();
        self.review_reason = Some(if cleaned.is_empty() {
            "Execution paused for plan review".to_string()
        } else {
            cleaned.to_string()
        });
    }

    pub fn consume_review_reason(&mut self) -> Option<String> {
        self.review_reason.take()
    }

    pub fn build_handoff_message(&self) -> String {
        let mut lines = Vec::new();
        lines.push("[PLAN HAND-OFF — EXECUTE APPROVED PLAN]".to_string());
        if let Some(summary) = self.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            lines.push(format!("Summary: {}", summary.trim()));
        }
        if let Some(role) = self.target_role.as_deref().filter(|s| !s.trim().is_empty()) {
            lines.push(format!("Target role: {}", role.trim()));
        }
        if let Some(plan) = self.plan.as_deref().filter(|s| !s.trim().is_empty()) {
            lines.push(String::new());
            lines.push(plan.trim().to_string());
        }
        lines.push(String::new());
        lines.push(
            "Execute this plan step by step. Call request_plan_review if assumptions break or you are blocked."
                .to_string(),
        );
        lines.join("\n")
    }

    pub fn build_review_due_message(&self, reason: &str, status_report: Option<&str>) -> String {
        let mut lines = Vec::new();
        lines.push("[plan review]".to_string());
        let reason_trimmed = reason.trim();
        lines.push(format!(
            "Reason: {}",
            if reason_trimmed.is_empty() {
                "Execution paused for plan review"
            } else {
                reason_trimmed
            }
        ));
        if let Some(summary) = self.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            lines.push(format!("Active plan summary: {}", summary.trim()));
        }
        if let Some(report) = status_report.map(str::trim).filter(|s| !s.is_empty()) {
            lines.push(String::new());
            lines.push("Status report:".to_string());
            lines.push(report.to_string());
        }
        lines.push(String::new());
        lines.push(
            "Inspect read-only, revise the plan if needed, and call exit_plan_mode when ready to resume execution."
                .to_string(),
        );
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_phase_and_approval_action_serde_and_helpers() {
        assert_eq!(TurnPhase::default(), TurnPhase::Normal);
        assert_eq!(TurnPhase::Normal.as_str(), "normal");
        assert_eq!(TurnPhase::Planning.as_str(), "planning");
        assert_eq!(TurnPhase::Executing.as_str(), "executing");

        assert_eq!(serde_json::to_string(&TurnPhase::Normal).unwrap(), "\"normal\"");
        assert_eq!(serde_json::to_string(&TurnPhase::Planning).unwrap(), "\"planning\"");
        assert_eq!(serde_json::to_string(&TurnPhase::Executing).unwrap(), "\"executing\"");
        assert_eq!(
            serde_json::from_str::<TurnPhase>("\"planning\"").unwrap(),
            TurnPhase::Planning
        );

        assert_eq!(PlanApprovalAction::Proceed.as_str(), "proceed");
        assert_eq!(PlanApprovalAction::Revise.as_str(), "revise");
        assert_eq!(PlanApprovalAction::Cancel.as_str(), "cancel");
        assert_eq!(
            serde_json::to_string(&PlanApprovalAction::Proceed).unwrap(),
            "\"proceed\""
        );
        assert_eq!(
            serde_json::to_string(&PlanApprovalAction::Revise).unwrap(),
            "\"revise\""
        );
        assert_eq!(
            serde_json::to_string(&PlanApprovalAction::Cancel).unwrap(),
            "\"cancel\""
        );

        assert_eq!(PlanApprovalAction::parse("proceed"), PlanApprovalAction::Proceed);
        assert_eq!(PlanApprovalAction::parse("  APPROVE "), PlanApprovalAction::Proceed);
        assert_eq!(PlanApprovalAction::parse("revise"), PlanApprovalAction::Revise);
        assert_eq!(PlanApprovalAction::parse("Revision"), PlanApprovalAction::Revise);
        assert_eq!(PlanApprovalAction::parse("cancel"), PlanApprovalAction::Cancel);
        assert_eq!(PlanApprovalAction::parse("unknown"), PlanApprovalAction::Cancel);

        let req = PlanApprovalRequest {
            request_id: "req-1".into(),
            session_id: "sess-1".into(),
            turn_id: "turn-1".into(),
            plan: "1. Edit".into(),
            summary: "Small fix".into(),
            target_seat_id: "seat:worker".into(),
        };
        let req_json = serde_json::to_value(&req).unwrap();
        assert_eq!(req_json["requestId"], "req-1");
        assert_eq!(req_json["sessionId"], "sess-1");
        assert_eq!(req_json["turnId"], "turn-1");
        assert_eq!(req_json["targetSeatId"], "seat:worker");
        let roundtrip_req: PlanApprovalRequest = serde_json::from_value(req_json).unwrap();
        assert_eq!(roundtrip_req, req);

        let outcome = PlanApprovalOutcome {
            action: PlanApprovalAction::Revise,
            feedback: Some("Keep changes minimal".into()),
        };
        let out_json = serde_json::to_value(&outcome).unwrap();
        assert_eq!(out_json["action"], "revise");
        assert_eq!(out_json["feedback"], "Keep changes minimal");
        let roundtrip_out: PlanApprovalOutcome = serde_json::from_value(out_json).unwrap();
        assert_eq!(roundtrip_out, outcome);
    }

    #[test]
    fn phase_transitions_and_active_seat_routing() {
        let mut ctrl = PlanModeController::new(TurnPhase::Planning, "brain:0", "worker:1");
        assert_eq!(ctrl.phase(), TurnPhase::Planning);
        assert_eq!(ctrl.brain_seat_id(), "brain:0");
        assert_eq!(ctrl.worker_seat_id(), "worker:1");
        assert_eq!(ctrl.active_seat_id(), "brain:0");
        assert!(!ctrl.has_review_due());

        ctrl.record_plan_handoff(
            "1. Read file\n2. Patch bug",
            "Minimal bug fix",
            Some("  worker  ".into()),
        );
        assert_eq!(ctrl.plan(), Some("1. Read file\n2. Patch bug"));
        assert_eq!(ctrl.summary(), Some("Minimal bug fix"));
        assert_eq!(ctrl.target_role(), Some("worker"));

        let handoff_msg = ctrl.build_handoff_message();
        assert!(handoff_msg.contains("Minimal bug fix"));
        assert!(handoff_msg.contains("worker"));
        assert!(handoff_msg.contains("1. Read file"));
        assert!(handoff_msg.contains("request_plan_review"));

        ctrl.begin_execution();
        assert_eq!(ctrl.phase(), TurnPhase::Executing);
        assert_eq!(ctrl.active_seat_id(), "worker:1");
        assert_eq!(ctrl.consecutive_failures(), 0);
        assert!(!ctrl.has_review_due());

        ctrl.hand_back_to_planning("2 consecutive tool failures");
        assert_eq!(ctrl.phase(), TurnPhase::Planning);
        assert_eq!(ctrl.active_seat_id(), "brain:0");
        assert_eq!(ctrl.consecutive_failures(), 0);
        assert!(ctrl.has_review_due());
        assert_eq!(
            ctrl.consume_review_reason().as_deref(),
            Some("2 consecutive tool failures")
        );
        assert!(!ctrl.has_review_due());
        assert!(ctrl.consume_review_reason().is_none());

        let review_msg = ctrl.build_review_due_message("Missing symbol", Some("Checked foo.rs"));
        assert!(review_msg.contains("[plan review]"));
        assert!(review_msg.contains("Missing symbol"));
        assert!(review_msg.contains("Minimal bug fix"));
        assert!(review_msg.contains("Checked foo.rs"));
        assert!(review_msg.contains("exit_plan_mode"));

        ctrl.set_phase(TurnPhase::Normal);
        assert_eq!(ctrl.phase(), TurnPhase::Normal);
        assert_eq!(ctrl.active_seat_id(), "brain:0");
    }

    #[test]
    fn failure_threshold_only_triggers_in_executing_and_resets_on_success() {
        assert_eq!(HAND_BACK_FAILURE_THRESHOLD, 2);

        let mut ctrl = PlanModeController::new(TurnPhase::Normal, "brain:0", "worker:1");
        assert!(!ctrl.record_tool_result(false));
        assert!(!ctrl.record_tool_result(false));
        assert_eq!(ctrl.consecutive_failures(), 0);

        ctrl.set_phase(TurnPhase::Planning);
        assert!(!ctrl.record_tool_result(false));
        assert!(!ctrl.record_tool_result(false));
        assert_eq!(ctrl.consecutive_failures(), 0);

        ctrl.begin_execution();
        // First failure does not trigger hand-back.
        assert!(!ctrl.record_tool_result(false));
        assert_eq!(ctrl.consecutive_failures(), 1);
        // Success resets the counter.
        assert!(!ctrl.record_tool_result(true));
        assert_eq!(ctrl.consecutive_failures(), 0);
        // Two consecutive failures hit the threshold.
        assert!(!ctrl.record_tool_result(false));
        assert_eq!(ctrl.consecutive_failures(), 1);
        assert!(ctrl.record_tool_result(false));
        assert_eq!(ctrl.consecutive_failures(), 2);
        // Explicit reset clears the counter.
        ctrl.reset_failures();
        assert_eq!(ctrl.consecutive_failures(), 0);
        assert!(!ctrl.record_tool_result(false));
        // Phase change resets stale failures.
        ctrl.set_phase(TurnPhase::Planning);
        assert_eq!(ctrl.consecutive_failures(), 0);
    }

    #[tokio::test]
    async fn default_plan_approval_gates_return_expected_outcomes() {
        let req = PlanApprovalRequest {
            request_id: "r1".into(),
            session_id: "s1".into(),
            turn_id: "t1".into(),
            plan: "plan".into(),
            summary: "summary".into(),
            target_seat_id: "worker:0".into(),
        };

        let proceed = AutoProceedPlanGate
            .request_plan_approval(req.clone())
            .await;
        assert_eq!(proceed.action, PlanApprovalAction::Proceed);
        assert!(proceed.feedback.is_none());

        let cancel = AutoCancelPlanGate.request_plan_approval(req).await;
        assert_eq!(cancel.action, PlanApprovalAction::Cancel);
        assert!(cancel.feedback.is_some());
    }
}
