//! Reactor Foundry — isolated build service for compiling llama.cpp providers.
//!
//! Directory policy (see FOUNDRY_DIRECTORY_STRUCTURE_MAP.md §1, §5, §6):
//!   engines/<provider_id>/llama.cpp/   — kept source tree (git clone/pull target, reused for incremental builds)
//!   engines/<provider_id>/work/         — CMake build trees kept between runs when fingerprint matches
//!   artifacts/<provider_id>/<env>/Release/ — **SACRED** — only written on successful validation; automatic cleanup never touches it
//!
//! Build flow: clone/pull into llama.cpp, configure+build into a temp tree under work/build-{env}/,
//! on success copy the Release artifacts into the sacred artifacts tree.
//! `work/build-{profile}/` is retained when the cmake fingerprint matches (incremental); cleared on
//! flag change, configure fail (cold path), or explicit CLEAR CACHE. Never use work/ as a runtime binary path.
//! No build-* directories are ever created inside llama.cpp anymore.


mod artifacts;
mod batch;
pub(crate) mod cmake;
mod fstree;
mod git;
mod progress;

pub use batch::foundry_kill_all_children;
pub use progress::BuildEdgeProgress;
pub(crate) use artifacts::publish_artifacts_to_sacred;
pub(crate) use batch::{
    batch_script_text, clear_pids, failure_detail, kill_all_children, run_foundry_batch_streaming,
    with_child_pids,
};
pub(crate) use cmake::{
    check_foundry_core_binaries, cmd_escape_batch, dir_size_bytes, format_bytes_label,
    foundry_batch_script_paths, foundry_cache_fingerprint, foundry_cmake_build_target_args,
    foundry_cmake_build_targets, foundry_compiler_launcher_flags, foundry_keep_work_cache,
    foundry_release_candidate_dirs, get_default_cmake_flags, is_windows_vs_tail_batch_flake,
    merge_mandatory_cmake_flags, nuke_foundry_build_dir_on_configure_fail,
    nuke_foundry_work_tree_on_exit, prepare_foundry_build_dir, resolve_template_type,
    user_pins_compiler_launcher, write_foundry_cache_key, FOUNDRY_EXTRA_BINARIES,
};
pub use git::FoundrySourcePreview;
pub(crate) use git::{
    apply_foundry_github_pr, apply_foundry_vendor_patches, backup_foundry_src_dirty_diff,
    commits_match, ensure_git_available, ensure_git_origin_url, extract_commit_from_build_version,
    extract_github_owner_repo, foundry_profile_git_source, foundry_src_dir_for_profile,
    git_hard_sync_branch, git_hard_sync_commit, git_hidden_output, git_ls_remote_full,
    git_ls_remote_short, git_rev_parse_short, git_rev_parse_upstream_full, is_local_git_url,
    parse_pr_list, push_pr_history, restore_unchanged_file_mtimes, short_commit_hash,
    snapshot_patched_file_mtimes, validate_commit_sha, PatchedFileMtimeSnapshot,
};

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock as StdLazyLock};
use tokio::sync::{Mutex as TokioMutex, Notify};
use tauri::Manager;

use crate::engine_stack::EngineStack;
use crate::foundry_toolchain;
use crate::output_console::{
    BlackwellOutputConsoleCategory, BlackwellOutputConsoleLineStyle,
};

/// Global cancellation flag — set by foundry_cancel, polled during all long-running waits.
pub(crate) static BUILD_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Wakes the configure→compile gate immediately when the user clicks PROCEED.
static BUILD_CONFIRM_NOTIFY: StdLazyLock<Notify> = StdLazyLock::new(Notify::new);

/// Arc clones passed into the background build worker (State cannot cross spawn).
struct FoundryWorkerApp {
    stack: Arc<TokioMutex<EngineStack>>,
    config: Arc<std::sync::Mutex<crate::config::AppConfig>>,
    app_handle: tauri::AppHandle,
}

fn foundry_console_start_session(
    app_handle: &tauri::AppHandle,
    build_id: u64,
    provider_id: &str,
    environment: &str,
) {
    app_handle
        .state::<crate::engine::AppContext>()
        .blackwell_output_console_manager
        .start_new_foundry_build_session(build_id, provider_id.to_string(), environment.to_string());
}

fn foundry_console_end_session(app_handle: &tauri::AppHandle, build_id: u64) {
    app_handle
        .state::<crate::engine::AppContext>()
        .blackwell_output_console_manager
        .end_foundry_build_session(build_id);
}

fn foundry_console_emit(
    app_handle: &tauri::AppHandle,
    line: String,
    style: BlackwellOutputConsoleLineStyle,
) {
    app_handle
        .state::<crate::engine::AppContext>()
        .blackwell_output_console_manager
        .emit_line_to_category(BlackwellOutputConsoleCategory::Foundry, line, style);
}

/// Tracked child process PIDs for cleanup on cancel. Protected by Mutex for cross-thread access.
pub(crate) static CHILD_PIDS: std::sync::LazyLock<std::sync::Mutex<Vec<u32>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

// ── Foundry Directory Helpers ───────────────────────────────────────

// ── State Machine ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum BuildPhase {
    Idle,
    GitClone,
    GitPull,
    Configuring,
    WaitingForConfirm,
    Building,
    Validating,
    Complete,
    Failed(String),
    BackupLocked(String),
}

impl BuildPhase {
    pub fn step_name(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::GitClone => "GitClone",
            Self::GitPull => "GitPull",
            Self::Configuring => "Configuring",
            Self::WaitingForConfirm => "WaitingForConfirm",
            Self::Building => "Building",
            Self::Validating => "Validating",
            Self::Complete => "Complete",
            Self::Failed(_) => "Failed",
            Self::BackupLocked(_) => "BackupLocked",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BuildState {
    build_id: u64,
    provider_id: String,
    profile_id: String,
    phase: BuildPhase,
    /// Queued second profile: its configure result is accepted automatically, so
    /// build-both only stops once (before the first, expensive compile).
    auto_confirm: bool,
}

/// One build waiting behind the active one (build-both: BLACKWELL then VANILLA).
#[derive(Debug, Clone)]
struct BuildRequest {
    provider_id: String,
    environment: String,
    pr_url: Option<String>,
    max_cores: Option<u32>,
    cmake_flags: Option<String>,
    generator: Option<String>,
    include_extra_tools: bool,
}

static BUILD_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

// ── Global State ─────────────────────────────────────────────────────

static CURRENT_BUILD: std::sync::LazyLock<TokioMutex<Option<BuildState>>> =
    std::sync::LazyLock::new(|| TokioMutex::new(None));

/// Build-both queue. Owned by the backend (not the modal) so minimizing, HMR, or a
/// window reload cannot lose the second profile.
static PENDING_BUILDS: StdLazyLock<std::sync::Mutex<std::collections::VecDeque<BuildRequest>>> =
    StdLazyLock::new(|| std::sync::Mutex::new(std::collections::VecDeque::new()));

fn queued_environments() -> Vec<String> {
    PENDING_BUILDS
        .lock()
        .map(|queue| queue.iter().map(|build| build.environment.clone()).collect())
        .unwrap_or_default()
}

fn clear_pending_builds() {
    if let Ok(mut queue) = PENDING_BUILDS.lock() {
        queue.clear();
    }
}

fn take_pending_build() -> Option<BuildRequest> {
    PENDING_BUILDS.lock().ok().and_then(|mut queue| queue.pop_front())
}

async fn snapshot_build_state() -> Option<BuildState> {
    CURRENT_BUILD.lock().await.as_ref().cloned()
}

async fn require_build_state(context: &str) -> Result<BuildState, String> {
    snapshot_build_state()
        .await
        .ok_or_else(|| format!("Foundry build state missing ({context})"))
}

async fn set_build_phase(phase: BuildPhase) {
    let mut current = CURRENT_BUILD.lock().await;
    if let Some(ref mut s) = *current {
        s.phase = phase;
    }
}

fn spawn_repo_heartbeat(
    app_handle: tauri::AppHandle,
    action_label: &'static str,
    watch_phase: BuildPhase,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut elapsed: u64 = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            elapsed += 15;
            let state = match snapshot_build_state().await {
                Some(s) if s.phase == watch_phase => s,
                _ => break,
            };
            emit_build_event(
                &app_handle,
                &state,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Still {}… {}s elapsed (slow internet is normal — do not close the app)",
                    action_label, elapsed
                )),
            );
        }
    })
}

/// Heartbeat while the compile batch is alive (the longest phase, and the one with no other
/// liveness signal). Surfaces a wedged MSBuild/Ninja child that is alive but producing no output.
fn spawn_build_heartbeat(app_handle: tauri::AppHandle) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut elapsed: u64 = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            elapsed += 30;
            let state = match snapshot_build_state().await {
                Some(s) if s.phase == BuildPhase::Building => s,
                _ => break,
            };
            let child_pid = with_child_pids(|pids: &mut Vec<u32>| pids.last().copied()).flatten();
            let alive = child_pid
                .map(crate::engine_utils::is_process_alive)
                .unwrap_or(false);
            let pid_note = match child_pid {
                Some(pid) if alive => format!("compile pid {pid} alive"),
                Some(pid) => format!("compile pid {pid} NOT alive — wedged / pipe"),
                None => "no pid tracked yet".into(),
            };
            emit_build_event(
                &app_handle,
                &state,
                Some(format!(
                    "[STAGE 3/4] BUILD — still compiling… {elapsed}s ({pid_note})"
                )),
            );
        }
    })
}

/// Heartbeat while configure batch is alive. PID comes from tracked foundry children
/// (std::process spawn). Dead-stuck = no [FOUNDRY-ENV] and no further lines — if that
/// returns with the new std::process path, the old hang was tokio+CREATE_NO_WINDOW.
fn spawn_configure_heartbeat(app_handle: tauri::AppHandle) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut elapsed: u64 = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            elapsed += 10;
            let state = match snapshot_build_state().await {
                Some(s) if s.phase == BuildPhase::Configuring => s,
                _ => break,
            };
            let child_pid = with_child_pids(|pids: &mut Vec<u32>| pids.last().copied()).flatten();
            let alive = child_pid
                .map(crate::engine_utils::is_process_alive)
                .unwrap_or(false);
            let pid_note = match child_pid {
                Some(pid) if alive => format!("cmd pid {pid} still alive"),
                Some(pid) => format!("cmd pid {pid} NOT alive — dead child / pipe"),
                None => "no pid tracked yet".into(),
            };
            emit_build_event(
                &app_handle,
                &state,
                Some(format!(
                    "[STAGE 2/4] CMAKE CONFIGURE — still running… {elapsed}s ({pid_note})"
                )),
            );
        }
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildProgress {
    pub build_id: u64,
    pub phase: String,
    pub provider_id: String,
    pub environment: String,
    pub log_line: Option<String>,
    /// Ninja edge counter while compiling; `None` before the first edge and outside
    /// the compile stage. Carried here (not only on events) so a modal reopen or a
    /// dock remount rehydrates the bar instead of freezing it.
    pub progress: Option<BuildEdgeProgress>,
    /// Profiles waiting behind the active one (build-both). Empty for a normal build.
    pub queued_environments: Vec<String>,
}

// ── Event Emission ───────────────────────────────────────────────────

fn emit_build_event(
    app_handle: &tauri::AppHandle,
    state: &BuildState,
    log_line: Option<String>,
) {
    let event = serde_json::json!({
        "build_id": state.build_id,
        "phase": state.phase.step_name(),
        "provider_id": state.provider_id,
        "environment": state.profile_id,
        "log_line": log_line,
        "progress": progress::snapshot(),
        "queued_environments": queued_environments(),
    });

    crate::ipc_emit::emit_guarded(app_handle, "foundry-progress", &event);
}

fn emit_build_batch(
    app_handle: &tauri::AppHandle,
    state: &BuildState,
    lines: Vec<String>,
) {
    let event = serde_json::json!({
        "build_id": state.build_id,
        "phase": state.phase.step_name(),
        "provider_id": state.provider_id,
        "environment": state.profile_id,
        "log_lines": lines,
        "progress": progress::snapshot(),
        "queued_environments": queued_environments(),
    });

    crate::ipc_emit::emit_guarded(app_handle, "foundry-progress", &event);
}

// ── Batch Script Builder ─────────────────────────────────────────────

/// Generates the environment-scrubbed batch script that runs cmake configure or build.
/// All build directory creation / cleanup is now owned by Rust (see work/ nuke policy).
/// The caller supplies a fully-formed `final_command` that already contains absolute
/// `-B "..." -S "..."` (configure) or `cmake --build "..."` (compile) paths.
fn build_isolated_batch_script(
    vs_devcmd: &str,
    cuda_path_forced: &str,
    nvcc_bin: &str,
    versioned_var: &str,
    all_cuda_vars: &[String],
    msvc_asm_bin: Option<&str>,
    git_cmd_bin: Option<&str>,
    final_command: String,
) -> Vec<String> {
    // Stage echos: UI often freezes on the last Rust-emitted cmake line until cmake itself prints.
    // These prove whether we are stuck in env setup vs inside cmake (not elevation).
    let mut lines = vec![
        "@echo off".to_string(),
        "chcp 65001 >nul".to_string(),
        "echo [FOUNDRY-ENV] start".to_string(),
        "set \"CUDA_PATH=\"".to_string(),
    ];
    for var in all_cuda_vars {
        lines.push(format!("set \"{var}=\""));
    }
    lines.push(format!("echo [FOUNDRY-ENV] call vsdevcmd: \"{vs_devcmd}\""));
    lines.push(format!("call \"{vs_devcmd}\" -arch=amd64 -host_arch=amd64"));
    lines.push("if errorlevel 1 (echo [FOUNDRY-ENV] vsdevcmd FAILED & exit /b 1)".to_string());
    lines.push("echo [FOUNDRY-ENV] vsdevcmd ok".to_string());
    if let Some(git_bin) = git_cmd_bin {
        lines.push(format!("set \"PATH={git_bin};%PATH%\""));
    }
    if let Some(asm_bin) = msvc_asm_bin {
        lines.push(format!("set \"PATH={asm_bin};%PATH%\""));
    }
    // Match scripts/test-foundry-configure.ps1 (devcmd → ml64 → CUDA_PATH → nvcc bin → cmake).
    lines.push(format!("set \"CUDA_PATH={cuda_path_forced}\""));
    lines.push(format!("set \"{versioned_var}={cuda_path_forced}\""));
    lines.push(format!("set \"PATH={nvcc_bin};%PATH%\""));
    lines.push("echo [FOUNDRY-ENV] launching cmake/build command…".to_string());
    // No rmdir/mkdir/cd of build dirs here — Rust controls the disposable work/ tree.
    lines.push(final_command);
    lines.push("set FOUNDRY_RC=%ERRORLEVEL%".to_string());
    lines.push("echo [FOUNDRY-ENV] command finished exit=%FOUNDRY_RC%".to_string());
    lines.push("exit /b %FOUNDRY_RC%".to_string());
    lines
}

// ── Streaming Log Infrastructure ─────────────────────────────────────
// (Foundry batch run lives in `run_foundry_batch_streaming` — std::process, not tokio::process.)

