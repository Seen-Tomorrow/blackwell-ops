//! Isolated installation and CODEX_HOME config generation for `codex-app-server`.

use futures_util::StreamExt;
use serde_json::json;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter};

pub const PINNED_VERSION: &str = include_str!("../../codex-pinned-version.txt");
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

pub fn ensure_codex_home(
    router_port: u16,
    default_model: &str,
    max_threads: usize,
) -> Result<PathBuf, String> {
    let home = home_dir();
    std::fs::create_dir_all(&home).map_err(|e| format!("create codex_home: {e}"))?;
    let agents_dir = home.join("agents");
    std::fs::create_dir_all(&agents_dir).map_err(|e| format!("create agents dir: {e}"))?;
    std::fs::write(agents_dir.join("worker.toml"), "model = \"seat:worker\"\n")
        .map_err(|e| format!("write agents/worker.toml: {e}"))?;

    let config = format!(
        "model = \"{default_model}\"\n\
         model_provider = \"local_llama\"\n\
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
         requires_openai_auth = false\n"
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
";
    std::fs::write(home.join("AGENTS.md"), agents_md)
        .map_err(|e| format!("write AGENTS.md: {e}"))?;
    Ok(home)
}
