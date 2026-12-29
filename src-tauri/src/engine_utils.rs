//! Shared engine utilities — provider binary resolution, GPU mask, process killing, etc.
//!
//! Extracted from engine.rs / engine_stack.rs / fit_scanner.rs for use by multiple modules without circular deps.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::config::AppConfig;
use crate::types::EngineConfig;

/// Resolve binary path for a provider ID. Self-healing: if a stored path doesn't exist on disk,
/// it falls through to the next candidate and logs a warning about the stale entry.
/// Active binary env (`blackwell` / `vanilla` / `exp`); empty → app default.
pub fn normalized_binary_profile(profile: &str) -> &str {
    if profile.trim().is_empty() {
        crate::config::DEFAULT_BINARY_PROFILE
    } else {
        profile.trim()
    }
}

/// Infer profile from `runtime/.../blackwell/llama-server.exe` or foundry artifact paths (`blackwell`/`vanilla`/`exp`).
pub fn binary_profile_from_path(path: &Path) -> Option<String> {
    for comp in path.components() {
        if let std::path::Component::Normal(os) = comp {
            let s = os.to_string_lossy().to_lowercase();
            if s == "blackwell" || s == "vanilla" || s == "exp" {
                return Some(s);
            }
        }
    }
    None
}

/// Bind child to `<app_root>/sdk/backends/cuda/v*` only — fails if portable runtime DLLs are missing.
pub fn apply_cuda_toolchain_for_profile(
    cmd: &mut std::process::Command,
    binary_profile: &str,
) -> Result<(), String> {
    crate::foundry_toolchain::apply_portable_cuda_to_command(cmd, normalized_binary_profile(binary_profile))
}

pub fn apply_cuda_toolchain_for_binary(
    cmd: &mut std::process::Command,
    binary_path: &Path,
) -> Result<(), String> {
    let profile = binary_profile_from_path(binary_path)
        .unwrap_or_else(|| crate::config::DEFAULT_BINARY_PROFILE.to_string());
    crate::foundry_toolchain::apply_portable_cuda_to_command(cmd, profile.as_str())
}

pub fn find_provider_binary(cfg: &AppConfig, provider_id: &str, binary_profile: &str) -> Result<PathBuf, String> {
    let profile_to_try = if binary_profile.is_empty() {
        crate::config::DEFAULT_BINARY_PROFILE
    } else {
        binary_profile
    };

    for p in &cfg.providers {
        if p.id == provider_id {
            // Per-env path first — skip stale entries that no longer exist on disk.
            if let Some(path_str) = p.binary_path_per_env.get(profile_to_try) {
                let resolved = crate::config::resolve_path(path_str);
                if resolved.exists() {
                    return Ok(resolved);
                }
                log::warn!(
                    "[find_provider_binary] Stale per-env path for '{}' [{}]: {} — falling back",
                    provider_id, profile_to_try, resolved.display()
                );
            }
            // Fallback to main binary_path
            if !p.binary_path.is_empty() {
                let resolved = crate::config::resolve_path(&p.binary_path);
                if resolved.exists() {
                    return Ok(resolved);
                }
                log::warn!(
                    "[find_provider_binary] Stale binary_path for '{}': {} — trying fallback",
                    provider_id, resolved.display()
                );
            }
        }
    }

    // Last resort: first provider's binary_path
    if let Some(first) = cfg.providers.first() {
        let resolved = crate::config::resolve_path(&first.binary_path);
        if resolved.exists() {
            return Ok(resolved);
        }
        log::warn!(
            "[find_provider_binary] Fallback provider '{}' binary missing: {}",
            first.id, resolved.display()
        );
    }

    Err(format!("No valid binary found for provider '{}'", provider_id))
}

/// Quote an executable path for debug/CMD display — safe when install dir contains spaces.
pub fn format_debug_executable(path: &Path) -> String {
    format_cmd_arg(&path.display().to_string())
}

/// Quote one argv token for a `cmd.exe` / batch command line (spaces, empty, specials).
/// Uses cmd doubling of embedded `"` (`""`), not C-style `\"`.
pub fn format_cmd_arg(arg: &str) -> String {
    // Always quote so model paths under "…\My Models\…" survive join → batch.
    format!("\"{}\"", arg.replace('"', "\"\""))
}

