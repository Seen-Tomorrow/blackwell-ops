//! Persistent On-the-Fly Virtual REAP saliency profiles (`REAP1`) & static dead-expert GGUF scanner.
//!
//! Profiles live under `<library>/model_EXTRAS/reap/` (matching `draft/`, `mmproj/`, `engram/`)
//! so they are portable, shareable, and automatically reusable across different quants of the
//! same base model architecture (matched by `(n_layer, n_expert)` in the `REAP1` header).

use serde::Serialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

const REAP_MAGIC: &[u8; 4] = b"REAP";
const REAP_VERSION: u32 = 1;
const REAP_HDR_BYTES: usize = 32;

pub const DEFAULT_PROFILE_NAME: &str = "coder";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReapProfileSummary {
    /// Human display label (e.g. `"coder"`, `"rust-dev"`).
    pub name: String,
    /// Filename on disk (e.g. `"DeepSeek-V4.1-Flash-1214__coder.reap"`).
    pub file_name: String,
    /// Full path to the `.reap` file.
    pub path: String,
    pub n_layer: u32,
    pub n_expert: u32,
    pub total_tokens: u64,
    pub updated_unix_s: u64,
    pub profiled_layers: u32,
    pub zero_hit_pct: f64,
    pub bottom_10_mass_pct: f64,
    pub bottom_20_mass_pct: f64,
    pub bottom_30_mass_pct: f64,
    /// True when `(n_layer, n_expert)` matches the currently selected model (cross-quant safe!).
    pub compatible: bool,
    /// True when filename family tokens also match the selected model (sorts exact-family first).
    pub model_match: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DeadExpertScanReport {
    pub n_layer: u32,
    pub n_expert: u32,
    pub total_expert_slices: u64,
    pub total_expert_gib: f64,
    pub router_layers_scanned: u32,
    pub zero_router_rows: u32,
    pub tiny_router_rows: u32,
    pub dead_expert_slices: u64,
    pub near_zero_expert_slices: u64,
    pub dead_gib: f64,
    pub elapsed_ms: u64,
    pub verdict: String,
    pub saved_profile_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReapLaunchEnv {
    None,
    Collect { path: PathBuf },
    Prune { path: PathBuf, pct: u32 },
}

/// Primary directory for `.reap` profiles: `<library>/model_EXTRAS/reap/` (falls back to
/// `{config_dir}/cache/reap-profiles` only when no extras store is configured).
pub fn reap_extras_dir() -> PathBuf {
    let cfg = crate::config::load_config();
    if let Some(dir) = crate::config::extras_dir_for(&cfg, "reap") {
        return dir;
    }
    crate::config::config_dir()
        .join("cache")
        .join("reap-profiles")
}

pub fn sanitize_token(raw: &str, max_len: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(max_len)
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '_' || c == '-' || c == '.');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn sanitize_profile_name(raw: Option<&str>) -> String {
    sanitize_token(
        &raw.unwrap_or(DEFAULT_PROFILE_NAME).to_ascii_lowercase(),
        32,
        DEFAULT_PROFILE_NAME,
    )
    .replace('.', "_")
}

fn strip_shard_stem(stem: &str) -> &str {
    let bytes = stem.as_bytes();
    if bytes.len() > 15 {
        let tail = &stem[bytes.len() - 15..];
        let tb = tail.as_bytes();
        if tb[0] == b'-'
            && tb[1..6].iter().all(|b| b.is_ascii_digit())
            && &tb[6..10] == b"-of-"
            && tb[10..15].iter().all(|b| b.is_ascii_digit())
        {
            return &stem[..bytes.len() - 15];
        }
    }
    stem
}

/// Strip shard tag AND trailing GGUF quant tag (`-UD-Q2_K_XL`, `-IQ3_S`, `-Q4_K_M`, etc.) so
/// newly recorded profiles carry a clean cross-quant family stem like `DeepSeek-V4.1-Flash-1214`.
pub fn model_family_stem(model_path: &str) -> String {
    let raw_stem = Path::new(model_path.trim())
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let no_shard = strip_shard_stem(raw_stem);
    let mut parts: Vec<&str> = no_shard.split('-').collect();
    while parts.len() > 1 {
        let last = parts.last().copied().unwrap_or("").to_ascii_uppercase();
        let is_quant = last.starts_with("Q2")
            || last.starts_with("Q3")
            || last.starts_with("Q4")
            || last.starts_with("Q5")
            || last.starts_with("Q6")
            || last.starts_with("Q8")
            || last.starts_with("IQ1")
            || last.starts_with("IQ2")
            || last.starts_with("IQ3")
            || last.starts_with("IQ4")
            || last.starts_with("TQ")
            || last.starts_with("MXFP")
            || last.starts_with("NVFP")
            || matches!(last.as_str(), "UD" | "BF16" | "F16" | "FP16" | "F32" | "FP8" | "GGUF");
        if is_quant {
            parts.pop();
        } else {
            break;
        }
    }
    sanitize_token(&parts.join("-"), 48, "model")
}

/// Default destination path inside `base_dir` for recording a new profile for `model_path`.
pub fn default_profile_path_in(base_dir: &Path, model_path: &str, profile_name: Option<&str>) -> PathBuf {
    let family = model_family_stem(model_path);
    let prof = sanitize_profile_name(profile_name);
    base_dir.join(format!("{family}__{prof}.reap"))
}

/// Extract display label from a `.reap` filename (`DeepSeek-V4.1-Flash-1214__coder.reap` -> `coder`).
fn display_name_from_stem(stem: &str) -> String {
    if let Some((_, rhs)) = stem.rsplit_once("__") {
        if !rhs.trim().is_empty() {
            return rhs.trim().to_string();
        }
    }
    stem.to_string()
}

fn filename_matches_model_family(file_stem: &str, model_path: &str) -> bool {
    if model_path.trim().is_empty() {
        return false;
    }
    let fam = model_family_stem(model_path).to_ascii_lowercase();
    let f_low = file_stem.to_ascii_lowercase();
    if f_low.starts_with(&format!("{fam}__")) || f_low == fam {
        return true;
    }
    let fam_tokens: Vec<&str> = fam
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 3)
        .collect();
    if fam_tokens.is_empty() {
        return false;
    }
    let hits = fam_tokens.iter().filter(|t| f_low.contains(**t)).count();
    hits * 2 >= fam_tokens.len()
}

/// Resolve `reap_profile` (either a full path to a `.reap` file or a short profile name) into
/// a concrete path on disk.
pub fn resolve_profile_path(model_path: &str, reap_profile: Option<&str>) -> PathBuf {
    let raw = reap_profile.unwrap_or("").trim();
    if !raw.is_empty() {
        let candidate = PathBuf::from(raw);
        if candidate.is_absolute() || raw.contains('\\') || raw.contains('/') || raw.ends_with(".reap") {
            return candidate;
        }
        return default_profile_path_in(&reap_extras_dir(), model_path, Some(raw));
    }
    default_profile_path_in(&reap_extras_dir(), model_path, None)
}

/// Resolve the Virtual REAP environment directive for an engine launch.
///
/// Mutual safety invariant: collection (`LLAMA_REAP_COLLECT`) and compaction (`LLAMA_REAP_PROFILE`)
/// are never emitted together — collecting always observes all native experts.
pub fn resolve_launch_env(
    model_path: &str,
    profile_ref: Option<&str>,
    prune_pct: u32,
    collect: bool,
) -> ReapLaunchEnv {
    if model_path.trim().is_empty() {
        return ReapLaunchEnv::None;
    }
    let path = resolve_profile_path(model_path, profile_ref);
    if collect {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return ReapLaunchEnv::Collect { path };
    }
    let clamped = prune_pct.min(50);
    if clamped > 0 && path.is_file() {
        return ReapLaunchEnv::Prune { path, pct: clamped };
    }
    ReapLaunchEnv::None
}

pub fn resolve_launch_env_from_config(config: &crate::types::EngineConfig) -> ReapLaunchEnv {
    let collect = config
        .get_param_str("reap_collect")
        .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "on" | "true" | "1"))
        .unwrap_or(false);
    let prune_pct = config
        .get_param_str("reap_prune_pct")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let profile_ref = config.get_param_str("reap_profile");
    resolve_launch_env(&config.model_path, profile_ref.as_deref(), prune_pct, collect)
}

