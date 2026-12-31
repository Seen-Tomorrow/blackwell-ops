use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use crate::types::{EngineConfig, StackEntry};
use crate::errors::BlackwellError;
use crate::log_hub::LogHub;

pub const DEFAULT_N_CTX: usize = 32768;
/// Returned from `load_slot` when `fail_loading_slot` already emitted the user-facing error.
pub const LOAD_FAILURE_ALREADY_REPORTED: &str = "LOAD_FAILURE_ALREADY_REPORTED";
/// Returned from `load_slot` when the slot was stopped/replaced while spawning.
pub const LAUNCH_CANCELLED: &str = "LAUNCH_CANCELLED";

/// Monotonic launch reservation. A slot cleared and re-reserved never reuses a token,
/// so a late log reader / readiness probe / reaper from the previous attempt cannot
/// act on the new engine.
static NEXT_LAUNCH_RESERVATION: AtomicU64 = AtomicU64::new(1);

/// When TENSOR split is active, silent engine exits are common — nudge users toward LAYER/NONE.
fn format_load_failure_reason(reason: &str, split_mode: &str) -> String {
    let trimmed = reason.trim();
    let core = if trimmed.is_empty() {
        "Engine stopped or crashed during model load (no stderr detail)".to_string()
    } else {
        trimmed.to_string()
    };
    if split_mode.trim().eq_ignore_ascii_case("tensor") {
        format!(
            "{core} — this model may not support TENSOR split; try LAYER or NONE in MULTI-GPU settings"
        )
    } else {
        core
    }
}

