//! Shared synthetic prompts for TG + PP benchmarks — single source of truth for Prose/Code.
//!
//! **Prose** — natural multi-domain technical & analytical English paragraphs (realistic prose
//!   entropy and grammar, avoiding word-salad artifacts during decode continuation).
//! **Code** — realistic source: structs, impls, loops, conditionals (idiom repetition, not a phrase loop).
//!
//! Both modes calibrate via the engine `/tokenize` endpoint so prefill token counts match targets.

use crate::bench_cancel;

/// TG bench: fixed prefill size for warmup and measured runs (decode length = `n_predict` only).
pub const TG_PREFILL_TARGET_TOKENS: usize = 512;

/// Leave free room in each slot so a full-CTX PP target never trips "out of context".
/// (~2% of slot n_ctx, clamped 256–512) covers specials + calibration overshoot.
pub fn pp_prompt_budget_for_slot_ctx(slot_n_ctx: usize) -> usize {
    if slot_n_ctx == 0 {
        return usize::MAX;
    }
    let reserve = (slot_n_ctx / 50).clamp(256, 512);
    slot_n_ctx.saturating_sub(reserve)
}

/// Cap a user PP target to what can safely fit in one slot.
pub fn clamp_pp_target_to_slot_ctx(target: usize, slot_n_ctx: usize) -> usize {
    let budget = pp_prompt_budget_for_slot_ctx(slot_n_ctx);
    if budget == usize::MAX {
        return target;
    }
    target.min(budget).max(64)
}

/// Natural multi-domain English prose paragraphs for realistic decode + prefill benchmarks.
const PROSE_PARAGRAPHS: &[&str] = &[
    "Modern memory hierarchies balance raw bandwidth against physical distance on the die. When a streaming workload outgrows on-chip cache, stalls propagate rapidly through arithmetic pipelines unless prefetched tiles arrive ahead of the wave. Engineers measure effective throughput across varied working-set sizes to separate compute ceilings from bus saturation.",
    "Deep ocean currents transport thermal energy across entire hemispheres on timescales measured in centuries. Density gradients driven by salinity and polar cooling pull surface water downward near Greenland and Antarctica, initiating a slow return flow along abyssal plains that moderates coastal climates far from the equator.",
    "Optimizing compilers translate high-level control structures into static single-assignment graphs before allocating hardware registers. Dead-code elimination, loop-invariant motion, and vectorization interact in subtle ways, meaning the order of transformation passes often determines whether an inner kernel hits peak instruction throughput.",
    "High-precision optical lithography relies on extreme ultraviolet mirrors polished to sub-nanometer flatness. Because glass lenses absorb wavelengths near thirteen nanometers, the entire beam path operates inside a vacuum chamber using multilayer molybdenum-silicon reflectors that steer each exposure onto silicon wafers.",
    "Distributed consensus protocols must tolerate dropped packets, asymmetric delays, and sudden node restarts without ever splitting leadership. Quorum intersection guarantees that any newly elected coordinator observes the latest committed log index, trading modest coordination latency for durable state replication.",
    "Architectural acoustics treats an auditorium as a coupled resonant cavity where early reflections reinforce clarity while late reverberation supplies warmth. Diffusers carved with quadratic-residue wells scatter high-frequency glare evenly across balconies so solo instruments remain legible without electronic amplification.",
    "Orbital station-keeping consumes far less propellant when planners exploit subtle gravitational resonances near Lagrange points. Small velocity adjustments scheduled along unstable manifolds steer spacecraft between transfer orbits that would otherwise demand heavy chemical burns.",
    "Electrochemical cells degrade primarily through solid-electrolyte interphase growth and mechanical stress inside electrode particles during rapid charge cycles. Controlling thermal gradients across each module slows capacity fade and keeps internal impedance predictable over thousands of field hours.",
    "Railway timetables balance headway safety margins against station dwell times during peak commuter waves. Moving-block signaling continuously computes braking curves from real-time wheel telemetry, allowing trains to run closer together without compromising emergency stopping distances.",
    "Modern typography adapts letterform proportions for optical size as well as display density. Captions set at small point sizes benefit from taller x-heights, wider tracking, and open counters so fine strokes survive subpixel antialiasing on both low-DPI panels and dense monitors.",
    "Cryptographic key exchange separates long-term identity verification from ephemeral session secrecy. Even if a static signing certificate is later exposed, freshly negotiated elliptic-curve secrets ensure previously recorded network transcripts remain computationally opaque.",
    "Sedimentary basins record ancient climate shifts in alternating bands of sandstone, shale, and carbonate mud. Geologists correlate microfossil assemblages with magnetic reversals trapped inside iron-bearing minerals to reconstruct sea-level curves across millions of years.",
    "Aerodynamicists study boundary-layer transition carefully because turbulent flow resists separation better than laminar flow despite generating higher skin friction. Subtle vortex generators mounted ahead of control surfaces energize sluggish air and preserve lift authority at steep angles of attack.",
    "Digital audio workstations process dozens of real-time filter chains inside tight interrupt budgets measured in milliseconds. Lock-free ring buffers decouple disk streaming from the audio callback thread so background file activity never introduces audible clicks or dropouts.",
    "Cartographers projecting a curved planet onto flat sheets must decide which geometric property to preserve for the task at hand. Conformal projections protect local angles for navigation charts, whereas equal-area projections keep continental comparisons honest in thematic atlases.",
    "Vascular plants lift water from soil to canopy without mechanical pumps by coupling evaporation at leaf stomata to continuous hydrogen-bonded columns inside narrow xylem vessels. During drought, microscopic pit membranes isolate air embolisms before cavitation can disable adjacent conduits.",
];

