# BW Native Agent (`bw-agent`) — Antigravity-Parity Roadmap & Swarm Plan

- **Baseline:** `main` @ `0ee4208f8` (original Waves 0–3 baseline); Waves 0–3 landed @ `af1366398`
- **Scope:** `bw-agent/` + `src-tauri/src/native_harness/` + `src/components/native-harness/` + `src/lib/nativeHarnessClient.ts`
- **Status:** Waves 0–3 landed on `main` @ `af1366398`; Wave 4 planned (Sub-waves 4A–4C)

This document defines the 5-track engineering roadmap to bring `bw-agent` to functional Antigravity workflow parity while preserving its local-inference performance architecture. All tracks are partitioned into file-isolated waves so concurrent `/swarm` workers can execute in parallel with minimal merge contention.

---

## Non-Negotiable Strengths to Preserve

Every track must keep these existing invariants intact:

1. **0 ms in-process Rust tools** (`ToolRegistry`) — no stdio/HTTP round-trip overhead for core coding, Windows diagnostic, or planning tools.
2. **Deterministic alphabetical schema ordering & immutable system prompt** (`BTreeMap` in `ToolRegistry` + once-per-session `build_system_prompt()`) — preserves 100% `llama-server` KV prefix caching across turns.
3. **Sticky physical `(engine, id_slot)` leases** (`SlotLeasePool`) — zero unintended KV eviction across root and subagent turns.
4. **Win32 Job Objects** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) — guaranteed child-tree reaping on timeout, cancel, or crash.
5. **Typed `SecurityPolicy` + hash-chained `audit.jsonl`** — every tool call (built-in, MCP, elevated, browser) routes through the same policy gate and tamper-evident log.
6. **Zero-git `CheckpointManager`** — works identically on git repos and non-git Windows servicing directories.
7. **Opt-in `--elevated-worker` UAC elevation** — authenticated loopback-TCP NDJSON worker restricted to `win_diag_batch` / `win_maint` / `exec_batch`.
8. **Raw byte multimodal passthrough** — zero CPU downscaling or client-side frame splitting (`bw-vision.cu` CUDA resize + 4× parallel NVDEC).

---

## Scope Guard & Hard Repository Invariants

- **Visuals are explicitly deferred.** Feature tracks add only minimal functional UI controls using existing semantic tokens and co-located `*.module.css` rules. No visual redesign, layout overhaul, or theme polish until all 5 feature tracks settle.
- **No real users yet — zero migration code.** No persisted-state shims, legacy-key repair, dual-read fallbacks, or versioned up-converters.
- **LF line endings everywhere.** Write UTF-8 with LF only (no CRLF, no `\r\r`, no mojibake); gated by `src/lib/repoInvariants.test.ts`.
- **Release-build process spawn (CRITICAL).** Short-lived hidden subprocesses MUST use `std::process::Command` with explicit stdio + `CREATE_NO_WINDOW`. NEVER use `tokio::process` + `CREATE_NO_WINDOW` and NEVER use `CREATE_BREAKAWAY_FROM_JOB`.
- **No bare `Instant - Duration` in `src-tauri/`.** Use `saturating_duration_since` / `checked_sub`.
- **Frontend Tauri listeners.** Always use `useTauriListen`, never raw `listen()` in `useEffect`.
- **CSS invariants.** Co-located `*.module.css`, 50 semantic tokens only (no color literals, no `rgba()`, no `backdrop-filter: blur`, no `*/` inside CSS comments, `!important <= 50`).
- **Vite/Rolldown barrels.** Never mix `type` into value re-export lists (`export { type Foo, bar }`).
- **Isolated portable build env.** Dot-source `. .\scripts\toolchain-env.ps1 -Quiet` in the same PowerShell session before any `cargo` or `npm run check` command.
- **Pinned lockfiles.** Always pass `--locked`. Wave 0 and Tracks 1, 2, 3, 4A, and 5A–5E require **zero new crates**. If optional Track 4B document extraction adds crates later, refresh locks ONLY via `cargo metadata --format-version 1` — never `cargo update`.
- **Running app rule.** NEVER kill a running `blackwell-ops` process without explicit user approval. Attach to DEV CDP `:9222` when running E2E scripts.

---

## Gap Audit Summary (Current State vs. Target State)