/// Estimate committed VRAM for a launched engine — learned → file size fallback.
fn fit_scanner_estimate_vram(config: &EngineConfig) -> f64 {
    let provider_id = if config.backend_type.is_empty() {
        crate::config::DEFAULT_PROVIDER_ID.to_string()
    } else {
        config.backend_type.clone()
    };
    if let Some(entry) =
        crate::vram_learn::lookup_learned_vram_for_config(&config.model_path, &provider_id, config)
    {
        return entry.paint_vram_mib();
    }

    if let Ok(meta) = std::fs::metadata(&config.model_path) {
        meta.len() as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

pub async fn validate_binary_path(binary_path: &std::path::Path) -> Result<(), String> {
    if !binary_path.exists() {
        return Err(format!(
            "Binary not found at: {}\nPlease update the path in Settings.",
            binary_path.display()
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub enum SlotStatus {
    Idle,
    Loading,
    Running,
}

/// Slots whose engine passed the app's readiness probe this launch (stack promoted to Running).
///
/// Cleared by `launch_engine` before each spawn and set by the on-ready callback. The stream-only
/// fusion brain uses it because `/events/sse` carries no readiness event: a brain that renders
/// from the stream alone would otherwise have to call `/slots`/`/health` just to know the model
/// finished loading.
static READY_SLOTS: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashSet<usize>>> =
    std::sync::LazyLock::new(|| parking_lot::Mutex::new(std::collections::HashSet::new()));

pub fn mark_slot_ready(slot_idx: usize) {
    READY_SLOTS.lock().insert(slot_idx);
}

pub fn clear_slot_ready(slot_idx: usize) {
    READY_SLOTS.lock().remove(&slot_idx);
}

pub fn slot_ready(slot_idx: usize) -> bool {
    READY_SLOTS.lock().contains(&slot_idx)
}

impl std::fmt::Display for SlotStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SlotStatus::Idle => write!(f, "IDLE"),
            SlotStatus::Loading => write!(f, "LOADING"),
            SlotStatus::Running => write!(f, "RUNNING"),
        }
    }
}

#[derive(Debug)]
pub struct EngineSlot {
    pub child_proc: Option<std::process::Child>,
    /// PID stored separately so the reaper can monitor without stealing the child handle.
    pub pid: Option<u32>,
    pub port: u16,
    pub status: SlotStatus,
    pub alias: String,
    pub model_path: String,
    pub gpu_mask: String,
    pub vram_mib: f64,
    pub gpu_breakdown_mib: Option<Vec<f64>>,
    pub n_ctx: usize,
    /// llama-server `--parallel` at launch.
    pub parallel: i64,
    pub provider_name: String,
    pub backend_type: String,
    /// Multi-GPU split mode at launch (`none` / `layer` / `row` / `tensor`) — for load-failure hints.
    pub split_mode: String,
    /// True when launched with `-cmoe` (experts in host RAM + optional VRAM cache).
    pub cpu_moe: bool,
    /// Runtime profile binary env (blackwell/vanilla/exp) used at launch.
    pub binary_profile: String,
    /// Engine exe this slot launched — lets a load failure name a missing dependent DLL.
    pub binary_path: Option<PathBuf>,
    pub supports_fusion: bool,
    /// True when launch injected mmproj (vision on + projector loaded).
    pub vision: bool,
    /// True when launch enabled `--cache-disk` (triggers graceful `/shutdown` flush on stop).
    pub cache_disk: bool,
    /// Set when stop/clear runs — background reaper exits without duplicate cleanup.
    pub reaper_cancel: Arc<AtomicBool>,
    /// Monotonic reservation token for this launch attempt; 0 = no active launch.
    pub reservation: u64,
    /// One-shot guard — stderr EOF vs reaper must not both emit load-failure UI.
    pub load_fail_claimed: Arc<AtomicBool>,
}

pub struct EngineStack {
    pub(crate) slots: Vec<Option<Arc<parking_lot::Mutex<EngineSlot>>>>,
    log_hub: Option<LogHub>,
}

impl EngineStack {
    pub fn new(slot_count: usize) -> Self {
        let mut slots = Vec::with_capacity(slot_count);

        for i in 0..slot_count {
            slots.push(Some(Arc::new(parking_lot::Mutex::new(EngineSlot {
                child_proc: None,
                pid: None,
                port: 0,
                status: SlotStatus::Idle,
                alias: format!("ENGINE-{}", i),
                model_path: String::new(),
                gpu_mask: String::new(),
                vram_mib: 0.0,
                gpu_breakdown_mib: None,
                n_ctx: DEFAULT_N_CTX,
                parallel: 1,
                provider_name: String::new(),
                backend_type: String::new(),
                split_mode: String::new(),
                cpu_moe: false,
                binary_profile: String::new(),
                binary_path: None,
                supports_fusion: true,
                vision: false,
                cache_disk: false,
                reaper_cancel: Arc::new(AtomicBool::new(false)),
                reservation: 0,
                load_fail_claimed: Arc::new(AtomicBool::new(false)),
            }))));
        }

        Self { slots, log_hub: None }
    }

    pub fn set_log_hub(&mut self, hub: LogHub) {
        self.log_hub = Some(hub);
    }

    pub fn find_idle_slot(&self) -> Option<usize> {
        for (i, slot_opt) in self.slots.iter().enumerate() {
            if let Some(slot_arc) = slot_opt {
                let slot = slot_arc.lock();
                if matches!(slot.status, SlotStatus::Idle) {
                    return Some(i);
                }
            } else {
                return Some(i);
            }
        }
        None
    }

    /// Ports reserved or actively served by non-idle stack slots.
    pub fn reserved_ports(&self) -> HashSet<u16> {
        self.slots
            .iter()
            .filter_map(|slot_opt| {
                slot_opt.as_ref().and_then(|arc| {
                    let slot = arc.lock();
                    if matches!(slot.status, SlotStatus::Idle) || slot.port == 0 {
                        None
                    } else {
                        Some(slot.port)
                    }
                })
            })
            .collect()
    }

    /// PIDs of engines this app instance is still loading or running.
    pub fn live_engine_pids(&self) -> HashSet<u32> {
        self.slots
            .iter()
            .filter_map(|slot_opt| {
                slot_opt.as_ref().and_then(|arc| {
                    let slot = arc.lock();
                    if matches!(slot.status, SlotStatus::Idle) {
                        None
                    } else {
                        slot.pid
                    }
                })
            })
            .collect()
    }

    /// True if any non-idle slot already uses this alias.
    pub fn alias_in_use(&self, alias: &str) -> bool {
        self.slots.iter().any(|slot_opt| {
            slot_opt.as_ref().is_some_and(|arc| {
                let slot = arc.lock();
                slot.alias == alias && !matches!(slot.status, SlotStatus::Idle)
            })
        })
    }

    /// True when any Loading/Running slot uses this provider backend id.
    pub fn provider_has_active_engine(&self, provider_id: &str) -> bool {
        self.slots.iter().any(|slot_opt| {
            slot_opt.as_ref().is_some_and(|arc| {
                let slot = arc.lock();
                !matches!(slot.status, SlotStatus::Idle)
                    && slot.backend_type.eq_ignore_ascii_case(provider_id)
            })
        })
    }

    /// True when a loading/running slot is bound to this catalog model path.
    pub fn model_path_in_active_use(&self, path: &str) -> bool {
        let key = crate::config::model_file_cache_key(path);
        if key.is_empty() {
            return false;
        }
        self.slots.iter().any(|slot_opt| {
            slot_opt.as_ref().is_some_and(|arc| {
                let slot = arc.lock();
                matches!(slot.status, SlotStatus::Loading | SlotStatus::Running)
                    && !slot.model_path.is_empty()
                    && crate::config::model_file_cache_key(&slot.model_path) == key
            })
        })
    }

    /// Reserve a slot before slow launch work — prevents double-booking during port cleanup/spawn.
    /// Returns the launch reservation token; pass it to `load_slot` and release with it on failure.
    pub fn reserve_slot(&self, idx: usize, alias: &str, port: u16) -> Result<u64, String> {
        let slot_arc = self.slots.get(idx).and_then(|s| s.as_ref()).ok_or("Slot not found")?;
        let mut slot = slot_arc.lock();
        if !matches!(slot.status, SlotStatus::Idle) {
            return Err(format!("Slot {} is not idle (current status: {})", idx, slot.status));
        }
        let reservation = NEXT_LAUNCH_RESERVATION.fetch_add(1, Ordering::Relaxed);
        slot.status = SlotStatus::Loading;
        slot.alias = alias.to_string();
        slot.port = port;
        slot.child_proc = None;
        slot.pid = None;
        slot.reservation = reservation;
        slot.load_fail_claimed.store(false, Ordering::Release);
        Ok(reservation)
    }

    /// Release a reserved slot after a failed launch attempt. The token prevents a
    /// failed older attempt from clearing a newer launch in the same slot.
    pub fn release_reserved_slot(&self, idx: usize, reservation: u64) {
        if let Some(slot_arc) = self.slots.get(idx).and_then(|s| s.as_ref()) {
            let slot = slot_arc.lock();
            if slot.reservation == reservation
                && matches!(slot.status, SlotStatus::Loading)
                && slot.child_proc.is_none()
                && slot.pid.is_none()
            {
                drop(slot);
                self.clear_slot(idx);
            }
        }
    }

    /// Static entry point — handles its own locking. Callers don't need to hold the stack lock.
    pub async fn load_slot(
        slot_idx: usize,
        reservation: u64,
        config: &EngineConfig,
        binary_path: &std::path::PathBuf,
        gpu_mask: String,
        cmd_args: Vec<String>,
        provider_display_name: String,
        backend_type: String,
        supports_fusion: bool,
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
        log_hub: LogHub,
        on_ready: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), String> {
        // Validate binary BEFORE acquiring any lock (avoids holding tokio MutexGuard across await)
        validate_binary_path(binary_path).await?;

        let slot_arc = {
            let stack = stack_ref.lock().await;
            let arc = stack
                .slots
                .get(slot_idx)
                .and_then(|s| s.as_ref())
                .ok_or("Slot not found")?
                .clone();
            {
                let slot = arc.lock();
                let reserved = slot.reservation == reservation
                    && matches!(slot.status, SlotStatus::Loading)
                    && slot.child_proc.is_none()
                    && slot.pid.is_none();
                if !reserved {
                    return Err(LAUNCH_CANCELLED.to_string());
                }
            }
            drop(stack); // Release tokio stack lock before async work below
            arc
        };
        let launch_fail_claimed = {
            let slot = slot_arc.lock();
            slot.load_fail_claimed.clone()
        };

        let profile_for_toolchain = if config.binary_profile.is_empty() {
            crate::config::DEFAULT_BINARY_PROFILE
        } else {
            config.binary_profile.as_str()
        };
        let nsys_wrap = crate::nsys_profile_cmd::maybe_in_app_wrap(
            binary_path,
            &cmd_args,
            profile_for_toolchain,
            &config.alias,
        )?;

        let mut cmd = if let Some(wrap) = &nsys_wrap {
            let mut c = std::process::Command::new(&wrap.nsys_exe);
            c.args(&wrap.args);
            c
        } else {
            let mut c = std::process::Command::new(binary_path);
            c.args(&cmd_args);
            c
        };

        // Set CWD to model directory so bare filenames (mmproj, etc.) resolve correctly
        if let Some(model_dir) = std::path::Path::new(&config.model_path).parent() {
            cmd.current_dir(model_dir);
        }

        use std::os::windows::process::CommandExt;
        // No console window — stop is PID taskkill only (see stop_child_fast).
        // Do not CREATE_NEW_PROCESS_GROUP; engines join our kill-on-close job instead.
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW)
            .env("CUDA_VISIBLE_DEVICES", &gpu_mask)
            // Off when piped: ANSI colors add no value for log_hub and can confuse parsers.
            // (Console CMD can re-enable visually; we never attach a console.)
            .env("LLAMA_LOG_COLORS", "off")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if !crate::runtime_settings::large_pages_enabled() {
            cmd.env("GGML_NO_LARGE_PAGES", "1");
        }
        for (k, v) in crate::runtime_settings::cuda_launch_env_pairs() {
            cmd.env(k, v);
        }
        let split_ccd = crate::cpu_topology::split_ccd_masks_for_launch(&cmd_args, config);
        if let Some(ref split) = split_ccd {
            cmd.env("LLAMA_SERVER_MAIN_CPU_MASK", &split.main_mask_hex)
                .env("LLAMA_SERVER_HTTP_CPU_MASK", &split.http_mask_hex);
        }
        if !config.model_path.trim().is_empty() {
            let prof_path = crate::moe_profile::profile_path_for_model(&config.model_path);
            cmd.env("LLAMA_MOE_CACHE_PROFILE", &prof_path);
            if !crate::runtime_settings::moe_cache_prewarm_enabled() {
                cmd.env("LLAMA_MOE_CACHE_PREWARM", "0");
            }
            cmd.env(
                "LLAMA_MOE_CACHE_PREFETCH",
                crate::runtime_settings::moe_cache_prefetch_env(),
            );
            match crate::reap_profile::resolve_launch_env_from_config(config) {
                crate::reap_profile::ReapLaunchEnv::Collect { path } => {
                    log::info!("[REAP] Recording saliency profile -> {}", path.display());
                    cmd.env("LLAMA_REAP_COLLECT", &path);
                }
                crate::reap_profile::ReapLaunchEnv::Prune { path, pct } => {
                    log::info!("[REAP] Virtual REAP -{pct}% active ({})", path.display());
                    cmd.env("LLAMA_REAP_PROFILE", &path);
                    cmd.env("LLAMA_REAP_PRUNE_PCT", pct.to_string());
                }
                crate::reap_profile::ReapLaunchEnv::None => {}
            }
            if let Some(a) = crate::ablate_profile::resolve_launch_env_from_config(config) {
                log::info!(
                    "[ABLATE] Virtual Ablation {:.2}x active (gated={}, mid={}, max_rank={}) ({})",
                    a.strength,
                    a.gated,
                    a.mid_layer,
                    a.max_rank,
                    a.path.display()
                );
                cmd.env("LLAMA_ABLATE_PROFILE", &a.path);
                cmd.env("LLAMA_ABLATE_STRENGTH", format!("{:.3}", a.strength));
                cmd.env("LLAMA_ABLATE_GATED", if a.gated { "1" } else { "0" });
                cmd.env("LLAMA_ABLATE_MID_LAYER", if a.mid_layer { "1" } else { "0" });
                cmd.env("LLAMA_ABLATE_MAX_RANK", a.max_rank.to_string());
            }
        }
        crate::engine_utils::apply_cuda_toolchain_for_profile(&mut cmd, profile_for_toolchain)?;
        // MSVC runtime (vcruntime140 / vcruntime140_1 / msvcp140 / vcomp140) — imported by
        // every engine binary. App-local copies beside the exe win the OS search order; the
        // portable toolchain carries the complete set under msvc-runtime/x64 as a fallback.
        crate::foundry_toolchain::apply_msvc_crt_to_command(
            &mut cmd,
            profile_for_toolchain,
            std::path::Path::new(&binary_path).parent(),
        );
        crate::foundry_toolchain::apply_ffmpeg_to_command(&mut cmd);
        if let Some(wrap) = &nsys_wrap {
            wrap.apply_env(&mut cmd);
        }

        let spawn_label = nsys_wrap
            .as_ref()
            .map(|w| w.nsys_exe.display().to_string())
            .unwrap_or_else(|| binary_path.display().to_string());
        // Sample the pre-launch usage so the calibration measures OUR delta, not whatever
        // else holds memory on these cards.
        crate::gpu_calibration::note_baseline(slot_idx);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                crate::gpu_calibration::forget_baseline(slot_idx);
                return Err(format!("Failed to spawn {spawn_label}: {e}"));
            }
        };

        let spawned_pid = child.id();
        let wrapping = nsys_wrap.is_some();
        let mut pid = spawned_pid;
        if !wrapping {
            // OS safety net: job close on app death kills this engine even if we skip explicit teardown.
            crate::engine_job::assign_engine_to_job(pid, &config.alias, slot_idx, config.port);
            if let Some(ref split) = split_ccd {
                // Split-CCD uses per-thread affinity (main/sampler on V-Cache, HTTP I/O on compute CCD);
                // a whole-process mask on V-Cache would block HTTP threads from pinning to CCD1.
                let msg = format!(
                    "[cpu-affinity] split-CCD pid={pid} main=0x{} (V-Cache) http=0x{} (compute) — per-thread masks active",
                    split.main_mask_hex, split.http_mask_hex
                );
                log::info!("{msg}");
                crate::session_log::append_session_line(&msg);
                crate::output_console::emit_blackwell_output_console_debug_line(&msg);
            } else {
                // OS process affinity via owned child handle (verified with GetProcessAffinityMask).
                crate::cpu_topology::apply_process_affinity_for_child(&child, &cmd_args);
            }
        } else {
            crate::engine_job::assign_engine_to_job(
                spawned_pid,
                &config.alias,
                slot_idx,
                config.port,
            );
        }

        // Claim the PID immediately: stop/stop-all can then kill a launch that is still
        // in its post-spawn settling window, before the Child handle is stored below.
        let claimed_pid = {
            let mut slot = slot_arc.lock();
            if slot.reservation == reservation {
                slot.pid = Some(pid);
                true
            } else {
                false
            }
        };
        if !claimed_pid {
            let _ = crate::engine_utils::stop_child_fast(child, Some(pid)).await;
            return Err(LAUNCH_CANCELLED.to_string());
        }
        // Provisional lock closes the multi-instance window before the final PID/lock
        // write after readiness setup; the owner PID is what other instances check.
        if let Err(e) = crate::engine_port_lock::write_lock(config.port, pid, binary_path) {
            log::warn!(
                "[port_lock] Provisional lock write failed for port {} (PID {}): {}",
                config.port,
                pid,
                e
            );
        }

        let launch_cmd = crate::engine_utils::format_cmd_line(binary_path, &cmd_args);
        crate::session_log::record_launch(
            slot_idx,
            &config.alias,
            pid,
            config.port,
            &launch_cmd,
        );
        if let Some(wrap) = &nsys_wrap {
            crate::output_console::emit_blackwell_output_console_engines_line(
                format!(
                    "[{}] Nsight wrap pid={} → {}.nsys-rep (stop the engine to finalize)",
                    config.alias,
                    spawned_pid,
                    wrap.output_stem.display()
                ),
                crate::output_console::BlackwellOutputConsoleLineStyle::Command,
            );
            if wrap.cupti_dir.is_none() {
                crate::output_console::emit_blackwell_output_console_debug_line(
                    "[nsys] CUPTI lib64 not found — trace may contain no CUDA activity".to_string(),
                );
            }
        }

        let stderr = child.stderr.take().ok_or_else(|| {
            format!("Failed to capture stderr for {}", binary_path.display())
        })?;
        let stdout = child.stdout.take();
        let learn_snapshot = crate::vram_learn::snapshot_from_config(
            &config.model_path,
            &backend_type,
            config,
        );
        crate::forecast_log::record_prelaunch(
            config,
            &learn_snapshot.learn_key,
            slot_idx,
            pid,
            config.port,
        );
        let model_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fire_ready = {
            let ready_flag = model_ready.clone();
            let cb = on_ready.clone();
            std::sync::Arc::new(move || {
                cb();
                ready_flag.store(true, std::sync::atomic::Ordering::Release);
            })
        };
        log_hub.spawn_slot_reader(
            slot_idx,
            reservation,
            config.alias.clone(),
            pid,
            config.port,
            stderr,
            stdout,
            learn_snapshot,
            model_ready,
            fire_ready.clone(),
        );

        Self::spawn_health_readiness_probe(
            config.port,
            reservation,
            config.alias.clone(),
            log_hub.clone(),
            fire_ready,
            slot_arc.clone(),
        );

        // Real model-load fraction from GET /models/sse (router, or single-model foundry patch).
        // 404 is quiet — FusionBooter keeps stderr phase fallback.
        {
            let cancel = slot_arc.lock().reaper_cancel.clone();
            crate::engine_load_progress::spawn_models_sse_progress(
                config.port,
                config.alias.clone(),
                slot_idx,
                log_hub.clone(),
                slot_arc.clone(),
                cancel,
            );
        }

        // Quick alive check — give process 500ms to initialize (async — do not block tokio worker).
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        if let Ok(Some(code)) = child.try_wait() {
            let exit_code = code.code().unwrap_or(-1);
            let (cancelled, already_reported) = {
                let failed = launch_fail_claimed.load(Ordering::Acquire);
                let stack = stack_ref.lock().await;
                let state = match stack.get_slot(slot_idx) {
                    None => (false, failed),
                    Some(slot) => (
                        slot.reservation != reservation && !failed,
                        failed
                            || slot.load_fail_claimed.load(Ordering::Acquire)
                            || matches!(slot.status, SlotStatus::Idle),
                    ),
                };
                state
            };
            if cancelled {
                let _ = crate::engine_utils::stop_child_fast(child, Some(pid)).await;
                return Err(LAUNCH_CANCELLED.to_string());
            }
            if !already_reported {
                {
                    let stack = stack_ref.lock().await;
                    stack.clear_slot(slot_idx);
                }
                EngineStack::emit_stack_changed_unlocked(stack_ref).await;
            }
            if already_reported {
                return Err(LOAD_FAILURE_ALREADY_REPORTED.to_string());
            }
            // 0xC0000135 has no engine output at all, so name the DLL: otherwise this reads as a
            // generic crash and sends the report to the wrong layer.
            let hint = if exit_code == crate::engine_utils::EXIT_DLL_NOT_FOUND {
                format!(
                    " — {}",
                    crate::engine_deps::describe_missing_dlls(binary_path, profile_for_toolchain)
                )
            } else {
                String::new()
            };
            return Err(format!(
                "Engine crashed immediately with exit code {}{hint}",
                crate::engine_utils::describe_process_exit_code(exit_code)
            ));
        }

        if wrapping {
            let exe_name = binary_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("llama-server.exe");
            let mut found = None;
            for _ in 0..20 {
                found = crate::nsys_profile_cmd::find_descendant_named(spawned_pid, exe_name);
                if found.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            if let Some(engine_pid) = found {
                let claimed = {
                    let mut slot = slot_arc.lock();
                    if slot.reservation == reservation && slot.pid == Some(spawned_pid) {
                        slot.pid = Some(engine_pid);
                        true
                    } else {
                        false
                    }
                };
                if !claimed {
                    let _ = crate::engine_utils::kill_process_by_pid(engine_pid).await;
                    let _ = crate::engine_utils::stop_child_fast(child, Some(spawned_pid)).await;
                    return Err(LAUNCH_CANCELLED.to_string());
                }
                pid = engine_pid;
                if split_ccd.is_none() {
                    crate::cpu_topology::apply_process_affinity_from_args(pid, &cmd_args);
                }
                crate::engine_job::assign_engine_to_job(pid, &config.alias, slot_idx, config.port);
            } else {
                crate::output_console::emit_blackwell_output_console_debug_line(format!(
                    "[nsys] engine PID not found under nsys pid={spawned_pid}; stop will target nsys"
                ));
            }
        }

        // Commit the Child handle only while this exact reservation still owns the slot.
        // A stop/clear/new launch in the settling window must not be resurrected.
        let mut pending_child = Some(child);
        {
            let mut slot = slot_arc.lock();
            let ours = slot.reservation == reservation
                && slot.pid == Some(pid)
                && slot.child_proc.is_none()
                && !matches!(slot.status, SlotStatus::Idle);
            if ours {
                slot.child_proc = pending_child.take();
                slot.pid = Some(pid);
                slot.port = config.port;
                slot.alias = config.alias.clone();
                slot.model_path = config.model_path.clone();
                slot.gpu_mask = gpu_mask;
                slot.vram_mib = fit_scanner_estimate_vram(config);
                slot.n_ctx = config.get_param_str("ctx")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(32768);
                slot.parallel = config.get_parallel().max(1);
                slot.provider_name = provider_display_name;
                slot.backend_type = backend_type;
                slot.split_mode = config.get_param_str("split").unwrap_or_default();
                slot.cpu_moe = config
                    .get_param_str("cpu_moe")
                    .map(|v| v.eq_ignore_ascii_case("on"))
                    .unwrap_or(false);
                slot.binary_profile = if config.binary_profile.is_empty() {
                    crate::config::DEFAULT_BINARY_PROFILE.to_string()
                } else {
                    config.binary_profile.clone()
                };
                slot.binary_path = Some(binary_path.to_path_buf());
                slot.supports_fusion = supports_fusion;
                // Vision only when mmproj was actually on the launch line (not just vision=on).
                slot.vision = cmd_args.windows(2).any(|w| w[0].eq_ignore_ascii_case("--mmproj"))
                    || cmd_args
                        .iter()
                        .any(|a| a.to_ascii_lowercase().starts_with("--mmproj="));
                slot.cache_disk = cmd_args.iter().any(|a| {
                    a.eq_ignore_ascii_case("--cache-disk")
                        || a.eq_ignore_ascii_case("-cdisk")
                        || a.to_ascii_lowercase().starts_with("--cache-disk=")
                });
                // Health/stderr readiness can fire while we still hold child/pid setup below.
                // Never downgrade Running → Loading or on_ready is one-shot and the stack sticks LOADING
                // while fusion /slots already reports READY (bench + phase bar gated on stack status).
                if !matches!(slot.status, SlotStatus::Running) {
                    slot.status = SlotStatus::Loading;
                }
            }
        }

        if let Some(child) = pending_child {
            let _ = crate::engine_utils::stop_child_fast(child, Some(pid)).await;
            return Err(LAUNCH_CANCELLED.to_string());
        }

        // Final lock reflects the engine PID (an nsys wrapper pid may have been replaced).
        if let Err(e) = crate::engine_port_lock::write_lock(config.port, pid, binary_path) {
            let msg = format!(
                "[port_lock] Failed to write lock for port {} (PID {}): {}",
                config.port, pid, e
            );
            log::warn!("{msg}");
            crate::output_console::emit_blackwell_output_console_engines_line(
                &msg,
                crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
            );
        } else {
            crate::output_console::emit_blackwell_output_console_debug_line(format!(
                "[port_lock] Wrote lock port={} pid={} alias={} owner_app_pid={}",
                config.port,
                pid,
                config.alias,
                std::process::id()
            ));
        }

        let still_ours = {
            let slot = slot_arc.lock();
            slot.reservation == reservation
        };
        if !still_ours {
            crate::engine_port_lock::delete_lock(config.port);
            return Err(LAUNCH_CANCELLED.to_string());
        }

        let reaper_cancel = {
            let slot = slot_arc.lock();
            slot.reaper_cancel.clone()
        };
        Self::spawn_reaper(
            slot_idx,
            reservation,
            slot_arc.clone(),
            stack_ref.clone(),
            log_hub.clone(),
            reaper_cancel,
        );

        Ok(())
    }

    /// GGML can return /health ok while weights load; 5xx/unavailable from /slots means keep waiting.
    fn slots_still_loading(err: &str) -> bool {
        let lower = err.to_lowercase();
        lower.contains("status 5")
            || lower.contains("unavailable")
            || lower.contains("loading model")
    }

    /// `/slots` idle — same criterion fusion uses (model loaded, not processing).
    /// IK: fall back to `/health` ok (only true after weights load). GGML: never trust `/health`
    /// while `/slots` returns empty or a still-loading HTTP error.
    async fn probe_readiness_source(
        client: &reqwest::Client,
        port: u16,
    ) -> Option<&'static str> {
        #[derive(serde::Deserialize)]
        struct ReadinessSlot {
            #[serde(default)]
            is_processing: bool,
        }
        let url = format!("http://127.0.0.1:{port}/slots");
        let slots_res = match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => resp
                .json::<Vec<ReadinessSlot>>()
                .await
                .map_err(|e| format!("Failed to parse /slots: {e}")),
            Ok(resp) => Err(format!("HTTP {}", resp.status())),
            Err(e) => Err(e.to_string()),
        };
        match slots_res {
            Ok(slots) => {
                if !slots.is_empty() && slots.iter().all(|s| !s.is_processing) {
                    Some("GET /slots idle")
                } else {
                    None
                }
            }
            Err(e) => {
                if Self::slots_still_loading(&e) {
                    return None;
                }
                // IK: /health ok only after weights load. GGML: blocked above while /slots 5xx.
                if Self::probe_health_ok(client, port).await {
                    Some("GET /health ok")
                } else {
                    None
                }
            }
        }
    }

    /// `/health` status=ok — IK returns ok only when weights are loaded; GGML returns ok while HTTP is up.
    async fn probe_health_ok(client: &reqwest::Client, port: u16) -> bool {
        let url = format!("http://127.0.0.1:{}/health", port);
        let Ok(resp) = client.get(&url).send().await else {
            return false;
        };
        if !resp.status().is_success() {
            return false;
        }
        let Ok(body) = resp.json::<serde_json::Value>().await else {
            return false;
        };
        body["status"].as_str() == Some("ok")
    }

    /// Poll until stack readiness — prefer `/slots` (GGML-safe); fall back to `/health` when /slots is absent.
    fn spawn_health_readiness_probe(
        port: u16,
        reservation: u64,
        alias: String,
        log_hub: LogHub,
        on_ready: Arc<dyn Fn() + Send + Sync>,
        slot_arc: Arc<parking_lot::Mutex<EngineSlot>>,
    ) {
        tokio::spawn(async move {
            let client = match reqwest::Client::builder()
                .timeout(std::time::Duration::from_millis(1500))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("[readiness] HTTP client init failed for port {}: {}", port, e);
                    reqwest::Client::new()
                }
            };

            // 1200 × 500ms = 10 min — mmap + --fit on large models can exceed 5 min; we never kill on timeout.
            for _ in 0..1200 {
                {
                    let slot = slot_arc.lock();
                    if slot.reservation != reservation
                        || !matches!(slot.status, SlotStatus::Loading)
                    {
                        return;
                    }
                }

                let source = Self::probe_readiness_source(&client, port).await;

                if let Some(source) = source {
                    let still_loading = {
                        let slot = slot_arc.lock();
                        slot.reservation == reservation
                            && matches!(slot.status, SlotStatus::Loading)
                    };
                    if !still_loading {
                        return;
                    }
                    log_hub.emit_console_line(
                        crate::output_console::BlackwellOutputConsoleCategory::Debug,
                        &format!("[{alias}] readiness={source} | port={port}"),
                        crate::output_console::BlackwellOutputConsoleLineStyle::Normal,
                    );
                    log_hub.emit_console_line(
                        crate::output_console::BlackwellOutputConsoleCategory::Engines,
                        &format!("[{alias}] Engine ready"),
                        crate::output_console::BlackwellOutputConsoleLineStyle::Normal,
                    );
                    on_ready();
                    return;
                }

                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }

            log::info!(
                "[readiness] HTTP health probe stopped polling port {} — load may still be in progress (engine not stopped)",
                port
            );
            log_hub.emit_console_line(
                crate::output_console::BlackwellOutputConsoleCategory::Engines,
                &format!(
                    "[{alias}] Load still in progress after health poll window — engine was not stopped (slow mmap/--fit is normal)"
                ),
                crate::output_console::BlackwellOutputConsoleLineStyle::Normal,
            );
        });
    }

    /// Background reaper: monitors a PID and cleans up the slot if the process dies unexpectedly.
    fn spawn_reaper(
        slot_idx: usize,
        reservation: u64,
        slot_arc: Arc<parking_lot::Mutex<EngineSlot>>,
        stack_ref: Arc<tokio::sync::Mutex<EngineStack>>,
        log_hub: LogHub,
        reaper_cancel: Arc<AtomicBool>,
    ) {
        let pid = {
            let slot = slot_arc.lock();
            slot.pid
        };

        let pid = match pid {
            Some(p) => p,
            None => {
                // Reaper no PID now routed to Blackwell Output Console
                return;
            }
        };

        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;

                if reaper_cancel.load(Ordering::Acquire) {
                    break;
                }

                let alive = crate::engine_utils::is_process_alive(pid);

                if !alive {
                    Self::handle_engine_died(slot_idx, reservation, &stack_ref, log_hub.clone()).await;
                    break;
                }
            }
        });
    }

    /// Background process teardown after slot is cleared — PID-only kill, never port scan.
    async fn finish_process_stop(
        pid: Option<u32>,
        proc: std::process::Child,
        hub: Option<LogHub>,
        slot_idx: usize,
        alias: String,
        emit_console: bool,
        graceful_shutdown_port: Option<u16>,
    ) {
        let pid_label = pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into());
        let reaped =
            crate::engine_utils::stop_child_graceful_or_fast(proc, pid, graceful_shutdown_port)
                .await;

        // Child handle reaped = OS reported exit to us. Double-check PID only if reap failed.
        let still_alive = if reaped {
            false
        } else {
            // Brief settle — taskkill can leave STILL_ACTIVE for a few ms.
            let mut alive = pid.map(crate::engine_utils::is_process_alive).unwrap_or(false);
            if alive {
                for _ in 0..10 {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    alive = pid.map(crate::engine_utils::is_process_alive).unwrap_or(false);
                    if !alive {
                        break;
                    }
                }
            }
            alive
        };

        let (msg, style) = if still_alive {
            (
                format!(
                    "taskkill pid={pid_label} — still alive after wait (job close is safety net)"
                ),
                crate::output_console::BlackwellOutputConsoleLineStyle::Error,
            )
        } else if reaped {
            (
                format!("taskkill OK pid={pid_label} — process exited"),
                crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
            )
        } else {
            (
                format!("taskkill OK pid={pid_label} — process gone (PID check)"),
                crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
            )
        };

        log::info!("[STOP] slot={slot_idx} alias={alias} {msg}");
        if emit_console || still_alive {
            let line = format!("[STOP] slot={slot_idx} alias={alias} {msg}");
            if let Some(hub) = hub {
                hub.emit_console_line(
                    crate::output_console::BlackwellOutputConsoleCategory::Engines,
                    &line,
                    style,
                );
                hub.emit_console_line(
                    crate::output_console::BlackwellOutputConsoleCategory::Debug,
                    &line,
                    crate::output_console::BlackwellOutputConsoleLineStyle::Normal,
                );
            } else {
                crate::output_console::emit_blackwell_output_console_engines_line(&line, style);
            }
        }
    }

    /// PID-only teardown for a launch that has not committed its Child handle yet.
    async fn finish_pid_stop(
        pid: u32,
        hub: Option<LogHub>,
        slot_idx: usize,
        alias: String,
        emit_console: bool,
    ) {
        let result = crate::engine_utils::kill_process_by_pid(pid).await;
        let (msg, style) = match result {
            Ok(()) => (
                format!("[STOP] slot={slot_idx} alias={alias} taskkill OK pid={pid} (pre-commit launch)"),
                crate::output_console::BlackwellOutputConsoleLineStyle::Warning,
            ),
            Err(e) => (
                format!("[STOP] slot={slot_idx} alias={alias} taskkill pid={pid} failed: {e}"),
                crate::output_console::BlackwellOutputConsoleLineStyle::Error,
            ),
        };
        log::info!("{msg}");
        if emit_console {
            if let Some(hub) = hub {
                hub.emit_console_line(
                    crate::output_console::BlackwellOutputConsoleCategory::Engines,
                    &msg,
                    style,
                );
            } else {
                crate::output_console::emit_blackwell_output_console_engines_line(&msg, style);
            }
        }
    }

    /// Reaper entry: engine PID gone while slot still Loading or Running.
    async fn handle_engine_died(
        slot_idx: usize,
        reservation: u64,
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
        log_hub: LogHub,
    ) {
        let during_load = {
            let stack = stack_ref.lock().await;
            let Some(slot) = stack.get_slot(slot_idx) else {
                return;
            };
            if slot.reservation != reservation {
                return;
            }
            if matches!(slot.status, SlotStatus::Idle) {
                return;
            }
            matches!(slot.status, SlotStatus::Loading)
        };

        if during_load {
            Self::fail_loading_slot(
                slot_idx,
                reservation,
                stack_ref,
                log_hub,
                "Engine process exited during model load",
            )
            .await;
        } else {
            Self::clear_crashed_running_slot(slot_idx, reservation, stack_ref, log_hub).await;
        }
    }

    /// Running engine exited unexpectedly — capture exit code + stderr tail, clear slot, notify UI.
    async fn clear_crashed_running_slot(
        slot_idx: usize,
        reservation: u64,
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
        log_hub: LogHub,
    ) {
        let snapshot = {
            let stack = stack_ref.lock().await;
            let Some(slot) = stack.get_slot(slot_idx) else {
                return;
            };
            if slot.reservation != reservation {
                return;
            }
            if !matches!(slot.status, SlotStatus::Running) {
                return;
            }
            (slot.alias.clone(), slot.pid)
        };

        let (alias, pid) = snapshot;

        crate::fusion::stop_brain(slot_idx).await;

        // Brief pause so pipe reader flushes any final [CRASH] / CUDA stderr lines before we sample tail.
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;

        let still_current = {
            let stack = stack_ref.lock().await;
            stack
                .get_slot(slot_idx)
                .is_some_and(|slot| slot.reservation == reservation)
        };
        if !still_current {
            return;
        }

        let mut proc_to_stop = {
            let stack = stack_ref.lock().await;
            stack
                .slots
                .get(slot_idx)
                .and_then(|s| s.as_ref())
                .and_then(|slot_arc| {
                    let mut slot = slot_arc.lock();
                    slot.child_proc.take()
                })
        };

        let mut exit_code: Option<i32> = None;
        if let Some(proc) = proc_to_stop.as_mut() {
            for _ in 0..16 {
                if let Ok(Some(status)) = proc.try_wait() {
                    exit_code = status.code();
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }

        let exit_desc = format_engine_exit_code(exit_code);
        let stderr_tail = log_hub.stderr_tail_line(slot_idx);
        log_hub.clear_stderr_tail(slot_idx);
        let pid_str = pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into());
        let tail_suffix = stderr_tail
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| format!(" | last stderr: {}", s.trim()))
            .unwrap_or_default();

        let crash_line = format!(
            "[{alias}] Engine crashed / exited unexpectedly (pid={pid_str}, exit={exit_desc}){tail_suffix}"
        );
        log::error!("[ENGINE_CRASH] slot={slot_idx} {crash_line}");
        crate::session_log::append_session_line(&format!(
            "[engine_crash] slot={slot_idx} alias={alias} pid={pid_str} exit={exit_desc}{tail_suffix}"
        ));

        log_hub
            .emit_system_event(
                slot_idx,
                &alias,
                &format!("ENGINE_EXIT: {crash_line}"),
            )
            .await;
        log_hub.emit_console_line(
            crate::output_console::BlackwellOutputConsoleCategory::Engines,
            &crash_line,
            crate::output_console::BlackwellOutputConsoleLineStyle::Error,
        );
        log_hub.emit_console_line(
            crate::output_console::BlackwellOutputConsoleCategory::Error,
            &crash_line,
            crate::output_console::BlackwellOutputConsoleLineStyle::Error,
        );

        {
            let stack = stack_ref.lock().await;
            stack.clear_slot(slot_idx);
        }
        EngineStack::emit_stack_changed_unlocked(stack_ref).await;
        log_hub.emit("slot-cleared", &serde_json::json!({ "slot": slot_idx }));

        if let Some(proc) = proc_to_stop {
            tokio::spawn(Self::finish_process_stop(
                pid,
                proc,
                Some(log_hub),
                slot_idx,
                alias,
                false,
                None,
            ));
        }
    }

    /// Model load failed or engine exited before ready — tear down slot and notify frontend.
    pub async fn fail_loading_slot(
        slot_idx: usize,
        reservation: u64,
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
        log_hub: LogHub,
        reason: &str,
    ) {
        let snapshot = {
            let stack = stack_ref.lock().await;
            let Some(slot) = stack.get_slot(slot_idx) else {
                return;
            };
            if slot.reservation != reservation {
                return;
            }
            if matches!(slot.status, SlotStatus::Idle) {
                return;
            }
            if slot.load_fail_claimed.swap(true, Ordering::AcqRel) {
                return;
            }
            slot.reaper_cancel.store(true, Ordering::Release);
            (
                slot.alias.clone(),
                slot.pid,
                slot.split_mode.clone(),
                slot.port,
                slot.model_path.clone(),
                slot.binary_path.clone(),
                slot.binary_profile.clone(),
            )
        };

        let (alias, pid, split_mode, port, model_path, binary_path, binary_profile) = snapshot;

        crate::fusion::stop_brain(slot_idx).await;

        // Pipe reader may still be flushing the last stderr line after process exit.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let stderr_tail = log_hub.stderr_tail_line(slot_idx);
        let user_reason = format_load_failure_reason(reason, &split_mode);
        let mut user_reason =
            LogHub::format_reason_with_stderr_tail(&user_reason, stderr_tail.as_deref());
        // A loader death (0xC0000135) writes no stderr at all: name the DLL here, where every
        // load-failure path passes through, including the reaper's fixed-string variant.
        if let Some(path) = binary_path.as_deref() {
            let missing = crate::engine_deps::missing_dependencies_for_profile(path, &binary_profile);
            if !missing.is_empty() {
                user_reason = format!(
                    "{user_reason} - missing dependent DLL(s) for {}: {}",
                    path.display(),
                    missing.join(", ")
                );
            }
        }
        let fault = crate::engine_faults::classify_fault(&user_reason, stderr_tail.as_deref());
        let display_reason = fault.format_user_message();
        log_hub.clear_stderr_tail(slot_idx);
        let launch_err = format!("LAUNCH_ERROR: {}", display_reason);
        log_hub.emit_system_event(slot_idx, &alias, &launch_err).await;
        log_hub.emit_console_line(
            crate::output_console::BlackwellOutputConsoleCategory::Error,
            &format!("[{}] Model load failed: {}", alias, display_reason),
            crate::output_console::BlackwellOutputConsoleLineStyle::Error,
        );
        log_hub.emit_engine_fault(slot_idx, &alias, fault.code.as_str(), &display_reason);
        log_hub.emit(
            "engine-load-failed",
            &serde_json::json!({
                "slot": slot_idx,
                "alias": alias,
                "modelPath": model_path,
                "reason": display_reason,
                "faultCode": fault.code.as_str(),
                "headline": fault.headline,
                "detail": fault.detail,
                "hint": fault.hint,
                "kind": BlackwellError::EngineSpawnFailed { message: String::new() }.kind(),
            }),
        );

        // Re-check after the diagnostic pause: stop/clear may have retired this attempt.
        let still_current = {
            let stack = stack_ref.lock().await;
            stack
                .get_slot(slot_idx)
                .is_some_and(|slot| slot.reservation == reservation)
        };
        if !still_current {
            return;
        }

        let proc_to_stop = {
            let stack = stack_ref.lock().await;
            stack
                .slots
                .get(slot_idx)
                .and_then(|s| s.as_ref())
                .and_then(|slot_arc| {
                    let mut slot = slot_arc.lock();
                    slot.child_proc.take()
                })
        };

        {
            let stack = stack_ref.lock().await;
            stack.clear_slot(slot_idx);
        }
        EngineStack::emit_stack_changed_unlocked(stack_ref).await;
        log_hub.emit("slot-cleared", &serde_json::json!({ "slot": slot_idx }));

        if let Some(proc) = proc_to_stop {
            tokio::spawn(Self::finish_process_stop(
                pid,
                proc,
                Some(log_hub),
                slot_idx,
                alias,
                false,
                None,
            ));
        } else if let Some(p) = pid {
            // No child handle survived, so this taskkill-by-PID is the last thing
            // standing between the engine and a leaked process. `clear_slot` above has
            // already dropped the port lock, so the startup reaper has no record of this
            // PID and will never find the orphan. Discarding this error (`let _ =`) meant
            // the only symptom was "port busy" on the next launch, with nothing on screen
            // saying which process to clear or that it was ours.
            if let Err(e) = crate::engine_utils::kill_process_by_pid(p).await {
                log::error!(
                    "[engine] Could not kill orphaned engine pid {p} on port {port}: {e}"
                );
                log_hub.emit_console_line(
                    crate::output_console::BlackwellOutputConsoleCategory::Error,
                    &format!(
                        "[{alias}] Engine process {p} could not be stopped ({e}) — \
                         port {port} may stay busy until that process exits."
                    ),
                    crate::output_console::BlackwellOutputConsoleLineStyle::Error,
                );
            }
        }
    }

    /// Reset a slot to factory defaults.
    fn clear_slot(&self, idx: usize) {
        if let Some(slot_arc) = self.slots.get(idx).and_then(|s| s.as_ref()) {
            let mut slot = slot_arc.lock();
            let cleared_alias = slot.alias.clone();
            let port = slot.port;
            slot.reaper_cancel.store(true, Ordering::Release);
            slot.status = SlotStatus::Idle;
            slot.child_proc = None;
            slot.pid = None;
            slot.reservation = 0;
            slot.alias = format!("ENGINE-{}", idx);
            slot.port = 0;
            slot.model_path.clear();
            slot.gpu_mask.clear();
            slot.vram_mib = 0.0;
            slot.gpu_breakdown_mib = None;
            slot.n_ctx = DEFAULT_N_CTX;
            slot.parallel = 1;
            slot.provider_name.clear();
            slot.backend_type.clear();
            slot.split_mode.clear();
            slot.binary_profile.clear();
            slot.binary_path = None;
            slot.supports_fusion = false;
            slot.cache_disk = false;
            slot.reaper_cancel = Arc::new(AtomicBool::new(false));
            slot.load_fail_claimed = Arc::new(AtomicBool::new(false));
            drop(slot);
            crate::session_log::note_slot_cleared(idx, &cleared_alias);
            crate::engine_port_lock::delete_lock(port);
        }
    }

    /// Emit a stack-changed event to frontend with current status snapshot.
    /// Update measured VRAM after engine prints memory breakdown at load.
    pub fn update_slot_vram(
        &self,
        slot_idx: usize,
        vram_mib: f64,
        gpu_breakdown_mib: Option<Vec<f64>>,
    ) {
        if let Some(Some(slot_arc)) = self.slots.get(slot_idx) {
            let mut slot = slot_arc.lock();
            if matches!(slot.status, SlotStatus::Idle) {
                return;
            }
            if vram_mib > 0.0 {
                slot.vram_mib = vram_mib;
            }
            if let Some(bd) = gpu_breakdown_mib {
                slot.gpu_breakdown_mib = Some(bd);
            }
        }
    }

    /// Emit `stack-changed` **without** holding the tokio stack lock across WebView IPC.
    ///
    /// Holding the lock lets a stalled frontend (slow render, hidden tab, full mpsc
    /// queue) park every engine operation behind it — launch, stop, health polls,
    /// stderr readers. Once those stop draining, the OS pipe fills and `llama-server`
    /// blocks in `write()`. Snapshot under the lock; emit after releasing it.
    /// `stack-changed` carries whole state, so a mutation landing between the two is
    /// harmless.
    pub async fn emit_stack_changed_unlocked(stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>) {
        let emitted = {
            let stack = stack_ref.lock().await;
            stack.log_hub.as_ref().map(|hub| (hub.clone(), stack.get_status()))
        };
        if let Some((hub, status)) = emitted {
            publish_live_seats_manifest(&status);
            hub.emit("stack-changed", &status);
        }
    }

    /// Stops a single slot. Static self-locking — caller must NOT hold the tokio stack lock.
    pub async fn stop_slot(
        slot_idx: usize,
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
    ) -> Result<(), String> {
        crate::fusion::stop_brain(slot_idx).await;

        // Extract process handle under per-slot lock only
        let (alias, pid, proc_to_stop, hub_opt, graceful_port) = {
            let stack = stack_ref.lock().await;
            let mut slot = stack
                .slots
                .get(slot_idx)
                .and_then(|s| s.as_ref())
                .ok_or("Slot not found")?
                .lock();
            let alias = slot.alias.clone();
            let pid = slot.pid;
            let graceful_port =
                (slot.cache_disk && matches!(slot.status, SlotStatus::Running) && slot.port > 0)
                    .then_some(slot.port);
            let proc_to_stop = slot.child_proc.take();
            let hub_opt = stack.log_hub.clone();
            (alias, pid, proc_to_stop, hub_opt, graceful_port)
        };

        // Immediate UI feedback — don't block on process teardown or port scan
        {
            let stack = stack_ref.lock().await;
            stack.clear_slot(slot_idx);
        }
        EngineStack::emit_stack_changed_unlocked(stack_ref).await;
        if let Some(hub) = hub_opt.as_ref() {
            hub.emit("slot-cleared", &serde_json::json!({ "slot": slot_idx }));
        }

        if let Some(proc) = proc_to_stop {
            Self::finish_process_stop(
                pid,
                proc,
                hub_opt,
                slot_idx,
                alias,
                true,
                graceful_port,
            )
            .await;
        } else if let Some(p) = pid {
            // Launch is still in its settling window (PID claimed, Child not committed).
            Self::finish_pid_stop(p, hub_opt, slot_idx, alias, true).await;
        }

        Ok(())
    }

    /// Generic shutdown helper — collects targets under lock, runs parallel shutdown, clears slots.
    async fn shutdown_slots_generic(
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
        filter: impl Fn(&mut EngineSlot) -> bool,
        emit_events: bool,
        await_process_kill: bool,
    ) -> Vec<usize> {
        // Phase 1: Collect targets under brief lock
        let mut targets = Vec::new();
        let log_hub_ref = {
            let stack = stack_ref.lock().await;
            for (i, slot_opt) in stack.slots.iter().enumerate() {
                if let Some(slot_arc) = slot_opt {
                    let mut slot = slot_arc.lock();
                    if filter(&mut slot) {
                        let graceful_port = (slot.cache_disk
                            && matches!(slot.status, SlotStatus::Running)
                            && slot.port > 0)
                            .then_some(slot.port);
                        targets.push((
                            i,
                            slot.pid,
                            slot.alias.clone(),
                            slot.child_proc.take(),
                            graceful_port,
                        ));
                    }
                }
            }
            stack.log_hub.clone()
        };

        let stopped: Vec<usize> = targets.iter().map(|(i, _, _, _, _)| *i).collect();

        for (i, _, _, _, _) in &targets {
            crate::fusion::stop_brain(*i).await;
        }

        // Immediate UI — clear slots under the lock, then emit after releasing it.
        {
            let stack = stack_ref.lock().await;
            for (i, _, _, _, _) in &targets {
                stack.clear_slot(*i);
            }
        }
        if emit_events {
            if let Some(hub) = log_hub_ref.as_ref() {
                for (i, _, _, _, _) in &targets {
                    hub.emit("slot-cleared", &serde_json::json!({ "slot": i }));
                }
            }
        }
        EngineStack::emit_stack_changed_unlocked(stack_ref).await;

        let mut kill_handles = Vec::new();
        for (i, pid, alias, proc_to_stop, graceful_port) in targets {
            if let Some(proc) = proc_to_stop {
                let hub_clone = log_hub_ref.clone();
                let handle = tokio::spawn(Self::finish_process_stop(
                    pid,
                    proc,
                    hub_clone,
                    i,
                    alias,
                    emit_events,
                    graceful_port,
                ));
                if await_process_kill {
                    kill_handles.push(handle);
                }
            } else if let Some(p) = pid {
                let hub_clone = log_hub_ref.clone();
                let handle = tokio::spawn(Self::finish_pid_stop(
                    p,
                    hub_clone,
                    i,
                    alias,
                    emit_events,
                ));
                if await_process_kill {
                    kill_handles.push(handle);
                }
            }
        }

        if await_process_kill {
            for handle in kill_handles {
                let _ = handle.await;
            }
        }

        stopped
    }

    /// Stops all running slots in parallel. Static self-locking.
    /// Does **not** await process teardown — UI stays responsive; kills run in background tasks.
    /// For app exit / binary replace, use [`kill_all`] which awaits PID teardown.
    pub async fn stop_all_parallel(
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
    ) -> Vec<usize> {
        Self::shutdown_slots_generic(
            stack_ref,
            |slot| matches!(slot.status, SlotStatus::Running | SlotStatus::Loading),
            true,
            false,
        )
        .await
    }

    /// Stops all slots whose backend_type matches the given provider ID in parallel.
    pub async fn stop_slots_by_provider_parallel(
        backend_type: &str,
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
    ) -> Vec<usize> {
        let bt = backend_type.to_string();
        Self::shutdown_slots_generic(
            stack_ref,
            |slot| slot.backend_type == bt && !matches!(slot.status, SlotStatus::Idle),
            true,
            false,
        )
        .await
    }

    fn normalized_slot_profile(raw: &str) -> String {
        if raw.is_empty() {
            crate::config::DEFAULT_BINARY_PROFILE.to_string()
        } else {
            raw.to_ascii_lowercase()
        }
    }

    /// Stops slots for a provider + runtime profile only (other profiles keep running).
    /// Awaits taskkill — used before foundry rebuild / binary replace so files unlock.
    pub async fn stop_slots_by_provider_and_profile_parallel(
        backend_type: &str,
        binary_profile: &str,
        stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>,
    ) -> Vec<usize> {
        let bt = backend_type.to_string();
        let bp = Self::normalized_slot_profile(binary_profile);
        Self::shutdown_slots_generic(
            stack_ref,
            |slot| {
                slot.backend_type == bt
                    && !matches!(slot.status, SlotStatus::Idle)
                    && Self::normalized_slot_profile(&slot.binary_profile) == bp
            },
            true,
            true,
        )
        .await
    }

    /// Emergency kill all — used during app exit. Awaits process teardown.
    /// Returns slot indices that had a process to kill.
    pub async fn kill_all(stack_ref: &Arc<tokio::sync::Mutex<EngineStack>>) -> Vec<usize> {
        Self::shutdown_slots_generic(
            stack_ref,
            |slot| matches!(slot.status, SlotStatus::Running | SlotStatus::Loading),
            false,
            true,
        )
        .await
    }

    /// Create a StackEntry from an engine slot.
    fn slot_to_entry(i: usize, slot: &EngineSlot) -> StackEntry {
        let model_name = if slot.model_path.is_empty() {
            "none".to_string()
        } else {
            std::path::Path::new(&slot.model_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string()
        };
        StackEntry {
            idx: i,
            alias: slot.alias.clone(),
            model_name,
            port: slot.port,
            gpu: if slot.gpu_mask.is_empty() { "none".to_string() } else { slot.gpu_mask.clone() },
            status: slot.status.to_string(),
            slot_id: i as u32,
            provider_type: slot.backend_type.clone(),
            binary_profile: slot.binary_profile.clone(),
            model_path: slot.model_path.clone(),
            vram_mib: slot.vram_mib,
            gpu_breakdown_mib: slot.gpu_breakdown_mib.clone(),
            n_ctx: slot.n_ctx,
            provider_name: slot.provider_name.clone(),
            build_info: None,
            supports_fusion: slot.supports_fusion,
            split_mode: slot.split_mode.clone(),
            parallel: slot.parallel.max(1),
            vision: slot.vision,
        }
    }

    /// Create a default StackEntry for an empty slot.
    fn default_entry(i: usize) -> StackEntry {
        StackEntry {
            idx: i,
            alias: format!("slot-{}", i),
            model_name: "none".to_string(),
            port: 0,
            gpu: "none".to_string(),
            status: "IDLE".to_string(),
            slot_id: i as u32,
            provider_type: String::new(),
            binary_profile: String::new(),
            model_path: String::new(),
            vram_mib: 0.0,
            gpu_breakdown_mib: None,
            n_ctx: DEFAULT_N_CTX,
            provider_name: String::new(),
            build_info: None,
            supports_fusion: false,
            split_mode: String::new(),
            parallel: 1,
            vision: false,
        }
    }

    pub fn get_status(&self) -> Vec<StackEntry> {
        let mut entries = Vec::with_capacity(self.slots.len());

        for (i, slot_opt) in self.slots.iter().enumerate() {
            match slot_opt {
                Some(slot_arc) => {
                    let slot = slot_arc.lock();
                    entries.push(Self::slot_to_entry(i, &slot));
                }
                None => {
                    entries.push(Self::default_entry(i));
                }
            }
        }
        entries
    }

    /// Slot handle, or `None` for an index outside the stack.
    ///
    /// `.get()` is load-bearing, not tidiness: `idx` arrives from `invoke()` as a raw
    /// `usize` (`stop_engine_slot` et al.), slot count is data-driven per install, and
    /// REL builds set `panic = "abort"` — so a bare `self.slots[idx]` out-of-range
    /// would abort the whole process instead of returning an error to the caller.
    pub fn get_slot(&self, idx: usize) -> Option<parking_lot::MutexGuard<'_, EngineSlot>> {
        self.slots.get(idx)?.as_ref().map(|arc| arc.lock())
    }
}