/// Full command line for logs / NoBSproof batch: quoted exe + quoted args.
pub fn format_cmd_line(exe: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(format_debug_executable(exe));
    for a in args {
        parts.push(format_cmd_arg(a));
    }
    parts.join(" ")
}

/// Compute CUDA_VISIBLE_DEVICES mask from config + detected GPU count.
/// Split mode → all GPUs joined by comma. Single GPU → parsed index from "GPU-N".
pub fn compute_gpu_mask(config: &EngineConfig, gpu_count: usize, test_has_split: bool) -> String {
    let split_mode = config.get_param_str("split").unwrap_or_default();
    let device = config.get_param_str("device").unwrap_or_else(|| "GPU-0".to_string());
    compute_gpu_mask_from_params(&device, &split_mode, gpu_count, test_has_split)
}

/// Compute CUDA_VISIBLE_DEVICES mask from raw device + split_mode strings.
pub fn compute_gpu_mask_from_params(device: &str, split_mode: &str, gpu_count: usize, test_has_split: bool) -> String {
    let split_active = (!split_mode.is_empty() && split_mode.to_uppercase() != "NONE") || test_has_split;
    let mut parsed: Vec<usize> = Vec::new();
    for part in device.split(',') {
        let trimmed = part.trim();
        let stripped = trimmed
            .strip_prefix("GPU-")
            .or_else(|| trimmed.strip_prefix("gpu-"))
            .unwrap_or(trimmed);
        if let Ok(idx) = stripped.parse::<usize>() {
            if idx < gpu_count && !parsed.contains(&idx) {
                parsed.push(idx);
            }
        }
    }

    if split_active {
        if parsed.len() >= 2 {
            parsed.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
        } else {
            (0..gpu_count).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
        }
    } else {
        parsed.first().copied().unwrap_or(0).to_string()
    }
}

/// Physical VRAM in use on the devices a launch will target, from NVML.
///
/// The engine's own `--fit` reads CUDA's free-memory query, which on WDDM reports a *budget*
/// (physical + shared system memory) rather than physical occupancy: measured 2026-11-09 with two
/// engines resident, NVML said 3,518 MiB free while a fresh llama-server on the same card reported
/// 36,549 MiB free. So fit cannot see neighbours, ours or anyone else's, and will happily plan
/// against a card that is already full.
pub fn occupied_target_devices(gpu_mask: &str, threshold_mib: u64) -> Vec<(u32, u64)> {
    let targets: Vec<u32> = if gpu_mask.trim().is_empty() {
        return Vec::new();
    } else {
        gpu_mask
            .split(',')
            .filter_map(|part| part.trim().parse::<u32>().ok())
            .collect()
    };
    let Some(samples) = crate::nvml_metrics::scan() else {
        return Vec::new();
    };
    targets
        .into_iter()
        .filter_map(|index| {
            let sample = samples.iter().find(|s| s.index == index)?;
            (sample.memory_used_mib > threshold_mib).then_some((index, sample.memory_used_mib))
        })
        .collect()
}

/// Replace the fit switch with `off` (adding it when the template does not carry one).
///
/// Used when the target device already hosts another process: with fit off the engine either
/// allocates its buffers on the card or fails loudly, instead of silently planning against a
/// budget number and spilling into shared memory.
pub fn force_fit_off(args: &mut Vec<String>) {
    for i in 0..args.len().saturating_sub(1) {
        if args[i] == "--fit" || args[i] == "-fit" {
            if !args[i + 1].eq_ignore_ascii_case("off") {
                args[i + 1] = "off".to_string();
            }
            return;
        }
    }
    args.push("--fit".into());
    args.push("off".into());
}

/// Resolve the nvidia-smi executable in a Windows-friendly way.
/// Prefers the driver-installed copy in System32 (bypasses PATH hijacks / CWD lookup).
/// Falls back to `where` result (if it exists), then bare "nvidia-smi" (PATH).
static NVIDIA_SMI_CACHE: std::sync::Mutex<Option<(Option<PathBuf>, std::time::Instant)>> =
    std::sync::Mutex::new(None);