/// Build realistic natural-prose text targeting `target_words` words.
///
/// Cycles through distinct multi-domain paragraphs with unique section headers so both
/// short TG continuations (512 tok) and long PP targets (2K–100K) remain fluent English prose
/// without collapsing into word salad or verbatim phrase loops.
pub fn build_prose_prompt(target_words: usize) -> String {
    build_prose_prompt_offset(target_words, 0)
}

/// Like [`build_prose_prompt`], starting at paragraph/section `offset` so concurrent TG feeds
/// follow distinct continuations instead of collapsing onto identical tokens/MoE experts.
pub fn build_prose_prompt_offset(target_words: usize, offset: usize) -> String {
    if target_words == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(target_words.saturating_mul(7).max(512));
    let mut words_written = 0usize;
    let mut section = 1usize + offset;
    let mut para_idx = offset % PROSE_PARAGRAPHS.len();

    while words_written < target_words {
        let heading = format!("Section {section}. ");
        let body = PROSE_PARAGRAPHS[para_idx % PROSE_PARAGRAPHS.len()];
        let remaining = target_words - words_written;

        if !out.is_empty() {
            out.push_str("\n\n");
        }

        let combined_words: Vec<&str> = heading
            .split_whitespace()
            .chain(body.split_whitespace())
            .collect();

        if combined_words.len() <= remaining {
            out.push_str(&heading);
            out.push_str(body);
            words_written += combined_words.len();
        } else {
            out.push_str(&combined_words[..remaining].join(" "));
            words_written += remaining;
        }

        section += 1;
        para_idx += 1;
    }

    out
}

fn token_target_tolerance(target: usize) -> i64 {
    (target as i64 / 25).clamp(16, 256)
}

/// What the prefill & continuation text looks like. It changes draft acceptance, so a run is
/// only comparable to another run in the same mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptMode {
    /// Natural multi-domain technical & analytical prose — honest natural-language baseline.
    Prose,
    /// Distinct idiomatic Rust modules — realistic coding-agent workload (no copy-pasted template loop).
    Code,
    /// Structured JSON record stream — realistic schema output showcasing peak spec-decode ceiling.
    Json,
}

