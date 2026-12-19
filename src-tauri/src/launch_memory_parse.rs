//! Post-launch engine stderr parser — ground-truth VRAM/RAM from buffer allocation lines.
//!
//! # Architecture memo — add parsers, do not stretch one regex forever
//!
//! llama.cpp log vocabulary varies by model family. **`ggml_generic_v1`** (this module) targets
//! ggml-org master server stderr shared across many dense/MoE builds. When a new architecture
//! uses different tags, add a sibling parser id (e.g. `ggml_mamba_v1`) and route by detected
//! `general.architecture` / log markers — keep the output shape [`LaunchMemorySnapshot`] stable.
//!
//! ## Reference profile: **QWEN3.6-27B MTP** (session 2026-07-11, dual RTX PRO 6000, layer split)
//!
//! | Phase | Log marker | Example line | Usable fields |
//! |-------|------------|--------------|---------------|
//! | Vision estimate | `srv load_model: [mtmd]` | `estimated worst-case memory usage of mmproj is 2030.57 MiB` | `vision_estimate_mib` |
//! | FIT probe (pre-weight) | `common_memory_breakdown_print` | CUDA self + Host row **before** `fitting params` | `fit_attempts` only — not final |
//! | MTP early estimate | `srv load_model: [spec]` | `estimated memory usage of MTP context is 6548.13 MiB` | `mtp_estimate_mib` (under-counts vs buffers) |
//! | Weights | `load_tensors:` | `CUDA0 model buffer size = 7788.32 MiB` | `buffers[]` category `model` |
//! | KV | `llama_kv_cache:` | `CUDA0 KV buffer size = 16384.00 MiB` | `buffers[]` category `kv` |
//! | Recurrent (hybrid) | `llama_memory_recurrent:` | `CUDA0 RS buffer size = 311.72 MiB` | `buffers[]` category `rs` — **Qwen3.5 only** |
//! | Compute graph | `sched_reserve:` | `CUDA0 compute buffer size = 6360.13 MiB` | `buffers[]` category `compute` |
//! | Pinned host | `sched_reserve:` | `CUDA_Host compute buffer size = 4136.14 MiB` | `host_pinned_mib` — **not GPU** |
//! | MTP draft ctx | `common_speculative_init` + 2nd `llama_kv_cache` | `CUDA1 KV buffer size = 2048.00 MiB` (1 layer) | `mtp_context_mib` sum |
//! | Vision load | `load_hparams: model size:` | `model size: 1757.55 MiB` | `vision_mib` |
//! | CLIP compute | `reserve_compute_meta:` | `CUDA0 compute buffer size = 248.10 MiB` | `buffers[]` category `vision_compute` |
//! | Context cap | `srv load_model:` | `slot context (524288) exceeds training context (262144) - capping` | `effective_ctx` |
//! | Prompt cache ceiling | `srv load_model:` | `prompt cache is enabled, size limit: 8192 MiB` | `prompt_cache_limit_mib` |
//! | Ready | `llama_server:` | `model loaded` | parse trigger — aggregate lines **before** this |
//!
//! **MTP note:** draft context uses mix of GPU1 KV/compute + `CUDA_Host` pinned RAM. FIT/`llama-fit-params`
//! omits spec flags today — learned launch snapshot is authoritative when `--spec-type` is set.
//!
//! **Aggregation:** per-GPU NVML attribution = sum of all non-`CUDA_Host`/`CPU` buffer lines on that device.
//! Host forecast = CPU model buffers + all `CUDA_Host` + optional prompt-cache limit.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::fit_scanner::{parse_all_memory_breakdown_tables, GpuComponentMib};

pub const PARSER_GGML_GENERIC_V1: &str = "ggml_generic_v1";
pub const PROFILE_QWEN36_27B_MTP: &str = "QWEN3.6-27B MTP";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BufferLine {
    pub device: String,
    pub category: String,
    pub mib: f64,
    /// Original log tag (`load_tensors`, `sched_reserve`, …).
    pub source: String,
}

/// One device line of a fit attempt:
/// `- CUDA0 (...):  97475 total,   6962 used,  89881 free vs. target of   2160`
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FitDevicePlacement {
    pub device: String,
    pub used_mib: f64,
    pub free_mib: f64,
    pub target_mib: f64,
}

/// One `-fit` attempt. The engine retries placement near the VRAM margin, so a launch can
/// print several; the last one is what it actually used, and the sequence is the shrink
/// trajectory that produced the speed cliff.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FitAttempt {
    pub projected_mib: f64,
    pub free_mib: f64,
    /// false = "no changes needed"; true = it had to change parameters to fit.
    pub changed: bool,
    /// Single-device form: `will leave 17902 >= 2160 MiB of free device memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub will_leave_mib: Option<f64>,
    pub devices: Vec<FitDevicePlacement>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LaunchMemorySnapshot {
    pub parser_id: String,
    /// Human reference profile when heuristics match (e.g. QWEN3.6-27B MTP).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_ctx: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_ctx: Option<u32>,
    /// Sum of GPU-resident buffers (CUDA* devices).
    pub vram_mib: f64,
    pub gpu_breakdown_mib: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_components_mib: Option<Vec<GpuComponentMib>>,
    /// CPU + pinned host buffers (MiB).
    pub host_mib: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_components_mib: Option<GpuComponentMib>,
    pub host_pinned_mib: f64,
    /// Host-resident lookup table (Engram / PLE) in MiB — the sum of tensors the
    /// engine marked `lazy read enabled`. Lives on the host by design, never a spill.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engram_mib: Option<f64>,
    /// Compute-buffer MiB borrowed by the MoE cache during small-ubatch generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moe_borrow_mib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtp_estimate_mib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtp_context_mib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_estimate_mib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_mib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache_limit_mib: Option<f64>,
    /// The engine's own fit verdict (`-fit on`): how much it projected to place on the
    /// devices, and how much free device memory it compared against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit_projected_mib: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit_free_device_mib: Option<f64>,
    /// `Some(false)` when it said "no changes needed"; `Some(true)` when it had to shrink
    /// something to fit (the speed cliff: model loads, tokens/s falls).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit_changed: Option<bool>,
    /// Every fit attempt the engine printed, in order. The last one is what it ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fit_attempts: Vec<FitAttempt>,
    pub buffers: Vec<BufferLine>,
    pub phase: String,
    pub measured_at: String,
}

