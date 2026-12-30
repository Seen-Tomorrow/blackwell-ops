//! Host runtime policy — not a provider template.
//!
//! `{config_dir}/runtime_settings.json`. Session log applies immediately.
//! CPU affinity applies on the next llama launch (running engines keep their mask).

use serde::{Deserialize, Serialize};

use crate::cpu_topology::AffinityMode;

const FILE_NAME: &str = "runtime_settings.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeSettings {
    /// File capture under `config/logs/sessions`. Env `BLACKWELL_SESSION_LOG` still wins.
    #[serde(default = "default_true")]
    pub session_log: bool,
    /// `auto` = V-Cache pin. `off` = do not inject `--cpu-mask` / `--threads`.
    #[serde(default = "default_affinity")]
    pub cpu_affinity: String,
    /// On asymmetric dual-CCD X3D CPUs, pin llama-server main + sampler threads to the V-Cache CCD
    /// (`LLAMA_SERVER_MAIN_CPU_MASK`) and offload HTTP/SSE workers to the compute CCD
    /// (`LLAMA_SERVER_HTTP_CPU_MASK`) instead of restricting the whole process mask. Default true.
    #[serde(default = "default_true")]
    pub cpu_http_split_ccd: bool,
    /// Enable SSE2 read-only fast CPU sampling (`LLAMA_FAST_CPU_SAMPLING=0` when false).
    /// Eliminates the 3 MB/slot `cur[n_vocab]` buffer write on 248K-vocab models. Default true.
    #[serde(default = "default_true")]
    pub cpu_fast_sampling: bool,
    /// Allow patched ggml-master to allocate >= 64 MiB host CPU buffers with 2 MiB
    /// Windows large pages when `SeLockMemoryPrivilege` is held. `false` sets
    /// `GGML_NO_LARGE_PAGES=1` on spawned engines.
    #[serde(default = "default_true")]
    pub large_pages: bool,
    /// Persist per-model hot-expert routing profiles (`MCP1`) and bulk-DMA pre-warm
    /// VRAM MoE cache slots on boot. `false` sets `LLAMA_MOE_CACHE_PREWARM=0`.
    #[serde(default = "default_true")]
    pub moe_cache_prewarm: bool,
    /// Async Direct-I/O NVMe cross-layer prefetch mode (`auto` | `on` | `off`).
    #[serde(default = "default_prefetch")]
    pub moe_cache_prefetch: String,
    /// Set `GGML_CUDA_GRAPH_DEBUG=1` on spawned engines to log CUDA graph capture/disable reasons.
    #[serde(default)]
    pub cuda_graph_debug: bool,
    /// Enable Programmatic Dependent Launch (`GGML_CUDA_PDL`). `false` sets `GGML_CUDA_PDL=0` for A/B testing.
    #[serde(default = "default_true")]
    pub cuda_pdl: bool,
    /// Enable CUDA Peer-to-Peer (`GGML_CUDA_P2P=1`) for direct GPU↔GPU transfers (requires TCC / P2P-capable topology).
    #[serde(default)]
    pub cuda_p2p: bool,
    /// Enable Blackwell sm_120a prefill fast-path (`GGML_CUDA_BLACKWELL_FAST=1`). Opt-in; requires patched engine + sm_120a GPU.
    #[serde(default)]
    pub cuda_blackwell_fast: bool,
    /// P2P AllReduce chunked-kernel ring depth (`GGML_CUDA_AR_P2P_SLOTS`: 2 | 16 | 32 | 64). Default 2 (L2-resident).
    #[serde(default = "default_ar_p2p_slots")]
    pub cuda_ar_p2p_slots: u32,
    /// P2P AllReduce chunked-kernel block count (`GGML_CUDA_AR_P2P_BLOCKS`: 0=auto(8) | 1 | 2 | 4 | 8). Default 0 (auto = 8).
    #[serde(default)]
    pub cuda_ar_p2p_blocks: u32,
    /// P2P AllReduce local-VRAM arrival poll sleep in ns (`GGML_CUDA_AR_P2P_SPIN_NS`: 0 | 20 | 100). Default 20.
    #[serde(default = "default_ar_p2p_spin_ns")]
    pub cuda_ar_p2p_spin_ns: u32,
    /// Capture entire 2-GPU tensor-split decode pass + P2P AllReduces as 1 CUDA graph per GPU (`GGML_CUDA_AR_GRAPH=0` when false). Default true.
    #[serde(default = "default_true")]
    pub cuda_ar_graph: bool,
    /// Minimum batch N for Blackwell fast-path GEMM / MoE (`GGML_CUDA_BLACKWELL_FAST_MIN_N`: 16 | 24 | 32 | 64). Default 64.
    #[serde(default = "default_bw_min_n")]
    pub cuda_bw_min_n: u32,
    /// Enable Blackwell MXFP8 MoE grouped-GEMM (`GGML_CUDA_BLACKWELL_FAST_MOE=0` when false). Default true.
    #[serde(default = "default_true")]
    pub cuda_bw_moe: bool,
    /// Enable Blackwell MXFP8 FlashAttention (`GGML_CUDA_BLACKWELL_FAST_FATTN=0` when false). Default true.
    #[serde(default = "default_true")]
    pub cuda_bw_fattn: bool,
    /// Blackwell dense weight repack policy (`cache` | `stream` | `async`).
    /// `cache` (default): persistent MXFP8 VRAM cache up to floor; `stream`: 0 GiB on-the-fly;
    /// `async`: 0 GiB on-the-fly overlapped on a side CUDA stream.
    #[serde(default = "default_bw_repack")]
    pub cuda_bw_repack: String,
    /// Blackwell dense quantized-GEMM Tensor Core format (`mxfp8` | `nvfp4` | `nvfp4_full`).
    /// `mxfp8` (default): lossless-grade 1.2 PFLOPS FP8; `nvfp4`: hybrid 2.4 PFLOPS FP4 with
    /// `lm_head` + `ffn_down` kept on MXFP8 (~33% smaller cache); `nvfp4_full`: all transformer
    /// dense matmuls in 2.4 PFLOPS NVFP4 (`lm_head` MXFP8, -45% repack cache).
    #[serde(default = "default_bw_quant_mode")]
    pub cuda_bw_quant_mode: String,
    /// Enable vectorized Blackwell hyper-connection sidecar (`GGML_CUDA_BW_HC=0` when false). Default true.
    #[serde(default = "default_true")]
    pub cuda_bw_hc: bool,
    /// Enable 64-aligned QSA top-k row compaction sidecar (`GGML_CUDA_BW_TOPK_COMPACT=0` when false). Default true.
    #[serde(default = "default_true")]
    pub cuda_bw_topk: bool,
    /// Enable M-padded MXFP8 cuBLASLt for non-32-aligned dense matrices (`GGML_CUDA_BW_MM_MPAD=0` when false). Default true.
    #[serde(default = "default_true")]
    pub cuda_bw_mpad: bool,
    /// Opt-in CUDA persisting L2 cache window in MiB (`GGML_CUDA_L2_PERSIST_MB`: 0=OFF | 16 | 32 | 48 | 64).
    /// Clamped to GPU hardware cap (80 MiB RTX PRO 6000 / 60 MiB RTX 5090). Default 0 (OFF).
    #[serde(default)]
    pub cuda_bw_l2_persist_mb: u32,
}

