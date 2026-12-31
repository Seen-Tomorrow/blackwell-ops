//! Zero-overhead screen recorder for benchmarking & social sharing (X / YouTube / Discord).
//!
//! Architecture (empirically tuned on 31.6K tok/s LFM2.5-1.2B ×128):
//! - Headless `ffmpeg` via `std::process::Command` + `CREATE_NO_WINDOW` (release-safe; no live
//!   preview canvas, no DWM double-composite).
//! - DXGI Desktop Duplication (`ddagrab`) cropped directly to the exact Blackwell OPS window or
//!   Fusion bezel rect (no full-desktop 7680×2160 waste, even-aligned physical pixels).
//! - Auto-selects an **idle** NVIDIA GPU's dedicated NVENC silicon (`h264_nvenc` / `hevc_nvenc` /
//!   `av1_nvenc` via direct `BGRA -> hwupload_cuda`, zero CPU color conversion) for universal
//!   X-ready H.264 `yuv420p` MP4s, or zero-copy D3D11 AMD iGPU `hevc_amf` when selected/fallback.
//! - Strictly pins the capture/mux process to the non-V-Cache compute CCD (CCD1 on 9950X3D) via
//!   `SetProcessAffinityMask` + `BELOW_NORMAL_PRIORITY_CLASS`, keeping CCD0 untouched for engines.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};