/// Parse a `REAP1` binary buffer and summarize per-layer sparsity & bottom-N% saliency mass.
pub fn parse_reap1_bytes(
    data: &[u8],
    name: &str,
    file_name: &str,
    path_label: &str,
    compatible: bool,
    model_match: bool,
) -> Option<ReapProfileSummary> {
    if data.len() < REAP_HDR_BYTES || &data[0..4] != REAP_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(data[4..8].try_into().ok()?);
    let n_layer = u32::from_le_bytes(data[8..12].try_into().ok()?);
    let n_expert = u32::from_le_bytes(data[12..16].try_into().ok()?);
    let total_tokens = u64::from_le_bytes(data[16..24].try_into().ok()?);
    let updated_unix_s = u64::from_le_bytes(data[24..32].try_into().ok()?);

    if version != REAP_VERSION || n_layer == 0 || n_expert == 0 {
        return None;
    }
    let nl = n_layer as usize;
    let ne = n_expert as usize;
    let n_exp_tot = nl.checked_mul(ne)?;
    let tok_bytes = nl.checked_mul(8)?;
    let hit_bytes = n_exp_tot.checked_mul(8)?;
    let sum_bytes = n_exp_tot.checked_mul(8)?;
    let expected = REAP_HDR_BYTES
        .checked_add(tok_bytes)?
        .checked_add(hit_bytes)?
        .checked_add(sum_bytes)?;
    if data.len() < expected {
        return None;
    }

    let sum_start = REAP_HDR_BYTES + tok_bytes + hit_bytes;
    let mut profiled_layers: u32 = 0;
    let mut zero_hits: usize = 0;
    let mut b10_acc = 0.0_f64;
    let mut b20_acc = 0.0_f64;
    let mut b30_acc = 0.0_f64;
    let mut row = Vec::with_capacity(ne);

    let k10 = ((ne as f64) * 0.10).round().max(1.0) as usize;
    let k20 = ((ne as f64) * 0.20).round().max(1.0) as usize;
    let k30 = ((ne as f64) * 0.30).round().max(1.0) as usize;

    for il in 0..nl {
        let t_off = REAP_HDR_BYTES + il * 8;
        let tokens = u64::from_le_bytes(data[t_off..t_off + 8].try_into().ok()?);

        row.clear();
        let mut tot = 0.0_f64;
        for e in 0..ne {
            let s_off = sum_start + (il * ne + e) * 8;
            let v = f64::from_le_bytes(data[s_off..s_off + 8].try_into().ok()?);
            let clean = if v.is_finite() && v > 0.0 { v } else { 0.0 };
            if clean == 0.0 {
                zero_hits += 1;
            }
            row.push(clean);
            tot += clean;
        }

        if tokens > 0 && tot > 0.0 {
            profiled_layers += 1;
            row.sort_by(|a, b| a.total_cmp(b));
            b10_acc += row.iter().take(k10).sum::<f64>() / tot * 100.0;
            b20_acc += row.iter().take(k20).sum::<f64>() / tot * 100.0;
            b30_acc += row.iter().take(k30).sum::<f64>() / tot * 100.0;
        }
    }

    let denom = (profiled_layers.max(1)) as f64;
    let round2 = |v: f64| (v * 100.0).round() / 100.0;
    let zero_hit_pct = round2((zero_hits as f64) / (n_exp_tot as f64) * 100.0);

    Some(ReapProfileSummary {
        name: name.to_string(),
        file_name: file_name.to_string(),
        path: path_label.to_string(),
        n_layer,
        n_expert,
        total_tokens,
        updated_unix_s,
        profiled_layers,
        zero_hit_pct,
        bottom_10_mass_pct: round2(b10_acc / denom),
        bottom_20_mass_pct: round2(b20_acc / denom),
        bottom_30_mass_pct: round2(b30_acc / denom),
        compatible,
        model_match,
    })
}

