//! CPU CCD topology + llama-server affinity injection.
//!
//! On asymmetric X3D (two L3 domains, different sizes):
//! - larger L3 = V-Cache CCD
//! - smaller L3 = compute / frequency CCD
//!
//! Default launch policy (measured best on 9950X3D GPU decode): pin to the
//! **V-Cache** CCD, high-half cores with SMT (e.g. mask `ff00` = LP 8–15),
//! `--cpu-strict 1`, modest `-t` (≤8). Also applies **process** affinity via
//! `SetProcessAffinityMask` — llama's `--cpu-mask` only pins ggml worker
//! threads; Task Manager / PPM still see the unrestricted process mask otherwise.

use std::sync::OnceLock;

use crate::types::EngineConfig;

/// Soft cap for auto-injected generation/batch threads on a pinned CCD (8T high-half).
pub const DEFAULT_AFFINITY_THREADS: usize = 8;
/// Cap for full V-Cache CCD pin (all 8 physical V-Cache cores × 2 SMT = 16T on 9950X3D).
pub const VCACHE16_AFFINITY_THREADS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AffinityMode {
    /// V-Cache CCD high-half (8T, `ff00` on 9950X3D) when asymmetric L3 exists; otherwise untouched.
    Auto,
    Off,
    Compute,
    Vcache,
    /// Full V-Cache CCD (up to 16T, `ffff` on 9950X3D) — all V-Cache cores with SMT.
    Vcache16,
}

