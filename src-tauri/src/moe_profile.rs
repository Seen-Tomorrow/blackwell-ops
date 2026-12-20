//! Persistent MoE hot-expert routing profiles (`MCP1`).
//!
//! Patched `ggml-master` (`llama-moe-cache-ext.h`) reads and writes a compact binary file
//! (`{config_dir}/cache/moe-profiles/<stem>_<hash16>.mcp1`) containing per-(layer, expert)
//! exponentially-blended CRF hotness scores and per-layer token counts.
//!
//! This module resolves the deterministic profile path for any GGUF model, parses `MCP1`
//! files to compute per-layer normalized Shannon entropy $H_l \in [0, 1]$ for `SMART` trim
//! selection, and exposes Tauri IPC commands for the frontend.

use serde::Serialize;
use std::path::{Path, PathBuf};

const MCP_MAGIC: &[u8; 4] = b"MCP1";
const MCP_VERSION: u32 = 1;
const MCP_HDR_BYTES: usize = 32;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MoeLayerEntropy {
    pub layer: u32,
    pub tokens: u64,
    /// Normalized Shannon entropy in `[0.0, 1.0]` (0 = 1 expert carries 100%, 1 = uniform).
    /// `None` when this layer has not been profiled yet.
    pub entropy: Option<f64>,
    /// Share of total CRF mass held by the top 10% hottest experts in this layer.
    pub top10_share: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MoeProfileSummary {
    pub path: String,
    pub n_layer: u32,
    pub n_expert: u32,
    pub total_tokens: u64,
    pub updated_unix_s: u64,
    pub profiled_layers: u32,
    pub layers: Vec<MoeLayerEntropy>,
}

pub fn profiles_dir() -> PathBuf {
    crate::config::config_dir()
        .join("cache")
        .join("moe-profiles")
}

/// Normalize a model path so all shards (`-00001-of-00007.gguf`) and casing variants
/// resolve to the exact same `.mcp1` profile file.
fn canonical_model_key(model_path: &str) -> (String, String) {
    let trimmed = model_path.trim().replace('\\', "/");
    let lower = trimmed.to_ascii_lowercase();

    // Strip trailing shard tag `-00001-of-00007.gguf` so shard 1 / directory rename stay stable.
    let key = strip_shard_suffix(&lower);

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

fn strip_shard_stem(stem: &str) -> &str {
    // Matches `...-00001-of-00007` (5-digit shard index & total)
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

fn strip_shard_suffix(path_lower: &str) -> String {
    if let Some(base) = path_lower.strip_suffix(".gguf") {
        let stripped = strip_shard_stem(base);
        format!("{stripped}.gguf")
    } else {
        path_lower.to_string()
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Deterministic `.mcp1` profile file path for `model_path` under `base_dir`.
pub fn profile_path_in(base_dir: &Path, model_path: &str) -> PathBuf {
    let (key, stem) = canonical_model_key(model_path);
    let hash = fnv1a_64(key.as_bytes());
    base_dir.join(format!("{stem}_{hash:016x}.mcp1"))
}

/// Deterministic `.mcp1` profile file path for `model_path` under `{config_dir}/cache/moe-profiles`.
pub fn profile_path_for_model(model_path: &str) -> PathBuf {
    profile_path_in(&profiles_dir(), model_path)
}

/// Parse an `MCP1` binary buffer and compute per-layer normalized Shannon entropy.
pub fn parse_mcp1_bytes(data: &[u8], path_label: &str) -> Option<MoeProfileSummary> {
    if data.len() < MCP_HDR_BYTES || &data[0..4] != MCP_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(data[4..8].try_into().ok()?);
    let n_layer = u32::from_le_bytes(data[8..12].try_into().ok()?);
    let n_expert = u32::from_le_bytes(data[12..16].try_into().ok()?);
    let total_tokens = u64::from_le_bytes(data[16..24].try_into().ok()?);
    let updated_unix_s = u64::from_le_bytes(data[24..32].try_into().ok()?);

    if version != MCP_VERSION || n_layer == 0 || n_expert == 0 {
        return None;
    }
    let nl = n_layer as usize;
    let ne = n_expert as usize;
    let tok_bytes = nl.checked_mul(8)?;
    let crf_count = nl.checked_mul(ne)?;
    let crf_bytes = crf_count.checked_mul(4)?;
    let expected = MCP_HDR_BYTES.checked_add(tok_bytes)?.checked_add(crf_bytes)?;
    if data.len() < expected {
        return None;
    }

    let ln_e = if ne > 1 { (ne as f64).ln() } else { 1.0 };
    let top10_n = (ne / 10).max(1);
    let crf_start = MCP_HDR_BYTES + tok_bytes;

    let mut layers = Vec::with_capacity(nl);
    let mut profiled_layers: u32 = 0;
    let mut row_vals = Vec::with_capacity(ne);

    for il in 0..nl {
        let t_off = MCP_HDR_BYTES + il * 8;
        let tokens = u64::from_le_bytes(data[t_off..t_off + 8].try_into().ok()?);

        row_vals.clear();
        let mut sum = 0.0_f64;
        for e in 0..ne {
            let c_off = crf_start + (il * ne + e) * 4;
            let v = f32::from_le_bytes(data[c_off..c_off + 4].try_into().ok()?) as f64;
            if v.is_finite() && v > 0.0 {
                row_vals.push(v);
                sum += v;
            }
        }

        let (entropy, top10_share) = if tokens > 0 && sum > 0.0 {
            profiled_layers += 1;
            let mut h = 0.0_f64;
            for &v in &row_vals {
                let p = v / sum;
                h -= p * p.ln();
            }
            let h_norm = (h / ln_e).clamp(0.0, 1.0);
            row_vals.sort_by(|a, b| b.total_cmp(a));
            let top_sum: f64 = row_vals.iter().take(top10_n).sum();
            (Some(h_norm), Some((top_sum / sum).clamp(0.0, 1.0)))
        } else {
            (None, None)
        };

        layers.push(MoeLayerEntropy {
            layer: il as u32,
            tokens,
            entropy,
            top10_share,
        });
    }

    Some(MoeProfileSummary {
        path: path_label.to_string(),
        n_layer,
        n_expert,
        total_tokens,
        updated_unix_s,
        profiled_layers,
        layers,
    })
}

pub fn read_profile_for_model(model_path: &str) -> Option<MoeProfileSummary> {
    if model_path.trim().is_empty() {
        return None;
    }
    let path = profile_path_for_model(model_path);
    let data = std::fs::read(&path).ok()?;
    parse_mcp1_bytes(&data, &path.display().to_string())
}

#[tauri::command]
pub fn get_moe_layer_entropy(model_path: String) -> Option<MoeProfileSummary> {
    read_profile_for_model(&model_path)
}

#[tauri::command]
pub fn clear_moe_profile(model_path: String) -> Result<bool, String> {
    if model_path.trim().is_empty() {
        return Ok(false);
    }
    let path = profile_path_for_model(&model_path);
    if !path.exists() {
        return Ok(false);
    }
    std::fs::remove_file(&path).map_err(|e| format!("failed to delete {}: {e}", path.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_mcp1(n_layer: u32, n_expert: u32, layer_tokens: &[u64], crf: &[f32]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MCP_MAGIC);
        out.extend_from_slice(&MCP_VERSION.to_le_bytes());
        out.extend_from_slice(&n_layer.to_le_bytes());
        out.extend_from_slice(&n_expert.to_le_bytes());
        out.extend_from_slice(&512u64.to_le_bytes());
        out.extend_from_slice(&1_700_000_000u64.to_le_bytes());
        for &t in layer_tokens {
            out.extend_from_slice(&t.to_le_bytes());
        }
        for &c in crf {
            out.extend_from_slice(&c.to_le_bytes());
        }
        out
    }

    #[test]
    fn parses_concentrated_uniform_and_unprofiled_layers() {
        let ne = 100usize;
        let mut crf = vec![0.0f32; 3 * ne];
        // Layer 0: heavily concentrated on 2 experts
        crf[0] = 50.0;
        crf[1] = 50.0;
        // Layer 1: perfectly uniform across all 100 experts
        for e in 0..ne {
            crf[ne + e] = 1.0;
        }
        // Layer 2: unprofiled (0 tokens)
        let bytes = build_mcp1(3, ne as u32, &[256, 256, 0], &crf);
        let parsed = parse_mcp1_bytes(&bytes, "test.mcp1").expect("valid MCP1");

        assert_eq!(parsed.n_layer, 3);
        assert_eq!(parsed.n_expert, 100);
        assert_eq!(parsed.profiled_layers, 2);
        assert_eq!(parsed.total_tokens, 512);

        let h0 = parsed.layers[0].entropy.unwrap();
        let h1 = parsed.layers[1].entropy.unwrap();
        assert!(h0 < 0.2, "concentrated layer should have low entropy, got {h0}");
        assert!((h1 - 1.0).abs() < 1e-6, "uniform layer should have entropy ~1.0, got {h1}");
        assert!((parsed.layers[0].top10_share.unwrap() - 1.0).abs() < 1e-6);
        assert!((parsed.layers[1].top10_share.unwrap() - 0.1).abs() < 1e-6);
        assert!(parsed.layers[2].entropy.is_none());
    }

    #[test]
    fn rejects_invalid_or_truncated_buffers() {
        assert!(parse_mcp1_bytes(b"NOPE", "bad").is_none());
        let mut truncated = build_mcp1(2, 4, &[10, 10], &[1.0; 8]);
        truncated.pop();
        assert!(parse_mcp1_bytes(&truncated, "short").is_none());
    }

    #[test]
    fn normalizes_shard_paths_to_same_profile_file() {
        let dir = Path::new("C:/tmp/profiles");
        let p1 = profile_path_in(
            dir,
            r"C:\AI-MASTER\models\DeepSeek-V4.1-UD-Q2_K_XL-00001-of-00007.gguf",
        );
        let p2 = profile_path_in(
            dir,
            r"c:/ai-master/models/deepseek-v4.1-ud-q2_k_xl-00002-of-00007.gguf",
        );
        assert_eq!(p1, p2);
        assert!(p1.to_string_lossy().ends_with(".mcp1"));
    }
}