/// Projects running engine slots into the decoupled `{app_root}/config/live-seats.json`
/// seat list consumed by external clients (such as standalone tools and local agents).
pub fn live_seats_from_entries(entries: &[crate::types::StackEntry]) -> Vec<serde_json::Value> {
    entries
        .iter()
        .filter(|e| e.status == "RUNNING" && e.port > 0)
        .map(|e| {
            let alias = if e.alias.trim().is_empty() {
                format!("ENGINE-{}", e.idx)
            } else {
                e.alias.trim().to_string()
            };
            let model_name = if e.model_name.trim().is_empty() {
                alias.clone()
            } else {
                e.model_name.trim().to_string()
            };
            let role = if alias.to_ascii_lowercase().contains("worker") {
                "worker"
            } else {
                "brain"
            };
            serde_json::json!({
                "seatId": format!("seat:{}", e.idx),
                "slotIdx": e.idx,
                "alias": alias,
                "role": role,
                "port": e.port,
                "modelName": model_name,
                "nCtx": e.n_ctx,
                "parallel": e.parallel.max(1),
                "vision": e.vision,
            })
        })
        .collect()
}

fn write_live_seats_manifest(seats: Vec<serde_json::Value>) {
    let dir = crate::config::app_root_dir().join("config");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("[live-seats] create {}: {e}", dir.display());
        return;
    }
    let path = dir.join("live-seats.json");
    let tmp = dir.join(format!("live-seats.json.{}.tmp", std::process::id()));
    let updated_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let payload = serde_json::json!({
        "schemaVersion": 1,
        "updatedAtMs": updated_at_ms,
        "seats": seats,
    });
    let raw = match serde_json::to_string_pretty(&payload) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("[live-seats] serialize failed: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&tmp, raw) {
        log::warn!("[live-seats] write {}: {e}", tmp.display());
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        log::warn!("[live-seats] rename {} -> {}: {e}", tmp.display(), path.display());
    }
}