impl AffinityMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "none" => Self::Off,
            "compute" | "freq" | "frequency" => Self::Compute,
            "vcache16" | "16" | "16t" | "pin16" => Self::Vcache16,
            "vcache" | "cache" | "3d" | "x3d" | "vcache8" | "8" | "8t" | "pin8" => Self::Vcache,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreInfo {
    /// Windows processor group index (0 on <=64 LP hosts).
    pub group: u16,
    /// Logical-processor bitmask within `group`.
    pub mask: u64,
    /// Windows `PROCESSOR_RELATIONSHIP.EfficiencyClass` (higher = faster P-core; 0 on uniform CPUs).
    pub efficiency_class: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct L3DomainRaw {
    pub group: u16,
    pub mask: u64,
    pub l3_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcdCore {
    /// Lowest LP bit of this physical core within its processor group (0..64).
    pub primary_lp: u32,
    /// Exact LP bitmask of this physical core within its processor group (1 bit non-SMT, 2 bits SMT).
    pub mask: u64,
    pub efficiency_class: u8,
}

#[derive(Debug, Clone)]
pub struct CcdInfo {
    /// Windows processor group index (0 on <=64 LP hosts).
    pub group: u16,
    /// Logical-processor mask within `group` covering this L3 domain.
    pub lp_mask: u64,
    pub l3_bytes: u64,
    /// One LP per physical core (lowest bit of each SMT pair, within `group`), ascending.
    pub physical_lps: Vec<u32>,
    /// Per-core masks and efficiency classes overlapping this L3 domain, ascending by `primary_lp`.
    pub cores: Vec<CcdCore>,
    /// True when cores in this L3 domain have more than one `EfficiencyClass` (e.g. Intel P + E).
    pub has_hybrid_cores: bool,
    /// Primary LPs (within `group`) of the highest-`EfficiencyClass` cores when `has_hybrid_cores`.
    pub p_core_physical_lps: Vec<u32>,
}

impl CcdInfo {
    pub fn l3_mib(&self) -> u64 {
        self.l3_bytes / (1024 * 1024)
    }
}

#[derive(Debug, Clone)]
pub struct CpuTopology {
    pub ccds: Vec<CcdInfo>,
    /// Index of smaller L3 when exactly two unequal L3 domains exist.
    pub compute_idx: Option<usize>,
    /// Index of larger L3 when exactly two unequal L3 domains exist.
    pub vcache_idx: Option<usize>,
}

impl CpuTopology {
    pub fn ccd(&self, idx: usize) -> Option<&CcdInfo> {
        self.ccds.get(idx)
    }
}

#[derive(Debug, Clone)]
pub struct AffinityPlan {
    pub label: String,
    /// All global logical processors in the mask (`group * 64 + local_bit`, includes SMT siblings).
    pub lps: Vec<u32>,
    pub cpu_mask_hex: String,
    pub threads: usize,
    pub l3_mib: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitCcdMasks {
    /// Hex mask for llama-server main loop + sampling worker pool (V-Cache CCD).
    pub main_mask_hex: String,
    /// Hex mask for cpp-httplib listener + HTTP/SSE worker pool (compute CCD).
    pub http_mask_hex: String,
}

/// True when this host has an asymmetric dual-CCD topology within processor group 0
/// (e.g. Ryzen 9950X3D) where HTTP I/O threads can be offloaded to the non-V-Cache CCD.
pub fn has_asymmetric_dual_ccd_with(topo: &CpuTopology) -> bool {
    let (Some(v), Some(c)) = (topo.vcache_idx, topo.compute_idx) else {
        return false;
    };
    let (Some(vc), Some(cc)) = (topo.ccd(v), topo.ccd(c)) else {
        return false;
    };
    vc.group == 0 && cc.group == 0 && vc.lp_mask != 0 && cc.lp_mask != 0
}

pub fn has_asymmetric_dual_ccd() -> bool {
    has_asymmetric_dual_ccd_with(topology())
}

/// Compute per-thread split-CCD masks (`LLAMA_SERVER_MAIN_CPU_MASK` / `LLAMA_SERVER_HTTP_CPU_MASK`)
/// for an explicit topology snapshot. Returns `None` on single-CCD, symmetric, multi-group,
/// or `AffinityMode::Off` hosts.
pub fn split_ccd_masks_with(
    topo: &CpuTopology,
    mode: AffinityMode,
    main_mask_override_hex: Option<&str>,
) -> Option<SplitCcdMasks> {
    if mode == AffinityMode::Off || !has_asymmetric_dual_ccd_with(topo) {
        return None;
    }
    let compute = topo.ccd(topo.compute_idx?)?;
    let main_mask_hex = match main_mask_override_hex {
        Some(hex) if !hex.trim().is_empty() => hex.trim().to_string(),
        _ => plan_affinity_with(topo, mode, None)?.cpu_mask_hex,
    };
    Some(SplitCcdMasks {
        main_mask_hex,
        http_mask_hex: format_group_mask_hex(compute.group, compute.lp_mask),
    })
}

/// Resolve split-CCD per-thread masks for a concrete llama-server launch.
/// Active only when the runtime toggle is enabled, CPU affinity is active (not OFF / host offload),
/// the launch args carry a group-0 `--cpu-mask`, and the host has an asymmetric dual-CCD topology.
pub fn split_ccd_masks_for_launch(
    args: &[String],
    config: &EngineConfig,
) -> Option<SplitCcdMasks> {
    if !crate::runtime_settings::cpu_http_split_ccd_enabled()
        || crate::runtime_settings::affinity_bypassed()
    {
        return None;
    }
    let mode = affinity_mode_from_config(config);
    if mode == AffinityMode::Off || launch_looks_like_host_offload(args, config) {
        return None;
    }
    let (group, mask) = cpu_group_mask_from_args(args)?;
    if group != 0 || mask == 0 {
        return None;
    }
    split_ccd_masks_with(topology(), mode, Some(&format!("{mask:x}")))
}

static TOPOLOGY: OnceLock<CpuTopology> = OnceLock::new();

/// Cached topology (Windows GLPIE). Empty / single-CCD on failure or non-Windows.
pub fn topology() -> &'static CpuTopology {
    TOPOLOGY.get_or_init(detect_topology)
}

pub fn affinity_mode_from_config(config: &EngineConfig) -> AffinityMode {
    // Prefer explicit per-launch override (e.g. __cpu_affinity=off on host offload);
    // otherwise use the host runtime setting (auto / vcache16 / off).
    if let Some(v) = config
        .extra_params
        .get("__cpu_affinity")
        .and_then(|v| v.as_str())
    {
        return AffinityMode::parse(v);
    }
    if let Some(v) = config.get_param_str("__cpu_affinity") {
        return AffinityMode::parse(&v);
    }
    crate::runtime_settings::affinity_mode()
}

/// Build a pin plan, or `None` when affinity should stay untouched.
pub fn plan_affinity(mode: AffinityMode, thread_hint: Option<usize>) -> Option<AffinityPlan> {
    plan_affinity_with(topology(), mode, thread_hint)
}

/// Testable planner over an explicit topology snapshot.
///
/// Mask policy:
/// - `Auto` / `Vcache` (8T): high half of V-Cache CCD with SMT (`ff00` = LP 8–15 on 9950X3D)
/// - `Vcache16` (16T): full V-Cache CCD with SMT (`ffff` = LP 0–15 on 9950X3D)
/// - `Compute` (8T): high half of compute/frequency CCD with SMT (`ff000000` on 9950X3D)
pub fn plan_affinity_with(
    topo: &CpuTopology,
    mode: AffinityMode,
    thread_hint: Option<usize>,
) -> Option<AffinityPlan> {
    let (idx, single_ccd) = match mode {
        AffinityMode::Off => return None,
        AffinityMode::Compute => (topo.compute_idx?, false),
        AffinityMode::Auto | AffinityMode::Vcache | AffinityMode::Vcache16 => {
            if let Some(v) = topo.vcache_idx {
                (v, false)
            } else if topo.ccds.len() == 1 {
                // Single-CCD CPUs (e.g. 7800X3D / 9800X3D): pin to the sole L3 domain
                // so --cpu-strict 1 stops Windows from shuffling decode across random cores.
                (0, true)
            } else {
                return None;
            }
        }
    };
    let ccd = topo.ccd(idx)?;
    if ccd.physical_lps.is_empty() || ccd.lp_mask == 0 {
        return None;
    }

    let max_threads = if mode == AffinityMode::Vcache16 {
        VCACHE16_AFFINITY_THREADS
    } else {
        DEFAULT_AFFINITY_THREADS
    };
    let target_lps = match thread_hint {
        Some(n) => n.clamp(1, max_threads),
        None => max_threads,
    };

    // Build candidate physical cores: on Intel hybrid shared-L3 CPUs (P-cores + E-cores),
    // restrict Auto/Vcache/Vcache16 to the highest EfficiencyClass (P-cores) so we never
    // pin inference threads onto E-cores.
    let candidate_cores: Vec<CcdCore> = if !ccd.cores.is_empty() {
        if ccd.has_hybrid_cores {
            let max_eff = ccd
                .cores
                .iter()
                .map(|c| c.efficiency_class)
                .max()
                .unwrap_or(0);
            ccd.cores
                .iter()
                .copied()
                .filter(|c| c.efficiency_class == max_eff)
                .collect()
        } else {
            ccd.cores.clone()
        }
    } else {
        ccd.physical_lps
            .iter()
            .copied()
            .map(|primary| {
                let mut m = 1u64 << primary;
                if let Some(sib) = smt_sibling(primary, ccd.lp_mask) {
                    m |= 1u64 << sib;
                }
                CcdCore {
                    primary_lp: primary,
                    mask: m,
                    efficiency_class: 0,
                }
            })
            .collect()
    };
    if candidate_cores.is_empty() {
        return None;
    }

    let lps_per_core = (candidate_cores[0].mask & ccd.lp_mask)
        .count_ones()
        .max(1) as usize;
    let max_cores = candidate_cores.len();
    let want_cores = target_lps
        .div_ceil(lps_per_core)
        .clamp(1, max_cores)
        .min(max_threads);

    // High end: last `want_cores` physical cores on this domain (keeps LP 0 free for OS/UI
    // when taking half the domain; for Vcache16 on an 8C CCD / 8P hybrid, takes all 8).
    let start = max_cores.saturating_sub(want_cores);
    let mut lps = Vec::with_capacity(want_cores * lps_per_core);
    let mut mask = 0u64;
    let group_base = u32::from(ccd.group) * 64;
    for core in &candidate_cores[start..] {
        let bits = core.mask & ccd.lp_mask;
        mask |= bits;
        let mut rem = bits;
        while rem != 0 {
            let b = rem.trailing_zeros();
            lps.push(group_base + b);
            rem &= rem - 1;
        }
    }
    lps.sort_unstable();
    lps.dedup();
    if mask == 0 || lps.is_empty() {
        return None;
    }

    let threads = lps.len().clamp(1, max_threads);
    let label = if single_ccd && ccd.has_hybrid_cores {
        match mode {
            AffinityMode::Vcache => "p-cores",
            AffinityMode::Vcache16 => "p-cores-16",
            AffinityMode::Auto => "p-cores(auto)",
            AffinityMode::Compute => "compute",
            AffinityMode::Off => "off",
        }
    } else {
        match (mode, single_ccd) {
            (AffinityMode::Vcache, false) => "vcache",
            (AffinityMode::Vcache16, false) => "vcache16",
            (AffinityMode::Auto, false) => "vcache(auto)",
            (AffinityMode::Vcache, true) => "ccd0",
            (AffinityMode::Vcache16, true) => "ccd0-16",
            (AffinityMode::Auto, true) => "ccd0(auto)",
            (AffinityMode::Compute, _) => "compute",
            (AffinityMode::Off, _) => "off",
        }
    };

    Some(AffinityPlan {
        label: label.into(),
        lps,
        cpu_mask_hex: format_group_mask_hex(ccd.group, mask),
        threads,
        l3_mib: ccd.l3_mib(),
    })
}

/// Format a per-group 64-bit mask as llama.cpp's global `--cpu-mask` hex bitmask.
/// Group 0 emits plain lowercase hex (`ff00`); group `g > 0` shifts left by `g * 64` bits.
pub fn format_group_mask_hex(group: u16, group_mask: u64) -> String {
    if group == 0 {
        format!("{group_mask:x}")
    } else {
        format!("{group_mask:x}{}", "0".repeat(usize::from(group) * 16))
    }
}

fn smt_sibling(primary: u32, ccd_mask: u64) -> Option<u32> {
    let sib = primary.checked_add(1)?;
    if sib >= 64 {
        return None;
    }
    if ccd_mask & (1u64 << sib) != 0 {
        Some(sib)
    } else {
        None
    }
}

/// Inject `--cpu-mask` / `--cpu-strict` / capped `--threads` when safe.
pub fn apply_to_launch_args(args: &mut Vec<String>, config: &EngineConfig) {
    if crate::runtime_settings::affinity_bypassed() {
        // Live spawn calls build_command directly — it never sees the
        // assemble_launch_command extra_params insert. Strip here so OFF wins
        // even if a template already emitted the pin.
        remove_flag_pairs(
            args,
            &[
                "-t",
                "--threads",
                "-tb",
                "--threads-batch",
                "-C",
                "--cpu-mask",
                "-Cr",
                "--cpu-range",
                "--cpu-strict",
                "-Cb",
                "--cpu-mask-batch",
                "-Crb",
                "--cpu-range-batch",
                "--cpu-strict-batch",
            ],
        );
        log::info!("[cpu-affinity] bypass — runtime setting off, pin flags stripped");
        crate::session_log::append_session_line(
            "[cpu-affinity] bypass — runtime setting off, pin flags stripped",
        );
        return;
    }
    if user_owns_cpu_affinity(args) {
        log::debug!("[cpu-affinity] skip inject — user already set cpu-mask/range/strict");
        return;
    }

    let mode = affinity_mode_from_config(config);
    if mode == AffinityMode::Off {
        let msg = "[cpu-affinity] skip pin — __cpu_affinity=off (host offload or override)";
        log::info!("{msg}");
        crate::session_log::append_session_line(msg);
        return;
    }

    // Host weight/KV/Engram offload needs all cores + dual-CCD DDR5 bandwidth.
    // Single-CCD V-Cache pin starves CPU layers and Engram lookups.
    if launch_looks_like_host_offload(args, config) {
        let msg = "[cpu-affinity] skip V-Cache pin — host offload / partial ngl / --ple Engram";
        log::info!("{msg}");
        crate::session_log::append_session_line(msg);
        return;
    }

    let existing_threads = read_thread_count(args, &["-t", "--threads"]);
    let existing_batch = read_thread_count(args, &["-tb", "--threads-batch"]);

    let Some(plan) = plan_affinity(mode, existing_threads) else {
        return;
    };

    remove_flag_pairs(args, &["-t", "--threads"]);
    args.push("--threads".into());
    args.push(plan.threads.to_string());

    // Fully GPU-offloaded launches only execute tiny CPU embedding lookups (`GGML_OP_GET_ROWS`)
    // in `cpuparams_batch`. Default `--threads-batch` to 1 (unless the user explicitly passed
    // `-tb` / `--threads-batch`) so high concurrency (`x64`/`x96`, `n_embd*N >= 262144`) never
    // wakes 15 idle worker threads per decode step, while keeping `--threads` at full V-Cache
    // width for `server_sample_pool` parallel sampling.
    let batch_n = existing_batch
        .map(|n| n.clamp(1, plan.threads))
        .unwrap_or(1);
    remove_flag_pairs(args, &["-tb", "--threads-batch"]);
    args.push("--threads-batch".into());
    args.push(batch_n.to_string());

    // Disable ggml_threadpool busy-polling on full-GPU launches unless the user explicitly
    // configured `--poll` / `--poll-batch` (effective when built with `-DGGML_OPENMP=OFF`).
    let has_poll = args
        .iter()
        .any(|a| a == "--poll" || a.starts_with("--poll="));
    if !has_poll {
        args.push("--poll".into());
        args.push("0".into());
    }
    let has_poll_batch = args
        .iter()
        .any(|a| a == "--poll-batch" || a.starts_with("--poll-batch="));
    if !has_poll_batch {
        args.push("--poll-batch".into());
        args.push("0".into());
    }

    // Pin BOTH decode (`cpuparams`) AND batch/prefill (`cpuparams_batch`) pools so
    // llama.cpp never leaves prefill threads unpinned.
    args.push("--cpu-mask".into());
    args.push(plan.cpu_mask_hex.clone());
    args.push("--cpu-strict".into());
    args.push("1".into());
    args.push("--cpu-mask-batch".into());
    args.push(plan.cpu_mask_hex.clone());
    args.push("--cpu-strict-batch".into());
    args.push("1".into());

    let lps = plan
        .lps
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let msg = format!(
        "[cpu-affinity] {} L3={}MiB mask=0x{} strict=1 threads={} batch={} lps=[{}]",
        plan.label, plan.l3_mib, plan.cpu_mask_hex, plan.threads, batch_n, lps
    );
    log::info!("{msg}");
    crate::session_log::append_session_line(&msg);
}

/// Parse `--cpu-mask` hex from launch args into `(processor_group, 64_bit_group_mask)`.
/// Works for both <=64-LP masks (`group == 0`) and >64-LP single-group masks (`group >= 1`).
pub fn cpu_group_mask_from_args(args: &[String]) -> Option<(u16, u64)> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--cpu-mask" || a == "-C" {
            let hex = args.get(i + 1)?;
            return parse_group_hex_mask(hex);
        }
        if let Some(hex) = a.strip_prefix("--cpu-mask=").or_else(|| a.strip_prefix("-C=")) {
            return parse_group_hex_mask(hex);
        }
        i += 1;
    }
    None
}

