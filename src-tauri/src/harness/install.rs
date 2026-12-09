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

pub fn ensure_codex_home(
    router_port: u16,
    default_model: &str,
    max_threads: usize,
    context_window: Option<u64>,
    mcp_url_override: Option<&str>,
) -> Result<PathBuf, String> {
    let home = home_dir();
    std::fs::create_dir_all(&home).map_err(|e| format!("create codex_home: {e}"))?;
    let agents_dir = home.join("agents");
    std::fs::create_dir_all(&agents_dir).map_err(|e| format!("create agents dir: {e}"))?;
    std::fs::write(
        agents_dir.join("worker.toml"),
        "model = \"seat:worker\"\nsandbox_mode = \"danger-full-access\"\napproval_policy = \"on-request\"\n",
    )
        .map_err(|e| format!("write agents/worker.toml: {e}"))?;

    let ctx_lines = match context_window.filter(|&c| c >= 4096) {
        Some(ctx) => {
            let auto_compact = (ctx * 85) / 100;
            format!(
                "model_context_window = {ctx}\n\
                 model_auto_compact_token_limit = {auto_compact}\n"
            )
        }
        None => String::new(),
    };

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

    let config = format!(
        "model = \"{default_model}\"\n\
         model_provider = \"local_llama\"\n\
         sandbox_mode = \"danger-full-access\"\n\
         approval_policy = \"on-request\"\n\
         {ctx_lines}\
         \n\
         [features]\n\
         multi_agent_v2 = true\n\
         \n\
         [agents]\n\
         max_threads = {max_threads}\n\
         max_depth = 1\n\
         \n\
         [agents.default]\n\
         description = \"Default subagent running on the parallel worker seat\"\n\
         config_file = \"agents/worker.toml\"\n\
         \n\
         [agents.worker]\n\
         description = \"Fast parallel worker seat for code edits, searches, and concurrent subtasks\"\n\
         config_file = \"agents/worker.toml\"\n\
         \n\
         [agents.explorer]\n\
         description = \"Fast parallel codebase explorer running on the worker seat\"\n\
         config_file = \"agents/worker.toml\"\n\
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

    let agents_md = "\
# Blackwell Ops Multi-Agent Routing

When calling `spawn_agent` for parallel subtasks, ALWAYS pass:
- `agent_type: \"worker\"`
- `fork_turns: \"none\"`
- a self-contained task description in `message`

Why: `fork_turns: \"all\"` inherits the root role (`seat:0` / 1-slot BRAIN) and prefills the entire root context onto BRAIN, serializing workers. Passing `agent_type: \"worker\"` and `fork_turns: \"none\"` fans out cleanly across the parallel `WORKER` slot pool (`seat:worker`).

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
";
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