pub fn publish_live_seats_manifest(entries: &[crate::types::StackEntry]) {
    write_live_seats_manifest(live_seats_from_entries(entries));
}

pub fn clear_live_seats_manifest() {
    write_live_seats_manifest(Vec::new());
}

fn format_engine_exit_code(code: Option<i32>) -> String {
    let Some(raw) = code else {
        return "unknown".to_string();
    };
    let u = raw as u32;
    let label = match u {
        0 => "OK",
        3 => "SIGABRT / abort()",
        0xC000_0005 => "STATUS_ACCESS_VIOLATION",
        0xC000_0006 => "STATUS_IN_PAGE_ERROR",
        0xC000_001D => "STATUS_ILLEGAL_INSTRUCTION",
        0xC000_0094 => "STATUS_INTEGER_DIVIDE_BY_ZERO",
        0xC000_00FD => "STATUS_STACK_OVERFLOW",
        0xC000_0135 => "STATUS_DLL_NOT_FOUND",
        0xC000_0139 => "STATUS_ENTRYPOINT_NOT_FOUND",
        0xC000_0142 => "STATUS_DLL_INIT_FAILED",
        0xC000_0374 => "STATUS_HEAP_CORRUPTION",
        0xC000_0409 => "STATUS_STACK_BUFFER_OVERRUN",
        0x4001_0004 => "DBG_TERMINATE_PROCESS",
        _ => "",
    };
    if raw >= 0 && raw < 256 {
        if label.is_empty() {
            format!("{raw}")
        } else {
            format!("{raw} ({label})")
        }
    } else if label.is_empty() {
        format!("0x{u:08X}")
    } else {
        format!("0x{u:08X} ({label})")
    }
}

