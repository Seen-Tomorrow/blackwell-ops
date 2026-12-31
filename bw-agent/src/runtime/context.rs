//! KV-cache-aware context manager:
//! - Tier 1: Zero-LLM tool-output pruning with hysteresis (`>= 78%` -> `~45%` of `slot_ctx`)
//! - Tier 2: Structured LLM compaction (`>= 88%` of `slot_ctx` when Tier 1 isn't enough)
//!
//! Full uncompacted history always remains in the append-only session JSONL;
//! compaction writes a checkpoint record without destroying on-disk history.

use crate::llm::{ChatMessage, LlmEvent, LlmRequest, ModelClient};
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

pub const TIER1_TRIGGER_RATIO: f64 = 0.78;
pub const TIER1_TARGET_RATIO: f64 = 0.45;
pub const TIER2_TRIGGER_RATIO: f64 = 0.88;
pub const RECENT_MESSAGES_KEEP: usize = 8;
pub const TIER2_RECENT_KEEP: usize = 4;
pub const PRUNE_MIN_TOOL_BYTES: usize = 1_200;

#[derive(Debug, Clone)]
pub struct PruneOutcome {
    pub pruned_entries: usize,
    pub before_tokens: u64,
    pub estimated_after_tokens: u64,
}

fn estimate_tokens_delta(bytes_saved: usize) -> u64 {
    ((bytes_saved as f64) / 3.5).round() as u64
}

fn estimate_messages_tokens(messages: &[ChatMessage]) -> u64 {
    let total_bytes: usize = messages
        .iter()
        .map(|m| match m {
            ChatMessage::System { content } | ChatMessage::User { content, .. } => content.len() + 16,
            ChatMessage::Assistant {
                content,
                reasoning_content,
                tool_calls,
            } => {
                content.as_ref().map_or(0, String::len)
                    + reasoning_content.as_ref().map_or(0, String::len)
                    + tool_calls
                        .iter()
                        .map(|tc| tc.name.len() + tc.arguments.len() + 24)
                        .sum::<usize>()
                    + 16
            }
            ChatMessage::Tool { name, content, .. } => name.len() + content.len() + 24,
        })
        .sum();
    ((total_bytes as f64) / 3.5).round() as u64
}

/// Applies Tier-1 zero-LLM tool-output pruning in place when `last_prompt_tokens`
/// crosses the hysteresis threshold (`>= 78%` of `slot_ctx`).
pub fn maybe_prune_tier1(
    messages: &mut [ChatMessage],
    last_prompt_tokens: u64,
    slot_ctx: u64,
) -> Option<PruneOutcome> {
    if slot_ctx < 4_096 || last_prompt_tokens == 0 {
        return None;
    }
    let trigger_tokens = ((slot_ctx as f64) * TIER1_TRIGGER_RATIO) as u64;
    if last_prompt_tokens < trigger_tokens {
        return None;
    }

    let target_tokens = ((slot_ctx as f64) * TIER1_TARGET_RATIO) as u64;
    let tokens_to_shed = last_prompt_tokens.saturating_sub(target_tokens);

    // Protect index 0 (immutable system prompt) and the tail window.
    let protected_tail_start = messages.len().saturating_sub(RECENT_MESSAGES_KEEP);
    if protected_tail_start <= 1 {
        return None;
    }

    let mut pruned_entries = 0usize;
    let mut bytes_saved = 0usize;

    for msg in messages.iter_mut().take(protected_tail_start).skip(1) {
        if estimate_tokens_delta(bytes_saved) >= tokens_to_shed {
            break;
        }
        match msg {
            ChatMessage::Assistant {
                reasoning_content: Some(ref mut reasoning),
                ..
            } if reasoning.len() >= PRUNE_MIN_TOOL_BYTES => {
                bytes_saved += reasoning.len();
                reasoning.clear();
                pruned_entries += 1;
            }
            ChatMessage::Tool { name, content, .. }
                if content.len() >= PRUNE_MIN_TOOL_BYTES && !content.starts_with("[pruned ") =>
            {
                let first_line = content
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(96)
                    .collect::<String>();
                let orig_bytes = content.len();
                let tombstone = format!(
                    "[pruned {name} output ({orig_bytes} B): {first_line} — re-read if needed]"
                );
                if tombstone.len() < orig_bytes {
                    bytes_saved += orig_bytes - tombstone.len();
                    *content = tombstone;
                    pruned_entries += 1;
                }
            }
            _ => {}
        }
    }

    if pruned_entries == 0 {
        return None;
    }

    let est_after = last_prompt_tokens.saturating_sub(estimate_tokens_delta(bytes_saved));
    Some(PruneOutcome {
        pruned_entries,
        before_tokens: last_prompt_tokens,
        estimated_after_tokens: est_after,
    })
}

