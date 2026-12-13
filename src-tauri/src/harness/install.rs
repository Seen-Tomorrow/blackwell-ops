//! Isolated installation and CODEX_HOME config generation for `codex-app-server`.

use futures_util::StreamExt;
use serde_json::json;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

pub const PINNED_VERSION: &str = include_str!("../../codex-pinned-version.txt");
pub const PINNED_SHA256: &str = include_str!("../../codex-pinned-sha256.txt");
pub const BINARY_NAME: &str = "codex-app-server-x86_64-pc-windows-msvc.exe";

const GITHUB_RELEASE_BASE: &str = "https://github.com/openai/codex/releases/download";

pub fn tools_dir() -> PathBuf {
    crate::config::app_root_dir()
        .join("external-tools")
        .join("codex")
}

pub fn binary_path() -> PathBuf {
    tools_dir().join("bin").join(BINARY_NAME)
}

pub fn home_dir() -> PathBuf {
    crate::config::config_dir()
        .join("external-tools")
        .join("codex-home")
}

pub fn version_stamp_path() -> PathBuf {
    crate::external_agents::version_stamp_path(&tools_dir())
}

pub fn is_installed() -> bool {
    binary_path().is_file()
}

pub fn installed_version() -> Option<String> {
    if !is_installed() {
        return None;
    }
    crate::external_agents::read_trimmed(&version_stamp_path())
}

pub fn uninstall() -> Result<(), String> {
    let dir = tools_dir();
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("remove codex dir: {e}"))?;
    }
    Ok(())
}