| # | Capability Gap | Original State (`0ee4208f8`) | Target State | Track | Primary Files | Status |
|---|---|---|---|---|---|---|
| 1 | Dual-model Plan → Execute | `/plan` is a prompt prefix; single seat per session | Read-only `BRAIN` Plan Mode + `exit_plan_mode` hand-off to `WORKER` + auto hand-back on 2× failure/steer | Track 1 | `runtime/plan_mode.rs`, `tools/plan.rs`, `policy/mod.rs`, `runtime/loop_runner.rs` | LANDED (`af1366398`) |
| 2 | Background commands & daemons | `exec_batch` blocks (max 120 s) and kills Job Object on return | `wait_ms_before_async`, `is_daemon`, `TaskManager`, `manage_task` (`list`/`status`/`send_input`/`kill`) | Track 2 | `tools/tasks.rs`, `tools/exec.rs`, `runtime/loop_runner.rs` | LANDED (`af1366398`) |
| 3 | External MCP (HTTP + Stdio) | `mcp_client.rs` has zero callers, HTTP-only, uses `Box::leak` | Unified HTTP + Stdio JSON-RPC manager, `mcp-servers.json`, zero-leak reload, settings UI | Track 3A | `tools/mcp_stdio.rs`, `tools/mcp_client.rs`, `native_harness/mod.rs` | LANDED (`af1366398`) |
| 4 | Progressive `SKILL.md` & nested `AGENTS.md` | Root `AGENTS.md` / `CLAUDE.md` only | Global + `.agents/skills/*/SKILL.md` index, nested `AGENTS.md` one-shot injection, custom `commands/*.md` | Track 3B | `runtime/skills.rs`, `runtime/prompt.rs`, `runtime/loop_runner.rs` | LANDED (`af1366398`) |
| 5 | Omni audio end-to-end | `MediaKind::{Image, Video}` only; `caps.audio` probed but unused | `MediaKind::Audio`, `input_audio` wire encoding, picker/drag-drop/composer chips | Track 4A | `llm/media.rs`, `llm/llama.rs`, `native_harness/media.rs` | LANDED (`af1366398`) |
| 6 | Agent-initiated multimodal `read_file` | Text-only `ReadFileTool`; user-attached media only | `read_file` returns image/audio/video via `ToolOutput.attachments` + doc text extract | Track 4B | `tools/fs.rs`, `llm/llama.rs`, `tools/doc_extract.rs` | LANDED (`af1366398`); `doc_extract.rs` → Sub-wave 4A |
| 7 | Disk checkpoints & subagent rehydration | RAM-only `CheckpointManager`; subagent JSONL not loaded on switch | Content-addressed disk store (25 sessions / 256 MiB) + subagent rehydration on session load | Track 5A | `runtime/checkpoint.rs`, `native_harness/mod.rs` | LANDED (`af1366398`) |
| 8 | Multi-root workspaces & artifacts | `WorkspacePolicy` always `single_root`; no artifacts dir | `native_harness_workspace_roots_set` + per-session `config/native-harness/artifacts/<session_id>/` | Track 5A | `native_harness/mod.rs`, `tools/mod.rs` | LANDED (`af1366398`) |
| 9 | Resumable subagents & git worktrees | One-shot `spawn_agents` sharing one live workspace | Retain idle `SessionState` (slot released) + `send_message` + optional `workspace: "worktree"` | Track 5B | `swarm/coordinator.rs`, `tools/swarm.rs` | LANDED (`af1366398`) |
| 10 | Structured mid-turn clarification | Binary security `ApprovalGate` only | `ask_question` tool + `InteractionGate` + multi-choice UI prompt card | Track 5C | `tools/interaction.rs`, `native_harness/mod.rs`, `NativeHarnessWorkspace.tsx` | LANDED (`af1366398`) |
| 11 | Loop resilience | Hardcoded `DEFAULT_MAX_STEPS = 32`, no 503 retry, no stall guard | Configurable `max_steps` + Continue resume, transient pre-stream backoff retry, 3-strike stall guard | Track 5D | `runtime/loop_runner.rs`, `llm/llama.rs` | LANDED (`af1366398`) |
| 12 | Cloud Adviser & loopback CDP browser | `LlamaServerClient` only; static `web_fetch` only | `RemoteApiClient` (OpenAI/Anthropic/Gemini) + opt-in loopback CDP `browser_cdp.rs` | Track 5E | `llm/cloud.rs`, `tools/browser_cdp.rs`, `src-tauri/src/secrets.rs` | LANDED (`af1366398`) |

---

## Wave 0 — Shared Contract Extensions (Prerequisite Before Wave 1)

Wave 0 lands first on the coordinator branch to freeze every cross-cutting type across the high-contention contract files. Parallel Wave 1 workers build against these exact signatures without touching shared hub files.

### `bw-agent/src/tools/mod.rs`
- Change `Tool::name(&self) -> &'static str` to `Tool::name(&self) -> &str` and `ToolRegistry.tools` from `BTreeMap<&'static str, Arc<dyn Tool>>` to `BTreeMap<String, Arc<dyn Tool>>`.
  - Removes `Box::leak` in `mcp_client.rs` so hot-reloading or disabling MCP servers never leaks memory while keeping deterministic alphabetical JSON schema ordering.
  - Add `ToolRegistry::remove(&mut self, name: &str)` / `remove_prefix(&mut self, prefix: &str)` helpers for MCP reload.
- Add to `ToolOutput`:
  ```rust
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub attachments: Vec<MediaAttachment>,
  ```
- Extend `ToolContext` with optional fields (all default to `None` in existing unit tests):
  - `pub artifacts_dir: Option<PathBuf>`
  - `pub tasks: Option<Arc<tasks::TaskManager>>` (Wave 0 provides minimal compile-ready stub trait/struct or re-export replaced cleanly by `tasks-core` in Wave 1 — keep stub API exact so `loop_runner` and `exec` compile throughout)
  - `pub interaction_gate: Option<Arc<dyn interaction::InteractionGate>>`

### `bw-agent/src/policy/mod.rs`
- Add `ToolPack::Mcp` and `ToolPack::Browser` variants to `ToolPack`.
- Add `pub mcp: bool` (default `true`) and `pub browser: bool` (default `false`) to `ToolPackPolicy`, wired into `is_enabled` and `Default`.

### `bw-agent/src/llm/media.rs` & `bw-agent/src/llm/mod.rs`
- Add `MediaKind::Audio` variant to `MediaKind`.
- Add to `ChatMessage::Tool`:
  ```rust
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  attachments: Vec<MediaAttachment>,
  ```