fn is_cancelled() -> bool {
    BUILD_CANCELLED.load(Ordering::SeqCst)
}

/// Drop the in-memory build slot and disposable work/ tree for this attempt.
async fn clear_build_slot_if_matches(
    build_id: u64,
    provider_id: &str,
    app_handle: &tauri::AppHandle,
) {
    let should_clear = {
        let mut current = CURRENT_BUILD.lock().await;
        if current.as_ref().map(|s| s.build_id) == Some(build_id) {
            *current = None;
            true
        } else {
            false
        }
    };
    if should_clear {
        // A failed/cancelled build must not leave a build-both sibling queued.
        clear_pending_builds();
        foundry_console_end_session(app_handle, build_id);
        nuke_foundry_work_tree_on_exit(provider_id).await;
    }
}

// ── Core Build Service ───────────────────────────────────────────────

#[tauri::command]
pub async fn foundry_build(
    provider_id: String,
    environment: String,
    // Optional second profile (build-both): queued behind `environment`, started
    // automatically after it succeeds, configure auto-accepted. Omit/null for one.
    also_environment: Option<String>,
    // True when the UI has already collected consent in one click: configure is
    // accepted automatically instead of pausing at WaitingForConfirm.
    auto_confirm: Option<bool>,
    pr_url: Option<String>,
    max_cores: Option<u32>,
    cmake_flags: Option<String>,
    generator: Option<String>,
    // Also build llama-cli + llama-quantize (offline tools). Omit/null → false
    // (server + fit-params + llama-bench only).
    include_extra_tools: Option<bool>,
    app: tauri::State<'_, crate::engine::AppContext>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    // Fail fast on bad profile/manifest before reserving the build slot.
    let profile = foundry_toolchain::validate_profile_ready(&environment)?;
    let profile_id = profile.env_label().to_string();
    let _manifest = foundry_toolchain::load_manifest()?;
    let include_extra_tools = include_extra_tools.unwrap_or(false);

    // Validate the queued profile up front too: a missing toolchain must fail this
    // click, not surface after the first profile's 10-minute compile.
    let also_profile = match also_environment
        .as_deref()
        .map(str::trim)
        .filter(|env| !env.is_empty())
    {
        Some(env) if !env.eq_ignore_ascii_case(&environment) => Some(
            foundry_toolchain::validate_profile_ready(env)?
                .env_label()
                .to_string(),
        ),
        _ => None,
    };

    let build_id = BUILD_COUNTER.fetch_add(1, Ordering::SeqCst) + 1;

    // Reserve CURRENT_BUILD immediately so concurrent foundry_build invocations cannot race
    // past the duplicate check and nuke an in-flight work/ tree.
    {
        let mut current = CURRENT_BUILD.lock().await;
        if let Some(existing) = current.as_ref() {
            return Err(format!(
                "A Foundry build is already in progress for '{}' ({}). Wait for it to finish or cancel it explicitly.",
                existing.provider_id, existing.profile_id,
            ));
        }
        *current = Some(BuildState {
            build_id,
            provider_id: provider_id.clone(),
            profile_id: profile_id.clone(),
            phase: BuildPhase::Configuring,
            auto_confirm: auto_confirm.unwrap_or(false),
        });
    }

    // Only the invocation that actually owns the slot may reset transient state or drop
    // a queue — a rejected duplicate must never disarm the running build's cancel flag,
    // clear its edge counter, or wipe a queued build-both sibling.
    BUILD_CANCELLED.store(false, Ordering::SeqCst);
    clear_pids();
    // Compile edge counter belongs to one build only — never let a previous run
    // seed the new bar.
    progress::reset();
    clear_pending_builds();

    if let Some(also_env) = also_profile {
        if let Ok(mut queue) = PENDING_BUILDS.lock() {
            queue.push_back(BuildRequest {
                provider_id: provider_id.clone(),
                environment: also_env,
                pr_url: pr_url.clone(),
                max_cores,
                cmake_flags: cmake_flags.clone(),
                generator: generator.clone(),
                include_extra_tools,
            });
        }
    }

    // Run the long build in the background so confirm/cancel IPC is never blocked by this command.
    let worker = FoundryWorkerApp {
        stack: app.stack.clone(),
        config: app.config.clone(),
        app_handle: app_handle.clone(),
    };
    tauri::async_runtime::spawn(async move {
        if let Err(e) = run_foundry_build_worker(
            worker,
            provider_id,
            environment,
            pr_url,
            max_cores,
            cmake_flags,
            generator,
            include_extra_tools,
            build_id,
        )
        .await
        {
            log::error!("[foundry] Background build task failed: {}", e);
            clear_pending_builds();
            // The worker owns the slot for the whole queue. If it returns with an error,
            // nothing else can have started (foundry_build rejects while Some), so clear
            // unconditionally — a stale Configuring slot would wedge the next attempt.
            *CURRENT_BUILD.lock().await = None;
        }
    });

    Ok(())
}

/// Shared context passed to each build stage — holds the handles/ids the stages
/// already close over so no stage needs 20 positional arguments.
struct BuildCtx<'a> {
    worker: &'a FoundryWorkerApp,
    app_handle: &'a tauri::AppHandle,
    provider_id: &'a str,
    profile_id: &'a str,
    build_id: u64,
    manifest: &'a foundry_toolchain::ToolchainManifest,
    profile: &'a foundry_toolchain::ResolvedProfile,
    all_cuda_vars: &'a [String],
    pr_url: Option<&'a str>,
    max_cores: Option<u32>,
    cmake_flags: Option<&'a str>,
    generator: Option<&'a str>,
    include_extra_tools: bool,
    /// Computed in the sequencer: cores available for -j.
    num_cpus: usize,
    /// Computed in the sequencer: the cmake command path (forward-slash).
    cmake_cmd: String,
    /// Computed in the sequencer: git exe parent dir (for batch PATH).
    git_cmd_bin: Option<String>,
    /// Computed in the sequencer: ml64 parent dir (for batch PATH).
    ml64_bin: Option<String>,
    /// Computed in the sequencer: vs_devcmd path.
    vs_devcmd: String,
    /// Computed in the sequencer: forced CUDA path.
    cuda_path_forced: String,
}

impl<'a> BuildCtx<'a> {
    fn rollback(&self) -> RollbackBuilder<'a> {
        rollback_build(self.app_handle, self.provider_id, self.profile_id, self.build_id)
    }
}

/// Stage 1 — git clone/pull, vendor patches, optional GitHub PR.
/// Returns the resolved git executable path on success.
async fn stage_git_ops<'a>(ctx: &BuildCtx<'a>) -> Result<std::path::PathBuf, String> {
    let app_handle = ctx.app_handle;
    let provider_id = ctx.provider_id;
    let profile_id = ctx.profile_id;
    let build_id = ctx.build_id;
    let engine_root = crate::config::foundry_dir(provider_id);

    // ── Git Operations ───────────────────────────────────────────────

    let git_exe = match ensure_git_available(app_handle).await {
        Ok(exe) => exe,
        Err(e) => {
            ctx.rollback().with_message(e.clone()).execute().await;
            return Err(e);
        }
    };

    // Refresh app_root/foundry/patches from repo/resource BEFORE resolving per-profile
    // source overrides and snapshotting mtimes so profiles.json edits take effect immediately.
    if let Err(e) = crate::config::ensure_foundry_patches_materialized(app_handle) {
        log::warn!("[foundry] patch materialize: {e}");
    }

    let profile_key = profile_id.to_ascii_lowercase();
    let (provider_git_url, provider_branch, pinned_commit) = {
        let cfg = ctx.worker.config.lock().map_err(|e| e.to_string())?;
        let p = cfg.providers.iter()
            .find(|p| p.id == provider_id);
        let pinned = p.and_then(|p| {
            p.pinned_commit_per_env
                .get(&profile_key)
                .or_else(|| {
                    p.pinned_commit_per_env
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(&profile_key))
                        .map(|(_, v)| v)
                })
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
        (
            p.map(|p| p.git_url.clone()).unwrap_or_default(),
            p.map(|p| p.branch.clone()).unwrap_or_else(|| "main".to_string()),
            pinned,
        )
    };

    let profile_source = foundry_profile_git_source(
        provider_id,
        profile_id,
        &provider_git_url,
        &provider_branch,
    );
    let git_url = profile_source.git_url;
    let branch = profile_source.branch;
    let src_dir = engine_root.join(&profile_source.dir_name);

    if git_url.is_empty() {
            ctx.rollback().execute().await;
            return Err(format!("Provider '{}' has no git_url configured.", provider_id));
    }

    let is_existing = src_dir.join(".git").exists();
    let mtime_snapshot = if is_existing {
        snapshot_patched_file_mtimes(&git_exe, &src_dir, provider_id, profile_id).await
    } else {
        PatchedFileMtimeSnapshot::default()
    };

    if is_existing {
        match ensure_git_origin_url(&git_exe, &src_dir, &git_url).await {
            Ok(true) => emit_config_event(
                app_handle,
                provider_id,
                profile_id,
                build_id,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Updated origin URL → {git_url}"
                )),
            ),
            Ok(false) => {}
            Err(e) => {
                ctx.rollback().with_message(e.clone()).execute().await;
                return Err(e);
            }
        }
    }

    if !is_existing {
        if src_dir.exists() {
            let _ = tokio::fs::remove_dir_all(&src_dir).await;
        }

        set_build_phase(BuildPhase::GitClone).await;
        if let Some(state) = snapshot_build_state().await {
            emit_build_event(
                app_handle,
                &state,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Cloning {} (branch {})… First download can take several minutes on slow internet.",
                    git_url, branch
                )),
            );
        }

        let clone_parent = engine_root.parent().ok_or_else(|| {
            format!("Invalid engine root (no parent): {}", engine_root.display())
        })?;
        let heartbeat = spawn_repo_heartbeat(app_handle.clone(), "cloning repository", BuildPhase::GitClone);
        // Remote repos use treeless partial clone (`--filter=blob:none`) for fast first fetch
        // while keeping full commit history (`LLAMA_BUILD_NUMBER`). Local repo paths skip
        // `--filter=blob:none` (unsupported by local transport) and copy full history directly.
        let mut clone_args: Vec<String> = vec!["clone".into()];
        if !is_local_git_url(&git_url) {
            clone_args.push("--filter=blob:none".into());
        }
        clone_args.extend([
            "--recursive".into(),
            git_url.clone(),
            "-b".into(),
            branch.to_string(),
            src_dir.to_string_lossy().into_owned(),
        ]);
        let mut clone_output = git_hidden_output(
            git_exe.clone(),
            clone_parent.to_path_buf(),
            clone_args,
        )
        .await
        .map_err(|e| format!("Git clone failed: {}", e))?;

        // Fallback for custom git hosts that do not advertise partial-clone filter support.
        if !clone_output.status.success() {
            let stderr_l = String::from_utf8_lossy(&clone_output.stderr).to_ascii_lowercase();
            if stderr_l.contains("filter") {
                if src_dir.exists() {
                    let _ = tokio::fs::remove_dir_all(&src_dir).await;
                }
                clone_output = git_hidden_output(
                    git_exe.clone(),
                    clone_parent.to_path_buf(),
                    vec![
                        "clone".into(),
                        "--depth".into(),
                        "1".into(),
                        "--recursive".into(),
                        git_url.clone(),
                        "-b".into(),
                        branch.to_string(),
                        src_dir.to_string_lossy().into_owned(),
                    ],
                )
                .await
                .map_err(|e| format!("Git clone failed: {}", e))?;
            }
        }
        heartbeat.abort();

        if !clone_output.status.success() {
            let stderr = String::from_utf8_lossy(&clone_output.stderr).to_string();
            let msg = format!("Git clone failed: {}", stderr.trim());
            ctx.rollback().with_message(msg.clone()).execute().await;
            return Err(msg);
        }

        set_build_phase(BuildPhase::Configuring).await;
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some("[STAGE 1/4] REPOSITORY — Clone complete.".into()),
        );

        if let Some(ref pinned) = pinned_commit {
            let pin_short = short_commit_hash(pinned);
            emit_config_event(
                app_handle,
                provider_id,
                profile_id,
                build_id,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Checking out frozen commit {}…",
                    pin_short
                )),
            );
            if let Err(e) = git_hard_sync_commit(&git_exe, &src_dir, &branch, pinned).await {
                ctx.rollback().with_message(e.clone()).execute().await;
                return Err(e);
            }
            emit_config_event(
                app_handle,
                provider_id,
                profile_id,
                build_id,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Checked out frozen commit {}.",
                    pin_short
                )),
            );
        }
    } else if let Some(ref pinned) = pinned_commit {
        let pin_short = short_commit_hash(pinned);
        set_build_phase(BuildPhase::GitPull).await;
        if let Some(state) = snapshot_build_state().await {
            emit_build_event(
                app_handle,
                &state,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Frozen on commit {} (skipping origin/{} update)…",
                    pin_short, branch
                )),
            );
        }

        let heartbeat =
            spawn_repo_heartbeat(app_handle.clone(), "checking out frozen commit", BuildPhase::GitPull);
        backup_foundry_src_dirty_diff(&git_exe, &src_dir, provider_id).await;
        let sync_result = git_hard_sync_commit(&git_exe, &src_dir, &branch, pinned).await;
        heartbeat.abort();

        if let Err(e) = sync_result {
            ctx.rollback().with_message(e.clone()).execute().await;
            return Err(e);
        }

        set_build_phase(BuildPhase::Configuring).await;
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some(format!(
                "[STAGE 1/4] REPOSITORY — Checked out frozen commit {}.",
                pin_short
            )),
        );
    } else {
        set_build_phase(BuildPhase::GitPull).await;
        if let Some(state) = snapshot_build_state().await {
            emit_build_event(
                app_handle,
                &state,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Syncing branch '{}' (fetch + hard reset)…",
                    branch
                )),
            );
        }

        // Product trees are build inputs, not hand-edit workspaces. Backup any dirt,
        // then hard-sync so local patches never block the build (re-applied below).
        let heartbeat =
            spawn_repo_heartbeat(app_handle.clone(), "updating repository", BuildPhase::GitPull);
        backup_foundry_src_dirty_diff(&git_exe, &src_dir, provider_id).await;
        let sync_result = git_hard_sync_branch(&git_exe, &src_dir, &branch).await;
        heartbeat.abort();

        if let Err(e) = sync_result {
            ctx.rollback().with_message(e.clone()).execute().await;
            return Err(e);
        }

        set_build_phase(BuildPhase::Configuring).await;
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some("[STAGE 1/4] REPOSITORY — Repository synced to origin.".into()),
        );
    }

    // ── Optional GitHub PR stack (fetch+merge on clean tree) ─────────
    // Must run BEFORE vendor patches: merge needs a clean worktree, and
    // product overlays should sit on top of upstream+PR.
    // Hard-fails on the first parse or apply failure (no warn-and-continue).
    if let Some(pr_input_str) = ctx.pr_url {
        if !pr_input_str.trim().is_empty() {
            let pr_stack = match parse_pr_list(pr_input_str) {
                Ok(stack) => stack,
                Err(e) => {
                    ctx.rollback().with_message(e.clone()).execute().await;
                    return Err(e);
                }
            };

            if !pr_stack.is_empty() {
                // Resolve the provider git_url once for number-only repo guessing.
                let provider_git_url = {
                    if let Ok(cfg) = ctx.worker.config.lock() {
                        cfg.providers.iter().find(|p| p.id == provider_id)
                            .map(|p| p.git_url.clone())
                            .unwrap_or_default()
                    } else {
                        String::new()
                    }
                };

                let mut applied_nums: Vec<String> = Vec::new();
                for (owner_repo_opt, pr_num) in &pr_stack {
                    let resolved_owner_repo = owner_repo_opt.clone().or_else(|| {
                        if !provider_git_url.trim().is_empty() {
                            extract_github_owner_repo(&provider_git_url)
                        } else {
                            None
                        }
                    });

                    // Number-only PR with no resolvable owner/repo → hard-fail.
                    let owner_repo = match resolved_owner_repo {
                        Some(r) => r,
                        None => {
                            let msg = format!(
                                "PR #{pr_num} (number only) has no resolvable owner/repo — cannot fetch"
                            );
                            ctx.rollback().with_message(msg.clone()).execute().await;
                            return Err(msg);
                        }
                    };

                    let fetch_msg = if owner_repo_opt.is_none() {
                        format!(
                            "[PR] Guessed repo {owner_repo} from provider git_url — fetching PR #{pr_num}..."
                        )
                    } else {
                        format!("[PR] Fetching PR #{pr_num} from {owner_repo}...")
                    };
                    emit_config_event(
                        app_handle,
                        provider_id,
                        profile_id,
                        build_id,
                        Some(fetch_msg),
                    );

                    match apply_foundry_github_pr(&git_exe, &src_dir, &owner_repo, pr_num).await {
                        Ok(method) => {
                            let how = match method {
                                "merged" => "merged (pull head)",
                                "patch" => "applied (patch)",
                                "patch-3way" => "applied (patch 3-way)",
                                other => other,
                            };
                            emit_config_event(
                                app_handle,
                                provider_id,
                                profile_id,
                                build_id,
                                Some(format!("[PR] #{pr_num} {how}")),
                            );
                            applied_nums.push(pr_num.clone());
                        }
                        Err(err) => {
                            let msg = format!("PR #{pr_num} apply failed: {err}");
                            ctx.rollback().with_message(msg.clone()).execute().await;
                            return Err(msg);
                        }
                    }
                }

                // ── Entire stack succeeded: persist last_pr + history ──
                let env_key = profile_id.to_string();
                let last_pr = applied_nums.join(",");
                let stack_str = pr_input_str.split_whitespace().collect::<Vec<_>>().join(" ");

                if let Ok(mut cfg) = ctx.worker.config.lock() {
                    if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == provider_id) {
                        p.last_pr_per_env.insert(env_key.clone(), last_pr);
                        let history = p.pr_history_per_env.entry(env_key).or_default();
                        push_pr_history(history, stack_str);
                    }
                }
                // HISTORY must survive cancel-at-PROCEED — persist immediately.
                if let Err(e) = persist_providers_atomic(&ctx.worker.config) {
                    log::warn!("[foundry] persist after PR stack: {e}");
                }

                emit_config_event(
                    app_handle,
                    provider_id,
                    profile_id,
                    build_id,
                    Some(format!(
                        "[PR] stack applied: {}",
                        applied_nums.iter().map(|n| format!("#{n}")).collect::<Vec<_>>().join(" ")
                    )),
                );
            }
        }
    }

    // Product vendor patches (single-model /models/sse cold-boot + /events/sse telemetry) are
    // product-critical: without them the engine builds and serves fine, but fusion falls back
    // to polling and every SSE regression looks like a ghost. A drifted upstream must be
    // rebased — do not silently ship an unpatched engine.
    let (applied_patches, failed_patches) =
        apply_foundry_vendor_patches(&git_exe, &src_dir, provider_id, profile_id).await;
    if !applied_patches.is_empty() {
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some(format!(
                "[STAGE 1/4] REPOSITORY — Applied {} vendor patch(es) for profile '{}': {}",
                applied_patches.len(),
                profile_id,
                applied_patches.join(", ")
            )),
        );
    }
    if !failed_patches.is_empty() {
        for fail in &failed_patches {
            let msg = format!("[PATCH FAIL] {fail}");
            log::error!("[foundry] {msg}");
            emit_config_event(
                app_handle,
                provider_id,
                profile_id,
                build_id,
                Some(msg.clone()),
            );
            foundry_console_emit(
                app_handle,
                msg,
                BlackwellOutputConsoleLineStyle::Error,
            );
        }
        let allow_unpatched = std::env::var("BLACKWELL_FOUNDRY_ALLOW_UNPATCHED")
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);
        if allow_unpatched {
            let msg = "[WARN] BLACKWELL_FOUNDRY_ALLOW_UNPATCHED is set — building without \
                       product patches; SSE fusion will fall back to polling.";
            log::warn!("[foundry] {msg}");
            emit_config_event(
                app_handle,
                provider_id,
                profile_id,
                build_id,
                Some(msg.to_string()),
            );
        } else {
            // A failed 3-way apply can leave conflict markers; reset so the next attempt is clean.
            let _ = git_hidden_output(
                git_exe.to_path_buf(),
                src_dir.to_path_buf(),
                vec!["reset".into(), "--hard".into()],
            )
            .await;
            return Err(format!(
                "vendor patch(es) failed on this upstream tree:\n{}\n\n\
                 Rebase foundry/patches/{provider_id}-*.patch onto origin HEAD (the SSE stream is \
                 product-critical), or set BLACKWELL_FOUNDRY_ALLOW_UNPATCHED=1 to build an \
                 unpatched engine deliberately.",
                failed_patches.join("\n")
            ));
        }
    }

    if !mtime_snapshot.is_empty() {
        let stats = restore_unchanged_file_mtimes(&src_dir, &mtime_snapshot);
        if stats.restored > 0 {
            log::info!(
                "[foundry] Restored mtimes on {}/{} unchanged patched file(s) ({} changed)",
                stats.restored,
                stats.checked,
                stats.changed
            );
            emit_config_event(
                app_handle,
                provider_id,
                profile_id,
                build_id,
                Some(format!(
                    "[STAGE 1/4] REPOSITORY — Preserved mtimes on {}/{} unchanged patched file(s) ({} changed) for fast incremental compile.",
                    stats.restored, stats.checked, stats.changed
                )),
            );
        }
    }

    Ok(git_exe)
}

