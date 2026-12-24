//! Provider Template System — data-driven CLI command generation.
//!
//! ProviderDefaultParam = schema for provider default configs on disk (read-only).
//! UserEditedTemplateParam = user's saved copy with runtime state (hidden, hiddenValues, etc.).
//! The build_command function iterates user params to construct the full argument list
//! without any hardcoded flag logic. Adding a new backend requires adding a provider folder to runtime/.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::types::EngineConfig;

fn resolve_auto_value(key: &str, model_path: &str) -> Option<String> {
    let cache = crate::model_cache::load_cache();
    let gguf = crate::model_cache::get_cached_with_cache(&cache, model_path)?;
    match key {
        "yarn_orig_ctx" if gguf.n_ctx_train > 0 => Some(gguf.n_ctx_train.to_string()),
        "rope_freq_base" if gguf.rope_freq_base > 0.0 => {
            Some(format!("{}", gguf.rope_freq_base as u32))
        }
        _ => None,
    }
}

/// Parse `cache_disk` value into a valid `--cache-disk-max-size` integer (`-1` = unlimited, `> 0` = MiB).
/// `"off"` / `"0"` / empty return `None` (disk prompt cache disabled).
fn parse_cache_disk_max_mib(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") {
        return None;
    }
    let n: i64 = trimmed.parse().ok()?;
    if n == -1 || n > 0 {
        Some(n)
    } else {
        None
    }
}

fn cache_ram_is_disabled(config: &EngineConfig) -> bool {
    config
        .get_param_str("cache_ram")
        .map(|v| v.trim() == "0")
        .unwrap_or(false)
}

// ── Template Types ──────────────────────────────────────────────────

/// Per-provider launch contract — flags injected before user params.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnProfile {
    #[serde(default = "default_model_flag")]
    pub model_flag: Vec<String>,
    #[serde(default = "default_port_flag")]
    pub port_flag: Vec<String>,
    #[serde(default = "default_alias_flag")]
    pub alias_flag: Vec<String>,
    /// Extra verbosity flags (e.g. ggml: `["-lv","4"]`; IK: `["--verbose"]`).
    #[serde(default)]
    pub verbosity_args: Vec<String>,
    /// Value-less flags injected at launch (e.g. IK: `["--fit"]`).
    #[serde(default)]
    pub spawn_flags: Vec<String>,
    /// Borrow `llama-fit-params.exe` from this provider when absent beside our server binary (e.g. IK → `ggml-master`).
    #[serde(default)]
    pub fit_binary_provider: String,
    #[serde(default = "default_true")]
    pub enable_metrics: bool,
    #[serde(default = "default_true")]
    pub supports_fusion: bool,
    /// Fusion metrics adapter id (e.g. `ggml_master`, `ggml_quiet`). Empty = auto from provider id.
    #[serde(default)]
    pub fusion_adapter: String,
    /// FIT scanner adapter id (e.g. `ggml_master`). Empty = auto from provider id.
    #[serde(default)]
    pub fit_adapter: String,
    #[serde(default = "default_gpu_env")]
    pub gpu_env: String,
    #[serde(default = "default_ngl_flag")]
    pub ngl_flag: Vec<String>,
    #[serde(default = "default_mmproj_flag")]
    pub mmproj_flag: Vec<String>,
    /// Max concurrent engine slots when this provider is installed (global stack uses the highest value across all providers).
    #[serde(default = "default_max_engine_slots")]
    pub max_engine_slots: usize,
    /// Max leading whitespace before a `--help` flag line is treated as a catalog entry.
    /// GGML-style help uses column-0 flags (0). IK-style help indents flags (typically 2–9).
    #[serde(default = "default_help_flag_max_indent")]
    pub help_flag_max_indent: u8,
    /// Auto VRAM mode for non-power-users — simplified engine config UI.
    #[serde(default)]
    pub auto_vram: bool,
    /// `ggml_fit_params` (--fit on + --fit-ctx) | `none`
    #[serde(default)]
    pub fit_style: String,
    /// Param keys shown in Essentials view (engine config panel filter).
    #[serde(default, rename = "essentialParamKeys")]
    pub essential_param_keys: Vec<String>,
    /// When false, UI omits tensor/row from SPLIT chips (provider lacks stable tensor+FIT).
    #[serde(default = "default_true")]
    pub tensor_split: bool,
}

fn default_model_flag() -> Vec<String> { vec!["-m".into()] }
fn default_port_flag() -> Vec<String> { vec!["--port".into()] }
fn default_alias_flag() -> Vec<String> { vec!["--alias".into()] }
fn default_gpu_env() -> String { "CUDA_VISIBLE_DEVICES".into() }
fn default_ngl_flag() -> Vec<String> { vec!["--n-gpu-layers".into()] }
fn default_mmproj_flag() -> Vec<String> { vec!["--mmproj".into()] }
fn default_true() -> bool { true }
fn default_max_engine_slots() -> usize { 32 }
fn default_help_flag_max_indent() -> u8 { 0 }

impl Default for SpawnProfile {
    fn default() -> Self {
        Self {
            model_flag: default_model_flag(),
            port_flag: default_port_flag(),
            alias_flag: default_alias_flag(),
            // Full loader inventory (model/KV/compute buffer lines) is required for
            // exact learned VRAM; `-lv 3` hides those lines on current ggml builds.
            verbosity_args: vec!["-lv".into(), "4".into()],
            spawn_flags: Vec::new(),
            fit_binary_provider: String::new(),
            enable_metrics: true,
            supports_fusion: true,
            fusion_adapter: String::new(),
            fit_adapter: String::new(),
            gpu_env: default_gpu_env(),
            ngl_flag: default_ngl_flag(),
            mmproj_flag: default_mmproj_flag(),
            max_engine_slots: default_max_engine_slots(),
            help_flag_max_indent: default_help_flag_max_indent(),
            auto_vram: false,
            fit_style: String::new(),
            essential_param_keys: Vec::new(),
            tensor_split: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderTemplate {
    pub binary_name: String,
    pub description: String,
    #[serde(default)]
    pub spawn_profile: SpawnProfile,
    #[serde(default)]
    pub params: Vec<ProviderDefaultParam>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderDefaultParam {
    pub key: String,
    pub label: String,
    /// CLI flag string. null for logic_only params.
    #[serde(default)]
    pub flag: Option<String>,
    /// Pair of CLI flags for arg_select_double — same value injected to both (e.g. --cache-type-k, --cache-type-v).
    #[serde(default, rename = "flag_pair")]
    pub flag_pair: Vec<String>,
    /// CLI parameter type (arg_select, slider, switch_onoff, etc.).
    #[serde(default = "crate::types::default_ptype")]
    pub ptype: String,
    /// CLI values array — for "arg_select" type, user selects from this list.
    #[serde(default)]
    pub values: Vec<serde_json::Value>,
    /// Slider step increment (for ptype="slider"). Range is derived from values[0]..values[last].
    #[serde(default)]
    pub step: Option<f64>,
    /// Default value shown as green in UI.
    #[serde(default)]
    pub default: serde_json::Value,
    /// UI grouping label (e.g., "Core", "Performance", "Feature Flags").
    #[serde(default)]
    pub ui_group: String,
    /// Tooltip/help text for the parameter.
    #[serde(default)]
    pub note: String,
    /// File scan pattern for path_scanner type (e.g., "*mmproj*").
    #[serde(default)]
    pub pattern: String,
    /// Additional flags to inject based on the selected value.
    /// Key is the user-facing value ("ON", "MOE_OPTIMAL"), value is a flat array of extra args.
    #[serde(default)]
    pub sub_params: Option<serde_json::Value>,
    /// Dock key — when set, param renders in a docked block above PARAMETERS instead of its ui_group.
    #[serde(default)]
    pub dock: String,
    /// Hidden by default — param is excluded from catalog UI and launch command until user toggles it on.
    #[serde(default)]
    pub hidden_default: bool,
    /// Values hidden only in engine Essentials / Full Auto cockpit (Full Assisted still shows).
    #[serde(
        default,
        rename = "essentialsHiddenValues",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub essentials_hidden_values: Vec<serde_json::Value>,
}

// ── Provider Default Config Loading (disk-based) ────────────────────

/// Read templateVersion from provider's default config JSON. Returns 1 if field missing/unparseable.
pub fn get_template_version_for_provider(provider_id: &str) -> u32 {
    let app_root = crate::config::app_root_dir();
    let config_path = app_root.join("runtime").join(provider_id).join("config")
        .join(format!("{}-default-config.json", provider_id));

    if !config_path.exists() { return 1; }
    let content = match std::fs::read_to_string(&config_path) { Ok(c) => c, Err(_) => return 1 };
    #[derive(Deserialize)]
    struct TvOnly { #[serde(default, rename = "templateVersion")] tv: u32 }
    serde_json::from_str::<TvOnly>(&content).ok().map(|o| o.tv).unwrap_or(1)
}

/// Default `build_profile` for a provider — the one place the BUILD FLAGS baseline comes
/// from: the panel's default, RESET, the DEFAULT/MODIFIED badge, and the seed for a provider
/// discovered from its template.
///
/// The **app channel** picks the CPU shape. DEV builds and packs the engines users download,
/// so it starts on the PORTABLE ship shape; a REL install can only build for the user's own
/// machine, so it starts on the factory template (compiled-in default as the last resort, so a
/// provider without a template cannot end up flag-less — which would silently build without
/// CUDA). A profile the user saved for a provider still wins over any of this.
pub fn default_build_profile_for_provider(provider_id: &str) -> String {
    if cfg!(debug_assertions) {
        if let Some(mode) = crate::reactor_foundry::cmake::dev_default_build_mode() {
            return mode.profile.to_string();
        }
    }

    let app_root = crate::config::app_root_dir();
    let config_path = app_root
        .join("runtime")
        .join(provider_id)
        .join("config")
        .join(format!("{}-default-config.json", provider_id));

    if let Ok(content) = std::fs::read_to_string(&config_path) {
        #[derive(Deserialize)]
        struct ProfileOnly {
            #[serde(default, rename = "build_profile")]
            build_profile: String,
        }
        if let Ok(parsed) = serde_json::from_str::<ProfileOnly>(&content) {
            let trimmed = parsed.build_profile.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    log::debug!(
        "[template] no build_profile template for '{}' — using compiled default",
        provider_id
    );
    crate::reactor_foundry::cmake::get_default_cmake_flags("ggml-llama")
        .trim()
        .to_string()
}

/// Load provider default config from disk: runtime/{id}/config/{id}-default-config.json
pub fn load_provider_defaults(provider_id: &str) -> Option<ProviderTemplate> {
    let app_root = crate::config::app_root_dir();
    let config_path = app_root.join("runtime").join(provider_id).join("config")
        .join(format!("{}-default-config.json", provider_id));

    if !config_path.exists() {
        log::debug!("[template] Default config not found at {}", config_path.display());
        return None;
    }

    let content = match std::fs::read_to_string(&config_path) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("[template] Failed to read provider defaults {}: {}", config_path.display(), e);
            return None;
        }
    };

    #[derive(Deserialize)]
    struct DefaultConfig {
        id: String,
        #[allow(dead_code)]
        display_name: String,
        binary_name: String,
        description: String,
        #[allow(dead_code)]
        git_url: String,
        #[allow(dead_code)]
        branch: String,
        #[allow(dead_code)]
        template_type: String,
        #[serde(default)]
        spawn_profile: SpawnProfile,
        params: Vec<ProviderDefaultParam>,
    }

    let cfg = match serde_json::from_str::<DefaultConfig>(&content) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("[template] Invalid provider defaults {}: {}", config_path.display(), e);
            return None;
        }
    };

    if cfg.id != provider_id {
        log::warn!("[template] Provider ID mismatch: expected '{}', got '{}' in {}", provider_id, cfg.id, config_path.display());
    }

    Some(ProviderTemplate {
        binary_name: cfg.binary_name,
        description: cfg.description,
        spawn_profile: cfg.spawn_profile,
        params: cfg.params,
    })
}

fn factory_default_config_path(provider_id: &str) -> std::path::PathBuf {
    crate::config::app_root_dir()
        .join("runtime")
        .join(provider_id)
        .join("config")
        .join(format!("{provider_id}-default-config.json"))
}

/// Read factory `groupOrder` + `protectedGroups` from default config JSON.
pub fn load_factory_meta_supplement(
    provider_id: &str,
) -> (Vec<String>, Vec<String>) {
    let path = factory_default_config_path(provider_id);
    if !path.exists() {
        return (Vec::new(), Vec::new());
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return (Vec::new(), Vec::new()),
    };
    #[derive(Deserialize, Default)]
    struct Supplement {
        #[serde(default, rename = "groupOrder")]
        group_order: Vec<String>,
        #[serde(default, rename = "protectedGroups")]
        protected_groups: Vec<String>,
    }
    match serde_json::from_str::<Supplement>(&content) {
        Ok(s) => (s.group_order, s.protected_groups),
        Err(_) => (Vec::new(), Vec::new()),
    }
}

/// Resolve global engine stack capacity from provider factory `spawn_profile.max_engine_slots`.
/// Uses the maximum across all discovered runtime providers, clamped to [`crate::config::ABSOLUTE_MAX_ENGINE_SLOTS`].
pub fn resolve_engine_slot_count() -> usize {
    use crate::config::ABSOLUTE_MAX_ENGINE_SLOTS;

    let app_root = crate::config::app_root_dir();
    let binaries_dir = app_root.join("runtime");
    let mut max_slots = 0usize;

    if binaries_dir.exists() {
        for entry in std::fs::read_dir(&binaries_dir).into_iter().flatten().filter_map(|e| e.ok()) {
            if !entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                continue;
            }
            let pid = entry.file_name().to_string_lossy().to_string();
            if let Some(template) = load_provider_defaults(&pid) {
                let n = template.spawn_profile.max_engine_slots;
                if n > max_slots {
                    log::info!(
                        "[engine-slots] Provider '{}' spawn_profile.max_engine_slots={}",
                        pid,
                        n
                    );
                    max_slots = n;
                }
            }
        }
    }

    if max_slots == 0 {
        max_slots = default_max_engine_slots();
        log::warn!(
            "[engine-slots] No provider spawn_profile found — using default {}",
            max_slots
        );
    }

    let clamped = max_slots.clamp(1, ABSOLUTE_MAX_ENGINE_SLOTS);
    if clamped != max_slots {
        log::warn!(
            "[engine-slots] Requested {} slots — clamped to absolute ceiling {}",
            max_slots,
            ABSOLUTE_MAX_ENGINE_SLOTS
        );
    }
    log::info!("[engine-slots] Global engine stack capacity = {}", clamped);
    clamped
}

impl ProviderTemplate {
    pub fn template_type_for_id(id: &str) -> String {
        // Try to load from disk defaults first (has explicit template_type field)
        #[derive(Deserialize)]
        struct TypeOnly {
            template_type: String,
        }
        let app_root = crate::config::app_root_dir();
        let config_path = app_root.join("runtime").join(id).join("config")
            .join(format!("{}-default-config.json", id));
        if config_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&config_path) {
                if let Ok(cfg) = serde_json::from_str::<TypeOnly>(&content) {
                    if !cfg.template_type.is_empty() {
                        return cfg.template_type;
                    }
                }
            }
        }
        // Fallback: GGML family
        "ggml-llama".to_string()
    }