/// True when a stderr line should be kept in the launch-learn buffer (ggml master/tom).
pub fn is_launch_memory_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("load_tensors:")
        || lower.contains("llama_kv_cache:")
        || lower.contains("llama_memory_recurrent:")
        || lower.contains("llama_dsv4_comp_state:")
        || lower.contains("sched_reserve:")
        || lower.contains("reserve_compute_meta:")
        || lower.contains("estimated memory usage of mtp context")
        || lower.contains("estimated worst-case memory usage of mmproj")
        || lower.contains("load_hparams: model size:")
        || lower.contains("prompt cache is enabled")
        || lower.contains("exceeds the training context")
        || lower.contains("common_speculative_init")
        || lower.contains("loading draft model")
        || lower.contains("speculative decoding context initialized")
        || lower.contains("llama_server: model loaded")
        || lower.contains("general.architecture")
        || lower.contains("projected to use")
        || lower.contains("common_memory_breakdown_print")
        || lower.contains("memory breakdown")
        // Lookup-table announcement: `add: tensor per_layer_token_embd.weight (size = N MiB) lazy read enabled`
        || lower.contains("lazy read enabled")
        // Draft GGUF size line (e.g. `print_info: file size = 10.53 GiB`) after draft load
        || (lower.contains("print_info:") && lower.contains("file size"))
}

/// Sum the sizes of tensors the engine marked `lazy read enabled`.
///
/// llama.cpp does that only for per-layer embedding tables (DeepSeek Engram, Qwen PLE),
/// so this is the lookup table size without reading the GGUF header at all.
fn parse_lookup_table_mib(region: &str) -> Option<f64> {
    let mut total = 0.0_f64;
    let mut found = false;
    for line in region.lines() {
        if !line.contains("lazy read enabled") {
            continue;
        }
        let Some(at) = line.find("(size = ") else {
            continue;
        };
        let rest = &line[at + "(size = ".len()..];
        let Some(num) = rest.split_whitespace().next() else {
            continue;
        };
        if let Ok(mib) = num.parse::<f64>() {
            total += mib;
            found = true;
        }
    }
    found.then_some(total)
}

fn extract_number(s: &str) -> Option<f64> {
    let mut num = String::new();
    let mut seen_digit = false;
    let mut seen_dot = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num.push(ch);
            seen_digit = true;
        } else if ch == '.' && seen_digit && !seen_dot {
            num.push(ch);
            seen_dot = true;
        } else if seen_digit {
            break;
        }
    }
    if num.is_empty() {
        return None;
    }
    num.parse().ok()
}

fn parse_buffer_size_mib(line: &str) -> Option<f64> {
    let lower = line.to_ascii_lowercase();
    let idx = lower.rfind("buffer size =")?;
    extract_number(line.get(idx..)?.trim_start_matches(|c: char| !c.is_ascii_digit() && c != '.'))
}

fn extract_cuda_device_token(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while let Some(rel) = lower[i..].find("cuda") {
        let start = i + rel;
        let after = start + 4;
        if after < bytes.len() && bytes[after].is_ascii_digit() {
            let mut end = after;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            return Some(format!("CUDA{}", &lower[after..end]));
        }
        i = after;
    }
    None
}

fn device_from_padding_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.contains("Meta()") || trimmed.contains("Meta device") {
        return Some("Meta".to_string());
    }
    if trimmed.contains("CUDA_Host") {
        return Some("CUDA_Host".to_string());
    }
    if let Some(cuda) = extract_cuda_device_token(trimmed) {
        return Some(cuda);
    }
    if trimmed.contains("CPU") {
        return Some("CPU".to_string());
    }
    None
}

/// `creating a Meta device for tensor parallelism from N devices`
fn parse_tensor_meta_gpu_count(output: &str) -> Option<usize> {
    for line in output.lines() {
        let lower = line.to_lowercase();
        let Some(rest) = lower.split("tensor parallelism from ").nth(1) else {
            continue;
        };
        if let Some(n) = extract_number(rest) {
            let count = n as usize;
            if count >= 2 {
                return Some(count);
            }
        }
    }
    None
}