fn default_true() -> bool {
    true
}

fn default_bw_repack() -> String {
    "cache".to_string()
}

fn default_bw_quant_mode() -> String {
    "mxfp8".to_string()
}

fn default_affinity() -> String {
    "auto".to_string()
}

fn default_prefetch() -> String {
    "auto".to_string()
}

fn default_ar_p2p_slots() -> u32 {
    2
}

fn default_ar_p2p_spin_ns() -> u32 {
    20
}

fn default_bw_min_n() -> u32 {
    64
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            session_log: true,
            cpu_affinity: default_affinity(),
            cpu_http_split_ccd: true,
            cpu_fast_sampling: true,
            large_pages: true,
            moe_cache_prewarm: true,
            moe_cache_prefetch: default_prefetch(),
            cuda_graph_debug: false,
            cuda_pdl: true,
            cuda_p2p: false,
            cuda_blackwell_fast: false,
            cuda_ar_p2p_slots: default_ar_p2p_slots(),
            cuda_ar_p2p_blocks: 0,
            cuda_ar_p2p_spin_ns: default_ar_p2p_spin_ns(),
            cuda_ar_graph: true,
            cuda_bw_min_n: default_bw_min_n(),
            cuda_bw_moe: true,
            cuda_bw_fattn: true,
            cuda_bw_repack: default_bw_repack(),
            cuda_bw_quant_mode: default_bw_quant_mode(),
            cuda_bw_hc: true,
            cuda_bw_topk: true,
            cuda_bw_mpad: true,
            cuda_bw_l2_persist_mb: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeSettingsStatus {
    pub session_log: bool,
    pub session_log_active: bool,
    /// `Some` when `BLACKWELL_SESSION_LOG` forces on (`true`) or off (`false`).
    pub session_log_env: Option<bool>,
    pub session_dir: Option<String>,
    pub cpu_affinity: String,
    pub cpu_http_split_ccd: bool,
    pub cpu_has_dual_ccd: bool,
    pub cpu_fast_sampling: bool,
    pub large_pages: bool,
    /// True when the current Windows account token holds `SeLockMemoryPrivilege`.
    pub large_pages_privilege: bool,
    pub moe_cache_prewarm: bool,
    pub moe_cache_prefetch: String,
    pub cuda_graph_debug: bool,
    pub cuda_pdl: bool,
    pub cuda_p2p: bool,
    pub cuda_blackwell_fast: bool,
    pub cuda_ar_p2p_slots: u32,
    pub cuda_ar_p2p_blocks: u32,
    pub cuda_ar_p2p_spin_ns: u32,
    pub cuda_ar_graph: bool,
    pub cuda_bw_min_n: u32,
    pub cuda_bw_moe: bool,
    pub cuda_bw_fattn: bool,
    pub cuda_bw_repack: String,
    pub cuda_bw_quant_mode: String,
    pub cuda_bw_hc: bool,
    pub cuda_bw_topk: bool,
    pub cuda_bw_mpad: bool,
    pub cuda_bw_l2_persist_mb: u32,
}

fn settings_path() -> std::path::PathBuf {
    crate::config::config_dir().join(FILE_NAME)
}

pub fn normalize_affinity(raw: &str) -> String {
    match AffinityMode::parse(raw) {
        AffinityMode::Off => "off".to_string(),
        AffinityMode::Vcache16 => "vcache16".to_string(),
        _ => "auto".to_string(),
    }
}

pub fn affinity_mode() -> AffinityMode {
    AffinityMode::parse(&normalize_affinity(&load().cpu_affinity))
}

pub fn normalize_prefetch(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "1" | "true" => "on".to_string(),
        "off" | "0" | "false" => "off".to_string(),
        _ => "auto".to_string(),
    }
}