### `bw-agent/src/events.rs`
Add typed `AgentEvent` variants (preserving `#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]`):
- `PlanPhaseChanged { turn_id: String, phase: String, seat_id: String }`
- `PlanReadyForExecution { turn_id: String, request_id: String, plan: String, summary: String, target_seat_id: String, requires_approval: bool }`
- `PlanApprovalResolved { request_id: String, action: String, feedback: Option<String> }`
- `BackgroundTaskUpdated { task_id: String, cmd: String, status: String, is_daemon: bool, exit_code: Option<i32>, elapsed_ms: u64 }`
- `QuestionRequested { request_id: String, turn_id: String, questions: Vec<QuestionSpec> }`
- `QuestionResolved { request_id: String, answers: Vec<QuestionAnswer> }`
- `StepLimitReached { turn_id: String, steps: u32, max_steps: u32 }`

*(Keep `QuestionSpec` / `QuestionAnswer` defined in `events.rs` or re-exported from `tools/interaction.rs` so `events.rs` has zero dependency on tool internals.)*

### `src/lib/nativeHarnessClient.ts`
- Mirror `NativeMediaKind = "image" | "video" | "audio"`.
- Mirror `mcp: boolean` and `browser: boolean` on `NativeToolPackPolicy`.
- Mirror the 7 new `AgentEvent` union variants so TypeScript consumers stay strictly typed from Wave 0 onward.

---

## Track Specifications

### Track 1 — Dual-Model Plan → Execute Protocol (`BRAIN` → `WORKER` Hand-off)

**Goal:** Turn `/plan` into a real dual-model engineering workflow: `BRAIN` investigates read-only, produces an executable plan, hands off to the fast `WORKER` seat on approval (or automatically if configured), and automatically receives control back on repeated failure, ambiguity, or user steer.

- **New file:** `bw-agent/src/runtime/plan_mode.rs`
  - `TurnPhase::{Normal, Planning, Executing}`
  - `PlanApprovalAction::{Proceed, Revise, Cancel}`
  - `PlanApprovalRequest { request_id, session_id, turn_id, plan, summary, target_seat_id }`
  - `PlanApprovalOutcome { action: PlanApprovalAction, feedback: Option<String> }`
  - `PlanModeController` tracking active phase, pending plan text, consecutive failure counter (`HAND_BACK_FAILURE_THRESHOLD = 2`), and review trigger flags.
- **Modified:** `bw-agent/src/tools/plan.rs`
  - Add root-only `ExitPlanModeTool` (`exit_plan_mode { plan, summary, target_role? }`) — allowed in ReadOnly/Planning mode; triggers transition request from `Planning` → `Executing`.
  - Add root-only `RequestPlanReviewTool` (`request_plan_review { reason, status_report }`) — allows `WORKER` to hand control back to `BRAIN` mid-execution when assumptions break.
- **Modified:** `bw-agent/src/policy/mod.rs`
  - Enforce `TurnPhase::Planning` as a hard read-only gate inside `check_policy` / dispatch **without mutating the tool schema list**, keeping the `llama-server` KV prefix 100% cached across phase transitions.
- **Modified:** `bw-agent/src/runtime/loop_runner.rs`
  - Add dual-client turn loop (`run_turn_dual` / optional `worker_client` on `RunTurnConfig` or runtime params):
    - `Planning` runs on `BRAIN` (read-only gate active).
    - `exit_plan_mode` emits `PlanReadyForExecution`, awaits `PlanApprovalGate` (unless `auto_approve_plan == true`), then switches active client to `WORKER` and emits `PlanPhaseChanged { phase: "executing", seat_id }`.
    - `Revise` keeps phase in `Planning` and injects user feedback into `BRAIN`.
    - `Cancel` terminates the turn cleanly.
    - During `Executing`, 2 consecutive tool failures, a stall-guard trigger, `request_plan_review`, or incoming user steer emits `PlanPhaseChanged { phase: "planning", seat_id: brain }` and hands back `[plan review]` with a concise status report.
- **Host / UI:**
  - `src-tauri/src/native_harness/mod.rs`: add `plan_mode: bool`, `auto_approve_plan: bool`, `worker_seat_id: Option<String>` to `native_harness_turn_start`; add `native_harness_respond_plan_approval`.
  - `src/components/native-harness/NativeHarnessWorkspace.tsx`: wire `/plan` to real `planMode: true`, render inline Plan Review card (`PROCEED` / `REVISE` + feedback input / `CANCEL`), show phase badge (`BRAIN·PLAN` → `WORKER·EXEC`).
- **Tests (`bw-agent/tests/integration_turn_loop.rs`):**
  - Mock dual-client tests verifying: (a) mutating tools denied during `Planning`, (b) `exit_plan_mode` hand-off from `BRAIN` to `WORKER`, (c) `Revise` feedback loops back to `BRAIN`, (d) 2 consecutive tool failures automatically hand back to `BRAIN`.

---

### Track 2 — Background Commands, Daemons & `manage_task`

**Goal:** Remove the 120 s blocking ceiling on `exec_batch` and enable non-blocking builds, dev servers, watchers, and interactive stdin control without blocking turns or leaking orphan processes.

- **New file:** `bw-agent/src/tools/tasks.rs`
  - `TaskManager`: owns active & completed tasks (`task_id`, `cmd`, `cwd`, `is_daemon`, `status: Running | Exited | Killed`, `exit_code`, `started_at`, `elapsed_ms`).
  - Spawn strictly via `std::process::Command` + `CREATE_NO_WINDOW` + dedicated Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
  - 512 KiB ring-buffered combined stdout/stderr log per task (drained by reader thread so child pipes never block).
  - Kept stdin pipe (`ChildStdin`) for `send_input`.
  - Completion notification queue drained by `loop_runner.rs` between steps (non-daemon tasks emit notifications).
  - `shutdown_all()` + `Drop` terminates every active Job Object cleanly.
  - `ManageTaskTool` (`manage_task`): actions `list`, `status { task_id, tail_bytes? }`, `send_input { task_id, input }`, `kill { task_id }`.