    /// Minimal spawn shell for custom providers (no factory JSON): model/port/alias only.
    /// No verbosity, metrics, FIT, or master param catalog — user owns the param set.
    pub fn bare_custom_shell() -> Self {
        Self {
            binary_name: "llama-server.exe".into(),
            description: "Custom provider (manual params)".into(),
            spawn_profile: SpawnProfile {
                model_flag: default_model_flag(),
                port_flag: default_port_flag(),
                alias_flag: default_alias_flag(),
                verbosity_args: Vec::new(),
                spawn_flags: Vec::new(),
                fit_binary_provider: String::new(),
                enable_metrics: false,
                supports_fusion: false,
                fusion_adapter: String::new(),
                fit_adapter: String::new(),
                gpu_env: default_gpu_env(),
                ngl_flag: default_ngl_flag(),
                mmproj_flag: default_mmproj_flag(),
                max_engine_slots: default_max_engine_slots(),
                help_flag_max_indent: default_help_flag_max_indent(),
                auto_vram: false,
                fit_style: String::new(),
                essential_param_keys: Vec::new(),
                tensor_split: true,
            },
            params: Vec::new(),
        }
    }

    /// Apply custom-provider capability toggles onto a bare spawn profile.
    pub fn apply_custom_capabilities(
        sp: &mut SpawnProfile,
        caps: &crate::types::CustomProviderCapabilities,
    ) {
        sp.supports_fusion = caps.fusion;
        // Respect an explicit adapter (e.g. `ggml_quiet` for silent server builds); otherwise
        // default custom providers to the full master log belt.
        if caps.fusion && !caps.fusion_adapter.trim().is_empty() {
            sp.fusion_adapter = caps.fusion_adapter.trim().to_string();
        } else if caps.fusion && sp.fusion_adapter.is_empty() {
            sp.fusion_adapter = "ggml_master".into();
        }
        sp.enable_metrics = caps.metrics;
        if caps.verbose {
            let raw = if caps.verbose_args.trim().is_empty() {
                "-lv 4"
            } else {
                caps.verbose_args.trim()
            };
            sp.verbosity_args = raw
                .split_whitespace()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .collect();
        } else {
            sp.verbosity_args.clear();
        }
    }

    /// Load template for CLI launch.
    /// Factory providers: their JSON. No silent fallback to master flags.
    /// Missing factory → bare custom shell + optional user capability toggles from meta.
    pub fn load_for_provider(provider_id: &str) -> Result<Self, String> {
        if let Some(tmpl) = load_provider_defaults(provider_id) {
            return Ok(tmpl);
        }
        // Custom / unknown id: do NOT inherit ggml-master -lv/--metrics/params.
        log::info!(
            "[template] No factory defaults for '{}' — using bare custom launch shell",
            provider_id
        );
        let mut shell = Self::bare_custom_shell();
        if let Some(meta) = crate::config::load_user_providers_meta()
            .into_iter()
            .find(|m| m.id == provider_id)
        {
            Self::apply_custom_capabilities(&mut shell.spawn_profile, &meta.custom_capabilities);
        }
        Ok(shell)
    }

    /// Resolve a param value from extra_params override, then user's saved default_value.
    pub fn resolve_param_value(
        config: &EngineConfig,
        param: &crate::types::UserEditedTemplateParam,
    ) -> serde_json::Value {
        let key_lower = param.key.to_lowercase();

        // Priority 1: extra_params (user-selected value at launch time)
        if !config.extra_params.is_empty() {
            if let Some(v) = config.extra_params.iter().find(|(k, _)| k.to_lowercase() == key_lower) {
                return v.1.clone();
            }
        }

        // Priority 2: user's saved default_value (THE value — no further fallback needed)
        if !param.default_value.is_null() {
            return param.default_value.clone();
        }

        serde_json::Value::String(String::new())
    }