pub fn resolve_nvidia_smi_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(guard) = NVIDIA_SMI_CACHE.lock() {
            if let Some((cached, at)) = guard.as_ref() {
                if at.elapsed() < std::time::Duration::from_secs(60) {
                    return cached
                        .clone()
                        .unwrap_or_else(|| PathBuf::from("nvidia-smi"));
                }
            }
        }
        let system32 = PathBuf::from(r"C:\Windows\System32\nvidia-smi.exe");
        if system32.exists() {
            if let Ok(mut guard) = NVIDIA_SMI_CACHE.lock() {
                *guard = Some((Some(system32.clone()), std::time::Instant::now()));
            }
            return system32;
        }

        // Fallback: ask where.exe (may find CUDA toolkit copy or other on PATH)
        if let Ok(output) = run_hidden_output(|| {
            let mut cmd = std::process::Command::new("where");
            cmd.arg("nvidia-smi")
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            cmd
        }) {
            if output.status.success() {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        let p = PathBuf::from(trimmed);
                        if p.exists() {
                            if let Ok(mut guard) = NVIDIA_SMI_CACHE.lock() {
                                *guard = Some((Some(p.clone()), std::time::Instant::now()));
                            }
                            return p;
                        }
                    }
                }
            }
        }
        if let Ok(mut guard) = NVIDIA_SMI_CACHE.lock() {
            *guard = Some((None, std::time::Instant::now()));
        }
    }

    // Final fallback — rely on PATH at spawn time (also works for Linux/macOS nvidia-smi)
    PathBuf::from("nvidia-smi")
}

/// Reap a child handle after the OS process is already gone (or being killed).
pub fn reap_child_handle(child: &mut std::process::Child) -> bool {
    for _ in 0..40 {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    for _ in 0..20 {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    false
}

/// Stop a no-console engine: `taskkill /F /T /PID` then reap the child handle.
///
/// Engines spawn with `CREATE_NO_WINDOW` — there is no reliable graceful console signal.
/// PID-only kill (never by port) so foreign listeners / sibling instances stay untouched.
pub async fn stop_child_fast(
    mut child: std::process::Child,
    pid: Option<u32>,
) -> bool {
    // If the Child handle is the target PID and already exited, skip taskkill by PID:
    // Windows may have recycled that PID, and killing it would hit an unrelated process.
    let same_pid = pid.is_some_and(|p| child.id() == p);
    let child_already_exited = matches!(child.try_wait(), Ok(Some(_)));

    if !(same_pid && child_already_exited) {
        if let Some(p) = pid {
            let _ = kill_process_by_pid(p).await;
        }
    }

    tokio::task::spawn_blocking(move || reap_child_handle(&mut child))
        .await
        .unwrap_or(false)
}

/// Request graceful shutdown via loopback `POST /shutdown` (patched llama-server) so
/// `--cache-disk` flushes in-RAM prompt cache to disk before exit, falling back to
/// `stop_child_fast` after 3 seconds or on any HTTP error.
pub async fn stop_child_graceful_or_fast(
    mut child: std::process::Child,
    pid: Option<u32>,
    graceful_shutdown_port: Option<u16>,
) -> bool {
    if let Some(port) = graceful_shutdown_port.filter(|&p| p > 0) {
        let already_exited = matches!(child.try_wait(), Ok(Some(_)));
        if !already_exited {
            let url = format!("http://127.0.0.1:{port}/shutdown");
            let requested = match reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(1))
                .build()
            {
                Ok(client) => client
                    .post(&url)
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false),
                Err(_) => false,
            };
            if requested {
                let exited_cleanly = tokio::task::spawn_blocking(move || {
                    for _ in 0..60 {
                        if let Ok(Some(_)) = child.try_wait() {
                            return Ok(());
                        }
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    Err(child)
                })
                .await;
                match exited_cleanly {
                    Ok(Ok(())) => return true,
                    Ok(Err(remaining_child)) => child = remaining_child,
                    Err(_) => return false,
                }
            }
        }
    }
    stop_child_fast(child, pid).await
}

/// Short-lived hidden subprocess — use instead of `tokio::process::Command::output()` +
/// CREATE_NO_WINDOW on Windows release builds (ERROR_INVALID_HANDLE / os error 6).
#[cfg(windows)]
pub fn apply_create_no_window(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000);
}