- **Modified:** `bw-agent/src/tools/exec.rs`
  - Raise synchronous `MAX_TIMEOUT_MS` from `120_000` to `600_000` (10 min; `DEFAULT_TIMEOUT_MS` remains `30_000`).
  - Add optional `wait_ms_before_async` (`500..=60_000`) and `is_daemon: bool` (when `cmds.len() == 1` and `ctx.tasks.is_some()`):
    - If process exits within `wait_ms_before_async`, return inline output identically to today.
    - If still running at the deadline (or `is_daemon: true`), hand ownership of child + Job Object to `TaskManager` and return `{ taskId, status: "running", isDaemon, initialOutput }`.
- **Loop / Host / UI:**
  - `bw-agent/src/runtime/loop_runner.rs`: drain completed non-daemon task notifications between steps and inject compact `[BACKGROUND TASK COMPLETED]` message + emit `BackgroundTaskUpdated`.
  - `src-tauri/src/native_harness/mod.rs`: own per-session `Arc<TaskManager>`, call `shutdown_all()` in `NativeHarnessManager::shutdown()`, expose `native_harness_tasks_list` and `native_harness_task_kill`.
  - `src/components/native-harness/NativeHarnessWorkspace.tsx`: minimal active-task indicator pill + popover list with `KILL`.
- **Tests (`bw-agent/src/tools/tasks.rs` + `exec.rs`):**
  - Fast command finishes inline before `wait_ms_before_async`.
  - Slow command promotes to background task and completes cleanly.
  - `status` tails ring buffer accurately under >512 KiB output.
  - `send_input` round-trips through stdin echo process.
  - `kill` terminates child + grandchild tree via Job Object.
  - `Drop` reaps running daemons cleanly.

---

### Track 3 — Extensibility: External MCP (HTTP + Stdio), Progressive `SKILL.md`, Nested `AGENTS.md` & Custom Slash Commands

#### 3A — MCP Manager (HTTP + Stdio)
- **New file:** `bw-agent/src/tools/mcp_stdio.rs`
  - Line-delimited JSON-RPC 2.0 client over `std::process::Command` + `CREATE_NO_WINDOW` + Win32 Job Object.
  - Full handshake: `initialize` → `notifications/initialized` → `tools/list` → `tools/call`.
  - Supports per-call timeout, `CancellationToken` abort, stderr capture (bounded tail for diagnostics), and clean process shutdown on drop.
- **Modified:** `bw-agent/src/tools/mcp_client.rs`
  - Unified `McpServerConfig { id, enabled, require_approval, transport: Http { endpoint_url, bearer_token_secret_key? } | Stdio { command, args, env } }`.
  - Eliminate `Box::leak` by using Wave 0 string-keyed `ToolRegistry` (`mcp__<server_id>__<tool_name>`).
  - Reclassify pack from `ToolPack::Web` to `ToolPack::Mcp`.
  - Provide `McpManager` helper to connect, register, unload, and reload servers without restarting the app.
- **Host / UI:**
  - Config path: `{app_root}/config/native-harness/mcp-servers.json`.
  - Optional bearer token lookup via `src-tauri/src/secrets.rs` (never persisted in JSON).
  - IPC: `native_harness_mcp_list`, `native_harness_mcp_save`, `native_harness_mcp_reload`.
  - Minimal MCP server list + add/toggle/reload controls in `NativeSettingsPopover.tsx`.

#### 3B — Progressive `SKILL.md`, Nested `AGENTS.md` & Custom Slash Commands
- **New file:** `bw-agent/src/runtime/skills.rs`
  - Scans `{app_root}/config/native-harness/skills/*/SKILL.md` (global) and `<workspace>/.agents/skills/*/SKILL.md` (workspace overrides global on duplicate `name`).
  - Parses YAML frontmatter (`name` + `description` only — lightweight parser, zero new crates) to build a compact `<available_skills>` index for the system prompt. Full `SKILL.md` body is read on demand by the agent via `read_file` when relevant.
  - Scans `commands/*.md` (global + `<workspace>/.agents/commands/*.md`) for disk-backed custom slash commands.
  - Helper `discover_nested_agents_md(workspace_root, accessed_path, seen: &mut HashSet<PathBuf>) -> Vec<(PathBuf, String)>` walking ancestor directories strictly between `workspace_root` (exclusive — root is already in system prompt) and `accessed_path.parent()` (inclusive).
- **Modified:** `bw-agent/src/runtime/prompt.rs`
  - Accept optional `skills: &[SkillSummary]` on `PromptContext` and append the compact `<available_skills>` block inside `build_system_prompt()`.
- **Modified:** `bw-agent/src/runtime/loop_runner.rs`
  - Maintain per-session `seen_instruction_dirs: HashSet<PathBuf>`; on first file read/edit inside a subdirectory containing `AGENTS.md` or `CLAUDE.md`, append its contents once as a `[DIRECTORY INSTRUCTIONS]` note to the tool output (keeps system prompt + KV prefix 100% immutable!).
- **Host / UI:**
  - IPC: `native_harness_list_skills`, `native_harness_list_commands`.
  - Merge custom commands into `/` slash autocomplete in `NativeHarnessWorkspace.tsx`.