#[cfg(test)]
mod tests {
    use super::{format_load_failure_reason, EngineStack};

    #[test]
    fn tensor_split_appends_layer_none_hint() {
        let msg = format_load_failure_reason(
            "Engine process exited during model load",
            "tensor",
        );
        assert!(msg.contains("TENSOR split"));
        assert!(msg.contains("LAYER or NONE"));
    }

    #[test]
    fn non_tensor_split_keeps_reason() {
        let msg = format_load_failure_reason(
            "Engine process exited during model load",
            "layer",
        );
        assert_eq!(msg, "Engine process exited during model load");
    }

    // ── IPC index surface ───────────────────────────────────────────────
    // Invariant, not implementation: an index arriving from `invoke()` must
    // never abort the process. REL builds use `panic = "abort"`, so before
    // `get_slot` moved to `.get()` these same inputs killed the app — which
    // also took down any running engine and the GPU allocation with it.
    // Slot count is data-driven per install (provider spawn_profile), so the
    // frontend can legitimately hold an index from a previous, larger stack.

    #[test]
    fn out_of_range_slot_index_is_none_not_panic() {
        let stack = EngineStack::new(2);
        assert!(stack.get_slot(2).is_none());
        assert!(stack.get_slot(99).is_none());
        assert!(stack.get_slot(usize::MAX).is_none());
    }