    /// Build the full CLI command from user's merged provider config.
    /// Iterates UserEditedTemplateParams — single source of truth after startup merge.
    pub fn build_command(
        &self,
        config: &EngineConfig,
        _gpu_mask: &str,
        user_params: &[crate::types::UserEditedTemplateParam],
    ) -> Vec<String> {
        let mut args = Vec::new();
        let sp = &self.spawn_profile;

        // Model path — provider-owned flag pair from spawn_profile
        if let Some(flag) = sp.model_flag.first() {
            args.extend([flag.clone(), config.model_path.clone()]);
        }

        // External shard tail (PLE/Engram) that the catalog paired to this model: the
        // set on disk is deliberately short one `split.no`, and `--ple`/`--shard` is how
        // llama.cpp is told where that index lives. llama.cpp-style providers only —
        // the flag pair is `-m`, which the spawn profile already proved.
        if sp.model_flag.first().map(|f| f == "-m").unwrap_or(false)
            && !args.iter().any(|a| a == "--ple" || a == "--shard")
        {
            if let Some(engram) = crate::companions::launch_engram(&config.model_path) {
                args.extend(["--ple".to_string(), engram]);
            }
        }

        // Companion mmproj file — inject right after model for clean CMD readability
        let vision_param = user_params.iter().find(|p| p.key == "vision");
        if let Some(vp) = vision_param {
            let vval = Self::resolve_param_value(config, vp);
            let vstr = vval.as_str().unwrap_or("").to_lowercase();
            if matches!(vstr.as_str(), "auto" | "on") {
                if let Some(mmproj_flag) = sp.mmproj_flag.first() {
                    // Respects explicit detach, persisted override pin, or same-folder AUTO.
                    if let Some(mmproj) = crate::companions::launch_mmproj(&config.model_path) {
                        args.extend([mmproj_flag.clone(), mmproj]);
                    }
                }
            }
        }

        if let Some(flag) = sp.port_flag.first() {
            args.extend([flag.clone(), config.port.to_string()]);
        }

        // Alias for server API identification — sanitize spaces/commas
        let cli_alias = config.alias.replace([' ', ','], "-");
        if !cli_alias.is_empty() {
            if let Some(flag) = sp.alias_flag.first() {
                args.extend([flag.clone(), cli_alias]);
            }
        }

        // Provider verbosity is intentional: exact learned VRAM needs the loader's
        // buffer inventory lines. Do not add a runtime override here.
        args.extend(sp.verbosity_args.clone());

        let auto_vram_launch = config
            .extra_params
            .get("__auto_vram")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let external_draft_spec = external_draft_spec_needs_fit_off(config);
        // Operator override from the VRAM badge: hand placement back to the user's own
        // -ngl / -ts / -ot flags instead of letting --fit recompute the split.
        let fit_off_forced = config
            .extra_params
            .get("__fit_off")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if auto_vram_launch {
            if external_draft_spec || fit_off_forced {
                args.extend(["--fit".into(), "off".into()]);
            } else {
                args.extend(sp.spawn_flags.clone());
                if sp.fit_style.as_str() == "ggml_fit_params" {
                    let ctx = resolve_launch_ctx_tokens(config, user_params);
                    args.extend(["--fit".into(), "on".into()]);
                    args.extend(["--fit-ctx".into(), ctx.to_string()]);
                }
            }
        }

        if sp.enable_metrics {
            args.push("--metrics".into());
        }

        // ── TEST MODE (REPLACE): bypass all params, use only raw test flags ───────────
        if let Some(test_args) = config.extra_params.get("__test_args") {
            if let Some(args_arr) = test_args.as_array() {
                for arg in args_arr {
                    if let Some(s) = arg.as_str() {
                        args.push(s.to_string());
                    }
                }
                finalize_launch_cli_args(&mut args);
                #[cfg(debug_assertions)]
                {
                    let full_cmd = format!("{} {}", self.binary_name, args.join(" "));
                    let log_path = std::env::temp_dir().join("blackwell-launch.log");
                    let _ = std::fs::write(&log_path, &full_cmd);
                }
                return args;
            }
        }

        // ── Iterate user params (sorted by order) — single source of truth ────────────
        // Spec profile / CLI flags always emit last so they group together on the CLI.
        let mut sorted_params = user_params.to_vec();
        sorted_params.sort_by(|a, b| {
            let is_spec = |p: &crate::types::UserEditedTemplateParam| {
                let g = p.ui_group.as_str();
                g.eq_ignore_ascii_case("SPECULATIVE-NGRAM")
                    || g.eq_ignore_ascii_case("SPECULATIVE-MTP")
                    || g.eq_ignore_ascii_case("SPECULATIVE-DFLASH")
                    || g.eq_ignore_ascii_case("SPECULATIVE-DECODING")
                    || p.key.starts_with("ngram_")
                    || p.key.starts_with("mtp_")
                    || p.key.starts_with("dflash_")
                    || p.key.eq_ignore_ascii_case("spec_type")
                    || p.key.starts_with("spec_draft")
            };
            match (is_spec(a), is_spec(b)) {
                (false, true) => std::cmp::Ordering::Less,
                (true, false) => std::cmp::Ordering::Greater,
                _ => a.order.cmp(&b.order),
            }
        });

        for param in &sorted_params {
            let key_in_extra = config
                .extra_params
                .keys()
                .any(|k| k.eq_ignore_ascii_case(&param.key));

            // Hidden params are skipped unless launch explicitly overrides via extra_params
            // (e.g. cockpit parallel). Profile knobs (mtp_*/dflash_*) that the user hid must
            // never re-enter CLI just because Boost put a stale value in extra_params.
            let is_draft_key = param.key.eq_ignore_ascii_case("spec_draft_model")
                || param.key.eq_ignore_ascii_case("dflash_draft_model")
                || param.key.eq_ignore_ascii_case("mtp_draft_model");
            let is_spec_profile_knob = param.key.starts_with("mtp_")
                || param.key.starts_with("dflash_");
            if param.hidden {
                if is_spec_profile_knob && !is_draft_key {
                    continue;
                }
                if !is_draft_key && !key_in_extra {
                    continue;
                }
            }

            // Whitelist launch — AUTO_FIT always; MANUAL when frontend sent a filtered extra_params
            // set (Essentials vs Full). Without user keys in extra_params, emit all visible params.
            // A `text` row with a value is exempt: it has no choice list to filter, the launcher is
            // its only consumer (the panel cannot hold it — useConfigResolver skips params without
            // `values`), and dropping it is what left `-ts` out of the CLI: TAKEOVER wrote the
            // provider row, the launch still used the engine's own split (measured 2026-11-05 20:17,
            // 73,127.6 / 83,841.81 MiB with GPU1 at 0 MiB free).
            let text_row_has_value = param.ptype == "text"
                && !param.default_value.is_null()
                && param
                    .default_value
                    .as_str()
                    .map(|value| !value.trim().is_empty())
                    .unwrap_or(true);
            if launch_uses_extra_params_whitelist(config)
                && !key_in_extra
                && !text_row_has_value
            {
                continue;
            }

            // Resolve value: extra_params override > saved default_value
            let mut value = Self::resolve_param_value(config, param);

            // Auto-repair: if selected value is hidden, use first visible fallback
            let current_str = value.as_str().unwrap_or("");
            if param.is_value_hidden(current_str) {
                if let Some(fallback) = param.effective_default() {
                    log::debug!("[build_cmd] param '{}': value '{}' is hidden — using visible fallback '{}'", param.key, current_str, fallback);
                    value = fallback.clone();
                } else {
                    continue;
                }
            }

            let value_str = value.as_str().map(String::from).unwrap_or(value.to_string());

            // Resolve "auto" from GGUF metadata cache — llama.cpp needs numbers, not "auto".
            // Draft-path rows resolve "auto" via the sibling-draft scan below, NOT the
            // numeric resolver — same exclusion as path_scanner.
            let is_draft_path_key = matches!(
                param.key.as_str(),
                "spec_draft_model" | "dflash_draft_model" | "mtp_draft_model"
            );
            // `--load-mode auto` is a literal upstream enum value (not a GGUF-derived number).
            let is_literal_auto_key = param.key == "load_mode";
            let final_value_str = if value_str == "auto"
                && param.ptype != "path_scanner"
                && !is_draft_path_key
                && !is_literal_auto_key
            {
                match resolve_auto_value(&param.key, &config.model_path) {
                    Some(resolved) => {
                        log::debug!("[build_cmd] resolved auto for '{}': '{}' -> '{}'", param.key, value_str, resolved);
                        resolved
                    }
                    None => {
                        log::debug!("[build_cmd] cannot resolve auto for '{}', skipping flag", param.key);
                        Self::inject_sub_params_user(&mut args, param, &value_str);
                        continue;
                    }
                }
            } else {
                value_str
            };

            // Dispatch by ptype — inject CLI flags
            match param.ptype.as_str() {
                "arg_select" => Self::inject_arg_select_user(&mut args, param, &final_value_str),
                "arg_select_double" => Self::inject_arg_select_double_user(&mut args, param, &final_value_str),
                "slider" => Self::inject_slider_user(&mut args, param, &final_value_str),
                "switch_onoff" => Self::inject_switch_onoff_user(&mut args, param, &final_value_str),
                "switch_inverted" => Self::inject_switch_inverted_user(&mut args, param, &final_value_str),
                "path_scanner" => {
                    if param.key != "vision" {
                        if let Some(path) = Self::scan_path_user(config, param, &final_value_str) {
                            args.extend([param.flag.clone().unwrap_or_default(), path]);
                        }
                    }
                },
                // Free text: emitted as `flag value` when non-empty. Needed for flags the
                // launcher must own rather than a fixed choice list (e.g. `-ts 0.55,0.45`).
                "text" => {
                    let value = final_value_str.trim();
                    if !value.is_empty() {
                        if let Some(flag) = param.flag.clone() {
                            args.extend([flag, value.to_string()]);
                        }
                    }
                },
                "logic_only" => {
                    // Draft path: legacy key or profile key `dflash_draft_model` / `mtp_draft_model`
                    let is_draft_key = param.key.eq_ignore_ascii_case("spec_draft_model")
                        || param.key.eq_ignore_ascii_case("dflash_draft_model")
                        || param.key.eq_ignore_ascii_case("mtp_draft_model");
                    if is_draft_key {
                        let st = config.get_param_str("spec_type").unwrap_or_default();
                        if crate::spec_draft::spec_type_needs_external_draft(&st, &final_value_str) {
                            Self::inject_spec_draft_model_user(
                                &mut args,
                                param,
                                &config.model_path,
                                &final_value_str,
                            );
                        }
                    } else if param.key.eq_ignore_ascii_case("cache_disk") {
                        Self::inject_cache_disk_user(&mut args, config, &final_value_str);
                    }
                },
                _ => { log::debug!("[build_cmd] unknown ptype '{}' for '{}', skipping", param.ptype, param.key); }
            }

            // Inject sub_params — user's saved state is authoritative
            Self::inject_sub_params_user(&mut args, param, &final_value_str);
        }

        // --spec-type from launch payload (no template row after profile rewrite)
        if !args.iter().any(|a| a == "--spec-type") {
            if let Some(st) = config.get_param_str("spec_type") {
                let t = st.trim();
                if !t.is_empty() && !t.eq_ignore_ascii_case("none") {
                    args.extend(["--spec-type".into(), t.to_string()]);
                }
            }
        }

        // Picker-driven draft path — profile or legacy key in extra_params
        if external_draft_spec
            && !args.iter().any(|a| a == "--spec-draft-model")
        {
            let draft_val = config
                .get_param_str("dflash_draft_model")
                .or_else(|| config.get_param_str("mtp_draft_model"))
                .or_else(|| config.get_param_str("spec_draft_model"));
            if let Some(draft_val) = draft_val {
                let spec_lower = config
                    .get_param_str("spec_type")
                    .unwrap_or_default()
                    .to_lowercase();
                let pattern = if spec_lower.contains("eagle3") {
                    "*eagle3*"
                } else if spec_lower.contains("dspark") {
                    "*dspark*"
                } else if spec_lower.contains("lilicorr") {
                    "*lilicorr*"
                } else if spec_lower == "draft-mtp" {
                    // The MTP lane: unsloth heads are `mtp-<target>.gguf` — a *dflash*
                    // pattern matches none of them, so an auto value resolved to nothing.
                    "*mtp*"
                } else {
                    "*dflash*"
                };
                if let Some(path) = crate::spec_draft::resolve_spec_draft_model_path(
                    &config.model_path,
                    &draft_val,
                    pattern,
                ) {
                    args.extend(["--spec-draft-model".into(), path]);
                } else if draft_val.to_lowercase().ends_with(".gguf")
                    && std::path::Path::new(&draft_val).is_file()
                {
                    args.extend(["--spec-draft-model".into(), draft_val.clone()]);
                } else if matches!(draft_val.trim().to_lowercase().as_str(), "auto" | "on") {
                    // Same catalog fallback the launch validation uses — without it,
                    // `auto` passes validation and then silently drops -md.
                    let paths = crate::config::model_paths_from_saved_config();
                    if let Ok((entries, _)) = crate::model_catalog::merge_catalogs(&paths, None, None) {
                        if let Some(path) = crate::spec_draft::resolve_auto_draft_from_catalog(
                            &config.model_path,
                            pattern,
                            &entries,
                        ) {
                            args.extend(["--spec-draft-model".into(), path]);
                        }
                    }
                }
            }
        }

        // Belt-and-suspenders: emit n-max/n-min/p-min from extra if template rows were skipped.
        // Never resurrect a row the user hid in Config (hidden / user_hidden).
        for (key, flag) in [
            ("spec_draft_n_max", "--spec-draft-n-max"),
            ("spec_draft_n_min", "--spec-draft-n-min"),
            ("spec_draft_p_min", "--spec-draft-p-min"),
            ("mtp_n_max", "--spec-draft-n-max"),
            ("mtp_n_min", "--spec-draft-n-min"),
            ("mtp_p_min", "--spec-draft-p-min"),
            ("dflash_n_max", "--spec-draft-n-max"),
            ("dflash_n_min", "--spec-draft-n-min"),
            ("dflash_p_min", "--spec-draft-p-min"),
            ("ngram_n_match", "--spec-ngram-mod-n-match"),
            ("ngram_n_min", "--spec-ngram-mod-n-min"),
            ("ngram_n_max", "--spec-ngram-mod-n-max"),
        ] {
            if args.iter().any(|a| a == flag) {
                continue;
            }
            if let Some(param) = user_params
                .iter()
                .find(|p| p.key.eq_ignore_ascii_case(key))
            {
                if param.hidden || param.user_hidden {
                    continue;
                }
            }
            if let Some(v) = config
                .extra_params
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
            {
                let s = v.as_str().map(String::from).unwrap_or_else(|| {
                    if let Some(n) = v.as_f64() {
                        // Keep integers clean (3 not 3.0)
                        if (n - n.trunc()).abs() < f64::EPSILON {
                            format!("{}", n as i64)
                        } else {
                            format!("{}", n)
                        }
                    } else {
                        v.to_string()
                    }
                });
                if !s.is_empty() && s != "null" {
                    args.extend([flag.to_string(), s]);
                }
            }
        }

        // Resolve exact DFlash variant (`draft-dflash` / `draft-dflash2` / `draft-dspark` /
        // `draft-lilicorr`) from the draft GGUF header when the caller passed generic `draft-dflash`.
        if let (Some(st_pos), Some(md_pos)) = (
            args.iter().position(|a| a == "--spec-type"),
            args.iter().position(|a| a == "--spec-draft-model"),
        ) {
            if let (Some(st_val), Some(md_val)) = (args.get(st_pos + 1), args.get(md_pos + 1)) {
                if st_val.eq_ignore_ascii_case("draft-dflash") {
                    let shape = crate::gguf_shape::read_shape_for_path(md_val).ok();
                    let resolved = crate::spec_draft::dflash_cli_type_for_draft(shape.as_ref(), md_val);
                    args[st_pos + 1] = resolved.to_string();
                }
            }
        }

        // DFlash / DSpark draft heads extract features from the target's final layers and run
        // SWA-windowed (<=128 tok) draft blocks:
        //  1. Cap `--spec-draft-n-ubatch 128` when the target ubatch is larger — saves 1.2–5.4 GiB
        //     of wasted draft compute VRAM at zero speed cost.
        //  2. On multi-GPU layer split, pin `--spec-draft-device CUDA<last>` so the draft sits
        //     co-located with the target's final layers (eliminating cross-GPU feature copies and
        //     freeing CUDA0 for MoE cache / trimmed layers).
        if sp.fit_style.as_str() == "ggml_fit_params" {
            let is_dflash_family = args.windows(2).any(|w| {
                w[0] == "--spec-type"
                    && matches!(
                        w[1].to_ascii_lowercase().as_str(),
                        "draft-dflash" | "draft-dflash2" | "draft-dspark" | "draft-lilicorr"
                    )
            });
            let has_draft_model = args.iter().any(|a| a == "--spec-draft-model" || a == "-md");
            if is_dflash_family && has_draft_model {
                let target_ubatch = args
                    .windows(2)
                    .find_map(|w| {
                        (w[0] == "--ubatch-size" || w[0] == "-ub")
                            .then(|| w[1].trim().parse::<u32>().ok())
                            .flatten()
                    })
                    .unwrap_or(512);
                let has_draft_ubatch = args
                    .iter()
                    .any(|a| a == "--spec-draft-n-ubatch" || a.starts_with("--spec-draft-n-ubatch="));
                if !has_draft_ubatch && target_ubatch > 128 {
                    args.extend(["--spec-draft-n-ubatch".into(), "128".into()]);
                }

                let is_layer_split = args.windows(2).any(|w| {
                    (w[0] == "--split-mode" || w[0] == "-sm")
                        && w[1].eq_ignore_ascii_case("layer")
                });
                let has_draft_device = args.iter().any(|a| {
                    a == "--spec-draft-device"
                        || a == "--device-draft"
                        || a == "-devd"
                        || a.starts_with("--spec-draft-device=")
                });
                if is_layer_split && !has_draft_device {
                    let ts_count = args
                        .windows(2)
                        .find_map(|w| {
                            (w[0] == "-ts" || w[0] == "--tensor-split").then(|| {
                                w[1].split(',')
                                    .filter(|s| !s.trim().is_empty())
                                    .count()
                            })
                        })
                        .unwrap_or(0);
                    let dev_count = config
                        .get_param_str("device")
                        .map(|d| {
                            d.split(',')
                                .filter(|s| {
                                    let t = s.trim();
                                    !t.is_empty() && !t.eq_ignore_ascii_case("auto")
                                })
                                .count()
                        })
                        .unwrap_or(0);
                    let active_gpus = ts_count.max(dev_count);
                    if active_gpus >= 2 {
                        args.extend([
                            "--spec-draft-device".into(),
                            format!("CUDA{}", active_gpus - 1),
                        ]);
                    }
                }
            }
        }

        // Light-layer DIRECT trim: when the planner selected specific smallest-expert layers
        // on GPU-0 (`__ncmoe_ot`), emit `-ot <pattern>=CPU` instead of `-ncmoe N`.
        if let Some(ot_pattern) = config
            .extra_params
            .get("__ncmoe_ot")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut idx = 0;
            while idx < args.len() {
                if args[idx] == "-ncmoe" || args[idx] == "--n-cpu-moe" {
                    args.remove(idx);
                    if idx < args.len() {
                        args.remove(idx);
                    }
                } else {
                    idx += 1;
                }
            }
            if !args.windows(2).any(|w| (w[0] == "-ot" || w[0] == "--override-tensor") && w[1] == ot_pattern) {
                args.extend(["-ot".into(), ot_pattern.to_string()]);
            }
        }