impl PromptMode {
    pub fn parse(mode: &str) -> Self {
        match mode.trim().to_ascii_lowercase().as_str() {
            "code" => Self::Code,
            "json" => Self::Json,
            "prose" => Self::Prose,
            other => {
                log::warn!("[BENCH] unknown prompt mode {other:?} — defaulting to prose");
                Self::Prose
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Prose => "prose",
            Self::Code => "code",
            Self::Json => "json",
        }
    }

    pub fn build(self, target_words: usize) -> String {
        self.build_with_offset(target_words, 0)
    }

    pub fn build_with_offset(self, target_words: usize, offset: usize) -> String {
        match self {
            Self::Prose => build_prose_prompt_offset(target_words, offset),
            Self::Code => build_code_prompt_offset(target_words, offset),
            Self::Json => build_json_prompt_offset(target_words, offset),
        }
    }
}

/// Eight genuinely distinct idiomatic Rust modules for realistic coding-agent benchmarks.
/// Each module uses different data structures, control flow, and domain logic so `Code`
/// measures honest coding throughput without repeating one copy-pasted struct template.
const CODE_MODULES: &[&str] = &[
    r#"
pub struct RingBuffer<T> {
    buf: Vec<Option<T>>,
    head: usize,
    len: usize,
}

impl<T> RingBuffer<T> {
    pub fn with_capacity(cap: usize) -> Self {
        let cap = cap.max(1);
        let mut buf = Vec::with_capacity(cap);
        buf.resize_with(cap, || None);
        Self { buf, head: 0, len: 0 }
    }

    pub fn push(&mut self, value: T) -> Option<T> {
        let cap = self.buf.len();
        let idx = (self.head + self.len) % cap;
        let evicted = self.buf[idx].replace(value);
        if self.len == cap {
            self.head = (self.head + 1) % cap;
        } else {
            self.len += 1;
        }
        evicted
    }

    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let value = self.buf[self.head].take();
        self.head = (self.head + 1) % self.buf.len();
        self.len -= 1;
        value
    }
}
"#,
    r#"
pub struct TokenBucket {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last_tick_ms: u64,
}

impl TokenBucket {
    pub fn new(capacity: f64, refill_per_sec: f64, now_ms: u64) -> Self {
        Self {
            capacity: capacity.max(1.0),
            tokens: capacity.max(1.0),
            refill_per_sec: refill_per_sec.max(0.0),
            last_tick_ms: now_ms,
        }
    }

    pub fn allow(&mut self, cost: f64, now_ms: u64) -> bool {
        if now_ms > self.last_tick_ms {
            let elapsed = (now_ms - self.last_tick_ms) as f64 / 1000.0;
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
            self.last_tick_ms = now_ms;
        }
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }
}
"#,
    r#"
pub struct RouteMatch<'a> {
    pub handler: &'a str,
    pub params: Vec<(&'a str, &'a str)>,
}

pub fn match_route<'a>(pattern: &'a str, path: &'a str, handler: &'a str) -> Option<RouteMatch<'a>> {
    let mut params = Vec::new();
    let pat_parts: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let path_parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if pat_parts.len() != path_parts.len() {
        return None;
    }
    for (p, actual) in pat_parts.into_iter().zip(path_parts) {
        if let Some(key) = p.strip_prefix(':') {
            params.push((key, actual));
        } else if p != actual {
            return None;
        }
    }
    Some(RouteMatch { handler, params })
}
"#,
    r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthState {
    Healthy,
    Degraded,
    Down,
}

pub struct HealthWindow {
    failures: u32,
    successes: u32,
    trip_threshold: u32,
}

impl HealthWindow {
    pub fn new(trip_threshold: u32) -> Self {
        Self { failures: 0, successes: 0, trip_threshold: trip_threshold.max(1) }
    }