#[cfg(not(windows))]
fn apply_create_no_window(_cmd: &mut std::process::Command) {}

pub fn run_hidden_output(
    mut build: impl FnMut() -> std::process::Command,
) -> std::io::Result<std::process::Output> {
    const MAX_ATTEMPTS: u32 = 4;
    let mut last_err: Option<std::io::Error> = None;

    for attempt in 1..=MAX_ATTEMPTS {
        let mut cmd = build();
        apply_create_no_window(&mut cmd);
        match cmd.output() {
            Ok(output) => return Ok(output),
            Err(e) => {
                let retryable = matches!(e.raw_os_error(), Some(6 | 32))
                    || e.to_string().to_ascii_lowercase().contains("invalid handle");
                last_err = Some(e);
                if !retryable {
                    break;
                }
            }
        }
        if attempt < MAX_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(50 * attempt as u64));
        }
    }

    Err(last_err.unwrap_or_else(|| {
        std::io::Error::other("hidden command failed")
    }))
}

pub async fn run_hidden_output_async(
    build: impl FnMut() -> std::process::Command + Send + 'static,
) -> Result<std::process::Output, String> {
    tokio::task::spawn_blocking(move || run_hidden_output(build))
        .await
        .map_err(|e| format!("hidden command task failed: {e}"))?
        .map_err(|e| e.to_string())
}

/// Blocking taskkill — mirrors FIT / netstat spawn pattern.
///
/// `tokio::process::Command::output()` with CREATE_NO_WINDOW intermittently returns
/// ERROR_INVALID_HANDLE (os error 6) in release builds on Windows under rapid launch/stop.
fn kill_process_by_pid_blocking(pid: u32) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    const MAX_ATTEMPTS: u32 = 4;

    let mut last_err = String::new();

    for attempt in 1..=MAX_ATTEMPTS {
        match std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
        {
            Ok(output) => {
                if output.status.success() {
                    return Ok(());
                }
                let stderr = String::from_utf8_lossy(&output.stderr);
                if stderr.contains("not found") || stderr.contains("No tasks") {
                    return Ok(());
                }
                if !stderr.contains("ERROR") {
                    log::warn!("Kill pid {} stderr: {}", pid, stderr);
                }
                last_err = stderr.trim().to_string();
            }
            Err(e) => {
                last_err = e.to_string();
                let retryable = matches!(e.raw_os_error(), Some(6 | 32))
                    || last_err.to_ascii_lowercase().contains("invalid handle");
                if !retryable || attempt == MAX_ATTEMPTS {
                    return Err(format!("Failed to kill pid {}: {}", pid, last_err));
                }
            }
        }

        if attempt < MAX_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(50 * attempt as u64));
        }
    }

    Err(format!("Failed to kill pid {}: {}", pid, last_err))
}

/// Fast kill by PID — avoids slow netstat scan when we already know the process.
pub async fn kill_process_by_pid(pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Ok(());
    }
    if !is_process_alive(pid) {
        return Ok(());
    }

    tokio::task::spawn_blocking(move || kill_process_by_pid_blocking(pid))
        .await
        .map_err(|e| format!("Failed to kill pid {}: {}", pid, e))?
}

/// Windows: PID listening on TCP `port` (LISTENING rows only — ignores client connections).
pub async fn get_listening_pid(port: u16) -> Option<u32> {
    tokio::task::spawn_blocking(move || get_listening_pid_blocking(port))
        .await
        .ok()
        .flatten()
}

fn get_listening_pid_blocking(port: u16) -> Option<u32> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let output = std::process::Command::new("netstat")
        .args(["-ano", "-p", "tcp"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if !line.contains("LISTENING") {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        let local_port = parse_netstat_local_port(parts[1])?;
        if local_port != port {
            continue;
        }
        return parts.last()?.parse().ok();
    }
    None
}

fn parse_netstat_local_port(local: &str) -> Option<u16> {
    if let Some(rest) = local.strip_prefix('[') {
        if let Some((_, after)) = rest.split_once("]:") {
            return after.parse().ok();
        }
    }
    local.rsplit(':').next()?.parse().ok()
}

/// Full path to a process executable (Windows).
pub fn get_process_image_path(pid: u32) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let script = format!(
        "(Get-Process -Id {pid} -ErrorAction SilentlyContinue).Path"
    );
    let output = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        return None;
    }
    Some(PathBuf::from(path))
}