        // Reduce-only MoE active experts override (`--override-kv <arch>.expert_used_count=int:<N>`).
        if let Some(kv) = config
            .extra_params
            .get("__override_kv_expert_used")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !args.windows(2).any(|w| (w[0] == "--override-kv" || w[0] == "-okv") && w[1] == kv) {
                args.extend(["--override-kv".into(), kv.to_string()]);
            }
        }

        // Upstream llama.cpp #31294 warns when `--spec-draft-p-min` is paired with
        // `--spec-draft-sampling probabilistic`. Strip p-min when probabilistic is active.
        let probabilistic_draft = args
            .windows(2)
            .any(|w| w[0] == "--spec-draft-sampling" && w[1].eq_ignore_ascii_case("probabilistic"));
        if probabilistic_draft {
            let mut idx = 0;
            while idx < args.len() {
                if args[idx] == "--spec-draft-p-min" {
                    args.remove(idx);
                    if idx < args.len() {
                        args.remove(idx);
                    }
                } else {
                    idx += 1;
                }
            }
        }

        // n_gpu_layers injection — computed by VRAM scenario factory at runtime.
        // Skip when Auto VRAM launch handles offload (--fit / --fit on).
        let fit_handles_offload = auto_vram_launch
            && !fit_off_forced
            && sp.fit_style.as_str() == "ggml_fit_params";
        if !fit_handles_offload {
            if let Some(ngl) = config.extra_params.get("__ngl") {
                if let Some(flag) = sp.ngl_flag.first() {
                    let ngl_str = ngl.as_str().map(String::from).unwrap_or(ngl.to_string());
                    args.extend([flag.clone(), ngl_str]);
                }
            }
        }

        // ── TEST MODE (ADD): append raw test flags after all params ────────────────────
        if let Some(test_args_add) = config.extra_params.get("__test_args_add") {
            if let Some(args_arr) = test_args_add.as_array() {
                for arg in args_arr {
                    if let Some(s) = arg.as_str() {
                        args.push(s.to_string());
                    }
                }
            }
        }
        // X3D / CCD pin: compute CCD, physical cores, modest -t (ggml/llama only).
        // Skip when user already set cpu-mask/range or __cpu_affinity=off.
        if provider_supports_cpu_mask(self) {
            crate::cpu_topology::apply_to_launch_args(&mut args, config);
        }

        // Desktop default: llama-server warns when CORS is * (default) with no API key.
        // Localhost reflection is enough for the app / local agents.
        if !args.iter().any(|a| a == "--cors-origins") {
            args.extend([
                "--cors-origins".into(),
                "localhost".into(),
            ]);
        }

        // Desktop default: llama-server performs an empty warmup pass on load unless
        // told otherwise (`--warmup, --no-warmup`, default enabled). We skip it — the
        // first real request pays the same cost, and boot stays predictable. An
        // explicit user/custom flag wins over this default.
        if !args.iter().any(|a| a == "--warmup" || a == "--no-warmup") {
            args.push("--no-warmup".into());
        }

        // In unified KV mode with parallel >= 2, llama-server eagerly clears every idle
        // slot on each new request unless `--no-cache-idle-slots` is passed. Keep idle
        // slots warm in VRAM only when unified KV is actually active (`--kv-unified` /
        // `-kvu` passed, since llama-server defaults `kv_unified` to false whenever
        // `--parallel` is explicit) and no explicit idle-slot flag is set.
        let mut effective_parallel = config.get_parallel();
        let mut kv_unified_active = false;
        let mut idx = 0;
        while idx < args.len() {
            let a = args[idx].as_str();
            if a == "--parallel" || a == "-np" {
                if let Some(val) = args.get(idx + 1).and_then(|s| s.parse::<i64>().ok()) {
                    effective_parallel = val;
                    idx += 1;
                }
            } else if let Some(val) = a
                .strip_prefix("--parallel=")
                .or_else(|| a.strip_prefix("-np="))
                .and_then(|s| s.parse::<i64>().ok())
            {
                effective_parallel = val;
            } else if a == "--no-kv-unified" || a == "-no-kvu" {
                kv_unified_active = false;
            } else if a == "--kv-unified" || a == "-kvu" {
                kv_unified_active = true;
            }
            idx += 1;
        }
        if effective_parallel >= 2
            && kv_unified_active
            && !args
                .iter()
                .any(|a| a == "--cache-idle-slots" || a == "--no-cache-idle-slots")
        {
            args.push("--no-cache-idle-slots".into());
        }

        let no_host_requested = sp.fit_style.as_str() == "ggml_fit_params"
            && config
                .extra_params
                .get("__no_host")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        if no_host_requested && !args.iter().any(|a| a == "--no-host") {
            args.push("--no-host".into());
        }

        // CPU extra/repacked buffers cannot be read back by llama.cpp's MoE cache
        // (`llama_moe_cache_is_cpu_extra_buft`), so any layer repacked into CPU_REPACK
        // silently bypasses VRAM caching AND allocates a duplicate copy during load.
        // Always emit `--no-repack` when `--no-host` or an active `--moe-cache-mib` is
        // present, unless the user explicitly passed `--repack` / `--no-repack` / `-nr`.
        let has_active_moe_cache = args.windows(2).any(|w| {
            w[0] == "--moe-cache-mib" && w[1].trim().parse::<u64>().unwrap_or(0) > 0
        });
        if sp.fit_style.as_str() == "ggml_fit_params"
            && (no_host_requested || has_active_moe_cache)
            && !args
                .iter()
                .any(|a| a == "--no-repack" || a == "-nr" || a == "--repack")
        {
            args.push("--no-repack".into());
        }

        finalize_launch_cli_args(&mut args);

        #[cfg(debug_assertions)]
        if !config.model_path.is_empty() {
            let full_cmd = format!("{} {}", self.binary_name, args.join(" "));
            let log_path = std::env::temp_dir().join("blackwell-launch.log");
            if let Err(e) = std::fs::write(&log_path, &full_cmd) {
                log::warn!("[LAUNCH_CMD] Failed to write log: {}", e);
            }
        }

        args
    }

    // ── Inject functions for UserEditedTemplateParam (user params are source of truth) ─

    fn inject_arg_select_user(args: &mut Vec<String>, param: &crate::types::UserEditedTemplateParam, value: &str) {
        let val_lower = value.to_lowercase();
        // Omit --split-mode when split is inactive (matches fit scanner / manual solo-GPU path).
        if param.key.eq_ignore_ascii_case("split")
            && (val_lower.is_empty() || val_lower == "none")
        {
            return;
        }
        // Omit -ncmoe when 0 / empty so plain DIRECT launches stay clean.
        if param.key.eq_ignore_ascii_case("n_cpu_moe")
            && (val_lower.is_empty() || val_lower == "0")
        {
            return;
        }
        // When this value carries sub_params, only those args go to CLI — omit parent flag+value.
        if Self::value_has_nonempty_sub_params(param, value) {
            return;
        }
        if let Some(flag) = &param.flag {
            args.extend([flag.clone(), value.to_string()]);
        }
    }

    fn inject_arg_select_double_user(args: &mut Vec<String>, param: &crate::types::UserEditedTemplateParam, value: &str) {
        for flag in &param.flag_pair {
            args.extend([flag.clone(), value.to_string()]);
        }
    }

    /// Slider values are already numeric — pass directly to CLI (same as arg_select).
    fn inject_slider_user(args: &mut Vec<String>, param: &crate::types::UserEditedTemplateParam, value: &str) {
        if let Some(flag) = &param.flag {
            args.extend([flag.clone(), value.to_string()]);
        }
    }

    fn inject_switch_onoff_user(args: &mut Vec<String>, param: &crate::types::UserEditedTemplateParam, value: &str) {
        let low = value.trim().to_ascii_lowercase();
        if low == "on" || low == "true" || low == "1" {
            if let Some(flag) = &param.flag {
                args.push(flag.clone());
            } else if let Some(flag) = param.flag_pair.first() {
                args.push(flag.clone());
            }
        } else if (low == "off" || low == "false" || low == "0") && param.flag_pair.len() == 2 {
            args.push(param.flag_pair[1].clone());
        }
    }

    fn inject_switch_inverted_user(args: &mut Vec<String>, param: &crate::types::UserEditedTemplateParam, value: &str) {
        if value.to_lowercase() == "off" {
            if let Some(flag) = &param.flag { args.push(flag.clone()); }
        }
    }

    /// Managed disk prompt cache directory (`{app_root}/config/cache/prompt-disk`).
    /// Requires `--cache-ram` != 0 (upstream ignores `--cache-disk` when RAM cache is disabled).
    fn inject_cache_disk_user(args: &mut Vec<String>, config: &EngineConfig, value: &str) {
        let Some(max_mib) = parse_cache_disk_max_mib(value) else {
            return;
        };
        if cache_ram_is_disabled(config) {
            log::debug!("[build_cmd] cache_disk skipped because cache_ram=0");
            return;
        }
        let dir = crate::config::cache_dir().join("prompt-disk");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log::warn!(
                "[build_cmd] could not create prompt disk cache dir {}: {e}",
                dir.display()
            );
            return;
        }
        args.extend([
            "--cache-disk".to_string(),
            dir.to_string_lossy().to_string(),
            "--cache-disk-max-size".to_string(),
            max_mib.to_string(),
        ]);
    }

    fn inject_spec_draft_model_user(
        args: &mut Vec<String>,
        param: &crate::types::UserEditedTemplateParam,
        model_path: &str,
        value: &str,
    ) {
        if let Some(path) = crate::spec_draft::resolve_spec_draft_model_path(model_path, value, &param.pattern) {
            let flag = param.flag.clone().unwrap_or_else(|| "--spec-draft-model".into());
            args.extend([flag, path]);
        }
    }

    fn scan_path_user(config: &EngineConfig, param: &crate::types::UserEditedTemplateParam, value: &str) -> Option<String> {
        let val_lower = value.to_lowercase();
        if !matches!(val_lower.as_str(), "auto" | "on") { return None; }

        let model_dir = PathBuf::from(&config.model_path);
        let parent = model_dir.parent()?;
        let entries = std::fs::read_dir(parent).ok()?;

        for entry in entries.flatten() {
            let fname = entry.file_name();
            let fname_lower = fname.to_string_lossy().to_lowercase();
            if Self::matches_pattern(&fname_lower, &param.pattern) {
                return Some(fname.to_string_lossy().to_string());
            }
        }
        None
    }

    fn sub_params_entry<'a>(
        sp: &'a HashMap<String, Vec<String>>,
        value: &str,
    ) -> Option<&'a Vec<String>> {
        if let Some(entry) = sp.get(value) {
            return Some(entry);
        }
        sp.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(value))
            .map(|(_, v)| v)
    }

    fn value_has_nonempty_sub_params(
        param: &crate::types::UserEditedTemplateParam,
        value: &str,
    ) -> bool {
        param
            .sub_params
            .as_ref()
            .and_then(|sp| Self::sub_params_entry(sp, value))
            .is_some_and(|args| !args.is_empty())
    }

    /// Inject sub_params from user's saved state (authoritative — no defaults fallback).
    fn inject_sub_params_user(
        args: &mut Vec<String>,
        param: &crate::types::UserEditedTemplateParam,
        value: &str,
    ) {
        if let Some(ref sp) = param.sub_params {
            if let Some(entry_args) = Self::sub_params_entry(sp, value) {
                for arg in entry_args {
                    args.push(arg.clone());
                }
            }
        }
    }

    fn matches_pattern(filename: &str, pattern: &str) -> bool {
        let pat_lower = pattern.to_lowercase();

        // Handle glob-style wildcard patterns (e.g., "*.gguf", "*mmproj*")
        if pat_lower.contains('*') {
            let parts: Vec<&str> = pat_lower.split('*').collect();
            if parts.len() == 2 && parts[0].is_empty() && parts[1].is_empty() {
                return true; // Just "*" matches everything
            }
            for part in &parts {
                if !part.is_empty() && !filename.contains(part) {
                    return false;
                }
            }
            return true;
        }

        filename.contains(&pat_lower)
    }

}