/// Stage 2 — CMake configure chain. Returns the cmake_extra flags string.
async fn stage_cmake_configure<'a>(ctx: &BuildCtx<'a>) -> Result<String, String> {
    let app_handle = ctx.app_handle;
    let provider_id = ctx.provider_id;
    let profile_id = ctx.profile_id;
    let build_id = ctx.build_id;
    let profile = ctx.profile;
    let manifest = ctx.manifest;
    let all_cuda_vars = ctx.all_cuda_vars;
    let work_root = crate::config::foundry_work_dir(provider_id);
    let build_dir = work_root.join(format!("build-{profile_id}"));
    let src_dir = foundry_src_dir_for_profile(provider_id, profile_id);

    // ── CMake Build Chain ────────────────────────────────────────────

    let template_type = resolve_template_type(provider_id);

    let cmake_extra = {
        let cfg = ctx.worker.config.lock().map_err(|e| e.to_string())?;
        let p = cfg.providers.iter()
            .find(|p| p.id == provider_id);
        let build_profile = p.map(|p| p.build_profile.clone()).unwrap_or_default();

        // Foundry confirm modal loads provider build_profile for edit; persisted on build start.
        // cmake_flags from the invoke carries the edited profile for this configure attempt.
        let raw = if let Some(flags) = ctx.cmake_flags {
            if !flags.trim().is_empty() {
                flags.trim().to_string()
            } else if !build_profile.trim().is_empty() {
                build_profile.trim().to_string()
            } else {
                get_default_cmake_flags(template_type).to_string()
            }
        } else if !build_profile.trim().is_empty() {
            build_profile.trim().to_string()
        } else {
            get_default_cmake_flags(template_type).to_string()
        };
        // Always pin server on, tests/examples off, native off (portable ship).
        merge_mandatory_cmake_flags(&raw)
    };

    let available: usize = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(8);
    let max_cores_usize: Option<usize> = ctx.max_cores.map(|n| n as usize);
    let num_cpus = max_cores_usize.unwrap_or(available).min(available).max(2);

    emit_config_event(app_handle, provider_id, profile_id, build_id, Some(format!(
        "[STAGE 2/4] CMAKE CONFIGURE — {} cores detected", num_cpus
    )));

    emit_config_event(app_handle, provider_id, profile_id, build_id, Some(format!(
        "[TOOLCHAIN] {} / CUDA {} / NVCC {}",
        profile.display_label(),
        profile.cuda_version_short(),
        profile.nvcc.display()
    )));

    emit_config_event(app_handle, provider_id, profile_id, build_id, Some("[STAGE 2/4] CMAKE CONFIGURE — Reviewing flags below. Click PROCEED to start compilation.".into()));

    // Effective generator: provider override wins, else the manifest profile's `ninja` flag.
    // VS-only vs Ninja: Ninja drops `-T`, `-A` and the VS toolset CUDA var; it picks the host
    // compiler from the devcmd environment (sourced earlier in the batch).
    let use_ninja = {
        let saved_generator = {
            let cfg = ctx.worker.config.lock().map_err(|e| e.to_string())?;
            cfg.providers
                .iter()
                .find(|p| p.id == provider_id)
                .map(|p| p.foundry_generator.clone())
                .unwrap_or_default()
        };
        // Per-build override (from the confirm modal) wins, else the provider's saved choice.
        let override_str = ctx.generator
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or(saved_generator);
        foundry_toolchain::ResolvedProfile::effective_use_ninja(profile.def.ninja, &override_str)
    };
    let toolset_flag = profile.vs_cuda_toolset_flag(profile.cuda_version_short(), use_ninja);
    let forced_cuda_flags = profile.forced_cuda_flags(use_ninja);

    let asm_flag = profile.cmake_asm_compiler_flag(manifest)?;

    let joined_extra = if cmake_extra.is_empty() {
        String::new()
    } else {
        cmake_extra.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
    };
    // Batch-safe copy (escapes cmd metachars) used only inside the generated .bat; the raw
    // flags are kept for the display message and the cache fingerprint stays deterministic.
    let joined_extra_batch = cmd_escape_batch(&joined_extra);

    // Compiler cache: an sccache dropped into the portable toolchain (or found on PATH)
    // is auto-wired at configure time. Explicit COMPILER_LAUNCHER flags win; a binary
    // that fails `--version` is ignored rather than breaking every configure.
    // `BLACKWELL_FOUNDRY_NO_SCCACHE=1` is the escape hatch for a system-wide install.
    let sccache_disabled = std::env::var("BLACKWELL_FOUNDRY_NO_SCCACHE")
        .map(|value| value == "1")
        .unwrap_or(false);
    let sccache_launcher = if sccache_disabled || user_pins_compiler_launcher(&joined_extra) {
        None
    } else if let Some(path) = foundry_toolchain::resolve_sccache_probed().await {
        Some(path)
    } else {
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some("[CACHE] sccache not found — downloading official Mozilla sccache…".to_string()),
        );
        match foundry_toolchain::ensure_sccache_available().await {
            Ok(path) => Some(path),
            Err(e) => {
                emit_config_event(
                    app_handle,
                    provider_id,
                    profile_id,
                    build_id,
                    Some(format!(
                        "[CACHE] sccache unavailable ({e}) — continuing without object cache"
                    )),
                );
                None
            }
        }
    };
    let launcher_flags = sccache_launcher
        .as_deref()
        .map(foundry_compiler_launcher_flags)
        .unwrap_or_default();
    if let Some(path) = &sccache_launcher {
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some(format!(
                "[CACHE] sccache enabled — {} (C/C++/CUDA objects are cached)",
                path.display()
            )),
        );
    }

    let vs_def = foundry_toolchain::vs_def(manifest, &profile.def.vs)?;
    let gen_flag = profile.cmake_generator_flag(vs_def, use_ninja);
    let nvcc_bin = profile.cuda_root.join("bin").to_string_lossy().to_string();
    let versioned_var = profile.cuda_path_var();

    // Ninja generator requires ninja.exe beside cmake.exe; the toolchain pack ships it,
    // so a missing binary means an incomplete install - fail before writing the batch.
    if use_ninja {
        if let Err(e) = foundry_toolchain::resolve_ninja_exe() {
            ctx.rollback().execute().await;
            return Err(format!(
                "Profile '{}' uses the Ninja generator but ninja.exe is unavailable: {}",
                profile_id, e
            ));
        }
    }
    emit_config_event(app_handle, provider_id, profile_id, build_id, Some(if use_ninja {
        "[GENERATOR] Ninja Multi-Config — VS-only flags (-T/-A/toolset-CUDA) omitted".to_string()
    } else {
        format!(
            "[GENERATOR] {} — VS toolset flags applied",
            profile.def.generator
        )
    }));

    // Absolute out-of-source configure (build tree lives in disposable work/ — never inside source)
    let build_dir_str = build_dir.to_string_lossy().replace('\\', "/");
    let src_dir_str   = src_dir.to_string_lossy().replace('\\', "/");
    let cmake_configure_line = if joined_extra_batch.is_empty() {
        format!(
            r#""{}" -B "{}" -S "{}" {} {} {} {} {} -Wno-dev"#,
            ctx.cmake_cmd, build_dir_str, src_dir_str, gen_flag, toolset_flag, forced_cuda_flags, asm_flag, launcher_flags.as_str()
        )
    } else {
        format!(
            r#""{}" -B "{}" -S "{}" {} {} {} {} {} {} -Wno-dev"#,
            ctx.cmake_cmd, build_dir_str, src_dir_str, gen_flag, toolset_flag, forced_cuda_flags, asm_flag, launcher_flags.as_str(), joined_extra_batch
        )
    };

    let toolchain_id = profile.toolchain_id(manifest);
    let cache_fingerprint = foundry_cache_fingerprint(profile_id, &cmake_configure_line, &toolchain_id);

    // Guard BEFORE the reset touches disk: a fingerprint miss wipes `build-{profile}`, so a
    // slot that is not this build's (cancel, stale/second window) must never be allowed to
    // delete a tree a live compile still owns. Same rule CLEAR CACHE applies;
    // `prepare_foundry_build_dir` itself is guard-free by design.
    if is_cancelled() {
        return Err("Build cancelled by user.".to_string());
    }
    let reset_slot = require_build_state("build dir reset").await?;
    if reset_slot.provider_id != provider_id {
        return Err(format!(
            "Foundry build slot belongs to '{}', not '{}' — refusing to reset the build tree.",
            reset_slot.provider_id, provider_id
        ));
    }

    let cache_reused = match prepare_foundry_build_dir(&build_dir, &cache_fingerprint).await {
        Ok(reused) => reused,
        Err(e) => {
            ctx.rollback().execute().await;
            return Err(e);
        }
    };
    if cache_reused {
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some(format!(
                "[CACHE] Reusing CMake build tree for build-{profile_id} (incremental — flags unchanged)"
            )),
        );
    } else {
        emit_config_event(
            app_handle,
            provider_id,
            profile_id,
            build_id,
            Some(format!(
                "[CACHE] Cold CMake tree for build-{profile_id} (new profile, flag change, or manual clear)"
            )),
        );
    }

    let src_dir_label = src_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("llama.cpp");
    emit_config_event(app_handle, provider_id, profile_id, build_id, Some(format!(
        "cmake -B work/build-{} -S {} {} {} {} {}{}{}",
        profile_id,
        src_dir_label,
        gen_flag,
        toolset_flag,
        asm_flag,
        forced_cuda_flags,
        if !launcher_flags.is_empty() { format!(" {}", launcher_flags) } else { String::new() },
        if !joined_extra.is_empty() { format!(" {}", joined_extra) } else { String::new() }
    )));

    let cfg_batch_lines = build_isolated_batch_script(
        &ctx.vs_devcmd,
        &ctx.cuda_path_forced,
        &nvcc_bin,
        &versioned_var,
        all_cuda_vars,
        ctx.ml64_bin.as_deref(),
        ctx.git_cmd_bin.as_deref(),
        cmake_configure_line,
    );
    let cfg_batch_content = batch_script_text(&cfg_batch_lines);
    let (cfg_batch_path, _) = foundry_batch_script_paths(&work_root, profile_id);
    if let Err(e) = tokio::fs::write(&cfg_batch_path, &cfg_batch_content).await {
        clear_build_slot_if_matches(build_id, provider_id, app_handle).await;
        return Err(format!("Failed to write build script: {}", e));
    }

    // Non-elevated. Spawn via std::process (not tokio) — see run_foundry_batch_streaming.
    let (cfg_program, cfg_raw_tail) =
        crate::sidecar_elevate::cmd_script_launch(&cfg_batch_path);
    let state_cfg = require_build_state("cmake configure").await?;

    emit_config_event(
        app_handle,
        provider_id,
        profile_id,
        build_id,
        Some(
            "[FOUNDRY] starting configure batch (std::process + OS pipe threads) — expect [FOUNDRY-ENV] next…"
                .into(),
        ),
    );

    let configure_heartbeat = spawn_configure_heartbeat(app_handle.clone());

    let cfg_outcome = match run_foundry_batch_streaming(
        &cfg_program,
        &cfg_raw_tail,
        &src_dir,
        app_handle,
        &state_cfg,
        Some(std::time::Duration::from_secs(20 * 60)), // configure guard
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            configure_heartbeat.abort();
            clear_pids();
            clear_build_slot_if_matches(build_id, provider_id, app_handle).await;
            return Err(e);
        }
    };
    configure_heartbeat.abort();

    let Some(cfg_status) = cfg_outcome.status else {
        clear_pids();
        clear_build_slot_if_matches(build_id, provider_id, app_handle).await;
        return Err("Build cancelled by user.".to_string());
    };

    if !cfg_status.success() {
        // Configure errors land on stderr; stdout is only a fallback for failures that
        // echo there instead (nothing useful in a "Configuring done" tail).
        let detail = if cfg_outcome.stderr_lines.is_empty() {
            cfg_outcome.failure_excerpt.join("\n")
        } else {
            cfg_outcome.stderr_lines.join("\n")
        };
        ctx.rollback()
            .with_message(if detail.is_empty() { "CMake configure failed.".into() } else { format!("CMake configure failed:\n{}", detail) })
            .execute().await;

        clear_pids();

        nuke_foundry_build_dir_on_configure_fail(provider_id, profile_id).await;
        // rollback_build(...).execute() already ended the console session above.
        return Err("CMake configure failed. Check the log above for details.".to_string());
    }

    if let Err(e) = write_foundry_cache_key(&build_dir, &cache_fingerprint).await {
        log::warn!("[foundry] Failed to persist cache fingerprint: {e}");
    }

    Ok(cmake_extra)
}