/// Compare two paths to the same executable (canonical when possible).
pub fn same_executable_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// True when `path` points at a provider llama-server under our foundry or mirrored runtime tree.
pub fn is_managed_llama_server_image(path: &Path) -> bool {
    let file_ok = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("llama-server.exe"))
        .unwrap_or(false);
    if !file_ok {
        return false;
    }

    let Ok(canonical) = std::fs::canonicalize(path) else {
        let lossy = path.to_string_lossy().to_lowercase();
        return lossy.contains("foundry") || lossy.contains("\\runtime\\");
    };

    let Ok(app_root) = std::fs::canonicalize(crate::config::app_root_dir()) else {
        return false;
    };
    if !canonical.starts_with(&app_root) {
        return false;
    }

    let rel = canonical
        .strip_prefix(&app_root)
        .unwrap_or(&canonical)
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();

    rel.contains("foundry/") || rel.starts_with("runtime/")
}

/// Check if a Windows process is still alive by PID.
/// Uses `PROCESS_QUERY_INFORMATION` only — do NOT add `PROCESS_VM_READ` (denied on child processes).
///
/// **OpenProcess failure is NULL (0), not INVALID_HANDLE_VALUE (-1).** Treating only -1 as failure
/// left a null handle path that called GetExitCodeProcess(NULL) and falsely reported "alive".
pub fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_INFORMATION,
    };

    if pid == 0 {
        return false;
    }

    let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid) };
    // OpenProcess returns NULL on failure (not INVALID_HANDLE_VALUE).
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        // ERROR_INVALID_PARAMETER (87) — PID does not exist.
        // ERROR_ACCESS_DENIED (5) — process exists but is protected → treat as alive.
        let err = unsafe { GetLastError() };
        return err == windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    }

    let mut exit_code: u32 = 0;
    let success = unsafe { GetExitCodeProcess(handle, &mut exit_code) } != 0;
    unsafe { CloseHandle(handle) };

    if !success {
        // Handle opened but exit code unreadable — process likely still exists.
        return true;
    }

    const STILL_ACTIVE: u32 = 259;
    exit_code == STILL_ACTIVE
}

/// Fast check — true if something is accepting TCP connections on 127.0.0.1:port.
pub async fn is_port_in_use(port: u16) -> bool {
    let addr = format!("127.0.0.1:{}", port);
    tokio::time::timeout(
        std::time::Duration::from_millis(150),
        tokio::net::TcpStream::connect(&addr),
    )
    .await
    .map(|r| r.is_ok())
    .unwrap_or(false)
}

/// Windows NTSTATUS for "a dependent DLL is missing" — the process dies in the loader, before
/// `main()`, so no engine log exists. Callers use it to trigger a dependency walk.
pub const EXIT_DLL_NOT_FOUND: i32 = -1073741515;

/// Human-readable Windows child process exit code (NTSTATUS / Win32).
pub fn describe_process_exit_code(code: i32) -> String {
    match code {
        -1073741819 => format!(
            "{code} (ACCESS_VIOLATION 0xC0000005 — llama-server crashed in native/CUDA code; often GPU VRAM pressure or driver fault at high engine count)"
        ),
        -1073740791 => format!(
            "{code} (STACK_BUFFER_OVERRUN 0xC0000409 — security cookie failure / stack corruption in native code)"
        ),
        -1073741510 => format!("{code} (0xC000013A — process terminated by Ctrl+C/break)"),
        // Loader failures. All three kill the process before main(), so the engine log is empty
        // and the only evidence is this code — that is why they must not fall through to NTSTATUS.
        -1073741515 => format!(
            "{code} (STATUS_DLL_NOT_FOUND 0xC0000135 — a dependent DLL is missing and the process died in the loader before any engine log; check the portable CUDA runtime (sdk/backends/cuda/v<ver>) and the MSVC runtime beside the exe)"
        ),
        -1073741511 => format!(
            "{code} (STATUS_ENTRYPOINT_NOT_FOUND 0xC0000139 — a DLL was found but lacks an export the engine needs; usually a stale MSVC or CUDA runtime winning the search order)"
        ),
        -1073741502 => format!(
            "{code} (STATUS_DLL_INIT_FAILED 0xC0000142 — a DLL failed during initialization; often a GPU driver DLL or a broken runtime install)"
        ),
        c if c < 0 => format!("{c} (0x{:08X} NTSTATUS)", c as u32),
        c => c.to_string(),
    }
}