fn flag_pair_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut last = None;
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == flag {
            last = Some(args[i + 1].as_str());
            i += 2;
        } else {
            i += 1;
        }
    }
    last
}

fn remove_all_flag_pairs(args: &mut Vec<String>, flag: &str) {
    let mut i = 0;
    while i < args.len() {
        if args.get(i).map(|s| s.as_str()) == Some(flag) && i + 1 < args.len() {
            args.remove(i + 1);
            args.remove(i);
        } else {
            i += 1;
        }
    }
}

/// Keep only the last `--flag value` occurrence — later custom flags win over auto-VRAM defaults.
fn dedupe_flag_pair_last_wins(args: &mut Vec<String>, flag: &str) {
    let Some(value) = flag_pair_value(args, flag).map(|s| s.to_string()) else {
        return;
    };
    remove_all_flag_pairs(args, flag);
    args.push(flag.to_string());
    args.push(value);
}

fn provider_supports_cpu_mask(template: &ProviderTemplate) -> bool {
    let fa = template.spawn_profile.fusion_adapter.to_ascii_lowercase();
    let fit = template.spawn_profile.fit_adapter.to_ascii_lowercase();
    // Factory ggml providers set these. Bare test templates / non-ggml custom stay unpinned.
    fa.contains("ggml") || fit.contains("ggml")
}