- **Tests:**
  - Stdio MCP mock server round-trip (JSON-RPC init + list + call + cancel).
  - Reload test verifying tools are cleanly removed and re-added with zero leaked names.
  - `SKILL.md` frontmatter parse + workspace precedence override test.
  - Nested `AGENTS.md` one-shot injection test (injected once, never duplicated on second read in same dir).

---

### Track 4 — Omni Audio + Agent-Initiated Multimodal `read_file` & Optional Document Extraction

#### 4A — Omni Audio End-to-End (Zero New Crates)
- **Modified:** `bw-agent/src/llm/media.rs`
  - Classify `.wav`, `.mp3`, `.flac`, `.ogg`, `.m4a`, `.aac`, `.opus` and corresponding MIME types as `MediaKind::Audio`.
  - Add `audio_format_for_mime(mime: &str) -> &'static str` (`"wav"`, `"mp3"`, `"flac"`, `"ogg"`, `"m4a"`, `"aac"`, `"opus"`).
- **Modified:** `bw-agent/src/llm/llama.rs`
  - Encode `MediaKind::Audio` parts as `{ "type": "input_audio", "input_audio": { "data": "<base64>", "format": "<fmt>" } }` when `caps.audio == true`.
  - When `caps.audio == false`, omit raw binary payload and include a concise metadata notice explaining the active seat lacks audio input support.
- **Host / UI:**
  - `src-tauri/src/native_harness/media.rs`: allow audio extensions in `native_harness_pick_media_files`, staging, and drag-drop.
  - `src/components/native-harness/NativeHarnessWorkspace.tsx`: render compact audio chip with filename/size and disable audio warning hint if selected seat reports `audio: false`.

#### 4B — Agent-Initiated Multimodal `read_file` (+ Optional Gated Doc Extraction)
- **Modified:** `bw-agent/src/tools/fs.rs` (`ReadFileTool`)
  - Before UTF-8 text reading, check `classify_media_path(&path)`:
    - Validate file exists and `size_bytes <= MAX_MEDIA_BYTES`.
    - Return metadata text (`kind`, `mime`, `size`, absolute path) plus `ToolOutput.attachments = vec![MediaAttachment { ... }]` so the agent can inspect generated screenshots, plots, videos, or audio files mid-turn.
    - Respect `ReadOnly` / `WorkspacePolicy` read rules identically to text reads.
- **Modified:** `bw-agent/src/llm/llama.rs`
  - Serialize `ChatMessage::Tool.attachments` as multimodal content parts when supported by the target `llama-server` chat template.
  - **Live-server verification required in Wave 2:** verify against the running `llama-server` build whether `role: "tool"` accepts multimodal array content directly; if a template only accepts media on `role: "user"`, emit a clean synthetic follow-up user attachment carrier referencing the `tool_call_id` so the agent still sees/hears the file reliably.
- **Optional gated sub-task (post-Wave 1 decision):** `bw-agent/src/tools/doc_extract.rs` for `.pdf`/`.docx`/`.xlsx`/`.pptx` text extraction. Not part of the zero-new-crate Wave 1 path; if opted in later, add only pure-Rust crates (`zip` deflate-only + `lopdf`) and refresh lockfiles strictly with `cargo metadata --format-version 1`.
- **Tests:**
  - Audio MIME/extension/format helper unit tests.
  - `llama.rs` wire-encoding snapshot-free structural assertions for `input_audio` when `caps.audio = true` vs metadata fallback when `caps.audio = false`.
  - `ReadFileTool` unit tests returning `ToolOutput.attachments` for PNG/WAV files and rejecting oversized files.

---

### Track 5 — Persistence, Conversational Subagents, Clarification, Loop Resilience & Frontier Adviser

#### 5A — Persistent Checkpoints, Subagent Rehydration, Multi-Root Workspaces & Session Artifacts
- **Modified:** `bw-agent/src/runtime/checkpoint.rs`
  - Add optional disk backing under `{app_root}/config/native-harness/checkpoints/<session_id>/`:
    - `manifest.json` storing turn buckets, relative paths, diffs, line counts, `existed_before`, `reverted`, and SHA-256 blob hashes.
    - `blobs/<sha256>` storing content-addressed pre-turn bytes (deduplicated across turns).
  - Enforce bounded retention on session flush: max **25 sessions** and max **256 MiB** total blob cache (oldest sessions pruned first).
  - Keep pure in-memory `CheckpointManager::new(root)` constructor unchanged for unit tests.
- **Modified:** `src-tauri/src/native_harness/mod.rs`
  - `native_harness_session_load`: scan `<session_id>__*.jsonl` files and return rehydrated `subagents` summaries/transcripts in the load response.
  - Add `native_harness_workspace_roots_set` IPC to configure multi-root `WorkspacePolicy`.
  - Create per-session `{app_root}/config/native-harness/artifacts/<session_id>/` and pass as `ToolContext.artifacts_dir` (auto-allowed for read/write outside the git repo working tree).

#### 5B — Conversational Resumable Subagents (`send_message`) & Isolated Git Worktrees
- **Modified:** `bw-agent/src/swarm/coordinator.rs`
  - Retain finished subagent `SessionState` in memory after releasing its physical `SlotLease` (zero wasted GPU slots while idle).
  - Add `send_message(agent_id, message)` to re-acquire a matching seat lease and continue that subagent's existing conversation with full prior context/KV transcript.
  - Add optional `workspace: Option<SubagentWorkspaceMode>` (`Inherit` default, `Worktree`) on `SpawnAgentSpec`:
    - `Worktree` creates an isolated detached worktree (`git worktree add --detach <tmp_dir> HEAD`) using `std::process::Command` + `CREATE_NO_WINDOW`.
    - Captures `git diff --stat` summary into `SubagentReport` on completion.
    - Cleans up worktrees cleanly via `git worktree remove --force` on `control_agent` cleanup or session deletion.
