//! Immutable, KV-cache-first system prompt builder.
//!
//! Constructed ONCE at session start and never mutated mid-session so
//! `llama-server` keeps the entire system + tool-schema prefix 100% cached.

use crate::runtime::skills::{format_available_skills_block, SkillSummary};
use crate::swarm::SlotCapacitySnapshot;
use crate::tools::digest::floor_char_boundary;
use std::path::Path;

const MAX_WORKSPACE_INSTRUCTIONS_BYTES: usize = 16 * 1024;

pub struct PromptContext<'a> {
    pub workspace_root: &'a Path,
    pub seat_alias: &'a str,
    pub slot_ctx: u64,
    pub read_only: bool,
    pub swarm_capacity: Option<SlotCapacitySnapshot>,
}

fn load_workspace_instructions(workspace_root: &Path) -> Option<(&'static str, String)> {
    for candidate in ["AGENTS.md", "CLAUDE.md"] {
        let path = workspace_root.join(candidate);
        if !path.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let body = if trimmed.len() > MAX_WORKSPACE_INSTRUCTIONS_BYTES {
            let cut = floor_char_boundary(trimmed, MAX_WORKSPACE_INSTRUCTIONS_BYTES);
            format!("{}\n[...truncated...]", &trimmed[..cut])
        } else {
            trimmed.to_string()
        };
        return Some((candidate, body));
    }
    None
}

pub fn build_system_prompt(ctx: &PromptContext<'_>) -> String {
    build_system_prompt_with_skills(ctx, &[])
}