    pub fn record(&mut self, ok: bool) -> HealthState {
        if ok {
            self.successes = self.successes.saturating_add(1);
            self.failures = self.failures.saturating_sub(1);
        } else {
            self.failures = self.failures.saturating_add(1);
        }
        if self.failures >= self.trip_threshold {
            HealthState::Down
        } else if self.failures > 0 {
            HealthState::Degraded
        } else {
            HealthState::Healthy
        }
    }
}
"#,
    r#"
pub fn parse_csv_line(line: &str) -> Result<Vec<String>, String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                chars.next();
                current.push('"');
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => fields.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    if in_quotes {
        return Err("unterminated quoted field".to_string());
    }
    fields.push(current);
    Ok(fields)
}
"#,
    r#"
pub struct LruEntry<V> {
    pub key: String,
    pub value: V,
    pub stamp: u64,
}

pub fn evict_oldest<V>(entries: &mut Vec<LruEntry<V>>, limit: usize) -> usize {
    let mut removed = 0;
    while entries.len() > limit {
        if let Some((idx, _)) = entries.iter().enumerate().min_by_key(|(_, e)| e.stamp) {
            entries.swap_remove(idx);
            removed += 1;
        } else {
            break;
        }
    }
    removed
}
"#,
    r#"
pub struct MovingMedian {
    window: Vec<f64>,
    max_len: usize,
}

impl MovingMedian {
    pub fn new(max_len: usize) -> Self {
        Self { window: Vec::with_capacity(max_len.max(1)), max_len: max_len.max(1) }
    }

    pub fn observe(&mut self, sample: f64) -> f64 {
        if self.window.len() == self.max_len {
            self.window.remove(0);
        }
        self.window.push(sample);
        let mut sorted = self.window.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let mid = sorted.len() / 2;
        if sorted.len() % 2 == 1 {
            sorted[mid]
        } else {
            (sorted[mid - 1] + sorted[mid]) * 0.5
        }
    }
}
"#,
    r#"
pub struct WorkItem {
    pub id: u64,
    pub priority: u8,
    pub retries: u8,
}

pub fn pick_next_job(queue: &mut Vec<WorkItem>, max_retries: u8) -> Option<WorkItem> {
    queue.retain(|job| job.retries <= max_retries);
    let best = queue
        .iter()
        .enumerate()
        .min_by_key(|(_, job)| (job.priority, job.id))
        .map(|(idx, _)| idx)?;
    Some(queue.swap_remove(best))
}
"#,
];

/// Build a realistic idiomatic code prompt by assembling distinct modules until `target_words`.
pub fn build_code_prompt(target_words: usize) -> String {
    build_code_prompt_offset(target_words, 0)
}

/// Like [`build_code_prompt`], starting at module `offset` so parallel TG feeds diverge cleanly
/// while trimming on line boundaries to stay close to `target_words` across every offset.
pub fn build_code_prompt_offset(target_words: usize, offset: usize) -> String {
    if target_words == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(target_words.saturating_mul(8).max(512));
    if offset == 0 {
        out.push_str("// Reference Rust systems modules.\n");
    } else {
        out.push_str(&format!("// Reference Rust systems modules (shard {offset}).\n"));
    }
    let mut words = out.split_whitespace().count();
    let mut index = 0usize;
    while words < target_words {
        let cycle = index / CODE_MODULES.len();
        let mod_idx = (index + offset) % CODE_MODULES.len();
        let body = CODE_MODULES[mod_idx];
        let block = if cycle == 0 {
            body.to_string()
        } else {
            format!("\nmod shard_{cycle}_{mod_idx} {{{body}}}\n")
        };
        for line in block.lines() {
            let line_words = line.split_whitespace().count();
            out.push_str(line);
            out.push('\n');
            words += line_words;
            if words >= target_words {
                return out;
            }
        }
        index += 1;
    }
    out
}

/// Build a typed structured JSON Lines stream — real production schema/telemetry workload
/// with consistent keys & syntax that lets speculative decoding reach peak throughput.
pub fn build_json_prompt(target_words: usize) -> String {
    build_json_prompt_offset(target_words, 0)
}