fn parse_group_hex_mask(raw: &str) -> Option<(u16, u64)> {
    let s = raw
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .trim_start_matches('0');
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if s.len() <= 16 {
        let mask = u64::from_str_radix(s, 16).ok().filter(|m| *m != 0)?;
        return Some((0, mask));
    }
    // Find which 64-bit group (16 hex nibbles per group) holds all non-zero bits.
    let trailing_zero_nibbles = s.bytes().rev().take_while(|b| *b == b'0').count();
    let group_usize = trailing_zero_nibbles / 16;
    let shift_nibbles = group_usize * 16;
    let hi = &s[..s.len() - shift_nibbles];
    if hi.len() > 16 {
        // Spans multiple processor groups — cannot be represented as one (group, u64).
        return None;
    }
    let group = u16::try_from(group_usize).ok()?;
    let mask = u64::from_str_radix(hi, 16).ok().filter(|m| *m != 0)?;
    Some((group, mask))
}

/// Pin the whole process (all threads) by PID and verify via `GetProcessAffinityMask`.
/// Non-fatal: logs and emits to session log + BOC on success/failure.
pub fn apply_process_affinity(pid: u32, mask: u64) {
    if pid == 0 || mask == 0 {
        return;
    }
    #[cfg(windows)]
    {
        report_affinity_result(pid, mask, set_process_affinity_mask_pid(pid, mask));
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, mask);
    }
}