use crate::engine::AppContext;
use crate::engine_stack::SlotStatus;
use crate::output_console::{
    emit_blackwell_output_console_utils_line, BlackwellOutputConsoleLineStyle,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Event emitted whenever recording state changes (start, stop, or unexpected ffmpeg exit).
pub const EVENT_SCREEN_RECORD_STATUS: &str = "screen-record-status";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenRecordProbe {
    pub available: bool,
    pub ffmpeg_path: Option<String>,
    pub has_nvenc_h264: bool,
    pub has_nvenc_hevc: bool,
    pub has_nvenc_av1: bool,
    pub has_amf_hevc: bool,
    pub gpu_count: usize,
    pub ccd_pinned_supported: bool,
    pub default_output_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenRecordStatus {
    pub recording: bool,
    pub started_at_ms: Option<u64>,
    pub elapsed_ms: u64,
    pub output_path: Option<String>,
    pub last_output_path: Option<String>,
    pub last_file_bytes: Option<u64>,
    pub last_duration_ms: Option<u64>,
    pub encoder_used: Option<String>,
    pub gpu_index: Option<usize>,
    pub ccd_pinned: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub target: Option<String>,
    pub error: Option<String>,
}

impl Default for ScreenRecordStatus {
    fn default() -> Self {
        Self {
            recording: false,
            started_at_ms: None,
            elapsed_ms: 0,
            output_path: None,
            last_output_path: None,
            last_file_bytes: None,
            last_duration_ms: None,
            encoder_used: None,
            gpu_index: None,
            ccd_pinned: false,
            width: None,
            height: None,
            fps: None,
            target: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ScreenCropRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenRecordStartRequest {
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_encoder")]
    pub encoder: String,
    #[serde(default = "default_target")]
    pub target: String,
    /// `"master"` (X Master: CQ 10 + AQ + BT.709 + 2× chroma-preserving upscale when <=1080p),
    /// `"native"` (1× HQ: CQ 12 + AQ + BT.709), or `"compact"` (1× small: CQ 18 + BT.709).
    #[serde(default = "default_quality")]
    pub quality: String,
    #[serde(default)]
    pub crop_rect: Option<ScreenCropRect>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub output_dir: Option<String>,
}

fn default_fps() -> u32 {
    60
}
fn default_encoder() -> String {
    "auto".to_string()
}
fn default_target() -> String {
    "fusion".to_string()
}
fn default_quality() -> String {
    "master".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordQuality {
    Master,
    Native,
    Compact,
}

impl RecordQuality {
    fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "native" | "1x" | "hq" => Self::Native,
            "compact" | "small" | "light" => Self::Compact,
            _ => Self::Master,
        }
    }

    /// Integer 2× pixel doubling on captures <= 1920×1080 preserves full 4:4:4 RGB chroma under
    /// X-required `yuv420p` and lifts compact Fusion bars (e.g. 1480×488) into X's HD bitrate tier.
    fn should_upscale_2x(self, rect: CaptureRect, encoder: &ResolvedEncoder) -> bool {
        matches!(self, Self::Master)
            && !matches!(encoder, ResolvedEncoder::AmfHevc)
            && rect.width <= 1920
            && rect.height <= 1080
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CaptureRect {
    output_idx: u32,
    offset_x: u32,
    offset_y: u32,
    width: u32,
    height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolvedEncoder {
    NvencH264(usize),
    NvencHevc(usize),
    NvencAv1(usize),
    AmfHevc,
    CpuX264,
}

impl ResolvedEncoder {
    fn label(&self) -> String {
        match self {
            Self::NvencH264(g) => format!("NVENC H.264 (GPU {g})"),
            Self::NvencHevc(g) => format!("NVENC HEVC (GPU {g})"),
            Self::NvencAv1(g) => format!("NVENC AV1 (GPU {g})"),
            Self::AmfHevc => "AMF HEVC (iGPU)".to_string(),
            Self::CpuX264 => "CPU x264".to_string(),
        }
    }

    fn gpu_index(&self) -> Option<usize> {
        match self {
            Self::NvencH264(g) | Self::NvencHevc(g) | Self::NvencAv1(g) => Some(*g),
            Self::AmfHevc | Self::CpuX264 => None,
        }
    }
}

#[derive(Debug, Clone)]
struct CachedFfmpegProbe {
    ffmpeg_path: Option<PathBuf>,
    has_nvenc_h264: bool,
    has_nvenc_hevc: bool,
    has_nvenc_av1: bool,
    has_amf_hevc: bool,
    has_ddagrab: bool,
}

static FFMPEG_PROBE_CACHE: OnceLock<Mutex<Option<CachedFfmpegProbe>>> = OnceLock::new();

pub fn invalidate_ffmpeg_probe_cache() {
    if let Some(cell) = FFMPEG_PROBE_CACHE.get() {
        let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

struct ActiveSession {
    generation: u64,
    child: Arc<Mutex<Option<Child>>>,
    stdin: Option<ChildStdin>,
    stderr_tail: Arc<Mutex<Vec<String>>>,
    started_instant: Instant,
    started_at_ms: u64,
    output_path: PathBuf,
    encoder_label: String,
    gpu_index: Option<usize>,
    ccd_pinned: bool,
    width: u32,
    height: u32,
    fps: u32,
    target: String,
}

struct RecorderState {
    next_generation: u64,
    active: Option<ActiveSession>,
    last_fusion_crop: Option<ScreenCropRect>,
    last_output_path: Option<String>,
    last_file_bytes: Option<u64>,
    last_duration_ms: Option<u64>,
    last_error: Option<String>,
}

impl Default for RecorderState {
    fn default() -> Self {
        Self {
            next_generation: 1,
            active: None,
            last_fusion_crop: None,
            last_output_path: None,
            last_file_bytes: None,
            last_duration_ms: None,
            last_error: None,
        }
    }
}

static RECORDER: OnceLock<Mutex<RecorderState>> = OnceLock::new();

fn recorder_state() -> &'static Mutex<RecorderState> {
    RECORDER.get_or_init(|| Mutex::new(RecorderState::default()))
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn default_recordings_dir() -> PathBuf {
    crate::config::app_root_dir().join("recordings")
}

fn find_ffmpeg_binary() -> Option<PathBuf> {
    if let Some(exe) = crate::foundry_toolchain::resolve_ffmpeg_exe() {
        return Some(exe);
    }

    let app_root = crate::config::app_root_dir();
    let legacy_candidates = [
        app_root.join("toolchain").join("ffmpeg").join("ffmpeg.exe"),
        app_root.join("toolchain").join("ffmpeg").join("bin").join("ffmpeg.exe"),
    ];
    for c in legacy_candidates {
        if c.is_file() {
            return Some(c);
        }
    }

    #[cfg(windows)]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let winget = PathBuf::from(local_app_data)
            .join("Microsoft")
            .join("WinGet")
            .join("Links")
            .join("ffmpeg.exe");
        if winget.is_file() {
            return Some(winget);
        }
    }

    None
}

fn run_ffmpeg_query(ffmpeg: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.output() {
        Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
        Err(_) => String::new(),
    }
}

fn cached_ffmpeg_probe() -> CachedFfmpegProbe {
    let cell = FFMPEG_PROBE_CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref cached) = *guard {
            if cached.ffmpeg_path.as_ref().is_some_and(|p| p.is_file()) {
                return cached.clone();
            }
        }
    }

    let ffmpeg_path = find_ffmpeg_binary();
    let fresh = match ffmpeg_path {
        None => CachedFfmpegProbe {
            ffmpeg_path: None,
            has_nvenc_h264: false,
            has_nvenc_hevc: false,
            has_nvenc_av1: false,
            has_amf_hevc: false,
            has_ddagrab: false,
        },
        Some(ref bin) => {
            let encs = run_ffmpeg_query(bin, &["-hide_banner", "-encoders"]);
            let filters = run_ffmpeg_query(bin, &["-hide_banner", "-filters"]);
            CachedFfmpegProbe {
                ffmpeg_path,
                has_nvenc_h264: encs.contains("h264_nvenc"),
                has_nvenc_hevc: encs.contains("hevc_nvenc"),
                has_nvenc_av1: encs.contains("av1_nvenc"),
                has_amf_hevc: encs.contains("hevc_amf"),
                has_ddagrab: filters.contains("ddagrab"),
            }
        }
    };

    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(fresh.clone());
    fresh
}

fn parse_gpu_mask_indices(mask: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for tok in mask.split(',') {
        let trimmed = tok.trim();
        let stripped = trimmed
            .strip_prefix("GPU-")
            .or_else(|| trimmed.strip_prefix("gpu-"))
            .or_else(|| trimmed.strip_prefix("CUDA"))
            .or_else(|| trimmed.strip_prefix("cuda"))
            .unwrap_or(trimmed);
        if let Ok(idx) = stripped.parse::<usize>() {
            if !out.contains(&idx) {
                out.push(idx);
            }
        }
    }
    out
}

/// Choose the first NVIDIA GPU not currently hosting a live engine; if all GPUs are busy,
/// pick the highest-index GPU (so a 1-GPU machine uses GPU 0's dedicated NVENC silicon).
fn pick_idle_gpu(gpu_count: usize, busy: &HashSet<usize>) -> Option<usize> {
    if gpu_count == 0 {
        return None;
    }
    for idx in 0..gpu_count {
        if !busy.contains(&idx) {
            return Some(idx);
        }
    }
    Some(gpu_count - 1)
}

async fn busy_engine_gpus(app: &tauri::AppHandle) -> HashSet<usize> {
    let mut busy = HashSet::new();
    let Some(ctx) = app.try_state::<AppContext>() else {
        return busy;
    };
    let stack = ctx.stack.lock().await;
    for slot_arc in stack.slots.iter().flatten() {
        let slot = slot_arc.lock();
        if matches!(slot.status, SlotStatus::Loading | SlotStatus::Running) {
            let parsed = parse_gpu_mask_indices(&slot.gpu_mask);
            if parsed.is_empty() {
                busy.insert(0);
            } else {
                for g in parsed {
                    busy.insert(g);
                }
            }
        }
    }
    busy
}

fn resolve_encoder(
    requested: &str,
    probe: &CachedFfmpegProbe,
    idle_gpu: Option<usize>,
) -> Result<ResolvedEncoder, String> {
    let req = requested.trim().to_ascii_lowercase();
    match req.as_str() {
        "nvenc_h264" => match (probe.has_nvenc_h264, idle_gpu) {
            (true, Some(g)) => Ok(ResolvedEncoder::NvencH264(g)),
            _ => Err("NVENC H.264 unavailable (requires NVIDIA GPU + ffmpeg with h264_nvenc)".into()),
        },
        "nvenc_hevc" => match (probe.has_nvenc_hevc, idle_gpu) {
            (true, Some(g)) => Ok(ResolvedEncoder::NvencHevc(g)),
            _ => Err("NVENC HEVC unavailable (requires NVIDIA GPU + ffmpeg with hevc_nvenc)".into()),
        },
        "nvenc_av1" => match (probe.has_nvenc_av1, idle_gpu) {
            (true, Some(g)) => Ok(ResolvedEncoder::NvencAv1(g)),
            _ => Err("NVENC AV1 unavailable (requires RTX 40/50 / Blackwell GPU + ffmpeg with av1_nvenc)".into()),
        },
        "amf_hevc" => {
            if probe.has_amf_hevc {
                Ok(ResolvedEncoder::AmfHevc)
            } else {
                Err("AMD AMF HEVC unavailable (requires AMD iGPU/GPU + ffmpeg with hevc_amf)".into())
            }
        }
        _ => {
            // "auto": prefer universal X/Twitter H.264 on an idle NVIDIA GPU's NVENC silicon;
            // fall back cleanly to zero-copy AMD AMF HEVC or CPU x264 on non-NVIDIA hosts.
            if let (true, Some(g)) = (probe.has_nvenc_h264, idle_gpu) {
                Ok(ResolvedEncoder::NvencH264(g))
            } else if probe.has_amf_hevc {
                Ok(ResolvedEncoder::AmfHevc)
            } else {
                Ok(ResolvedEncoder::CpuX264)
            }
        }
    }
}

fn clamp_even_capture_rect(
    mon_x: i32,
    mon_y: i32,
    mon_w: u32,
    mon_h: u32,
    output_idx: u32,
    raw_x: i32,
    raw_y: i32,
    raw_w: i32,
    raw_h: i32,
) -> Result<CaptureRect, String> {
    if mon_w < 64 || mon_h < 64 {
        return Err("Active monitor dimensions are too small for capture".into());
    }
    let mon_right = mon_x.saturating_add(mon_w as i32);
    let mon_bottom = mon_y.saturating_add(mon_h as i32);

    let x0 = raw_x.clamp(mon_x, mon_right);
    let y0 = raw_y.clamp(mon_y, mon_bottom);
    let x1 = raw_x.saturating_add(raw_w.max(0)).clamp(mon_x, mon_right);
    let y1 = raw_y.saturating_add(raw_h.max(0)).clamp(mon_y, mon_bottom);

    let offset_x = (x0 - mon_x).max(0) as u32;
    let offset_y = (y0 - mon_y).max(0) as u32;
    let w = ((x1 - x0).max(0) as u32) & !1;
    let h = ((y1 - y0).max(0) as u32) & !1;

    if w < 64 || h < 64 {
        return Err(format!(
            "Capture region is off-screen or too small ({w}x{h}) — ensure the window is visible"
        ));
    }

    Ok(CaptureRect {
        output_idx,
        offset_x,
        offset_y,
        width: w,
        height: h,
    })
}

fn resolve_capture_rect(
    app: &tauri::AppHandle,
    target: &str,
    crop_rect: Option<ScreenCropRect>,
) -> Result<CaptureRect, String> {
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "Main window not available".to_string())?;
    let monitor = win
        .current_monitor()
        .map_err(|e| format!("Failed to query active monitor: {e}"))?
        .ok_or_else(|| "No active monitor found for main window".to_string())?;

    let mon_pos = monitor.position();
    let mon_size = monitor.size();

    // Match DXGI output index (primary monitor at (0, 0) is output_idx 0).
    let output_idx = if mon_pos.x == 0 && mon_pos.y == 0 {
        0u32
    } else if let Ok(mut monitors) = win.available_monitors() {
        monitors.sort_by_key(|m| {
            let p = m.position();
            let is_primary = if p.x == 0 && p.y == 0 { 0 } else { 1 };
            (is_primary, p.x, p.y)
        });
        monitors
            .iter()
            .position(|m| m.position().x == mon_pos.x && m.position().y == mon_pos.y)
            .unwrap_or(0) as u32
    } else {
        0u32
    };

    let inner_pos = win
        .inner_position()
        .map_err(|e| format!("Failed to query window position: {e}"))?;
    let inner_size = win
        .inner_size()
        .map_err(|e| format!("Failed to query window size: {e}"))?;

    let (raw_x, raw_y, raw_w, raw_h) = if target == "fusion" {
        if let Some(c) = crop_rect {
            if c.width >= 64.0 && c.height >= 64.0 {
                (
                    inner_pos.x.saturating_add(c.x.round() as i32),
                    inner_pos.y.saturating_add(c.y.round() as i32),
                    c.width.round() as i32,
                    c.height.round() as i32,
                )
            } else {
                (
                    inner_pos.x,
                    inner_pos.y,
                    inner_size.width as i32,
                    inner_size.height as i32,
                )
            }
        } else {
            (
                inner_pos.x,
                inner_pos.y,
                inner_size.width as i32,
                inner_size.height as i32,
            )
        }
    } else {
        (
            inner_pos.x,
            inner_pos.y,
            inner_size.width as i32,
            inner_size.height as i32,
        )
    };

    clamp_even_capture_rect(
        mon_pos.x,
        mon_pos.y,
        mon_size.width,
        mon_size.height,
        output_idx,
        raw_x,
        raw_y,
        raw_w,
        raw_h,
    )
}

fn sanitize_filename_slug(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len().min(40));
    let mut last_sep = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_sep = false;
        } else if matches!(ch, '-' | '_' | ' ' | '.' | '/') && !slug.is_empty() && !last_sep {
            slug.push('-');
            last_sep = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    slug.trim_matches('-').to_string()
}

fn build_output_path(output_dir: Option<&str>, label: Option<&str>) -> Result<PathBuf, String> {
    let dir = match output_dir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => PathBuf::from(custom),
        None => default_recordings_dir(),
    };
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create recordings directory {}: {e}", dir.display()))?;

    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let slug = label.map(sanitize_filename_slug).unwrap_or_default();
    let filename = if slug.is_empty() {
        format!("blackwell-ops_{stamp}.mp4")
    } else {
        format!("blackwell-ops_{slug}_{stamp}.mp4")
    };
    Ok(dir.join(filename))
}

fn build_ffmpeg_args(
    rect: CaptureRect,
    fps: u32,
    encoder: &ResolvedEncoder,
    quality: RecordQuality,
    has_ddagrab: bool,
    output_path: &Path,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
    ];

    if let Some(gpu) = encoder.gpu_index() {
        args.extend([
            "-init_hw_device".into(),
            format!("cuda=cu:{gpu}"),
            "-filter_hw_device".into(),
            "cu".into(),
        ]);
    }

    if has_ddagrab {
        args.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!(
                "ddagrab=output_idx={}:framerate={}:video_size={}x{}:offset_x={}:offset_y={}:draw_mouse=1",
                rect.output_idx, fps, rect.width, rect.height, rect.offset_x, rect.offset_y
            ),
        ]);
    } else {
        args.extend([
            "-f".into(),
            "gdigrab".into(),
            "-framerate".into(),
            fps.to_string(),
            "-offset_x".into(),
            rect.offset_x.to_string(),
            "-offset_y".into(),
            rect.offset_y.to_string(),
            "-video_size".into(),
            format!("{}x{}", rect.width, rect.height),
            "-i".into(),
            "desktop".into(),
        ]);
    }

    // Exact ITU-R BT.709 limited-range conversion fixes the ffmpeg ddagrab->nvenc `color_space=gbr`
    // VUI mismatch so dark/light themes keep true colors across Windows, Chrome, and X transcodes.
    let upscale_2x = quality.should_upscale_2x(rect, encoder);
    let scale_clause = if upscale_2x {
        "scale=w=iw*2:h=ih*2:flags=neighbor:out_color_matrix=bt709:out_range=tv"
    } else {
        "scale=out_color_matrix=bt709:out_range=tv"
    };
    let bt709_params = "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv";
    let nvenc_vf = if has_ddagrab {
        format!("hwdownload,format=bgra,{scale_clause},{bt709_params},format=nv12,hwupload_cuda")
    } else {
        format!("format=bgra,{scale_clause},{bt709_params},format=nv12,hwupload_cuda")
    };

    let gop = (fps.saturating_mul(2)).max(60).to_string();

    match encoder {
        ResolvedEncoder::NvencH264(gpu) => {
            let (preset, cq, aq_strength, maxrate, bufsize) = match quality {
                RecordQuality::Master => ("p5", "10", "10", "60M", "120M"),
                RecordQuality::Native => ("p5", "12", "8", "45M", "90M"),
                RecordQuality::Compact => ("p2", "18", "8", "20M", "40M"),
            };
            args.extend([
                "-vf".into(),
                nvenc_vf,
                "-c:v".into(),
                "h264_nvenc".into(),
                "-gpu".into(),
                gpu.to_string(),
                "-preset".into(),
                preset.into(),
                "-tune".into(),
                "hq".into(),
                "-profile:v".into(),
                "high".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                cq.into(),
                "-b:v".into(),
                "0".into(),
                "-maxrate".into(),
                maxrate.into(),
                "-bufsize".into(),
                bufsize.into(),
                "-spatial-aq".into(),
                "1".into(),
                "-aq-strength".into(),
                aq_strength.into(),
                "-temporal-aq".into(),
                "1".into(),
                "-g".into(),
                gop,
            ]);
        }
        ResolvedEncoder::NvencHevc(gpu) => {
            let (preset, cq, aq_strength, maxrate, bufsize) = match quality {
                RecordQuality::Master => ("p5", "12", "10", "60M", "120M"),
                RecordQuality::Native => ("p5", "14", "8", "45M", "90M"),
                RecordQuality::Compact => ("p2", "20", "8", "20M", "40M"),
            };
            args.extend([
                "-vf".into(),
                nvenc_vf,
                "-c:v".into(),
                "hevc_nvenc".into(),
                "-gpu".into(),
                gpu.to_string(),
                "-preset".into(),
                preset.into(),
                "-tune".into(),
                "hq".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                cq.into(),
                "-b:v".into(),
                "0".into(),
                "-maxrate".into(),
                maxrate.into(),
                "-bufsize".into(),
                bufsize.into(),
                "-spatial-aq".into(),
                "1".into(),
                "-aq-strength".into(),
                aq_strength.into(),
                "-temporal-aq".into(),
                "1".into(),
                "-g".into(),
                gop,
                "-tag:v".into(),
                "hvc1".into(),
            ]);
        }
        ResolvedEncoder::NvencAv1(gpu) => {
            let (preset, cq, aq_strength, maxrate, bufsize) = match quality {
                RecordQuality::Master => ("p5", "14", "10", "60M", "120M"),
                RecordQuality::Native => ("p5", "16", "8", "45M", "90M"),
                RecordQuality::Compact => ("p2", "22", "8", "20M", "40M"),
            };
            args.extend([
                "-vf".into(),
                nvenc_vf,
                "-c:v".into(),
                "av1_nvenc".into(),
                "-gpu".into(),
                gpu.to_string(),
                "-preset".into(),
                preset.into(),
                "-tune".into(),
                "hq".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                cq.into(),
                "-b:v".into(),
                "0".into(),
                "-maxrate".into(),
                maxrate.into(),
                "-bufsize".into(),
                bufsize.into(),
                "-spatial-aq".into(),
                "1".into(),
                "-aq-strength".into(),
                aq_strength.into(),
                "-temporal-aq".into(),
                "1".into(),
                "-g".into(),
                gop,
            ]);
        }
        ResolvedEncoder::AmfHevc => {
            // Direct zero-copy D3D11 path from ddagrab -> AMD VCN HEVC (no CPU download!).
            let (usage, qual, qp) = match quality {
                RecordQuality::Master => ("transcoding", "quality", "14"),
                RecordQuality::Native => ("transcoding", "balanced", "16"),
                RecordQuality::Compact => ("ultralowlatency", "balanced", "22"),
            };
            args.extend([
                "-c:v".into(),
                "hevc_amf".into(),
                "-usage".into(),
                usage.into(),
                "-quality".into(),
                qual.into(),
                "-rc".into(),
                "cqp".into(),
                "-qp_i".into(),
                qp.into(),
                "-qp_p".into(),
                qp.into(),
                "-g".into(),
                gop,
                "-tag:v".into(),
                "hvc1".into(),
            ]);
        }
        ResolvedEncoder::CpuX264 => {
            let crf = match quality {
                RecordQuality::Master => "12",
                RecordQuality::Native => "15",
                RecordQuality::Compact => "20",
            };
            let cpu_vf = if has_ddagrab {
                format!("hwdownload,format=bgra,{scale_clause},{bt709_params},format=yuv420p")
            } else {
                format!("format=bgra,{scale_clause},{bt709_params},format=yuv420p")
            };
            args.extend([
                "-vf".into(),
                cpu_vf,
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "veryfast".into(),
                "-profile:v".into(),
                "high".into(),
                "-crf".into(),
                crf.into(),
                "-g".into(),
                gop,
            ]);
        }
    }

    args.extend([
        "-movflags".into(),
        "+faststart".into(),
        output_path.to_string_lossy().to_string(),
    ]);
    args
}