    #[test]
    fn in_range_slot_index_resolves() {
        // Guards the other direction: a bounds fix that over-rejected would
        // silently make every engine uncontrollable.
        let stack = EngineStack::new(2);
        assert!(stack.get_slot(0).is_some());
        assert!(stack.get_slot(1).is_some());
    }

    #[test]
    fn clear_slot_tolerates_out_of_range_index() {
        let stack = EngineStack::new(1);
        stack.clear_slot(0);
        stack.clear_slot(7);
    }

    #[test]
    fn stale_reservation_cannot_release_a_new_launch() {
        let stack = EngineStack::new(1);
        let first = stack.reserve_slot(0, "ENGINE-A", 9101).unwrap();
        stack.release_reserved_slot(0, first);
        let second = stack.reserve_slot(0, "ENGINE-B", 9102).unwrap();
        assert_ne!(first, second);

        // An old failed attempt must not clear the newer reservation.
        stack.release_reserved_slot(0, first);
        {
            let slot = stack.get_slot(0).unwrap();
            assert_eq!(slot.reservation, second);
            assert_eq!(slot.alias, "ENGINE-B");
            assert_eq!(slot.port, 9102);
        }

        stack.release_reserved_slot(0, second);
        let slot = stack.get_slot(0).unwrap();
        assert_eq!(slot.reservation, 0);
        assert!(matches!(slot.status, super::SlotStatus::Idle));
    }