pub fn build_system_prompt_with_skills(
    ctx: &PromptContext<'_>,
    skills: &[SkillSummary],
) -> String {
    let os_desc = if cfg!(windows) {
        "Windows (native Win32 execution, direct .exe spawn; avoid PowerShell unless shell operators are strictly required)"
    } else {
        std::env::consts::OS
    };

    let mode_line = if ctx.read_only {
        "Security Mode: READ-ONLY DIAGNOSTIC MODE (mutating file edits and command execution are disabled)."
    } else {
        "Security Mode: Workspace-jailed execution with policy guards on destructive commands."
    };

    let swarm_line = match &ctx.swarm_capacity {
        Some(cap) if cap.total_subagent_slots > 0 => format!(
            "\n7. Native swarm orchestration: physical capacity = {} subagent slot(s) (mode={}, brain_spare={}, worker={}). Root owns S0; each subagent holds a sticky physical slot until done. Batch parallel subtasks in one `spawn_agents` call matching physical slots (use `explorer` for read-only recon, `worker` for scoped edits/tests, `specialist` for hard reasoning), then call `wait_agents`.",
            cap.total_subagent_slots, cap.swarm_mode, cap.brain_spare_slots, cap.worker_slots
        ),
        _ => String::new(),
    };

    let mut prompt = format!(
        "You are BW Native, a fast Windows-native engineering and systems-ops agent running directly on local inference ({seat}, slot context {slot_ctx} tokens).\n\
         Workspace root: {root}\n\
         Platform: {os_desc}\n\
         {mode_line}\n\
         \n\
         Execution rules:\n\
         1. Batch reads, symbols & searches: use `fs_batch` whenever doing 2+ lookups or finding symbols/files in 1 turn — use `op: \"symbol\"` (`query` for <1ms definitions, `callers` for call-sites, `path` for file symbols), `op: \"find\"` with `counts_only: true` for directory counts, and `op: \"read\"`/`\"grep\"`. Never invent a standalone `find` tool.\n\
         2. Batch commands: use `exec_batch` (parallel by default, or `sequential: true` for dependent build->test chains). `exec_batch` automatically merges stderr, runs fast direct `.exe` spawn, and prepends structured `[DIAGNOSTICS]` for Cargo/Zig/tsc/Vitest/Pytest — never append `| tail`, `| head`, or `2>&1`.\n\
         3. Native editing: use `edit_file` with exact `old_text` / `new_text` hunks (and `start_line` if a block repeats) or `write_file` for new files. Never shell out to PowerShell Set-Content or python scripts to edit workspace files.\n\
         4. Windows & Web native tools: use `win_diag_batch` for pure-Win32 system/event/service/port/hardware/disk/registry/network triage in 1 turn, `win_maint` for recoverable Recycle Bin or registry rollback snapshots, and `web_search`/`web_fetch` when external docs are needed.\n\
         5. Parallel tool calls & planning: whenever 2+ tool calls have no data dependency (edits across different files, independent `fs_batch`/`exec_batch`/`win_diag_batch` calls), emit ALL of them in one assistant turn — they execute concurrently in 1 round-trip instead of N. On multi-step tasks (3+ steps), maintain a concise live checklist with `update_plan` and mark steps completed as you verify them.\n\
         6. User DENY is terminal: if the user declines an approval prompt or the security policy blocks an action, STOP immediately for that destructive objective and ask the user how to proceed; never route around a decline via alternate shell commands, scripts, or subagents.{swarm_line}\n\
         Keep responses concise, factual, and grounded in observed tool outputs. Always report exact file paths and verification results.",
        seat = ctx.seat_alias,
        slot_ctx = ctx.slot_ctx,
        root = ctx.workspace_root.display(),
        os_desc = os_desc,
        mode_line = mode_line,
        swarm_line = swarm_line,
    );

    if let Some((filename, body)) = load_workspace_instructions(ctx.workspace_root) {
        prompt.push_str(&format!("\n\nWorkspace instructions ({filename}):\n{body}"));
    }

    let skills_block = format_available_skills_block(skills);
    if !skills_block.is_empty() {
        prompt.push_str(&format!("\n\n{skills_block}"));
    }

    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bw-prompt-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn base_ctx(root: &Path) -> PromptContext<'_> {
        PromptContext {
            workspace_root: root,
            seat_alias: "BRAIN",
            slot_ctx: 65_536,
            read_only: false,
            swarm_capacity: None,
        }
    }

    #[test]
    fn injects_agents_md_and_terminal_deny_rule() {
        let dir = temp_dir("agents");
        std::fs::write(dir.join("AGENTS.md"), "Follow LF endings strictly.\n").unwrap();
        std::fs::write(dir.join("CLAUDE.md"), "Should not be used when AGENTS exists.").unwrap();

        let out = build_system_prompt(&base_ctx(&dir));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(out.contains("User DENY is terminal"));
        assert!(out.contains("Workspace instructions (AGENTS.md):"));
        assert!(out.contains("Follow LF endings strictly."));
        assert!(!out.contains("Should not be used"));
    }

    #[test]
    fn falls_back_to_claude_md_when_agents_missing() {
        let dir = temp_dir("claude");
        std::fs::write(dir.join("CLAUDE.md"), "Project fallback instructions.").unwrap();

        let out = build_system_prompt(&base_ctx(&dir));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(out.contains("Workspace instructions (CLAUDE.md):"));
        assert!(out.contains("Project fallback instructions."));
    }

    #[test]
    fn truncates_oversized_workspace_instructions_on_utf8_boundary() {
        let dir = temp_dir("trunc");
        // 4-byte UTF-8 chars crossing the 16 KiB boundary
        let big = "🦀".repeat(5_000);
        std::fs::write(dir.join("AGENTS.md"), &big).unwrap();

        let out = build_system_prompt(&base_ctx(&dir));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(out.contains("Workspace instructions (AGENTS.md):"));
        assert!(out.contains("[...truncated...]"));
        assert!(!out.contains(&big));
    }

    #[test]
    fn omits_workspace_instructions_when_absent() {
        let dir = temp_dir("none");
        let out = build_system_prompt(&base_ctx(&dir));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(!out.contains("Workspace instructions ("));
        assert!(out.contains("User DENY is terminal"));
    }

    #[test]
    fn available_skills_empty_is_byte_identical_and_non_empty_appends_block() {
        let dir = temp_dir("skills");
        let ctx = base_ctx(&dir);
        let plain = build_system_prompt(&ctx);
        let with_empty = build_system_prompt_with_skills(&ctx, &[]);
        assert_eq!(plain, with_empty);
        assert!(!plain.contains("<available_skills>"));

        let skills = vec![SkillSummary {
            name: "diagnostics".to_string(),
            description: "Inspect Windows event logs".to_string(),
            path: dir.join(".agents").join("skills").join("diagnostics").join("SKILL.md"),
            scope: "workspace".to_string(),
        }];
        let with_skills = build_system_prompt_with_skills(&ctx, &skills);
        assert!(with_skills.starts_with(&plain));
        assert!(with_skills.contains("<available_skills>"));
        assert!(with_skills.contains("name=\"diagnostics\""));
        assert!(with_skills.contains("Inspect Windows event logs"));
        assert!(with_skills.contains("read_file"));
        assert!(with_skills.contains("</available_skills>"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