/// Collapse duplicate paired flags; drop `--fit-ctx` when final `--fit` is `off`.
fn finalize_launch_cli_args(args: &mut Vec<String>) {
    dedupe_flag_pair_last_wins(args, "--fit");
    if flag_pair_value(args, "--fit")
        .map(|v| v.eq_ignore_ascii_case("off"))
        .unwrap_or(false)
    {
        remove_all_flag_pairs(args, "--fit-ctx");
    }
}

/// Resolve user ctx for `--fit-ctx` from extra_params or saved user params.
fn resolve_launch_ctx_tokens(
    config: &EngineConfig,
    user_params: &[crate::types::UserEditedTemplateParam],
) -> usize {
    if let Some(v) = config.extra_params.get("ctx") {
        if let Some(n) = v.as_u64() {
            return n as usize;
        }
        if let Some(s) = v.as_str() {
            return parse_ctx_token_str(s);
        }
    }
    for p in user_params {
        if p.key == "ctx" && !p.default_value.is_null() {
            if let Some(n) = p.default_value.as_u64() {
                return n as usize;
            }
            if let Some(s) = p.default_value.as_str() {
                return parse_ctx_token_str(s);
            }
        }
    }
    32768
}

fn parse_ctx_token_str(raw: &str) -> usize {
    let s = raw.trim().to_lowercase();
    if let Some(num) = s.strip_suffix('k') {
        return num.parse::<usize>().unwrap_or(32) * 1024;
    }
    if let Some(num) = s.strip_suffix('m') {
        return num.parse::<usize>().unwrap_or(1) * 1024 * 1024;
    }
    s.parse::<usize>().unwrap_or(32768)
}

fn spec_types_in_launch(config: &EngineConfig) -> Vec<String> {
    let mut types = Vec::new();
    if let Some(t) = config.get_param_str("spec_type") {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("none") {
            types.push(trimmed.to_string());
        }
    }
    for key in ["__test_args", "__test_args_add"] {
        let Some(arr) = config.extra_params.get(key).and_then(|v| v.as_array()) else {
            continue;
        };
        let items: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
        for w in items.windows(2) {
            if matches!(w[0], "--spec-type" | "-spec-type") {
                types.push(w[1].to_string());
            }
        }
    }
    types
}

/// Draft models loaded from `--spec-draft-model` (dflash, eagle3, …) need the target ctx first.
/// llama-server's `--fit on` path probes draft memory without `ctx_other` and aborts load.
fn external_draft_spec_needs_fit_off(config: &EngineConfig) -> bool {
    // A key being present is not enough: baked-in MTP leaves `mtp_draft_model`
    // in extra_params with an empty/off value. Only a real draft path counts.
    let has_path = |value: Option<String>| {
        value.is_some_and(|v| {
            let normalized = v.trim().to_ascii_lowercase();
            !normalized.is_empty() && normalized != "off" && normalized != "none"
        })
    };
    let has_draft_model_flag = has_path(config.get_param_str("spec_draft_model"))
        || has_path(config.get_param_str("mtp_draft_model"))
        || launch_args_contain_flag(config, "--spec-draft-model")
        || launch_args_contain_flag(config, "--model-draft");

    for spec in spec_types_in_launch(config) {
        let lower = spec.to_lowercase();
        if lower.contains("dflash") || lower.contains("eagle3") || lower.contains("dspark") {
            return true;
        }
        // Baked-in MTP reuses the target weights — fit probe skips full draft-model load.
        // draft-mtp with a configured draft model is an external MTP head: it really is
        // loaded, so the probe must account for it.
        if lower == "draft-mtp" && !has_draft_model_flag {
            continue;
        }
        if lower.starts_with("draft-") && has_draft_model_flag {
            return true;
        }
    }
    false
}

fn launch_args_contain_flag(config: &EngineConfig, flag: &str) -> bool {
    for key in ["__test_args", "__test_args_add"] {
        let Some(arr) = config.extra_params.get(key).and_then(|v| v.as_array()) else {
            continue;
        };
        if arr.iter().any(|v| v.as_str() == Some(flag)) {
            return true;
        }
    }
    false
}

/// AUTO_FIT always whitelists; MANUAL whitelists when extra_params carries user param keys.
fn launch_uses_extra_params_whitelist(config: &EngineConfig) -> bool {
    if config
        .extra_params
        .get("__auto_vram")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }
    config
        .extra_params
        .keys()
        .any(|k| !k.starts_with("__"))
}

#[cfg(test)]
mod build_cmd_tests {
    use super::*;
    use std::collections::HashMap;

    fn sample_template() -> ProviderTemplate {
        ProviderTemplate {
            binary_name: "llama-server.exe".to_string(),
            description: "test".to_string(),
            spawn_profile: SpawnProfile {
                fit_style: "none".to_string(),
                enable_metrics: false,
                ..Default::default()
            },
            params: Vec::new(),
        }
    }

    #[test]
    fn default_spawn_verbosity_keeps_loader_inventory() {
        // `-lv 3` hides load_tensors/sched_reserve buffer lines on current ggml
        // builds, which is exactly what the exact learned-VRAM parser needs.
        let sp = SpawnProfile::default();
        assert_eq!(sp.verbosity_args, vec!["-lv".to_string(), "4".to_string()]);
    }

    fn arg_param(key: &str, flag: &str, default: &str) -> crate::types::UserEditedTemplateParam {
        crate::types::UserEditedTemplateParam {
            key: key.to_string(),
            label: key.to_string(),
            values: vec![serde_json::json!(default)],
            order: 0,
            hidden: false,
            user_hidden: false,
            hidden_values: Vec::new(),
            essentials_hidden_values: Vec::new(),
            flag: Some(flag.to_string()),
            flag_pair: Vec::new(),
            ptype: "arg_select".to_string(),
            step: None,
            ui_group: "CORE".to_string(),
            note: String::new(),
            pattern: String::new(),
            default_value: serde_json::json!(default),
            user_added_values: Vec::new(),
            factory_default: serde_json::json!(default),
            sub_params: None,
            dock: String::new(),
            essential: None,
        }
    }

