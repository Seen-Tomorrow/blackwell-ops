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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineVitalsEnv {
    #[serde(rename = "GGML_CUDA_PDL", default)]
    pub ggml_cuda_pdl: Option<String>,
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RawVitalsResponse {
    #[serde(default)]
    cuda: Option<EngineVitalsCuda>,
    #[serde(default)]
    perf: EngineVitalsPerf,
    #[serde(default)]
    server: EngineVitalsServer,
    #[serde(default)]
    config: EngineVitalsConfig,
    #[serde(default)]
    system_info: String,
    #[serde(default)]
    env: EngineVitalsEnv,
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
}

fn parse_vitals_body(body: &str) -> Result<RawVitalsResponse, String> {
    serde_json::from_str::<RawVitalsResponse>(body)
        .map_err(|e| format!("invalid /vitals JSON: {e}"))
}

async fn fetch_slot_vitals(
    client: &reqwest::Client,
    slot: usize,
    alias: String,
    port: u16,
    status: String,
    gpu_drivers: Vec<EngineVitalsGpuDriver>,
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

    let futs = active_slots.into_iter().map(|(idx, alias, port, status)| {
        let client = client.clone();
        let drivers = gpu_drivers.clone();
        async move { fetch_slot_vitals(&client, idx, alias, port, status, drivers).await }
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
                "devices": [{"id": 0, "cc": 1200, "nsm": 188, "vmm": true, "total_vram_mib": 97859}]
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
                "GGML_CUDA_GRAPH_DEBUG": "1"
            }
        }"#;
        let parsed = parse_vitals_body(json).expect("valid vitals JSON");
        let cuda = parsed.cuda.expect("cuda block");
        assert_eq!(cuda.graph_launches, 1420);
        assert_eq!(cuda.p2p_pairs.len(), 1);
        assert!(!cuda.p2p_pairs[0].can_access);
        assert_eq!(parsed.perf.graphs_reused, 1417);
        assert_eq!(parsed.config.n_ubatch, 1024);
        assert_eq!(parsed.env.ggml_cuda_graph_debug.as_deref(), Some("1"));
    }
}