pub fn normalize_ar_p2p_slots(raw: u32) -> u32 {
    match raw {
        2 | 16 | 32 | 64 => raw,
        _ => default_ar_p2p_slots(),
    }
}

pub fn normalize_ar_p2p_blocks(raw: u32) -> u32 {
    match raw {
        0 | 1 | 2 | 4 | 8 => raw,
        _ => 0,
    }
}

pub fn normalize_ar_p2p_spin_ns(raw: u32) -> u32 {
    match raw {
        0 | 20 | 100 => raw,
        _ => default_ar_p2p_spin_ns(),
    }
}

pub fn normalize_bw_min_n(raw: u32) -> u32 {
    match raw {
        16 | 24 | 32 | 64 => raw,
        _ => default_bw_min_n(),
    }
}

pub fn normalize_bw_repack(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stream" | "0" | "off" => "stream".to_string(),
        "async" | "overlap" => "async".to_string(),
        _ => default_bw_repack(),
    }
}

pub fn normalize_bw_quant_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "nvfp4" | "3" => "nvfp4".to_string(),
        "nvfp4_full" | "nvfp4_max" | "4" => "nvfp4_full".to_string(),
        _ => default_bw_quant_mode(),
    }
}

pub fn normalize_bw_l2_persist_mb(raw: u32) -> u32 {
    match raw {
        0 | 16 | 32 | 48 | 64 => raw,
        _ => 0,
    }
}

pub fn load() -> RuntimeSettings {
    let path = settings_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return RuntimeSettings::default();
    };
    match serde_json::from_str::<RuntimeSettings>(&text) {
        Ok(mut s) => {
            s.cpu_affinity = normalize_affinity(&s.cpu_affinity);
            s.moe_cache_prefetch = normalize_prefetch(&s.moe_cache_prefetch);
            s.cuda_ar_p2p_slots = normalize_ar_p2p_slots(s.cuda_ar_p2p_slots);
            s.cuda_ar_p2p_blocks = normalize_ar_p2p_blocks(s.cuda_ar_p2p_blocks);
            s.cuda_ar_p2p_spin_ns = normalize_ar_p2p_spin_ns(s.cuda_ar_p2p_spin_ns);
            s.cuda_bw_min_n = normalize_bw_min_n(s.cuda_bw_min_n);
            s.cuda_bw_repack = normalize_bw_repack(&s.cuda_bw_repack);
            s.cuda_bw_quant_mode = normalize_bw_quant_mode(&s.cuda_bw_quant_mode);
            s.cuda_bw_l2_persist_mb = normalize_bw_l2_persist_mb(s.cuda_bw_l2_persist_mb);
            s
        }
        Err(e) => {
            log::warn!("[runtime] bad {}: {e} — using defaults", path.display());
            RuntimeSettings::default()
        }
    }
}

