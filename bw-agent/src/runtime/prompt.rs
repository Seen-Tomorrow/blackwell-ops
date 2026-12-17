//! Immutable, KV-cache-first system prompt builder.
//!
//! Constructed ONCE at session start and never mutated mid-session so
//! `llama-server` keeps the entire system + tool-schema prefix 100% cached.

use crate::swarm::SlotCapacitySnapshot;
use std::path::Path;

pub struct PromptContext<'a> {
    pub workspace_root: &'a Path,
    pub seat_alias: &'a str,
    pub slot_ctx: u64,
    pub read_only: bool,
    pub swarm_capacity: Option<SlotCapacitySnapshot>,
}

pub fn build_system_prompt(ctx: &PromptContext<'_>) -> String {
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
            "\n6. Native swarm orchestration: physical capacity = {} subagent slot(s) (mode={}, brain_spare={}, worker={}). Root owns S0; each subagent holds a sticky physical slot until done. Batch parallel subtasks in one `spawn_agents` call matching physical slots (use `explorer` for read-only recon, `worker` for scoped edits/tests, `specialist` for hard reasoning), then call `wait_agents`.",
            cap.total_subagent_slots, cap.swarm_mode, cap.brain_spare_slots, cap.worker_slots
        ),
        _ => String::new(),
    };

    format!(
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
         5. Parallel tool calls & planning: whenever 2+ tool calls have no data dependency (edits across different files, independent `fs_batch`/`exec_batch`/`win_diag_batch` calls), emit ALL of them in one assistant turn — they execute concurrently in 1 round-trip instead of N. On multi-step tasks (3+ steps), maintain a concise live checklist with `update_plan` and mark steps completed as you verify them.{swarm_line}\n\
         Keep responses concise, factual, and grounded in observed tool outputs. Always report exact file paths and verification results.",
        seat = ctx.seat_alias,
        slot_ctx = ctx.slot_ctx,
        root = ctx.workspace_root.display(),
        os_desc = os_desc,
        mode_line = mode_line,
        swarm_line = swarm_line,
    )
}