/// Stage 3 — wait for user confirmation (PROCEED).
async fn stage_wait_for_confirm<'a>(ctx: &BuildCtx<'a>, cmake_extra: &str) -> Result<(), String> {
    let app_handle = ctx.app_handle;
    let provider_id = ctx.provider_id;
    let profile_id = ctx.profile_id;
    let build_id = ctx.build_id;

    // ── Check cancellation before showing PROCEED prompt ─────────────
    if is_cancelled() {
        clear_pids();
        clear_build_slot_if_matches(build_id, provider_id, app_handle).await;
        return Err("Build cancelled by user.".to_string());
    }

    // Build-both: the second profile's configure result was already covered by the
    // user's single PROCEED, so it must not pause for a second gate.
    if snapshot_build_state().await.map(|s| s.auto_confirm).unwrap_or(false) {
        {
            let mut current = CURRENT_BUILD.lock().await;
            if let Some(ref mut s) = *current {
                s.phase = BuildPhase::Building;
            }
        }
        if let Some(state) = snapshot_build_state().await {
            emit_build_event(app_handle, &state, Some(
                "[WAIT-CONFIRM] Queued profile — configure accepted automatically. Starting compilation…".into(),
            ));
        }
        foundry_console_emit(
            app_handle,
            "Phase: Compilation started (queued profile — auto-accepted)...".to_string(),
            BlackwellOutputConsoleLineStyle::Highlight,
        );
        return Ok(());
    }

    // ── Wait for user confirmation via state machine ─────────────────

    {
        let mut current = CURRENT_BUILD.lock().await;
        if let Some(ref mut s) = *current {
            s.phase = BuildPhase::WaitingForConfirm;
        }
    }
    if let Some(state) = snapshot_build_state().await {
        emit_build_event(app_handle, &state, Some(format!(
            "[WAIT-CONFIRM] CMake configure complete. {} targets detected.\nReview the log above — click PROCEED to start compilation (may take 10+ minutes).",
            if cmake_extra.is_empty() { "Default" } else { "Custom" }
        )));
    }

    let timeout_dur = std::time::Duration::from_secs(600);
    let start = std::time::Instant::now();
    loop {
        if is_cancelled() || CURRENT_BUILD.lock().await.is_none() {
            clear_pids();

            nuke_foundry_work_tree_on_exit(provider_id).await;
            foundry_console_end_session(app_handle, build_id);

            emit_build_event(app_handle, &BuildState {
                build_id,
                provider_id: provider_id.to_string(),
                profile_id: profile_id.to_string(),
                phase: BuildPhase::Failed("Build cancelled.".into()),
                auto_confirm: false,
            }, Some("Build cancelled.".into()));

            return Err("Build cancelled by user.".to_string());
        }
        // Check if phase has been transitioned from WaitingForConfirm to Building
        {
            let current = CURRENT_BUILD.lock().await;
            if let Some(ref s) = *current {
                if matches!(s.phase, BuildPhase::Building) {
                    break;
                }
            }
        }
        if start.elapsed() > timeout_dur {
            let mut current = CURRENT_BUILD.lock().await;
            if let Some(ref mut s) = *current {
                s.phase = BuildPhase::Failed("Build cancelled: no confirmation within 10 minutes.".into());
            }
            if let Some(state) = snapshot_build_state().await {
                emit_build_event(app_handle, &state, None);
            }
            foundry_console_end_session(app_handle, build_id);
            *CURRENT_BUILD.lock().await = None;
            return Err("Build cancelled: user did not confirm.".to_string());
        }
        tokio::select! {
            _ = BUILD_CONFIRM_NOTIFY.notified() => {}
            _ = tokio::time::sleep(tokio::time::Duration::from_millis(200)) => {}
        }
    }

    log::info!("User approved build, starting compilation...");

    foundry_console_emit(
        app_handle,
        "Phase: Compilation started...".to_string(),
        BlackwellOutputConsoleLineStyle::Highlight,
    );

    Ok(())
}

/// Stage 4 — CMake compile. Returns true if a tail-rule flake was recovered.
async fn stage_compile<'a>(ctx: &BuildCtx<'a>) -> Result<bool, String> {
    let app_handle = ctx.app_handle;
    let provider_id = ctx.provider_id;
    let profile_id = ctx.profile_id;
    let build_id = ctx.build_id;
    let profile = ctx.profile;
    let all_cuda_vars = ctx.all_cuda_vars;
    let work_root = crate::config::foundry_work_dir(provider_id);
    let build_dir = work_root.join(format!("build-{profile_id}"));
    let src_dir = foundry_src_dir_for_profile(provider_id, profile_id);
    let cmake_build_output_dir = build_dir.join("bin").join("Release");

    // ── PHASE 2: CMake Build (after user approval) ───────────────────

    let build_targets = foundry_cmake_build_targets(ctx.include_extra_tools);
    if let Some(state) = snapshot_build_state().await {
        emit_build_event(app_handle, &state, Some(format!(
            "[STAGE 3/4] BUILD — {} target(s) [{}], {} cores...",
            build_targets.len(),
            build_targets.join(", "),
            ctx.num_cpus
        )));
    }

    let nvcc_bin = profile.cuda_root.join("bin").to_string_lossy().to_string();
    let versioned_var = profile.cuda_path_var();

    // Absolute --build (no cd, no reliance on relative layout)
    let build_dir_str = build_dir.to_string_lossy().replace('\\', "/");
    let build_target_args = foundry_cmake_build_target_args(ctx.include_extra_tools);
    let build_batch_lines = build_isolated_batch_script(
        &ctx.vs_devcmd,
        &ctx.cuda_path_forced,
        &nvcc_bin,
        &versioned_var,
        all_cuda_vars,
        ctx.ml64_bin.as_deref(),
        ctx.git_cmd_bin.as_deref(),
        format!(
            r#""{}" --build "{}" --config Release{build_target_args} -j {}"#,
            ctx.cmake_cmd, build_dir_str, ctx.num_cpus
        ),
    );
    let build_batch_content = batch_script_text(&build_batch_lines);
    let (_, build_batch_path) = foundry_batch_script_paths(&work_root, profile_id);
    if let Err(e) = tokio::fs::write(&build_batch_path, &build_batch_content).await {
        return Err(format!("Failed to write build script: {}", e));
    }

    // Non-elevated — same std::process path as configure.
    let (build_program, build_raw_tail) =
        crate::sidecar_elevate::cmd_script_launch(&build_batch_path);
    let state_for_stream = require_build_state("compilation").await?;

    // Compile is the longest phase with no liveness signal — add a heartbeat so a wedged
    // MSBuild/Ninja child (silent, still alive) is surfaced instead of hanging forever.
    let build_heartbeat = spawn_build_heartbeat(app_handle.clone());

    let build_outcome = match run_foundry_batch_streaming(
        &build_program,
        &build_raw_tail,
        &src_dir,
        app_handle,
        &state_for_stream,
        Some(std::time::Duration::from_secs(120 * 60)), // 2h guard for large CUDA builds
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            build_heartbeat.abort();
            clear_pids();
            foundry_console_end_session(app_handle, build_id);
            do_rollback(&cmake_build_output_dir).await;
            return Err(e);
        }
    };
    build_heartbeat.abort();

    let Some(build_status) = build_outcome.status else {
        clear_pids();
        foundry_console_end_session(app_handle, build_id);
        do_rollback(&cmake_build_output_dir).await;
        return Err("Build cancelled by user.".to_string());
    };

    let stderr_joined = build_outcome.stderr_lines.join("\n");
    // ninja prints `FAILED:` and the compiler diagnostics on stdout, so stderr alone
    // used to reach the user as a bare "Build failed.".
    let failure_text = failure_detail(&build_outcome.failure_excerpt, &stderr_joined);
    let mut recovered_tail_flake = false;
    if !build_status.success() {
        let precheck = check_foundry_core_binaries(&foundry_release_candidate_dirs(
            &build_dir,
            &src_dir,
        ));
        if precheck.all_present && is_windows_vs_tail_batch_flake(&stderr_joined) {
            recovered_tail_flake = true;
            if let Some(state) = snapshot_build_state().await {
                emit_build_event(
                    app_handle,
                    &state,
                    Some(
                        "[WARN] MSBuild exited non-zero after shipping targets linked \
                         (Windows VS tail rule: batch file cannot be found). \
                         Core binaries present — continuing validation."
                            .into(),
                    ),
                );
            }
        } else {
            ctx.rollback()
                .with_message(if failure_text.is_empty() {
                    "Build failed.".into()
                } else {
                    format!("Build failed:\n{failure_text}")
                })
                .execute()
                .await;

            clear_pids();
            *CURRENT_BUILD.lock().await = None;
            return Err(format!("Build failed.\n{failure_text}"));
        }
    }

    clear_pids();

    if is_cancelled() {
        // work/ nuked on exit
        return Err("Build cancelled by user.".to_string());
    }

    Ok(recovered_tail_flake)
}

/// Stage 5 — integrity validation of core binaries.
async fn stage_validate<'a>(ctx: &BuildCtx<'a>, recovered_tail_flake: bool) -> Result<(), String> {
    let app_handle = ctx.app_handle;
    let provider_id = ctx.provider_id;
    let profile_id = ctx.profile_id;
    let work_root = crate::config::foundry_work_dir(provider_id);
    let build_dir = work_root.join(format!("build-{profile_id}"));
    let src_dir = foundry_src_dir_for_profile(provider_id, profile_id);
    let cmake_build_output_dir = build_dir.join("bin").join("Release");

    // ── Integrity Validation ─────────────────────────────────────────

    {
        let mut current = CURRENT_BUILD.lock().await;
        if let Some(ref mut s) = *current {
            s.phase = BuildPhase::Validating;
        }
    }
    if let Some(state) = snapshot_build_state().await {
        emit_build_event(app_handle, &state, Some("[STAGE 4/4] VALIDATE — Checking core binaries...".into()));
    }

    let candidate_dirs = foundry_release_candidate_dirs(&build_dir, &src_dir);
    let binary_check = check_foundry_core_binaries(&candidate_dirs);
    let all_present = binary_check.all_present;
    let missing = binary_check.missing;
    let validated_binary_dir = binary_check.binary_dir;

    if let Some(found_dir) = &validated_binary_dir {
        if *found_dir != cmake_build_output_dir {
            log::info!("Binaries found at {:?}, updating provider path", found_dir);
            let mut cfg = ctx.worker.config.lock().map_err(|e| e.to_string())?;
            if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == provider_id) {
                let _ = found_dir.join("llama-server.exe");
                if let Err(e) = crate::profile_binaries::activate_profile_source(
                    p,
                    profile_id,
                    crate::profile_binaries::SOURCE_FOUNDRY,
                ) {
                    log::warn!("[foundry] path-correction activate failed: {e}");
                }
            }
            drop(cfg);
            if let Err(e) = persist_providers_atomic(&ctx.worker.config) {
                log::error!(
                    "[foundry] Failed to persist provider config after path correction: {}",
                    e
                );
            }
        }
    }

    if !all_present {
        ctx.rollback()
            .with_message(format!("Missing core binaries: {}", missing.join(", ")))
            .execute().await;

        *CURRENT_BUILD.lock().await = None;
        return Err(format!("Build completed but core binaries missing: {}", missing.join(", ")));
    }

    if ctx.include_extra_tools {
        let mut missing_extras = Vec::new();
        for bin in FOUNDRY_EXTRA_BINARIES {
            let found = candidate_dirs.iter().any(|dir| dir.join(bin).is_file());
            if !found {
                missing_extras.push(*bin);
            }
        }
        if !missing_extras.is_empty() {
            let msg = format!(
                "[WARN] Optional tools were requested but missing after build: {}. Core server/fit-params/llama-bench are OK.",
                missing_extras.join(", ")
            );
            log::warn!("[foundry] {msg}");
            if let Some(state) = snapshot_build_state().await {
                emit_build_event(app_handle, &state, Some(msg));
            }
        }
    }

    if recovered_tail_flake {
        log::warn!(
            "[foundry] Recovered Windows VS tail-rule flake for {provider_id}/{profile_id}"
        );
    }

    Ok(())
}