/// Like [`build_json_prompt`], rotating record IDs/services/regions by `offset`.
pub fn build_json_prompt_offset(target_words: usize, offset: usize) -> String {
    if target_words == 0 {
        return String::new();
    }
    const SERVICES: &[&str] = &["gateway", "planner", "worker", "router", "indexer", "cache"];
    const REGIONS: &[&str] = &["us-east-1", "us-west-2", "eu-central-1", "ap-northeast-1"];
    const STATUSES: &[&str] = &["ok", "ok", "ok", "cached", "degraded"];

    let mut out = String::with_capacity(target_words.saturating_mul(8).max(512));
    let mut words = 0usize;
    let mut i = 0usize;
    while words < target_words {
        let seq = i + offset;
        let id = 1000 + offset.saturating_mul(37) + i;
        let svc = SERVICES[seq % SERVICES.len()];
        let reg = REGIONS[(seq / 2) % REGIONS.len()];
        let st = STATUSES[seq % STATUSES.len()];
        let latency = 8.4 + ((seq * 7) % 45) as f64 * 0.3;
        let tokens = 256 + ((seq * 64) % 1024);
        let cached = st == "cached";
        let line = format!(
            "{{\"id\": {id}, \"service\": \"{svc}\", \"region\": \"{reg}\", \"status\": \"{st}\", \"latency_ms\": {latency:.1}, \"tokens\": {tokens}, \"cached\": {cached}}}\n"
        );
        words += line.split_whitespace().count();
        out.push_str(&line);
        i += 1;
    }
    out
}

pub async fn tokenize_prompt(
    client: &reqwest::Client,
    port: u16,
    content: &str,
    add_special: bool,
) -> Option<Vec<i64>> {
    let url = format!("http://127.0.0.1:{port}/tokenize");
    let body = serde_json::json!({
        "content": content,
        "add_special": add_special,
        "parse_special": false,
    });
    let client = client.clone();
    let result = bench_cancel::race_stop(port, async move {
        let resp = client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err("tokenize failed".into());
        }
        let parsed: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        parsed
            .get("tokens")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_i64()).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| "no tokens".into())
    })
    .await;
    match result {
        Ok(tokens) => Some(tokens),
        Err(e) if bench_cancel::is_stopped_err(&e) => None, // caller loop checks stop flag
        Err(_) => None,
    }
}

async fn count_prompt_tokens(client: &reqwest::Client, port: u16, content: &str) -> Option<usize> {
    tokenize_prompt(client, port, content, false)
        .await
        .map(|t| t.len())
}

/// Build prompt text so `/tokenize` count is within tolerance of `target_tokens`.
/// When `max_tokens` is set (slot CTX budget), never return a prompt over that ceiling.
pub async fn build_prompt_for_token_target(
    client: &reqwest::Client,
    port: u16,
    target_tokens: usize,
    mode: &str,
    log_tag: &str,
) -> Result<String, String> {
    build_prompt_for_token_target_capped(client, port, target_tokens, mode, log_tag, None)
        .await
}