/// Pin the capture process to the compute (non-V-Cache) CCD when available and lower priority
/// to `BELOW_NORMAL_PRIORITY_CLASS` so inference threads on CCD0 are never preempted.
#[cfg(windows)]
fn apply_recorder_isolation(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION};

    const PROCESS_SET_INFORMATION: u32 = 0x0200;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetProcessAffinityMask(h_process: isize, dw_process_affinity_mask: usize) -> i32;
        fn SetPriorityClass(h_process: isize, dw_priority_class: u32) -> i32;
    }

    let handle = unsafe { OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_INFORMATION, FALSE, pid) };
    if handle.is_null() {
        log::debug!("[recorder] OpenProcess(pid={pid}) returned NULL");
        return false;
    }

    unsafe {
        let _ = SetPriorityClass(handle as isize, BELOW_NORMAL_PRIORITY_CLASS);
    }

    let mut ccd_pinned = false;
    let topo = crate::cpu_topology::topology();
    if crate::cpu_topology::has_asymmetric_dual_ccd_with(topo) {
        if let Some(compute_ccd) = topo.compute_idx.and_then(|idx| topo.ccd(idx)) {
            if compute_ccd.group == 0 && compute_ccd.lp_mask != 0 {
                let ok = unsafe { SetProcessAffinityMask(handle as isize, compute_ccd.lp_mask as usize) };
                ccd_pinned = ok != 0;
                log::debug!(
                    "[recorder] CCD1 pin pid={pid} mask=0x{:x} ok={ccd_pinned}",
                    compute_ccd.lp_mask
                );
            }
        }
    }

    unsafe {
        CloseHandle(handle);
    }
    ccd_pinned
}

