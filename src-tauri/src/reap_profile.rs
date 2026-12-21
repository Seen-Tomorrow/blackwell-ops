//! Persistent On-the-Fly Virtual REAP saliency profiles (`REAP1`).
//!
//! Patched `ggml-master` (`src/llama-reap.h`) reads and writes compact binary `REAP1` files
//! under `{config_dir}/cache/reap-profiles/<model_stem>_<hash16>/<profile_name>.reap`.
//! Each profile stores associative per-(layer, expert) REAP saliency sums
//! $\sum |g_{l,e}(x)| \cdot \|f_{l,e}(x)\|_2$, hit counts, and per-layer token counts so
//! profiles can be re-fed across sessions and compacted cleanly on load with zero GGUF edits.

use serde::Serialize;
use std::path::{Path, PathBuf};

const REAP_MAGIC: &[u8; 4] = b"REAP";
const REAP_VERSION: u32 = 1;
const REAP_HDR_BYTES: usize = 32;

pub const DEFAULT_PROFILE_NAME: &str = "coder";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReapProfileSummary {
    pub name: String,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReapLaunchEnv {
    None,
    Collect { path: PathBuf },
    Prune { path: PathBuf, pct: u32 },
}

pub fn profiles_root_dir() -> PathBuf {
    crate::config::config_dir()
        .join("cache")
        .join("reap-profiles")
}

pub fn sanitize_profile_name(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or(DEFAULT_PROFILE_NAME)
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        DEFAULT_PROFILE_NAME.to_string()
    } else {
        trimmed.to_string()
    }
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

fn canonical_model_key(model_path: &str) -> (String, String) {
    let trimmed = model_path.trim().replace('\\', "/");
    let lower = trimmed.to_ascii_lowercase();
    let key = if let Some(base) = lower.strip_suffix(".gguf") {
        let stripped = strip_shard_stem(base);
        format!("{stripped}.gguf")
    } else {
        lower.clone()
    };
    let raw_stem = Path::new(&lower)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let clean_stem = strip_shard_stem(raw_stem);
    let safe_stem: String = clean_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let stem = if safe_stem.is_empty() {
        "model".to_string()
    } else {
        safe_stem
    };
    (key, stem)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn model_dir_in(base_dir: &Path, model_path: &str) -> PathBuf {
    let (key, stem) = canonical_model_key(model_path);
    let hash = fnv1a_64(key.as_bytes());
    base_dir.join(format!("{stem}_{hash:016x}"))
}

pub fn profile_path_in(base_dir: &Path, model_path: &str, profile_name: Option<&str>) -> PathBuf {
    let name = sanitize_profile_name(profile_name);
    model_dir_in(base_dir, model_path).join(format!("{name}.reap"))
}

pub fn profile_path_for_model(model_path: &str, profile_name: Option<&str>) -> PathBuf {
    profile_path_in(&profiles_root_dir(), model_path, profile_name)
}

/// Resolve the Virtual REAP environment directive for an engine launch.
///
/// Mutual safety invariant: collection (`LLAMA_REAP_COLLECT`) and compaction (`LLAMA_REAP_PROFILE`)
/// are never emitted together — collecting always observes all native experts.
pub fn resolve_launch_env(
    model_path: &str,
    profile_name: Option<&str>,
    prune_pct: u32,
    collect: bool,
) -> ReapLaunchEnv {
    if model_path.trim().is_empty() {
        return ReapLaunchEnv::None;
    }
    let path = profile_path_for_model(model_path, profile_name);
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
    let profile_name = config.get_param_str("reap_profile");
    resolve_launch_env(&config.model_path, profile_name.as_deref(), prune_pct, collect)
}

/// Parse a `REAP1` binary buffer and summarize per-layer sparsity & bottom-N% saliency mass.
pub fn parse_reap1_bytes(data: &[u8], name: &str, path_label: &str) -> Option<ReapProfileSummary> {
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
    })
}