/// Extract model name from full path (last component without .gguf).
pub fn extract_model_name(path: &str) -> String {
    PathBuf::from(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .trim_end_matches(".gguf")
        .to_string()
}

fn split_cuda_arch_list(raw: &str) -> Vec<String> {
    raw.split(';')
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Parse `-DCMAKE_CUDA_ARCHITECTURES="86;89;120"` (or unquoted) from cmake flag text.
pub fn parse_cuda_architectures_from_cmake(cmake_flags: &str) -> Vec<String> {
    if let Ok(re) = regex::Regex::new(r#"(?i)CMAKE_CUDA_ARCHITECTURES\s*=\s*"([^"]+)""#) {
        if let Some(caps) = re.captures(cmake_flags) {
            return split_cuda_arch_list(&caps[1]);
        }
    }
    if let Ok(re) = regex::Regex::new(r#"(?i)CMAKE_CUDA_ARCHITECTURES\s*=\s*([0-9A-Za-z;]+)"#) {
        if let Some(caps) = re.captures(cmake_flags) {
            return split_cuda_arch_list(&caps[1]);
        }
    }
    Vec::new()
}

/// Attach parsed CUDA arch list when missing (preserves existing stored values).
pub fn enrich_build_info_cuda_arch(
    mut info: crate::types::BuildInfo,
    cmake_flags: &str,
) -> crate::types::BuildInfo {
    let missing = info
        .cuda_architectures
        .as_ref()
        .map(|v| v.is_empty())
        .unwrap_or(true);
    if missing {
        let arches = parse_cuda_architectures_from_cmake(cmake_flags);
        if !arches.is_empty() {
            info.cuda_architectures = Some(arches);
        }
    }
    info
}

/// Strip ANSI escape sequences from a string.
pub fn strip_ansi(s: &str) -> String {
    s.chars().scan(false, |in_esc, ch| {
        if *in_esc {
            if ch == 'm' { *in_esc = false; }
            None
        } else if ch == '\x1b' {
            *in_esc = true;
            None
        } else {
            Some(ch)
        }
    }).collect()
}

#[cfg(test)]
mod occupancy_tests {
    use super::*;

    #[test]
    fn force_fit_off_replaces_the_switch_or_adds_it() {
        let mut on: Vec<String> = ["--fit", "on", "--ctx-size", "4096"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        force_fit_off(&mut on);
        assert_eq!(on[1], "off");
        assert_eq!(on.iter().filter(|a| *a == "--fit").count(), 1);

        let mut absent: Vec<String> = ["--ctx-size", "4096"].iter().map(|s| s.to_string()).collect();
        force_fit_off(&mut absent);
        assert_eq!(
            absent[absent.len() - 2..].to_vec(),
            vec!["--fit".to_string(), "off".to_string()]
        );
    }

    #[test]
    fn compute_gpu_mask_supports_selective_subset_and_fallbacks() {
        assert_eq!(compute_gpu_mask_from_params("GPU-0,GPU-1", "layer", 3, false), "0,1");
        assert_eq!(compute_gpu_mask_from_params("GPU-2", "none", 3, false), "2");
        assert_eq!(compute_gpu_mask_from_params("GPU-0", "layer", 3, false), "0,1,2");
        assert_eq!(compute_gpu_mask_from_params("GPU-0,GPU-9,GPU-2", "tensor", 3, false), "0,2");
        assert_eq!(compute_gpu_mask_from_params("GPU-9", "none", 3, false), "0");
    }
}