/// Pin a freshly spawned `Child` directly via its owned OS handle (avoids `OpenProcess`
/// races / access failures) and verify the applied mask via `GetProcessAffinityMask`.
pub fn apply_process_affinity_for_child(child: &std::process::Child, args: &[String]) {
    let Some((group, mask)) = cpu_group_mask_from_args(args) else {
        return;
    };
    let pid = child.id();
    if group > 0 {
        // Win32 SetProcessAffinityMask only operates within a process's single primary group;
        // llama.cpp enforces multi-group masks via per-thread SetThreadGroupAffinity (--cpu-strict 1).
        let msg = format!(
            "[cpu-affinity] multi-group pin pid={pid} group={group} mask=0x{mask:x} delegated to engine --cpu-mask/--cpu-strict"
        );
        log::info!("{msg}");
        crate::session_log::append_session_line(&msg);
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        let handle = child.as_raw_handle() as isize;
        report_affinity_result(pid, mask, set_process_affinity_mask_handle(handle, mask));
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, mask);
    }
}

/// Convenience: read mask from launch argv and apply process affinity by PID (e.g. nsys child).
pub fn apply_process_affinity_from_args(pid: u32, args: &[String]) {
    let Some((group, mask)) = cpu_group_mask_from_args(args) else {
        return;
    };
    if group > 0 {
        let msg = format!(
            "[cpu-affinity] multi-group pin pid={pid} group={group} mask=0x{mask:x} delegated to engine --cpu-mask/--cpu-strict"
        );
        log::info!("{msg}");
        crate::session_log::append_session_line(&msg);
        return;
    }
    apply_process_affinity(pid, mask);
}

#[cfg(windows)]
fn report_affinity_result(pid: u32, req_mask: u64, res: Result<(u64, u64), String>) {
    use crate::output_console::{
        emit_blackwell_output_console_debug_line, emit_blackwell_output_console_engines_line,
        BlackwellOutputConsoleLineStyle,
    };
    match res {
        Ok((verified, sys_mask)) if verified == req_mask => {
            let msg = format!(
                "[cpu-affinity] SetProcessAffinityMask OK pid={pid} mask=0x{verified:x} (sys=0x{sys_mask:x})"
            );
            log::info!("{msg}");
            crate::session_log::append_session_line(&msg);
            emit_blackwell_output_console_debug_line(&msg);
        }
        Ok((verified, sys_mask)) => {
            let msg = format!(
                "[cpu-affinity] SetProcessAffinityMask MISMATCH pid={pid} req=0x{req_mask:x} actual=0x{verified:x} (sys=0x{sys_mask:x})"
            );
            log::warn!("{msg}");
            crate::session_log::append_session_line(&msg);
            emit_blackwell_output_console_engines_line(
                &msg,
                BlackwellOutputConsoleLineStyle::Warning,
            );
            emit_blackwell_output_console_debug_line(&msg);
        }
        Err(e) => {
            let msg = format!(
                "[cpu-affinity] SetProcessAffinityMask FAILED pid={pid} mask=0x{req_mask:x}: {e}"
            );
            log::warn!("{msg}");
            crate::session_log::append_session_line(&msg);
            emit_blackwell_output_console_engines_line(
                &msg,
                BlackwellOutputConsoleLineStyle::Warning,
            );
            emit_blackwell_output_console_debug_line(&msg);
        }
    }
}

#[cfg(windows)]
fn set_process_affinity_mask_handle(handle: isize, mask: u64) -> Result<(u64, u64), String> {
    use windows_sys::Win32::Foundation::GetLastError;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetProcessAffinityMask(h_process: isize, dw_process_affinity_mask: usize) -> i32;
        fn GetProcessAffinityMask(
            h_process: isize,
            lp_process_affinity_mask: *mut usize,
            lp_system_affinity_mask: *mut usize,
        ) -> i32;
    }

    let ok = unsafe { SetProcessAffinityMask(handle, mask as usize) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("SetProcessAffinityMask failed ({err})"));
    }
    let mut proc_mask: usize = 0;
    let mut sys_mask: usize = 0;
    let gok = unsafe { GetProcessAffinityMask(handle, &mut proc_mask, &mut sys_mask) };
    if gok == 0 {
        return Ok((mask, 0));
    }
    Ok((proc_mask as u64, sys_mask as u64))
}

#[cfg(windows)]
fn set_process_affinity_mask_pid(pid: u32, mask: u64) -> Result<(u64, u64), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, FALSE};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION};

    // PROCESS_SET_INFORMATION = 0x0200 — required by SetProcessAffinityMask.
    const PROCESS_SET_INFORMATION: u32 = 0x0200;

    let access = PROCESS_SET_INFORMATION | PROCESS_QUERY_INFORMATION;
    let handle = unsafe { OpenProcess(access, FALSE, pid) };
    // OpenProcess failure is NULL, not INVALID_HANDLE_VALUE.
    if handle.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!("OpenProcess failed ({err})"));
    }
    let res = set_process_affinity_mask_handle(handle as isize, mask);
    unsafe {
        CloseHandle(handle);
    }
    res
}

fn launch_looks_like_host_offload(args: &[String], config: &EngineConfig) -> bool {
    if let Some(v) = config
        .extra_params
        .get("__host_offload")
        .and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_bool().map(|b| b.to_string())))
    {
        let s = v.trim().to_ascii_lowercase();
        if s == "1" || s == "true" || s == "yes" {
            return true;
        }
    }
    if let Some(v) = config.get_param_str("__host_offload") {
        let s = v.trim().to_ascii_lowercase();
        if s == "1" || s == "true" || s == "yes" {
            return true;
        }
    }
    let model_layers = config
        .extra_params
        .get("__n_layers")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .and_then(|n| i32::try_from(n).ok())
        .filter(|&n| n > 0);
    if ngl_is_partial(read_flag_value(args, &["-ngl", "--n-gpu-layers"]), model_layers) {
        return true;
    }
    if let Some(v) = config.extra_params.get("__ngl") {
        let s = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
        if ngl_is_partial(Some(s.as_str()), model_layers) {
            return true;
        }
    }
    // Explicit CPU expert / FFN offload keeps hot layer tensors in host DDR5.
    if read_flag_value(args, &["--n-cpu-moe", "-ncmoe", "--n-cpu-ffn"])
        .and_then(|s| s.trim().parse::<i32>().ok())
        .is_some_and(|n| n > 0)
    {
        return true;
    }
    // --ple attaches a host-resident Engram table (100–200 GB in RAM); single-CCD V-Cache
    // pinning halves DDR5 Infinity Fabric bandwidth and oversubscribes cores on every step.
    if read_flag_value(args, &["--ple"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    false
}

fn ngl_is_partial(raw: Option<&str>, model_layers: Option<i32>) -> bool {
    let Some(s) = raw else {
        return false;
    };
    let Ok(n) = s.trim().parse::<i32>() else {
        return false;
    };
    if let Some(layers) = model_layers {
        (0..layers).contains(&n)
    } else {
        (0..900).contains(&n)
    }
}

fn read_flag_value<'a>(args: &'a [String], flags: &[&str]) -> Option<&'a str> {
    let mut i = 0;
    while i < args.len() {
        if flags.iter().any(|f| args[i] == *f) {
            return args.get(i + 1).map(String::as_str);
        }
        i += 1;
    }
    None
}

