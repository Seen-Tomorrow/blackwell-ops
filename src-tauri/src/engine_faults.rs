//! Centralized engine fault registry — converts raw llama.cpp stderr lines,
//! assertions, and crash reasons into typed fault codes with human-readable
//! headlines, preserved raw detail, and actionable UI/controller hints.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineFaultCode {
    OomVram,
    OomRam,
    DraftIncompatible,
    DraftSpecMismatch,
    UnsupportedArch,
    MissingDll,
    InvalidArg,
    EngineAssertion,
    ModelLoadFailed,
    Unknown,
}

impl EngineFaultCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OomVram => "oom_vram",
            Self::OomRam => "oom_ram",
            Self::DraftIncompatible => "draft_incompatible",
            Self::DraftSpecMismatch => "draft_spec_mismatch",
            Self::UnsupportedArch => "unsupported_arch",
            Self::MissingDll => "missing_dll",
            Self::InvalidArg => "invalid_arg",
            Self::EngineAssertion => "engine_assertion",
            Self::ModelLoadFailed => "model_load_failed",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineFault {
    pub code: EngineFaultCode,
    pub headline: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
}

impl EngineFault {
    /// Human-readable single-line message for BOC and toasts.
    pub fn format_user_message(&self) -> String {
        let mut out = self.headline.clone();
        if let Some(detail) = self.detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !out.to_ascii_lowercase().contains(&detail.to_ascii_lowercase()) {
                out.push_str(" — ");
                out.push_str(detail);
            }
        }
        if let Some(hint) = self.hint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(" · ");
            out.push_str(hint);
        }
        out
    }
}