- **Modified:** `bw-agent/src/tools/swarm.rs`
  - Register root-only `SendMessageTool` (`send_message { agent_id, message }`).
  - Expose optional `workspace: "inherit" | "worktree"` on `spawn_agents`.

#### 5C — Structured Mid-Turn Clarification (`ask_question`)
- **New file:** `bw-agent/src/tools/interaction.rs`
  - `InteractionGate` trait (`request_questions(&self, req: QuestionRequest) -> BoxFuture<QuestionResponse>`).
  - `AskQuestionTool` (`ask_question { questions: [{ question, options, multi_select? }] }`) — non-mutating, explicitly allowed in `ReadOnly` and `Planning` modes.
- **Host / UI:**
  - `src-tauri/src/native_harness/mod.rs`: `TauriInteractionGate` + `native_harness_respond_question` IPC (resolved cleanly on cancel or shutdown).
  - `src/components/native-harness/NativeHarnessWorkspace.tsx`: inline multi-choice question card supporting single/multi-select and a free-text "Other" input.

#### 5D — Loop Resilience (`max_steps`, Transient Retry, Stall Detector)
- **Modified:** `bw-agent/src/runtime/loop_runner.rs`
  - Raise default `max_steps` from `32` to `64` (configurable `16..=256`).
  - On hitting `max_steps`, emit `StepLimitReached { turn_id, steps, max_steps }` instead of a hard error so the UI can offer a 1-click **CONTINUE** resumption.
  - Add 3-strike identical-failure stall detector (same `(tool_name, args_hash, error_prefix)` 3 times in a row):
    - In `Normal` mode: inject a `[LOOP GUARD]` hint directing the model to change approach or ask the user.
    - In `Executing` (Plan → Execute) mode: trigger automatic hand-back to `BRAIN`.
- **Modified:** `bw-agent/src/llm/llama.rs`
  - Cancel-aware bounded exponential backoff retry (**max 3 attempts: 250 ms → 750 ms → 2000 ms**) ONLY on pre-stream transient errors (`503`, `429`, slot-busy JSON error, connection reset before first SSE chunk). Never retry after streaming has started or on cancellation.

#### 5E — Frontier Cloud "Adviser" `ModelClient` & Optional Loopback CDP Browser Pack
- **New file:** `bw-agent/src/llm/cloud.rs`
  - `RemoteApiClient` implementing `ModelClient` for `ModelProviderKind::{CloudOpenAi, CloudAnthropic, CloudGemini}` using existing `reqwest` streaming SSE (zero new crates).
  - Supports text, tool calls, reasoning deltas where available, and graceful capability flags (`supports_slot_pinning: false`, `supports_cache_prompt: false`).
- **Modified:** `src-tauri/src/secrets.rs`
  - Add `openai_api_key`, `anthropic_api_key`, `gemini_api_key` to `SECRET_DEFINITIONS`.
  - Expose configured cloud models as virtual `adviser` seats in `native_harness_list_seats` (keys stay backend-only).
- **New file:** `bw-agent/src/tools/browser_cdp.rs`
  - Opt-in `ToolPack::Browser` (default **OFF**).
  - Minimal zero-extra-crate RFC 6455 WebSocket client over `tokio::net::TcpStream` restricted strictly to allowlisted loopback `127.0.0.1:<port>` CDP endpoints (e.g., Blackwell OPS DEV WebView2 `:9222`).
  - Actions: `navigate`, `snapshot_dom`, `eval_js`, `click`, `type_text`, `screenshot` (returns PNG via Track 4 `ToolOutput.attachments`).

---

## Swarm Execution Architecture (For a Fresh `/swarm` Session)

### Shared-File Contention Map

Only **5 hub files** experience multi-track edits. Workers MUST NEVER touch a hub file outside their assigned wave/slice:

1. `bw-agent/src/events.rs` — frozen in **Wave 0** (coordinator).
2. `bw-agent/src/tools/mod.rs` — frozen in **Wave 0** (coordinator).
3. `bw-agent/src/runtime/loop_runner.rs` — owned exclusively by `loop-host` in **Wave 2**.
4. `src-tauri/src/native_harness/mod.rs` — owned exclusively by `loop-host` in **Wave 2**.
5. `src/components/native-harness/NativeHarnessWorkspace.tsx` — owned exclusively by `ui-wire` in **Wave 3**.

### 4-Wave Execution Matrix