pub fn save(settings: &RuntimeSettings) -> Result<(), String> {
    let mut stored = settings.clone();
    stored.cpu_affinity = normalize_affinity(&stored.cpu_affinity);
    stored.moe_cache_prefetch = normalize_prefetch(&stored.moe_cache_prefetch);
    stored.cuda_ar_p2p_slots = normalize_ar_p2p_slots(stored.cuda_ar_p2p_slots);
    stored.cuda_ar_p2p_blocks = normalize_ar_p2p_blocks(stored.cuda_ar_p2p_blocks);
    stored.cuda_ar_p2p_spin_ns = normalize_ar_p2p_spin_ns(stored.cuda_ar_p2p_spin_ns);
    stored.cuda_bw_min_n = normalize_bw_min_n(stored.cuda_bw_min_n);
    stored.cuda_bw_repack = normalize_bw_repack(&stored.cuda_bw_repack);
    stored.cuda_bw_quant_mode = normalize_bw_quant_mode(&stored.cuda_bw_quant_mode);
    stored.cuda_bw_l2_persist_mb = normalize_bw_l2_persist_mb(stored.cuda_bw_l2_persist_mb);
    crate::fs_util::write_json_atomic(&settings_path(), &stored)
        .map_err(|e| format!("runtime settings write: {e}"))
}

pub fn affinity_bypassed() -> bool {
    normalize_affinity(&load().cpu_affinity) == "off"
}

pub fn cpu_http_split_ccd_enabled() -> bool {
    load().cpu_http_split_ccd
}

pub fn large_pages_enabled() -> bool {
    load().large_pages
}

pub fn moe_cache_prewarm_enabled() -> bool {
    load().moe_cache_prewarm
}

pub fn moe_cache_prefetch_env() -> &'static str {
    match normalize_prefetch(&load().moe_cache_prefetch).as_str() {
        "on" => "1",
        "off" => "0",
        _ => "auto",
    }
}

pub fn cuda_launch_env_pairs_for(s: &RuntimeSettings) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if !s.cpu_fast_sampling {
        out.push(("LLAMA_FAST_CPU_SAMPLING", "0".to_string()));
    }
    if s.cuda_graph_debug {
        out.push(("GGML_CUDA_GRAPH_DEBUG", "1".to_string()));
    }
    if !s.cuda_pdl {
        out.push(("GGML_CUDA_PDL", "0".to_string()));
    }
    if s.cuda_p2p {
        out.push(("GGML_CUDA_P2P", "1".to_string()));
        let slots = normalize_ar_p2p_slots(s.cuda_ar_p2p_slots);
        if slots != default_ar_p2p_slots() {
            out.push(("GGML_CUDA_AR_P2P_SLOTS", slots.to_string()));
        }
        let blocks = normalize_ar_p2p_blocks(s.cuda_ar_p2p_blocks);
        if blocks != 0 {
            out.push(("GGML_CUDA_AR_P2P_BLOCKS", blocks.to_string()));
        }
        let spin_ns = normalize_ar_p2p_spin_ns(s.cuda_ar_p2p_spin_ns);
        if spin_ns != default_ar_p2p_spin_ns() {
            out.push(("GGML_CUDA_AR_P2P_SPIN_NS", spin_ns.to_string()));
        }
        if !s.cuda_ar_graph {
            out.push(("GGML_CUDA_AR_GRAPH", "0".to_string()));
        }
    }
    if s.cuda_blackwell_fast {
        out.push(("GGML_CUDA_BLACKWELL_FAST", "1".to_string()));
        let min_n = normalize_bw_min_n(s.cuda_bw_min_n);
        if min_n != default_bw_min_n() {
            out.push(("GGML_CUDA_BLACKWELL_FAST_MIN_N", min_n.to_string()));
        }
        if !s.cuda_bw_moe {
            out.push(("GGML_CUDA_BLACKWELL_FAST_MOE", "0".to_string()));
        }
        if !s.cuda_bw_fattn {
            out.push(("GGML_CUDA_BLACKWELL_FAST_FATTN", "0".to_string()));
        }
        match normalize_bw_repack(&s.cuda_bw_repack).as_str() {
            "stream" => {
                out.push(("GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE", "0".to_string()));
            }
            "async" => {
                out.push(("GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE", "0".to_string()));
                out.push(("GGML_CUDA_BLACKWELL_FAST_REPACK_ASYNC", "1".to_string()));
            }
            _ => {}
        }
        let qmode = normalize_bw_quant_mode(&s.cuda_bw_quant_mode);
        if qmode != "mxfp8" {
            out.push(("GGML_CUDA_BLACKWELL_FAST_QUANT_MODE", qmode));
        }
        if !s.cuda_bw_hc {
            out.push(("GGML_CUDA_BW_HC", "0".to_string()));
        }
        if !s.cuda_bw_topk {
            out.push(("GGML_CUDA_BW_TOPK_COMPACT", "0".to_string()));
        }
        if !s.cuda_bw_mpad {
            out.push(("GGML_CUDA_BW_MM_MPAD", "0".to_string()));
        }
        let l2_mb = normalize_bw_l2_persist_mb(s.cuda_bw_l2_persist_mb);
        if l2_mb > 0 {
            out.push(("GGML_CUDA_L2_PERSIST_MB", l2_mb.to_string()));
        }
    }
    out
}

