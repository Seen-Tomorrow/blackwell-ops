//! Structured mid-turn user clarification (`ask_question`) and `InteractionGate`
//! contract (Wave 1 Track 5C).

pub use crate::events::{QuestionAnswer, QuestionSpec};

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, SecurityPolicy, ToolPack};
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio_util::sync::CancellationToken;

const MAX_QUESTIONS: usize = 8;
const MIN_OPTIONS_PER_QUESTION: usize = 2;
static NEXT_QUESTION_REQ_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionRequest {
    pub request_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub questions: Vec<QuestionSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionResponse {
    pub answers: Vec<QuestionAnswer>,
    pub cancelled: bool,
}

pub trait InteractionGate: Send + Sync {
    fn request_questions<'a>(&'a self, req: QuestionRequest) -> BoxFuture<'a, QuestionResponse>;
}

/// Default non-interactive gate for unattended services / tests: cancels cleanly.
pub struct AutoCancelInteractionGate;

impl InteractionGate for AutoCancelInteractionGate {
    fn request_questions<'a>(&'a self, _req: QuestionRequest) -> BoxFuture<'a, QuestionResponse> {
        Box::pin(async move {
            QuestionResponse {
                answers: Vec::new(),
                cancelled: true,
            }
        })
    }
}

/// Non-mutating structured mid-turn clarification tool (`ask_question`).
/// Explicitly permitted in both `ReadOnly` and `planning_read_only` modes.
pub struct AskQuestionTool;

impl Tool for AskQuestionTool {
    fn name(&self) -> &str {
        "ask_question"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Fs
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn check_policy(&self, _args: &Value, _policy: &SecurityPolicy) -> PolicyDecision {
        // Asking the user for clarification is non-mutating and always permitted
        // (including ReadOnly mode and read-only Plan Mode).
        PolicyDecision::Allow
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Ask the user 1 to 8 structured clarification questions with selectable options (single- or multi-select) when requirements are ambiguous. Use concisely before making irreversible decisions.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_QUESTIONS,
                        "description": "1 to 8 structured clarification questions",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {
                                    "type": "string",
                                    "description": "Clear, concise question text"
                                },
                                "options": {
                                    "type": "array",
                                    "minItems": MIN_OPTIONS_PER_QUESTION,
                                    "items": { "type": "string" },
                                    "description": "At least 2 non-empty selectable option labels"
                                },
                                "multi_select": {
                                    "type": "boolean",
                                    "description": "Allow selecting multiple options (default false)"
                                }
                            },
                            "required": ["question", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let n = args
            .get("questions")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        format!("ask {n} question{}", if n == 1 { "" } else { "s" })
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let questions = match parse_questions(&args) {
                Ok(q) => q,
                Err(e) => return ToolOutput::err(e),
            };
            let Some(gate) = ctx.interaction_gate.as_ref() else {
                return ToolOutput::err(
                    "Interactive clarification is unavailable (no interaction gate configured)",
                );
            };
            let seq = NEXT_QUESTION_REQ_ID.fetch_add(1, Ordering::Relaxed);
            let req = QuestionRequest {
                request_id: format!("q-{}-{seq}", chrono::Utc::now().timestamp_millis()),
                session_id: String::new(),
                turn_id: String::new(),
                questions,
            };

            let response = tokio::select! {
                _ = cancel.cancelled() => {
                    return ToolOutput::err("ask_question cancelled");
                }
                res = gate.request_questions(req) => res,
            };

            if response.cancelled {
                return ToolOutput::err("User cancelled ask_question without answering");
            }
            ToolOutput::ok(format_answers(&response.answers))
        })
    }
}

fn parse_questions(args: &Value) -> Result<Vec<QuestionSpec>, String> {
    let arr = args
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| "Missing required array parameter 'questions'".to_string())?;
    if arr.is_empty() {
        return Err("'questions' must contain at least 1 question".to_string());
    }
    if arr.len() > MAX_QUESTIONS {
        return Err(format!(
            "'questions' exceeds maximum of {MAX_QUESTIONS} items"
        ));
    }

    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let question = item
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("questions[{idx}].question must be a non-empty string"))?;

        let raw_opts = item
            .get("options")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("questions[{idx}].options must be an array"))?;
        if raw_opts.len() < MIN_OPTIONS_PER_QUESTION {
            return Err(format!(
                "questions[{idx}].options must contain at least {MIN_OPTIONS_PER_QUESTION} options"
            ));
        }

        let mut options = Vec::with_capacity(raw_opts.len());
        for (oi, opt) in raw_opts.iter().enumerate() {
            let text = opt
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!("questions[{idx}].options[{oi}] must be a non-empty string")
                })?;
            options.push(text.to_string());
        }

        let multi_select = item
            .get("multi_select")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        out.push(QuestionSpec {
            question: question.to_string(),
            options,
            multi_select,
        });
    }
    Ok(out)
}