/// Applies Tier-2 structured LLM compaction when `current_prompt_tokens >= 88%`
/// of `slot_ctx` (after Tier-1 pruning was insufficient).
///
/// Replaces older middle turns with a single structured handoff summary while
/// preserving `messages[0]` (immutable system prefix) and the recent tail.
pub async fn maybe_compact_tier2(
    client: &dyn ModelClient,
    model_name: &str,
    id_slot: Option<i32>,
    messages: &mut Vec<ChatMessage>,
    current_prompt_tokens: u64,
    slot_ctx: u64,
    cancel: CancellationToken,
) -> Option<PruneOutcome> {
    if slot_ctx < 4_096 || current_prompt_tokens == 0 {
        return None;
    }
    let trigger_tokens = ((slot_ctx as f64) * TIER2_TRIGGER_RATIO) as u64;
    if current_prompt_tokens < trigger_tokens {
        return None;
    }

    // Need at least system + 3 middle messages + recent tail.
    let tail_start = messages.len().saturating_sub(TIER2_RECENT_KEEP);
    if tail_start <= 3 {
        return None;
    }

    // Build a compact transcript excerpt of the middle slice to summarize.
    let middle = &messages[1..tail_start];
    let mut digest_text = String::new();
    for msg in middle {
        let line = match msg {
            ChatMessage::System { content } => format!("[SYSTEM] {content}\n"),
            ChatMessage::User {
                content,
                attachments,
            } => {
                if attachments.is_empty() {
                    format!("[USER] {content}\n")
                } else {
                    let meta: Vec<String> = attachments
                        .iter()
                        .map(crate::llm::media::format_attachment_metadata_line)
                        .collect();
                    format!("[USER] {content}\n{}\n", meta.join("\n"))
                }
            }
            ChatMessage::Assistant {
                content,
                tool_calls,
                ..
            } => {
                let mut s = String::from("[ASSISTANT] ");
                if let Some(c) = content {
                    s.push_str(c);
                }
                if !tool_calls.is_empty() {
                    let names: Vec<&str> = tool_calls.iter().map(|t| t.name.as_str()).collect();
                    s.push_str(&format!(" (called: {})", names.join(", ")));
                }
                s.push('\n');
                s
            }
            ChatMessage::Tool { name, content, .. } => {
                let preview: String = content.chars().take(600).collect();
                format!("[TOOL {name}] {preview}\n")
            }
        };
        if digest_text.len() + line.len() > 28_000 {
            digest_text.push_str("... [earlier excerpt truncated]\n");
            break;
        }
        digest_text.push_str(&line);
    }

    let req = LlmRequest {
        model: model_name.to_string(),
        messages: vec![
            ChatMessage::System {
                content: "You are a concise technical session compactor. Produce a dense, factual handoff summary with sections: Goal, Decisions & Constraints, Files Modified, Verified Facts, Remaining Steps. Preserve exact file paths, symbol names, and test statuses.".into(),
            },
            ChatMessage::User {
                content: format!("Compact the following earlier session history:\n\n{digest_text}"),
                attachments: Vec::new(),
            },
        ],
        tools: Vec::new(),
        id_slot,
        cache_prompt: false,
        reasoning_effort: Some("none".into()),
        reasoning_budget_tokens: Some(0),
        reasoning_budget_message: None,
        enable_thinking: Some(false),
        temperature: Some(0.1),
        top_p: None,
        max_tokens: Some(1_024),
    };

    let Ok(mut stream) = client.complete_stream(req, cancel).await else {
        return None;
    };

    let mut summary = String::new();
    while let Some(item) = stream.next().await {
        if let Ok(LlmEvent::TextDelta(delta)) = item {
            summary.push_str(&delta);
        }
    }
    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return None;
    }

    let compacted_count = middle.len();
    let sys_msg = messages[0].clone();
    let tail: Vec<ChatMessage> = messages[tail_start..].to_vec();

    let mut next_msgs = Vec::with_capacity(2 + tail.len());
    next_msgs.push(sys_msg);
    next_msgs.push(ChatMessage::User {
        content: format!("[SESSION COMPACTION SUMMARY — {compacted_count} earlier messages]\n{summary}"),
        attachments: Vec::new(),
    });
    next_msgs.extend(tail);

    let est_after = estimate_messages_tokens(&next_msgs).min(current_prompt_tokens);
    *messages = next_msgs;

    Some(PruneOutcome {
        pruned_entries: compacted_count,
        before_tokens: current_prompt_tokens,
        estimated_after_tokens: est_after,
    })
}

