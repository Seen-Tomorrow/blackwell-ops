//! Per-device calibration of what a launch costs beyond its own buffers.
//!
//! The engine prints its buffer inventory at load (`model`, `KV`, `compute` per device) and
//! `launch_memory_parse` turns those into MiB. NVML reports what the device actually holds.
//!
//! ```text
//! residual_i = (used_after - used_before) - sum(parsed buffers on device i)
//! ```
//!
//! The **delta around the launch** is the whole point. An absolute reading mixes in whatever
//! else holds memory on the card — a browser, a desktop compositor, a stale engine — and on
//! this box that drift is over a gigabyte and keeps growing while the engine sits idle with
//! no requests. `note_baseline` samples immediately before spawn, `capture` right after the
//! buffer inventory is parsed.
//!
//! Per-process memory is not available on WDDM (`usedGpuMemory` comes back NOT_AVAILABLE,
//! `nvidia-smi` prints `[N/A]`), so a device-level difference is the only way to measure it
//! without TCC.
//!
//! Store: `{app_root}/config/cache/gpu-calibration.json`. Separate from `learned-vram.json`
//! on purpose — this is infrastructure calibration, not a model measurement, and deleting
//! the file only forces re-sampling.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const SAMPLES_PER_DEVICE: usize = 10;
/// A plain launch's CUDA context + graph slack is ~0.4-2.5 GiB; anything above 4 GiB is
/// poisoned (e.g. an unattributed `-cmoe` expert cache or concurrent GPU activity).
const MAX_PLAUSIBLE_RESIDUAL_MIB: f64 = 6144.0;

static LAUNCH_BASELINES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<usize, std::collections::BTreeMap<u32, u64>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Remember per-device usage immediately before an engine is spawned.
pub fn note_baseline(slot_idx: usize) {
    let Some(samples) = crate::nvml_metrics::scan() else {
        return;
    };
    let mut used = std::collections::BTreeMap::new();
    for gpu in &samples {
        used.insert(gpu.index, gpu.memory_used_mib);
    }
    if let Ok(mut guard) = LAUNCH_BASELINES.lock() {
        guard.insert(slot_idx, used);
    }
}