    #[test]
    fn manual_whitelist_skips_params_missing_from_extra_params() {
        let mut ctx = arg_param("ctx", "--ctx-size", "32768");
        ctx.order = 0;
        let mut batch = arg_param("batch", "--batch-size", "2048");
        batch.order = 1;

        let mut extra = HashMap::new();
        extra.insert("ctx".to_string(), serde_json::json!("32768"));

        let config = EngineConfig {
            alias: "test".to_string(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };

        let args = sample_template().build_command(&config, "", &[ctx, batch]);
        let joined = args.join(" ");
        assert!(joined.contains("--ctx-size"));
        assert!(!joined.contains("--batch-size"));
    }

    /// llama-server warms up on load unless told not to. Every launch gets
    /// `--no-warmup` by default; an explicit warmup flag from the user wins.
    #[test]
    fn warmup_is_disabled_by_default_without_duplicating_flags() {
        let mut ctx = arg_param("ctx", "--ctx-size", "32768");
        ctx.order = 0;

        let config = EngineConfig {
            alias: "test".to_string(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: HashMap::new(),
        };
        let joined = sample_template().build_command(&config, "", &[ctx.clone()]).join(" ");
        assert!(joined.contains("--no-warmup"), "{joined}");
        assert_eq!(
            joined.matches("--no-warmup").count(),
            1,
            "warmup flag must appear exactly once: {joined}"
        );

        // Explicit user flags are authoritative — no second, conflicting flag.
        let mut extra = HashMap::new();
        extra.insert("ctx".to_string(), serde_json::json!("32768"));
        extra.insert("__test_args_add".to_string(), serde_json::json!(["--warmup"]));
        let config = EngineConfig {
            alias: "test".to_string(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };
        let joined = sample_template().build_command(&config, "", &[ctx]).join(" ");
        assert!(joined.contains("--warmup"), "{joined}");
        assert!(!joined.contains("--no-warmup"), "{joined}");
    }

    #[test]
    fn unified_multi_slot_keeps_idle_slots_in_vram_unless_split_or_overridden() {
        let mut parallel = arg_param("parallel", "--parallel", "3");
        parallel.order = 0;
        let mut unified = arg_param("unified_kv", "--kv-unified", "on");
        unified.ptype = "switch_onoff".to_string();
        unified.flag_pair = vec!["--kv-unified".to_string(), "--no-kv-unified".to_string()];
        unified.values = vec![serde_json::json!("on"), serde_json::json!("off")];
        unified.order = 1;
        let params = vec![parallel, unified];

        // parallel >= 2 with unified KV ON -> emits --kv-unified and injects --no-cache-idle-slots once.
        let mut extra = HashMap::new();
        extra.insert("parallel".to_string(), serde_json::json!("3"));
        extra.insert("unified_kv".to_string(), serde_json::json!("on"));
        let config = EngineConfig {
            alias: "BRAIN".to_string(),
            model_path: "model.gguf".to_string(),
            port: 8888,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };
        let args = sample_template().build_command(&config, "", &params);
        assert!(args.iter().any(|a| a == "--kv-unified"), "{args:?}");
        assert!(!args.iter().any(|a| a == "--no-kv-unified"), "{args:?}");
        assert_eq!(
            args.iter().filter(|a| *a == "--no-cache-idle-slots").count(),
            1,
            "{args:?}"
        );

        // parallel == 1 -> --kv-unified still emitted, --no-cache-idle-slots omitted.
        let mut single_extra = HashMap::new();
        single_extra.insert("parallel".to_string(), serde_json::json!("1"));
        single_extra.insert("unified_kv".to_string(), serde_json::json!("on"));
        let single_cfg = EngineConfig {
            extra_params: single_extra,
            ..config.clone()
        };
        let single_args = sample_template().build_command(&single_cfg, "", &params);
        assert!(single_args.iter().any(|a| a == "--kv-unified"), "{single_args:?}");
        assert!(
            !single_args.iter().any(|a| a == "--no-cache-idle-slots"),
            "{single_args:?}"
        );

        // Split KV (--no-kv-unified) -> emits --no-kv-unified, omits --no-cache-idle-slots.
        let mut split_extra = HashMap::new();
        split_extra.insert("parallel".to_string(), serde_json::json!("3"));
        split_extra.insert("unified_kv".to_string(), serde_json::json!("off"));
        let split_cfg = EngineConfig {
            extra_params: split_extra,
            ..config.clone()
        };
        let split_args = sample_template().build_command(&split_cfg, "", &params);
        assert!(split_args.iter().any(|a| a == "--no-kv-unified"), "{split_args:?}");
        assert!(!split_args.iter().any(|a| a == "--kv-unified"), "{split_args:?}");
        assert!(
            !split_args.iter().any(|a| a == "--no-cache-idle-slots"),
            "{split_args:?}"
        );

        // Explicit --cache-idle-slots override wins.
        let mut override_extra = config.extra_params.clone();
        override_extra.insert(
            "__test_args_add".to_string(),
            serde_json::json!(["--cache-idle-slots"]),
        );
        let override_cfg = EngineConfig {
            extra_params: override_extra,
            ..config.clone()
        };
        let override_args = sample_template().build_command(&override_cfg, "", &params);
        assert!(override_args.iter().any(|a| a == "--cache-idle-slots"), "{override_args:?}");
        assert!(
            !override_args.iter().any(|a| a == "--no-cache-idle-slots"),
            "{override_args:?}"
        );

        // Explicit --no-cache-idle-slots is not duplicated.
        let mut explicit_extra = config.extra_params.clone();
        explicit_extra.insert(
            "__test_args_add".to_string(),
            serde_json::json!(["--no-cache-idle-slots"]),
        );
        let explicit_cfg = EngineConfig {
            extra_params: explicit_extra,
            ..config
        };
        let explicit_args = sample_template().build_command(&explicit_cfg, "", &params);
        assert_eq!(
            explicit_args
                .iter()
                .filter(|a| *a == "--no-cache-idle-slots")
                .count(),
            1,
            "{explicit_args:?}"
        );
    }

    /// A saved placement has to reach the CLI. `tensor_split` is a `text` row the panel cannot
    /// hold (useConfigResolver skips params without `values`), so the extra_params whitelist used
    /// to drop it: TAKEOVER wrote the provider row, and the engine still chose its own split —
    /// measured 2026-11-05 20:17, 73,127.6 / 83,841.81 MiB with GPU1 at 0 MiB free, while the
    /// glass painted the planned 22/40.
    #[test]
    fn text_param_with_a_saved_value_survives_the_whitelist() {
        let mut ctx = arg_param("ctx", "--ctx-size", "32768");
        ctx.order = 0;
        let mut tensor_split = arg_param("tensor_split", "-ts", "0.549,0.451");
        tensor_split.ptype = "text".to_string();
        tensor_split.values = Vec::new();
        tensor_split.order = 1;
        let mut blank = tensor_split.clone();
        blank.default_value = serde_json::json!("");

        let mut extra = HashMap::new();
        extra.insert("ctx".to_string(), serde_json::json!("32768"));
        let config = EngineConfig {
            alias: "test".to_string(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };

        let joined = sample_template()
            .build_command(&config, "", &[ctx.clone(), tensor_split])
            .join(" ");
        assert!(joined.contains("-ts 0.549,0.451"), "{joined}");

        // An empty row is still "engine chooses" — the whitelist may skip it.
        let joined = sample_template()
            .build_command(&config, "", &[ctx, blank])
            .join(" ");
        assert!(!joined.contains("-ts"), "{joined}");
    }

    #[test]
    fn external_draft_dflash_forces_fit_off() {
        let sp = SpawnProfile {
            fit_style: "ggml_fit_params".to_string(),
            ..SpawnProfile::default()
        };

        let template = ProviderTemplate {
            binary_name: "llama-server.exe".to_string(),
            description: "test".to_string(),
            spawn_profile: sp,
            params: Vec::new(),
        };

        let mut extra = HashMap::new();
        extra.insert("__auto_vram".to_string(), serde_json::json!(true));
        extra.insert("spec_type".to_string(), serde_json::json!("draft-dflash"));
        extra.insert(
            "spec_draft_model".to_string(),
            serde_json::json!("models/draft"),
        );

        let config = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8888,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };

        let args = template.build_command(&config, "", &[]);
        assert!(
            args.windows(2).any(|w| w[0] == "--fit" && w[1] == "off"),
            "draft-dflash must launch with --fit off: {args:?}"
        );
        assert!(
            !args.windows(2).any(|w| w[0] == "--fit" && w[1] == "on"),
            "draft-dflash must not launch with --fit on: {args:?}"
        );
    }

    #[test]
    fn baked_in_mtp_keeps_fit_on() {
        let sp = SpawnProfile {
            fit_style: "ggml_fit_params".to_string(),
            ..SpawnProfile::default()
        };

        let template = ProviderTemplate {
            binary_name: "llama-server.exe".to_string(),
            description: "test".to_string(),
            spawn_profile: sp,
            params: Vec::new(),
        };

        let mut extra = HashMap::new();
        extra.insert("__auto_vram".to_string(), serde_json::json!(true));
        extra.insert("ctx".to_string(), serde_json::json!("65536"));
        extra.insert("spec_type".to_string(), serde_json::json!("draft-mtp"));
        // Cockpit keeps the key but leaves it empty for baked-in MTP.
        extra.insert("mtp_draft_model".to_string(), serde_json::json!(""));

        let config = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8888,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };

        let args = template.build_command(&config, "", &[]);
        assert!(
            args.windows(2).any(|w| w[0] == "--fit" && w[1] == "on"),
            "baked-in MTP must keep --fit on: {args:?}"
        );
        assert!(
            !args.windows(2).any(|w| w[0] == "--fit" && w[1] == "off"),
            "baked-in MTP must not force --fit off: {args:?}"
        );
    }

    #[test]
    fn custom_fit_off_overrides_auto_vram_fit_on() {
        let sp = SpawnProfile {
            fit_style: "ggml_fit_params".to_string(),
            ..SpawnProfile::default()
        };

        let template = ProviderTemplate {
            binary_name: "llama-server.exe".to_string(),
            description: "test".to_string(),
            spawn_profile: sp,
            params: Vec::new(),
        };

        let mut extra = HashMap::new();
        extra.insert("__auto_vram".to_string(), serde_json::json!(true));
        extra.insert("ctx".to_string(), serde_json::json!("131072"));
        extra.insert(
            "__test_args_add".to_string(),
            serde_json::json!(["--fit", "off"]),
        );

        let config = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8888,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };

        let mut ctx_param = arg_param("ctx", "--ctx-size", "131072");
        ctx_param.order = 0;

        let args = template.build_command(&config, "", &[ctx_param]);
        let fit_pairs: Vec<_> = args
            .windows(2)
            .filter(|w| w[0] == "--fit")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(fit_pairs, vec!["off"], "last --fit must win: {args:?}");
        assert!(
            !args.windows(2).any(|w| w[0] == "--fit-ctx"),
            "--fit-ctx must be dropped when --fit off wins: {args:?}"
        );
    }

    #[test]
    fn badge_fit_off_suppresses_forced_fit_and_emits_ngl() {
        let sp = SpawnProfile {
            fit_style: "ggml_fit_params".to_string(),
            ..SpawnProfile::default()
        };

        let template = ProviderTemplate {
            binary_name: "llama-server.exe".to_string(),
            description: "test".to_string(),
            spawn_profile: sp,
            params: Vec::new(),
        };

        let mut extra = HashMap::new();
        extra.insert("__auto_vram".to_string(), serde_json::json!(true));
        extra.insert("__fit_off".to_string(), serde_json::json!(true));
        extra.insert("ctx".to_string(), serde_json::json!("131072"));
        extra.insert("__ngl".to_string(), serde_json::json!(41));

        let config = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: "ggml-master".to_string(),
            binary_profile: String::new(),
            extra_params: extra,
        };

        let args = template.build_command(&config, "", &[]);
        assert!(
            !args.windows(2).any(|w| w[0] == "--fit" && w[1] == "on"),
            "FIT OFF must not force --fit on: {args:?}"
        );
        assert!(
            args.windows(2).any(|w| w[0] == "--fit" && w[1] == "off"),
            "FIT OFF must launch with --fit off: {args:?}"
        );
        assert!(
            !args.windows(2).any(|w| w[0] == "--fit-ctx"),
            "--fit-ctx must not be emitted under FIT OFF: {args:?}"
        );
        assert!(
            args.windows(2).any(|w| w[0] == "--n-gpu-layers" && w[1] == "41"),
            "FIT OFF must let the scenario -ngl through: {args:?}"
        );
    }

    #[test]
    fn manual_without_user_extra_params_emits_all_visible() {
        let batch = arg_param("batch", "--batch-size", "2048");
        let config = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: HashMap::new(),
        };