/// Like [`build_prompt_for_token_target`], with an optional hard tokenize ceiling.
pub async fn build_prompt_for_token_target_capped(
    client: &reqwest::Client,
    port: u16,
    target_tokens: usize,
    mode: &str,
    log_tag: &str,
    max_tokens: Option<usize>,
) -> Result<String, String> {
    if bench_cancel::stop_after_current_requested(port) {
        return Err("Stopped".to_string());
    }

    let target_tokens = match max_tokens {
        Some(max) if max > 0 => target_tokens.min(max),
        _ => target_tokens,
    };

    if target_tokens == 0 {
        return Ok(String::new());
    }

    let prompt_mode = PromptMode::parse(mode);
    let build = |words: usize| -> String { prompt_mode.build(words) };

    let mode_label = prompt_mode.label();
    let mut words = match prompt_mode {
        // Code is token-dense (symbols, short identifiers); JSONL averages ~4.2 tokens per word.
        PromptMode::Code => target_tokens,
        PromptMode::Json => (target_tokens / 4).max(16),
        PromptMode::Prose => target_tokens.saturating_mul(8) / 10,
    };

    let mut best_text = build(words);
    let mut best_err = i64::MAX;
    let mut best_actual = 0usize;
    let mut best_words = words;
    // Prefer undershoot when we have a hard ceiling (never pick an over-budget "best").
    let mut best_under_text: Option<String> = None;
    let mut best_under_err = i64::MAX;

    for _ in 0..8 {
        if bench_cancel::stop_after_current_requested(port) {
            return Err(bench_cancel::STOPPED_ERR.to_string());
        }

        let text = build(words);
        let Some(actual) = count_prompt_tokens(client, port, &text).await else {
            if bench_cancel::stop_after_current_requested(port) {
                return Err(bench_cancel::STOPPED_ERR.to_string());
            }
            log::debug!(
                "{log_tag} /tokenize unavailable — using word estimate {} ({mode_label})",
                words
            );
            return Ok(text);
        };

        if let Some(max) = max_tokens {
            if actual > max {
                // Force shrink — do not accept over-budget prompts.
                words = ((words as f64) * (max as f64 / actual as f64) * 0.97)
                    .round()
                    .max(64.0) as usize;
                continue;
            }
            let err = (actual as i64 - target_tokens as i64).abs();
            if err < best_under_err {
                best_under_err = err;
                best_under_text = Some(text.clone());
            }
        }

        let err = (actual as i64 - target_tokens as i64).abs();
        if err < best_err {
            best_err = err;
            best_text = text.clone();
            best_actual = actual;
            best_words = words;
        }

        let within_tol = err <= token_target_tolerance(target_tokens);
        let under_cap = max_tokens.map(|m| actual <= m).unwrap_or(true);
        if within_tol && under_cap {
            log::debug!(
                "{log_tag} prompt calibrated: mode={mode_label} target={} actual={} words={} max={:?}",
                target_tokens,
                actual,
                words,
                max_tokens
            );
            return Ok(text);
        }
        if actual == 0 {
            break;
        }

        words = ((words as f64) * (target_tokens as f64 / actual as f64)).round() as usize;
        words = words.clamp(16, target_tokens.saturating_mul(3));
    }

    if bench_cancel::stop_after_current_requested(port) {
        return Err(bench_cancel::STOPPED_ERR.to_string());
    }

    let chosen = best_under_text.unwrap_or(best_text);
    let _ = best_words;
    if let Some(actual) = count_prompt_tokens(client, port, &chosen).await {
        log::debug!(
            "{log_tag} prompt best-effort: mode={mode_label} target={} tokenize={} err={} words={} max={:?} (last_best_actual={})",
            target_tokens,
            actual,
            best_err,
            words,
            max_tokens,
            best_actual
        );
    } else if bench_cancel::stop_after_current_requested(port) {
        return Err(bench_cancel::STOPPED_ERR.to_string());
    } else {
        log::debug!(
            "{log_tag} prompt best-effort: mode={mode_label} target={} err={} words={} max={:?}",
            target_tokens,
            best_err,
            words,
            max_tokens
        );
    }
    Ok(chosen)
}