/// Stage 6 — publish sacred artifacts, activate foundry as ACTIVE, then Complete.
async fn stage_publish_activate<'a>(ctx: &BuildCtx<'a>, cmake_extra: &str) -> Result<(), String> {
    let app_handle = ctx.app_handle;
    let provider_id = ctx.provider_id;
    let profile_id = ctx.profile_id;
    let build_id = ctx.build_id;
    let work_root = crate::config::foundry_work_dir(provider_id);
    let build_dir = work_root.join(format!("build-{profile_id}"));
    let src_dir = foundry_src_dir_for_profile(provider_id, profile_id);

    // ── Success: publish artifacts, activate foundry as ACTIVE, THEN Complete ─
    // Do NOT emit Complete before path/source update — frontend refresh_build_info
    // on early Complete races and can pin binary_source_per_env back to bundled.

    if let Some(state) = snapshot_build_state().await {
        emit_build_event(
            app_handle,
            &state,
            Some("Build successful. Publishing artifacts + activating Foundry binary...".into()),
        );
    }

    // Publish sacred artifacts (copy from disposable work tree into artifacts/<id>/<env>/Release)
    // This is the ONLY place the sacred tree is written during a normal build.
    let sacred_binary_path = match publish_artifacts_to_sacred(provider_id, profile_id, &build_dir, &src_dir).await {
        Ok(p) => p,
        Err(e) => {
            foundry_console_end_session(app_handle, build_id);
            clear_pending_builds();
            *CURRENT_BUILD.lock().await = None;
            return Err(format!("Build succeeded but failed to publish sacred artifacts: {}", e));
        }
    };

    // Always force ACTIVE → foundry for this profile (even if --version probe fails).
    // Probe outside the config lock — never hold Mutex across await.
    let probed = crate::engine_build_info::get_binary_build_info(sacred_binary_path.clone()).await;
    {
        let mut cfg = ctx.worker.config.lock().map_err(|e| e.to_string())?;
        if let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == provider_id) {
            provider.downloaded_version_per_env.remove(profile_id);
            if let Err(e) = crate::profile_binaries::activate_profile_source(
                provider,
                profile_id,
                crate::profile_binaries::SOURCE_FOUNDRY,
            ) {
                log::error!("[foundry] activate foundry source failed: {e}");
            }

            let foundry_path = provider
                .binary_path_per_env
                .get(profile_id)
                .cloned()
                .unwrap_or_else(|| {
                    crate::config::to_relative_path(&std::path::PathBuf::from(&sacred_binary_path))
                });

            match probed {
                Ok(build_info_raw) => {
                    log::info!(
                        "[foundry] Captured build info for provider '{}' profile '{}': {} built {}",
                        provider_id,
                        profile_id,
                        build_info_raw.version,
                        build_info_raw.build_date
                    );
                    let arches =
                        crate::engine_utils::parse_cuda_architectures_from_cmake(cmake_extra);
                    let build_info = crate::types::BuildInfo {
                        version: build_info_raw.version,
                        build_date: build_info_raw.build_date,
                        cuda_version: build_info_raw.cuda_version.clone(),
                        cuda_architectures: if arches.is_empty() {
                            None
                        } else {
                            Some(arches)
                        },
                    };
                    provider
                        .build_info_per_env
                        .insert(profile_id.to_string(), build_info.clone());
                    let inv = provider
                        .inventory_per_env
                        .entry(profile_id.to_string())
                        .or_default();
                    inv.foundry = Some(crate::types::BinaryEntry {
                        path: foundry_path,
                        info: Some(build_info),
                    });
                }
                Err(e) => {
                    log::warn!(
                        "[foundry] Failed to capture build info for provider '{}': {} — Foundry still ACTIVE",
                        provider_id,
                        e
                    );
                    let inv = provider
                        .inventory_per_env
                        .entry(profile_id.to_string())
                        .or_default();
                    if inv.foundry.is_none() {
                        inv.foundry = Some(crate::types::BinaryEntry {
                            path: foundry_path,
                            info: None,
                        });
                    }
                }
            }
        }
        drop(cfg);
        if let Err(e) = persist_providers_atomic(&ctx.worker.config) {
            log::error!("[foundry] Failed to persist provider config: {}", e);
        }
    }

    // Completion belongs to the sequencer: it either finishes the session or starts
    // the queued profile. Publishing + activation above are shared by both paths.
    Ok(())
}

/// Close out the last profile: Complete, console banner, disposable work cleanup.
async fn finish_build(app_handle: &tauri::AppHandle, provider_id: &str, build_id: u64) {
    {
        let mut current = CURRENT_BUILD.lock().await;
        if let Some(ref mut state) = *current {
            if state.build_id == build_id {
                state.phase = BuildPhase::Complete;
            }
        }
    }
    if let Some(state) = snapshot_build_state().await {
        if state.build_id == build_id {
            emit_build_event(
                app_handle,
                &state,
                Some("Foundry build complete — ACTIVE binary source: foundry.".into()),
            );
        }
    }

    // Feed final success message into the Blackwell Output Console
    foundry_console_emit(
        app_handle,
        crate::output_console::format_console_banner("Foundry build completed successfully"),
        BlackwellOutputConsoleLineStyle::Success,
    );

    // End the session and clear its buffer (per design: clear on successful close)
    foundry_console_end_session(app_handle, build_id);

    // On a clean successful build, let the tracked child (cmake --build) + its subtree terminate naturally.
    // This restores the reliable behavior that existed before the directory redesign work.
    // We only do aggressive killing on explicit cancel and hard failure paths.
    //
    // Give the process tree a tiny moment to unwind before we nuke the (still disposable) work/ dir.
    // Any stubborn residue will be cleaned on the next build entry anyway.
    tokio::time::sleep(std::time::Duration::from_millis(750)).await;

    nuke_foundry_work_tree_on_exit(provider_id).await;

    // Just tidy the PID list. Do not kill on success — children are expected to die naturally
    // once the tracked cmake --build child has exited (pre-refactor behavior).
    let remaining = with_child_pids(|pids: &mut Vec<u32>| std::mem::take(pids)).unwrap_or_default();
    if !remaining.is_empty() {
        log::info!("[foundry] Success path: {} tracked PIDs left (expected to have exited naturally)", remaining.len());
    }

    let mut current = CURRENT_BUILD.lock().await;
    if current.as_ref().map(|state| state.build_id) == Some(build_id) {
        *current = None;
    }
}

/// Promote the next queued profile to the active build, in the same worker loop.
///
/// Called after the previous profile published successfully. The previous session
/// never emits `Complete`, so the completion badge (and the user's "done" moment)
/// only lands after the LAST queued profile. Returns the new build id, or `None`
/// when a cancel landed during the publish/cleanup window.
async fn advance_to_queued_build(
    worker: &FoundryWorkerApp,
    next: &BuildRequest,
    previous_build_id: u64,
) -> Option<u64> {
    let app_handle = &worker.app_handle;

    foundry_console_end_session(app_handle, previous_build_id);
    nuke_foundry_work_tree_on_exit(&next.provider_id).await;

    // A cancel may land while the previous profile is publishing. Never start the
    // queued profile after the user already aborted the session.
    if BUILD_CANCELLED.load(Ordering::SeqCst) {
        return None;
    }
    clear_pids();
    progress::reset();

    let build_id = BUILD_COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut current = CURRENT_BUILD.lock().await;
        if current.is_none() || BUILD_CANCELLED.load(Ordering::SeqCst) {
            return None;
        }
        *current = Some(BuildState {
            build_id,
            provider_id: next.provider_id.clone(),
            profile_id: next.environment.clone(),
            phase: BuildPhase::Configuring,
            auto_confirm: true,
        });
    }

    if let Some(state) = snapshot_build_state().await {
        emit_build_event(
            app_handle,
            &state,
            Some(format!(
                "[QUEUE] Previous profile published — starting queued {} build (Build ID {}).",
                next.environment.to_uppercase(),
                build_id
            )),
        );
    }

    Some(build_id)
}

/// One profile: stages 1–6, ending with publish + activation. Completion and the
/// build-both advance are owned by the sequencer below.
async fn run_single_build(
    worker: &FoundryWorkerApp,
    request: &BuildRequest,
    build_id: u64,
) -> Result<(), String> {
    let provider_id = request.provider_id.as_str();
    let environment = request.environment.as_str();
    let pr_url = request.pr_url.as_deref();
    let max_cores = request.max_cores;
    let cmake_flags = request.cmake_flags.as_deref();
    let generator = request.generator.as_deref();
    let include_extra_tools = request.include_extra_tools;

    let manifest = foundry_toolchain::load_manifest()?;
    let profile = foundry_toolchain::validate_profile_ready(environment)?;
    let profile_id = profile.env_label().to_string();
    let all_cuda_vars = foundry_toolchain::all_cuda_path_vars(&manifest);

    let app_handle = &worker.app_handle;

    // A queued profile can be cancelled between publish and start; never let it run
    // a git sync against a session the user already aborted.
    if is_cancelled() {
        clear_pending_builds();
        return Err("Build cancelled by user.".to_string());
    }

    foundry_console_start_session(app_handle, build_id, provider_id, environment);

    foundry_console_emit(
        app_handle,
        format!(
            "=== Starting Foundry build for '{}' ({}) - Build ID {} ===",
            provider_id, environment, build_id
        ),
        BlackwellOutputConsoleLineStyle::Command,
    );

    foundry_console_emit(
        app_handle,
        "Phase: Initializing repository and environment...".to_string(),
        BlackwellOutputConsoleLineStyle::Highlight,
    );

    foundry_console_emit(
        app_handle,
        "Phase: Configuring (Ninja)...".to_string(),
        BlackwellOutputConsoleLineStyle::Highlight,
    );

    let state = require_build_state("build start").await?;

    emit_build_event(app_handle, &state, None);

    // Immediate feedback to the UI so the user sees the modal is alive (fixes the long "nothing happening" delay
    // after clicking the final Start/Proceed button). Heavy work (stop engines + git) follows.
    // The actual engine stop (if needed) happens below and will emit its own progress.
    // We emit a generic early message so the UI feels responsive immediately.

    // Stop engines for this provider — but only if any are actually running.
    // This avoids unnecessary 5+ second delays when the user has no engines active for this provider.
    let backend_type: String = {
        let cfg = worker.config.lock().map_err(|e| e.to_string())?;
        cfg.providers.iter()
            .find(|p| p.id == provider_id)
            .map(|p| p.id.clone())
            .unwrap_or_default()
    };

    let profile_key = profile_id.to_ascii_lowercase();
    let running_for_profile: Vec<_> = {
        let stack = worker.stack.lock().await;
        stack.get_status()
            .into_iter()
            .filter(|e| {
                let slot_profile = if e.binary_profile.is_empty() {
                    crate::config::DEFAULT_BINARY_PROFILE
                } else {
                    e.binary_profile.as_str()
                };
                e.provider_type == backend_type
                    && e.status != "IDLE"
                    && slot_profile.eq_ignore_ascii_case(&profile_key)
            })
            .collect()
    };

    let _stopped_count = if running_for_profile.is_empty() {
        // Fast path — nothing to stop for this profile
        if let Some(s) = snapshot_build_state().await {
            emit_build_event(app_handle, &s, Some(format!(
                "No running engines for '{}' profile '{}' — proceeding directly to build.",
                provider_id, profile_id
            )));
        }
        0
    } else {
        let stopped: Vec<usize> = EngineStack::stop_slots_by_provider_and_profile_parallel(
            &backend_type,
            &profile_key,
            &worker.stack,
        )
        .await;
        if !stopped.is_empty() {
            let current = CURRENT_BUILD.lock().await;
            if let Some(ref s) = *current {
                emit_build_event(app_handle, s,
                    Some(format!(
                        "Stopping {} running engine(s) for '{}' profile '{}' before build...",
                        stopped.len(), provider_id, profile_id
                    )));
            }
        }
        stopped.len()
    };

    let work_root = crate::config::foundry_work_dir(provider_id);

    // Keep work/ between builds (fingerprint decides reuse of build-{profile}/). Ensure root exists.
    if let Err(e) = tokio::fs::create_dir_all(&work_root).await {
        rollback_build(app_handle, provider_id, &profile_id, build_id)
            .execute()
            .await;
        return Err(format!("Failed to create work directory: {}", e));
    }

    // Pre-compute values shared across stages (avoids re-deriving in each stage).
    let available: usize = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(8);
    let max_cores_usize: Option<usize> = max_cores.map(|n| n as usize);
    let num_cpus = max_cores_usize.unwrap_or(available).min(available).max(2);
    let cmake_exe = foundry_toolchain::resolve_cmake_exe()?;
    let cmake_cmd = cmake_exe.to_string_lossy().replace('\\', "/");
    let vs_devcmd = profile.vs_devcmd.to_string_lossy().to_string();
    let cuda_path_forced = profile.cuda_root.to_string_lossy().to_string();
    let ml64_bin = profile
        .ml64_exe(&manifest)
        .as_deref()
        .and_then(|p| p.parent())
        .map(|p| p.to_string_lossy().to_string());

    let ctx = BuildCtx {
        worker,
        app_handle,
        provider_id,
        profile_id: &profile_id,
        build_id,
        manifest: &manifest,
        profile: &profile,
        all_cuda_vars: &all_cuda_vars,
        pr_url,
        max_cores,
        cmake_flags,
        generator,
        include_extra_tools,
        num_cpus,
        cmake_cmd,
        git_cmd_bin: None, // set after git_exe is resolved in stage_git_ops
        ml64_bin,
        vs_devcmd,
        cuda_path_forced,
    };

    // Stage 1: git clone/pull, vendor patches, optional GitHub PR
    let git_exe = stage_git_ops(&ctx).await?;

    // Update git_cmd_bin now that we have the git exe path
    let git_cmd_bin = git_exe.parent().map(|p| p.to_string_lossy().to_string());
    let ctx = BuildCtx {
        git_cmd_bin,
        ..ctx
    };

    // Stage 2: CMake configure
    let cmake_extra = stage_cmake_configure(&ctx).await?;

    // Stage 3: wait for user confirmation
    stage_wait_for_confirm(&ctx, &cmake_extra).await?;

    // Stage 4: compile
    let recovered_tail_flake = stage_compile(&ctx).await?;

    // Stage 5: integrity validation
    stage_validate(&ctx, recovered_tail_flake).await?;

    // Stage 6: publish + activate (the binary is the active source even when a sibling
    // profile is still queued behind it).
    stage_publish_activate(&ctx, &cmake_extra).await?;
    Ok(())
}