pub fn cuda_launch_env_pairs() -> Vec<(&'static str, String)> {
    cuda_launch_env_pairs_for(&load())
}

/// Read-only check: true when the current Windows process token carries
/// `SeLockMemoryPrivilege` (assigned to the user account, whether currently enabled or
/// disabled until the engine calls `AdjustTokenPrivileges`).
#[cfg(windows)]
pub fn has_lock_memory_privilege() -> bool {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Luid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct LuidAndAttributes {
        luid: Luid,
        attributes: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn LookupPrivilegeValueW(
            system_name: *const u16,
            name: *const u16,
            luid: *mut Luid,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            token_information_class: u32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_PRIVILEGES_CLASS: u32 = 3;

    unsafe {
        let mut target = Luid { low_part: 0, high_part: 0 };
        let priv_name: Vec<u16> = "SeLockMemoryPrivilege\0".encode_utf16().collect();
        if LookupPrivilegeValueW(std::ptr::null(), priv_name.as_ptr(), &mut target) == 0 {
            return false;
        }

        let mut token: *mut c_void = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return false;
        }

        let mut needed: u32 = 0;
        let _ = GetTokenInformation(
            token,
            TOKEN_PRIVILEGES_CLASS,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed < std::mem::size_of::<u32>() as u32 {
            CloseHandle(token);
            return false;
        }

        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TOKEN_PRIVILEGES_CLASS,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return false;
        }

        let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let entries_ptr = buf.as_ptr().add(std::mem::size_of::<u32>()) as *const LuidAndAttributes;
        let max_entries = (buf.len().saturating_sub(std::mem::size_of::<u32>()))
            / std::mem::size_of::<LuidAndAttributes>();
        for i in 0..count.min(max_entries) {
            let entry = std::ptr::read_unaligned(entries_ptr.add(i));
            if entry.luid.low_part == target.low_part && entry.luid.high_part == target.high_part {
                return true;
            }
        }
        false
    }
}

#[cfg(not(windows))]
pub fn has_lock_memory_privilege() -> bool {
    false
}

/// Apply the saved session-log bit after the config dir exists.
/// Env lock is not overwritten.
pub fn apply_saved_session_log() {
    if crate::session_log::env_lock().is_some() {
        return;
    }
    crate::session_log::set_runtime_enabled(load().session_log);
}

pub fn status() -> RuntimeSettingsStatus {
    let settings = load();
    RuntimeSettingsStatus {
        session_log: settings.session_log,
        session_log_active: crate::session_log::is_active(),
        session_log_env: crate::session_log::env_lock(),
        session_dir: crate::session_log::current_dir().map(|p| p.to_string_lossy().to_string()),
        cpu_affinity: settings.cpu_affinity,
        cpu_http_split_ccd: settings.cpu_http_split_ccd,
        cpu_has_dual_ccd: crate::cpu_topology::has_asymmetric_dual_ccd(),
        cpu_fast_sampling: settings.cpu_fast_sampling,
        large_pages: settings.large_pages,
        large_pages_privilege: has_lock_memory_privilege(),
        moe_cache_prewarm: settings.moe_cache_prewarm,
        moe_cache_prefetch: settings.moe_cache_prefetch,
        cuda_graph_debug: settings.cuda_graph_debug,
        cuda_pdl: settings.cuda_pdl,
        cuda_p2p: settings.cuda_p2p,
        cuda_blackwell_fast: settings.cuda_blackwell_fast,
        cuda_ar_p2p_slots: settings.cuda_ar_p2p_slots,
        cuda_ar_p2p_blocks: settings.cuda_ar_p2p_blocks,
        cuda_ar_p2p_spin_ns: settings.cuda_ar_p2p_spin_ns,
        cuda_ar_graph: settings.cuda_ar_graph,
        cuda_bw_min_n: settings.cuda_bw_min_n,
        cuda_bw_moe: settings.cuda_bw_moe,
        cuda_bw_fattn: settings.cuda_bw_fattn,
        cuda_bw_repack: settings.cuda_bw_repack,
        cuda_bw_quant_mode: settings.cuda_bw_quant_mode,
        cuda_bw_hc: settings.cuda_bw_hc,
        cuda_bw_topk: settings.cuda_bw_topk,
        cuda_bw_mpad: settings.cuda_bw_mpad,
        cuda_bw_l2_persist_mb: settings.cuda_bw_l2_persist_mb,
    }
}

#[tauri::command]
pub async fn get_runtime_settings() -> Result<RuntimeSettingsStatus, String> {
    tokio::task::spawn_blocking(status)
        .await
        .map_err(|e| format!("get_runtime_settings task panicked: {e}"))
}

#[tauri::command]
pub async fn set_runtime_settings(
    session_log: bool,
    cpu_affinity: String,
    large_pages: bool,
    cpu_http_split_ccd: Option<bool>,
    cpu_fast_sampling: Option<bool>,
    moe_cache_prewarm: Option<bool>,
    moe_cache_prefetch: Option<String>,
    cuda_graph_debug: Option<bool>,
    cuda_pdl: Option<bool>,
    cuda_p2p: Option<bool>,
    cuda_blackwell_fast: Option<bool>,
    cuda_ar_p2p_slots: Option<u32>,
    cuda_ar_p2p_blocks: Option<u32>,
    cuda_ar_p2p_spin_ns: Option<u32>,
    cuda_ar_graph: Option<bool>,
    cuda_bw_min_n: Option<u32>,
    cuda_bw_moe: Option<bool>,
    cuda_bw_fattn: Option<bool>,
    cuda_bw_repack: Option<String>,
    cuda_bw_quant_mode: Option<String>,
    cuda_bw_hc: Option<bool>,
    cuda_bw_topk: Option<bool>,
    cuda_bw_mpad: Option<bool>,
    cuda_bw_l2_persist_mb: Option<u32>,
) -> Result<RuntimeSettingsStatus, String> {
    tokio::task::spawn_blocking(move || {
        let prev = load();
        let settings = RuntimeSettings {
            session_log,
            cpu_affinity: normalize_affinity(&cpu_affinity),
            cpu_http_split_ccd: cpu_http_split_ccd.unwrap_or(prev.cpu_http_split_ccd),
            cpu_fast_sampling: cpu_fast_sampling.unwrap_or(prev.cpu_fast_sampling),
            large_pages,
            moe_cache_prewarm: moe_cache_prewarm.unwrap_or(prev.moe_cache_prewarm),
            moe_cache_prefetch: moe_cache_prefetch
                .as_deref()
                .map(normalize_prefetch)
                .unwrap_or(prev.moe_cache_prefetch),
            cuda_graph_debug: cuda_graph_debug.unwrap_or(prev.cuda_graph_debug),
            cuda_pdl: cuda_pdl.unwrap_or(prev.cuda_pdl),
            cuda_p2p: cuda_p2p.unwrap_or(prev.cuda_p2p),
            cuda_blackwell_fast: cuda_blackwell_fast.unwrap_or(prev.cuda_blackwell_fast),
            cuda_ar_p2p_slots: cuda_ar_p2p_slots
                .map(normalize_ar_p2p_slots)
                .unwrap_or(prev.cuda_ar_p2p_slots),
            cuda_ar_p2p_blocks: cuda_ar_p2p_blocks
                .map(normalize_ar_p2p_blocks)
                .unwrap_or(prev.cuda_ar_p2p_blocks),
            cuda_ar_p2p_spin_ns: cuda_ar_p2p_spin_ns
                .map(normalize_ar_p2p_spin_ns)
                .unwrap_or(prev.cuda_ar_p2p_spin_ns),
            cuda_ar_graph: cuda_ar_graph.unwrap_or(prev.cuda_ar_graph),
            cuda_bw_min_n: cuda_bw_min_n
                .map(normalize_bw_min_n)
                .unwrap_or(prev.cuda_bw_min_n),
            cuda_bw_moe: cuda_bw_moe.unwrap_or(prev.cuda_bw_moe),
            cuda_bw_fattn: cuda_bw_fattn.unwrap_or(prev.cuda_bw_fattn),
            cuda_bw_repack: cuda_bw_repack
                .as_deref()
                .map(normalize_bw_repack)
                .unwrap_or(prev.cuda_bw_repack),
            cuda_bw_quant_mode: cuda_bw_quant_mode
                .as_deref()
                .map(normalize_bw_quant_mode)
                .unwrap_or(prev.cuda_bw_quant_mode),
            cuda_bw_hc: cuda_bw_hc.unwrap_or(prev.cuda_bw_hc),
            cuda_bw_topk: cuda_bw_topk.unwrap_or(prev.cuda_bw_topk),
            cuda_bw_mpad: cuda_bw_mpad.unwrap_or(prev.cuda_bw_mpad),
            cuda_bw_l2_persist_mb: cuda_bw_l2_persist_mb
                .map(normalize_bw_l2_persist_mb)
                .unwrap_or(prev.cuda_bw_l2_persist_mb),
        };
        save(&settings)?;
        if crate::session_log::env_lock().is_none() {
            crate::session_log::set_runtime_enabled(settings.session_log);
        }
        log::info!(
            "[runtime] session_log={} cpu_affinity={} cpu_http_split_ccd={} cpu_fast_sampling={} large_pages={} moe_prewarm={} moe_prefetch={} cuda_graph_debug={} cuda_pdl={} cuda_p2p={} cuda_blackwell_fast={} ar_p2p=({}s/{}b/{}ns) ar_graph={} bw_fast=(min_n={} moe={} fa={} repack={} quant={} hc={} topk={} mpad={} l2={}MiB) (env_lock={:?})",
            settings.session_log,
            settings.cpu_affinity,
            settings.cpu_http_split_ccd,
            settings.cpu_fast_sampling,
            settings.large_pages,
            settings.moe_cache_prewarm,
            settings.moe_cache_prefetch,
            settings.cuda_graph_debug,
            settings.cuda_pdl,
            settings.cuda_p2p,
            settings.cuda_blackwell_fast,
            settings.cuda_ar_p2p_slots,
            settings.cuda_ar_p2p_blocks,
            settings.cuda_ar_p2p_spin_ns,
            settings.cuda_ar_graph,
            settings.cuda_bw_min_n,
            settings.cuda_bw_moe,
            settings.cuda_bw_fattn,
            settings.cuda_bw_repack,
            settings.cuda_bw_quant_mode,
            settings.cuda_bw_hc,
            settings.cuda_bw_topk,
            settings.cuda_bw_mpad,
            settings.cuda_bw_l2_persist_mb,
            crate::session_log::env_lock()
        );
        Ok(status())
    })
    .await
    .map_err(|e| format!("set_runtime_settings task panicked: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn affinity_off_aliases_normalize() {
        assert_eq!(normalize_affinity("off"), "off");
        assert_eq!(normalize_affinity("false"), "off");
        assert_eq!(normalize_affinity("auto"), "auto");
        assert_eq!(normalize_affinity("vcache16"), "vcache16");
        assert_eq!(normalize_affinity("16t"), "vcache16");
        assert_eq!(normalize_affinity("compute"), "auto");
        assert_eq!(normalize_affinity(""), "auto");
    }

    #[test]
    fn prefetch_aliases_normalize() {
        assert_eq!(normalize_prefetch("on"), "on");
        assert_eq!(normalize_prefetch("1"), "on");
        assert_eq!(normalize_prefetch("off"), "off");
        assert_eq!(normalize_prefetch("0"), "off");
        assert_eq!(normalize_prefetch("auto"), "auto");
        assert_eq!(normalize_prefetch(""), "auto");
    }

    #[test]
    fn missing_fields_default_on() {
        let s: RuntimeSettings = serde_json::from_str("{}").unwrap();
        assert!(s.session_log);
        assert_eq!(s.cpu_affinity, "auto");
        assert!(s.cpu_http_split_ccd);
        assert!(s.cpu_fast_sampling);
        assert!(s.large_pages);
        assert!(s.moe_cache_prewarm);
        assert_eq!(s.moe_cache_prefetch, "auto");
        assert!(!s.cuda_graph_debug);
        assert!(s.cuda_pdl);
        assert!(!s.cuda_p2p);
        assert!(!s.cuda_blackwell_fast);
        assert_eq!(s.cuda_ar_p2p_slots, 2);
        assert_eq!(s.cuda_ar_p2p_blocks, 0);
        assert_eq!(s.cuda_ar_p2p_spin_ns, 20);
        assert!(s.cuda_ar_graph);
        assert_eq!(s.cuda_bw_min_n, 64);
        assert!(s.cuda_bw_moe);
        assert!(s.cuda_bw_fattn);
        assert_eq!(s.cuda_bw_repack, "cache");
        assert_eq!(s.cuda_bw_quant_mode, "mxfp8");
        assert!(s.cuda_bw_hc);
        assert!(s.cuda_bw_topk);
        assert!(s.cuda_bw_mpad);
        assert_eq!(s.cuda_bw_l2_persist_mb, 0);
    }

    #[test]
    fn bw_l2_persist_mb_normalizes() {
        assert_eq!(normalize_bw_l2_persist_mb(0), 0);
        assert_eq!(normalize_bw_l2_persist_mb(16), 16);
        assert_eq!(normalize_bw_l2_persist_mb(32), 32);
        assert_eq!(normalize_bw_l2_persist_mb(48), 48);
        assert_eq!(normalize_bw_l2_persist_mb(64), 64);
        assert_eq!(normalize_bw_l2_persist_mb(99), 0);
    }

    #[test]
    fn bw_repack_aliases_normalize() {
        assert_eq!(normalize_bw_repack("cache"), "cache");
        assert_eq!(normalize_bw_repack("stream"), "stream");
        assert_eq!(normalize_bw_repack("off"), "stream");
        assert_eq!(normalize_bw_repack("async"), "async");
        assert_eq!(normalize_bw_repack("ASYNC"), "async");
        assert_eq!(normalize_bw_repack("bogus"), "cache");
    }

    #[test]
    fn bw_quant_mode_aliases_normalize() {
        assert_eq!(normalize_bw_quant_mode("mxfp8"), "mxfp8");
        assert_eq!(normalize_bw_quant_mode("nvfp4"), "nvfp4");
        assert_eq!(normalize_bw_quant_mode("NVFP4"), "nvfp4");
        assert_eq!(normalize_bw_quant_mode("nvfp4_full"), "nvfp4_full");
        assert_eq!(normalize_bw_quant_mode("nvfp4_max"), "nvfp4_full");
        assert_eq!(normalize_bw_quant_mode("bogus"), "mxfp8");
    }

    #[test]
    fn cuda_launch_env_pairs_emits_only_active_overrides() {
        let mut s = RuntimeSettings::default();
        assert!(cuda_launch_env_pairs_for(&s).is_empty());

        s.cpu_fast_sampling = false;
        s.cuda_p2p = true;
        s.cuda_ar_p2p_slots = 64;
        s.cuda_ar_p2p_blocks = 1;
        s.cuda_ar_p2p_spin_ns = 0;
        s.cuda_ar_graph = false;
        s.cuda_blackwell_fast = true;
        s.cuda_bw_min_n = 24;
        s.cuda_bw_moe = false;
        s.cuda_bw_repack = "stream".to_string();
        let pairs = cuda_launch_env_pairs_for(&s);
        assert!(pairs.contains(&("LLAMA_FAST_CPU_SAMPLING", "0".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_P2P", "1".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_AR_P2P_SLOTS", "64".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_AR_P2P_BLOCKS", "1".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_AR_P2P_SPIN_NS", "0".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_AR_GRAPH", "0".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_BLACKWELL_FAST", "1".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_BLACKWELL_FAST_MIN_N", "24".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_BLACKWELL_FAST_MOE", "0".to_string())));
        assert!(pairs.contains(&("GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE", "0".to_string())));
        assert!(!pairs.iter().any(|(k, _)| *k == "GGML_CUDA_BLACKWELL_FAST_REPACK_ASYNC"));
        assert!(!pairs.iter().any(|(k, _)| *k == "GGML_CUDA_BLACKWELL_FAST_FATTN"));

        s.cuda_bw_repack = "async".to_string();
        s.cuda_bw_quant_mode = "nvfp4".to_string();
        s.cuda_bw_hc = false;
        s.cuda_bw_topk = false;
        s.cuda_bw_mpad = false;
        s.cuda_bw_l2_persist_mb = 32;
        let pairs_async = cuda_launch_env_pairs_for(&s);
        assert!(pairs_async.contains(&("GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE", "0".to_string())));
        assert!(pairs_async.contains(&("GGML_CUDA_BLACKWELL_FAST_REPACK_ASYNC", "1".to_string())));
        assert!(pairs_async.contains(&("GGML_CUDA_BLACKWELL_FAST_QUANT_MODE", "nvfp4".to_string())));
        assert!(pairs_async.contains(&("GGML_CUDA_BW_HC", "0".to_string())));
        assert!(pairs_async.contains(&("GGML_CUDA_BW_TOPK_COMPACT", "0".to_string())));
        assert!(pairs_async.contains(&("GGML_CUDA_BW_MM_MPAD", "0".to_string())));
        assert!(pairs_async.contains(&("GGML_CUDA_L2_PERSIST_MB", "32".to_string())));

        s.cuda_blackwell_fast = false;
        let pairs_bw_off = cuda_launch_env_pairs_for(&s);
        assert!(!pairs_bw_off.iter().any(|(k, _)| *k == "GGML_CUDA_BLACKWELL_FAST_REPACK_CACHE"));
        assert!(!pairs_bw_off.iter().any(|(k, _)| *k == "GGML_CUDA_BLACKWELL_FAST_REPACK_ASYNC"));
        assert!(!pairs_bw_off.iter().any(|(k, _)| *k == "GGML_CUDA_BLACKWELL_FAST_QUANT_MODE"));
        assert!(!pairs_bw_off.iter().any(|(k, _)| *k == "GGML_CUDA_L2_PERSIST_MB"));
    }
}