fn user_owns_cpu_affinity(args: &[String]) -> bool {
    const FLAGS: &[&str] = &[
        "-C",
        "--cpu-mask",
        "-Cr",
        "--cpu-range",
        "--cpu-strict",
        "-Cb",
        "--cpu-mask-batch",
        "-Crb",
        "--cpu-range-batch",
        "--cpu-strict-batch",
    ];
    args.iter().any(|a| FLAGS.iter().any(|f| a == *f))
}

fn read_thread_count(args: &[String], flags: &[&str]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        if flags.iter().any(|f| args[i] == *f) {
            if let Some(v) = args.get(i + 1) {
                if let Ok(n) = v.parse::<usize>() {
                    return Some(n);
                }
            }
        }
        i += 1;
    }
    None
}

fn remove_flag_pairs(args: &mut Vec<String>, flags: &[&str]) {
    let mut i = 0;
    while i < args.len() {
        if flags.iter().any(|f| args[i] == *f) {
            args.remove(i);
            if i < args.len() && !args[i].starts_with('-') {
                args.remove(i);
            }
            continue;
        }
        i += 1;
    }
}

fn detect_topology() -> CpuTopology {
    #[cfg(windows)]
    {
        match detect_topology_windows() {
            Ok(t) => {
                log_topology(&t);
                t
            }
            Err(e) => {
                log::warn!("[cpu-affinity] topology detect failed: {e}");
                CpuTopology {
                    ccds: Vec::new(),
                    compute_idx: None,
                    vcache_idx: None,
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        CpuTopology {
            ccds: Vec::new(),
            compute_idx: None,
            vcache_idx: None,
        }
    }
}

fn log_topology(t: &CpuTopology) {
    if t.ccds.is_empty() {
        log::info!("[cpu-affinity] topology: no L3 domains");
        return;
    }
    for (i, c) in t.ccds.iter().enumerate() {
        let tag = if Some(i) == t.compute_idx {
            " compute"
        } else if Some(i) == t.vcache_idx {
            " vcache"
        } else if c.has_hybrid_cores {
            " hybrid"
        } else {
            ""
        };
        let hybrid_info = if c.has_hybrid_cores {
            format!(" p_cores={}", c.p_core_physical_lps.len())
        } else {
            String::new()
        };
        log::info!(
            "[cpu-affinity] CCD{i}{tag} grp={} L3={}MiB lps=0x{:x} phys={}{} [{:?}]",
            c.group,
            c.l3_mib(),
            c.lp_mask,
            c.physical_lps.len(),
            hybrid_info,
            c.physical_lps
        );
    }
}

/// Build multi-group, hybrid-aware topology from Windows GLPIE L3 domains and cores (testable).
pub fn topology_from_domains(l3: &[L3DomainRaw], cores: &[CoreInfo]) -> CpuTopology {
    let mut ccds: Vec<CcdInfo> = l3
        .iter()
        .copied()
        .filter(|d| d.mask != 0 && d.l3_bytes > 0)
        .map(|d| build_ccd_info(d, cores))
        .collect();
    ccds.sort_by_key(|a| (a.group, a.lp_mask));

    let (compute_idx, vcache_idx) = classify_asymmetric(&ccds);
    CpuTopology {
        ccds,
        compute_idx,
        vcache_idx,
    }
}

fn build_ccd_info(domain: L3DomainRaw, all_cores: &[CoreInfo]) -> CcdInfo {
    let mut matched: Vec<CcdCore> = Vec::new();
    for core in all_cores {
        if core.group != domain.group {
            continue;
        }
        let overlap = core.mask & domain.mask;
        if overlap == 0 {
            continue;
        }
        let primary_lp = overlap.trailing_zeros();
        if primary_lp < 64 {
            matched.push(CcdCore {
                primary_lp,
                mask: overlap,
                efficiency_class: core.efficiency_class,
            });
        }
    }
    matched.sort_by_key(|c| c.primary_lp);
    matched.dedup_by_key(|c| c.primary_lp);

    let physical_lps = if !matched.is_empty() {
        matched.iter().map(|c| c.primary_lp).collect()
    } else {
        fallback_physical_lps(domain.mask)
    };

    let (has_hybrid_cores, p_core_physical_lps) = if !matched.is_empty() {
        let min_eff = matched.iter().map(|c| c.efficiency_class).min().unwrap_or(0);
        let max_eff = matched.iter().map(|c| c.efficiency_class).max().unwrap_or(0);
        if max_eff > min_eff {
            let p_lps = matched
                .iter()
                .filter(|c| c.efficiency_class == max_eff)
                .map(|c| c.primary_lp)
                .collect();
            (true, p_lps)
        } else {
            (false, Vec::new())
        }
    } else {
        (false, Vec::new())
    };

    CcdInfo {
        group: domain.group,
        lp_mask: domain.mask,
        l3_bytes: domain.l3_bytes,
        physical_lps,
        cores: matched,
        has_hybrid_cores,
        p_core_physical_lps,
    }
}

fn classify_asymmetric(ccds: &[CcdInfo]) -> (Option<usize>, Option<usize>) {
    if ccds.len() != 2 {
        return (None, None);
    }
    let a = ccds[0].l3_bytes;
    let b = ccds[1].l3_bytes;
    if a == b || a == 0 || b == 0 {
        return (None, None);
    }
    if a < b {
        (Some(0), Some(1))
    } else {
        (Some(1), Some(0))
    }
}

fn fallback_physical_lps(ccd_mask: u64) -> Vec<u32> {
    // Fallback when RELATION_PROCESSOR_CORE is absent: every other bit (assume SMT pairs).
    let mut lps = Vec::new();
    let mut bit = 0u32;
    let mut m = ccd_mask;
    while m != 0 {
        if m & 1 != 0 {
            lps.push(bit);
            m >>= 1;
            bit += 1;
            if m & 1 != 0 {
                m >>= 1;
                bit += 1;
            }
            continue;
        }
        m >>= 1;
        bit += 1;
    }
    lps
}

#[cfg(windows)]
fn detect_topology_windows() -> Result<CpuTopology, String> {
    use std::mem;
    use std::ptr;

    #[repr(C)]
    struct Header {
        relationship: u32,
        size: u32,
    }

    const RELATION_PROCESSOR_CORE: u32 = 0;
    const RELATION_CACHE: u32 = 2;
    const RELATION_ALL: u32 = 0xffff;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalProcessorInformationEx(
            relationship_type: u32,
            buffer: *mut u8,
            return_length: *mut u32,
        ) -> i32;
        fn GetLastError() -> u32;
    }

    unsafe {
        let mut len: u32 = 0;
        let _ = GetLogicalProcessorInformationEx(RELATION_ALL, ptr::null_mut(), &mut len);
        if len == 0 {
            return Err(format!(
                "GetLogicalProcessorInformationEx size query failed ({})",
                GetLastError()
            ));
        }
        let mut buf = vec![0u8; len as usize];
        let ok = GetLogicalProcessorInformationEx(RELATION_ALL, buf.as_mut_ptr(), &mut len);
        if ok == 0 {
            return Err(format!(
                "GetLogicalProcessorInformationEx failed ({})",
                GetLastError()
            ));
        }

        const GROUP_AFFINITY_SIZE: usize = 16; // Mask: u64 (8) + Group: u16 (2) + Reserved: [u16; 3] (6)
        let mut l3: Vec<L3DomainRaw> = Vec::new();
        let mut cores: Vec<CoreInfo> = Vec::new();

        let mut offset = 0usize;
        let end = len as usize;
        while offset + mem::size_of::<Header>() <= end {
            let hdr = &*(buf.as_ptr().add(offset) as *const Header);
            let size = hdr.size as usize;
            if size < mem::size_of::<Header>() || offset + size > end {
                break;
            }
            let body = offset + mem::size_of::<Header>();
            let rec_end = offset + size;

            match hdr.relationship {
                RELATION_PROCESSOR_CORE
                    // PROCESSOR_RELATIONSHIP: Flags@0 EfficiencyClass@1 Reserved[20] GroupCount@22
                    // GROUP_AFFINITY[] @24 (16 bytes each: Mask@0 u64, Group@8 u16)
                    if body + 24 <= rec_end => {
                        let efficiency_class = buf[body + 1];
                        let raw_gc = u16::from_le_bytes([buf[body + 22], buf[body + 23]]);
                        let group_count = if raw_gc == 0 { 1usize } else { usize::from(raw_gc) };
                        for g in 0..group_count {
                            let ga = body + 24 + g * GROUP_AFFINITY_SIZE;
                            if ga + GROUP_AFFINITY_SIZE > rec_end {
                                break;
                            }
                            let mask = u64::from_le_bytes(buf[ga..ga + 8].try_into().unwrap());
                            let group = u16::from_le_bytes([buf[ga + 8], buf[ga + 9]]);
                            if mask != 0 {
                                cores.push(CoreInfo {
                                    group,
                                    mask,
                                    efficiency_class,
                                });
                            }
                        }
                    }
                RELATION_CACHE
                    // CACHE_RELATIONSHIP:
                    // Level@0 Assoc@1 Line@2 Size@4 Type@8 Reserved[18] GroupCount@30 GA[]@32
                    // Note: Windows 10 leaves GroupCount == 0 to mean 1 GROUP_AFFINITY at @32.
                    if body + 32 <= rec_end => {
                        let level = buf[body];
                        if level == 3 {
                            let cache_size = u32::from_le_bytes(
                                buf[body + 4..body + 8].try_into().unwrap(),
                            ) as u64;
                            let raw_gc = u16::from_le_bytes([buf[body + 30], buf[body + 31]]);
                            let group_count = if raw_gc == 0 { 1usize } else { usize::from(raw_gc) };
                            if cache_size > 0 {
                                for g in 0..group_count {
                                    let ga = body + 32 + g * GROUP_AFFINITY_SIZE;
                                    if ga + GROUP_AFFINITY_SIZE > rec_end {
                                        break;
                                    }
                                    let mask =
                                        u64::from_le_bytes(buf[ga..ga + 8].try_into().unwrap());
                                    let group = u16::from_le_bytes([buf[ga + 8], buf[ga + 9]]);
                                    if mask != 0 {
                                        // Merge duplicate L3 entries keyed by (group, mask).
                                        if let Some(slot) = l3
                                            .iter_mut()
                                            .find(|d| d.group == group && d.mask == mask)
                                        {
                                            slot.l3_bytes = slot.l3_bytes.max(cache_size);
                                        } else {
                                            l3.push(L3DomainRaw {
                                                group,
                                                mask,
                                                l3_bytes: cache_size,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                _ => {}
            }
            offset += size;
        }

        Ok(topology_from_domains(&l3, &cores))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn is_asymmetric_x3d(t: &CpuTopology) -> bool {
        t.compute_idx.is_some() && t.vcache_idx.is_some()
    }

    /// Build single-group uniform topology from L3 masks + physical-core LP masks.
    fn topology_from_l3_and_cores(l3: &[(u64, u64)], core_masks: &[u64]) -> CpuTopology {
        let domains: Vec<L3DomainRaw> = l3
            .iter()
            .copied()
            .map(|(mask, l3_bytes)| L3DomainRaw {
                group: 0,
                mask,
                l3_bytes,
            })
            .collect();
        let cores: Vec<CoreInfo> = core_masks
            .iter()
            .copied()
            .map(|mask| CoreInfo {
                group: 0,
                mask,
                efficiency_class: 0,
            })
            .collect();
        topology_from_domains(&domains, &cores)
    }

    fn x3d_topo() -> CpuTopology {
        // 9950X3D-shaped: LP0-15 vcache 96MiB, LP16-31 compute 32MiB, SMT pairs.
        let mut cores = Vec::new();
        for i in 0..16u32 {
            cores.push(0b11u64 << (i * 2));
        }
        topology_from_l3_and_cores(
            &[
                (0x0000_ffff, 96 * 1024 * 1024),
                (0xffff_0000, 32 * 1024 * 1024),
            ],
            &cores,
        )
    }

    #[test]
    fn classifies_compute_and_vcache() {
        let t = x3d_topo();
        assert!(is_asymmetric_x3d(&t));
        let c = t.ccd(t.compute_idx.unwrap()).unwrap();
        let v = t.ccd(t.vcache_idx.unwrap()).unwrap();
        assert_eq!(c.l3_mib(), 32);
        assert_eq!(v.l3_mib(), 96);
        assert_eq!(c.physical_lps, vec![16, 18, 20, 22, 24, 26, 28, 30]);
        assert_eq!(v.physical_lps, vec![0, 2, 4, 6, 8, 10, 12, 14]);
    }

    #[test]
    fn auto_plan_is_vcache_high_half_smt_ff00() {
        let t = x3d_topo();
        let plan = plan_affinity_with(&t, AffinityMode::Auto, None).expect("plan");
        assert_eq!(plan.threads, 8);
        assert_eq!(plan.cpu_mask_hex, "ff00");
        assert_eq!(plan.lps, vec![8, 9, 10, 11, 12, 13, 14, 15]);
        assert_eq!(plan.l3_mib, 96);
        assert!(plan.label.contains("vcache"));
    }

    #[test]
    fn low_thread_hint_high_half_smt() {
        let t = x3d_topo();
        let plan = plan_affinity_with(&t, AffinityMode::Auto, Some(4)).expect("plan");
        assert_eq!(plan.threads, 4);
        assert_eq!(plan.cpu_mask_hex, "f000"); // LPs 12-15
        assert_eq!(plan.lps, vec![12, 13, 14, 15]);
    }

    #[test]
    fn high_thread_hint_capped_ff00() {
        let t = x3d_topo();
        let plan = plan_affinity_with(&t, AffinityMode::Auto, Some(32)).expect("plan");
        assert_eq!(plan.threads, 8);
        assert_eq!(plan.cpu_mask_hex, "ff00");
    }

    #[test]
    fn compute_mode_high_half_of_freq_ccd() {
        let t = x3d_topo();
        let plan = plan_affinity_with(&t, AffinityMode::Compute, None).expect("plan");
        assert_eq!(plan.cpu_mask_hex, "ff000000"); // LPs 24-31
        assert_eq!(plan.l3_mib, 32);
    }

    #[test]
    fn single_ccd_7800x3d_pins_8t_and_16t() {
        // 7800X3D-shaped: single 96MiB L3 domain, 8C/16T (LP0-15).
        let cores = (0..8u32).map(|i| 0b11u64 << (i * 2)).collect::<Vec<_>>();
        let t = topology_from_l3_and_cores(&[(0xffff, 96 * 1024 * 1024)], &cores);
        assert!(!is_asymmetric_x3d(&t));
        let p8 = plan_affinity_with(&t, AffinityMode::Auto, None).expect("8T plan on single CCD");
        assert_eq!(p8.threads, 8);
        assert_eq!(p8.cpu_mask_hex, "ff00"); // high half LP 8-15
        assert_eq!(p8.label, "ccd0(auto)");
        let p16 = plan_affinity_with(&t, AffinityMode::Vcache16, None).expect("16T plan on single CCD");
        assert_eq!(p16.threads, 16);
        assert_eq!(p16.cpu_mask_hex, "ffff"); // all LP 0-15
        assert_eq!(p16.label, "ccd0-16");
    }

    #[test]
    fn symmetric_dual_ccd_not_asymmetric() {
        let cores = (0..16u32).map(|i| 0b11u64 << (i * 2)).collect::<Vec<_>>();
        let t = topology_from_l3_and_cores(
            &[
                (0x0000_ffff, 32 * 1024 * 1024),
                (0xffff_0000, 32 * 1024 * 1024),
            ],
            &cores,
        );
        assert!(!is_asymmetric_x3d(&t));
        assert!(plan_affinity_with(&t, AffinityMode::Auto, None).is_none());
    }

    #[test]
    fn vcache16_plan_uses_full_vcache_ccd_ffff() {
        let t = x3d_topo();
        let plan = plan_affinity_with(&t, AffinityMode::Vcache16, None).expect("plan");
        assert_eq!(plan.threads, 16);
        assert_eq!(plan.cpu_mask_hex, "ffff");
        assert_eq!(plan.lps, (0..16).collect::<Vec<u32>>());
        assert_eq!(plan.l3_mib, 96);
        assert_eq!(plan.label, "vcache16");
    }

    #[test]
    fn user_mask_skips_inject_but_parses() {
        let args = vec!["--cpu-mask".into(), "ff00".into(), "--threads".into(), "8".into()];
        assert!(user_owns_cpu_affinity(&args));
        assert_eq!(cpu_group_mask_from_args(&args), Some((0, 0xff00)));
        let eq_args = vec!["--cpu-mask=0xffff".into()];
        assert_eq!(cpu_group_mask_from_args(&eq_args), Some((0, 0xffff)));
    }

    #[test]
    fn mode_parse() {
        assert_eq!(AffinityMode::parse("AUTO"), AffinityMode::Auto);
        assert_eq!(AffinityMode::parse("off"), AffinityMode::Off);
        assert_eq!(AffinityMode::parse("compute"), AffinityMode::Compute);
        assert_eq!(AffinityMode::parse("vcache"), AffinityMode::Vcache);
        assert_eq!(AffinityMode::parse("vcache16"), AffinityMode::Vcache16);
    }

    #[test]
    fn mode_from_extra_params() {
        let mut extra = HashMap::new();
        extra.insert(
            "__cpu_affinity".into(),
            serde_json::Value::String("off".into()),
        );
        let cfg = EngineConfig {
            alias: String::new(),
            model_path: String::new(),
            port: 0,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: extra,
        };
        assert_eq!(affinity_mode_from_config(&cfg), AffinityMode::Off);
    }

    #[test]
    fn live_windows_topology_smoke() {
        let t = topology();
        if t.ccds.len() < 2 {
            return;
        }
        assert!(
            is_asymmetric_x3d(t),
            "two L3 domains should classify compute/vcache: {:?}",
            t.ccds.iter().map(|c| c.l3_mib()).collect::<Vec<_>>()
        );
        let plan = plan_affinity(AffinityMode::Auto, None).expect("auto plan on X3D host");
        assert_eq!(plan.threads, plan.lps.len().min(DEFAULT_AFFINITY_THREADS));
        assert!(!plan.cpu_mask_hex.is_empty());
        // Measured best on this class: vcache high-half.
        assert!(plan.label.contains("vcache"), "auto should pick vcache: {}", plan.label);

        let mut args = vec![
            "-m".into(),
            "x.gguf".into(),
            "--threads".into(),
            "32".into(),
        ];
        let cfg = EngineConfig {
            alias: String::new(),
            model_path: String::new(),
            port: 0,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: HashMap::new(),
        };
        apply_to_launch_args(&mut args, &cfg);
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--cpu-mask" && w[1] == "ff00"),
            "expected mask ff00: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--cpu-strict" && w[1] == "1"),
            "expected cpu-strict 1: {args:?}"
        );
        assert_eq!(
            args.windows(2).any(|w| w[0] == "--threads" && w[1] == "8"),
            true,
            "expected threads capped to 8: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--threads-batch" && w[1] == "1"),
            "expected full-GPU default --threads-batch 1: {args:?}"
        );
        assert!(
            args.windows(2).any(|w| w[0] == "--poll" && w[1] == "0"),
            "expected full-GPU default --poll 0: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--poll-batch" && w[1] == "0"),
            "expected full-GPU default --poll-batch 0: {args:?}"
        );

        // Explicit user `--threads-batch` and `--poll` overrides are preserved.
        let mut custom = vec![
            "-m".into(),
            "x.gguf".into(),
            "--threads-batch".into(),
            "4".into(),
            "--poll".into(),
            "25".into(),
        ];
        apply_to_launch_args(&mut custom, &cfg);
        assert!(
            custom
                .windows(2)
                .any(|w| w[0] == "--threads-batch" && w[1] == "4"),
            "expected explicit --threads-batch 4 preserved: {custom:?}"
        );
        assert!(
            custom.windows(2).any(|w| w[0] == "--poll" && w[1] == "25"),
            "expected explicit --poll 25 preserved: {custom:?}"
        );
    }

    #[test]
    fn intel_hybrid_14900k_pins_p_cores_not_e_cores() {
        // 14900K-shaped: 8P/16T (LP 0..15, eff=1) + 16E/16T (LP 16..31, eff=0), 1 shared 36MiB L3.
        let mut cores = Vec::new();
        for p in 0..8u32 {
            cores.push(CoreInfo {
                group: 0,
                mask: 0b11u64 << (p * 2),
                efficiency_class: 1,
            });
        }
        for e in 0..16u32 {
            cores.push(CoreInfo {
                group: 0,
                mask: 1u64 << (16 + e),
                efficiency_class: 0,
            });
        }
        let topo = topology_from_domains(
            &[L3DomainRaw {
                group: 0,
                mask: 0xffff_ffff,
                l3_bytes: 36 * 1024 * 1024,
            }],
            &cores,
        );
        assert!(topo.ccds[0].has_hybrid_cores);
        assert_eq!(topo.ccds[0].p_core_physical_lps, vec![0, 2, 4, 6, 8, 10, 12, 14]);

        let p8 = plan_affinity_with(&topo, AffinityMode::Auto, None).expect("8T P-core plan");
        assert_eq!(p8.threads, 8);
        assert_eq!(p8.cpu_mask_hex, "ff00"); // high-half P-cores LP 8-15, never E-cores 16-31
        assert_eq!(p8.lps, vec![8, 9, 10, 11, 12, 13, 14, 15]);
        assert_eq!(p8.label, "p-cores(auto)");

        let p16 = plan_affinity_with(&topo, AffinityMode::Vcache16, None).expect("16T P-core plan");
        assert_eq!(p16.threads, 16);
        assert_eq!(p16.cpu_mask_hex, "ffff"); // all 8 P-cores (LP 0-15)
        assert_eq!(p16.label, "p-cores-16");
    }

    #[test]
    fn intel_core_ultra_non_ht_p_cores() {
        // Core Ultra 285K-shaped: 8P/8T non-HT (LP 0..7, eff=1) + 16E/16T (LP 8..23, eff=0).
        let mut cores = Vec::new();
        for p in 0..8u32 {
            cores.push(CoreInfo {
                group: 0,
                mask: 1u64 << p,
                efficiency_class: 1,
            });
        }
        for e in 0..16u32 {
            cores.push(CoreInfo {
                group: 0,
                mask: 1u64 << (8 + e),
                efficiency_class: 0,
            });
        }
        let topo = topology_from_domains(
            &[L3DomainRaw {
                group: 0,
                mask: 0x00ff_ffff,
                l3_bytes: 36 * 1024 * 1024,
            }],
            &cores,
        );
        let plan = plan_affinity_with(&topo, AffinityMode::Auto, None).expect("non-HT P-core plan");
        assert_eq!(plan.threads, 8);
        assert_eq!(plan.cpu_mask_hex, "ff");
        assert_eq!(plan.lps, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn multi_group_over_64_lps_preserves_distinct_groups_and_mask_roundtrip() {
        // 128-LP host across 2 Windows processor groups (4 CCDs per group, 8C/16T per CCD).
        let mut l3 = Vec::new();
        let mut cores = Vec::new();
        for group in 0..2u16 {
            for ccd in 0..4u32 {
                l3.push(L3DomainRaw {
                    group,
                    mask: 0xffffu64 << (ccd * 16),
                    l3_bytes: 32 * 1024 * 1024,
                });
            }
            for c in 0..32u32 {
                cores.push(CoreInfo {
                    group,
                    mask: 0b11u64 << (c * 2),
                    efficiency_class: 0,
                });
            }
        }
        let topo = topology_from_domains(&l3, &cores);
        assert_eq!(topo.ccds.iter().map(|c| c.group).max(), Some(1));
        assert_eq!(topo.ccds.len(), 8);
        assert_eq!(topo.ccds[0].group, 0);
        assert_eq!(topo.ccds[4].group, 1);
        assert_eq!(topo.ccds[4].lp_mask, 0xffff);
        assert!(plan_affinity_with(&topo, AffinityMode::Auto, None).is_none());

        // Asymmetric domain located in group 1 emits global shifted mask & global LP indices.
        let mut g1_cores = Vec::new();
        for c in 0..8u32 {
            g1_cores.push(CoreInfo {
                group: 0,
                mask: 0b11u64 << (c * 2),
                efficiency_class: 0,
            });
            g1_cores.push(CoreInfo {
                group: 1,
                mask: 0b11u64 << (c * 2),
                efficiency_class: 0,
            });
        }
        let asym_g1 = topology_from_domains(
            &[
                L3DomainRaw {
                    group: 0,
                    mask: 0xffff,
                    l3_bytes: 32 * 1024 * 1024,
                },
                L3DomainRaw {
                    group: 1,
                    mask: 0xffff,
                    l3_bytes: 96 * 1024 * 1024,
                },
            ],
            &g1_cores,
        );
        let plan = plan_affinity_with(&asym_g1, AffinityMode::Auto, None).expect("group-1 plan");
        assert_eq!(plan.lps, vec![72, 73, 74, 75, 76, 77, 78, 79]);
        assert_eq!(plan.cpu_mask_hex, "ff000000000000000000");

        let args = vec!["--cpu-mask".into(), plan.cpu_mask_hex.clone()];
        assert_eq!(cpu_group_mask_from_args(&args), Some((1, 0xff00)));
    }

    #[test]
    fn host_offload_detects_ple_engram_flag() {
        let cfg = EngineConfig {
            alias: String::new(),
            model_path: String::new(),
            port: 0,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: HashMap::new(),
        };
        let without_ple = vec!["-m".into(), "model.gguf".into(), "--parallel".into(), "8".into()];
        assert!(!launch_looks_like_host_offload(&without_ple, &cfg));

        let with_ple = vec![
            "-m".into(),
            "model.gguf".into(),
            "--ple".into(),
            "engram-Q8_0.gguf".into(),
        ];
        assert!(launch_looks_like_host_offload(&with_ple, &cfg));

        // Numeric -ngl >= model_layers (e.g. -ngl 99 on a 42-layer model) is full GPU, not partial.
        let mut cfg_42 = cfg.clone();
        cfg_42.extra_params.insert("__n_layers".into(), serde_json::json!(42));
        let full_99 = vec!["-m".into(), "model.gguf".into(), "-ngl".into(), "99".into()];
        assert!(!launch_looks_like_host_offload(&full_99, &cfg_42));

        let partial_20 = vec!["-m".into(), "model.gguf".into(), "-ngl".into(), "20".into()];
        assert!(launch_looks_like_host_offload(&partial_20, &cfg_42));

        // Without __n_layers metadata, keep conservative fallback (< 900 treated as partial).
        assert!(launch_looks_like_host_offload(&full_99, &cfg));

        // Explicit --n-cpu-moe > 0 is host offload.
        let cpu_moe = vec!["-m".into(), "model.gguf".into(), "--n-cpu-moe".into(), "8".into()];
        assert!(launch_looks_like_host_offload(&cpu_moe, &cfg_42));
    }

    #[test]
    fn split_ccd_masks_on_x3d_and_absent_on_single_ccd() {
        let t = x3d_topo();
        assert!(has_asymmetric_dual_ccd_with(&t));
        let m16 = split_ccd_masks_with(&t, AffinityMode::Vcache16, None).expect("vcache16 split");
        assert_eq!(m16.main_mask_hex, "ffff");
        assert_eq!(m16.http_mask_hex, "ffff0000");

        let m8 = split_ccd_masks_with(&t, AffinityMode::Auto, None).expect("auto 8t split");
        assert_eq!(m8.main_mask_hex, "ff00");
        assert_eq!(m8.http_mask_hex, "ffff0000");

        assert!(split_ccd_masks_with(&t, AffinityMode::Off, None).is_none());

        // Single-CCD 7800X3D should never activate split-CCD.
        let cores = (0..8u32).map(|i| 0b11u64 << (i * 2)).collect::<Vec<_>>();
        let single = topology_from_l3_and_cores(&[(0xffff, 96 * 1024 * 1024)], &cores);
        assert!(!has_asymmetric_dual_ccd_with(&single));
        assert!(split_ccd_masks_with(&single, AffinityMode::Vcache16, None).is_none());
    }
}