/// Calibrate word count once on feed 0 and build `count` rotated prompts targeting
/// `target_tokens` (including the per-feed marker) so multi-slot TG feeds stay matched
/// in length while taking distinct trajectories (avoiding MoE expert-routing collapse).
pub async fn build_parallel_prompts_for_token_target(
    client: &reqwest::Client,
    port: u16,
    target_tokens: usize,
    mode: &str,
    count: usize,
    log_tag: &str,
) -> Result<Vec<String>, String> {
    if bench_cancel::stop_after_current_requested(port) {
        return Err(bench_cancel::STOPPED_ERR.to_string());
    }
    let count = count.max(1);
    let prompt_mode = PromptMode::parse(mode);
    let mode_label = prompt_mode.label();
    let format_feed = |words: usize, i: usize| -> String {
        format!(
            "{}\n[bench-feed:{i}]",
            prompt_mode.build_with_offset(words, i)
        )
    };

    let mut words = match prompt_mode {
        PromptMode::Code => target_tokens,
        PromptMode::Json => (target_tokens / 4).max(16),
        PromptMode::Prose => target_tokens.saturating_mul(8) / 10,
    };

    let mut best_words = words;
    let mut best_err = i64::MAX;
    let mut best_actual = 0usize;

    for _ in 0..8 {
        if bench_cancel::stop_after_current_requested(port) {
            return Err(bench_cancel::STOPPED_ERR.to_string());
        }
        let sample = format_feed(words, 0);
        let Some(actual) = count_prompt_tokens(client, port, &sample).await else {
            if bench_cancel::stop_after_current_requested(port) {
                return Err(bench_cancel::STOPPED_ERR.to_string());
            }
            log::debug!(
                "{log_tag} /tokenize unavailable — using word estimate {} ({mode_label}) for {} feeds",
                words,
                count
            );
            best_words = words;
            break;
        };

        let err = (actual as i64 - target_tokens as i64).abs();
        if err < best_err {
            best_err = err;
            best_words = words;
            best_actual = actual;
        }
        if err <= token_target_tolerance(target_tokens) {
            log::debug!(
                "{log_tag} parallel prompts calibrated: mode={mode_label} feeds={count} target={target_tokens} actual={actual} words={words}"
            );
            best_words = words;
            break;
        }
        if actual == 0 {
            break;
        }
        words = ((words as f64) * (target_tokens as f64 / actual as f64)).round() as usize;
        words = words.clamp(16, target_tokens.saturating_mul(3));
    }

    if bench_cancel::stop_after_current_requested(port) {
        return Err(bench_cancel::STOPPED_ERR.to_string());
    }
    if best_err > token_target_tolerance(target_tokens) && best_actual > 0 {
        log::debug!(
            "{log_tag} parallel prompts best-effort: mode={mode_label} feeds={count} target={target_tokens} actual={best_actual} words={best_words}"
        );
    }

    // Code modules have different token-per-word densities across the 8 rotations.
    // Calibrate each unique rotation (at most 8 fast local /tokenize passes) so all
    // parallel code feeds finish at matched KV depth instead of an 8-slot sawtooth.
    if prompt_mode == PromptMode::Code && count > 1 {
        let unique = count.min(CODE_MODULES.len());
        let mut rot_words = vec![best_words; unique];
        for rot in 1..unique {
            let mut w = best_words;
            let mut b_w = best_words;
            let mut b_err = i64::MAX;
            for _ in 0..4 {
                if bench_cancel::stop_after_current_requested(port) {
                    return Err(bench_cancel::STOPPED_ERR.to_string());
                }
                let sample = format_feed(w, rot);
                let Some(actual) = count_prompt_tokens(client, port, &sample).await else {
                    break;
                };
                let err = (actual as i64 - target_tokens as i64).abs();
                if err < b_err {
                    b_err = err;
                    b_w = w;
                }
                if err <= token_target_tolerance(target_tokens) || actual == 0 {
                    break;
                }
                w = ((w as f64) * (target_tokens as f64 / actual as f64))
                    .round() as usize;
                w = w.clamp(16, target_tokens.saturating_mul(3));
            }
            rot_words[rot] = b_w;
        }
        return Ok((0..count)
            .map(|i| format_feed(rot_words[i % unique], i))
            .collect());
    }

    Ok((0..count).map(|i| format_feed(best_words, i)).collect())
}