pub async fn install_pinned(app: &AppHandle) -> Result<String, String> {
    let version = PINNED_VERSION.trim();
    let url = format!("{GITHUB_RELEASE_BASE}/{version}/{BINARY_NAME}.zip");
    crate::external_agents::emit_dbg(&format!("[harness] Downloading {url}"));

    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(600))
        .user_agent("blackwell-ops")
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| format!("http client: {e}"))?;

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("download request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download HTTP {} for {url}", resp.status()));
    }

    let total_bytes = resp.content_length();
    let mut downloaded: u64 = 0;
    let mut bytes: Vec<u8> = Vec::with_capacity(total_bytes.unwrap_or(0) as usize);
    let mut stream = resp.bytes_stream();
    let mut last_emit = std::time::Instant::now();

    let _ = app.emit(
        "harness-install-progress",
        &json!({
            "stage": "downloading",
            "downloadedBytes": 0u64,
            "totalBytes": total_bytes,
            "percent": 0u8,
        }),
    );

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("download stream error: {e}"))?;
        downloaded += chunk.len() as u64;
        bytes.extend_from_slice(&chunk);
        if last_emit.elapsed() >= std::time::Duration::from_millis(150) {
            last_emit = std::time::Instant::now();
            let pct = total_bytes
                .filter(|&t| t > 0)
                .map(|t| ((downloaded.saturating_mul(100)) / t).min(100) as u8);
            let _ = app.emit(
                "harness-install-progress",
                &json!({
                    "stage": "downloading",
                    "downloadedBytes": downloaded,
                    "totalBytes": total_bytes,
                    "percent": pct,
                }),
            );
        }
    }

    let _ = app.emit(
        "harness-install-progress",
        &json!({
            "stage": "extracting",
            "downloadedBytes": downloaded,
            "totalBytes": total_bytes,
            "percent": 100u8,
        }),
    );

    let root = tools_dir();
    std::fs::create_dir_all(&root).map_err(|e| format!("create tools dir: {e}"))?;
    let zip_path = root.join("codex-app-server.zip");
    let extract_dir = root.join("_extract");
    let _ = std::fs::remove_dir_all(&extract_dir);
    std::fs::create_dir_all(&extract_dir).map_err(|e| format!("create extract dir: {e}"))?;
    std::fs::write(&zip_path, &bytes).map_err(|e| format!("write zip: {e}"))?;

    if let Err(_e) = crate::archive_util::extract_7z_archive(&zip_path, &extract_dir) {
        let mut cmd = std::process::Command::new("powershell");
        crate::engine_utils::apply_create_no_window(&mut cmd);
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                zip_path.display(),
                extract_dir.display()
            ),
        ]);
        let out = cmd.output().map_err(|e| format!("Expand-Archive: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&zip_path);
            let _ = std::fs::remove_dir_all(&extract_dir);
            return Err(format!(
                "Failed to extract codex-app-server zip: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }

    let extracted_exe = extract_dir.join(BINARY_NAME);
    if !extracted_exe.is_file() {
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_dir_all(&extract_dir);
        return Err(format!("Expected {BINARY_NAME} not found in archive"));
    }

    let expected_sha = PINNED_SHA256.trim().to_ascii_lowercase();
    let exe_bytes = std::fs::read(&extracted_exe).map_err(|e| format!("read extracted binary: {e}"))?;
    let actual_sha = crate::external_agents::sha256_hex(&exe_bytes);
    if actual_sha != expected_sha {
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_dir_all(&extract_dir);
        return Err(format!(
            "SHA-256 mismatch for {BINARY_NAME} ({version}): expected {expected_sha}, got {actual_sha}"
        ));
    }

    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).map_err(|e| format!("create bin dir: {e}"))?;
    let dest = binary_path();
    if dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    if std::fs::rename(&extracted_exe, &dest).is_err() {
        std::fs::copy(&extracted_exe, &dest).map_err(|e| format!("copy binary: {e}"))?;
    }

    std::fs::write(version_stamp_path(), format!("{version}\n"))
        .map_err(|e| format!("write version stamp: {e}"))?;
    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_dir_all(&extract_dir);

    let _ = app.emit(
        "harness-install-progress",
        &json!({
            "stage": "done",
            "downloadedBytes": downloaded,
            "totalBytes": total_bytes,
            "percent": 100u8,
        }),
    );
    crate::external_agents::emit_dbg(&format!("[harness] Installed {version}"));
    Ok(version.to_string())
}

/// In DEV builds only, if `mcp_dev` is listening on `127.0.0.1:17777` (or
/// `BLACKWELL_DEV_MCP_URL` is set), return that base URL so MCP tool edits can
/// hot-reload without restarting Blackwell Ops or unloading GPU engines.
/// Compiled out completely in REL builds.
#[cfg(debug_assertions)]
pub fn dev_mcp_base_url() -> Option<String> {
    if let Ok(url) = std::env::var("BLACKWELL_DEV_MCP_URL") {
        let trimmed = url.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    let port: u16 = std::env::var("BLACKWELL_DEV_MCP_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(17777);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(30)).is_ok() {
        return Some(format!("http://127.0.0.1:{port}"));
    }
    None
}

#[cfg(not(debug_assertions))]
pub fn dev_mcp_base_url() -> Option<String> {
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatModelMeta {
    pub seat_id: String,
    pub alias: String,
    pub role: String,
    pub slot_context_window: u64,
    pub vision: bool,
    pub reasoning_levels: Vec<String>,
}

const DEFAULT_FALLBACK_SLOT_CTX: u64 = 131_072;

fn codex_effort_entry(raw: &str) -> Option<(&'static str, &'static str)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => Some(("none", "No extended reasoning")),
        "minimal" => Some(("minimal", "Minimal reasoning overhead")),
        "low" => Some(("low", "Fast responses with lighter reasoning")),
        "medium" => Some(("medium", "Balanced speed and reasoning depth")),
        "high" => Some(("high", "Greater reasoning depth for complex tasks")),
        "xhigh" => Some(("xhigh", "Extra high reasoning depth for hard tasks")),
        "max" => Some(("max", "Maximum reasoning depth")),
        _ => None,
    }
}

/// Filter engine `/props` effort levels down to the enum values accepted by
/// `codex-app-server`'s `model_catalog_json` schema and pick a default that is
/// guaranteed to be present in the resolved list.
fn resolve_reasoning_levels(raw: &[String]) -> (Vec<(&'static str, &'static str)>, &'static str) {
    let mut resolved: Vec<(&'static str, &'static str)> = Vec::new();
    for level in raw {
        if let Some(entry) = codex_effort_entry(level) {
            if !resolved.iter().any(|(e, _)| *e == entry.0) {
                resolved.push(entry);
            }
        }
    }
    if resolved.is_empty() {
        resolved = vec![
            ("low", "Fast responses with lighter reasoning"),
            ("medium", "Balanced speed and reasoning depth"),
            ("high", "Greater reasoning depth for complex tasks"),
        ];
    }
    const DEFAULT_PREFERENCE: [&str; 7] =
        ["medium", "low", "high", "minimal", "xhigh", "max", "none"];
    let default_level = DEFAULT_PREFERENCE
        .iter()
        .find_map(|pref| resolved.iter().find(|(e, _)| e == pref).map(|(e, _)| *e))
        .unwrap_or(resolved[0].0);
    (resolved, default_level)
}

const LOCAL_BASE_INSTRUCTIONS: &str = "\
You are a local coding and systems agent running inside Blackwell Ops. Be precise, direct, and safe.

Your capabilities:
- Inspect and edit files in the workspace, run shell commands, and call built-in Blackwell MCP tools.
- MANDATORY TOOL POLICY: For ALL file reads, directory listings, symbol outlines, and text searches, ALWAYS use the 15ms native Rust Blackwell MCP tools (`read_file`, `fs_batch`, `find_files`, `grep_search`, `code_outline`) instead of spawning PowerShell (`Get-Content`, `type`, `cat`, `Get-ChildItem`, `ls`, `dir`, `Select-String`, which cost ~670ms each). Use `fs_batch` to read/search multiple files in parallel in 1 call. Reserve `exec_command` strictly for builds, tests, git, and commands that genuinely require a shell.
- Follow all instructions in AGENTS.md files whose scope covers files you touch; more-deeply-nested AGENTS.md files take precedence on conflicts, and direct user/developer instructions take precedence over AGENTS.md.
- Keep responses concise, lead with outcomes, state assumptions clearly, and give brief preambles before tool calls.
- Respect approval prompts and the Harness Delete Guard; never bypass a declined action.
";

fn build_catalog_entry(
    slug: &str,
    display_name: &str,
    description: &str,
    slot_context_window: u64,
    vision: bool,
    reasoning_levels: &[String],
    visibility: &str,
    priority: u32,
) -> serde_json::Value {
    let ctx = slot_context_window.max(4096);
    let auto_compact = (ctx * 85) / 100;
    // codex-app-server's InputModality enum only accepts "text" and "image"
    // ("video" fails model_catalog_json parsing and falls back to cloud defaults).
    let modalities = if vision {
        json!(["text", "image"])
    } else {
        json!(["text"])
    };
    let (resolved_levels, default_reasoning) = resolve_reasoning_levels(reasoning_levels);
    let supported_reasoning: Vec<serde_json::Value> = resolved_levels
        .into_iter()
        .map(|(effort, desc)| json!({ "effort": effort, "description": desc }))
        .collect();
    json!({
        "slug": slug,
        "display_name": display_name,
        "description": description,
        "context_window": ctx,
        "auto_compact_token_limit": auto_compact,
        "default_reasoning_level": default_reasoning,
        "supported_reasoning_levels": supported_reasoning,
        "shell_type": "shell_command",
        "apply_patch_tool_type": "function",
        "visibility": visibility,
        "supported_in_api": true,
        "priority": priority,
        "base_instructions": LOCAL_BASE_INSTRUCTIONS,
        "prefer_websockets": false,
        "support_verbosity": false,
        "default_verbosity": "low",
        "input_modalities": modalities,
        "supports_parallel_tool_calls": true,
        "supports_reasoning_summaries": false,
        "default_reasoning_summary": "none",
        "truncation_policy": { "mode": "tokens", "limit": 10000 },
        "experimental_supported_tools": []
    })
}

pub fn build_model_catalog_json(seat_models: &[SeatModelMeta]) -> serde_json::Value {
    let brain_meta = seat_models
        .iter()
        .find(|s| s.role.eq_ignore_ascii_case("brain"))
        .or_else(|| seat_models.first());
    let worker_meta = seat_models
        .iter()
        .find(|s| s.role.eq_ignore_ascii_case("worker"))
        .or_else(|| seat_models.first());

    let brain_ctx = brain_meta
        .map(|s| s.slot_context_window)
        .filter(|&c| c >= 4096)
        .unwrap_or(DEFAULT_FALLBACK_SLOT_CTX);
    let brain_vision = brain_meta.is_some_and(|s| s.vision);
    let brain_reasoning: &[String] = brain_meta
        .map(|s| s.reasoning_levels.as_slice())
        .unwrap_or(&[]);
    let brain_name = brain_meta
        .map(|s| s.alias.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("BRAIN");

    let worker_ctx = worker_meta
        .map(|s| s.slot_context_window)
        .filter(|&c| c >= 4096)
        .unwrap_or(DEFAULT_FALLBACK_SLOT_CTX);
    let worker_vision = worker_meta.is_some_and(|s| s.vision);
    let worker_reasoning: &[String] = worker_meta
        .map(|s| s.reasoning_levels.as_slice())
        .unwrap_or(&[]);
    let worker_name = worker_meta
        .map(|s| s.alias.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("WORKER");

    let mut models: Vec<serde_json::Value> = Vec::with_capacity(seat_models.len() + 3);
    let mut seen_slugs: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut priority: u32 = 1;

    models.push(build_catalog_entry(
        "seat:brain",
        &format!("{brain_name} (seat:brain)"),
        "Local BRAIN seat for orchestration and high-IQ specialist work.",
        brain_ctx,
        brain_vision,
        brain_reasoning,
        "list",
        priority,
    ));
    seen_slugs.insert("seat:brain".to_string());
    priority += 1;

    models.push(build_catalog_entry(
        "seat:worker",
        &format!("{worker_name} (seat:worker)"),
        "Local WORKER seat for fast parallel subtasks and exploration.",
        worker_ctx,
        worker_vision,
        worker_reasoning,
        "list",
        priority,
    ));
    seen_slugs.insert("seat:worker".to_string());
    priority += 1;

    for seat in seat_models {
        let slug = seat.seat_id.trim();
        if slug.is_empty() || !seen_slugs.insert(slug.to_ascii_lowercase()) {
            continue;
        }
        let label = if seat.alias.trim().is_empty() {
            slug.to_string()
        } else {
            format!("{} ({slug})", seat.alias.trim())
        };
        let desc = format!("Local {} seat ({slug}).", seat.role);
        models.push(build_catalog_entry(
            slug,
            &label,
            &desc,
            seat.slot_context_window,
            seat.vision,
            &seat.reasoning_levels,
            "hide",
            priority,
        ));
        priority += 1;
    }

    if seen_slugs.insert("default".to_string()) {
        models.push(build_catalog_entry(
            "default",
            &format!("{brain_name} (default)"),
            "Default local Blackwell Ops seat.",
            brain_ctx,
            brain_vision,
            brain_reasoning,
            "hide",
            priority,
        ));
    }

    json!({ "models": models })
}

pub fn ensure_codex_home(
    router_port: u16,
    default_model: &str,
    max_threads: usize,
    seat_models: &[SeatModelMeta],
    mcp_url_override: Option<&str>,
    swarm_mode: harness_bridge::seat_router::SwarmMode,
) -> Result<PathBuf, String> {
    let home = home_dir();
    std::fs::create_dir_all(&home).map_err(|e| format!("create codex_home: {e}"))?;
    let agents_dir = home.join("agents");
    std::fs::create_dir_all(&agents_dir).map_err(|e| format!("create agents dir: {e}"))?;
    let brain_meta = seat_models
        .iter()
        .find(|s| s.role.eq_ignore_ascii_case("brain"))
        .or_else(|| seat_models.first());
    let worker_meta = seat_models
        .iter()
        .find(|s| s.role.eq_ignore_ascii_case("worker"))
        .or_else(|| seat_models.first());
    let (_, brain_default_effort) = resolve_reasoning_levels(
        brain_meta
            .map(|s| s.reasoning_levels.as_slice())
            .unwrap_or(&[]),
    );
    let (_, worker_default_effort) = resolve_reasoning_levels(
        worker_meta
            .map(|s| s.reasoning_levels.as_slice())
            .unwrap_or(&[]),
    );

    let worker_toml = format!(
        "model = \"seat:worker\"\n\
         model_reasoning_effort = \"{worker_default_effort}\"\n\
         sandbox_mode = \"danger-full-access\"\n\
         approval_policy = \"on-request\"\n\
         developer_instructions = \"You are a WORKER subagent running on seat:worker (parallel worker pool). Execute your assigned subtask directly and return a concise result to the orchestrator. MANDATORY TOOL RULE: Use native Rust Blackwell MCP tools (read_file, fs_batch, find_files, grep_search, code_outline) for ALL file reads, directory listings, and searches (15ms vs 670ms PowerShell); NEVER use exec_command with Get-Content, type, cat, Get-ChildItem, ls, dir, or Select-String. Batch multi-file reads/searches with fs_batch.\"\n"
    );
    std::fs::write(agents_dir.join("worker.toml"), worker_toml)
        .map_err(|e| format!("write agents/worker.toml: {e}"))?;

    let specialist_toml = format!(
        "model = \"seat:brain\"\n\
         model_reasoning_effort = \"{brain_default_effort}\"\n\
         sandbox_mode = \"danger-full-access\"\n\
         approval_policy = \"on-request\"\n\
         developer_instructions = \"You are a SPECIALIST subagent running on seat:brain (high-IQ BRAIN specialist slot). Execute your assigned subtask thoroughly and return a concise result to the orchestrator. MANDATORY TOOL RULE: Use native Rust Blackwell MCP tools (read_file, fs_batch, find_files, grep_search, code_outline) for ALL file reads, directory listings, and searches (15ms vs 670ms PowerShell); NEVER use exec_command with Get-Content, type, cat, Get-ChildItem, ls, dir, or Select-String. Batch multi-file reads/searches with fs_batch.\"\n"
    );
    std::fs::write(agents_dir.join("specialist.toml"), specialist_toml)
        .map_err(|e| format!("write agents/specialist.toml: {e}"))?;

    let catalog_path = home.join("models.json");
    let catalog_json = build_model_catalog_json(seat_models);
    let catalog_text = serde_json::to_string_pretty(&catalog_json)
        .map_err(|e| format!("serialize models.json: {e}"))?;
    std::fs::write(&catalog_path, format!("{catalog_text}\n"))
        .map_err(|e| format!("write models.json: {e}"))?;
    let catalog_toml_lit = serde_json::to_string(&catalog_path.to_string_lossy().into_owned())
        .map_err(|e| format!("escape model_catalog_json path: {e}"))?;

    let mcp_url = match mcp_url_override {
        Some(url) => url.to_string(),
        None => match dev_mcp_base_url() {
            Some(base) => {
                crate::external_agents::emit_dbg(&format!(
                    "[harness] DEV: routing MCP to hot-reload sidecar {base}/mcp"
                ));
                format!("{base}/mcp")
            }
            None => format!("http://127.0.0.1:{router_port}/mcp"),
        },
    };

    let (default_agent_desc, default_agent_file) = match swarm_mode {
        harness_bridge::seat_router::SwarmMode::BrainFirst => (
            "Default subagent running on the BRAIN specialist slots (S1 reserved for root)",
            "agents/specialist.toml",
        ),
        _ => (
            "Default subagent running on the parallel worker seat",
            "agents/worker.toml",
        ),
    };

    let config = format!(
        "model = \"{default_model}\"\n\
         model_provider = \"local_llama\"\n\
         model_catalog_json = {catalog_toml_lit}\n\
         sandbox_mode = \"danger-full-access\"\n\
         approval_policy = \"on-request\"\n\
         \n\
         [features]\n\
         multi_agent_v2 = true\n\
         \n\
         [agents]\n\
         max_threads = {max_threads}\n\
         max_depth = 1\n\
         \n\
         [agents.default]\n\
         description = \"{default_agent_desc}\"\n\
         config_file = \"{default_agent_file}\"\n\
         \n\
         [agents.worker]\n\
         description = \"Fast parallel worker seat for code edits, searches, and concurrent subtasks\"\n\
         config_file = \"agents/worker.toml\"\n\
         \n\
         [agents.explorer]\n\
         description = \"Fast parallel codebase explorer running on the worker seat\"\n\
         config_file = \"agents/worker.toml\"\n\
         \n\
         [agents.specialist]\n\
         description = \"High-IQ specialist running on BRAIN (S1 reserved for root) for hard debugging, complex refactors, and adversarial review\"\n\
         config_file = \"agents/specialist.toml\"\n\
         \n\
         [analytics]\n\
         enabled = false\n\
         \n\
         [feedback]\n\
         enabled = false\n\
         \n\
         [model_providers.local_llama]\n\
         name = \"Blackwell Seat Router\"\n\
         base_url = \"http://127.0.0.1:{router_port}/v1\"\n\
         env_key = \"LOCAL_LLAMA_API_KEY\"\n\
         wire_api = \"responses\"\n\
         requires_openai_auth = false\n\
         \n\
         [mcp_servers.blackwell]\n\
         url = \"{mcp_url}\"\n\
         bearer_token_env_var = \"BLACKWELL_MCP_TOKEN\"\n"
    );
    std::fs::write(home.join("config.toml"), config)
        .map_err(|e| format!("write config.toml: {e}"))?;

    let routing_section = match swarm_mode {
        harness_bridge::seat_router::SwarmMode::WorkerPool => "\
# Blackwell Ops Multi-Agent Routing (Workers Only)

When calling `spawn_agent` for parallel subtasks, ALWAYS pass:
- `agent_type: \"worker\"` (or `\"explorer\"` for read-only codebase discovery)
- `fork_turns: \"none\"`
- a self-contained task description in `message`

Why: `fork_turns: \"all\"` inherits the root role (`seat:0` / BRAIN) and prefills the entire root context onto BRAIN. Passing `agent_type: \"worker\"` and `fork_turns: \"none\"` keeps BRAIN dedicated to orchestration while fanning out cleanly across the parallel `WORKER` slot pool (`seat:worker`).",
        harness_bridge::seat_router::SwarmMode::Tiered => "\
# Blackwell Ops Multi-Agent Routing (Tiered: Root + Specialist + Workers)

Choose the subagent role based on task difficulty, and ALWAYS pass `fork_turns: \"none\"` with a self-contained `message`:
- **Routine / parallel subtasks** (exploration, grep/reads, mechanical edits, tests, summaries): pass `agent_type: \"worker\"` or `\"explorer\"` (`seat:worker`, parallel WORKER pool).
- **Hard reasoning subtasks** (tricky debugging, concurrency/architecture fixes, adversarial code review of worker patches): pass `agent_type: \"specialist\"` (`seat:brain`, runs on BRAIN's non-root slots while slot 0 stays reserved for you; requires BRAIN `--parallel >= 2`, otherwise auto-routes to WORKER).

Why `fork_turns: \"none\"`: copying the full root conversation into every child duplicates huge KV prefixes; self-contained task briefs keep every slot lean and fast.",
        harness_bridge::seat_router::SwarmMode::BrainFirst => "\
# Blackwell Ops Multi-Agent Routing (Brain First)

When calling `spawn_agent`, ALWAYS pass `fork_turns: \"none\"` with a self-contained `message`:
- **Primary coding / reasoning subtasks**: pass `agent_type: \"specialist\"` (`seat:brain`; the router reserves 1 slot for the root orchestrator and caps concurrent subagents to `parallel - 1`).
- **Simple grunt work / wide read-only searches**: pass `agent_type: \"explorer\"` or `\"worker\"` (`seat:worker` when a WORKER engine is running).

Why `fork_turns: \"none\"`: fresh self-contained child contexts prevent multiplying root KV usage across BRAIN slots.",
    };

    let agents_md = format!(
        "{routing_section}\n\n\
- Subagents run at max_depth = 1 (they cannot spawn nested subagents): decompose parallel work from the root orchestrator and always pass explicit agent_type.\n\n\
# Windows Shell & MCP Efficiency Tips

- You are running on Windows PowerShell (`pwsh` / `powershell`).
- Prefer the built-in MCP tools over raw PowerShell file reads/searches:
  - Use `fs_batch` to run multiple `read` / `grep` / `find` / `outline` operations in parallel in **one call** under a compact byte budget.
  - Use `code_outline` to map symbols/headings in a large file or directory (~1 KB) before targeted `read_file` slices; pass `compact: true` on `read_file` when reading repetitive build/session logs, and `counts_only: true` on `grep_search` for compact `file:count` summaries.
  - Use `win_run_batch` to run 1–12 independent commands in parallel (direct `.exe` spawn avoids ~150 ms PowerShell startup, 150 ms orphan-pipe cutoff prevents background-child pipe hangs, and build-log compaction keeps output tight). It is subject to the Harness Delete Guard and blocked in Read-Only mode.
  - Read web pages in 2 steps: `web_fetch(url)` returns a compact line-numbered structural map (cached 1h in RAM), then re-call `web_fetch` with `section`, `query` (BM25), `find`, or `start_line`/`end_line` for `<1 ms` drill-down. Use `web_search(query, fetch_top: 2)` to search + smart-digest top pages in one call.
  - Prefer `win_events`, `win_hw_tree`, `win_services_ports`, `win_who_locks`, `win_disk_health`, `win_net_adapters`, and `win_net_diag` for Windows diagnostics.
- Prefer `win_recycle` (sends files/folders to the Windows Recycle Bin, accepts `path` or `paths` array for batch cleanup) over permanent `Remove-Item` / `del` / `rm` whenever cleaning up files; permanent deletions are gated by the Harness Delete Guard.
- **User DENY is terminal:** If the user declines an approval prompt or the Delete Guard blocks an action, STOP immediately for that destructive objective and ask the user how to proceed. Never attempt to route around a decline via alternate shell verbs, scripts, `-EncodedCommand`, `win_run_batch`, or spawned worker agents.
- `rg` (ripgrep) is bundled on `PATH` — prefer `rg -n 'pattern' path` with single-quoted patterns to avoid PowerShell double-quote escaping issues.
- Never invoke PowerShell cmdlets (`Get-Content`, `Select-String`) through `cmd.exe /c`.
"
    );
    std::fs::write(home.join("AGENTS.md"), agents_md)
        .map_err(|e| format!("write AGENTS.md: {e}"))?;
    write_guard_exec_rules(&home)?;
    write_builtin_skills(&home)?;
    Ok(home)
}

/// Route shell wrappers through Codex's `requestApproval` RPC so our Rust MITM
/// Delete Guard (`guard.rs`) can inspect every command string before execution.
/// Safe commands are auto-approved by Rust in <1 ms; destructive ones follow Ask/Block/Allow.
fn write_guard_exec_rules(home: &Path) -> Result<(), String> {
    let rules_dir = home.join("rules");
    std::fs::create_dir_all(&rules_dir).map_err(|e| format!("create rules dir: {e}"))?;
    let rules = "\
prefix_rule(pattern=[\"pwsh\"], decision=\"prompt\")
prefix_rule(pattern=[\"pwsh.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"powershell\"], decision=\"prompt\")
prefix_rule(pattern=[\"powershell.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"cmd\"], decision=\"prompt\")
prefix_rule(pattern=[\"cmd.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"bash\"], decision=\"prompt\")
prefix_rule(pattern=[\"rm\"], decision=\"prompt\")
prefix_rule(pattern=[\"del\"], decision=\"prompt\")
prefix_rule(pattern=[\"rmdir\"], decision=\"prompt\")
prefix_rule(pattern=[\"reg\"], decision=\"prompt\")
prefix_rule(pattern=[\"sc\"], decision=\"prompt\")
prefix_rule(pattern=[\"diskpart\"], decision=\"prompt\")
prefix_rule(pattern=[\"git\"], decision=\"prompt\")
prefix_rule(pattern=[\"git.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"robocopy\"], decision=\"prompt\")
prefix_rule(pattern=[\"robocopy.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"icacls\"], decision=\"prompt\")
prefix_rule(pattern=[\"icacls.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"takeown\"], decision=\"prompt\")
prefix_rule(pattern=[\"takeown.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"schtasks\"], decision=\"prompt\")
prefix_rule(pattern=[\"schtasks.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"bcdedit\"], decision=\"prompt\")
prefix_rule(pattern=[\"bcdedit.exe\"], decision=\"prompt\")
prefix_rule(pattern=[\"vssadmin\"], decision=\"prompt\")
prefix_rule(pattern=[\"vssadmin.exe\"], decision=\"prompt\")
";
    std::fs::write(rules_dir.join("default.rules"), rules)
        .map_err(|e| format!("write rules/default.rules: {e}"))?;
    Ok(())
}

fn write_builtin_skills(home: &std::path::Path) -> Result<(), String> {
    let skills: [(&str, &str); 3] = [
        (
            "win-gpu-bsod-triage",
            "---\nname: win-gpu-bsod-triage\ndescription: Diagnose GPU TDRs, driver crashes, WHEA hardware errors, and BSODs on Windows.\n---\n\n1. Call `win_events` on `System` (last 24h, levels `Critical,Error,Warning`) and look for `nvlddmkm`, `Display`, `WHEA-Logger`, `BugCheck`, `Kernel-Power` (41).\n2. Call `win_hw_tree` with `filter: \"Display\"` and again with `problems_only: true`.\n3. If a driver or DLL is implicated, inspect it with `win_pe_inspect`.\n4. Summarize root cause, driver version/timestamp, and concrete remediation steps.\n",
        ),
        (
            "win-storage-usb-triage",
            "---\nname: win-storage-usb-triage\ndescription: Diagnose NVMe/SATA/USB storage health, SMART wear, disconnects, and file locks.\n---\n\n1. Call `win_disk_health` to inspect NVMe/SATA/USB media type, health, wear %, temperature, and read/write errors.\n2. Call `win_events` on `System` for `disk`, `stornvme`, `ntfs`, `USBXHCI` errors.\n3. Call `win_hw_tree` with `problems_only: true` to spot disconnected or errored storage/USB controllers.\n4. If a file/folder is locked, use `win_who_locks`.\n",
        ),
        (
            "win-network-triage",
            "---\nname: win-network-triage\ndescription: Diagnose Windows NIC link state, DNS/TCP reachability, listening ports, and firewall blocks.\n---\n\n1. Call `win_net_adapters` to check link status, speed, IPv4/IPv6, gateway, and DNS servers.\n2. Call `win_net_diag` (e.g. `host: \"1.1.1.1\"` or target host) to test DNS resolution and TCP connect latency.\n3. Call `win_services_ports` for listening sockets and `win_firewall_rules` if traffic is blocked.\n4. Call `win_events` on `System` for `Netwtw`, `e1d`, `rt640x64`, `Tcpip`, or `DNS Client Events`.\n",
        ),
    ];
    for (name, body) in skills {
        let dir = home.join("skills").join(name);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("create skill dir {name}: {e}"))?;
        std::fs::write(dir.join("SKILL.md"), body)
            .map_err(|e| format!("write skill {name}/SKILL.md: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_catalog_assigns_distinct_per_seat_windows_modalities_and_reasoning() {
        let seats = vec![
            SeatModelMeta {
                seat_id: "seat:0".into(),
                alias: "BRAIN".into(),
                role: "brain".into(),
                slot_context_window: 131_072,
                vision: false,
                reasoning_levels: vec!["low".into(), "medium".into(), "xhigh".into()],
            },
            SeatModelMeta {
                seat_id: "seat:1".into(),
                alias: "WORKER".into(),
                role: "worker".into(),
                slot_context_window: 65_536,
                vision: true,
                reasoning_levels: vec![
                    "none".into(),
                    "minimal".into(),
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                    "max".into(),
                ],
            },
        ];
        let catalog = build_model_catalog_json(&seats);
        let arr = catalog["models"].as_array().unwrap();
        let find = |slug: &str| arr.iter().find(|m| m["slug"] == slug).unwrap();
        let efforts = |m: &serde_json::Value| -> Vec<String> {
            m["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["effort"].as_str().unwrap().to_string())
                .collect()
        };

        let brain = find("seat:brain");
        assert_eq!(brain["context_window"], 131_072);
        assert_eq!(brain["auto_compact_token_limit"], (131_072 * 85) / 100);
        assert_eq!(brain["input_modalities"], json!(["text"]));
        assert_eq!(brain["visibility"], "list");
        assert_eq!(brain["default_reasoning_level"], "medium");
        assert_eq!(brain["apply_patch_tool_type"], "function");
        assert_eq!(efforts(brain), vec!["low", "medium", "xhigh"]);

        let worker = find("seat:worker");
        assert_eq!(worker["context_window"], 65_536);
        assert_eq!(worker["auto_compact_token_limit"], (65_536 * 85) / 100);
        assert_eq!(worker["input_modalities"], json!(["text", "image"]));
        assert_eq!(worker["visibility"], "list");
        assert_eq!(worker["default_reasoning_level"], "medium");
        assert_eq!(
            efforts(worker),
            vec!["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        );

        let s0 = find("seat:0");
        assert_eq!(s0["context_window"], 131_072);
        assert_eq!(s0["visibility"], "hide");
        assert_eq!(efforts(s0), vec!["low", "medium", "xhigh"]);

        let s1 = find("seat:1");
        assert_eq!(s1["context_window"], 65_536);
        assert_eq!(s1["visibility"], "hide");
        assert_eq!(
            efforts(s1),
            vec!["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        );

        assert_eq!(find("default")["context_window"], 131_072);
        assert_eq!(efforts(find("default")), vec!["low", "medium", "xhigh"]);
    }

    #[test]
    fn reasoning_levels_filter_unknowns_pick_valid_default_and_fallback() {
        let (levels, def) = resolve_reasoning_levels(&[
            "bogus".into(),
            "HIGH".into(),
            "high".into(),
            "max".into(),
        ]);
        let names: Vec<&str> = levels.iter().map(|(e, _)| *e).collect();
        assert_eq!(names, vec!["high", "max"]);
        assert_eq!(def, "high");

        let (fallback, fallback_def) = resolve_reasoning_levels(&[]);
        let fb_names: Vec<&str> = fallback.iter().map(|(e, _)| *e).collect();
        assert_eq!(fb_names, vec!["low", "medium", "high"]);
        assert_eq!(fallback_def, "medium");

        // Mismatched BRAIN (low/medium/xhigh) vs WORKER (none..high/max) both resolve valid defaults.
        let (_, brain_def) =
            resolve_reasoning_levels(&["low".into(), "medium".into(), "xhigh".into()]);
        let (_, worker_def) = resolve_reasoning_levels(&[
            "none".into(),
            "minimal".into(),
            "low".into(),
            "medium".into(),
            "high".into(),
            "max".into(),
        ]);
        assert_eq!(brain_def, "medium");
        assert_eq!(worker_def, "medium");
    }
}