fn push_buffer(
    buffers: &mut Vec<BufferLine>,
    per_gpu: &mut HashMap<String, f64>,
    host_cpu: &mut f64,
    host_pinned: &mut f64,
    device: &str,
    category: &str,
    mib: f64,
    source: &str,
) {
    // A second context re-runs `sched_reserve` for the same device with the same size; summing
    // both would invent a duplicate allocation. A different size is kept (a real second context
    // has its own value), so only an identical repeat is skipped.
    if category == "compute" {
        if let Some(last) = buffers
            .iter()
            .rev()
            .find(|b| b.device == device && b.category == "compute" && b.source == source)
        {
            if (last.mib - mib).abs() < 0.01 {
                return;
            }
        }
    }
    buffers.push(BufferLine {
        device: device.to_string(),
        category: category.to_string(),
        mib,
        source: source.to_string(),
    });
    match device {
        "CUDA_Host" => *host_pinned += mib,
        "CPU" => *host_cpu += mib,
        "Meta" => {
            *per_gpu.entry("Meta".to_string()).or_insert(0.0) += mib;
        }
        d if d.starts_with("CUDA") => {
            *per_gpu.entry(d.to_string()).or_insert(0.0) += mib;
        }
        _ => {}
    }
}

/// Tensor-parallel `Meta()` size is one GPU's shard — replicate onto CUDA0..N-1.
fn expand_meta_device(
    buffers: &mut Vec<BufferLine>,
    per_gpu: &mut HashMap<String, f64>,
    gpu_count: usize,
) {
    let Some(meta_mib) = per_gpu.remove("Meta") else {
        return;
    };
    if gpu_count < 2 || meta_mib <= 0.0 {
        per_gpu.insert("Meta".to_string(), meta_mib);
        return;
    }
    let meta_bufs: Vec<BufferLine> = buffers.iter().filter(|b| b.device == "Meta").cloned().collect();
    buffers.retain(|b| b.device != "Meta");
    for i in 0..gpu_count {
        let name = format!("CUDA{i}");
        *per_gpu.entry(name.clone()).or_insert(0.0) += meta_mib;
        for b in &meta_bufs {
            buffers.push(BufferLine {
                device: name.clone(),
                category: b.category.clone(),
                mib: b.mib,
                source: b.source.clone(),
            });
        }
    }
}

fn detect_architecture(output: &str) -> Option<String> {
    for line in output.lines() {
        if line.contains("general.architecture") {
            if let Some(rest) = line.split('=').nth(1) {
                let arch = rest.trim().trim_matches(|c| c == '"' || c == '\'');
                if !arch.is_empty() {
                    return Some(arch.to_string());
                }
            }
        }
        if line.contains("print_info: arch") {
            if let Some(rest) = line.split('=').nth(1) {
                let arch = rest.trim();
                if !arch.is_empty() {
                    return Some(arch.to_string());
                }
            }
        }
    }
    None
}

fn detect_reference_profile(arch: Option<&str>, output: &str) -> Option<String> {
    let lower = output.to_lowercase();
    let is_mtp = lower.contains("draft-mtp")
        || lower.contains("estimated memory usage of mtp context")
        || lower.contains("common_speculative_init");
    let is_qwen35 = arch == Some("qwen35") || lower.contains("qwen35") || lower.contains("qwen3.6");
    if is_qwen35 && is_mtp {
        return Some(PROFILE_QWEN36_27B_MTP.to_string());
    }
    None
}

fn parse_ctx_cap(output: &str) -> (Option<u32>, Option<u32>) {
    for line in output.lines() {
        let lower = line.to_lowercase();
        if !lower.contains("exceeds the training context") && !lower.contains("capping") {
            continue;
        }
        let mut nums: Vec<u32> = Vec::new();
        for token in line.split(|c: char| !c.is_ascii_digit()) {
            if let Ok(n) = token.parse::<u32>() {
                if n >= 1024 {
                    nums.push(n);
                }
            }
        }
        if nums.len() >= 2 {
            return (Some(nums[0]), Some(nums[1]));
        }
    }
    (None, None)
}

fn gpu_indices(per_gpu: &HashMap<String, f64>) -> Vec<usize> {
    let mut idxs: Vec<usize> = per_gpu
        .keys()
        .filter_map(|k| k.strip_prefix("CUDA").and_then(|n| n.parse().ok()))
        .collect();
    idxs.sort_unstable();
    idxs
}

fn build_gpu_breakdown(per_gpu: &HashMap<String, f64>) -> Vec<f64> {
    let idxs = gpu_indices(per_gpu);
    if idxs.is_empty() {
        return Vec::new();
    }
    let max_idx = (*idxs.last().unwrap()).min(64);
    let mut out = vec![0.0; max_idx + 1];
    for (dev, mib) in per_gpu {
        if let Some(n) = dev.strip_prefix("CUDA").and_then(|s| s.parse::<usize>().ok()) {
            if n < out.len() {
                out[n] += mib;
            }
        }
    }
    out
}

fn components_from_buffers(buffers: &[BufferLine], gpu_count: usize) -> Option<Vec<GpuComponentMib>> {
    if gpu_count == 0 {
        return None;
    }
    let mut model = vec![0.0; gpu_count];
    let mut ctx = vec![0.0; gpu_count];
    let mut compute = vec![0.0; gpu_count];
    for b in buffers {
        let Some(idx) = b.device.strip_prefix("CUDA").and_then(|s| s.parse::<usize>().ok()) else {
            continue;
        };
        if idx >= gpu_count {
            continue;
        }
        match b.category.as_str() {
            "model" => model[idx] += b.mib,
            "kv" => ctx[idx] += b.mib,
            "rs" | "compute" | "vision" | "vision_compute" | "output" => compute[idx] += b.mib,
            _ => {}
        }
    }
    Some(
        (0..gpu_count)
            .map(|i| GpuComponentMib {
                model_mib: model[i],
                ctx_mib: ctx[i],
                compute_mib: compute[i],
            })
            .collect(),
    )
}