fn format_answers(answers: &[QuestionAnswer]) -> String {
    if answers.is_empty() {
        return "User submitted no answers.".to_string();
    }
    let mut lines = Vec::with_capacity(answers.len() * 3 + 1);
    lines.push("User answers:".to_string());
    for (idx, ans) in answers.iter().enumerate() {
        lines.push(format!("{}. {}", idx + 1, ans.question));
        let mut details = Vec::new();
        if !ans.selected.is_empty() {
            details.push(format!("Selected: {}", ans.selected.join(", ")));
        }
        if let Some(other) = ans
            .other_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            details.push(format!("Other: {other}"));
        }
        if details.is_empty() {
            lines.push("   (no selection)".to_string());
        } else {
            for d in details {
                lines.push(format!("   {d}"));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{PolicyMode, WorkspacePolicy};
    use crate::tools::cache::{FileReadCache, ReadTracker};
    use std::sync::Arc;

    struct MockGate {
        response: QuestionResponse,
    }

    impl InteractionGate for MockGate {
        fn request_questions<'a>(&'a self, _req: QuestionRequest) -> BoxFuture<'a, QuestionResponse> {
            let resp = self.response.clone();
            Box::pin(async move { resp })
        }
    }

    fn make_ctx(gate: Option<Arc<dyn InteractionGate>>) -> ToolContext {
        let tmp = std::env::temp_dir().join(format!("bw-agent-ask-{}", std::process::id()));
        let policy = Arc::new(SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None));
        ToolContext {
            workspace_root: tmp,
            policy,
            read_cache: Arc::new(FileReadCache::new()),
            read_tracker: Arc::new(ReadTracker::new()),
            symbol_index: crate::tools::symbols::SymbolIndex::shared(),
            bundled_bin_dir: None,
            brave_api_key: None,
            elevated_executor: None,
            artifacts_dir: None,
            tasks: None,
            interaction_gate: gate,
        }
    }

    #[test]
    fn ask_question_allowed_in_readonly_and_plan_mode() {
        let tool = AskQuestionTool;
        assert_eq!(tool.name(), "ask_question");
        assert_eq!(tool.pack(), ToolPack::Fs);
        assert!(!tool.is_mutating());

        let tmp = std::env::temp_dir().join(format!("bw-agent-ask-pol-{}", std::process::id()));
        let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None);
        policy.set_mode(PolicyMode::ReadOnly);
        policy.set_planning_read_only(true);
        assert_eq!(tool.check_policy(&json!({}), &policy), PolicyDecision::Allow);
    }

    #[test]
    fn parse_questions_validates_bounds_and_non_empty_fields() {
        assert!(parse_questions(&json!({})).is_err());
        assert!(parse_questions(&json!({ "questions": [] })).is_err());
        let too_many: Vec<Value> = (0..9)
            .map(|i| json!({ "question": format!("Q{i}?"), "options": ["a", "b"] }))
            .collect();
        assert!(parse_questions(&json!({ "questions": too_many })).is_err());
        assert!(parse_questions(&json!({
            "questions": [{ "question": "  ", "options": ["a", "b"] }]
        }))
        .is_err());
        assert!(parse_questions(&json!({
            "questions": [{ "question": "Only one?", "options": ["a"] }]
        }))
        .is_err());
        assert!(parse_questions(&json!({
            "questions": [{ "question": "Empty opt?", "options": ["a", " "] }]
        }))
        .is_err());

        let ok = parse_questions(&json!({
            "questions": [{
                "question": "Pick targets",
                "options": ["dev", "rel"],
                "multi_select": true
            }]
        }))
        .unwrap();
        assert_eq!(ok.len(), 1);
        assert!(ok[0].multi_select);
    }

    #[tokio::test]
    async fn ask_question_formats_answers_and_handles_cancel_and_missing_gate() {
        let tool = AskQuestionTool;
        let args = json!({
            "questions": [
                { "question": "Target build?", "options": ["dev", "rel"] },
                { "question": "Extras?", "options": ["docs", "tests"], "multi_select": true }
            ]
        });

        let no_gate = tool
            .execute(args.clone(), &make_ctx(None), CancellationToken::new())
            .await;
        assert!(!no_gate.ok);

        let answered_gate = Arc::new(MockGate {
            response: QuestionResponse {
                cancelled: false,
                answers: vec![
                    QuestionAnswer {
                        question: "Target build?".into(),
                        selected: vec!["dev".into()],
                        other_text: None,
                    },
                    QuestionAnswer {
                        question: "Extras?".into(),
                        selected: vec!["docs".into(), "tests".into()],
                        other_text: Some("smoke check".into()),
                    },
                ],
            },
        });
        let ok_out = tool
            .execute(
                args.clone(),
                &make_ctx(Some(answered_gate)),
                CancellationToken::new(),
            )
            .await;
        assert!(ok_out.ok, "unexpected error: {}", ok_out.content);
        assert!(ok_out.content.contains("1. Target build?"));
        assert!(ok_out.content.contains("Selected: dev"));
        assert!(ok_out.content.contains("Selected: docs, tests"));
        assert!(ok_out.content.contains("Other: smoke check"));

        let auto_cancel = Arc::new(AutoCancelInteractionGate);
        let cancel_out = tool
            .execute(args, &make_ctx(Some(auto_cancel)), CancellationToken::new())
            .await;
        assert!(!cancel_out.ok);
        assert!(cancel_out.content.to_ascii_lowercase().contains("cancel"));
    }
}
