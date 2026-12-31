//! Structured mid-turn user clarification (`ask_question`) and `InteractionGate`
//! contract (Wave 1 Track 5C).

pub use crate::events::{QuestionAnswer, QuestionSpec};

use crate::llm::BoxFuture;
use serde::{Deserialize, Serialize};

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