#[cfg(not(windows))]
fn apply_recorder_isolation(_pid: u32) -> bool {
    false
}

fn snapshot_status(state: &RecorderState) -> ScreenRecordStatus {
    if let Some(ref active) = state.active {
        ScreenRecordStatus {
            recording: true,
            started_at_ms: Some(active.started_at_ms),
            elapsed_ms: active.started_instant.elapsed().as_millis() as u64,
            output_path: Some(active.output_path.to_string_lossy().to_string()),
            last_output_path: state.last_output_path.clone(),
            last_file_bytes: state.last_file_bytes,
            last_duration_ms: state.last_duration_ms,
            encoder_used: Some(active.encoder_label.clone()),
            gpu_index: active.gpu_index,
            ccd_pinned: active.ccd_pinned,
            width: Some(active.width),
            height: Some(active.height),
            fps: Some(active.fps),
            target: Some(active.target.clone()),
            error: state.last_error.clone(),
        }
    } else {
        ScreenRecordStatus {
            recording: false,
            started_at_ms: None,
            elapsed_ms: 0,
            output_path: None,
            last_output_path: state.last_output_path.clone(),
            last_file_bytes: state.last_file_bytes,
            last_duration_ms: state.last_duration_ms,
            encoder_used: None,
            gpu_index: None,
            ccd_pinned: false,
            width: None,
            height: None,
            fps: None,
            target: None,
            error: state.last_error.clone(),
        }
    }
}