/// Host-side component split, built from the same buffer inventory as the GPUs.
///
/// `CUDA_Host` lines are the pinned host buffers the engine allocates for the graph and the
/// output; `CPU` lines are the host model copy and are not part of the engine's host budget.
fn host_components_from_buffers(buffers: &[BufferLine]) -> Option<GpuComponentMib> {
    let mut model = 0.0;
    let mut ctx = 0.0;
    let mut compute = 0.0;
    for b in buffers {
        if !b.device.contains("Host") {
            continue;
        }
        match b.category.as_str() {
            "model" => model += b.mib,
            "kv" => ctx += b.mib,
            "rs" | "compute" | "vision" | "vision_compute" | "output" => compute += b.mib,
            _ => {}
        }
    }
    (model + ctx + compute > 0.0).then_some(GpuComponentMib {
        model_mib: model,
        ctx_mib: ctx,
        compute_mib: compute,
    })
}
/// Parse stderr accumulated through load; prefer region before `model loaded`.
/// Read llama.cpp's own fit verdict from the load log.
///
/// `-fit on` prints, before the buffers:
///   projected to use 176042 MiB of device memory vs. 193840 MiB of free device memory
///   ... targets for free memory can be met on all devices, no changes needed
/// When it cannot meet the targets it shrinks parameters instead and the model still loads -
/// that is the performance cliff (smaller compute graph, slower tokens), and it is invisible in
/// the buffer inventory alone.
pub(crate) fn parse_fit_verdict(output: &str) -> Vec<FitAttempt> {
    let mut attempts: Vec<FitAttempt> = Vec::new();
    let mut pending_devices: Vec<FitDevicePlacement> = Vec::new();
    for line in output.lines() {
        let lower = line.to_lowercase();

        // `- CUDA0 (name):  97475 total,   6962 used,  89881 free vs. target of   2160`
        if lower.contains("total,") && lower.contains("used,") && lower.contains("vs. target of") {
            let numbers: Vec<f64> = line
                .split(|c: char| !c.is_ascii_digit() && c != '.')
                .filter(|part| !part.is_empty())
                .filter_map(|part| part.parse::<f64>().ok())
                .collect();
            // The device index is the first number only when the line starts with one;
            // `CUDA0` is parsed as 0 because the name follows, so take the last four numbers.
            if numbers.len() >= 4 {
                let tail = &numbers[numbers.len() - 4..];
                let device = extract_cuda_device_token(line).unwrap_or_default();
                pending_devices.push(FitDevicePlacement {
                    device: device.to_string(),
                    used_mib: tail[1],
                    free_mib: tail[2],
                    target_mib: tail[3],
                });
            }
            continue;
        }

        if let Some(pos) = lower.find("projected to use ") {
            let numbers: Vec<f64> = line
                .get(pos..)
                .unwrap_or("")
                .split(|c: char| !c.is_ascii_digit() && c != '.')
                .filter(|part| !part.is_empty())
                .filter_map(|part| part.parse::<f64>().ok())
                .collect();
            if numbers.len() >= 2 {
                let projected = numbers[0];
                let free = numbers[1];
                attempts.push(FitAttempt {
                    projected_mib: projected,
                    free_mib: free,
                    // It cannot meet the request as-is, so it will shrink something.
                    changed: projected > free,
                    will_leave_mib: None,
                    devices: std::mem::take(&mut pending_devices),
                });
            }
            continue;
        }

        if let Some(last) = attempts.last_mut() {
            // The same line can carry both the margin and the verdict
            // (`will leave 17902 >= 2160 MiB ... , no changes needed`), so these are
            // independent checks rather than else-if branches.
            if lower.contains("will leave") {
                let numbers: Vec<f64> = line
                    .split(|c: char| !c.is_ascii_digit() && c != '.')
                    .filter(|part| !part.is_empty())
                    .filter_map(|part| part.parse::<f64>().ok())
                    .collect();
                if let Some(first) = numbers.first() {
                    last.will_leave_mib = Some(*first);
                }
            }
            if lower.contains("no changes needed") || lower.contains("targets for free memory can be met") {
                last.changed = false;
            }
        }
    }

    attempts
}
/// Byte offset where the LAST launch in a slot log begins.
///
/// A slot's stderr is appended across relaunches into the same slot (and older files still hold
/// launches written before streams were rotated per launch), so a snapshot must describe the run
/// that just finished, never a mixture. Observed 2026-11-05: ctx 65536 and 262144 in one file,
/// and the parser returned the 65536 buffers for both — a flat learned curve.
fn last_launch_start(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    // Launch-level markers. Do NOT include the per-model `llama_model_loader: loaded meta data`:
    // a spec launch loads the draft model after the main one, and that marker would move the
    // parse start onto the draft, discarding the main model's buffers.
    const LAUNCH_MARKERS: [&str; 3] = [
        "llama_server: initializing",
        "ggml_cuda_init: found",
        "load_model: loading model",
    ];
    let mut last = None;
    for marker in LAUNCH_MARKERS {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(marker) {
            let at = from + pos;
            last = Some(last.map_or(at, |best: usize| best.max(at)));
            from = at + marker.len();
        }
    }
    if last.is_some() {
        return last;
    }
    // Truncated/dev logs that contain only the loader line: best effort.
    lower.rfind("llama_model_loader: loaded meta data")
}