| Wave | Worker | Workspace | Owned Files | Depends On | Suggested Commit |
|---|---|---|---|---|---|
| **0** | Coordinator | `inherit` | `bw-agent/src/tools/mod.rs`, `bw-agent/src/policy/mod.rs`, `bw-agent/src/llm/media.rs`, `bw-agent/src/llm/mod.rs`, `bw-agent/src/events.rs`, `src/lib/nativeHarnessClient.ts` | — | `feat(bw-agent): prepare Wave 0 shared contracts for Antigravity parity` |
| **1** | `plan-core` | `share` | `bw-agent/src/runtime/plan_mode.rs`, `bw-agent/src/tools/plan.rs` | Wave 0 | `feat(bw-agent): add dual-model plan mode controller and hand-off tools` |
| **1** | `tasks-core` | `share` | `bw-agent/src/tools/tasks.rs`, `bw-agent/src/tools/exec.rs` | Wave 0 | `feat(bw-agent): add async TaskManager, daemon mode, and manage_task` |
| **1** | `ext-core` | `share` | `bw-agent/src/tools/mcp_stdio.rs`, `bw-agent/src/tools/mcp_client.rs`, `bw-agent/src/runtime/skills.rs`, `bw-agent/src/runtime/prompt.rs` | Wave 0 | `feat(bw-agent): add stdio MCP transport, skill discovery, and nested AGENTS.md` |
| **1** | `media-core` | `share` | `bw-agent/src/llm/media.rs`, `bw-agent/src/llm/llama.rs`, `bw-agent/src/tools/fs.rs` | Wave 0 | `feat(bw-agent): add omni audio wire encoding, retry backoff, and multimodal read_file` |
| **1** | `persist-swarm` | `share` | `bw-agent/src/runtime/checkpoint.rs`, `bw-agent/src/tools/interaction.rs`, `bw-agent/src/swarm/coordinator.rs`, `bw-agent/src/tools/swarm.rs` | Wave 0 | `feat(bw-agent): add disk checkpoints, ask_question, resumable subagents, and worktrees` |
| **2** | `loop-host` | `share` | `bw-agent/src/runtime/loop_runner.rs`, `bw-agent/tests/integration_turn_loop.rs`, `src-tauri/src/native_harness/{mod.rs,media.rs}`, `src-tauri/src/main.rs`, `src-tauri/src/secrets.rs` | Wave 1 merged | `feat(harness): integrate Waves 1-5 into loop_runner and Tauri host adapter` |
| **2** | `cloud-cdp` | `share` | `bw-agent/src/llm/cloud.rs`, `bw-agent/src/tools/browser_cdp.rs` | Wave 1 merged | `feat(bw-agent): add frontier cloud ModelClient and loopback CDP browser pack` |
| **3** | `ui-wire` | `share` | `src/lib/nativeHarnessClient.ts`, `src/lib/nativeHarnessClient.test.ts`, `src/components/native-harness/NativeHarnessWorkspace.tsx`, `src/components/native-harness/NativeSettingsPopover.tsx`, `scripts/native-harness-e2e.mjs` | Wave 2 merged | `feat(harness-ui): wire plan review, tasks, MCP, skills, audio, and ask_question` |
| **3** | `verifier` | `inherit` (read-only) | Verification only (no edits) | Wave 3 merged | — |

### Merge & Verification Discipline
1. Merge each wave back into the coordinator branch before starting the next wave.
2. Run `cargo test --locked --manifest-path bw-agent/Cargo.toml` after Wave 0, after Wave 1 merge, and after Wave 2 merge.
3. Run the full verification gate after Wave 3 merge:
   ```powershell
   . .\scripts\toolchain-env.ps1 -Quiet
   npm run check:lock
   npm run check
   cargo test --locked --manifest-path bw-agent/Cargo.toml
   git diff --check
   ```
4. If any registered IPC contract type changes in `src-tauri/src/ipc_contract.rs`, run:
   ```powershell
   . .\scripts\toolchain-env.ps1 -Quiet
   cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored regenerate_ipc_wire_keys
   ```
5. Optional live DEV smoke (attach only — never launch a duplicate DEV instance):
   ```powershell
   curl http://127.0.0.1:9222/json/list
   node scripts/native-harness-e2e.mjs all
   ```
   New E2E scenarios added by `ui-wire` in `scripts/native-harness-e2e.mjs`: `plan-handoff`, `bg-task`, `ask-question`, `audio-media`.

---

## Fresh-Session `/swarm` Kickoff Prompt

Paste this in a new session to launch execution cleanly:

```text
/swarm Execute docs/BW-AGENT-ROADMAP.md starting at Wave 0.
Respect every invariant in AGENTS.md and the Scope Guard in docs/BW-AGENT-ROADMAP.md
(visual styling deferred, LF line endings, std::process + CREATE_NO_WINDOW, zero new crates
in Waves 0-3, --locked cargo, dot-source scripts/toolchain-env.ps1 -Quiet, never kill running
blackwell-ops). Land and verify Wave 0 first, then fan out Wave 1 workers (plan-core,
tasks-core, ext-core, media-core, persist-swarm) with workspace:"share" following exact
file ownership in the 4-Wave Execution Matrix. Merge and test between each wave.
```

---

## Wave 4 — Parity Testing, Document Extraction, Scheduled Automations & UX Polish

Waves 0–3 landed cleanly on `main` @ `af1366398`. Wave 4 closes out parity verification, promotes pure-Rust document extraction from optional Track 4B, adds persistent scheduled automations, and lands deferred visual/UX polish under strict repository invariants.

### Sub-wave 4A — Parallel Core Tracks (3 Workers, `workspace: "share"`)

1. **`qa-stress` — Parity Integration Matrix & Live E2E Scorecard**
   - **Owned files:** `bw-agent/tests/integration_parity_matrix.rs`, `scripts/native-harness-e2e.mjs`
   - **Scope:**
     - 10-point deterministic parity integration matrix in `integration_parity_matrix.rs` exercising the full Waves 0–3 tool, policy, plan hand-off, task, MCP, skill/nested-AGENTS, multimodal, checkpoint/rehydration, resumable-subagent/worktree, `ask_question`, and loop-resilience surface.
     - Attach-only CDP `:9222` `parity` E2E suite in `scripts/native-harness-e2e.mjs` (never launches a duplicate DEV instance).
     - Enforces KV prefix hit rate `>= 85%`.
     - Probes live `llama-server` multimodal `role: "tool"` handling directly (verifying array content support vs. synthetic follow-up user attachment fallback).
     - Writes structured scorecard via `--out tmp/parity-report.json`.