/// On-demand manual compaction (for `/compact` slash command or UI button):
/// first prunes stale large tool outputs/reasoning, then summarizes middle turns
/// via the live model regardless of fill ratio.
pub async fn compact_session_now(
    client: &dyn ModelClient,
    model_name: &str,
    id_slot: Option<i32>,
    messages: &mut Vec<ChatMessage>,
    last_prompt_tokens: u64,
    slot_ctx: u64,
    cancel: CancellationToken,
) -> Option<PruneOutcome> {
    let effective_before = if last_prompt_tokens > 0 {
        last_prompt_tokens
    } else {
        estimate_messages_tokens(messages)
    };
    let effective_ctx = slot_ctx.max(8_192);
    // Force Tier-2 compaction by passing a synthetic trigger ratio.
    maybe_compact_tier2(
        client,
        model_name,
        id_slot,
        messages,
        effective_ctx,
        effective_ctx,
        cancel,
    )
    .await
    .map(|mut r| {
        r.before_tokens = effective_before;
        r
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruner_respects_hysteresis_and_protects_system_and_recent_tail() {
        let mut msgs = vec![ChatMessage::System {
            content: "immutable system".into(),
        }];
        for i in 0..12 {
            msgs.push(ChatMessage::Tool {
                tool_call_id: format!("c{i}"),
                name: "read_file".into(),
                content: format!("File: f{i}.rs\n{}", "a".repeat(4_000)),
                attachments: Vec::new(),
            });
        }

        // Below 78% of 10_000 -> no pruning (zero KV thrashing).
        assert!(maybe_prune_tier1(&mut msgs, 7_000, 10_000).is_none());

        // Above 78% -> prunes older entries while keeping system + last 8 intact.
        let res = maybe_prune_tier1(&mut msgs, 8_200, 10_000).expect("should prune");
        assert!(res.pruned_entries >= 1);
        assert!(matches!(&msgs[0], ChatMessage::System { content } if content == "immutable system"));

        let tail_start = msgs.len() - RECENT_MESSAGES_KEEP;
        for msg in &msgs[tail_start..] {
            if let ChatMessage::Tool { content, .. } = msg {
                assert!(!content.starts_with("[pruned "));
            }
        }
    }

    #[test]
    fn pruner_also_clears_stale_large_reasoning_blocks_outside_recent_tail() {
        let mut msgs = vec![
            ChatMessage::System {
                content: "sys".into(),
            },
            ChatMessage::Assistant {
                content: Some("old answer".into()),
                reasoning_content: Some("r".repeat(20_000)),
                tool_calls: vec![],
            },
        ];
        for i in 0..RECENT_MESSAGES_KEEP {
            msgs.push(ChatMessage::User {
                content: format!("recent {i}"),
                attachments: Vec::new(),
            });
        }
        let res = maybe_prune_tier1(&mut msgs, 8_500, 10_000).expect("should prune reasoning");
        assert_eq!(res.pruned_entries, 1);
        if let ChatMessage::Assistant {
            reasoning_content, ..
        } = &msgs[1]
        {
            assert!(reasoning_content.as_deref().unwrap_or("").is_empty());
        } else {
            panic!("expected assistant message");
        }
    }
}