pub fn parse_launch_memory_snapshot(output: &str) -> Option<LaunchMemorySnapshot> {
    // Only the launch that just finished.
    let launch_text = last_launch_start(output)
        .and_then(|idx| output.get(idx..))
        .unwrap_or(output);
    let marker = "model loaded";
    let parse_region = if let Some(idx) = launch_text.to_ascii_lowercase().find(marker) {
        launch_text.get(..idx).unwrap_or(launch_text)
    } else {
        launch_text
    };

    if !parse_region.to_lowercase().contains("buffer size =") {
        return None;
    }

    let fit_attempts = parse_fit_verdict(parse_region);
    let fit_projected_mib = fit_attempts.last().map(|a| a.projected_mib);
    let fit_free_device_mib = fit_attempts.last().map(|a| a.free_mib);
    let fit_changed = fit_attempts.last().map(|a| a.changed);

    let mut buffers: Vec<BufferLine> = Vec::new();
    let mut per_gpu: HashMap<String, f64> = HashMap::new();
    let mut host_cpu = 0.0_f64;
    let mut host_pinned = 0.0_f64;
    let mut mtp_estimate_mib = None;
    let mut vision_estimate_mib = None;
    let mut vision_mib = None;
    let mut prompt_cache_limit_mib = None;
    let mut past_spec_init = false;
    let mut mtp_extra_gpu = 0.0_f64;
    let mut mtp_extra_host = 0.0_f64;

    for line in parse_region.lines() {
        let lower = line.to_ascii_lowercase();

        if lower.contains("estimated memory usage of mtp context") {
            if let Some(pos) = lower.find(" is ") {
                mtp_estimate_mib = line.get(pos + 4..).and_then(extract_number);
            }
        }
        if lower.contains("estimated worst-case memory usage of mmproj") {
            if let Some(pos) = lower.find(" is ") {
                vision_estimate_mib = line.get(pos + 4..).and_then(extract_number);
            }
        }
        if lower.contains("load_hparams: model size:") {
            vision_mib = extract_number(line.split(':').next_back()?);
        }
        if lower.contains("prompt cache is enabled") && lower.contains("size limit:") {
            if let Some(pos) = lower.find("size limit:") {
                prompt_cache_limit_mib = line.get(pos + 11..).and_then(extract_number);
            }
        }
        // External draft (dflash/dspark/eagle) and embedded MTP all open after this.
        if lower.contains("common_speculative_init")
            || lower.contains("creating mtp draft context")
            || lower.contains("loading draft model")
        {
            past_spec_init = true;
        }

        let mib = match parse_buffer_size_mib(line) {
            Some(v) => v,
            None => continue,
        };
        let device = match device_from_padding_line(line) {
            Some(d) => d,
            None => continue,
        };

        let (category, source) = if lower.contains("load_tensors:") && lower.contains("model buffer") {
            ("model", "load_tensors")
        } else if lower.contains("llama_kv_cache:") && lower.contains("kv buffer") {
            ("kv", "llama_kv_cache")
        } else if lower.contains("llama_memory_recurrent:") {
            ("rs", "llama_memory_recurrent")
        } else if lower.contains("llama_dsv4_comp_state:") && lower.contains("buffer size") {
            // DeepSeek-V4 compressor/indexer state — real GPU self, missing from older parsers.
            ("rs", "llama_dsv4_comp_state")
        } else if lower.contains("reserve_compute_meta:") {
            ("vision_compute", "reserve_compute_meta")
        } else if lower.contains("layer_inp_dev_alloc:") && lower.contains("layer input buffer") {
            // DFlash target-feature buffer: a real per-device allocation.
            ("compute", "layer_input")
        } else if lower.contains("h_nextn_dev_alloc:") && lower.contains("h_nextn buffer") {
            // Baked-MTP head rows handed to the draft context.
            ("compute", "h_nextn")
        } else if lower.contains("sched_reserve:") {
            ("compute", "sched_reserve")
        } else if lower.contains("llama_context:") && lower.contains("output buffer") {
            ("output", "llama_context")
        } else {
            continue;
        };

        if past_spec_init {
            if device == "CUDA_Host" {
                mtp_extra_host += mib;
            } else if device.starts_with("CUDA") {
                mtp_extra_gpu += mib;
            }
        }

        push_buffer(
            &mut buffers,
            &mut per_gpu,
            &mut host_cpu,
            &mut host_pinned,
            &device,
            category,
            mib,
            source,
        );
    }

    let meta_gpus = parse_tensor_meta_gpu_count(parse_region)
        .or_else(|| per_gpu.contains_key("Meta").then_some(2));
    if let Some(n) = meta_gpus {
        expand_meta_device(&mut buffers, &mut per_gpu, n);
    }

    if per_gpu.is_empty() {
        return None;
    }

    let gpu_breakdown_mib = build_gpu_breakdown(&per_gpu);
    let vram_mib: f64 = gpu_breakdown_mib.iter().sum();
    if vram_mib <= 0.0 {
        return None;
    }

    let arch = detect_architecture(parse_region);
    let (requested_ctx, effective_ctx) = parse_ctx_cap(parse_region);
    let gpu_count = gpu_breakdown_mib.len();
    let gpu_components_mib = components_from_buffers(&buffers, gpu_count);

    // Host components come from the same `buffers[]` inventory as the GPUs. The memory-breakdown
    // table is printed *before* the last-launch marker, so it is not inside `parse_region` at all
    // — which is why the Host row never reached a launch row and the ubatch scaling stayed
    // one-sided. The table scan stays as a fallback for logs that do include it.
    let host_components_mib = host_components_from_buffers(&buffers)
        .or_else(|| parse_host_components_from_table(parse_region));

    let host_mib = host_cpu + host_pinned;
    let mtp_context_mib_final = if past_spec_init && (mtp_extra_gpu + mtp_extra_host) > 0.0 {
        Some(mtp_extra_gpu + mtp_extra_host)
    } else {
        mtp_estimate_mib
    };

    Some(LaunchMemorySnapshot {
        parser_id: PARSER_GGML_GENERIC_V1.to_string(),
        reference_profile: detect_reference_profile(arch.as_deref(), parse_region),
        architecture: arch,
        requested_ctx,
        effective_ctx,
        vram_mib,
        gpu_breakdown_mib,
        gpu_components_mib,
        host_mib,
        host_components_mib,
        host_pinned_mib: host_pinned,
        engram_mib: parse_lookup_table_mib(parse_region),
        moe_borrow_mib: None,
        mtp_estimate_mib,
        mtp_context_mib: mtp_context_mib_final,
        vision_estimate_mib,
        vision_mib,
        prompt_cache_limit_mib,
        fit_projected_mib,
        fit_free_device_mib,
        fit_changed,
        fit_attempts: fit_attempts.clone(),
        buffers,
        phase: "loaded".to_string(),
        measured_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

fn parse_host_components_from_table(output: &str) -> Option<GpuComponentMib> {
    // Do not gate this on the table parser having found the Host row: the row scan below is the
    // authoritative read, and the table parser has been returning None for `| - Host |` lines
    // (the host compute term then went missing from every launch row).
    if parse_all_memory_breakdown_tables(output).is_empty() {
        return None;
    }
    // Host row format: `269 = 137 + 0 + 131` embedded in line — scan last host row.
    for line in output.lines().rev() {
        let lower = line.to_lowercase();
        if !lower.contains("host") || lower.contains("cuda") || !line.contains('|') {
            continue;
        }
        if let Some(pos) = line.find('=') {
            let tail = &line[pos..];
            let parts: Vec<&str> = tail.split('+').map(|s| s.trim()).collect();
            if parts.len() >= 3 {
                let model_mib = extract_number(parts[0].split('=').next_back()?)?;
                let ctx_mib = extract_number(parts[1])?;
                let compute_mib = extract_number(parts[2])?;
                return Some(GpuComponentMib {
                    model_mib,
                    ctx_mib,
                    compute_mib,
                });
            }
        }
        break;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Host row of the memory-breakdown table is the only place the host compute term is
    /// printed. It has gone missing before (the row scan was gated on a table parse that
    /// returned None), which left every launch row without host components and made the ubatch
    /// scaling one-sided.
    #[test]
    fn host_components_come_from_the_breakdown_host_row() {
        let output = "\
0.00.322.155 I common_memory_breakdown_print: | memory breakdown [MiB] | total free self model context compute unaccounted |
0.00.322.160 I common_memory_breakdown_print: |   - CUDA0 (RTX PRO 6000) | 97859 = 95331 + (85420 =  9685 +   66134 +    9600) +      -82891 |
0.00.322.170 I common_memory_breakdown_print: |   - Host               |                  1230 =   397 +       0 +     832                |
0.01.979.408 I sched_reserve:  CUDA_Host compute buffer size =   832.19 MiB
";
        let host = parse_host_components_from_table(output).expect("host row");
        assert_eq!(host.model_mib, 397.0);
        assert_eq!(host.ctx_mib, 0.0);
        assert_eq!(host.compute_mib, 832.0);
    }

    const QWEN_LOAD_TAIL: &str = r#"0.00.000.000 I load_hparams: general.architecture = "qwen35"
0.01.878.440 I load_tensors:          CPU model buffer size =   682.03 MiB
0.01.878.441 I load_tensors:        CUDA0 model buffer size =  7788.32 MiB
0.01.878.442 I load_tensors:        CUDA1 model buffer size =  8598.61 MiB
0.05.518.272 I llama_kv_cache:      CUDA0 KV buffer size = 16384.00 MiB
0.05.696.565 I llama_kv_cache:      CUDA1 KV buffer size = 16384.00 MiB
0.05.861.522 I llama_memory_recurrent:      CUDA0 RS buffer size =   311.72 MiB
0.05.866.530 I llama_memory_recurrent:      CUDA1 RS buffer size =   286.78 MiB
0.06.231.477 I sched_reserve:      CUDA0 compute buffer size =  6360.13 MiB
0.06.231.483 I sched_reserve:      CUDA1 compute buffer size =  6360.13 MiB
0.06.231.485 I sched_reserve:  CUDA_Host compute buffer size =  4136.14 MiB
0.06.513.449 I common_speculative_init_result: creating MTP draft context
0.06.520.882 I llama_kv_cache:      CUDA1 KV buffer size =  2048.00 MiB
0.07.388.241 I sched_reserve:      CUDA1 compute buffer size =  4500.13 MiB
0.07.388.249 I sched_reserve:  CUDA_Host compute buffer size =  4196.14 MiB
0.07.390.092 I load_hparams: model size:         1757.55 MiB
0.08.937.638 I reserve_compute_meta:      CUDA0 compute buffer size =   248.10 MiB
0.08.940.260 W srv    load_model: the slot context (524288) exceeds the training context of the model (262144) - capping
0.10.288.375 I srv    load_model: prompt cache is enabled, size limit: 8192 MiB
0.10.334.874 I srv  llama_server: model loaded
"#;

    #[test]
    fn lookup_table_sums_lazy_tensors_only() {
        let region = "\
0.03 I add: tensor per_layer_token_embd.weight (size = 128910 MiB) lazy read enabled
0.03 I load_tensors:        CUDA0 model buffer size = 73127.60 MiB
0.04 I add: tensor other.weight (size = 12 MiB) loaded
";
        assert_eq!(parse_lookup_table_mib(region), Some(128910.0));
        assert_eq!(parse_lookup_table_mib("0.03 I load_tensors: CUDA0 = 1 MiB"), None);
    }

    #[test]
    fn parses_qwen36_mtp_buffer_inventory() {
        let snap = parse_launch_memory_snapshot(QWEN_LOAD_TAIL).expect("snapshot");
        assert_eq!(snap.parser_id, PARSER_GGML_GENERIC_V1);
        assert_eq!(snap.reference_profile.as_deref(), Some(PROFILE_QWEN36_27B_MTP));
        assert_eq!(snap.gpu_breakdown_mib.len(), 2);
        assert!(snap.vram_mib > 60_000.0);
        assert!(snap.host_pinned_mib > 8000.0);
        assert!(snap.host_mib >= 682.0);
        assert_eq!(snap.effective_ctx, Some(262144));
        assert_eq!(snap.requested_ctx, Some(524288));
        assert_eq!(snap.prompt_cache_limit_mib, Some(8192.0));
        assert!(snap.vision_mib.unwrap() > 1700.0);
    }

    #[test]
    fn launch_memory_line_matcher() {
        assert!(is_launch_memory_line(
            "0.01.878.441 I load_tensors: CUDA0 model buffer size = 7788.32 MiB"
        ));
        assert!(!is_launch_memory_line("0.10.334.904 I srv  update_slots: all slots are idle"));
    }

    #[test]
    fn parses_tensor_split_meta_device_as_per_gpu() {
        const TENSOR: &str = r#"0.00 I llama_prepare_model_devices: creating a Meta device for tensor parallelism from 2 devices:
0.00 I llama_prepare_model_devices: - device 0: CUDA0
0.00 I llama_prepare_model_devices: - device 1: CUDA1
0.00 I load_tensors:   CPU_Mapped model buffer size =   994.63 MiB
0.00 I load_tensors:       Meta() model buffer size = 10238.65 MiB
0.00 I llama_kv_cache:     Meta() KV buffer size =  2176.00 MiB
0.00 I llama_memory_recurrent:     Meta() RS buffer size =    74.81 MiB
0.00 I sched_reserve:     Meta() compute buffer size =  1136.31 MiB
0.00 I sched_reserve:  CUDA_Host compute buffer size =   444.32 MiB
0.00 I reserve_compute_meta:      CUDA0 compute buffer size =   248.10 MiB
0.00 I srv  llama_server: model loaded
"#;
        let snap = parse_launch_memory_snapshot(TENSOR).expect("tensor snapshot");
        assert_eq!(snap.gpu_breakdown_mib.len(), 2);
        assert!((snap.gpu_breakdown_mib[1] - 13625.77).abs() < 0.2);
        assert!((snap.gpu_breakdown_mib[0] - (13625.77 + 248.10)).abs() < 0.2);
        assert!(snap.vram_mib > 27_000.0);
        assert!(snap.vram_mib < 28_000.0);
        assert!(snap.host_mib > 1400.0);
    }

    #[test]
    fn a_spec_launch_keeps_both_models_and_dedups_a_re_reserve() {
        const SPEC: &str = r#"0.00 I srv    load_model: loading model 'main.gguf'
0.00 I load_tensors:        CUDA0 model buffer size = 1000.00 MiB
0.01 I llama_kv_cache:      CUDA0 KV buffer size =  100.00 MiB
0.01 I sched_reserve:      CUDA0 compute buffer size =   50.00 MiB
0.02 I common_speculative_init_result: loading draft model 'draft.gguf'
0.02 I load_tensors:        CUDA0 model buffer size =  200.00 MiB
0.03 I llama_kv_cache:      CUDA0 KV buffer size =   10.00 MiB
0.03 I sched_reserve:      CUDA0 compute buffer size =   10.00 MiB
0.04 I layer_inp_dev_alloc:      CUDA0 layer input buffer size =    5.00 MiB (1 layers)
0.04 I sched_reserve:      CUDA0 compute buffer size =   10.00 MiB
0.05 I srv  server_run_i: model loaded
"#;
        let snap = parse_launch_memory_snapshot(SPEC).expect("spec snapshot");
        // Main + draft model/KV/compute; the re-reserve is the same 10 MiB, not an extra 10.
        assert!((snap.vram_mib - 1375.0).abs() < 0.1, "vram {}", snap.vram_mib);
        assert_eq!(snap.gpu_breakdown_mib, vec![1375.0]);
    }

    /// A slot's stderr is appended across relaunches into the same slot. The snapshot must
    /// describe the launch that just finished: measured 2026-11-05, the 65536 run and the
    /// 262144 run landed in one file and the second learned row recorded the first one's
    /// KV (960 MiB instead of 3,840), which flattened the learned curve.
    #[test]
    fn a_relaunched_slot_log_snapshots_only_the_last_launch() {
        const TWO_LAUNCHES: &str = r#"0.00 I srv  llama_server: initializing ...
0.00 I load_tensors: CUDA0 model buffer size = 18290.83 MiB
0.00 I load_tensors: CUDA1 model buffer size = 17318.97 MiB
0.00 I llama_kv_cache: CUDA0 KV buffer size =   768.00 MiB
0.00 I llama_kv_cache: CUDA1 KV buffer size =   768.00 MiB
0.00 I llama_kv_cache: CUDA0 KV buffer size =   192.00 MiB
0.00 I llama_kv_cache: CUDA1 KV buffer size =   192.00 MiB
0.00 I srv    load_model: initializing, n_slots = 1, n_ctx_slot = 65536, kv_unified = 'false'
0.00 I srv  server_run_i: model loaded
0.02 I srv  update_slots: all slots are idle
0.00 I srv  llama_server: initializing ...
0.00 I load_tensors: CUDA0 model buffer size = 18290.83 MiB
0.00 I load_tensors: CUDA1 model buffer size = 17318.97 MiB
0.00 I llama_kv_cache: CUDA0 KV buffer size =  3072.00 MiB
0.00 I llama_kv_cache: CUDA1 KV buffer size =  3072.00 MiB
0.00 I llama_kv_cache: CUDA0 KV buffer size =   768.00 MiB
0.00 I llama_kv_cache: CUDA1 KV buffer size =   768.00 MiB
0.00 I srv    load_model: initializing, n_slots = 1, n_ctx_slot = 262144, kv_unified = 'false'
0.00 I srv  server_run_i: model loaded
"#;
        let snap = parse_launch_memory_snapshot(TWO_LAUNCHES).expect("second launch snapshot");
        // 3072 + 768 per card, not the 768 + 192 the first launch wrote.
        let kv0 = snap
            .gpu_components_mib
            .as_ref()
            .map(|rows| rows[0].ctx_mib)
            .unwrap_or_default();
        assert!((kv0 - 3840.0).abs() < 1.0, "ctx_mib was {kv0}");
        assert!(snap.vram_mib > 43_000.0 && snap.vram_mib < 43_600.0, "vram {}", snap.vram_mib);
    }
}
#[cfg(test)]
mod fit_verdict_tests {
    use super::parse_fit_verdict;

    #[test]
    fn reads_the_projection_and_the_no_change_verdict() {
        let log = "\
common_params_fit_impl: - CUDA0 (RTX PRO 6000): 97475 total, 80524 used, 16394 free vs. target of 1024
common_params_fit_impl: projected to use 176042 MiB of device memory vs. 193840 MiB of free device memory
common_fit_params: targets for free memory can be met on all devices, no changes needed
common_fit_params: successfully fit params to free device memory";
        let attempts = parse_fit_verdict(log);
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].projected_mib, 176042.0);
        assert_eq!(attempts[0].free_mib, 193840.0);
        assert!(!attempts[0].changed);
        assert_eq!(attempts[0].devices.len(), 1);
        assert_eq!(attempts[0].devices[0].used_mib, 80524.0);
    }

    #[test]
    fn collects_every_attempt_in_order() {
        let log = "\
common_params_fit_impl: projected to use 80000 MiB of device memory vs. 90000 MiB of free device memory
common_fit_params: targets for free memory can be met on all devices, no changes needed
common_init_: fitting params to device memory ...
common_params_fit_impl: projected to use 95000 MiB of device memory vs. 90000 MiB of free device memory
common_fit_params: successfully fit params to free device memory";
        let attempts = parse_fit_verdict(log);
        assert_eq!(attempts.len(), 2);
        assert!(!attempts[0].changed);
        assert!(attempts[1].changed);
    }

    #[test]
    fn captures_multi_device_placement() {
        let log = "\
0.00.430.703 I common_params_fit_impl: projected memory use with initial parameters [MiB]:
0.00.430.708 I common_params_fit_impl:   - CUDA0 (NVIDIA RTX PRO 6000):  97859 total,   6263 used,  88755 free vs. target of   2160
0.00.430.708 I common_params_fit_impl:   - CUDA1 (NVIDIA RTX PRO 6000):  97859 total,   7592 used,  87450 free vs. target of   1024
0.00.430.709 I common_params_fit_impl: projected to use 13855 MiB of device memory vs. 190062 MiB of free device memory
0.00.430.709 I common_params_fit_impl: targets for free memory can be met on all devices, no changes needed";
        let attempts = parse_fit_verdict(log);
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].devices.len(), 2);
        assert_eq!(attempts[0].devices[1].used_mib, 7592.0);
    }

    #[test]
    fn a_run_without_fit_lines_reports_nothing() {
        assert!(parse_fit_verdict("buffer size = 100 MiB").is_empty());
    }
}