    #[test]
    fn live_seats_filters_running_and_derives_roles() {
        let mk = |idx: usize, alias: &str, model: &str, status: &str, port: u16| crate::types::StackEntry {
            idx,
            alias: alias.to_string(),
            model_name: model.to_string(),
            port,
            gpu: String::new(),
            status: status.to_string(),
            slot_id: idx as u32,
            provider_type: String::new(),
            binary_profile: String::new(),
            model_path: String::new(),
            vram_mib: 0.0,
            gpu_breakdown_mib: None,
            n_ctx: 65536,
            provider_name: String::new(),
            build_info: None,
            supports_fusion: true,
            split_mode: String::new(),
            parallel: 2,
            vision: idx == 0,
        };
        let entries = vec![
            mk(0, "BRAIN-PRO", "qwen3-coder", "RUNNING", 8080),
            mk(1, "fast-worker", "qwen3-small", "RUNNING", 8081),
            mk(2, "LOADING-ONE", "m2", "LOADING", 8082),
            mk(3, "ZERO-PORT", "m3", "RUNNING", 0),
        ];
        let seats = super::live_seats_from_entries(&entries);
        assert_eq!(seats.len(), 2);
        assert_eq!(seats[0]["seatId"], "seat:0");
        assert_eq!(seats[0]["role"], "brain");
        assert_eq!(seats[0]["port"], 8080);
        assert_eq!(seats[0]["vision"], true);
        assert_eq!(seats[1]["seatId"], "seat:1");
        assert_eq!(seats[1]["role"], "worker");
        assert_eq!(seats[1]["port"], 8081);
    }
}