2. **`doc-extract` — Pure-Rust Document Extraction (Promoted Track 4B)**
   - **Owned files:** `bw-agent/src/tools/doc_extract.rs`, `bw-agent/src/tools/fs.rs`, `bw-agent/Cargo.toml` (+ lockfiles refreshed **ONLY** via `cargo metadata --format-version 1`, never `cargo update`)
   - **Scope:**
     - Pure-Rust text extraction for `.docx`, `.xlsx`, `.pptx` (`zip`, deflate-only) and `.pdf` (`lopdf`).
     - Wired into `ReadFileTool` in `bw-agent/src/tools/fs.rs` alongside existing text and multimodal branches, preserving `WorkspacePolicy` and `ReadOnly` rules.
     - Enforces strict page, sheet, and byte bounds to prevent context blow-ups or archive bombs.

3. **`sched-auto` — Timers & 5-Field Cron Scheduler**
   - **Owned files:** `bw-agent/src/runtime/scheduler.rs`, `bw-agent/src/tools/schedule.rs`, `bw-agent/src/runtime/mod.rs`, `bw-agent/src/tools/mod.rs`
   - **Scope:**
     - One-shot timers (`duration_seconds`) and 5-field cron runner supporting `max_iterations`.
     - Persists schedules to `{app_root}/config/native-harness/automations.json`.
     - Enforces safe unattended defaults: `ReadOnly` / `Block` policy for scheduled runs.
     - Clean cancellation and join on shutdown (`scheduler.shutdown()`).

### Post-4A Host Bridge (`sched-wire`)

- **Owned files:** `src-tauri/src/native_harness/mod.rs`, `src-tauri/src/main.rs`, `src/lib/nativeHarnessClient.ts`, `src/lib/nativeHarnessClient.test.ts`
- **Scope:**
  - Wire scheduler lifecycle into `NativeHarnessManager`, calling `scheduler.shutdown()` on shutdown/app exit.
  - Register Tauri IPC commands: `native_harness_schedules_list`, `native_harness_schedule_toggle`, `native_harness_schedule_delete`.
  - Mirror typed client wrappers and unit tests in `src/lib/nativeHarnessClient.ts` (+ `.test.ts`).
  - Regenerate IPC wire keys if any registered contract type changes.

### Sub-wave 4B — UX & Visual Polish (`ui-polish`)

- **Owned files:** `src/components/native-harness/NativeHarnessWorkspace.{tsx,module.css}`, `src/components/native-harness/NativeSettingsPopover.{tsx,module.css}`, `src/components/native-harness/NativeDiffDrawer.{tsx,module.css}`
- **Scope:**
  - Unified header layout tuned for 1080p minimum, 1440p recommended, and 4K optimal.
  - Consistent interactive card grammar across plan review, `ask_question`, background tasks, and tool/status surfaces.
  - 4-tab `NativeSettingsPopover`: `Policy & Packs` | `MCP & Skills` | `Cloud Advisers` | `Schedules & Roots`.
  - Clean media attachment chips and seat-capability hints (image/video/audio).
  - Strict CSS invariants: co-located `*.module.css`, 50 semantic tokens only (no color literals, no `rgba()`, no `backdrop-filter: blur`, no `*/` inside CSS comments, `!important <= 50`).

### Sub-wave 4C — Final Verification (`verifier-2`, read-only)

- **Owned files:** None (read-only audit)
- **Scope:**
  - Run full verification gate after dot-sourcing `. .\scripts\toolchain-env.ps1 -Quiet`:
    - `npm run check:lock`
    - `npm run check`
    - `cargo test --locked --manifest-path bw-agent/Cargo.toml`
    - `git diff --check`
  - Optional attach-only DEV `:9222` E2E run:
    - `node scripts/native-harness-e2e.mjs parity --out tmp/parity-report.json`
  - Report a single concise PASS/FAIL table covering every gate and scorecard metric.

### Wave 4 Execution Matrix

| Sub-wave | Worker | Workspace | Owned Files | Depends On |
|---|---|---|---|---|
| **4A** | `qa-stress` | `share` | `bw-agent/tests/integration_parity_matrix.rs`, `scripts/native-harness-e2e.mjs` | `main` @ `af1366398` |
| **4A** | `doc-extract` | `share` | `bw-agent/src/tools/doc_extract.rs`, `bw-agent/src/tools/fs.rs`, `bw-agent/Cargo.toml` (+ `cargo metadata` lock refresh) | `main` @ `af1366398` |
| **4A** | `sched-auto` | `share` | `bw-agent/src/runtime/scheduler.rs`, `bw-agent/src/tools/schedule.rs`, `bw-agent/src/runtime/mod.rs`, `bw-agent/src/tools/mod.rs` | `main` @ `af1366398` |
| **Post-4A** | `sched-wire` | `share` | `src-tauri/src/native_harness/mod.rs`, `src-tauri/src/main.rs`, `src/lib/nativeHarnessClient.ts`, `src/lib/nativeHarnessClient.test.ts` | Sub-wave 4A merged |
| **4B** | `ui-polish` | `share` | `src/components/native-harness/NativeHarnessWorkspace.{tsx,module.css}`, `src/components/native-harness/NativeSettingsPopover.{tsx,module.css}`, `src/components/native-harness/NativeDiffDrawer.{tsx,module.css}` | `sched-wire` merged |
| **4C** | `verifier-2` | `inherit` (read-only) | Verification only (no edits) | Sub-wave 4B merged |
