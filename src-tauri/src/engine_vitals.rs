//! Engine internal vitals client (`GET /vitals`).
//!
//! Reads the patched llama-server `/vitals` endpoint (`ggml-master-vitals-endpoint.patch`) for
//! every running engine slot and enriches it with NVML driver mode (`WDDM` / `TCC`), giving the
//! Memory Log window a live view of CUDA graph health, P2P state, PDL, sampling cost, checkpoints,
//! and server-vs-library prefill overhead.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

const GPU_DRIVER_CACHE_TTL: Duration = Duration::from_secs(30);

fn cached_gpu_drivers() -> &'static Mutex<Option<(Instant, Vec<EngineVitalsGpuDriver>)>> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Vec<EngineVitalsGpuDriver>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsP2pPair {
    pub a: i32,
    pub b: i32,
    pub can_access: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsCudaDevice {
    pub id: i32,
    pub cc: i32,
    pub nsm: i32,
    pub vmm: bool,
    pub total_vram_mib: u64,
    #[serde(default)]
    pub l2_cache_mib: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsCuda {
    #[serde(default)]
    pub device_count: i32,
    #[serde(default)]
    pub physical_device_count: i32,
    #[serde(default)]
    pub driver_version: i32,
    #[serde(default)]
    pub runtime_version: i32,
    #[serde(default)]
    pub p2p_env_enabled: bool,
    #[serde(default)]
    pub ar_p2p_slots: i32,
    #[serde(default)]
    pub pdl_compiled: bool,
    #[serde(default)]
    pub pdl_enabled: bool,
    #[serde(default)]
    pub graph_compiled: bool,
    #[serde(default)]
    pub graph_debug: bool,
    #[serde(default)]
    pub graph_ttl_s: i64,
    #[serde(default)]
    pub graph_captures: u64,
    #[serde(default)]
    pub graph_launches: u64,
    #[serde(default)]
    pub graph_fallbacks: u64,
    #[serde(default)]
    pub graph_last_fallback_op: String,
    #[serde(default)]
    pub p2p_pairs: Vec<EngineVitalsP2pPair>,
    #[serde(default)]
    pub devices: Vec<EngineVitalsCudaDevice>,
    #[serde(default)]
    pub bw_fast_compiled: bool,
    #[serde(default)]
    pub bw_fast_supported: bool,
    #[serde(default)]
    pub bw_fast_enabled: bool,
    #[serde(default)]
    pub bw_fast_mm: bool,
    #[serde(default)]
    pub bw_fast_fattn: bool,
    #[serde(default)]
    pub bw_fast_hc: Option<bool>,
    #[serde(default)]
    pub bw_fast_topk: Option<bool>,
    #[serde(default)]
    pub bw_fast_mpad: Option<bool>,
    #[serde(default)]
    pub bw_fast_tma: Option<bool>,
    #[serde(default)]
    pub bw_l2_persist_mb: Option<i32>,
    #[serde(default)]
    pub bw_fast_quant_mode: String,
    #[serde(default)]
    pub bw_fast_repack_cache_mib: f64,
    #[serde(default)]
    pub bw_fast_mm_hits: u64,
    #[serde(default)]
    pub bw_fast_moe_hits: u64,
    #[serde(default)]
    pub bw_fast_fattn_hits: u64,
    #[serde(default)]
    pub bw_fast_fattn_fallbacks: u64,
    #[serde(default)]
    pub bw_fast_fattn_last_skip: String,
    #[serde(default)]
    pub bw_dma_enabled: Option<bool>,
    #[serde(default)]
    pub bw_dma_pinned_calls: u64,
    #[serde(default)]
    pub bw_dma_pinned_mib: f64,
    #[serde(default)]
    pub bw_dma_multi_gpu_calls: u64,
    #[serde(default)]
    pub bw_dma_pool_hits: u64,
    #[serde(default)]
    pub bw_dma_pool_misses: u64,
    #[serde(default)]
    pub bw_dma_pool_live_mib: f64,
    #[serde(default)]
    pub bw_dma_pool_free_mib: f64,
    #[serde(default)]
    pub bw_vision_enabled: Option<bool>,
    #[serde(default)]
    pub bw_vision_calls: u64,
    #[serde(default)]
    pub bw_vision_mpix: f64,
    #[serde(default)]
    pub bw_nvdec_calls: u64,
    #[serde(default)]
    pub bw_nvdec_frames: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsPerf {
    #[serde(default)]
    pub graphs_reused: i32,
    #[serde(default)]
    pub graph_reallocs_same: i32,
    #[serde(default)]
    pub graph_reallocs_diff: i32,
    #[serde(default)]
    pub t_load_ms: f64,
    #[serde(default)]
    pub t_p_eval_ms: f64,
    #[serde(default)]
    pub n_p_eval: i32,
    #[serde(default)]
    pub t_eval_ms: f64,
    #[serde(default)]
    pub n_eval: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsServer {
    #[serde(default)]
    pub n_decode: u64,
    #[serde(default)]
    pub n_kv_preempted_tokens: u64,
    #[serde(default)]
    pub n_prompt_tokens_processed: u64,
    #[serde(default)]
    pub n_prompt_tokens_cached: u64,
    #[serde(default)]
    pub n_tokens_predicted: u64,
    #[serde(default)]
    pub n_sampl: u64,
    #[serde(default)]
    pub avg_t_sampl_ms: f64,
    #[serde(default)]
    pub n_checkpoints: u64,
    #[serde(default)]
    pub total_checkpoint_ms: f64,
    #[serde(default)]
    pub last_checkpoint_ms: f64,
    #[serde(default)]
    pub last_checkpoint_mib: f64,
    #[serde(default)]
    pub n_prompt_saves: u64,
    #[serde(default)]
    pub total_prompt_save_ms: f64,
    #[serde(default)]
    pub last_prompt_save_ms: f64,
    #[serde(default)]
    pub last_prompt_save_mib: f64,
    #[serde(default)]
    pub last_prompt_tokens: u64,
    #[serde(default)]
    pub last_server_prompt_ms: f64,
    #[serde(default)]
    pub last_lib_prompt_ms: f64,
    #[serde(default)]
    pub n_slots_active: i32,
    #[serde(default)]
    pub n_kv_tokens_active: u64,
    #[serde(default)]
    pub n_kv_tokens_cached: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsConfig {
    #[serde(default)]
    pub n_batch: i32,
    #[serde(default)]
    pub n_ubatch: i32,
    #[serde(default)]
    pub n_parallel: i32,
    #[serde(default)]
    pub n_ctx_checkpoints: i32,
    #[serde(default)]
    pub cache_ram_mib: i32,
    #[serde(default)]
    pub kv_unified: bool,
    #[serde(default)]
    pub flash_attn: String,
    #[serde(default)]
    pub split_mode: String,
    #[serde(default)]
    pub n_vocab: i32,
    #[serde(default)]
    pub n_ctx_total: u32,
    #[serde(default)]
    pub kv_vram_total_mib: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsEnv {
    #[serde(rename = "GGML_CUDA_PDL", default)]
    pub ggml_cuda_pdl: Option<String>,
    #[serde(rename = "GGML_CUDA_BLACKWELL_FAST", default)]
    pub ggml_cuda_blackwell_fast: Option<String>,
    #[serde(rename = "GGML_CUDA_BW_HC", default)]
    pub ggml_cuda_bw_hc: Option<String>,
    #[serde(rename = "GGML_CUDA_BW_TOPK_COMPACT", default)]
    pub ggml_cuda_bw_topk_compact: Option<String>,
    #[serde(rename = "GGML_CUDA_BW_MM_MPAD", default)]
    pub ggml_cuda_bw_mm_mpad: Option<String>,
    #[serde(rename = "GGML_CUDA_L2_PERSIST_MB", default)]
    pub ggml_cuda_l2_persist_mb: Option<String>,
    #[serde(rename = "GGML_CUDA_GRAPH_DEBUG", default)]
    pub ggml_cuda_graph_debug: Option<String>,
    #[serde(rename = "GGML_CUDA_GRAPH_TTL_S", default)]
    pub ggml_cuda_graph_ttl_s: Option<String>,
    #[serde(rename = "GGML_NO_LARGE_PAGES", default)]
    pub ggml_no_large_pages: Option<String>,
    #[serde(rename = "LLAMA_MOE_CACHE_PREWARM", default)]
    pub llama_moe_cache_prewarm: Option<String>,
    #[serde(rename = "LLAMA_MOE_CACHE_PREFETCH", default)]
    pub llama_moe_cache_prefetch: Option<String>,
    #[serde(rename = "LLAMA_FAST_CPU_SAMPLING", default)]
    pub llama_fast_cpu_sampling: Option<String>,
    #[serde(rename = "LLAMA_SERVER_MAIN_CPU_MASK", default)]
    pub llama_server_main_cpu_mask: Option<String>,
    #[serde(rename = "LLAMA_SERVER_HTTP_CPU_MASK", default)]
    pub llama_server_http_cpu_mask: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsSnapshot {
    #[serde(default)]
    pub cuda: Option<EngineVitalsCuda>,
    #[serde(default)]
    pub perf: EngineVitalsPerf,
    #[serde(default)]
    pub server: EngineVitalsServer,
    #[serde(default)]
    pub config: EngineVitalsConfig,
    #[serde(default)]
    pub system_info: String,
    #[serde(default)]
    pub env: EngineVitalsEnv,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineVitalsGpuDriver {
    pub index: u32,
    pub name: String,
    pub driver_model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineVitalsEntry {
    pub slot: usize,
    pub alias: String,
    pub port: u16,
    pub status: String,
    pub supported: bool,
    pub error: Option<String>,
    pub cuda: Option<EngineVitalsCuda>,
    pub perf: Option<EngineVitalsPerf>,
    pub server: Option<EngineVitalsServer>,
    pub config: Option<EngineVitalsConfig>,
    pub system_info: Option<String>,
    pub env: Option<EngineVitalsEnv>,
    pub gpu_drivers: Vec<EngineVitalsGpuDriver>,
    /// Host per-CCD L3 cache sizes in MiB (e.g. `[96, 32]` on 9950X3D) for live L3 working-set pressure.
    #[serde(default)]
    pub host_cpu_l3_mib: Vec<u32>,
    /// Index of the larger 3D V-Cache CCD on asymmetric dual-CCD X3D hosts.
    #[serde(default)]
    pub host_cpu_vcache_idx: Option<usize>,
}

fn parse_vitals_body(body: &str) -> Result<EngineVitalsSnapshot, String> {
    serde_json::from_str::<EngineVitalsSnapshot>(body)
        .map_err(|e| format!("invalid /vitals JSON: {e}"))
}

/// Lightweight single-port `/vitals` fetch for session logging and benchmark archiving.
/// Returns `None` silently if the engine is unreachable or predates `/vitals`.
pub async fn fetch_port_vitals(port: u16) -> Option<EngineVitalsSnapshot> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .pool_max_idle_per_host(0)
        .build()
        .ok()?;
    let url = format!("http://127.0.0.1:{port}/vitals");
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    parse_vitals_body(&body).ok()
}

/// Compact single-line summary for `session.log` archaeology alongside `[BENCH_*] RESULT`.
pub fn format_session_summary(tag: &str, port: u16, snap: &EngineVitalsSnapshot) -> String {
    let cfg = &snap.config;
    let perf = &snap.perf;
    let srv = &snap.server;

    let cuda_part = if let Some(c) = &snap.cuda {
        let p2p = if c.p2p_pairs.is_empty() {
            "1gpu".to_string()
        } else if c.p2p_pairs.iter().all(|p| p.can_access) {
            "on".to_string()
        } else {
            "off".to_string()
        };
        let pdl = if !c.pdl_compiled {
            "n/a"
        } else if c.pdl_enabled {
            "on"
        } else {
            "off"
        };
        let fb_op = if c.graph_fallbacks > 0 && !c.graph_last_fallback_op.is_empty() {
            format!("({})", c.graph_last_fallback_op)
        } else {
            String::new()
        };
        let bw = if !c.bw_fast_compiled {
            "uncompiled".to_string()
        } else if !c.bw_fast_enabled {
            "off".to_string()
        } else {
            let skip = if c.bw_fast_fattn_fallbacks > 0 && !c.bw_fast_fattn_last_skip.is_empty() {
                format!(":{}", c.bw_fast_fattn_last_skip)
            } else {
                String::new()
            };
            let tma_tag = if c.bw_fast_tma == Some(true) { " tma" } else { "" };
            let dma_tag = if c.bw_dma_enabled == Some(true) {
                format!(
                    " dma={}({:.0}MiB pool={}/{})",
                    c.bw_dma_pinned_calls,
                    c.bw_dma_pinned_mib,
                    c.bw_dma_pool_hits,
                    c.bw_dma_pool_hits + c.bw_dma_pool_misses
                )
            } else {
                String::new()
            };
            let vis_tag = if c.bw_vision_calls > 0 || c.bw_nvdec_calls > 0 {
                format!(
                    " vis={}({:.1}MP) nvdec={}({}f)",
                    c.bw_vision_calls, c.bw_vision_mpix, c.bw_nvdec_calls, c.bw_nvdec_frames
                )
            } else {
                String::new()
            };
            format!(
                "on({}{} mm={} moe={} fa={} fb={}{} cache={:.1}MiB{}{})",
                if c.bw_fast_quant_mode.is_empty() {
                    "mxfp8"
                } else {
                    &c.bw_fast_quant_mode
                },
                tma_tag,
                c.bw_fast_mm_hits,
                c.bw_fast_moe_hits,
                c.bw_fast_fattn_hits,
                c.bw_fast_fattn_fallbacks,
                skip,
                c.bw_fast_repack_cache_mib,
                dma_tag,
                vis_tag
            )
        };
        format!(
            "graphs={}L/{}C/{}R realloc={}/{} fb={}{} | p2p={} pdl={} | bw_fast={}",
            c.graph_launches,
            c.graph_captures,
            perf.graphs_reused,
            perf.graph_reallocs_same,
            perf.graph_reallocs_diff,
            c.graph_fallbacks,
            fb_op,
            p2p,
            pdl,
            bw
        )
    } else {
        "cuda=none".to_string()
    };

    format!(
        "[VITALS] {tag} :{port} | split={} b={}/ub={} np={} fa={} | {cuda_part} | pp={:.1}ms/lib={:.1}ms sampl={:.2}ms({}t) | ckpt={} psave={} preempt={}",
        cfg.split_mode,
        cfg.n_batch,
        cfg.n_ubatch,
        cfg.n_parallel,
        cfg.flash_attn,
        srv.last_server_prompt_ms,
        srv.last_lib_prompt_ms,
        srv.avg_t_sampl_ms,
        srv.n_sampl,
        srv.n_checkpoints,
        srv.n_prompt_saves,
        srv.n_kv_preempted_tokens
    )
}

async fn fetch_slot_vitals(
    client: &reqwest::Client,
    slot: usize,
    alias: String,
    port: u16,
    status: String,
    gpu_drivers: Vec<EngineVitalsGpuDriver>,
    host_cpu_l3_mib: Vec<u32>,
    host_cpu_vcache_idx: Option<usize>,
) -> EngineVitalsEntry {
    let url = format!("http://127.0.0.1:{port}/vitals");
    let resp = match client.get(&url).send().await {
        Ok(r) => r,
        Err(e) => {
            return EngineVitalsEntry {
                slot,
                alias,
                port,
                status,
                supported: false,
                error: Some(e.to_string()),
                cuda: None,
                perf: None,
                server: None,
                config: None,
                system_info: None,
                env: None,
                gpu_drivers,
                host_cpu_l3_mib,
                host_cpu_vcache_idx,
            };
        }
    };

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return EngineVitalsEntry {
            slot,
            alias,
            port,
            status,
            supported: false,
            error: Some("Engine binary predates /vitals — rebuild ggml-master in Foundry.".into()),
            cuda: None,
            perf: None,
            server: None,
            config: None,
            system_info: None,
            env: None,
            gpu_drivers,
            host_cpu_l3_mib,
            host_cpu_vcache_idx,
        };
    }

    if resp.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE || status == "LOADING" && !resp.status().is_success() {
        return EngineVitalsEntry {
            slot,
            alias,
            port,
            status,
            supported: false,
            error: Some("Model is still loading — vitals will appear automatically once ready.".into()),
            cuda: None,
            perf: None,
            server: None,
            config: None,
            system_info: None,
            env: None,
            gpu_drivers,
            host_cpu_l3_mib,
            host_cpu_vcache_idx,
        };
    }

    if !resp.status().is_success() {
        return EngineVitalsEntry {
            slot,
            alias,
            port,
            status,
            supported: false,
            error: Some(format!("HTTP {}", resp.status())),
            cuda: None,
            perf: None,
            server: None,
            config: None,
            system_info: None,
            env: None,
            gpu_drivers,
            host_cpu_l3_mib,
            host_cpu_vcache_idx,
        };
    }

    let body = match resp.text().await {
        Ok(t) => t,
        Err(e) => {
            return EngineVitalsEntry {
                slot,
                alias,
                port,
                status,
                supported: false,
                error: Some(e.to_string()),
                cuda: None,
                perf: None,
                server: None,
                config: None,
                system_info: None,
                env: None,
                gpu_drivers,
                host_cpu_l3_mib,
                host_cpu_vcache_idx,
            };
        }
    };

    match parse_vitals_body(&body) {
        Ok(raw) => EngineVitalsEntry {
            slot,
            alias,
            port,
            status,
            supported: true,
            error: None,
            cuda: raw.cuda,
            perf: Some(raw.perf),
            server: Some(raw.server),
            config: Some(raw.config),
            system_info: Some(raw.system_info),
            env: Some(raw.env),
            gpu_drivers,
            host_cpu_l3_mib,
            host_cpu_vcache_idx,
        },
        Err(e) => EngineVitalsEntry {
            slot,
            alias,
            port,
            status,
            supported: false,
            error: Some(e),
            cuda: None,
            perf: None,
            server: None,
            config: None,
            system_info: None,
            env: None,
            gpu_drivers,
            host_cpu_l3_mib,
            host_cpu_vcache_idx,
        },
    }
}

#[tauri::command]
pub async fn get_engine_vitals(app: AppHandle) -> Result<Vec<EngineVitalsEntry>, String> {
    let ctx = app.state::<crate::AppContext>();

    // WDDM/TCC mode never changes during steady-state inference; cache for 30s so 1 Hz live
    // polling avoids hitting NVML/PCIe counters on every tick.
    let gpu_drivers: Vec<EngineVitalsGpuDriver> = {
        let now = Instant::now();
        let cached = cached_gpu_drivers()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .and_then(|(ts, list)| {
                if now.saturating_duration_since(*ts) < GPU_DRIVER_CACHE_TTL {
                    Some(list.clone())
                } else {
                    None
                }
            });
        if let Some(list) = cached {
            list
        } else {
            let fresh = tokio::task::spawn_blocking(|| {
                crate::nvml_metrics::scan()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| EngineVitalsGpuDriver {
                        index: s.index,
                        name: s.name,
                        driver_model: if s.driver_model.is_empty() {
                            None
                        } else {
                            Some(s.driver_model)
                        },
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            if !fresh.is_empty() {
                *cached_gpu_drivers()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), fresh.clone()));
            }
            fresh
        }
    };

    let active_slots: Vec<(usize, String, u16, String)> = {
        let stack = ctx.stack.lock().await;
        let mut out = Vec::new();
        for (idx, slot) in stack.slots.iter().enumerate() {
            let Some(slot) = slot else { continue };
            let slot = slot.lock();
            if slot.status == crate::engine_stack::SlotStatus::Idle && slot.model_path.is_empty() {
                continue;
            }
            if slot.port == 0 {
                continue;
            }
            out.push((idx, slot.alias.clone(), slot.port, format!("{}", slot.status)));
        }
        out
    };

    if active_slots.is_empty() {
        return Ok(Vec::new());
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|e| format!("vitals http client: {e}"))?;

    let topo = crate::cpu_topology::topology();
    let host_cpu_l3_mib: Vec<u32> = topo.ccds.iter().map(|c| c.l3_mib() as u32).collect();
    let host_cpu_vcache_idx = topo.vcache_idx;

    let futs = active_slots.into_iter().map(|(idx, alias, port, status)| {
        let client = client.clone();
        let drivers = gpu_drivers.clone();
        let l3 = host_cpu_l3_mib.clone();
        async move {
            fetch_slot_vitals(&client, idx, alias, port, status, drivers, l3, host_cpu_vcache_idx)
                .await
        }
    });

    Ok(futures_util::future::join_all(futs).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vitals_payload_with_cuda_and_server_metrics() {
        let json = r#"{
            "cuda": {
                "device_count": 2,
                "physical_device_count": 2,
                "driver_version": 13050,
                "runtime_version": 13040,
                "p2p_env_enabled": true,
                "pdl_compiled": true,
                "pdl_enabled": true,
                "graph_compiled": true,
                "graph_debug": false,
                "graph_ttl_s": 300,
                "graph_captures": 3,
                "graph_launches": 1420,
                "graph_fallbacks": 0,
                "graph_last_fallback_op": "",
                "p2p_pairs": [{"a": 0, "b": 1, "can_access": false}],
                "devices": [{"id": 0, "cc": 1200, "nsm": 188, "vmm": true, "total_vram_mib": 97859}],
                "bw_fast_compiled": true,
                "bw_fast_supported": true,
                "bw_fast_enabled": true,
                "bw_fast_mm": true,
                "bw_fast_fattn": true,
                "bw_fast_tma": true,
                "bw_fast_quant_mode": "mxfp8",
                "bw_fast_repack_cache_mib": 15211.8,
                "bw_fast_mm_hits": 2496,
                "bw_fast_moe_hits": 640,
                "bw_fast_fattn_hits": 256,
                "bw_fast_fattn_fallbacks": 0,
                "bw_fast_fattn_last_skip": "",
                "bw_dma_enabled": true,
                "bw_dma_pinned_calls": 12,
                "bw_dma_pinned_mib": 4096.5,
                "bw_dma_multi_gpu_calls": 6,
                "bw_dma_pool_hits": 10,
                "bw_dma_pool_misses": 2,
                "bw_dma_pool_live_mib": 1802.0,
                "bw_dma_pool_free_mib": 512.0,
                "bw_vision_enabled": true,
                "bw_vision_calls": 8,
                "bw_vision_mpix": 66.4,
                "bw_nvdec_calls": 1,
                "bw_nvdec_frames": 60
            },
            "perf": {
                "graphs_reused": 1417,
                "graph_reallocs_same": 0,
                "graph_reallocs_diff": 2,
                "t_load_ms": 2910.5,
                "t_p_eval_ms": 880.2,
                "n_p_eval": 8204,
                "t_eval_ms": 4200.0,
                "n_eval": 512
            },
            "server": {
                "n_decode": 515,
                "n_kv_preempted_tokens": 0,
                "n_prompt_tokens_processed": 8204,
                "n_prompt_tokens_cached": 0,
                "n_tokens_predicted": 512,
                "n_sampl": 512,
                "avg_t_sampl_ms": 0.14,
                "n_checkpoints": 0,
                "total_checkpoint_ms": 0.0,
                "last_checkpoint_ms": 0.0,
                "last_checkpoint_mib": 0.0,
                "n_prompt_saves": 0,
                "total_prompt_save_ms": 0.0,
                "last_prompt_save_ms": 0.0,
                "last_prompt_save_mib": 0.0,
                "last_prompt_tokens": 8204,
                "last_server_prompt_ms": 884.0,
                "last_lib_prompt_ms": 880.2
            },
            "config": {
                "n_batch": 2048,
                "n_ubatch": 1024,
                "n_parallel": 1,
                "n_ctx_checkpoints": 32,
                "cache_ram_mib": 8192,
                "kv_unified": false,
                "flash_attn": "on",
                "split_mode": "layer"
            },
            "system_info": "CUDA : ARCHS = 1200 | USE_GRAPHS = 1 | BLACKWELL_NATIVE_FP4 = 1",
            "env": {
                "GGML_CUDA_PDL": null,
                "GGML_CUDA_BLACKWELL_FAST": "1",
                "GGML_CUDA_GRAPH_DEBUG": "1"
            }
        }"#;
        let parsed = parse_vitals_body(json).expect("valid vitals JSON");
        let cuda = parsed.cuda.expect("cuda block");
        assert_eq!(cuda.graph_launches, 1420);
        assert_eq!(cuda.p2p_pairs.len(), 1);
        assert!(!cuda.p2p_pairs[0].can_access);
        assert!(cuda.bw_fast_compiled);
        assert!(cuda.bw_fast_supported);
        assert!(cuda.bw_fast_enabled);
        assert!(cuda.bw_fast_mm);
        assert!(cuda.bw_fast_fattn);
        assert_eq!(cuda.bw_fast_quant_mode, "mxfp8");
        assert!((cuda.bw_fast_repack_cache_mib - 15211.8).abs() < 0.01);
        assert_eq!(cuda.bw_fast_mm_hits, 2496);
        assert_eq!(cuda.bw_fast_moe_hits, 640);
        assert_eq!(cuda.bw_fast_fattn_hits, 256);
        assert_eq!(cuda.bw_fast_fattn_fallbacks, 0);
        assert_eq!(cuda.bw_fast_fattn_last_skip, "");
        assert_eq!(cuda.bw_fast_tma, Some(true));
        assert_eq!(cuda.bw_dma_enabled, Some(true));
        assert_eq!(cuda.bw_dma_pinned_calls, 12);
        assert!((cuda.bw_dma_pinned_mib - 4096.5).abs() < 0.01);
        assert_eq!(cuda.bw_dma_multi_gpu_calls, 6);
        assert_eq!(cuda.bw_dma_pool_hits, 10);
        assert_eq!(cuda.bw_dma_pool_misses, 2);
        assert!((cuda.bw_dma_pool_live_mib - 1802.0).abs() < 0.01);
        assert!((cuda.bw_dma_pool_free_mib - 512.0).abs() < 0.01);
        assert_eq!(cuda.bw_vision_enabled, Some(true));
        assert_eq!(cuda.bw_vision_calls, 8);
        assert!((cuda.bw_vision_mpix - 66.4).abs() < 0.01);
        assert_eq!(cuda.bw_nvdec_calls, 1);
        assert_eq!(cuda.bw_nvdec_frames, 60);
        assert_eq!(parsed.perf.graphs_reused, 1417);
        assert_eq!(parsed.config.n_ubatch, 1024);
        assert_eq!(parsed.env.ggml_cuda_graph_debug.as_deref(), Some("1"));
        assert_eq!(parsed.env.ggml_cuda_blackwell_fast.as_deref(), Some("1"));
    }
}