fn emit_status(app: &tauri::AppHandle, status: &ScreenRecordStatus) {
    let _ = app.emit(EVENT_SCREEN_RECORD_STATUS, status);
}

fn graceful_stop_child(
    child_arc: &Arc<Mutex<Option<Child>>>,
    stdin: Option<ChildStdin>,
) -> Option<i32> {
    if let Some(mut s) = stdin {
        let _ = s.write_all(b"q\n");
        let _ = s.flush();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        {
            let mut guard = child_arc.lock().unwrap_or_else(|e| e.into_inner());
            let Some(child) = guard.as_mut() else {
                return None;
            };
            match child.try_wait() {
                Ok(Some(code)) => {
                    *guard = None;
                    return code.code();
                }
                Ok(None) => {}
                Err(_) => {
                    *guard = None;
                    return None;
                }
            }
        }
        if Instant::now() >= deadline {
            let mut guard = child_arc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            return None;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// Synchronous teardown called from `teardown_all_for_app_exit` so no orphaned `ffmpeg` survives app exit.
pub fn shutdown_for_app_exit() {
    let taken = {
        let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        guard.active.take()
    };
    if let Some(active) = taken {
        log::info!("[recorder] stopping active capture on app exit");
        let _ = graceful_stop_child(&active.child, active.stdin);
    }
}

#[tauri::command]
pub async fn probe_screen_recorder() -> Result<ScreenRecordProbe, String> {
    let probe = tauri::async_runtime::spawn_blocking(|| {
        let p = cached_ffmpeg_probe();
        let gpu_count = crate::telemetry::detect_gpu_count();
        ScreenRecordProbe {
            available: p.ffmpeg_path.is_some(),
            ffmpeg_path: p
                .ffmpeg_path
                .as_ref()
                .map(|path| path.to_string_lossy().to_string()),
            has_nvenc_h264: p.has_nvenc_h264 && gpu_count > 0,
            has_nvenc_hevc: p.has_nvenc_hevc && gpu_count > 0,
            has_nvenc_av1: p.has_nvenc_av1 && gpu_count > 0,
            has_amf_hevc: p.has_amf_hevc,
            gpu_count,
            ccd_pinned_supported: crate::cpu_topology::has_asymmetric_dual_ccd(),
            default_output_dir: default_recordings_dir().to_string_lossy().to_string(),
        }
    })
    .await
    .map_err(|e| format!("Recorder probe failed: {e}"))?;
    Ok(probe)
}

#[tauri::command]
pub async fn set_fusion_capture_rect(rect: ScreenCropRect) -> Result<(), String> {
    if rect.width >= 64.0 && rect.height >= 64.0 {
        let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        guard.last_fusion_crop = Some(rect);
    }
    Ok(())
}

#[tauri::command]
pub async fn get_screen_record_status() -> Result<ScreenRecordStatus, String> {
    let guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
    Ok(snapshot_status(&guard))
}

#[tauri::command]
pub async fn start_screen_recording(
    app: tauri::AppHandle,
    request: ScreenRecordStartRequest,
) -> Result<ScreenRecordStatus, String> {
    {
        let guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        if guard.active.is_some() {
            return Err("Screen recording is already active".into());
        }
    }

    let probe = tauri::async_runtime::spawn_blocking(cached_ffmpeg_probe)
        .await
        .map_err(|e| format!("Recorder probe join failed: {e}"))?;
    let Some(ref ffmpeg_bin) = probe.ffmpeg_path else {
        return Err(
            "Portable FFmpeg is not installed yet. Install it from DOWNLOAD -> SOFTWARE (or the REC ▾ menu) to enable recording."
                .into(),
        );
    };

    let target = if request.target.eq_ignore_ascii_case("window") {
        "window".to_string()
    } else {
        "fusion".to_string()
    };
    let fps = request.fps.clamp(15, 60);

    let effective_crop = {
        let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = request.crop_rect {
            if c.width >= 64.0 && c.height >= 64.0 {
                guard.last_fusion_crop = Some(c);
            }
            Some(c)
        } else {
            guard.last_fusion_crop
        }
    };

    let rect = resolve_capture_rect(&app, &target, effective_crop)?;
    let busy = busy_engine_gpus(&app).await;
    let gpu_count = crate::telemetry::detect_gpu_count();
    let idle_gpu = pick_idle_gpu(gpu_count, &busy);
    let encoder = resolve_encoder(&request.encoder, &probe, idle_gpu)?;
    let quality = RecordQuality::parse(&request.quality);
    let output_path = build_output_path(request.output_dir.as_deref(), request.label.as_deref())?;
    let args = build_ffmpeg_args(rect, fps, &encoder, quality, probe.has_ddagrab, &output_path);
    let (out_width, out_height) = if quality.should_upscale_2x(rect, &encoder) {
        (rect.width * 2, rect.height * 2)
    } else {
        (rect.width, rect.height)
    };

    log::debug!(
        "[recorder] starting {} ({}x{} -> {}x{} @ {}fps, target={}, quality={:?}) -> {} | args={:?}",
        encoder.label(),
        rect.width,
        rect.height,
        out_width,
        out_height,
        fps,
        target,
        quality,
        output_path.display(),
        args
    );

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start ffmpeg: {e}"))?;
    let pid = child.id();
    let ccd_pinned = apply_recorder_isolation(pid);

    let stdin = child.stdin.take();
    let stderr = child.stderr.take();
    let stderr_tail = Arc::new(Mutex::new(Vec::<String>::new()));

    if let Some(err_stream) = stderr {
        let tail_clone = stderr_tail.clone();
        std::thread::Builder::new()
            .name("bw-rec-stderr".into())
            .spawn(move || {
                let reader = BufReader::new(err_stream);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut buf = tail_clone.lock().unwrap_or_else(|e| e.into_inner());
                    if buf.len() >= 32 {
                        buf.remove(0);
                    }
                    buf.push(trimmed.to_string());
                }
            })
            .ok();
    }

    // Brief startup check so immediate encoder/DXGI errors surface synchronously.
    tokio::time::sleep(Duration::from_millis(220)).await;
    if let Ok(Some(exit_status)) = child.try_wait() {
        let tail = stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .join(" | ");
        let _ = std::fs::remove_file(&output_path);
        let msg = if tail.is_empty() {
            format!("ffmpeg exited immediately ({exit_status})")
        } else {
            format!("Recorder failed to start: {tail}")
        };
        let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        guard.last_error = Some(msg.clone());
        return Err(msg);
    }

    let child_arc = Arc::new(Mutex::new(Some(child)));
    let encoder_label = encoder.label();
    let gpu_index = encoder.gpu_index();
    let started_at_ms = now_epoch_ms();

    let (generation, status) = {
        let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        let gen_id = guard.next_generation;
        guard.next_generation = guard.next_generation.wrapping_add(1).max(1);
        guard.last_error = None;
        guard.active = Some(ActiveSession {
            generation: gen_id,
            child: child_arc.clone(),
            stdin,
            stderr_tail: stderr_tail.clone(),
            started_instant: Instant::now(),
            started_at_ms,
            output_path: output_path.clone(),
            encoder_label: encoder_label.clone(),
            gpu_index,
            ccd_pinned,
            width: out_width,
            height: out_height,
            fps,
            target: target.clone(),
        });
        (gen_id, snapshot_status(&guard))
    };

    // Lightweight watchdog: if ffmpeg dies unexpectedly mid-recording, clear state & notify UI.
    let watch_app = app.clone();
    let watch_child = child_arc;
    let watch_tail = stderr_tail;
    let watch_path = output_path.clone();
    std::thread::Builder::new()
        .name("bw-rec-watch".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(400));
            let exited = {
                let mut c = watch_child.lock().unwrap_or_else(|e| e.into_inner());
                match c.as_mut() {
                    Some(proc) => match proc.try_wait() {
                        Ok(Some(st)) => {
                            *c = None;
                            Some(st.code())
                        }
                        Ok(None) => None,
                        Err(_) => {
                            *c = None;
                            Some(None)
                        }
                    },
                    None => return, // Stopped cleanly by stop_screen_recording
                }
            };
            if let Some(code) = exited {
                let status_to_emit = {
                    let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
                    let is_same = guard
                        .active
                        .as_ref()
                        .map(|a| a.generation == generation)
                        .unwrap_or(false);
                    if !is_same {
                        return;
                    }
                    let active = guard.active.take().unwrap();
                    let dur_ms = active.started_instant.elapsed().as_millis() as u64;
                    let bytes = std::fs::metadata(&watch_path).ok().map(|m| m.len());
                    if code == Some(0) && bytes.unwrap_or(0) > 0 {
                        guard.last_output_path = Some(watch_path.to_string_lossy().to_string());
                        guard.last_file_bytes = bytes;
                        guard.last_duration_ms = Some(dur_ms);
                    } else {
                        let tail = watch_tail
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .join(" | ");
                        guard.last_error = Some(if tail.is_empty() {
                            format!("Recorder stopped unexpectedly (code={code:?})")
                        } else {
                            format!("Recorder stopped unexpectedly: {tail}")
                        });
                    }
                    snapshot_status(&guard)
                };
                emit_status(&watch_app, &status_to_emit);
                return;
            }
        })
        .ok();

    emit_blackwell_output_console_utils_line(
        format!(
            "[REC] Started {} · {}x{} @ {}fps ({}{}) -> {}",
            encoder_label,
            out_width,
            out_height,
            fps,
            target.to_uppercase(),
            if ccd_pinned { " · CCD1" } else { "" },
            output_path.display()
        ),
        BlackwellOutputConsoleLineStyle::Highlight,
    );
    emit_status(&app, &status);
    Ok(status)
}