/// Sequencer — one profile, then any queued profile (build-both), in the same
/// background task. The previous profile never emits Complete when a sibling is
/// queued, so the UI's terminal state only arrives after the last profile.
async fn run_foundry_build_worker(
    worker: FoundryWorkerApp,
    provider_id: String,
    environment: String,
    pr_url: Option<String>,
    max_cores: Option<u32>,
    cmake_flags: Option<String>,
    generator: Option<String>,
    include_extra_tools: bool,
    build_id: u64,
) -> Result<(), String> {
    let mut request = BuildRequest {
        provider_id,
        environment,
        pr_url,
        max_cores,
        cmake_flags,
        generator,
        include_extra_tools,
    };
    let mut build_id = build_id;
    loop {
        run_single_build(&worker, &request, build_id).await?;
        let Some(next) = take_pending_build() else {
            finish_build(&worker.app_handle, &request.provider_id, build_id).await;
            return Ok(());
        };
        match advance_to_queued_build(&worker, &next, build_id).await {
            Some(next_id) => {
                request = next;
                build_id = next_id;
            }
            None => {
                clear_pending_builds();
                return Err("Build cancelled by user.".to_string());
            }
        }
    }
}


#[tauri::command]
pub async fn foundry_cancel(
    app: tauri::State<'_, crate::engine::AppContext>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    BUILD_CANCELLED.store(true, Ordering::SeqCst);
    // Cancel the whole session, including a build-both sibling that has not started.
    clear_pending_builds();

    kill_all_children();

    let mut current = CURRENT_BUILD.lock().await;
    if let Some(state) = current.take() {
        // A close click can land during the 750 ms post-Complete cleanup. That is not
        // a cancellation — never overwrite a success with a Failed event.
        if matches!(state.phase, BuildPhase::Complete) {
            return Ok(());
        }
        emit_build_event(&app_handle, &state,
            Some("Build cancelled by user.".into()));

        // Feed cancellation into the Blackwell Output Console
        app.blackwell_output_console_manager.emit_line_to_category(
            BlackwellOutputConsoleCategory::Foundry,
            "=== Build was cancelled by user ===".to_string(),
            BlackwellOutputConsoleLineStyle::Warning,
        );

        app.blackwell_output_console_manager
            .end_foundry_build_session(state.build_id);

        nuke_foundry_work_tree_on_exit(&state.provider_id).await;

        // Emit a final Failed phase event for the frontend (existing behavior)
        let event = serde_json::json!({
            "build_id": state.build_id,
            "phase": "Failed",
            "provider_id": state.provider_id,
            "environment": state.profile_id,
            "log_line": Some("Build cancelled by user."),
        });
        crate::ipc_emit::emit_guarded(&app_handle, "foundry-progress", &event);
    }

    Ok(())
}