/// Extract a concise, human-useful detail from a `GGML_ASSERT(...)` or
/// `Assertion failed` stderr line. Prefers an embedded quoted explanation if
/// present, and falls back to the actual assertion expression inside
/// `GGML_ASSERT(...)` so unquoted assertions are never discarded.
pub fn extract_ggml_assert_detail(line: &str) -> Option<String> {
    let cleaned = crate::engine_utils::strip_ansi(line);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ascii = trimmed.to_ascii_lowercase();
    if let Some(marker) = ascii.find("ggml_assert") {
        let after = &trimmed[marker..];
        if let Some(open) = after.find('"') {
            if let Some(close) = after[open + 1..].find('"') {
                let quoted = after[open + 1..open + 1 + close].trim();
                if !quoted.is_empty() {
                    return Some(quoted.chars().take(180).collect());
                }
            }
        }
        // No quoted message — keep the actual GGML_ASSERT(...) expression.
        if let Some(paren_open) = after.find('(') {
            let mut depth = 0usize;
            for (offset, ch) in after[paren_open..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            let expr = after[..=paren_open + offset].trim();
                            if !expr.is_empty() {
                                return Some(expr.chars().take(180).collect());
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        return Some(after.chars().take(180).collect::<String>().trim().to_string());
    }
    if ascii.contains("assertion failed") {
        return Some(trimmed.chars().take(180).collect());
    }
    None
}

fn compact_snippet(text: &str, max_chars: usize) -> Option<String> {
    let stripped = crate::engine_utils::strip_ansi(text);
    let collapsed: String = stripped
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(max_chars).collect())
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Classify an engine failure from the primary reason + optional stderr tail.
pub fn classify_fault(reason: &str, stderr_tail: Option<&str>) -> EngineFault {
    let combined_raw = match stderr_tail.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tail) if !reason.to_ascii_lowercase().contains(&tail.to_ascii_lowercase()) => {
            format!("{reason}\n{tail}")
        }
        _ => reason.to_string(),
    };
    let combined = crate::engine_utils::strip_ansi(&combined_raw);
    let lower = combined.to_ascii_lowercase();

    // 1. Missing DLL / Windows loader death
    if contains_any(&lower, &["0xc0000135", "missing dependent dll"]) {
        return EngineFault {
            code: EngineFaultCode::MissingDll,
            headline: "Missing runtime DLL".to_string(),
            detail: compact_snippet(reason, 220),
            hint: Some("Check CUDA / runtime toolchain DLLs".to_string()),
        };
    }

    // 2. Spec-type / draft configuration mismatch (explicit engine error)
    if contains_any(
        &lower,
        &[
            "requires a dflash draft model",
            "does not match the draft model",
            "requires a draft context",
            "cannot be combined",
            "has no confidence head",
            "spec-draft-p-min",
            "draft model is not eagle3",
        ],
    ) {
        return EngineFault {
            code: EngineFaultCode::DraftSpecMismatch,
            headline: "Speculative draft configuration mismatch".to_string(),
            detail: extract_ggml_assert_detail(&combined).or_else(|| compact_snippet(&combined, 200)),
            hint: Some("Adjust SPEC mode or pick a matching draft model".to_string()),
        };
    }

    // 3. Incompatible draft / MTP / DFlash / EAGLE3 model (including assertions in speculative.cpp)
    if contains_any(
        &lower,
        &[
            "draft model vocab",
            "draft model number of sequences",
            "failed to load draft model",
            "failed to create mtp context",
            "h_nextn",
            "target_layer_ids",
            "eagle3 requires",
            "dflash requires",
            "dflash2 selector",
            "lilicorr scorer",
            "dspark draws",
            "mtp requires",
            "mtp input row width",
            "draft sequence",
            "speculative",
            "draft model",
        ],
    ) {
        return EngineFault {
            code: EngineFaultCode::DraftIncompatible,
            headline: "Draft model incompatible with target".to_string(),
            detail: extract_ggml_assert_detail(&combined).or_else(|| compact_snippet(&combined, 200)),
            hint: Some("Disable SPEC or select a compatible draft model".to_string()),
        };
    }

    // 4. VRAM / GPU out-of-memory
    let is_alloc_fail = lower.contains("unable to allocate") && !lower.contains("allocated '");
    let is_cpu_alloc = contains_any(
        &lower,
        &[
            "unable to allocate cpu",
            "failed to allocate cpu",
            "cpu_mapped",
            "std::bad_alloc",
            "memory allocation of",
            "not enough host memory",
        ],
    );
    if !is_cpu_alloc
        && (contains_any(
            &lower,
            &[
                "out of memory",
                "cudamalloc failed",
                "cuda error",
                "ggml_cuda error",
                "vk::outofdevicememoryerror",
                "not enough vram",
                "failed to allocate cuda",
                "unable to allocate cuda",
            ],
        ) || is_alloc_fail)
    {
        return EngineFault {
            code: EngineFaultCode::OomVram,
            headline: "Out of VRAM".to_string(),
            detail: compact_snippet(stderr_tail.unwrap_or(reason), 200),
            hint: Some("Lower CTX, agents, or KV precision and try again".to_string()),
        };
    }

    // 5. Host RAM / commit out-of-memory
    if is_cpu_alloc {
        return EngineFault {
            code: EngineFaultCode::OomRam,
            headline: "Out of system RAM".to_string(),
            detail: compact_snippet(stderr_tail.unwrap_or(reason), 200),
            hint: Some("Free host RAM or lower CTX / offload settings".to_string()),
        };
    }

    // 5b. Hadamard-folded model refused -sm tensor (llama.cpp 1.2.0 #33080)
    if lower.contains("hadamard-folded")
        || (lower.contains("llama_split_mode_tensor") && lower.contains("prism.hadamard"))
    {
        return EngineFault {
            code: EngineFaultCode::InvalidArg,
            headline: "TENSOR split is not supported for Hadamard-folded models".to_string(),
            detail: compact_snippet(stderr_tail.unwrap_or(reason), 200),
            hint: Some("Switch Split Mode to LAYER (-sm layer) in MULTI-GPU settings".to_string()),
        };
    }

    // 6. Unsupported architecture / corrupt or unknown GGUF
    if contains_any(
        &lower,
        &[
            "unknown model architecture",
            "unsupported model",
            "unknown tensor type",
            "invalid gguf",
            "not supported",
            "not implemented",
        ],
    ) {
        return EngineFault {
            code: EngineFaultCode::UnsupportedArch,
            headline: "Unsupported model or feature in this engine build".to_string(),
            detail: compact_snippet(stderr_tail.unwrap_or(reason), 200),
            hint: Some("Try updating the engine build (EDGE) or disabling unsupported flags".to_string()),
        };
    }

    // 7. Invalid CLI argument
    if contains_any(
        &lower,
        &[
            "error: invalid argument",
            "unknown argument",
            "invalid value for",
            "unrecognized option",
        ],
    ) {
        return EngineFault {
            code: EngineFaultCode::InvalidArg,
            headline: "Engine rejected a launch flag".to_string(),
            detail: compact_snippet(stderr_tail.unwrap_or(reason), 200),
            hint: Some("Check custom flags or provider parameter overrides".to_string()),
        };
    }

    // 8. Generic GGML_ASSERT / assertion failure
    if lower.contains("ggml_assert") || lower.contains("assertion failed") {
        let detail = extract_ggml_assert_detail(&combined);
        return EngineFault {
            code: EngineFaultCode::EngineAssertion,
            headline: "Engine assertion failed".to_string(),
            detail,
            hint: Some("Check engine logs — often caused by an incompatible draft or flag".to_string()),
        };
    }

    // 9. Generic model load failure
    if lower.contains("model loading error") || lower.contains("failed to load model") {
        return EngineFault {
            code: EngineFaultCode::ModelLoadFailed,
            headline: "Model load failed".to_string(),
            detail: compact_snippet(stderr_tail.unwrap_or(reason), 200),
            hint: Some("Check VRAM, CTX size, and launch flags".to_string()),
        };
    }

    // 10. Fallback
    EngineFault {
        code: EngineFaultCode::Unknown,
        headline: compact_snippet(reason, 200).unwrap_or_else(|| "Model load failed".to_string()),
        detail: stderr_tail.and_then(|t| compact_snippet(t, 200)),
        hint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_vram_oom_and_ram_oom_separately() {
        let vram = classify_fault("cudaMalloc failed: out of memory", None);
        assert_eq!(vram.code, EngineFaultCode::OomVram);
        assert!(vram.hint.is_some());

        let ram = classify_fault("std::bad_alloc", None);
        assert_eq!(ram.code, EngineFaultCode::OomRam);
    }

    #[test]
    fn classifies_draft_assertion_as_draft_incompatible_and_preserves_detail() {
        let line = r#"GGML_ASSERT(n_embd == llama_model_n_embd_out(llama_get_model(ctx_tgt)) && "MTP input row width must match the target h_nextn width") failed"#;
        let fault = classify_fault(line, None);
        assert_eq!(fault.code, EngineFaultCode::DraftIncompatible);
        assert_eq!(
            fault.detail.as_deref(),
            Some("MTP input row width must match the target h_nextn width")
        );
    }

    #[test]
    fn preserves_unquoted_ggml_assert_expression() {
        let line = "C:\\src\\llama.cpp:123: GGML_ASSERT(row_width == n_embd) failed";
        let fault = classify_fault(line, None);
        assert_eq!(fault.code, EngineFaultCode::EngineAssertion);
        assert_eq!(fault.detail.as_deref(), Some("GGML_ASSERT(row_width == n_embd)"));
    }

    #[test]
    fn classifies_spec_type_mismatch() {
        let line = "--spec-type draft-dflash does not match the draft model: use draft-dflash2";
        let fault = classify_fault(line, None);
        assert_eq!(fault.code, EngineFaultCode::DraftSpecMismatch);
    }

    #[test]
    fn classifies_missing_dll() {
        let fault = classify_fault("Engine exited with code 0xC0000135", None);
        assert_eq!(fault.code, EngineFaultCode::MissingDll);
    }

    #[test]
    fn classifies_invalid_cli_arg() {
        let fault = classify_fault("error: invalid argument: --bogus-flag", None);
        assert_eq!(fault.code, EngineFaultCode::InvalidArg);
    }

    #[test]
    fn classifies_hadamard_tensor_split_refusal() {
        let line = "error loading model: LLAMA_SPLIT_MODE_TENSOR is not supported for models with Hadamard-folded weights (prism.hadamard), use -sm layer";
        let fault = classify_fault("Engine exited", Some(line));
        assert_eq!(fault.code, EngineFaultCode::InvalidArg);
        assert!(fault.hint.as_deref().unwrap_or("").contains("LAYER"));
    }
}