pub fn list_profiles_in(base_dir: &Path, model_path: &str) -> Vec<ReapProfileSummary> {
    if model_path.trim().is_empty() {
        return Vec::new();
    }
    let dir = model_dir_in(base_dir, model_path);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if p.extension().and_then(|s| s.to_str()) != Some("reap") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Ok(bytes) = std::fs::read(&p) {
            if let Some(summary) = parse_reap1_bytes(&bytes, stem, &p.display().to_string()) {
                out.push(summary);
            }
        }
    }
    out.sort_by(|a, b| {
        let a_def = a.name == DEFAULT_PROFILE_NAME;
        let b_def = b.name == DEFAULT_PROFILE_NAME;
        b_def
            .cmp(&a_def)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

#[tauri::command]
pub fn list_reap_profiles(model_path: String) -> Vec<ReapProfileSummary> {
    list_profiles_in(&profiles_root_dir(), &model_path)
}

#[tauri::command]
pub fn delete_reap_profile(model_path: String, profile_name: String) -> Result<bool, String> {
    if model_path.trim().is_empty() {
        return Ok(false);
    }
    let path = profile_path_for_model(&model_path, Some(&profile_name));
    if !path.is_file() {
        return Ok(false);
    }
    std::fs::remove_file(&path).map_err(|e| format!("failed to delete {}: {e}", path.display()))?;
    Ok(true)
}

#[tauri::command]
pub fn import_reap_profile(
    model_path: String,
    profile_name: String,
    source_path: String,
) -> Result<ReapProfileSummary, String> {
    if model_path.trim().is_empty() {
        return Err("model_path is empty".into());
    }
    let src = Path::new(source_path.trim());
    let bytes = std::fs::read(src).map_err(|e| format!("failed to read {}: {e}", src.display()))?;
    let clean_name = sanitize_profile_name(Some(&profile_name));
    let dst = profile_path_for_model(&model_path, Some(&clean_name));
    let summary = parse_reap1_bytes(&bytes, &clean_name, &dst.display().to_string())
        .ok_or_else(|| format!("{} is not a valid REAP1 profile", src.display()))?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    std::fs::write(&dst, &bytes).map_err(|e| format!("failed to write {}: {e}", dst.display()))?;
    Ok(summary)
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
        // 2 layers x 10 experts: bottom 3 experts have 0, top 7 have equal weight 10.0
        let layer_tokens = vec![1000u64, 1000u64];
        let hits = vec![10u64; 20];
        let mut sums = vec![0.0_f64; 20];
        for l in 0..2 {
            for e in 3..10 {
                sums[l * 10 + e] = 10.0;
            }
        }
        let bytes = build_reap1(2, 10, 1000, &layer_tokens, &hits, &sums);
        let s = parse_reap1_bytes(&bytes, "coder", "coder.reap").expect("valid REAP1");
        assert_eq!(s.n_layer, 2);
        assert_eq!(s.n_expert, 10);
        assert_eq!(s.total_tokens, 1000);
        assert_eq!(s.profiled_layers, 2);
        assert!((s.zero_hit_pct - 30.0).abs() < 0.01);
        assert!((s.bottom_10_mass_pct - 0.0).abs() < 0.01);
        assert!((s.bottom_20_mass_pct - 0.0).abs() < 0.01);
        assert!((s.bottom_30_mass_pct - 0.0).abs() < 0.01);
    }

    #[test]
    fn shard_suffixes_resolve_to_identical_reap_path() {
        let base = Path::new("/tmp/reap");
        let a = profile_path_in(
            base,
            r"C:\AI\DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00001-of-00007.gguf",
            Some("Coder"),
        );
        let b = profile_path_in(
            base,
            r"c:/ai/deepseek-v4.1-flash-1214-ud-q2_k_xl-00005-of-00007.gguf",
            Some("coder"),
        );
        assert_eq!(a, b);
    }

    #[test]
    fn sanitize_profile_name_defaults_and_strips_unsafe_chars() {
        assert_eq!(sanitize_profile_name(None), "coder");
        assert_eq!(sanitize_profile_name(Some("  ")), "coder");
        assert_eq!(sanitize_profile_name(Some("../Rust Dev!")), "rust_dev");
    }
}