#[tauri::command]
pub async fn foundry_preview_source(
    app: tauri::State<'_, crate::engine::AppContext>,
    app_handle: tauri::AppHandle,
    provider_id: String,
    environment: String,
) -> Result<FoundrySourcePreview, String> {
    let profile_key = environment.to_ascii_lowercase();
    if let Err(e) = crate::config::ensure_foundry_patches_materialized(&app_handle) {
        log::warn!("[foundry] preview patch materialize: {e}");
    }
    let (provider_git_url, provider_branch, installed_version, installed_commit, installed_build_date, has_foundry_binary, pinned_commit_raw) = {
        let cfg = app.config.lock().map_err(|e| e.to_string())?;
        let provider = cfg
            .providers
            .iter()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;
        let branch = if provider.branch.trim().is_empty() {
            "main".to_string()
        } else {
            provider.branch.clone()
        };
        let pinned_commit_raw = provider
            .pinned_commit_per_env
            .get(&profile_key)
            .or_else(|| {
                provider
                    .pinned_commit_per_env
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&profile_key))
                    .map(|(_, v)| v)
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let inv = provider.inventory_per_env.get(&profile_key);
        let foundry_entry = inv.and_then(|i| i.foundry.as_ref());
        let build_info = foundry_entry
            .and_then(|e| e.info.as_ref())
            .or_else(|| provider.build_info_per_env.get(&profile_key));
        let installed_version = build_info.map(|b| b.version.clone());
        let installed_build_date = build_info.map(|b| b.build_date.clone());
        let installed_commit = installed_version
            .as_deref()
            .and_then(extract_commit_from_build_version);

        let path_candidates: Vec<String> = [
            foundry_entry.map(|e| e.path.clone()),
            provider.binary_path_per_env.get(&profile_key).cloned(),
            Some(
                crate::config::foundry_artifact_release_dir(&provider_id, &profile_key)
                    .join("llama-server.exe")
                    .to_string_lossy()
                    .to_string(),
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        let has_foundry_binary = path_candidates.iter().any(|p| {
            let abs = crate::config::resolve_path(p);
            abs.is_file()
        });

        (
            provider.git_url.clone(),
            branch,
            installed_version,
            installed_commit,
            installed_build_date,
            has_foundry_binary,
            pinned_commit_raw,
        )
    };
    let profile_source = foundry_profile_git_source(
        &provider_id,
        &profile_key,
        &provider_git_url,
        &provider_branch,
    );
    let git_url = profile_source.git_url;
    let branch = profile_source.branch;
    let pinned_commit = pinned_commit_raw.as_deref().map(short_commit_hash);

    // Inventory often keeps mtime placeholders ("foundry-artifact") after a successful build
    // when --version parse lagged the new llama.cpp format. Probe the sacred exe once so the
    // banner can say "matches latest" instead of lying about a missing install.
    let (installed_version, installed_commit, installed_build_date) = if has_foundry_binary
        && installed_commit.is_none()
    {
        let probe_path = {
            let cfg = app.config.lock().map_err(|e| e.to_string())?;
            let provider = cfg
                .providers
                .iter()
                .find(|p| p.id == provider_id);
            let inv_path = provider
                .and_then(|p| p.inventory_per_env.get(&profile_key))
                .and_then(|i| i.foundry.as_ref())
                .map(|e| e.path.clone());
            let active_path = provider
                .and_then(|p| p.binary_path_per_env.get(&profile_key).cloned());
            inv_path
                .or(active_path)
                .unwrap_or_else(|| {
                    crate::config::foundry_artifact_release_dir(&provider_id, &profile_key)
                        .join("llama-server.exe")
                        .to_string_lossy()
                        .to_string()
                })
        };
        match crate::engine_build_info::get_binary_build_info(probe_path.clone()).await {
            Ok(info) => {
                let sidecar_path = crate::config::resolve_path(&probe_path);
                let commit = extract_commit_from_build_version(&info.version)
                    .or_else(|| crate::engine_build_info::read_sidecar_commit(&sidecar_path));
                if commit.is_some() {
                    let mut wrote = false;
                    if let Ok(mut cfg) = app.config.lock() {
                        if let Some(provider) =
                            cfg.providers.iter_mut().find(|p| p.id == provider_id)
                        {
                            let date = info.build_date.clone();
                            provider
                                .build_info_per_env
                                .insert(profile_key.clone(), info.clone());
                            let inv = provider
                                .inventory_per_env
                                .entry(profile_key.clone())
                                .or_default();
                            let path = inv
                                .foundry
                                .as_ref()
                                .map(|e| e.path.clone())
                                .unwrap_or_else(|| {
                                    crate::config::to_relative_path(&crate::config::resolve_path(
                                        &probe_path,
                                    ))
                                });
                            inv.foundry = Some(crate::types::BinaryEntry {
                                path,
                                info: Some(info.clone()),
                            });
                            wrote = true;
                            log::info!(
                                "[foundry] Preview refreshed {}/{} version → {} ({})",
                                provider_id,
                                profile_key,
                                info.version,
                                date
                            );
                        }
                    }
                    if wrote {
                        // Must not hold config lock — persist re-locks.
                        let _ = persist_providers_atomic(&app.config);
                    }

                }
                (Some(info.version), commit, Some(info.build_date))
            }
            Err(_) => (installed_version, installed_commit, installed_build_date),
        }
    } else {
        (installed_version, installed_commit, installed_build_date)
    };

    if git_url.trim().is_empty() {
        return Ok(FoundrySourcePreview {
            status: "unknown".into(),
            branch,
            local_commit: None,
            remote_commit: None,
            installed_version,
            installed_commit,
            pinned_commit,
            message: "Provider has no git URL — cannot compare source revisions.".into(),
            banner_tone: "muted".into(),
        });
    }

    let src_dir = crate::config::foundry_dir(&provider_id).join(&profile_source.dir_name);
    let has_repo = src_dir.join(".git").exists();
    let git_exe = ensure_git_available(&app_handle).await.ok();

    let local_commit = if has_repo {
        match git_exe.as_ref() {
            Some(exe) => git_rev_parse_short(exe, &src_dir).await,
            None => None,
        }
    } else {
        None
    };

    let remote_commit = if let Some(ref exe) = git_exe {
        git_ls_remote_short(exe, git_url.trim(), branch.trim()).await
    } else {
        None
    };

    let remote_known = remote_commit.is_some();
    let source_current = if remote_known {
        local_commit
            .as_deref()
            .zip(remote_commit.as_deref())
            .map(|(local, remote)| commits_match(local, remote))
            .unwrap_or(false)
    } else {
        has_repo
    };

    let env_label = environment.to_uppercase();
    let local_s = local_commit.as_deref().unwrap_or("?");
    let remote_s = remote_commit.as_deref().unwrap_or("?");

    let (status, message, banner_tone) = if let Some(ref pin_short) = pinned_commit {
        let remote_note = match remote_commit.as_deref() {
            Some(r) if !commits_match(pin_short, r) => format!(" Origin is at {r} (ignored while frozen)."),
            _ => String::new(),
        };
        if installed_commit
            .as_deref()
            .map(|ic| commits_match(ic, pin_short))
            .unwrap_or(false)
        {
            (
                "pinned",
                format!(
                    "{env_label} is frozen on commit {pin_short} — builds skip origin/{branch} pulls until unfrozen.{remote_note}"
                ),
                "amber",
            )
        } else {
            let inst = installed_commit
                .as_deref()
                .or(installed_version.as_deref())
                .unwrap_or("none");
            (
                "pinned_stale",
                format!(
                    "{env_label} is frozen on commit {pin_short} (installed: {inst}) — rebuild to match the pinned commit.{remote_note}"
                ),
                "amber",
            )
        }
    } else if !has_repo {
        (
            "first_clone",
            format!(
                "First build will clone {} @ {} — download can take several minutes on slow internet.",
                git_url.trim(),
                branch
            ),
            "cyan",
        )
    } else if remote_known
        && local_commit.is_some()
        && remote_commit.is_some()
        && !commits_match(local_s, remote_s)
    {
        (
            "update_available",
            format!(
                "New commits on {} — local {} → remote {}. Build will pull before compile.",
                branch, local_s, remote_s
            ),
            "cyan",
        )
    } else if source_current
        && installed_commit.is_some()
        && local_commit.is_some()
        && commits_match(installed_commit.as_deref().unwrap(), local_s)
    {
        (
            "up_to_date",
            format!(
                "Your {} binary already matches the latest {} source (commit {}). Rebuild only if you changed CMake flags or GPU architectures.",
                env_label, branch, local_s
            ),
            "amber",
        )
    } else if source_current && has_foundry_binary && installed_commit.is_none() {
        // Binary is on disk (you just built) but inventory still has a placeholder version
        // like "foundry-artifact" — never claim "no binary installed".
        let when = installed_build_date
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "unknown")
            .map(|d| format!(" (file {d})"))
            .unwrap_or_default();
        (
            "binary_present_unknown_rev",
            format!(
                "{} Foundry binary is installed{when}; source is current on {} ({}). Commit identity not in inventory yet — open Launch once or rebuild to refresh version probe. Not a missing install.",
                env_label, branch, local_s
            ),
            "amber",
        )
    } else if source_current && !has_foundry_binary && installed_commit.is_none() {
        (
            "no_binary",
            format!(
                "Repository is current on {} ({}), but no {} Foundry binary is installed yet — build required.",
                branch, local_s, env_label
            ),
            "cyan",
        )
    } else if source_current {
        (
            "binary_stale",
            format!(
                "Repository is current on {} ({}), but your {} binary ({}) was built from a different revision — build recommended.",
                branch,
                local_s,
                env_label,
                installed_version.as_deref().unwrap_or("unknown")
            ),
            "cyan",
        )
    } else if !remote_known {
        (
            "offline",
            format!(
                "Could not reach remote git (offline?). Local checkout: {}.",
                local_s
            ),
            "muted",
        )
    } else {
        (
            "unknown",
            "Could not determine whether a rebuild is needed.".into(),
            "muted",
        )
    };

    Ok(FoundrySourcePreview {
        status: status.into(),
        branch,
        local_commit,
        remote_commit,
        installed_version,
        installed_commit,
        pinned_commit,
        message,
        banner_tone: banner_tone.into(),
    })
}

/// Freeze or unfreeze a provider profile to a specific git commit SHA.
/// - `commit: None` or empty → unfreezes the profile (future builds track `origin/<branch>`).
/// - `commit: Some("HEAD")` → resolves the current local upstream base commit (or `origin/<branch>` if not cloned yet) and pins it.
/// - `commit: Some("<sha>")` → validates the SHA (expanding to 40-char if present locally) and pins it.
/// Returns the pinned 8-char short SHA, or `None` when unfrozen.
#[tauri::command]
pub async fn foundry_set_pinned_commit(
    app: tauri::State<'_, crate::engine::AppContext>,
    app_handle: tauri::AppHandle,
    provider_id: String,
    environment: String,
    commit: Option<String>,
) -> Result<Option<String>, String> {
    let profile_key = environment.trim().to_ascii_lowercase();
    if profile_key.is_empty() {
        return Err("Profile environment is required".into());
    }

    let requested = commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if let Err(e) = crate::config::ensure_foundry_patches_materialized(&app_handle) {
        log::warn!("[foundry] pin patch materialize: {e}");
    }

    let (provider_git_url, provider_branch) = {
        let cfg = app.config.lock().map_err(|e| e.to_string())?;
        let provider = cfg
            .providers
            .iter()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;
        let branch = if provider.branch.trim().is_empty() {
            "main".to_string()
        } else {
            provider.branch.clone()
        };
        (provider.git_url.clone(), branch)
    };
    let profile_source = foundry_profile_git_source(
        &provider_id,
        &profile_key,
        &provider_git_url,
        &provider_branch,
    );
    let git_url = profile_source.git_url;
    let branch = profile_source.branch;

    let resolved_full = match requested {
        None => None,
        Some(raw) => {
            let src_dir = crate::config::foundry_dir(&provider_id).join(&profile_source.dir_name);
            let has_repo = src_dir.join(".git").exists();
            let git_exe = ensure_git_available(&app_handle).await?;

            if raw.eq_ignore_ascii_case("HEAD") {
                let from_local = if has_repo {
                    git_rev_parse_upstream_full(&git_exe, &src_dir).await
                } else {
                    None
                };
                let full = match from_local {
                    Some(sha) => sha,
                    None if !git_url.trim().is_empty() => {
                        git_ls_remote_full(&git_exe, git_url.trim(), branch.trim())
                            .await
                            .ok_or_else(|| {
                                "Could not resolve current commit locally or from origin.".to_string()
                            })?
                    }
                    None => {
                        return Err(
                            "No local checkout or git URL available to resolve a commit to freeze."
                                .into(),
                        );
                    }
                };
                Some(full)
            } else {
                let validated = validate_commit_sha(&raw)?;
                // Expand short SHA to full 40-char if the commit is already in the local repo.
                let expanded = if has_repo {
                    git_hidden_output(
                        git_exe,
                        src_dir,
                        vec![
                            "rev-parse".into(),
                            "--verify".into(),
                            "--quiet".into(),
                            format!("{validated}^{{commit}}"),
                        ],
                    )
                    .await
                    .ok()
                    .filter(|o| o.status.success())
                    .and_then(|o| validate_commit_sha(&String::from_utf8_lossy(&o.stdout)).ok())
                } else {
                    None
                };
                Some(expanded.unwrap_or(validated))
            }
        }
    };

    {
        let mut cfg = app.config.lock().map_err(|e| e.to_string())?;
        let provider = cfg
            .providers
            .iter_mut()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;
        // Remove any case-variant key first so the map stays normalized lowercase.
        provider
            .pinned_commit_per_env
            .retain(|k, _| !k.eq_ignore_ascii_case(&profile_key));
        if let Some(ref full) = resolved_full {
            provider
                .pinned_commit_per_env
                .insert(profile_key.clone(), full.clone());
        }
    }
    persist_providers_atomic(&app.config)?;

    let short = resolved_full.as_deref().map(short_commit_hash);
    if let Some(ref s) = short {
        log::info!("[foundry] Frozen {}/{} at commit {}", provider_id, profile_key, s);
    } else {
        log::info!("[foundry] Unfrozen {}/{} (tracking origin/{})", provider_id, profile_key, branch);
    }
    Ok(short)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundryFlagMode {
    pub id: String,
    pub label: String,
    pub profile: String,
    pub hint: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundryFlagDefaults {
    pub default_profile: String,
    pub mandatory: String,
    pub modes: Vec<FoundryFlagMode>,
}

/// Everything the BUILD FLAGS panel needs, so the default exists in exactly one place.
///
/// The panel used to carry its own copy of the default (and a placeholder literal), which
/// is how a dead `-DGGML_AVX512=ON` survived in the UI long after the backend changed.
///
/// Which shape counts as the default is the app channel's call, resolved once in
/// `templates::default_build_profile_for_provider` (DEV packs the engines users download, so it
/// starts on the PORTABLE ship shape; a REL install starts on the factory profile).
#[tauri::command]
pub async fn foundry_flag_defaults(provider_id: String) -> Result<FoundryFlagDefaults, String> {
    tokio::task::spawn_blocking(move || FoundryFlagDefaults {
        default_profile: crate::templates::default_build_profile_for_provider(&provider_id),
        mandatory: cmake::FOUNDRY_MANDATORY_CMAKE_FLAGS.trim().to_string(),
        modes: cmake::BUILD_FLAG_MODES
            .iter()
            // DEV-only modes (the portable/shipping shape) exist for the maintainer; a
            // shipped app has nowhere to publish an engine, so it never offers them.
            .filter(|mode| !mode.dev_only || cfg!(debug_assertions))
            .map(|mode| FoundryFlagMode {
                id: mode.id.to_string(),
                label: mode.label.to_string(),
                profile: mode.profile.to_string(),
                hint: mode.hint.to_string(),
            })
            .collect(),
    })
    .await
    .map_err(|e| format!("foundry_flag_defaults task panicked: {e}"))
}

#[tauri::command]
pub async fn foundry_status() -> Result<Option<BuildProgress>, String> {
    let current = CURRENT_BUILD.lock().await;
    Ok(current.as_ref().map(|state| BuildProgress {
        build_id: state.build_id,
        phase: state.phase.step_name().to_string(),
        provider_id: state.provider_id.clone(),
        environment: state.profile_id.clone(),
        log_line: None,
        progress: progress::snapshot(),
        queued_environments: queued_environments(),
    }))
}

#[tauri::command]
pub async fn foundry_confirm_build() -> Result<(), String> {
    let mut current = CURRENT_BUILD.lock().await;
    if let Some(ref mut state) = *current {
        if matches!(state.phase, BuildPhase::WaitingForConfirm) {
            state.phase = BuildPhase::Building;
            BUILD_CONFIRM_NOTIFY.notify_waiters();
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn foundry_resume_backup() -> Result<(), String> {
    let mut current = CURRENT_BUILD.lock().await;
    if let Some(ref mut state) = *current {
        if matches!(state.phase, BuildPhase::BackupLocked(_)) {
            state.phase = BuildPhase::Configuring;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn refresh_build_info(
    provider_id: String,
    app: tauri::State<'_, crate::engine::AppContext>,
) -> Result<Vec<crate::types::ProviderConfig>, String> {
    let mut provider = {
        let cfg = app.config.lock().map_err(|e| e.to_string())?;
        cfg.providers
            .iter()
            .find(|p| p.id == provider_id)
            .cloned()
            .ok_or_else(|| format!("Provider '{}' not found", provider_id))?
    };
    let before_source = provider.binary_source_per_env.clone();
    let before_paths = provider.binary_path_per_env.clone();
    crate::profile_binaries::resolve_after_source_change(&mut provider);
    let probed_changed = enrich_provider_binary_info(&mut provider, &provider_id).await;
    if probed_changed {
        crate::profile_binaries::resolve_after_source_change(&mut provider);
    }
    let inventory_changed = provider.binary_source_per_env != before_source
        || provider.binary_path_per_env != before_paths
        || probed_changed;

    // Always write resolved provider back — previously only probe-change persisted,
    // so auto-pick / Foundry activation from resolve was discarded when versions reused.
    {
        let mut cfg = app.config.lock().map_err(|e| e.to_string())?;
        if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == provider_id) {
            *p = provider.clone();
        }
        drop(cfg);
        if inventory_changed {
            if let Err(e) =
                crate::config::persist_user_providers_meta(std::slice::from_ref(&provider))
            {
                log::error!("[foundry] Failed to persist provider config: {}", e);
            }
        }
    }

    let cfg = app.config.lock().map_err(|e| e.to_string())?;
    Ok(cfg.providers.clone())
}

#[tauri::command]
pub async fn foundry_restore(
    provider_id: String,
    environment: String,
    app: tauri::State<'_, crate::engine::AppContext>,
) -> Result<(), String> {
    let manifest = foundry_toolchain::load_manifest()?;
    let env_label = foundry_toolchain::find_profile_def(&manifest, &environment)?.id.clone();

    {
        let stopped = EngineStack::stop_slots_by_provider_and_profile_parallel(
            &provider_id,
            &env_label,
            &app.stack,
        )
        .await;
        if !stopped.is_empty() {
            log::info!(
                "[restore] Stopped {} engine(s) for '{}' profile '{}' before restore",
                stopped.len(),
                provider_id,
                env_label
            );
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(1000)).await;
    }

    // --- Artifacts-based restore (Release.prev → Release) ---
    let sacred_release = crate::config::foundry_artifact_release_dir(&provider_id, &env_label);
    let artifacts_prev = sacred_release
        .parent()
        .ok_or_else(|| format!(
            "Invalid artifact path for '{}' ({}): {}",
            provider_id, env_label, sacred_release.display()
        ))?
        .join("Release.prev");

    if !artifacts_prev.exists() {
        return Err(format!(
            "No previous build found for '{}' ({}).\n\
             The current system keeps one previous artifact automatically as Release.prev.\n\
             Rebuild the profile to create a new backup.",
            provider_id, env_label
        ));
    }

    // Remove current Release dir if it exists
    if sacred_release.exists() {
        tokio::fs::remove_dir_all(&sacred_release).await
            .map_err(|e| format!("Failed to remove current Release: {}", e))?;
    }

    // Move .prev -> current Release
    tokio::fs::rename(&artifacts_prev, &sacred_release)
        .await
        .map_err(|e| format!("Failed to restore previous artifact: {}", e))?;

    // Verify restored exe exists — fail hard if missing
    let restored_exe = sacred_release.join("llama-server.exe");
    if !restored_exe.exists() {
        return Err(format!(
            "Restored artifact missing llama-server.exe at {}",
            restored_exe.display()
        ));
    }

    // Extract build info — fail hard if extraction fails
    let info = crate::engine_build_info::get_binary_build_info(restored_exe.to_string_lossy().to_string()).await
        .map_err(|e| format!("Failed to extract build info from restored binary: {}", e))?;

    {
        let mut cfg = app.config.lock().map_err(|e| e.to_string())?;
        if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == provider_id) {
            if let Err(e) = crate::profile_binaries::activate_profile_source(
                p,
                &env_label,
                crate::profile_binaries::SOURCE_FOUNDRY,
            ) {
                log::error!("[foundry] restore activate failed: {e}");
            }
            p.build_info_per_env
                .insert(env_label.to_string(), info.clone());
            let inv = p
                .inventory_per_env
                .entry(env_label.to_string())
                .or_default();
            let foundry_path = inv
                .foundry
                .as_ref()
                .map(|e| e.path.clone())
                .or_else(|| p.binary_path_per_env.get(&env_label).cloned())
                .unwrap_or_default();
            inv.foundry = Some(crate::types::BinaryEntry {
                path: foundry_path,
                info: Some(info),
            });
        }
        drop(cfg);
    }

    // Persist with error logging (not silent discard)
    if let Err(e) = persist_providers_atomic(&app.config) {
        log::error!("[restore] Failed to persist provider config: {}", e);
    }

    // Emit Blackwell Output Console event for restore completion
    app.blackwell_output_console_manager.emit_line_to_category(
        crate::output_console::BlackwellOutputConsoleCategory::Foundry,
        format!("=== Restored previous artifact for {} ({}) ===", provider_id, env_label),
        crate::output_console::BlackwellOutputConsoleLineStyle::Success,
    );

    log::info!("[restore] Restored previous artifact for {} {}", provider_id, env_label);
    Ok(())
}

// ── Helpers ──────────────────────────────────────────────────────────

fn format_file_build_date(path: &std::path::Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mt = meta.modified().ok()?;
    use chrono::{DateTime, Local};
    let dt: DateTime<Local> = mt.into();
    Some(dt.format("%Y-%m-%d %H:%M").to_string())
}

/// Keep cached --version when non-placeholder and on-disk mtime still matches.
fn can_reuse_build_info(path: &str, existing: Option<&crate::types::BuildInfo>) -> bool {
    let Some(info) = existing else {
        return false;
    };
    if crate::engine_build_info::is_placeholder_build_version(&info.version) {
        return false;
    }
    let resolved = crate::config::resolve_path(path);
    match format_file_build_date(&resolved) {
        Some(date) => date == info.build_date,
        None => false,
    }
}

fn finish_build_info(
    mut info: crate::types::BuildInfo,
    build_profile: &str,
    preserve_cuda: Option<Vec<String>>,
) -> crate::types::BuildInfo {
    if let Some(arch) = preserve_cuda.filter(|v| !v.is_empty()) {
        info.cuda_architectures = Some(arch);
    }
    crate::engine_utils::enrich_build_info_cuda_arch(info, build_profile)
}

/// One `--version` probe (catalog-style). Used only for paths that cannot be reused.
async fn probe_build_info_fresh(
    path: &str,
    build_profile: &str,
    preserve_cuda: Option<Vec<String>>,
) -> Option<crate::types::BuildInfo> {
    let info = crate::engine_build_info::get_binary_build_info(path.to_string()).await.ok()?;
    if crate::engine_build_info::is_placeholder_build_version(&info.version) {
        return None;
    }
    Some(finish_build_info(info, build_profile, preserve_cuda))
}

struct ProbeTarget {
    /// Absolute path key (dedupe).
    key: String,
    /// Config-relative path string for get_binary_build_info.
    path: String,
    preserve_cuda: Option<Vec<String>>,
}

/// Collect inventory + active paths; reuse mtime-matched info; probe unique cold paths **in parallel**.
async fn enrich_provider_binary_info(
    provider: &mut crate::types::ProviderConfig,
    provider_id: &str,
) -> bool {
    let build_profile = provider.build_profile.clone();
    let profiles = foundry_toolchain::profile_ids_or_default();
    let mut changed = false;

    // key → best BuildInfo (reused or freshly probed)
    let mut resolved: std::collections::HashMap<String, crate::types::BuildInfo> =
        std::collections::HashMap::new();
    let mut to_probe: Vec<ProbeTarget> = Vec::new();
    let mut seen_keys: std::collections::HashSet<String> = std::collections::HashSet::new();

    let mut consider =
        |path: &str, existing: Option<&crate::types::BuildInfo>, preserve: Option<Vec<String>>| {
            let key = crate::config::resolve_path(path)
                .to_string_lossy()
                .to_string();
            if !seen_keys.insert(key.clone()) {
                return;
            }
            if can_reuse_build_info(path, existing) {
                if let Some(info) = existing {
                    resolved.insert(
                        key,
                        finish_build_info(info.clone(), &build_profile, preserve),
                    );
                }
                return;
            }
            to_probe.push(ProbeTarget {
                key,
                path: path.to_string(),
                preserve_cuda: preserve,
            });
        };

    for env_label in &profiles {
        let inv = provider.inventory_per_env.get(env_label);
        if let Some(entry) = inv.and_then(|i| i.bundled.as_ref()) {
            consider(
                &entry.path,
                entry.info.as_ref(),
                entry.info.as_ref().and_then(|i| i.cuda_architectures.clone()),
            );
        }
        if let Some(entry) = inv.and_then(|i| i.foundry.as_ref()) {
            consider(
                &entry.path,
                entry.info.as_ref(),
                entry.info.as_ref().and_then(|i| i.cuda_architectures.clone()),
            );
        }
        if let Some(entry) = inv.and_then(|i| i.catalog.as_ref()) {
            consider(
                &entry.path,
                entry.info.as_ref(),
                entry.info.as_ref().and_then(|i| i.cuda_architectures.clone()),
            );
        }
        if let Some(path) = provider.binary_path_per_env.get(env_label) {
            consider(
                path,
                provider.build_info_per_env.get(env_label),
                provider
                    .build_info_per_env
                    .get(env_label)
                    .and_then(|i| i.cuda_architectures.clone()),
            );
        }
    }

    if !to_probe.is_empty() {
        log::info!(
            "[refresh] {} — resolving engine identity for {} path(s)",
            provider_id,
            to_probe.len()
        );
        let profile = build_profile.clone();
        let futs: Vec<_> = to_probe
            .into_iter()
            .map(|t| {
                let profile = profile.clone();
                async move {
                    let info =
                        probe_build_info_fresh(&t.path, &profile, t.preserve_cuda.clone()).await;
                    (t.key, t.path, info)
                }
            })
            .collect();
        let results = futures_util::future::join_all(futs).await;
        for (key, path, info) in results {
            if let Some(info) = info {
                log::info!(
                    "[refresh] {} — {} → {} built {}",
                    provider_id,
                    path,
                    info.version,
                    info.build_date
                );
                resolved.insert(key, info);
            }
        }
    }

    let lookup = |path: &str| -> Option<crate::types::BuildInfo> {
        let key = crate::config::resolve_path(path)
            .to_string_lossy()
            .to_string();
        resolved.get(&key).cloned()
    };

    for env_label in &profiles {
        if let Some(inv) = provider.inventory_per_env.get_mut(env_label) {
            if let Some(entry) = inv.bundled.as_mut() {
                if let Some(info) = lookup(&entry.path) {
                    let existing = entry.info.as_ref();
                    if existing
                        .map(|e| e.version != info.version || e.build_date != info.build_date)
                        .unwrap_or(true)
                    {
                        entry.info = Some(info);
                        changed = true;
                    }
                }
            }
            if let Some(entry) = inv.foundry.as_mut() {
                if let Some(info) = lookup(&entry.path) {
                    let existing = entry.info.as_ref();
                    if existing
                        .map(|e| e.version != info.version || e.build_date != info.build_date)
                        .unwrap_or(true)
                    {
                        entry.info = Some(info);
                        changed = true;
                    }
                }
            }
            if let Some(entry) = inv.catalog.as_mut() {
                if let Some(info) = lookup(&entry.path) {
                    let existing = entry.info.as_ref();
                    if existing
                        .map(|e| e.version != info.version || e.build_date != info.build_date)
                        .unwrap_or(true)
                    {
                        entry.info = Some(info);
                        changed = true;
                    }
                }
            }
        }
        if let Some(path) = provider.binary_path_per_env.get(env_label).cloned() {
            if let Some(info) = lookup(&path) {
                log::debug!(
                    "[refresh] {} env '{}': {} built {}",
                    provider_id,
                    env_label,
                    info.version,
                    info.build_date
                );
                let existing = provider.build_info_per_env.get(env_label);
                if existing
                    .map(|e| e.version != info.version || e.build_date != info.build_date)
                    .unwrap_or(true)
                {
                    if provider.binary_source_per_env.get(env_label).map(|s| s.as_str())
                        == Some(crate::profile_binaries::SOURCE_CATALOG)
                    {
                        if let Some(inv) = provider.inventory_per_env.get_mut(env_label) {
                            if let Some(entry) = inv.catalog.as_mut() {
                                entry.info = Some(info.clone());
                            }
                        }
                    }
                    provider.build_info_per_env.insert(env_label.clone(), info);
                    changed = true;
                }
            }
        }
    }

    changed
}

/// Persist provider config through the per-provider user-config files.
///
/// "Atomic" is now literal: this reaches `save_provider_user_config`, which writes
/// temp → flush → rename. It previously called a plain `std::fs::write`, so the
/// name promised a guarantee the code did not provide — and a build that failed
/// part-way could leave a torn provider config behind.
fn persist_providers_atomic(config: &Arc<std::sync::Mutex<crate::config::AppConfig>>) -> Result<(), String> {
    let providers = {
        let cfg = config.lock().map_err(|e| e.to_string())?;
        cfg.providers.clone()
    };
    crate::config::persist_user_providers_meta(&providers)
}

/// Emit a progress event for intermediate steps within the current phase.
fn emit_config_event(
    app_handle: &tauri::AppHandle,
    provider_id: &str,
    profile_id: &str,
    build_id: u64,
    log_line: Option<String>,
) {
    let event = serde_json::json!({
        "build_id": build_id,
        "phase": "Configuring",
        "provider_id": provider_id,
        "environment": profile_id,
        "log_line": log_line,
        "progress": progress::snapshot(),
    });

    crate::ipc_emit::emit_guarded(app_handle, "foundry-progress", &event);
}

/// Rollback builder — allows attaching a custom failure message.
struct RollbackBuilder<'a> {
    app_handle: &'a tauri::AppHandle,
    provider_id: &'a str,
    profile_id: &'a str,
    build_id: u64,
    message: Option<String>,
}

impl<'a> RollbackBuilder<'a> {
    fn with_message(mut self, msg: String) -> Self {
        self.message = Some(msg);
        self
    }

    async fn execute(self) {
        let Self { app_handle, provider_id, profile_id, build_id, message } = self;

        // Directory rollback dance removed — sacred artifacts are never touched on failure paths.
        // The disposable work/ tree is nuked by the exit discipline in every terminal path.
        let msg = message.unwrap_or_else(|| "Build setup failed.".to_string());
        let event = serde_json::json!({
            "build_id": build_id,
            "phase": "Failed",
            "provider_id": provider_id,
            "environment": profile_id,
            "log_line": Some(msg),
        });

        crate::ipc_emit::emit_guarded(app_handle, "foundry-progress", &event);
        // Central cleanup — every rollback path ends the output-console session so its buffer
        // is released instead of leaking until the next build.
        foundry_console_end_session(app_handle, build_id);
        *CURRENT_BUILD.lock().await = None;
    }
}

fn rollback_build<'a>(
    app_handle: &'a tauri::AppHandle,
    provider_id: &'a str,
    profile_id: &'a str,
    build_id: u64,
) -> RollbackBuilder<'a> {
    RollbackBuilder {
        app_handle,
        provider_id,
        profile_id,
        build_id,
        message: None,
    }
}

/// No-op: sacred artifacts are untouched on failure and disposable `work/` is cleaned on exit.
async fn do_rollback(_cmake_build_output_dir: &PathBuf) {}

#[tauri::command]
pub async fn foundry_check_toolchain() -> Result<Vec<foundry_toolchain::ProfileCheck>, String> {
    tokio::task::spawn_blocking(foundry_toolchain::check_all_profiles)
        .await
        .map_err(|e| format!("foundry_check_toolchain task panicked: {e}"))?
}

#[tauri::command]
pub async fn foundry_get_profiles() -> Result<Vec<foundry_toolchain::ProfileDef>, String> {
    let manifest = foundry_toolchain::load_manifest()?;
    Ok(manifest.profiles)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundryWorkCacheStatus {
    /// Always true — work cache retention is on for all builds (UI compatibility).
    pub cache_enabled: bool,
    pub profile_id: String,
    pub build_dir_exists: bool,
    pub cmake_cache_present: bool,
    /// Bytes under `work/build-{profile}/` (this profile only).
    pub size_bytes: u64,
    /// Human label e.g. `1.24 GiB`.
    pub size_label: String,
    /// Bytes under entire `work/` for this provider (all profiles).
    pub work_total_bytes: u64,
    pub work_total_label: String,
    /// Optional compiler cache (sccache) discovered by `resolve_sccache_exe`.
    /// This is object-level caching, independent of the retained CMake work tree.
    pub sccache_available: bool,
    pub sccache_path: Option<String>,
    pub sccache_version: Option<String>,
    /// Bytes under the sccache object-cache directory (shared across Foundry builds).
    pub sccache_size_bytes: u64,
    pub sccache_size_label: String,
}

/// Confirm modal: warm/cold CMake tree + on-disk size for this provider/profile.
#[tauri::command]
pub async fn foundry_work_cache_status(
    provider_id: String,
    profile_id: String,
    include_sccache_size: Option<bool>,
) -> Result<FoundryWorkCacheStatus, String> {
    let profile_id = foundry_toolchain::normalize_profile_id(&profile_id);
    let work_root = crate::config::foundry_work_dir(&provider_id);
    let build_dir = work_root.join(format!("build-{profile_id}"));
    let build_dir_for_size = build_dir.clone();
    let work_root_for_size = work_root.clone();
    let scan_sccache_size = include_sccache_size.unwrap_or(true);
    let sccache_dir = foundry_toolchain::sccache_cache_dir();
    let sccache_dir_for_size = sccache_dir.clone();
    let (size_bytes, work_total_bytes, sccache_size_bytes, sccache_path, sccache_version) =
        tokio::task::spawn_blocking(move || {
            // The sccache probe spawns `sccache --version` - keep it in the blocking
            // pool with the directory walks instead of stalling the async runtime.
            let sccache_path = foundry_toolchain::resolve_sccache_exe();
            let sccache_version = sccache_path
                .as_deref()
                .and_then(foundry_toolchain::sccache_version);
            (
                dir_size_bytes(&build_dir_for_size),
                dir_size_bytes(&work_root_for_size),
                if scan_sccache_size {
                    dir_size_bytes(&sccache_dir_for_size)
                } else {
                    0
                },
                sccache_path,
                sccache_version,
            )
        })
        .await
        .map_err(|e| format!("cache size task failed: {e}"))?;
    // Object cache is independent of the retained tree: report it separately so the
    // confirm form can explain the difference instead of conflating both under "cache".
    let sccache_available = sccache_version.is_some();

    Ok(FoundryWorkCacheStatus {
        cache_enabled: foundry_keep_work_cache(),
        profile_id,
        build_dir_exists: build_dir.is_dir(),
        cmake_cache_present: build_dir.join("CMakeCache.txt").is_file(),
        size_bytes,
        size_label: format_bytes_label(size_bytes),
        work_total_bytes,
        work_total_label: format_bytes_label(work_total_bytes),
        sccache_available,
        sccache_path: sccache_path.map(|path| path.to_string_lossy().to_string()),
        sccache_version,
        sccache_size_bytes,
        // An unmeasured size is not a zero size. The summary variant skips the cache walk
        // (a 1500-file directory scan on every mount), and formatting that skip as "0 B"
        // made the form claim an empty object cache while the CACHE tab showed ~500 MB.
        // Empty label = "not measured"; the UI omits it instead of printing a number it
        // never read.
        sccache_size_label: if scan_sccache_size {
            format_bytes_label(sccache_size_bytes)
        } else {
            String::new()
        },
    })
}

/// Remove a retained Foundry tree and verify it is actually gone.
///
/// Windows keeps the last handle on a just-finished build tree open for a beat after the
/// final compiler/linker child exits (an AV scan of a freshly linked DLL does the same),
/// so a single `remove_dir_all` reports `os error 32` on a tree that is already dead —
/// which reads as "CLEAR CACHE did nothing". [`fstree::remove_dir_all_retrying`] backs off
/// for up to 8 s, then fails loudly and names the entry that still holds the handle.
async fn remove_foundry_tree_verified(
    path: &std::path::Path,
    label: &str,
) -> Result<(), String> {
    fstree::remove_dir_all_retrying(path)
        .await
        .map_err(|detail| format!("{label} could not be removed ({detail}): {}", path.display()))
}

/// Delete `foundry/engines/<provider>/work/` or one `build-{profile}/` subtree.
#[tauri::command]
pub async fn foundry_clear_work_cache(
    provider_id: String,
    profile_id: Option<String>,
) -> Result<(), String> {
    // Never race a live compile for its own build tree. The confirm form is only
    // shown before a build, so this is a guard against a stale/second window.
    if let Some(state) = snapshot_build_state().await {
        if state.provider_id == provider_id {
            return Err(
                "A Foundry build owns this work tree — wait for it to finish or cancel it before clearing."
                    .to_string(),
            );
        }
    }

    let work_root = crate::config::foundry_work_dir(&provider_id);
    if let Some(profile) = profile_id {
        let profile_id = foundry_toolchain::normalize_profile_id(&profile);
        let build_dir = work_root.join(format!("build-{profile_id}"));
        remove_foundry_tree_verified(&build_dir, "Foundry build tree").await?;
    } else if work_root.exists() {
        remove_foundry_tree_verified(&work_root, "Foundry work tree").await?;
    }
    Ok(())
}

/// Clear the sccache object cache (independent of the retained build tree).
///
/// Stops the sccache server first so Windows releases the cache file handles, then
/// removes the whole cache directory. The next build starts a fresh server and
/// recompiles objects as needed.
#[tauri::command]
pub async fn foundry_clear_sccache() -> Result<(), String> {
    if snapshot_build_state().await.is_some() {
        return Err(
            "A Foundry build is using the compiler cache — wait for it to finish or cancel it before clearing."
                .to_string(),
        );
    }

    if let Some(exe) = foundry_toolchain::resolve_sccache_exe() {
        // Best effort: a stale/absent server is fine; failure to stop is reported by
        // the directory removal if handles are still held.
        let _ = tokio::task::spawn_blocking(move || {
            let _ = crate::archive_util::command_no_window(&exe)
                .arg("--stop-server")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        })
        .await;
    }

    remove_foundry_tree_verified(
        &foundry_toolchain::sccache_cache_dir(),
        "sccache object cache",
    )
    .await
}

/// Download and verify official Mozilla sccache into `sdk/sccache/sccache.exe`.
#[tauri::command]
pub async fn foundry_install_sccache() -> Result<String, String> {
    let exe = foundry_toolchain::ensure_sccache_available().await?;
    Ok(exe.to_string_lossy().to_string())
}

/// Latest upstream release notes for the provider's GitHub repo (FOUNDRY changelog).
#[tauri::command]
pub async fn foundry_remote_changelog(
    app: tauri::State<'_, crate::engine::AppContext>,
    provider_id: String,
) -> Result<crate::github_releases::RepoReleaseNotes, String> {
    let git_url = {
        let cfg = app.config.lock().map_err(|e| e.to_string())?;
        cfg.providers
            .iter()
            .find(|p| p.id == provider_id)
            .map(|p| p.git_url.clone())
            .unwrap_or_default()
    };
    let repo = git::extract_github_owner_repo(&git_url)
        .ok_or_else(|| "No GitHub repository for this engine — changelog unavailable.".to_string())?;
    crate::github_releases::fetch_repo_latest_release(&repo).await
}

/// Commit-level changelog for the provider's GitHub repo (FOUNDRY commit changelog).
/// When `base_commit` and `head_commit` differ, fetches every commit in `base..head`
/// in a single cached GitHub compare call; otherwise fetches `head_commit`.
#[tauri::command]
pub async fn foundry_commit_changelog(
    app: tauri::State<'_, crate::engine::AppContext>,
    provider_id: String,
    base_commit: Option<String>,
    head_commit: String,
) -> Result<crate::github_releases::RepoCommitChangelog, String> {
    let git_url = {
        let cfg = app.config.lock().map_err(|e| e.to_string())?;
        cfg.providers
            .iter()
            .find(|p| p.id == provider_id)
            .map(|p| p.git_url.clone())
            .unwrap_or_default()
    };
    let repo = git::extract_github_owner_repo(&git_url)
        .ok_or_else(|| "No GitHub repository for this engine — commit log unavailable.".to_string())?;
    crate::github_releases::fetch_repo_commit_changelog(
        &repo,
        base_commit.as_deref(),
        &head_commit,
    )
    .await
}

/// Fetch PR titles for HISTORY chip tooltips (confirm modal).
///
/// Calls the GitHub REST API via the Rust reqwest client (the browser `fetch` from the
/// Vite origin is CORS/UA-flaky in WebView2). Soft-fails per PR: a missing title is
/// simply omitted from the map, so one bad number never poisons the others.
#[tauri::command]
pub async fn foundry_pr_titles(
    owner_repo: String,
    pr_nums: Vec<String>,
) -> Result<std::collections::HashMap<String, String>, String> {
    let mut titles = std::collections::HashMap::new();
    for pr_num in pr_nums {
        if pr_num.trim().is_empty() {
            continue;
        }
        let state = git::fetch_pr_merge_state(&owner_repo, &pr_num).await;
        if let Some(title) = state.title {
            if !title.trim().is_empty() {
                titles.insert(pr_num, title);
            }
        }
    }
    Ok(titles)
}