pub fn list_profiles_in(
    base_dir: &Path,
    model_path: &str,
    expected_n_layer: Option<u32>,
    expected_n_expert: Option<u32>,
) -> Vec<ReapProfileSummary> {
    let Ok(entries) = std::fs::read_dir(base_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if !p
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| e.eq_ignore_ascii_case("reap"))
            .unwrap_or(false)
        {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let file_name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(stem)
            .to_string();
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        if bytes.len() < REAP_HDR_BYTES {
            continue;
        }
        let p_layers = u32::from_le_bytes(bytes[8..12].try_into().unwrap_or([0; 4]));
        let p_experts = u32::from_le_bytes(bytes[12..16].try_into().unwrap_or([0; 4]));
        let compatible = match (expected_n_layer, expected_n_expert) {
            (Some(el), Some(ee)) if el > 0 && ee > 0 => p_layers == el && p_experts == ee,
            (None, Some(ee)) if ee > 0 => p_experts == ee,
            _ => true,
        };
        let model_match = filename_matches_model_family(stem, model_path);
        let display = display_name_from_stem(stem);
        if let Some(summary) = parse_reap1_bytes(
            &bytes,
            &display,
            &file_name,
            &p.display().to_string(),
            compatible,
            model_match,
        ) {
            out.push(summary);
        }
    }
    out.sort_by(|a, b| {
        b.compatible
            .cmp(&a.compatible)
            .then_with(|| b.model_match.cmp(&a.model_match))
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    out
}

#[tauri::command]
pub fn get_reap_store_dir() -> String {
    reap_extras_dir().display().to_string()
}

#[tauri::command]
pub fn list_reap_profiles(
    model_path: String,
    n_layer: Option<u32>,
    n_expert: Option<u32>,
) -> Vec<ReapProfileSummary> {
    list_profiles_in(&reap_extras_dir(), &model_path, n_layer, n_expert)
}

#[tauri::command]
pub fn delete_reap_profile(profile_path: String) -> Result<bool, String> {
    let trimmed = profile_path.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let path = PathBuf::from(trimmed);
    if !path.is_file() {
        return Ok(false);
    }
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("reap"))
        .unwrap_or(false)
    {
        return Err("Refusing to delete non-.reap file".into());
    }
    std::fs::remove_file(&path).map_err(|e| format!("failed to delete {}: {e}", path.display()))?;
    Ok(true)
}

#[tauri::command]
pub fn import_reap_profile(
    model_path: String,
    source_path: String,
    n_layer: Option<u32>,
    n_expert: Option<u32>,
) -> Result<ReapProfileSummary, String> {
    let src = PathBuf::from(source_path.trim());
    let bytes =
        std::fs::read(&src).map_err(|e| format!("failed to read {}: {e}", src.display()))?;
    if bytes.len() < REAP_HDR_BYTES || &bytes[0..4] != REAP_MAGIC {
        return Err(format!("{} is not a valid REAP1 profile", src.display()));
    }
    let p_layers = u32::from_le_bytes(bytes[8..12].try_into().unwrap_or([0; 4]));
    let p_experts = u32::from_le_bytes(bytes[12..16].try_into().unwrap_or([0; 4]));
    if let (Some(el), Some(ee)) = (n_layer, n_expert) {
        if el > 0 && ee > 0 && (p_layers != el || p_experts != ee) {
            return Err(format!(
                "Profile shape ({p_layers}L × {p_experts}E) does not match selected model ({el}L × {ee}E)"
            ));
        }
    }

    let store_dir = reap_extras_dir();
    std::fs::create_dir_all(&store_dir)
        .map_err(|e| format!("failed to create {}: {e}", store_dir.display()))?;

    // If source is already inside model_EXTRAS/reap, keep its path; otherwise copy into store.
    let src_in_store = src
        .parent()
        .map(|p| p.to_string_lossy().eq_ignore_ascii_case(&store_dir.to_string_lossy()))
        .unwrap_or(false);
    let dst = if src_in_store {
        src.clone()
    } else {
        let base_stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(DEFAULT_PROFILE_NAME);
        let file_name = if base_stem.contains("__") {
            format!("{}.reap", sanitize_token(base_stem, 80, DEFAULT_PROFILE_NAME))
        } else {
            let fam = model_family_stem(&model_path);
            let prof = sanitize_profile_name(Some(base_stem));
            format!("{fam}__{prof}.reap")
        };
        let target = store_dir.join(file_name);
        std::fs::write(&target, &bytes)
            .map_err(|e| format!("failed to write {}: {e}", target.display()))?;
        target
    };

    let stem = dst
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(DEFAULT_PROFILE_NAME);
    let file_name = dst
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("coder.reap")
        .to_string();
    let display = display_name_from_stem(stem);
    let model_match = filename_matches_model_family(stem, &model_path);
    parse_reap1_bytes(
        &bytes,
        &display,
        &file_name,
        &dst.display().to_string(),
        true,
        model_match,
    )
    .ok_or_else(|| format!("{} is truncated or corrupted REAP1 data", src.display()))
}

// -----------------------------------------------------------------------------
// Static GGUF Dead / Empty Expert Scanner (zero GPU, zero inference)
// -----------------------------------------------------------------------------

fn ggml_type_block_info(ttype: u32) -> Option<(u64, u64)> {
    Some(match ttype {
        0 => (1, 4),      // F32
        1 => (1, 2),      // F16
        2 => (32, 18),    // Q4_0
        3 => (32, 20),    // Q4_1
        6 => (32, 22),    // Q5_0
        7 => (32, 24),    // Q5_1
        8 => (32, 34),    // Q8_0
        10 => (256, 84),  // Q2_K
        11 => (256, 110), // Q3_K
        12 => (256, 144), // Q4_K
        13 => (256, 176), // Q5_K
        14 => (256, 210), // Q6_K
        16 => (256, 54),  // IQ2_XXS
        17 => (256, 66),  // IQ2_XS
        18 => (256, 82),  // IQ3_XXS
        19 => (256, 50),  // IQ1_S
        20 => (32, 18),   // IQ4_NL
        21 => (256, 110), // IQ3_S
        22 => (256, 74),  // IQ2_S
        23 => (256, 136), // IQ4_XS
        29 => (256, 56),  // IQ1_M
        30 => (1, 2),     // BF16
        39 => (32, 17),   // MXFP4
        _ => return None,
    })
}

fn read_u32_le(f: &mut File) -> Result<u32, String> {
    let mut b = [0u8; 4];
    f.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le(f: &mut File) -> Result<u64, String> {
    let mut b = [0u8; 8];
    f.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u64::from_le_bytes(b))
}

fn read_gguf_str(f: &mut File) -> Result<String, String> {
    let n = read_u64_le(f)? as usize;
    if n > 1024 * 1024 {
        return Err("GGUF string too large".into());
    }
    let mut buf = vec![0u8; n];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn gguf_scalar_size(vt: u32) -> Option<i64> {
    Some(match vt {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4 | 5 | 6 => 4,
        10 | 11 | 12 => 8,
        _ => return None,
    })
}

fn skip_gguf_val(f: &mut File, vt: u32) -> Result<(), String> {
    if let Some(sz) = gguf_scalar_size(vt) {
        f.seek(SeekFrom::Current(sz)).map_err(|e| e.to_string())?;
        return Ok(());
    }
    match vt {
        8 => {
            let n = read_u64_le(f)? as i64;
            f.seek(SeekFrom::Current(n)).map_err(|e| e.to_string())?;
            Ok(())
        }
        9 => {
            let et = read_u32_le(f)?;
            let cnt = read_u64_le(f)?;
            if let Some(sz) = gguf_scalar_size(et) {
                f.seek(SeekFrom::Current(sz * (cnt as i64)))
                    .map_err(|e| e.to_string())?;
            } else {
                for _ in 0..cnt {
                    skip_gguf_val(f, et)?;
                }
            }
            Ok(())
        }
        _ => Err(format!("Unknown GGUF value type {vt}")),
    }
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let frac = (bits & 0x3ff) as u32;
    let f_bits = if exp == 0 {
        if frac == 0 {
            sign << 31
        } else {
            let mut e = -14i32;
            let mut m = frac;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            (sign << 31) | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        (sign << 31) | (0xff << 23) | (frac << 13)
    } else {
        (sign << 31) | ((exp + 112) << 23) | (frac << 13)
    };
    f32::from_bits(f_bits)
}

fn bf16_to_f32(bits: u16) -> f32 {
    f32::from_bits((bits as u32) << 16)
}

fn enumerate_shards(first_shard: &Path) -> Vec<PathBuf> {
    let Some(dir) = first_shard.parent() else {
        return vec![first_shard.to_path_buf()];
    };
    let stem = first_shard
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let prefix = strip_shard_stem(stem);
    if prefix == stem {
        return vec![first_shard.to_path_buf()];
    }
    let mut shards = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            if !p
                .extension()
                .and_then(|s| s.to_str())
                .map(|x| x.eq_ignore_ascii_case("gguf"))
                .unwrap_or(false)
            {
                continue;
            }
            let s = p.file_stem().and_then(|x| x.to_str()).unwrap_or("");
            if strip_shard_stem(s).eq_ignore_ascii_case(prefix) {
                shards.push(p);
            }
        }
    }
    if shards.is_empty() {
        shards.push(first_shard.to_path_buf());
    } else {
        shards.sort();
    }
    shards
}

fn scan_dead_experts_blocking(
    model_path: &str,
    save_profile: bool,
) -> Result<DeadExpertScanReport, String> {
    let t0 = Instant::now();
    let root = PathBuf::from(model_path.trim());
    if !root.is_file() {
        return Err(format!("Model file not found: {}", root.display()));
    }
    let shards = enumerate_shards(&root);

    let mut max_layer_seen: u32 = 0;
    let mut n_expert_seen: u32 = 0;
    let mut router_norms: Vec<(u32, Vec<f64>)> = Vec::new();
    let mut total_exp_slices: u64 = 0;
    let mut total_exp_bytes: u64 = 0;
    let mut dead_exp_slices: u64 = 0;
    let mut near_zero_exp_slices: u64 = 0;
    let mut dead_exp_bytes: u64 = 0;
    let mut dead_flags: std::collections::HashMap<(u32, u32), bool> = std::collections::HashMap::new();

    for shard in &shards {
        let mut f = File::open(shard).map_err(|e| format!("open {}: {e}", shard.display()))?;
        let mut magic = [0u8; 4];
        f.read_exact(&mut magic).map_err(|e| e.to_string())?;
        if &magic != b"GGUF" {
            continue;
        }
        let _ver = read_u32_le(&mut f)?;
        let n_tensors = read_u64_le(&mut f)?;
        let n_kv = read_u64_le(&mut f)?;

        let mut align: u64 = 32;
        for _ in 0..n_kv {
            let k = read_gguf_str(&mut f)?;
            let vt = read_u32_le(&mut f)?;
            if k == "general.alignment" && vt == 4 {
                align = read_u32_le(&mut f)? as u64;
            } else {
                skip_gguf_val(&mut f, vt)?;
            }
        }

        let mut tensors = Vec::with_capacity(n_tensors as usize);
        for _ in 0..n_tensors {
            let name = read_gguf_str(&mut f)?;
            let nd = read_u32_le(&mut f)? as usize;
            let mut dims = Vec::with_capacity(nd);
            for _ in 0..nd {
                dims.push(read_u64_le(&mut f)?);
            }
            let ttype = read_u32_le(&mut f)?;
            let offs = read_u64_le(&mut f)?;
            tensors.push((name, dims, ttype, offs));
        }
        let pos = f.stream_position().map_err(|e| e.to_string())?;
        let data_offs = (pos + align - 1) & !(align - 1);

        let mut probe_buf = [0u8; 512];
        let mut full_buf: Vec<u8> = Vec::new();

        for (name, dims, ttype, offs) in &tensors {
            if !name.starts_with("blk.") {
                continue;
            }
            let mut split = name.splitn(3, '.');
            let _blk = split.next();
            let Some(il) = split.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let rest = split.next().unwrap_or("");
            max_layer_seen = max_layer_seen.max(il + 1);

            if rest == "ffn_gate_inp.weight" && dims.len() == 2 && matches!(*ttype, 0 | 1 | 30) {
                let n_embd = dims[0] as usize;
                let n_exp = dims[1] as usize;
                n_expert_seen = n_expert_seen.max(n_exp as u32);
                let elem_bytes = if *ttype == 0 { 4 } else { 2 };
                let total = n_embd * n_exp * elem_bytes;
                let mut raw = vec![0u8; total];
                f.seek(SeekFrom::Start(data_offs + *offs))
                    .map_err(|e| e.to_string())?;
                f.read_exact(&mut raw).map_err(|e| e.to_string())?;
                let mut norms = Vec::with_capacity(n_exp);
                for e in 0..n_exp {
                    let mut sq = 0.0_f64;
                    let base = e * n_embd * elem_bytes;
                    for d in 0..n_embd {
                        let o = base + d * elem_bytes;
                        let v = match *ttype {
                            0 => f32::from_le_bytes(raw[o..o + 4].try_into().unwrap()) as f64,
                            1 => f16_to_f32(u16::from_le_bytes(raw[o..o + 2].try_into().unwrap())) as f64,
                            _ => bf16_to_f32(u16::from_le_bytes(raw[o..o + 2].try_into().unwrap())) as f64,
                        };
                        sq += v * v;
                    }
                    norms.push(sq.sqrt());
                }
                router_norms.push((il, norms));
            } else if matches!(
                rest,
                "ffn_gate_exps.weight"
                    | "ffn_up_exps.weight"
                    | "ffn_down_exps.weight"
                    | "ffn_gate_up_exps.weight"
            ) && dims.len() == 3
            {
                let Some((bs, ts)) = ggml_type_block_info(*ttype) else {
                    continue;
                };
                let n_exp = dims[2];
                n_expert_seen = n_expert_seen.max(n_exp as u32);
                let slice_bytes = ((dims[0] * dims[1]) / bs) * ts;
                total_exp_bytes += slice_bytes * n_exp;
                total_exp_slices += n_exp;

                let probe_len = (slice_bytes as usize).min(probe_buf.len());
                for e in 0..n_exp {
                    let base_o = data_offs + *offs + e * slice_bytes;
                    f.seek(SeekFrom::Start(base_o)).map_err(|e| e.to_string())?;
                    f.read_exact(&mut probe_buf[..probe_len])
                        .map_err(|e| e.to_string())?;
                    if probe_buf[..probe_len].iter().all(|&b| b == 0) {
                        full_buf.resize(slice_bytes as usize, 0);
                        f.seek(SeekFrom::Start(base_o)).map_err(|e| e.to_string())?;
                        f.read_exact(&mut full_buf).map_err(|e| e.to_string())?;
                        let zero_cnt = full_buf.iter().filter(|&&b| b == 0).count();
                        if zero_cnt == full_buf.len() {
                            dead_exp_slices += 1;
                            dead_exp_bytes += slice_bytes;
                            dead_flags.insert((il, e as u32), true);
                        } else if (zero_cnt as f64) > (full_buf.len() as f64) * 0.95 {
                            near_zero_exp_slices += 1;
                        }
                    }
                }
            }
        }
    }

    let mut zero_router_rows: u32 = 0;
    let mut tiny_router_rows: u32 = 0;
    for (il, norms) in &router_norms {
        let mut sorted = norms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let med = sorted.get(sorted.len() / 2).copied().unwrap_or(1.0).max(1e-12);
        for (e, &v) in norms.iter().enumerate() {
            if v == 0.0 {
                zero_router_rows += 1;
                dead_flags.insert((*il, e as u32), true);
            } else if v < med * 0.10 {
                tiny_router_rows += 1;
            }
        }
    }

    let mut saved_profile_path: Option<String> = None;
    if save_profile && (dead_exp_slices > 0 || zero_router_rows > 0) && max_layer_seen > 0 && n_expert_seen > 0 {
        let nl = max_layer_seen as usize;
        let ne = n_expert_seen as usize;
        let mut out = Vec::with_capacity(REAP_HDR_BYTES + nl * 8 + nl * ne * 16);
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.extend_from_slice(REAP_MAGIC);
        out.extend_from_slice(&REAP_VERSION.to_le_bytes());
        out.extend_from_slice(&max_layer_seen.to_le_bytes());
        out.extend_from_slice(&n_expert_seen.to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes());
        out.extend_from_slice(&now_s.to_le_bytes());
        for _ in 0..nl {
            out.extend_from_slice(&1u64.to_le_bytes());
        }
        for il in 0..max_layer_seen {
            for e in 0..n_expert_seen {
                let hit = if dead_flags.contains_key(&(il, e)) { 0u64 } else { 1u64 };
                out.extend_from_slice(&hit.to_le_bytes());
            }
        }
        for il in 0..max_layer_seen {
            for e in 0..n_expert_seen {
                let score = if dead_flags.contains_key(&(il, e)) { 0.0_f64 } else { 1.0_f64 };
                out.extend_from_slice(&score.to_le_bytes());
            }
        }
        let dir = reap_extras_dir();
        let _ = std::fs::create_dir_all(&dir);
        let dst = default_profile_path_in(&dir, model_path, Some("dead-zero"));
        if std::fs::write(&dst, &out).is_ok() {
            saved_profile_path = Some(dst.display().to_string());
        }
    }

    let total_gib = ((total_exp_bytes as f64) / (1024.0 * 1024.0 * 1024.0) * 100.0).round() / 100.0;
    let dead_gib = ((dead_exp_bytes as f64) / (1024.0 * 1024.0 * 1024.0) * 1000.0).round() / 1000.0;
    let elapsed_ms = t0.elapsed().as_millis() as u64;

    let verdict = if dead_exp_slices > 0 || zero_router_rows > 0 {
        format!(
            "Found {} zero expert slices ({:.2} GiB) · {} dead routers",
            dead_exp_slices, dead_gib, zero_router_rows
        )
    } else if near_zero_exp_slices > 0 || tiny_router_rows > 0 {
        format!(
            "0 empty · {} near-zero slices · {} weak routers",
            near_zero_exp_slices, tiny_router_rows
        )
    } else {
        format!(
            "0 dead experts ({}L × {}E all live · {:.1} GiB) — use REAP profile",
            max_layer_seen, n_expert_seen, total_gib
        )
    };

    Ok(DeadExpertScanReport {
        n_layer: max_layer_seen,
        n_expert: n_expert_seen,
        total_expert_slices: total_exp_slices,
        total_expert_gib: total_gib,
        router_layers_scanned: router_norms.len() as u32,
        zero_router_rows,
        tiny_router_rows,
        dead_expert_slices: dead_exp_slices,
        near_zero_expert_slices: near_zero_exp_slices,
        dead_gib,
        elapsed_ms,
        verdict,
        saved_profile_path,
    })
}

#[tauri::command]
pub async fn scan_dead_experts(
    model_path: String,
    save_profile: Option<bool>,
) -> Result<DeadExpertScanReport, String> {
    let save = save_profile.unwrap_or(false);
    tokio::task::spawn_blocking(move || scan_dead_experts_blocking(&model_path, save))
        .await
        .map_err(|e| format!("scan_dead_experts panicked: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_reap1(
        n_layer: u32,
        n_expert: u32,
        total_tokens: u64,
        layer_tokens: &[u64],
        hits: &[u64],
        sums: &[f64],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(REAP_MAGIC);
        out.extend_from_slice(&REAP_VERSION.to_le_bytes());
        out.extend_from_slice(&n_layer.to_le_bytes());
        out.extend_from_slice(&n_expert.to_le_bytes());
        out.extend_from_slice(&total_tokens.to_le_bytes());
        out.extend_from_slice(&1_797_800_000u64.to_le_bytes());
        for &t in layer_tokens {
            out.extend_from_slice(&t.to_le_bytes());
        }
        for &h in hits {
            out.extend_from_slice(&h.to_le_bytes());
        }
        for &s in sums {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn parses_reap1_and_computes_bottom_mass_percentages() {
        let layer_tokens = vec![1000u64, 1000u64];
        let hits = vec![10u64; 20];
        let mut sums = vec![0.0_f64; 20];
        for l in 0..2 {
            for e in 3..10 {
                sums[l * 10 + e] = 10.0;
            }
        }
        let bytes = build_reap1(2, 10, 1000, &layer_tokens, &hits, &sums);
        let s = parse_reap1_bytes(&bytes, "coder", "model__coder.reap", "model__coder.reap", true, true)
            .expect("valid REAP1");
        assert_eq!(s.n_layer, 2);
        assert_eq!(s.n_expert, 10);
        assert_eq!(s.total_tokens, 1000);
        assert_eq!(s.profiled_layers, 2);
        assert!((s.zero_hit_pct - 30.0).abs() < 0.01);
        assert!((s.bottom_10_mass_pct - 0.0).abs() < 0.01);
    }

    #[test]
    fn strips_quant_and_shard_suffixes_for_cross_quant_family_stem() {
        assert_eq!(
            model_family_stem(r"C:\AI\DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00001-of-00007.gguf"),
            "DeepSeek-V4.1-Flash-1214"
        );
        assert_eq!(
            model_family_stem(r"C:\AI\DeepSeek-V4.1-Flash-1214-UD-Q4_K_XL-00003-of-00012.gguf"),
            "DeepSeek-V4.1-Flash-1214"
        );
        assert_eq!(
            model_family_stem(r"C:\AI\Qwen3.8-Flash-Next-GSQ-RCO-IQ3_S-00001-of-00002.gguf"),
            "Qwen3.8-Flash-Next-GSQ-RCO"
        );
    }

    #[test]
    fn sanitize_profile_name_defaults_and_strips_unsafe_chars() {
        assert_eq!(sanitize_profile_name(None), "coder");
        assert_eq!(sanitize_profile_name(Some("  ")), "coder");
        assert_eq!(sanitize_profile_name(Some("../Rust Dev!")), "rust_dev");
    }
}