/// Min per-slot `n_ctx` from `/slots` (0 if unknown / empty).
pub async fn probe_min_slot_n_ctx(client: &reqwest::Client, port: u16) -> usize {
    let url = format!("http://127.0.0.1:{port}/slots");
    let Ok(resp) = client.get(&url).send().await else {
        return 0;
    };
    if !resp.status().is_success() {
        return 0;
    }
    let Ok(slots) = resp.json::<Vec<serde_json::Value>>().await else {
        return 0;
    };
    slots
        .iter()
        .filter_map(|s| s.get("n_ctx").and_then(|v| v.as_u64()).map(|n| n as usize))
        .filter(|n| *n > 0)
        .min()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prose_prompt_near_word_budget_and_real_sentences() {
        let text = build_prose_prompt(160);
        let n = text.split_whitespace().count();
        assert_eq!(n, 160);
        assert!(text.contains("Section 1."));
        assert!(text.contains("Modern memory hierarchies"));
        assert!(text.matches('.').count() >= 6);
    }

    #[test]
    fn mode_parsing_is_case_insensitive_and_defaults_to_prose() {
        assert_eq!(PromptMode::parse("prose"), PromptMode::Prose);
        assert_eq!(PromptMode::parse("CODE"), PromptMode::Code);
        assert_eq!(PromptMode::parse("JSON"), PromptMode::Json);
        assert_eq!(PromptMode::parse("nonsense"), PromptMode::Prose);
    }

    #[test]
    fn code_prompt_is_realistic_varied_code_not_one_template() {
        let text = build_code_prompt(400);
        for needle in ["struct RingBuffer", "struct TokenBucket", "fn match_route", "enum HealthState", "fn parse_csv_line"] {
            assert!(text.contains(needle), "code prompt missing {needle:?}");
        }
        let distinct: std::collections::HashSet<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        assert!(distinct.len() > 60, "code prompt should have many distinct lines, got {}", distinct.len());
        assert!(text.split_whitespace().count() >= 400);
    }

    #[test]
    fn json_prompt_produces_valid_structured_jsonl_records() {
        let text = build_json_prompt(200);
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert!(lines.len() >= 10);
        for line in &lines {
            let v: serde_json::Value = serde_json::from_str(line).expect("valid JSON line");
            assert!(v.get("id").and_then(|x| x.as_u64()).is_some());
            assert!(v.get("service").and_then(|x| x.as_str()).is_some());
            assert!(v.get("latency_ms").and_then(|x| x.as_f64()).is_some());
        }
        assert!(text.split_whitespace().count() >= 200);
    }

    #[test]
    fn code_prompt_scales_to_the_tolerated_budget() {
        let text = build_code_prompt(4_000);
        let words = text.split_whitespace().count();
        assert!((4_000..=4_800).contains(&words), "unexpected size {words}");
    }

    #[test]
    fn token_target_tolerance_stays_tight_for_small_tg_prompts() {
        assert_eq!(token_target_tolerance(512), 20);
        assert_eq!(token_target_tolerance(256), 16);
        assert_eq!(token_target_tolerance(8192), 256);
    }

    #[test]
    fn rotated_prompts_diverge_across_feeds_at_comparable_length() {
        for mode in [PromptMode::Prose, PromptMode::Code, PromptMode::Json] {
            let a = mode.build_with_offset(180, 0);
            let b = mode.build_with_offset(180, 1);
            let c = mode.build_with_offset(180, 7);
            assert_ne!(a, b);
            assert_ne!(b, c);
            let wa = a.split_whitespace().count();
            let wb = b.split_whitespace().count();
            assert!(
                (wa as i64 - wb as i64).abs() <= 40,
                "{mode:?} rotated lengths drifted too far: {wa} vs {wb}"
            );
        }
    }

    #[test]
    fn rotated_code_prompts_stay_close_to_word_budget_across_all_offsets() {
        let target_words = 220;
        let counts: Vec<usize> = (0..CODE_MODULES.len())
            .map(|off| build_code_prompt_offset(target_words, off).split_whitespace().count())
            .collect();
        let min = *counts.iter().min().unwrap();
        let max = *counts.iter().max().unwrap();
        assert!(
            max - min <= 16,
            "all code rotations must stay within tight line-trimmed word spread, got {counts:?}"
        );
    }
}