/// Drop a baseline for a launch that never produced buffers (spawn failure, cancel).
pub fn forget_baseline(slot_idx: usize) {
    if let Ok(mut guard) = LAUNCH_BASELINES.lock() {
        guard.remove(&slot_idx);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationSample {
    /// `nvml_used - buffers`, MiB.
    pub residual_mib: f64,
    /// Processes NVML attributes to this device, with their size when the driver reports
    /// one. Populated under TCC; WDDM returns no sizes, so the list only carries pids.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<ProcessShare>,
    pub buffers_mib: f64,
    pub used_mib: f64,
    pub capacity_mib: f64,
    pub model: String,
    pub driver_model: String,
    pub taken_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessShare {
    pub pid: u32,
    /// MiB when the driver reports it (TCC), `None` under WDDM.
    pub used_mib: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceCalibration {
    pub samples: Vec<CalibrationSample>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CalibrationStore {
    /// Device index (as NVML enumerates) → samples, newest last.
    pub devices: std::collections::BTreeMap<u32, DeviceCalibration>,
}

/// Median residual per device plus sample count — what the planner should use.
#[derive(Debug, Clone, Serialize)]
pub struct DeviceCalibrationSummary {
    pub index: u32,
    pub median_residual_mib: f64,
    pub samples: usize,
    pub last_capacity_mib: f64,
    pub driver_model: String,
    pub last_taken_at: String,
}

fn store_path() -> PathBuf {
    crate::config::cache_dir().join("gpu-calibration.json")
}

fn load_store() -> CalibrationStore {
    let path = store_path();
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_store(store: &CalibrationStore) -> Result<(), String> {
    crate::fs_util::write_json_atomic(&store_path(), store)
}

/// Buffers parsed for one device index, excluding host-side rows.
fn buffers_by_device(
    snapshot: &crate::launch_memory_parse::LaunchMemorySnapshot,
) -> std::collections::BTreeMap<u32, f64> {
    let mut per: std::collections::BTreeMap<u32, f64> = std::collections::BTreeMap::new();
    for line in &snapshot.buffers {
        let Some(rest) = line.device.strip_prefix("CUDA") else {
            // CUDA_Host and CPU rows are not device memory.
            continue;
        };
        let Ok(index) = rest.parse::<u32>() else {
            continue;
        };
        *per.entry(index).or_insert(0.0) += line.mib;
    }
    per
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = values.len() / 2;
    if values.len() % 2 == 0 {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    }
}

fn summarize(store: &CalibrationStore) -> Vec<DeviceCalibrationSummary> {
    store
        .devices
        .iter()
        .filter_map(|(index, device)| {
            let mut residuals: Vec<f64> = device
                .samples
                .iter()
                .map(|s| s.residual_mib)
                .filter(|r| r.is_finite() && *r >= 0.0 && *r <= MAX_PLAUSIBLE_RESIDUAL_MIB)
                .collect();
            if residuals.is_empty() {
                return None;
            }
            let last = device.samples.last()?;
            let count = residuals.len();
            let median_residual_mib = median(&mut residuals);
            Some(DeviceCalibrationSummary {
                index: *index,
                median_residual_mib,
                samples: count,
                last_capacity_mib: last.capacity_mib,
                driver_model: last.driver_model.clone(),
                last_taken_at: last.taken_at.clone(),
            })
        })
        .collect()
}

/// Sample every device a launch touched. Called once, right after the buffer inventory is
/// parsed — later the KV cache has grown and the difference stops being runtime overhead.
pub fn capture(
    model_path: &str,
    slot_idx: usize,
    snapshot: &crate::launch_memory_parse::LaunchMemorySnapshot,
) -> Result<(), String> {
    let buffers = buffers_by_device(snapshot);
    if buffers.is_empty() {
        return Ok(());
    }
    let Some(samples) = crate::nvml_metrics::scan() else {
        return Ok(());
    };
    let baseline = LAUNCH_BASELINES
        .lock()
        .ok()
        .and_then(|mut g| g.remove(&slot_idx));

    let mut shares_per_device: std::collections::BTreeMap<u32, Vec<ProcessShare>> =
        std::collections::BTreeMap::new();
    for share in crate::gpu_process_mem::get_gpu_process_memory() {
        shares_per_device.entry(share.gpu_index).or_default().push(ProcessShare {
            pid: share.pid,
            used_mib: share.used_mib,
        });
    }

    let mut store = load_store();
    let taken_at = chrono::Local::now().to_rfc3339();
    let mut recorded = 0usize;

    for gpu in &samples {
        let Some(&buffers_mib) = buffers.get(&gpu.index) else {
            continue;
        };
        if buffers_mib <= 0.0 {
            continue;
        }
        // Delta around the launch: `after - before` is what OUR engine added, so a
        // browser or a desktop compositor holding memory on the same card cancels out.
        let after_mib = gpu.memory_used_mib as f64;
        let before_mib = baseline.as_ref().and_then(|b| b.get(&gpu.index)).map(|v| *v as f64);
        // No usable baseline means the delta is unknown: skip. Falling back to the absolute
        // reading stored the desktop and the browser as if the engine had allocated them (a
        // 1.2B launch once recorded 1,866 MiB of "residual" that way), and the median then
        // reserved that much on every plan.
        let Some(before) = before_mib.filter(|before| after_mib >= *before) else {
            continue;
        };
        let used_mib = after_mib - before;
        // A launch cannot hold less than its own buffers; if NVML says so, the sample is
        // taken while the allocation is still settling and must not be stored.
        if used_mib < buffers_mib {
            continue;
        }
        let residual_mib = used_mib - buffers_mib;
        if residual_mib > MAX_PLAUSIBLE_RESIDUAL_MIB {
            continue;
        }
        let device = store.devices.entry(gpu.index).or_default();
        device.samples.push(CalibrationSample {
            residual_mib,
            processes: shares_per_device.get(&gpu.index).cloned().unwrap_or_default(),
            buffers_mib,
            used_mib,
            capacity_mib: gpu.memory_total_mib as f64,
            model: model_path.to_string(),
            driver_model: gpu.driver_model.clone(),
            taken_at: taken_at.clone(),
        });
        if device.samples.len() > SAMPLES_PER_DEVICE {
            let drop = device.samples.len() - SAMPLES_PER_DEVICE;
            device.samples.drain(0..drop);
        }
        recorded += 1;
    }

    if recorded == 0 {
        return Ok(());
    }
    save_store(&store)
}

/// Record one residual from a measured pair (`pre_launch` → `ready` snapshots).
///
/// The value is `used(ready) - used(pre) - buffers(ready)` per device: the delta is what our
/// engine added, so a browser or the desktop compositor cancels out, and the buffers are the
/// engine's own inventory from the same moment. This is the same arithmetic as `capture`, but
/// with the baseline read from a file instead of an in-memory map — so a missed baseline can
/// never fall back to the absolute device reading (which is how a sample ends up at 11 MiB).
pub fn record_pair_residual(args: PairResidual) -> Result<(), String> {
    if args.buffers_mib <= 0.0 || args.used_mib < args.buffers_mib {
        return Ok(());
    }
    let residual_mib = args.used_mib - args.buffers_mib;
    if residual_mib > MAX_PLAUSIBLE_RESIDUAL_MIB {
        return Ok(());
    }
    let mut store = load_store();
    let device = store.devices.entry(args.device_index).or_default();
    device.samples.push(CalibrationSample {
        residual_mib: args.used_mib - args.buffers_mib,
        processes: Vec::new(),
        buffers_mib: args.buffers_mib,
        used_mib: args.used_mib,
        capacity_mib: args.capacity_mib,
        model: args.model_path,
        driver_model: args.driver_model,
        taken_at: args.taken_at,
    });
    if device.samples.len() > SAMPLES_PER_DEVICE {
        let drop = device.samples.len() - SAMPLES_PER_DEVICE;
        device.samples.drain(0..drop);
    }
    save_store(&store)
}

pub struct PairResidual {
    pub device_index: u32,
    pub buffers_mib: f64,
    pub used_mib: f64,
    pub capacity_mib: f64,
    pub model_path: String,
    pub driver_model: String,
    pub taken_at: String,
}

pub fn calibration_summary() -> Vec<DeviceCalibrationSummary> {
    summarize(&load_store())
}

#[tauri::command]
pub async fn get_gpu_calibration() -> Result<Vec<DeviceCalibrationSummary>, String> {
    tokio::task::spawn_blocking(calibration_summary)
        .await
        .map_err(|e| format!("get_gpu_calibration task panicked: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(residual: f64) -> CalibrationSample {
        CalibrationSample {
            residual_mib: residual,
            processes: Vec::new(),
            buffers_mib: 1000.0,
            used_mib: 1000.0 + residual,
            capacity_mib: 97887.0,
            model: "m".into(),
            driver_model: "WDDM".into(),
            taken_at: "t".into(),
        }
    }    #[test]
    fn median_ignores_the_outlier_from_a_noisy_launch() {
        let mut values = vec![550.0, 618.0, 2450.0];
        assert_eq!(median(&mut values), 618.0);
    }

    #[test]
    fn summary_reports_the_median_and_sample_count() {
        let mut store = CalibrationStore::default();
        store.devices.insert(
            0,
            DeviceCalibration {
                samples: vec![sample(550.0), sample(618.0), sample(2450.0)],
            },
        );
        let summary = summarize(&store);
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].median_residual_mib, 618.0);
        assert_eq!(summary[0].samples, 3);
    }

    #[test]
    fn host_rows_are_not_device_buffers() {
        use crate::launch_memory_parse::{BufferLine, LaunchMemorySnapshot};
        let snapshot = LaunchMemorySnapshot {
            parser_id: "t".into(),
            reference_profile: None,
            architecture: None,
            requested_ctx: None,
            buffers: vec![
                BufferLine { device: "CUDA0".into(), category: "model".into(), mib: 100.0, source: "load_tensors".into() },
                BufferLine { device: "CUDA0".into(), category: "compute".into(), mib: 50.0, source: "sched_reserve".into() },
                BufferLine { device: "CUDA_Host".into(), category: "compute".into(), mib: 900.0, source: "sched_reserve".into() },
                BufferLine { device: "CPU".into(), category: "model".into(), mib: 400.0, source: "load_tensors".into() },
            ],
            ..Default::default()
        };
        let per = buffers_by_device(&snapshot);
        assert_eq!(per.get(&0).copied(), Some(150.0));
        assert_eq!(per.len(), 1);
    }

    #[test]
    fn summarize_ignores_poisoned_residuals_above_6144_mib() {
        let mut store = CalibrationStore::default();
        store.devices.insert(
            0,
            DeviceCalibration {
                samples: vec![sample(600.0), sample(9691.0), sample(12117.0), sample(700.0)],
            },
        );
        let summary = summarize(&store);
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].samples, 2);
        assert_eq!(summary[0].median_residual_mib, 650.0);
    }
}