        let args = sample_template().build_command(&config, "", &[batch]);
        assert!(args.iter().any(|a| a == "--batch-size"));
    }

    #[test]
    fn arg_select_omits_parent_flag_when_value_has_nonempty_sub_params() {
        let mut reasoning = arg_param("reasoning", "--reasoning", "off");
        reasoning.sub_params = Some(HashMap::from([
            (
                "off".to_string(),
                vec![
                    "--reasoning-budget".to_string(),
                    "0".to_string(),
                    "--reasoning-budget-message".to_string(),
                    "Proceed to final answer.".to_string(),
                ],
            ),
            ("on".to_string(), vec![]),
        ]));

        let config = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: HashMap::new(),
        };

        let args = sample_template().build_command(&config, "", &[reasoning]);
        assert!(
            !args.iter().any(|a| a == "--reasoning"),
            "parent flag must be omitted when sub_params carry the CLI: {args:?}"
        );
        assert!(args.windows(2).any(|w| w[0] == "--reasoning-budget" && w[1] == "0"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--reasoning-budget-message" && w[1] == "Proceed to final answer."));
    }

    #[test]
    fn arg_select_keeps_parent_flag_when_sub_params_empty() {
        let mut reasoning = arg_param("reasoning", "--reasoning", "off");
        reasoning.sub_params = Some(HashMap::from([
            ("off".to_string(), vec![]),
            (
                "on".to_string(),
                vec![
                    "--reasoning-budget".to_string(),
                    "4096".to_string(),
                ],
            ),
        ]));

        let config = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: HashMap::new(),
        };

        let args = sample_template().build_command(&config, "", &[reasoning]);
        assert!(
            args.windows(2).any(|w| w[0] == "--reasoning" && w[1] == "off"),
            "empty sub_params must still emit parent flag+value: {args:?}"
        );
    }

    #[test]
    fn overdrive_no_host_emitted_once_when_requested_on_ggml_fit_params() {
        let mut tmpl = sample_template();
        tmpl.spawn_profile.fit_style = "ggml_fit_params".to_string();

        let mut extra = HashMap::new();
        extra.insert("__no_host".to_string(), serde_json::json!(true));
        let cfg_on = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: extra.clone(),
        };
        let args_on = tmpl.build_command(&cfg_on, "", &[]);
        assert_eq!(args_on.iter().filter(|a| a.as_str() == "--no-host").count(), 1);
        assert_eq!(args_on.iter().filter(|a| a.as_str() == "--no-repack").count(), 1);

        extra.insert("__test_args_add".to_string(), serde_json::json!(["--no-host", "--no-repack"]));
        let cfg_dedup = EngineConfig {
            extra_params: extra,
            ..cfg_on.clone()
        };
        let args_dedup = tmpl.build_command(&cfg_dedup, "", &[]);
        assert_eq!(args_dedup.iter().filter(|a| a.as_str() == "--no-host").count(), 1);
        assert_eq!(args_dedup.iter().filter(|a| a.as_str() == "--no-repack").count(), 1);

        // Explicit user `--repack` overrides automatic `--no-repack`.
        let mut extra_repack = HashMap::new();
        extra_repack.insert("__no_host".to_string(), serde_json::json!(true));
        extra_repack.insert("__test_args_add".to_string(), serde_json::json!(["--repack"]));
        let cfg_repack = EngineConfig {
            extra_params: extra_repack,
            ..cfg_on.clone()
        };
        let args_repack = tmpl.build_command(&cfg_repack, "", &[]);
        assert!(args_repack.iter().any(|a| a == "--repack"));
        assert!(!args_repack.iter().any(|a| a == "--no-repack"));

        let cfg_off = EngineConfig {
            extra_params: HashMap::new(),
            ..cfg_on
        };
        let args_off = tmpl.build_command(&cfg_off, "", &[]);
        assert!(!args_off.iter().any(|a| a == "--no-host"));
        assert!(!args_off.iter().any(|a| a == "--no-repack"));
    }

    #[test]
    fn moe_cache_auto_emits_no_repack_and_ncmoe_zero_is_omitted() {
        let mut tmpl = sample_template();
        tmpl.spawn_profile.fit_style = "ggml_fit_params".to_string();

        let mut cache_param = arg_param("moe_cache_mib", "--moe-cache-mib", "0");
        cache_param.ptype = "slider".to_string();
        let ncmoe_param = arg_param("n_cpu_moe", "-ncmoe", "0");
        let params = vec![cache_param, ncmoe_param];

        let mut extra = HashMap::new();
        extra.insert("moe_cache_mib".to_string(), serde_json::json!(4096));
        extra.insert("n_cpu_moe".to_string(), serde_json::json!(1));
        let cfg = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: extra,
        };
        let args = tmpl.build_command(&cfg, "", &params);
        assert!(args.windows(2).any(|w| w[0] == "-ncmoe" && w[1] == "1"), "{args:?}");
        assert!(args.iter().any(|a| a == "--no-repack"), "{args:?}");

        let mut extra_zero = HashMap::new();
        extra_zero.insert("moe_cache_mib".to_string(), serde_json::json!(0));
        extra_zero.insert("n_cpu_moe".to_string(), serde_json::json!(0));
        let cfg_zero = EngineConfig { extra_params: extra_zero, ..cfg };
        let args_zero = tmpl.build_command(&cfg_zero, "", &params);
        assert!(!args_zero.iter().any(|a| a == "-ncmoe"), "{args_zero:?}");
        assert!(!args_zero.iter().any(|a| a == "--no-repack"), "{args_zero:?}");
    }

    #[test]
    fn load_mode_auto_cache_disk_and_chat_input_special_emit_expected_flags() {
        let mut load_mode = arg_param("load_mode", "--load-mode", "auto");
        load_mode.values = vec![
            serde_json::json!("auto"),
            serde_json::json!("mmap"),
            serde_json::json!("mlock"),
            serde_json::json!("mmap+mlock"),
            serde_json::json!("none"),
            serde_json::json!("dio"),
        ];
        let mut cache_disk = arg_param("cache_disk", "--cache-disk", "off");
        cache_disk.ptype = "logic_only".to_string();
        cache_disk.values = vec![
            serde_json::json!("off"),
            serde_json::json!(16384),
            serde_json::json!(32768),
            serde_json::json!(-1),
        ];
        let mut chat_special = arg_param("chat_input_special", "--no-chat-input-special", "on");
        chat_special.ptype = "switch_inverted".to_string();
        chat_special.values = vec![serde_json::json!("on"), serde_json::json!("off")];
        let params = vec![load_mode, cache_disk, chat_special];

        let cfg_default = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".to_string(),
            port: 8080,
            backend_type: String::new(),
            binary_profile: String::new(),
            extra_params: HashMap::new(),
        };
        let args_default = sample_template().build_command(&cfg_default, "", &params);
        assert!(
            args_default.windows(2).any(|w| w[0] == "--load-mode" && w[1] == "auto"),
            "load_mode=auto must emit verbatim: {args_default:?}"
        );
        assert!(!args_default.iter().any(|a| a == "--cache-disk"));
        assert!(!args_default.iter().any(|a| a == "--no-chat-input-special"));

        let mut extra = HashMap::new();
        extra.insert("cache_disk".to_string(), serde_json::json!(32768));
        extra.insert("chat_input_special".to_string(), serde_json::json!("off"));
        let cfg_enabled = EngineConfig {
            extra_params: extra,
            ..cfg_default.clone()
        };
        let args_enabled = sample_template().build_command(&cfg_enabled, "", &params);
        assert!(args_enabled.iter().any(|a| a == "--cache-disk"));
        assert!(args_enabled
            .windows(2)
            .any(|w| w[0] == "--cache-disk-max-size" && w[1] == "32768"));
        assert!(args_enabled.iter().any(|a| a == "--no-chat-input-special"));

        let mut extra_no_ram = HashMap::new();
        extra_no_ram.insert("cache_ram".to_string(), serde_json::json!(0));
        extra_no_ram.insert("cache_disk".to_string(), serde_json::json!(32768));
        let cfg_no_ram = EngineConfig {
            extra_params: extra_no_ram,
            ..cfg_default
        };
        let args_no_ram = sample_template().build_command(&cfg_no_ram, "", &params);
        assert!(!args_no_ram.iter().any(|a| a == "--cache-disk"));
    }

    #[test]
    fn dspark_auto_emits_draft_ubatch_cap_and_last_cuda_device_on_layer_split() {
        let mut tmpl = sample_template();
        tmpl.spawn_profile.fit_style = "ggml_fit_params".to_string();
        let params = vec![
            arg_param("split", "--split-mode", "layer"),
            arg_param("tensor_split", "-ts", "0.573,0.427"),
            arg_param("ubatch", "--ubatch-size", "2048"),
            arg_param("spec_type", "--spec-type", "draft-dspark"),
            arg_param("n_cpu_moe", "-ncmoe", "8"),
        ];
        let mut extra = HashMap::new();
        extra.insert("split".into(), serde_json::json!("layer"));
        extra.insert("tensor_split".into(), serde_json::json!("0.573,0.427"));
        extra.insert("ubatch".into(), serde_json::json!(2048));
        extra.insert("spec_type".into(), serde_json::json!("draft-dspark"));
        extra.insert("n_cpu_moe".into(), serde_json::json!(8));
        extra.insert(
            "__ncmoe_ot".into(),
            serde_json::json!(r"blk\.(2|3)\.ffn_(up|down|gate|gate_up)_(ch|)exps=CPU"),
        );
        extra.insert(
            "__override_kv_expert_used".into(),
            serde_json::json!("deepseek41.expert_used_count=int:4"),
        );
        extra.insert(
            "__test_args_add".into(),
            serde_json::json!(["--spec-draft-model", "dspark.gguf"]),
        );
        // Inject via spec_draft_model so it's present before the dflash check.
        let mut params_with_md = params.clone();
        params_with_md.push(arg_param("spec_draft_model", "--spec-draft-model", "dspark.gguf"));
        extra.remove("__test_args_add");
        extra.insert("spec_draft_model".into(), serde_json::json!("dspark.gguf"));

        let cfg = EngineConfig {
            alias: String::new(),
            model_path: "model.gguf".into(),
            port: 8080,
            backend_type: "ggml-master".into(),
            binary_profile: String::new(),
            extra_params: extra,
        };
        let args = tmpl.build_command(&cfg, "", &params_with_md);
        assert!(
            args.windows(2).any(|w| w[0] == "--spec-draft-n-ubatch" && w[1] == "128"),
            "expected --spec-draft-n-ubatch 128 in {args:?}"
        );
        assert!(
            args.windows(2).any(|w| w[0] == "--spec-draft-device" && w[1] == "CUDA1"),
            "expected --spec-draft-device CUDA1 in {args:?}"
        );
        assert!(
            !args.iter().any(|a| a == "-ncmoe"),
            "__ncmoe_ot should replace -ncmoe: {args:?}"
        );
        assert!(
            args.windows(2).any(|w| w[0] == "-ot" && w[1].contains("blk\\.(2|3)")),
            "expected -ot override from __ncmoe_ot in {args:?}"
        );
        assert!(
            args.windows(2).any(|w| w[0] == "--override-kv" && w[1] == "deepseek41.expert_used_count=int:4"),
            "expected --override-kv expert_used_count in {args:?}"
        );
    }
}