#[tauri::command]
pub async fn stop_screen_recording(app: tauri::AppHandle) -> Result<ScreenRecordStatus, String> {
    let taken = {
        let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        guard.active.take()
    };

    let Some(active) = taken else {
        let guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        return Ok(snapshot_status(&guard));
    };

    let duration_ms = active.started_instant.elapsed().as_millis() as u64;
    let output_path = active.output_path.clone();
    let child_arc = active.child.clone();
    let stdin = active.stdin;
    let stderr_tail = active.stderr_tail.clone();

    let exit_code = tauri::async_runtime::spawn_blocking(move || graceful_stop_child(&child_arc, stdin))
        .await
        .map_err(|e| format!("Failed waiting for recorder flush: {e}"))?;

    let bytes = std::fs::metadata(&output_path).ok().map(|m| m.len());
    let status = {
        let mut guard = recorder_state().lock().unwrap_or_else(|e| e.into_inner());
        if bytes.unwrap_or(0) > 0 {
            guard.last_output_path = Some(output_path.to_string_lossy().to_string());
            guard.last_file_bytes = bytes;
            guard.last_duration_ms = Some(duration_ms);
            guard.last_error = None;
        } else {
            let tail = stderr_tail
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .join(" | ");
            guard.last_error = Some(if tail.is_empty() {
                format!("Recording produced an empty file (exit={exit_code:?})")
            } else {
                format!("Recording failed: {tail}")
            });
        }
        snapshot_status(&guard)
    };

    if let Some(sz) = bytes.filter(|&b| b > 0) {
        let mib = sz as f64 / (1024.0 * 1024.0);
        emit_blackwell_output_console_utils_line(
            format!(
                "[REC] Saved {:.1}s ({:.2} MiB) -> {}",
                duration_ms as f64 / 1000.0,
                mib,
                output_path.display()
            ),
            BlackwellOutputConsoleLineStyle::Success,
        );
    } else if let Some(ref err) = status.error {
        emit_blackwell_output_console_utils_line(
            format!("[REC] {err}"),
            BlackwellOutputConsoleLineStyle::Warning,
        );
    }

    emit_status(&app, &status);
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_idle_nvidia_gpu_and_falls_back_when_all_busy() {
        let busy_gpu0: HashSet<usize> = [0].into_iter().collect();
        assert_eq!(pick_idle_gpu(3, &busy_gpu0), Some(1));
        assert_eq!(pick_idle_gpu(1, &busy_gpu0), Some(0));

        let busy_0_1: HashSet<usize> = [0, 1].into_iter().collect();
        assert_eq!(pick_idle_gpu(3, &busy_0_1), Some(2));
        assert_eq!(pick_idle_gpu(2, &busy_0_1), Some(1));

        let empty: HashSet<usize> = HashSet::new();
        assert_eq!(pick_idle_gpu(3, &empty), Some(0));
        assert_eq!(pick_idle_gpu(0, &empty), None);
    }

    #[test]
    fn parses_gpu_mask_variants() {
        assert_eq!(parse_gpu_mask_indices("0"), vec![0]);
        assert_eq!(parse_gpu_mask_indices("0, 1"), vec![0, 1]);
        assert_eq!(parse_gpu_mask_indices("GPU-1,GPU-2"), vec![1, 2]);
        assert_eq!(parse_gpu_mask_indices(""), Vec::<usize>::new());
    }

    #[test]
    fn clamps_overhanging_window_and_aligns_even_dims() {
        let r = clamp_even_capture_rect(0, 0, 7680, 2160, 0, -4, 4, 2391, 2101).unwrap();
        assert_eq!(r.offset_x, 0);
        assert_eq!(r.offset_y, 4);
        assert_eq!(r.width, 2386);
        assert_eq!(r.height, 2100);
        assert_eq!(r.width % 2, 0);
        assert_eq!(r.height % 2, 0);

        let offscreen = clamp_even_capture_rect(0, 0, 1920, 1080, 0, -2000, 0, 500, 500);
        assert!(offscreen.is_err());
    }

    #[test]
    fn sanitizes_clip_label_slugs() {
        assert_eq!(
            sanitize_filename_slug("LFM2.5-1.2B / TG ×128"),
            "lfm2-5-1-2b-tg-128"
        );
        assert_eq!(sanitize_filename_slug("   "), "");
    }

    #[test]
    fn builds_bt709_master_nvenc_and_zero_copy_amf_args() {
        let small_fusion = CaptureRect {
            output_idx: 0,
            offset_x: 0,
            offset_y: 4,
            width: 1480,
            height: 488,
        };
        let large_window = CaptureRect {
            output_idx: 0,
            offset_x: 0,
            offset_y: 4,
            width: 2384,
            height: 2100,
        };
        let out = Path::new("clip.mp4");

        // X Master on compact Fusion frame -> 2× chroma-preserving integer upscale + BT.709 + CQ 10 + Spatial AQ.
        let master_args = build_ffmpeg_args(
            small_fusion,
            60,
            &ResolvedEncoder::NvencH264(1),
            RecordQuality::Master,
            true,
            out,
        );
        assert!(master_args.contains(&"cuda=cu:1".to_string()));
        assert!(master_args
            .iter()
            .any(|a| a.contains("w=iw*2:h=ih*2:flags=neighbor:out_color_matrix=bt709:out_range=tv")));
        assert!(master_args
            .iter()
            .any(|a| a.contains("colorspace=bt709:range=tv,format=nv12,hwupload_cuda")));
        assert!(master_args.contains(&"h264_nvenc".to_string()));
        assert!(master_args.contains(&"10".to_string()));
        assert!(master_args.contains(&"-spatial-aq".to_string()));
        assert!(master_args.contains(&"+faststart".to_string()));

        // X Master on >1080p full window -> stays 1× (avoids >4096 H.264 limit) while keeping BT.709 + CQ 10.
        let large_args = build_ffmpeg_args(
            large_window,
            60,
            &ResolvedEncoder::NvencH264(1),
            RecordQuality::Master,
            true,
            out,
        );
        assert!(!large_args.iter().any(|a| a.contains("iw*2")));
        assert!(large_args
            .iter()
            .any(|a| a.contains("out_color_matrix=bt709:out_range=tv")));

        // Zero-copy AMD AMF stays direct D3D11 (no hwdownload).
        let amf_args = build_ffmpeg_args(
            large_window,
            60,
            &ResolvedEncoder::AmfHevc,
            RecordQuality::Master,
            true,
            out,
        );
        assert!(amf_args.contains(&"hevc_amf".to_string()));
        assert!(!amf_args.iter().any(|a| a.contains("hwdownload")));
        assert!(amf_args.contains(&"hvc1".to_string()));
    }
}
