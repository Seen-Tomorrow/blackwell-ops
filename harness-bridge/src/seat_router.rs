//! In-process HTTP Seat Router for the embedded Codex harness.
//!
//! Binds `127.0.0.1:0` and exposes `/v1/models` and `/v1/responses`, routing
//! each request's `model` field (`seat:<slot_idx>`, `seat:<alias>`, `<alias>`,
//! or `"default"`) to the matching live `llama-server` port.

use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Request, State},
    http::{header::AUTHORIZATION, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::StreamExt;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatTarget {
    pub seat_id: String,
    pub alias: String,
    pub port: u16,
    pub upstream_model: String,
    pub role: String,
    pub slot_idx: usize,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub parallel: usize,
    /// Usable context window of ONE physical slot (probed `/slots`, capped to
    /// `n_ctx / parallel` on a unified KV pool). Same value as the seat's
    /// `context_window` in codex-home `models.json`; 0 = unknown.
    #[serde(default)]
    pub slot_ctx: u64,
    /// Supported reasoning effort levels reported by the engine (filtered to
    /// canonical Codex effort names). Internal to Rust routing; skipped from
    /// serde so IPC `HarnessSeatTarget` wire keys stay unchanged.
    #[serde(skip)]
    pub reasoning_levels: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmMode {
    /// Strict worker pool: all subagents go to WORKER; BRAIN stays dedicated to root.
    #[default]
    WorkerPool,
    /// Tiered: default/worker/explorer -> WORKER; explicit `specialist` -> BRAIN (1 slot reserved for root).
    Tiered,
    /// Brain-first: default/specialist -> BRAIN (1 slot reserved for root); explorer/worker -> WORKER if live.
    BrainFirst,
}

impl SwarmMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WorkerPool => "worker_pool",
            Self::Tiered => "tiered",
            Self::BrainFirst => "brain_first",
        }
    }
}

/// Per-request routing policy snapshot derived once from `SwarmMode` + live seats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatPolicy {
    pub mode: SwarmMode,
    pub has_worker_seat: bool,
    pub brain_parallel: usize,
}

impl SeatPolicy {
    pub fn from_seats(mode: SwarmMode, seats: &[SeatTarget]) -> Self {
        let has_worker_seat = seats.iter().any(|s| s.role.eq_ignore_ascii_case("worker"));
        let brain_parallel = seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("brain"))
            .map(|s| s.parallel.max(1))
            .unwrap_or(1);
        Self {
            mode,
            has_worker_seat,
            brain_parallel,
        }
    }

    pub fn spec_slots(&self) -> usize {
        self.brain_parallel.saturating_sub(1)
    }

    pub fn can_use_brain_spec(&self) -> bool {
        self.brain_parallel >= 2
    }

    pub fn hide_specialist(&self) -> bool {
        self.has_worker_seat
            && (self.mode == SwarmMode::WorkerPool
                || (self.mode == SwarmMode::Tiered && !self.can_use_brain_spec()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterNotice {
    pub kind: String,
    pub seat_id: String,
    pub target_seat_id: Option<String>,
    pub thread_id: Option<String>,
    pub agent_name: Option<String>,
    pub message: String,
}

pub type RouterNoticeCallback = Arc<dyn Fn(RouterNotice) + Send + Sync>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestMeta {
    pub thread_id: Option<String>,
    pub parent_thread_id: Option<String>,
    pub subagent_header: Option<String>,
    pub agent_name: Option<String>,
    pub subagent_kind: Option<String>,
    pub thread_source: Option<String>,
    pub history_init: Option<String>,
    pub request_kind: Option<String>,
    pub forked_from_thread_id: Option<String>,
    pub known_child_thread: bool,
}

impl RequestMeta {
    /// True when headers/metadata identify a spawned collaboration subagent
    /// (`spawn_agent`), excluding root turns and internal root-owned helpers
    /// like context compaction or guardian review.
    pub fn is_spawned_subagent(&self) -> bool {
        if let Some(sub) = self.subagent_header.as_deref() {
            if sub.eq_ignore_ascii_case("compact")
                || sub.eq_ignore_ascii_case("compaction")
                || sub.eq_ignore_ascii_case("memory_consolidation")
                || sub.eq_ignore_ascii_case("guardian")
            {
                return false;
            }
            if sub.eq_ignore_ascii_case("collab_spawn")
                || sub.eq_ignore_ascii_case("thread_spawn")
            {
                return true;
            }
        }
        if self
            .subagent_kind
            .as_deref()
            .is_some_and(|k| k.eq_ignore_ascii_case("thread_spawn"))
        {
            return true;
        }
        self.parent_thread_id.is_some()
            && self
                .thread_source
                .as_deref()
                .is_none_or(|s| s.eq_ignore_ascii_case("subagent"))
    }

    /// True when the parent-thread header names a thread other than this one,
    /// i.e. the request belongs to a child thread's session (its compaction,
    /// guardian review, ...) rather than to root.
    fn has_foreign_parent(&self) -> bool {
        match (self.parent_thread_id.as_deref(), self.thread_id.as_deref()) {
            (Some(parent), Some(own)) => parent != own,
            (Some(_), None) => true,
            _ => false,
        }
    }

    fn is_compaction(&self) -> bool {
        self.subagent_header.as_deref().is_some_and(|s| {
            s.eq_ignore_ascii_case("compact") || s.eq_ignore_ascii_case("compaction")
        }) || self.request_kind.as_deref().is_some_and(|k| {
            k.eq_ignore_ascii_case("compact") || k.eq_ignore_ascii_case("compaction")
        })
    }

    /// True when the child thread was forked with parent conversation history
    /// (e.g. `fork_turns: "all"`), which may exceed a smaller WORKER window.
    pub fn is_forked_history(&self) -> bool {
        self.forked_from_thread_id.is_some()
            || self
                .history_init
                .as_deref()
                .is_some_and(|h| h.to_ascii_lowercase().contains("fork"))
    }

    /// A spawned subagent, a previously seen child thread, or the compaction of
    /// a spawned subagent's history. Child work must follow the child onto its
    /// seat and never overwrite root's slot 0; only root's own compaction stays
    /// with root.
    pub fn is_child_owned(&self) -> bool {
        self.is_spawned_subagent()
            || self.known_child_thread
            || (self.is_compaction() && self.has_foreign_parent())
    }

    /// Only requests that extend root's own prompt prefix may use BRAIN's
    /// reserved slot 0: root turns and root's compaction. Child work, child
    /// compactions and root-owned helpers with a different prompt (guardian,
    /// memory_consolidation) go to the pooled slots so they never evict root's KV.
    pub fn occupies_root_slot(&self) -> bool {
        if self.is_child_owned() || self.has_foreign_parent() {
            return false;
        }
        match self.subagent_header.as_deref() {
            None => true,
            Some(_) => self.is_compaction(),
        }
    }

    pub fn label(&self) -> String {
        if let Some(name) = self.agent_name.as_deref().filter(|s| !s.trim().is_empty()) {
            return name.to_string();
        }
        if let Some(tid) = self.thread_id.as_deref().filter(|s| !s.trim().is_empty()) {
            return tid.chars().take(8).collect();
        }
        "unknown".to_string()
    }
}

#[derive(Debug, Clone)]
pub struct SeatResolution {
    pub seat: SeatTarget,
    pub rerouted_from: Option<SeatTarget>,
}

const SUBAGENT_THRASH_WINDOW: Duration = Duration::from_secs(120);
const THRASH_WARN_COOLDOWN: Duration = Duration::from_secs(15);
const KNOWN_CHILD_THREAD_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const DEFAULT_UPSTREAM_READ_TIMEOUT: Duration = Duration::from_secs(600);

struct ActiveOccupant {
    seq: u64,
    label: String,
}

struct SeatGateState {
    last_parallel: usize,
    epoch: u64,
    sem: Arc<Semaphore>,
    cap: usize,
    free_subagent_slots: VecDeque<usize>,
    thread_last_slot: HashMap<String, usize>,
    active: Option<ActiveOccupant>,
    recent_subagents: HashMap<String, (Option<String>, Instant)>,
    warned_subagent_threads: HashSet<String>,
    last_thrash_warn: Option<Instant>,
}

impl SeatGateState {
    fn new(parallel: usize) -> Self {
        let cap = parallel.saturating_sub(1).max(1);
        let free_subagent_slots = if parallel >= 2 {
            (1..parallel).collect()
        } else {
            VecDeque::new()
        };
        Self {
            last_parallel: parallel,
            epoch: 1,
            sem: Arc::new(Semaphore::new(cap)),
            cap,
            free_subagent_slots,
            thread_last_slot: HashMap::new(),
            active: None,
            recent_subagents: HashMap::new(),
            warned_subagent_threads: HashSet::new(),
            last_thrash_warn: None,
        }
    }

    fn sync_parallel(&mut self, parallel: usize) {
        if self.last_parallel != parallel {
            self.last_parallel = parallel;
            self.epoch = self.epoch.wrapping_add(1);
            let cap = parallel.saturating_sub(1).max(1);
            self.cap = cap;
            self.sem = Arc::new(Semaphore::new(cap));
            self.free_subagent_slots = if parallel >= 2 {
                (1..parallel).collect()
            } else {
                VecDeque::new()
            };
            self.thread_last_slot.clear();
            self.active = None;
        }
    }
}

#[derive(Default)]
struct SeatGuardTracker {
    slots: HashMap<String, SeatGateState>,
    known_child_threads: HashMap<String, Instant>,
    next_seq: u64,
}

impl SeatGuardTracker {
    fn semaphore(&mut self, seat_id: &str, parallel: usize) -> (Arc<Semaphore>, usize, u64) {
        let state = self
            .slots
            .entry(seat_id.to_string())
            .or_insert_with(|| SeatGateState::new(parallel));
        state.sync_parallel(parallel);
        (state.sem.clone(), state.cap, state.epoch)
    }

    fn record_known_child(&mut self, thread_id: &str) {
        let now = Instant::now();
        self.known_child_threads
            .retain(|_, ts| now.saturating_duration_since(*ts) <= KNOWN_CHILD_THREAD_TTL);
        if self.known_child_threads.len() >= 256 {
            self.known_child_threads.clear();
        }
        self.known_child_threads.insert(thread_id.to_string(), now);
    }

    fn is_known_child(&self, thread_id: &str) -> bool {
        let now = Instant::now();
        self.known_child_threads
            .get(thread_id)
            .is_some_and(|ts| now.saturating_duration_since(*ts) <= KNOWN_CHILD_THREAD_TTL)
    }

    fn in_flight_specialists(&self, brain_seat_id: &str) -> usize {
        let Some(state) = self.slots.get(brain_seat_id) else {
            return 0;
        };
        if state.last_parallel < 2 {
            return 0;
        }
        state.cap.saturating_sub(state.sem.available_permits())
    }

    fn checkout_subagent_slot(
        &mut self,
        seat_id: &str,
        parallel: usize,
        expected_epoch: u64,
        thread_id: Option<&str>,
    ) -> Option<usize> {
        let state = self
            .slots
            .entry(seat_id.to_string())
            .or_insert_with(|| SeatGateState::new(parallel));
        if state.epoch != expected_epoch {
            return None;
        }
        // Prefer the slot this subagent thread last used if currently free (improves KV reuse).
        let picked = if let Some(tid) = thread_id {
            if let Some(&preferred) = state.thread_last_slot.get(tid) {
                if let Some(pos) = state.free_subagent_slots.iter().position(|&s| s == preferred) {
                    state.free_subagent_slots.remove(pos)
                } else {
                    state.free_subagent_slots.pop_front()
                }
            } else {
                state.free_subagent_slots.pop_front()
            }
        } else {
            state.free_subagent_slots.pop_front()
        };
        if let (Some(slot), Some(tid)) = (picked, thread_id) {
            if state.thread_last_slot.len() > 64 {
                state.thread_last_slot.clear();
            }
            state.thread_last_slot.insert(tid.to_string(), slot);
        }
        picked
    }

    fn return_subagent_slot(&mut self, seat_id: &str, expected_epoch: u64, slot: usize) {
        if let Some(state) = self.slots.get_mut(seat_id) {
            if state.epoch == expected_epoch
                && slot > 0
                && slot < state.last_parallel
                && !state.free_subagent_slots.contains(&slot)
            {
                state.free_subagent_slots.push_back(slot);
            }
        }
    }

    fn active_label(&self, seat_id: &str) -> String {
        self.slots
            .get(seat_id)
            .and_then(|s| s.active.as_ref())
            .map(|a| a.label.clone())
            .unwrap_or_else(|| "active-request".to_string())
    }

    fn set_active(&mut self, seat_id: &str, parallel: usize, label: String) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        let state = self
            .slots
            .entry(seat_id.to_string())
            .or_insert_with(|| SeatGateState::new(parallel));
        state.active = Some(ActiveOccupant { seq, label });
        seq
    }

    fn release_active(&mut self, seat_id: &str, seq: u64) {
        if let Some(state) = self.slots.get_mut(seat_id) {
            if state.active.as_ref().is_some_and(|a| a.seq == seq) {
                state.active = None;
            }
        }
    }

    /// Record a subagent thread hitting a 1-slot seat. Returns `Some(distinct_count)`
    /// when `>= 2` distinct subagent threads have hit this seat within the rolling window
    /// and a warning should be emitted.
    fn record_subagent_hit(
        &mut self,
        seat_id: &str,
        parallel: usize,
        thread_key: &str,
        agent_name: Option<&str>,
    ) -> Option<usize> {
        let now = Instant::now();
        let state = self
            .slots
            .entry(seat_id.to_string())
            .or_insert_with(|| SeatGateState::new(parallel));
        state
            .recent_subagents
            .retain(|_, (_, ts)| now.saturating_duration_since(*ts) <= SUBAGENT_THRASH_WINDOW);
        let live_keys: HashSet<String> = state.recent_subagents.keys().cloned().collect();
        state
            .warned_subagent_threads
            .retain(|k| live_keys.contains(k));
        state
            .recent_subagents
            .insert(thread_key.to_string(), (agent_name.map(str::to_string), now));
        let distinct = state.recent_subagents.len();
        if distinct >= 2 {
            let new_thread = !state.warned_subagent_threads.contains(thread_key);
            let cooldown_elapsed = state
                .last_thrash_warn
                .is_none_or(|t| now.saturating_duration_since(t) >= THRASH_WARN_COOLDOWN);
            if new_thread || cooldown_elapsed {
                state.warned_subagent_threads.insert(thread_key.to_string());
                state.last_thrash_warn = Some(now);
                return Some(distinct);
            }
        }
        None
    }
}

enum SeatGuardCleanup {
    SingleSlot {
        tracker: Arc<Mutex<SeatGuardTracker>>,
        seat_id: String,
        seq: u64,
    },
    SpecialistSlot {
        tracker: Arc<Mutex<SeatGuardTracker>>,
        seat_id: String,
        epoch: u64,
        slot: Option<usize>,
    },
}

struct InFlightSeatGuard {
    _permit: OwnedSemaphorePermit,
    cleanup: SeatGuardCleanup,
}

impl Drop for InFlightSeatGuard {
    fn drop(&mut self) {
        match &self.cleanup {
            SeatGuardCleanup::SingleSlot {
                tracker,
                seat_id,
                seq,
            } => {
                if let Ok(mut g) = tracker.lock() {
                    g.release_active(seat_id, *seq);
                }
            }
            SeatGuardCleanup::SpecialistSlot {
                tracker,
                seat_id,
                epoch,
                slot: Some(slot_id),
            } => {
                if let Ok(mut g) = tracker.lock() {
                    g.return_subagent_slot(seat_id, *epoch, *slot_id);
                }
            }
            SeatGuardCleanup::SpecialistSlot { slot: None, .. } => {}
        }
    }
}

#[derive(Clone)]
struct RouterState {
    seats: Arc<RwLock<Vec<SeatTarget>>>,
    swarm_mode: Arc<RwLock<SwarmMode>>,
    workspace_root: Arc<RwLock<Option<std::path::PathBuf>>>,
    mcp_config: Arc<RwLock<crate::mcp_fs::McpToolsConfig>>,
    notice_cb: Arc<RwLock<Option<RouterNoticeCallback>>>,
    guard_tracker: Arc<Mutex<SeatGuardTracker>>,
    in_flight_requests: Arc<AtomicUsize>,
    auth_token: String,
    client: reqwest::Client,
}

impl RouterState {
    fn emit_notice(&self, notice: RouterNotice) {
        let cb = self.notice_cb.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(notice);
        }
    }
}

pub struct SeatRouterHandle {
    port: u16,
    auth_token: String,
    seats: Arc<RwLock<Vec<SeatTarget>>>,
    swarm_mode: Arc<RwLock<SwarmMode>>,
    workspace_root: Arc<RwLock<Option<std::path::PathBuf>>>,
    mcp_config: Arc<RwLock<crate::mcp_fs::McpToolsConfig>>,
    notice_cb: Arc<RwLock<Option<RouterNoticeCallback>>>,
    in_flight_requests: Arc<AtomicUsize>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
}

struct InFlightRequestCounter(Arc<AtomicUsize>);

impl InFlightRequestCounter {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for InFlightRequestCounter {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn is_authorized_bearer(headers: &HeaderMap, expected: &str) -> bool {
    if expected.is_empty() {
        return true;
    }
    let Some(raw) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(token) = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")) else {
        return false;
    };
    let a = token.trim().as_bytes();
    let b = expected.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

async fn require_router_auth(
    State(state): State<RouterState>,
    req: Request,
    next: Next,
) -> Response {
    if !is_authorized_bearer(req.headers(), &state.auth_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(req).await
}

impl SeatRouterHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    pub fn update_seats(&self, seats: Vec<SeatTarget>) {
        if let Ok(mut guard) = self.seats.write() {
            *guard = seats;
        }
    }

    pub fn set_workspace_root(&self, root: std::path::PathBuf) {
        if let Ok(mut guard) = self.workspace_root.write() {
            *guard = Some(root);
        }
    }

    pub fn set_mcp_config(&self, cfg: crate::mcp_fs::McpToolsConfig) {
        if let Ok(mut guard) = self.mcp_config.write() {
            *guard = cfg;
        }
    }

    pub fn set_notice_callback(&self, cb: RouterNoticeCallback) {
        if let Ok(mut guard) = self.notice_cb.write() {
            *guard = Some(cb);
        }
    }

    pub fn set_swarm_mode(&self, mode: SwarmMode) {
        if let Ok(mut guard) = self.swarm_mode.write() {
            *guard = mode;
        }
    }

    pub fn swarm_mode(&self) -> SwarmMode {
        self.swarm_mode
            .read()
            .map(|g| *g)
            .unwrap_or_default()
    }

    pub fn in_flight_requests(&self) -> usize {
        self.in_flight_requests.load(Ordering::SeqCst)
    }

    pub fn resolve(&self, requested_model: &str) -> Option<SeatTarget> {
        let guard = self.seats.read().ok()?;
        resolve_seat(&guard, requested_model)
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.shutdown_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(());
            }
        }
    }
}

pub fn resolve_seat(seats: &[SeatTarget], requested_model: &str) -> Option<SeatTarget> {
    if seats.is_empty() {
        return None;
    }
    let req = requested_model.trim();
    if req.is_empty() || req.eq_ignore_ascii_case("default") {
        return seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("brain"))
            .or_else(|| seats.first())
            .cloned();
    }

    if req.eq_ignore_ascii_case("seat:worker") {
        return seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("worker"))
            .or_else(|| seats.first())
            .cloned();
    }

    if req.eq_ignore_ascii_case("seat:brain") {
        return seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("brain"))
            .or_else(|| seats.first())
            .cloned();
    }

    if let Some(found) = seats.iter().find(|s| s.seat_id.eq_ignore_ascii_case(req)) {
        return Some(found.clone());
    }

    if let Some(stripped) = req.strip_prefix("seat:").or_else(|| req.strip_prefix("SEAT:")) {
        if let Some(found) = seats.iter().find(|s| s.alias.eq_ignore_ascii_case(stripped)) {
            return Some(found.clone());
        }
    }

    if let Some(found) = seats.iter().find(|s| s.alias.eq_ignore_ascii_case(req)) {
        return Some(found.clone());
    }

    None
}

fn header_non_empty(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn extract_request_meta(headers: &HeaderMap, body: &Value) -> RequestMeta {
    let mut meta = RequestMeta::default();
    if let Some(raw_meta) = header_non_empty(headers, "x-codex-turn-metadata") {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw_meta) {
            let pick = |k: &str| {
                map.get(k)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            meta.thread_id = pick("thread_id");
            meta.parent_thread_id = pick("parent_thread_id");
            meta.agent_name = pick("agent_name");
            meta.subagent_kind = pick("subagent_kind");
            meta.thread_source = pick("thread_source");
            meta.history_init = pick("history_initialization");
            meta.request_kind = pick("request_kind");
            meta.forked_from_thread_id = pick("forked_from_thread_id");
        }
    }
    if let Some(tid) = header_non_empty(headers, "thread-id") {
        meta.thread_id = Some(tid);
    }
    if meta.thread_id.is_none() {
        meta.thread_id = body
            .get("prompt_cache_key")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    if let Some(parent) = header_non_empty(headers, "x-codex-parent-thread-id") {
        meta.parent_thread_id = Some(parent);
    }
    if let Some(sub) = header_non_empty(headers, "x-openai-subagent") {
        meta.subagent_header = Some(sub);
    }
    meta
}

/// Resolve the target seat for a `/v1/responses` request according to the active
/// `SwarmMode`, automatically rerouting spawned collaboration subagents off BRAIN
/// onto a live WORKER seat when the mode or BRAIN slot count requires it (while
/// preserving vision compatibility and full-history forks).
pub fn resolve_seat_for_request(
    seats: &[SeatTarget],
    requested_model: &str,
    meta: &RequestMeta,
    has_image: bool,
    swarm_mode: SwarmMode,
) -> Option<SeatResolution> {
    let initial = resolve_seat(seats, requested_model)?;
    let explicit_brain = requested_model.trim().eq_ignore_ascii_case("seat:brain");
    if meta.is_child_owned()
        && !meta.is_forked_history()
        && initial.role.eq_ignore_ascii_case("brain")
    {
        let should_reroute = match swarm_mode {
            SwarmMode::WorkerPool => !explicit_brain,
            SwarmMode::Tiered => !(explicit_brain && initial.parallel >= 2),
            SwarmMode::BrainFirst => false,
        };
        if should_reroute {
            if let Some(worker) = seats
                .iter()
                .find(|s| s.role.eq_ignore_ascii_case("worker") && (!has_image || s.vision))
            {
                if worker.seat_id != initial.seat_id {
                    return Some(SeatResolution {
                        seat: worker.clone(),
                        rerouted_from: Some(initial),
                    });
                }
            }
        }
    }
    Some(SeatResolution {
        seat: initial,
        rerouted_from: None,
    })
}

pub async fn start_seat_router() -> Result<SeatRouterHandle, String> {
    start_seat_router_with_read_timeout(DEFAULT_UPSTREAM_READ_TIMEOUT).await
}

async fn start_seat_router_with_read_timeout(
    read_timeout: Duration,
) -> Result<SeatRouterHandle, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("seat router bind: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("seat router local_addr: {e}"))?
        .port();

    let seats = Arc::new(RwLock::new(Vec::new()));
    let swarm_mode = Arc::new(RwLock::new(SwarmMode::default()));
    let workspace_root: Arc<RwLock<Option<std::path::PathBuf>>> = Arc::new(RwLock::new(None));
    let mcp_config = Arc::new(RwLock::new(crate::mcp_fs::McpToolsConfig::default()));
    let notice_cb: Arc<RwLock<Option<RouterNoticeCallback>>> = Arc::new(RwLock::new(None));
    let guard_tracker = Arc::new(Mutex::new(SeatGuardTracker::default()));
    let in_flight_requests = Arc::new(AtomicUsize::new(0));
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(read_timeout)
        .build()
        .map_err(|e| format!("seat router http client: {e}"))?;

    let auth_token = generate_session_token();
    let state = RouterState {
        seats: seats.clone(),
        swarm_mode: swarm_mode.clone(),
        workspace_root: workspace_root.clone(),
        mcp_config: mcp_config.clone(),
        notice_cb: notice_cb.clone(),
        guard_tracker,
        in_flight_requests: in_flight_requests.clone(),
        auth_token: auth_token.clone(),
        client,
    };

    let app = Router::new()
        .route("/v1/models", get(handle_models))
        .route("/v1/responses", post(handle_responses))
        .route("/mcp", post(handle_mcp_route))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_router_auth,
        ))
        .layer(DefaultBodyLimit::disable())
        .with_state(state);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    Ok(SeatRouterHandle {
        port,
        auth_token,
        seats,
        swarm_mode,
        workspace_root,
        mcp_config,
        notice_cb,
        in_flight_requests,
        shutdown_tx: Mutex::new(Some(shutdown_tx)),
    })
}

#[derive(Clone)]
struct LoopbackMcpState {
    workspace_root: Arc<RwLock<Option<std::path::PathBuf>>>,
    mcp_config: Arc<RwLock<crate::mcp_fs::McpToolsConfig>>,
    auth_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoopbackMcpConfigPatch {
    workspace_root: Option<String>,
    mcp_fs: Option<bool>,
    mcp_win: Option<bool>,
    mcp_net: Option<bool>,
    mcp_web: Option<bool>,
    elevated: Option<bool>,
    read_only: Option<bool>,
    brave_api_key: Option<String>,
}

async fn loopback_mcp_handle(
    State(state): State<LoopbackMcpState>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Response {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let root = state.workspace_root.read().ok().and_then(|g| g.clone());
    let cfg = state.mcp_config.read().map(|g| g.clone()).unwrap_or_default();
    crate::mcp_fs::handle_mcp_with_config(req, root, cfg).await
}

async fn loopback_mcp_config(
    State(state): State<LoopbackMcpState>,
    headers: HeaderMap,
    Json(patch): Json<LoopbackMcpConfigPatch>,
) -> StatusCode {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED;
    }
    if let Some(root) = patch.workspace_root {
        if !root.trim().is_empty() {
            if let Ok(mut g) = state.workspace_root.write() {
                *g = Some(std::path::PathBuf::from(&root));
            }
        }
    }
    if patch.mcp_fs.is_some()
        || patch.mcp_win.is_some()
        || patch.mcp_net.is_some()
        || patch.mcp_web.is_some()
        || patch.elevated.is_some()
        || patch.read_only.is_some()
        || patch.brave_api_key.is_some()
    {
        if let Ok(mut g) = state.mcp_config.write() {
            if let Some(fs) = patch.mcp_fs {
                g.fs = fs;
            }
            if let Some(win) = patch.mcp_win {
                g.win = win;
            }
            if let Some(net) = patch.mcp_net {
                g.net = net;
            }
            if let Some(web) = patch.mcp_web {
                g.web = web;
            }
            if let Some(el) = patch.elevated {
                g.elevated = el;
            }
            if let Some(ro) = patch.read_only {
                g.read_only = ro;
            }
            if let Some(key) = patch.brave_api_key {
                g.brave_api_key = if key.trim().is_empty() { None } else { Some(key) };
            }
        }
    }
    StatusCode::NO_CONTENT
}

async fn loopback_mcp_shutdown(
    State(state): State<LoopbackMcpState>,
    headers: HeaderMap,
) -> StatusCode {
    if !is_authorized_bearer(&headers, &state.auth_token) {
        return StatusCode::UNAUTHORIZED;
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        std::process::exit(0);
    });
    StatusCode::NO_CONTENT
}

/// Serve the authenticated MCP endpoint on `127.0.0.1:<port>` (used by elevated REL MCP sidecar).
pub async fn serve_mcp_loopback(
    port: u16,
    auth_token: String,
    default_root: Option<std::path::PathBuf>,
) -> Result<(), String> {
    let state = LoopbackMcpState {
        workspace_root: Arc::new(RwLock::new(default_root)),
        mcp_config: Arc::new(RwLock::new(crate::mcp_fs::McpToolsConfig::default())),
        auth_token,
    };
    let app = Router::new()
        .route("/health", get(|| async { StatusCode::OK }))
        .route("/mcp", post(loopback_mcp_handle))
        .route("/_config", post(loopback_mcp_config))
        .route("/_shutdown", post(loopback_mcp_shutdown))
        .with_state(state);

    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("mcp loopback bind {addr}: {e}"))?;
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("mcp loopback serve: {e}"))
}

async fn handle_mcp_route(
    State(state): State<RouterState>,
    Json(req): Json<Value>,
) -> Response {
    let default_root = state.workspace_root.read().ok().and_then(|g| g.clone());
    let mcp_cfg = state
        .mcp_config
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    crate::mcp_fs::handle_mcp_with_config(req, default_root, mcp_cfg).await
}

async fn handle_models(State(state): State<RouterState>) -> Json<Value> {
    let list: Vec<Value> = state
        .seats
        .read()
        .map(|s| {
            s.iter()
                .map(|seat| {
                    json!({
                        "id": seat.seat_id,
                        "object": "model",
                        "owned_by": "blackwell-ops",
                        "alias": seat.alias,
                        "role": seat.role,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Json(json!({
        "object": "list",
        "data": list,
    }))
}

fn value_has_image(v: &Value) -> bool {
    match v {
        Value::Array(arr) => arr.iter().any(value_has_image),
        Value::Object(map) => {
            if let Some(t) = map.get("type").and_then(|x| x.as_str()) {
                if matches!(t, "input_image" | "image" | "image_url") {
                    return true;
                }
            }
            map.values().any(value_has_image)
        }
        _ => false,
    }
}

pub fn request_contains_image(body: &Value) -> bool {
    body.get("input").is_some_and(value_has_image)
}

fn normalize_user_content_parts(obj: &mut serde_json::Map<String, Value>) {
    let is_user = obj
        .get("role")
        .and_then(|r| r.as_str())
        .is_some_and(|r| r.eq_ignore_ascii_case("user"));
    if !is_user {
        return;
    }
    if let Some(parts) = obj.get_mut("content").and_then(|c| c.as_array_mut()) {
        let mut out: Vec<Value> = Vec::with_capacity(parts.len());
        for part in parts.drain(..) {
            let Some(p_obj) = part.as_object() else {
                continue;
            };
            let p_type = p_obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if matches!(p_type, "input_image" | "input_file") {
                out.push(part);
                continue;
            }
            let text_val = p_obj
                .get("text")
                .or_else(|| p_obj.get("encrypted_content"))
                .or_else(|| p_obj.get("refusal"))
                .or_else(|| p_obj.get("summary"))
                .or_else(|| p_obj.get("message"))
                .or_else(|| p_obj.get("content"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(t) = text_val {
                out.push(json!({ "type": "input_text", "text": t }));
            }
        }
        if out.is_empty() {
            obj.insert("content".to_string(), Value::String(String::new()));
        } else {
            *parts = out;
        }
    }
}

fn strip_role_block(roles_text: &str, role_name: &str) -> String {
    let prefix = format!("{role_name}: {{");
    let mut out: Vec<&str> = Vec::new();
    let mut depth: i32 = 0;
    let mut skipping = false;
    for line in roles_text.lines() {
        let trimmed = line.trim_start();
        if !skipping && trimmed.starts_with(&prefix) {
            skipping = true;
            depth = trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
            if depth <= 0 {
                skipping = false;
            }
            continue;
        }
        if skipping {
            depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
            if depth <= 0 {
                skipping = false;
            }
            continue;
        }
        out.push(line);
    }
    out.join("\n")
}

fn sanitize_spawn_agent_tool_schema(tool: &mut Value, policy: SeatPolicy) {
    let is_spawn = tool
        .get("name")
        .and_then(|v| v.as_str())
        .is_some_and(|n| n == "spawn_agent");
    if !is_spawn {
        return;
    }

    let spec_slots = policy.spec_slots();
    let can_use_brain_spec = policy.can_use_brain_spec();
    let has_worker_seat = policy.has_worker_seat;

    if let Some(desc_val) = tool.get_mut("description") {
        if let Some(raw) = desc_val.as_str() {
            let mut updated = raw.to_string();
            // Strip upstream OpenAI cloud model list (e.g. gpt-6.2-sol) that does not exist locally.
            if updated.contains("Available model overrides") {
                if let Some(pos) = updated.find("Spawns an agent") {
                    updated = updated[pos..].to_string();
                }
            }
            let routing_note: Option<String> = match policy.mode {
                SwarmMode::WorkerPool if has_worker_seat => Some(
                    "Blackwell Ops routing (Workers Only): parallel subtasks run on the WORKER seat (`seat:worker`) with `agent_type: \"worker\"` and `fork_turns: \"none\"` (applied automatically when omitted). Always write a self-contained task description in `message`."
                        .to_string(),
                ),
                SwarmMode::Tiered if can_use_brain_spec && has_worker_seat => Some(format!(
                    "Blackwell Ops routing (Tiered): use `agent_type: \"worker\"` or `\"explorer\"` (`seat:worker`, default when omitted) for parallel exploration, tests, and mechanical edits; use `agent_type: \"specialist\"` (`seat:brain`, up to {spec_slots} concurrent slot(s) with 1 slot reserved for root) for hard debugging, tricky refactors, or adversarial review. Always pass `fork_turns: \"none\"` with a self-contained `message`."
                )),
                SwarmMode::Tiered if has_worker_seat => Some(
                    "Blackwell Ops routing (Tiered — 1-slot BRAIN active): subtasks run on WORKER (`agent_type: \"worker\"`, `fork_turns: \"none\"`) to protect BRAIN slot 0. Always write a self-contained task description in `message`."
                        .to_string(),
                ),
                SwarmMode::BrainFirst => {
                    let slot_note = if can_use_brain_spec {
                        format!("up to {spec_slots} concurrent slot(s), 1 slot reserved for root")
                    } else {
                        "serialized on 1-slot BRAIN".to_string()
                    };
                    let worker_hint = if has_worker_seat {
                        " Use `agent_type: \"explorer\"` or `\"worker\"` (`seat:worker`) for cheap codebase searches and simple grunt work."
                    } else {
                        ""
                    };
                    Some(format!(
                        "Blackwell Ops routing (Brain First): subtasks default to `agent_type: \"specialist\"` (`seat:brain`, {slot_note}) with `fork_turns: \"none\"`.{worker_hint} Always write a self-contained task description in `message`."
                    ))
                }
                _ => None,
            };
            if let Some(note) = routing_note {
                if let Some(pos) = updated.find("Note that passing `fork_turns=\"none\"`") {
                    updated.truncate(pos);
                    updated = updated.trim_end().to_string();
                    updated.push_str("\n\n");
                    updated.push_str(&note);
                } else if !updated.contains("Blackwell Ops routing") {
                    updated = updated.trim_end().to_string();
                    updated.push_str("\n\n");
                    updated.push_str(&note);
                }
            }
            *desc_val = Value::String(updated);
        }
    }

    if let Some(props) = tool
        .get_mut("parameters")
        .and_then(|p| p.get_mut("properties"))
        .and_then(|p| p.as_object_mut())
    {
        if let Some(model_desc) = props
            .get_mut("model")
            .and_then(|m| m.get_mut("description"))
        {
            *model_desc = Value::String(match policy.mode {
                SwarmMode::WorkerPool if has_worker_seat => {
                    "Optional local seat override (e.g. \"seat:worker\" or \"seat:brain\"). Omit to use the agent role's configured seat (seat:worker).".to_string()
                }
                SwarmMode::Tiered if has_worker_seat => {
                    "Optional local seat override (\"seat:worker\" or \"seat:brain\"). Prefer selecting agent_type (\"worker\"/\"explorer\" vs \"specialist\") instead.".to_string()
                }
                SwarmMode::BrainFirst => {
                    "Optional local seat override (\"seat:brain\" or \"seat:worker\"). Prefer selecting agent_type (\"specialist\" vs \"explorer\"/\"worker\") instead.".to_string()
                }
                _ => "Optional local seat override (e.g. \"seat:0\"). Omit to inherit the active local seat.".to_string(),
            });
        }
        if let Some(ft_obj) = props.get_mut("fork_turns").and_then(|f| f.as_object_mut()) {
            ft_obj.insert(
                "description".to_string(),
                Value::String(
                    "Parent history to inherit. Always \"none\" on Blackwell Ops — full-history forks (\"all\") are disabled locally to avoid cold-prefilling root KV on BRAIN. Always pass a self-contained task brief in message."
                        .to_string(),
                ),
            );
            if ft_obj.contains_key("enum") {
                ft_obj.insert("enum".to_string(), json!(["none"]));
            }
        }
        if has_worker_seat || policy.mode == SwarmMode::BrainFirst {
            if let Some(at_desc) = props
                .get_mut("agent_type")
                .and_then(|a| a.get_mut("description"))
            {
                let mut suffix = at_desc
                    .as_str()
                    .and_then(|s| s.find("\nAvailable roles:").map(|idx| s[idx..].to_string()))
                    .unwrap_or_default();
                if policy.hide_specialist() && !suffix.is_empty() {
                    suffix = strip_role_block(&suffix, "specialist");
                }
                let lead = match policy.mode {
                    SwarmMode::WorkerPool => {
                        "Agent role for the new agent. Defaults to \"worker\" (runs on parallel seat:worker) on Blackwell Ops."
                    }
                    SwarmMode::Tiered if can_use_brain_spec => {
                        "Agent role for the new agent. Defaults to \"worker\" (seat:worker) for parallel subtasks; pass \"specialist\" (seat:brain) for complex reasoning, debugging, or review."
                    }
                    SwarmMode::Tiered => {
                        "Agent role for the new agent. Defaults to \"worker\" (runs on parallel seat:worker; BRAIN has 1 slot reserved for root)."
                    }
                    SwarmMode::BrainFirst => {
                        "Agent role for the new agent. Defaults to \"specialist\" (seat:brain, 1 slot reserved for root); pass \"explorer\" or \"worker\" for cheap searches on seat:worker."
                    }
                };
                *at_desc = Value::String(format!("{lead}{suffix}"));
            }
        }
    }
}

fn sanitize_shell_tool_schema(tool: &mut Value, ns_map: &HashMap<String, String>) {
    let is_shell = tool
        .get("name")
        .and_then(|v| v.as_str())
        .is_some_and(|n| n == "exec_command" || n == "shell_command");
    if !is_shell {
        return;
    }
    let has_fs_mcp = ns_map.contains_key("read_file")
        || ns_map.contains_key("find_files")
        || ns_map.contains_key("grep_search");
    if !has_fs_mcp {
        return;
    }
    let batch_hint = if ns_map.contains_key("win_run_batch") {
        " For running 1-12 independent CLI commands (e.g. cargo check + git status) in parallel without PowerShell startup tax or pipe hangs, prefer `win_run_batch`."
    } else {
        ""
    };
    let banner = format!(
        "BLACKWELL OPS RULE (MANDATORY): Spawning PowerShell costs ~670ms per call. NEVER use this shell tool for reading files (`Get-Content`/`gc`/`cat`/`type`), listing directories (`Get-ChildItem`/`gci`/`ls`/`dir`), or text search (`Select-String`/`rg`/`grep`). ALWAYS use the 15ms native Rust Blackwell MCP tools instead: `read_file`, `find_files`, `grep_search`, `code_outline`, or `fs_batch` (parallel multi-file reads/searches in 1 call).{batch_hint} Reserve this shell tool strictly for builds, tests, git, or commands genuinely requiring a shell."
    );
    if let Some(obj) = tool.as_object_mut() {
        let existing = obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !existing.contains("BLACKWELL OPS RULE (MANDATORY)") {
            let merged = if existing.trim().is_empty() {
                banner
            } else {
                format!("{banner}\n\n{existing}")
            };
            obj.insert("description".to_string(), Value::String(merged));
        }
    }
}

pub struct NormalizedResponsesInput {
    pub ns_map: HashMap<String, String>,
    pub has_spawn_agent_tool: bool,
}

/// Rewrite any non-initial `system` / `developer` message in `input[]` to `user`
/// so strict Jinja chat templates ("System message must be at the beginning")
/// never throw HTTP 500 on mid-conversation developer/environment injections,
/// flatten `type: "namespace"` tool groups (e.g. `collaboration` with
/// `spawn_agent`, `wait_agent`, etc.) into top-level `function` tools that
/// `llama-server` understands, and sanitize `spawn_agent`'s tool schema for
/// local Blackwell Ops seats and the active `SeatPolicy`.
pub fn normalize_responses_input(
    body: &mut Value,
    policy: SeatPolicy,
) -> NormalizedResponsesInput {
    let mut ns_map = HashMap::new();
    let mut has_spawn_agent_tool = false;
    if let Some(items) = body.get_mut("input").and_then(|v| v.as_array_mut()) {
        let mut sanitized: Vec<Value> = Vec::with_capacity(items.len());
        for (idx, mut item) in items.drain(..).enumerate() {
            if let Some(obj) = item.as_object_mut() {
                obj.remove("namespace");

                if !obj.contains_key("type") {
                    if obj.contains_key("role") {
                        obj.insert("type".to_string(), Value::String("message".to_string()));
                    } else if obj.contains_key("call_id") && obj.contains_key("output") {
                        obj.insert(
                            "type".to_string(),
                            Value::String("function_call_output".to_string()),
                        );
                    } else if obj.contains_key("call_id") && obj.contains_key("arguments") {
                        obj.insert("type".to_string(), Value::String("function_call".to_string()));
                    }
                }

                let item_type = obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if !matches!(
                    item_type,
                    "message" | "function_call" | "function_call_output" | "reasoning"
                ) {
                    let payload = obj
                        .get("content")
                        .or_else(|| obj.get("text"))
                        .or_else(|| obj.get("message"))
                        .or_else(|| obj.get("summary"))
                        .cloned();
                    let has_payload = match &payload {
                        Some(Value::String(s)) => !s.trim().is_empty(),
                        Some(Value::Array(a)) => !a.is_empty(),
                        _ => false,
                    };
                    if has_payload {
                        if item_type != "agent_message" {
                            log::debug!(
                                "[seat-router] Converting custom input item type='{item_type}' to user message"
                            );
                        }
                        let content_val = match payload.unwrap() {
                            Value::String(s) => Value::String(s),
                            Value::Array(a) => Value::Array(a),
                            other => Value::String(other.to_string()),
                        };
                        let mut msg = json!({
                            "type": "message",
                            "role": "user",
                            "content": content_val,
                        });
                        if let Some(m_obj) = msg.as_object_mut() {
                            normalize_user_content_parts(m_obj);
                        }
                        sanitized.push(msg);
                    } else {
                        log::debug!("[seat-router] Dropping empty unsupported input item type='{item_type}'");
                    }
                    continue;
                }

                if idx > 0 {
                    let is_sys = obj
                        .get("role")
                        .and_then(|r| r.as_str())
                        .is_some_and(|r| {
                            r.eq_ignore_ascii_case("system")
                                || r.eq_ignore_ascii_case("developer")
                        });
                    if is_sys {
                        obj.insert("role".to_string(), Value::String("user".to_string()));
                    }
                }
                normalize_user_content_parts(obj);
            }
            sanitized.push(item);
        }
        *items = sanitized;
    }

    if let Some(tools) = body.get_mut("tools").and_then(|v| v.as_array_mut()) {
        let mut flat: Vec<Value> = Vec::with_capacity(tools.len() + 6);
        for mut tool in tools.drain(..) {
            let t_type = tool.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if t_type == "namespace" {
                let ns_name = tool
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(inner) = tool.get("tools").and_then(|v| v.as_array()) {
                    for item in inner {
                        let mut cloned = item.clone();
                        if let Some(fn_name) = cloned.get("name").and_then(|v| v.as_str()) {
                            if !ns_name.is_empty() {
                                ns_map.insert(fn_name.to_string(), ns_name.clone());
                            }
                            if fn_name == "spawn_agent" {
                                has_spawn_agent_tool = true;
                            }
                        }
                        sanitize_spawn_agent_tool_schema(&mut cloned, policy);
                        flat.push(cloned);
                    }
                }
            } else if t_type == "web_search" {
                continue;
            } else {
                if tool.get("name").and_then(|v| v.as_str()) == Some("spawn_agent") {
                    has_spawn_agent_tool = true;
                }
                sanitize_spawn_agent_tool_schema(&mut tool, policy);
                flat.push(tool);
            }
        }
        for tool in &mut flat {
            sanitize_shell_tool_schema(tool, &ns_map);
        }
        *tools = flat;
    }
    NormalizedResponsesInput {
        ns_map,
        has_spawn_agent_tool,
    }
}

fn canonical_effort_rank(raw: &str) -> Option<(&'static str, u8)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => Some(("none", 0)),
        "minimal" => Some(("minimal", 1)),
        "low" => Some(("low", 2)),
        "medium" => Some(("medium", 3)),
        "high" => Some(("high", 4)),
        "xhigh" => Some(("xhigh", 5)),
        "max" => Some(("max", 6)),
        _ => None,
    }
}

fn canonical_supported_efforts(raw: &[String]) -> Vec<(&'static str, u8)> {
    let mut out = Vec::new();
    for item in raw {
        if let Some(pair) = canonical_effort_rank(item) {
            if !out.iter().any(|(name, _)| *name == pair.0) {
                out.push(pair);
            }
        }
    }
    out
}

fn default_effort_for_levels(raw: &[String]) -> Option<&'static str> {
    let supported = canonical_supported_efforts(raw);
    if supported.is_empty() {
        return None;
    }
    const PREF: [&str; 7] = ["medium", "low", "high", "minimal", "xhigh", "max", "none"];
    PREF.iter()
        .find_map(|p| supported.iter().find(|(n, _)| n == p).map(|(n, _)| *n))
        .or_else(|| Some(supported[0].0))
}

/// Clamps a requested reasoning effort to a level guaranteed to be supported by
/// the target seat (exact match -> highest supported <= requested -> lowest supported > requested).
pub fn clamp_effort_for_levels(requested: &str, raw: &[String]) -> Option<&'static str> {
    let supported = canonical_supported_efforts(raw);
    if supported.is_empty() {
        return None;
    }
    let Some((req_name, req_rank)) = canonical_effort_rank(requested) else {
        return default_effort_for_levels(raw);
    };
    if supported.iter().any(|(n, _)| *n == req_name) {
        return Some(req_name);
    }
    if let Some((best, _)) = supported
        .iter()
        .filter(|(_, r)| *r <= req_rank)
        .max_by_key(|(_, r)| *r)
    {
        return Some(*best);
    }
    supported
        .iter()
        .min_by_key(|(_, r)| *r)
        .map(|(n, _)| *n)
}

fn seats_have_incompatible_efforts(source_levels: &[String], target_levels: &[String]) -> bool {
    let target = canonical_supported_efforts(target_levels);
    if target.is_empty() {
        return false;
    }
    let source = canonical_supported_efforts(source_levels);
    if source.is_empty() {
        return false;
    }
    source
        .iter()
        .any(|(s_name, _)| !target.iter().any(|(t_name, _)| t_name == s_name))
}

fn non_empty_str_field(map: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedSpawnArgs {
    pub arguments: String,
    pub reason: String,
    pub target_seat_id: Option<String>,
}

/// Normalize a `spawn_agent` tool-call JSON `arguments` string according to the
/// active `SeatPolicy` and live seat pool so a forgetful orchestrator cannot
/// trigger Codex's full-history fork trap (`fork_turns: "all"`), crash Codex by
/// mixing `agent_type`/`model` with `fork_turns: "all"`, pass cloud model IDs,
/// or oversubscribe `BrainFirst` specialist slots when a WORKER pool is live.
pub fn normalize_spawn_agent_arguments(
    args_str: &str,
    seats: &[SeatTarget],
    policy: SeatPolicy,
    spill_default_to_worker: bool,
) -> Option<NormalizedSpawnArgs> {
    normalize_spawn_agent_arguments_for_source(
        args_str,
        seats,
        policy,
        spill_default_to_worker,
        None,
    )
}

/// Full `spawn_agent` normalizer that also accounts for the parent seat's
/// `reasoning_levels`:
/// - Treats `agent_type = "default"` as unset so Codex never inherits root's `seat:0`.
/// - Injects explicit `model` whenever `reasoning_effort` is passed without `model`
///   (works around Codex validating `reasoning_effort` against parent's `seat:0` before
///   loading `agents/worker.toml`).
/// - Clamps `reasoning_effort` to the target seat's supported levels.
/// - When `reasoning_effort` is omitted and the parent seat supports efforts unsupported
///   by the target seat (e.g. BRAIN `xhigh` -> WORKER without `xhigh`), pins `model` +
///   target default `reasoning_effort` so parent turn effort cannot fail the spawn.
pub fn normalize_spawn_agent_arguments_for_source(
    args_str: &str,
    seats: &[SeatTarget],
    policy: SeatPolicy,
    spill_default_to_worker: bool,
    source_seat_id: Option<&str>,
) -> Option<NormalizedSpawnArgs> {
    let trimmed = args_str.trim();
    if trimmed.is_empty() {
        return None;
    }
    let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(trimmed) else {
        return None;
    };

    let mut fork_turns = non_empty_str_field(&map, "fork_turns").map(|s| s.to_ascii_lowercase());
    let raw_agent_type = non_empty_str_field(&map, "agent_type");
    let had_default_role = raw_agent_type
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case("default"));
    let mut agent_type = if had_default_role {
        map.remove("agent_type");
        None
    } else {
        raw_agent_type
    };
    let mut model = non_empty_str_field(&map, "model");
    let reasoning_effort = non_empty_str_field(&map, "reasoning_effort");
    let mut reasons: Vec<&'static str> = Vec::new();
    if had_default_role {
        reasons.push("replaced agent_type=default with explicit local seat role");
    }

    if let Some(ref m) = model {
        if !seats.is_empty() && resolve_seat(seats, m).is_none() {
            map.remove("model");
            model = None;
            reasons.push("dropped unknown model override");
        }
    }

    let is_specialist = agent_type
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case("specialist"));
    if is_specialist && policy.hide_specialist() {
        map.insert("agent_type".to_string(), Value::String("worker".to_string()));
        agent_type = Some("worker".to_string());
        reasons.push(if policy.mode == SwarmMode::WorkerPool {
            "redirected specialist to worker in worker_pool mode"
        } else {
            "redirected specialist to worker (BRAIN has 1 slot)"
        });
    }

    let had_fork_none = fork_turns.as_deref() == Some("none");
    let had_non_none_fork = fork_turns.is_some() && !had_fork_none;
    if model.is_none() {
        match policy.mode {
            SwarmMode::WorkerPool | SwarmMode::Tiered if policy.has_worker_seat => {
                if !had_fork_none {
                    map.insert("fork_turns".to_string(), Value::String("none".to_string()));
                    fork_turns = Some("none".to_string());
                }
                if agent_type.is_none() {
                    map.insert("agent_type".to_string(), Value::String("worker".to_string()));
                    agent_type = Some("worker".to_string());
                    reasons.push(if had_non_none_fork {
                        "forced fork_turns=none and defaulted spawn_agent to agent_type=worker"
                    } else if had_fork_none {
                        "defaulted spawn_agent to agent_type=worker"
                    } else {
                        "defaulted spawn_agent to agent_type=worker, fork_turns=none"
                    });
                } else if !had_fork_none {
                    reasons.push(if had_non_none_fork {
                        "forced spawn_agent fork_turns=none"
                    } else {
                        "defaulted spawn_agent fork_turns=none"
                    });
                }
            }
            SwarmMode::BrainFirst => {
                if !had_fork_none {
                    map.insert("fork_turns".to_string(), Value::String("none".to_string()));
                    fork_turns = Some("none".to_string());
                }
                if agent_type.is_none() {
                    if spill_default_to_worker && policy.has_worker_seat {
                        map.insert("agent_type".to_string(), Value::String("worker".to_string()));
                        agent_type = Some("worker".to_string());
                        reasons.push(if had_non_none_fork {
                            "forced fork_turns=none and spilled default spawn_agent to worker (BRAIN specialist slots full)"
                        } else if had_fork_none {
                            "spilled default spawn_agent to worker (BRAIN specialist slots full)"
                        } else {
                            "spilled default spawn_agent to worker (BRAIN specialist slots full), fork_turns=none"
                        });
                    } else {
                        map.insert(
                            "agent_type".to_string(),
                            Value::String("specialist".to_string()),
                        );
                        agent_type = Some("specialist".to_string());
                        reasons.push(if had_non_none_fork {
                            "forced fork_turns=none and defaulted spawn_agent to agent_type=specialist"
                        } else if had_fork_none {
                            "defaulted spawn_agent to agent_type=specialist"
                        } else {
                            "defaulted spawn_agent to agent_type=specialist, fork_turns=none"
                        });
                    }
                } else if !had_fork_none {
                    reasons.push(if had_non_none_fork {
                        "forced spawn_agent fork_turns=none"
                    } else {
                        "defaulted spawn_agent fork_turns=none"
                    });
                }
            }
            _ => {
                if !had_fork_none {
                    map.insert("fork_turns".to_string(), Value::String("none".to_string()));
                    fork_turns = Some("none".to_string());
                    reasons.push(if had_non_none_fork {
                        "forced spawn_agent fork_turns=none"
                    } else {
                        "defaulted spawn_agent fork_turns=none"
                    });
                }
            }
        }
    }

    if (agent_type.is_some() || model.is_some()) && fork_turns.as_deref() != Some("none") {
        map.insert("fork_turns".to_string(), Value::String("none".to_string()));
        reasons.push("set fork_turns=none for explicit agent_type/model override");
    }

    let target_seat_id = if let Some(ref m) = model {
        resolve_seat(seats, m)
            .map(|s| {
                if s.role.eq_ignore_ascii_case("brain") {
                    "seat:brain".to_string()
                } else if s.role.eq_ignore_ascii_case("worker") {
                    "seat:worker".to_string()
                } else {
                    s.seat_id
                }
            })
            .or_else(|| Some(m.clone()))
    } else {
        match agent_type
            .as_deref()
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("specialist") => Some("seat:brain".to_string()),
            Some("worker" | "explorer") => Some(
                if policy.has_worker_seat {
                    "seat:worker"
                } else {
                    "seat:brain"
                }
                .to_string(),
            ),
            _ => Some(
                if policy.mode == SwarmMode::BrainFirst || !policy.has_worker_seat {
                    "seat:brain"
                } else {
                    "seat:worker"
                }
                .to_string(),
            ),
        }
    };

    let target_seat = target_seat_id
        .as_deref()
        .and_then(|slug| resolve_seat(seats, slug));
    let source_seat = source_seat_id.and_then(|id| resolve_seat(seats, id));

    if let Some(ref req_effort) = reasoning_effort {
        // Codex validates explicit `reasoning_effort` against `model.unwrap_or(parent_model)`
        // BEFORE applying `agent_type`'s `config_file`, so pin `model` to the target seat slug
        // whenever `reasoning_effort` is passed without `model`.
        if model.is_none() && !seats.is_empty() {
            if let Some(ref slug) = target_seat_id {
                map.insert("model".to_string(), Value::String(slug.clone()));
                reasons.push("pinned explicit model for reasoning_effort validation");
            }
        }
        if let Some(ref ts) = target_seat {
            if let Some(clamped) = clamp_effort_for_levels(req_effort, &ts.reasoning_levels) {
                if !req_effort.eq_ignore_ascii_case(clamped) {
                    map.insert(
                        "reasoning_effort".to_string(),
                        Value::String(clamped.to_string()),
                    );
                    reasons.push("clamped reasoning_effort to target seat supported level");
                }
            }
        }
    } else if let Some(ref ts) = target_seat {
        // When `reasoning_effort` is omitted and the parent seat has efforts unsupported by the
        // target seat (e.g. BRAIN supports `xhigh` while WORKER does not), pin `model` and the
        // target seat's default effort so parent runtime turn effort cannot fail the spawn.
        let cross_seat = source_seat
            .as_ref()
            .is_some_and(|ss| ss.seat_id != ts.seat_id);
        let incompatible = source_seat.as_ref().is_some_and(|ss| {
            seats_have_incompatible_efforts(&ss.reasoning_levels, &ts.reasoning_levels)
        });
        if cross_seat && incompatible {
            if let Some(def_effort) = default_effort_for_levels(&ts.reasoning_levels) {
                if model.is_none() {
                    if let Some(ref slug) = target_seat_id {
                        map.insert("model".to_string(), Value::String(slug.clone()));
                    }
                }
                map.insert(
                    "reasoning_effort".to_string(),
                    Value::String(def_effort.to_string()),
                );
                reasons.push("pinned target default reasoning_effort to prevent parent effort mismatch");
            }
        }
    }

    if reasons.is_empty() {
        return None;
    }

    serde_json::to_string(&Value::Object(map))
        .ok()
        .map(|arguments| NormalizedSpawnArgs {
            arguments,
            reason: reasons.join("; "),
            target_seat_id,
        })
}

struct SseRewriteCtx {
    ns_map: HashMap<String, String>,
    seats: Vec<SeatTarget>,
    policy: SeatPolicy,
    brain_spec_in_flight: usize,
    brain_spec_assigned: Mutex<HashMap<String, bool>>,
    source_seat_id: String,
    source_thread_id: Option<String>,
    notified_calls: Mutex<HashSet<String>>,
    notice_cb: Option<RouterNoticeCallback>,
}

fn should_spill_brain_first_spawn(
    seats: &[SeatTarget],
    policy: SeatPolicy,
    brain_spec_in_flight: usize,
    assigned: &mut HashMap<String, bool>,
    call_key: &str,
    args_str: &str,
) -> bool {
    if policy.mode != SwarmMode::BrainFirst || !policy.has_worker_seat || !policy.can_use_brain_spec()
    {
        return false;
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(args_str.trim()) else {
        return false;
    };
    if let Some(&claimed_brain) = assigned.get(call_key) {
        return !claimed_brain;
    }
    let agent_type = non_empty_str_field(&map, "agent_type");
    let model = non_empty_str_field(&map, "model");

    let explicit_brain_spec = agent_type
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case("specialist"))
        || model.as_deref().is_some_and(|m| {
            resolve_seat(seats, m).is_some_and(|s| s.role.eq_ignore_ascii_case("brain"))
        });
    if explicit_brain_spec {
        assigned.insert(call_key.to_string(), true);
        return false;
    }
    if agent_type.is_none() && model.is_none() {
        let used = brain_spec_in_flight + assigned.values().filter(|&&claimed| claimed).count();
        if used < policy.spec_slots() {
            assigned.insert(call_key.to_string(), true);
            return false;
        }
        assigned.insert(call_key.to_string(), false);
        return true;
    }
    false
}

fn rewrite_function_calls_in_value(
    v: &mut Value,
    ns_map: &HashMap<String, String>,
    seats: &[SeatTarget],
    policy: SeatPolicy,
    source_seat_id: Option<&str>,
    decide_spill: &mut impl FnMut(&str, &str) -> bool,
    on_spawn_normalized: &mut impl FnMut(&str, &NormalizedSpawnArgs),
) -> bool {
    let mut changed = false;
    match v {
        Value::Array(arr) => {
            for item in arr {
                if rewrite_function_calls_in_value(
                    item,
                    ns_map,
                    seats,
                    policy,
                    source_seat_id,
                    decide_spill,
                    on_spawn_normalized,
                ) {
                    changed = true;
                }
            }
        }
        Value::Object(map) => {
            let is_fn_call = map
                .get("type")
                .and_then(|t| t.as_str())
                .is_some_and(|t| t == "function_call");
            if is_fn_call {
                let fn_name = map
                    .get("name")
                    .and_then(|n| n.as_str())
                    .map(str::to_string);
                if !map.contains_key("namespace") {
                    if let Some(ref name) = fn_name {
                        if let Some(ns) = ns_map.get(name) {
                            map.insert("namespace".to_string(), Value::String(ns.clone()));
                            changed = true;
                        }
                    }
                }
                if fn_name.as_deref() == Some("spawn_agent") {
                    if let Some(args_str) = map.get("arguments").and_then(|a| a.as_str()) {
                        let call_key = map
                            .get("call_id")
                            .or_else(|| map.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("spawn_agent")
                            .to_string();
                        let spill = decide_spill(&call_key, args_str);
                        if let Some(norm) = normalize_spawn_agent_arguments_for_source(
                            args_str,
                            seats,
                            policy,
                            spill,
                            source_seat_id,
                        ) {
                            map.insert(
                                "arguments".to_string(),
                                Value::String(norm.arguments.clone()),
                            );
                            changed = true;
                            on_spawn_normalized(&call_key, &norm);
                        }
                    }
                }
            }
            for val in map.values_mut() {
                if rewrite_function_calls_in_value(
                    val,
                    ns_map,
                    seats,
                    policy,
                    source_seat_id,
                    decide_spill,
                    on_spawn_normalized,
                ) {
                    changed = true;
                }
            }
        }
        _ => {}
    }
    changed
}

pub fn rewrite_sse_line(
    line: &str,
    ns_map: &HashMap<String, String>,
    seats: &[SeatTarget],
    policy: SeatPolicy,
    decide_spill: &mut impl FnMut(&str, &str) -> bool,
    on_spawn_normalized: &mut impl FnMut(&str, &NormalizedSpawnArgs),
) -> String {
    rewrite_sse_line_for_source(
        line,
        ns_map,
        seats,
        policy,
        None,
        decide_spill,
        on_spawn_normalized,
    )
}

fn rewrite_sse_line_for_source(
    line: &str,
    ns_map: &HashMap<String, String>,
    seats: &[SeatTarget],
    policy: SeatPolicy,
    source_seat_id: Option<&str>,
    decide_spill: &mut impl FnMut(&str, &str) -> bool,
    on_spawn_normalized: &mut impl FnMut(&str, &NormalizedSpawnArgs),
) -> String {
    if !line.starts_with("data:") || !line.contains("function_call") {
        return line.to_string();
    }
    let rest = line[5..].trim_start();
    if rest.is_empty() || rest == "[DONE]" {
        return line.to_string();
    }
    let Ok(mut val) = serde_json::from_str::<Value>(rest) else {
        return line.to_string();
    };
    if rewrite_function_calls_in_value(
        &mut val,
        ns_map,
        seats,
        policy,
        source_seat_id,
        decide_spill,
        on_spawn_normalized,
    ) {
        if let Ok(serialized) = serde_json::to_string(&val) {
            return format!("data: {serialized}");
        }
    }
    line.to_string()
}

fn rewrite_sse_line_with_ctx(line: &str, ctx: &SseRewriteCtx) -> String {
    rewrite_sse_line_for_source(
        line,
        &ctx.ns_map,
        &ctx.seats,
        ctx.policy,
        Some(ctx.source_seat_id.as_str()),
        &mut |call_key, args_str| {
            let Ok(mut assigned) = ctx.brain_spec_assigned.lock() else {
                return false;
            };
            should_spill_brain_first_spawn(
                &ctx.seats,
                ctx.policy,
                ctx.brain_spec_in_flight,
                &mut assigned,
                call_key,
                args_str,
            )
        },
        &mut |call_id, norm| {
            let should_emit = ctx
                .notified_calls
                .lock()
                .map(|mut set| set.insert(call_id.to_string()))
                .unwrap_or(false);
            if should_emit {
                let msg = format!(
                    "Normalized spawn_agent ({call_id}) on {}: {}",
                    ctx.source_seat_id, norm.reason
                );
                log::info!("[seat-router] {msg}");
                if let Some(ref cb) = ctx.notice_cb {
                    cb(RouterNotice {
                        kind: "spawn_normalized".to_string(),
                        seat_id: ctx.source_seat_id.clone(),
                        target_seat_id: norm.target_seat_id.clone(),
                        thread_id: ctx.source_thread_id.clone(),
                        agent_name: None,
                        message: msg,
                    });
                }
            }
        },
    )
}

/// Acquire a per-seat concurrency guard and optional physical `llama-server`
/// `id_slot` pinning held across the entire upstream response stream:
/// - On 1-slot seats (`parallel <= 1`): serializes all concurrent requests behind a 1-permit
///   semaphore and flags multi-subagent KV thrash.
/// - On multi-slot BRAIN seats (`parallel >= 2`):
///   - Root / non-subagent turns bypass the subagent cap and pin to `id_slot = 0` (`S1`).
///   - Spawned subagents acquire 1 of `parallel - 1` permits and pin to a dedicated slot
///     in `1..parallel` (`S2..SP`), so specialists can never evict root's KV cache on `S1`.
async fn acquire_seat_guard(
    state: &RouterState,
    seat: &SeatTarget,
    meta: &RequestMeta,
    has_worker_seat: bool,
) -> (Option<InFlightSeatGuard>, Option<usize>) {
    if seat.parallel <= 1 {
        if meta.is_spawned_subagent() {
            let thread_key = meta
                .thread_id
                .as_deref()
                .or(meta.agent_name.as_deref())
                .unwrap_or("anon-subagent");
            let thrash_count = state
                .guard_tracker
                .lock()
                .ok()
                .and_then(|mut g| {
                    g.record_subagent_hit(
                        &seat.seat_id,
                        seat.parallel,
                        thread_key,
                        meta.agent_name.as_deref(),
                    )
                });
            if let Some(distinct) = thrash_count {
                let hint = if has_worker_seat {
                    "serializing requests at router to prevent KV thrash"
                } else {
                    "serializing requests at router to prevent KV thrash; start a WORKER engine or give BRAIN --parallel 2+ (split KV, UNIFIED-KV off)"
                };
                let msg = format!(
                    "Detected {distinct} distinct subagent threads hitting 1-slot {} ({}) — {hint}",
                    seat.alias, seat.seat_id
                );
                log::warn!("[seat-router] {msg}");
                state.emit_notice(RouterNotice {
                    kind: "brain_subagent_thrash".to_string(),
                    seat_id: seat.seat_id.clone(),
                    target_seat_id: None,
                    thread_id: meta.thread_id.clone(),
                    agent_name: meta.agent_name.clone(),
                    message: msg,
                });
            }
        }

        let Some((sem, _, _)) = state
            .guard_tracker
            .lock()
            .ok()
            .map(|mut g| g.semaphore(&seat.seat_id, seat.parallel))
        else {
            return (None, None);
        };

        let permit = match sem.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                let active_label = state
                    .guard_tracker
                    .lock()
                    .ok()
                    .map(|g| g.active_label(&seat.seat_id))
                    .unwrap_or_else(|| "active-request".to_string());
                let msg = format!(
                    "Queued {} behind active {} on 1-slot {} ({}) to prevent concurrent KV thrash",
                    meta.label(),
                    active_label,
                    seat.alias,
                    seat.seat_id
                );
                log::warn!("[seat-router] {msg}");
                state.emit_notice(RouterNotice {
                    kind: "brain_contention".to_string(),
                    seat_id: seat.seat_id.clone(),
                    target_seat_id: None,
                    thread_id: meta.thread_id.clone(),
                    agent_name: meta.agent_name.clone(),
                    message: msg,
                });
                let Ok(p) = sem.acquire_owned().await else {
                    return (None, None);
                };
                p
            }
        };

        let Some(seq) = state
            .guard_tracker
            .lock()
            .ok()
            .map(|mut g| g.set_active(&seat.seat_id, seat.parallel, meta.label()))
        else {
            return (None, None);
        };

        return (
            Some(InFlightSeatGuard {
                _permit: permit,
                cleanup: SeatGuardCleanup::SingleSlot {
                    tracker: state.guard_tracker.clone(),
                    seat_id: seat.seat_id.clone(),
                    seq,
                },
            }),
            None,
        );
    }

    if seat.role.eq_ignore_ascii_case("brain") {
        if meta.occupies_root_slot() {
            // Physically pin root (and root compaction) to slot 0 (S1).
            return (None, Some(0));
        }

        let Some((sem, cap, epoch)) = state
            .guard_tracker
            .lock()
            .ok()
            .map(|mut g| g.semaphore(&seat.seat_id, seat.parallel))
        else {
            return (None, None);
        };
        let permit = match sem.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                let msg = format!(
                    "Queued specialist {} on {} ({}) — {cap}/{cap} specialist slot(s) busy (S1 reserved for root)",
                    meta.label(),
                    seat.alias,
                    seat.seat_id
                );
                log::info!("[seat-router] {msg}");
                state.emit_notice(RouterNotice {
                    kind: "brain_subagent_cap".to_string(),
                    seat_id: seat.seat_id.clone(),
                    target_seat_id: None,
                    thread_id: meta.thread_id.clone(),
                    agent_name: meta.agent_name.clone(),
                    message: msg,
                });
                let Ok(p) = sem.acquire_owned().await else {
                    return (None, None);
                };
                p
            }
        };
        let pinned_slot = state.guard_tracker.lock().ok().and_then(|mut g| {
            g.checkout_subagent_slot(
                &seat.seat_id,
                seat.parallel,
                epoch,
                meta.thread_id.as_deref(),
            )
        });
        return (
            Some(InFlightSeatGuard {
                _permit: permit,
                cleanup: SeatGuardCleanup::SpecialistSlot {
                    tracker: state.guard_tracker.clone(),
                    seat_id: seat.seat_id.clone(),
                    epoch,
                    slot: pinned_slot,
                },
            }),
            pinned_slot,
        );
    }

    (None, None)
}

async fn handle_responses(
    State(state): State<RouterState>,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    let req_counter = InFlightRequestCounter::new(state.in_flight_requests.clone());
    let requested = body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("default")
        .to_string();
    let mut meta = extract_request_meta(&headers, &body);
    if let Ok(mut g) = state.guard_tracker.lock() {
        if meta.is_spawned_subagent() {
            if let Some(tid) = meta.thread_id.as_deref() {
                g.record_known_child(tid);
            }
        } else if meta
            .thread_id
            .as_deref()
            .is_some_and(|tid| g.is_known_child(tid))
        {
            meta.known_child_thread = true;
        }
    }
    let has_image = request_contains_image(&body);

    let seats_snapshot = match state.seats.read() {
        Ok(g) => g.clone(),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": { "message": "seat table lock poisoned" } })),
            )
                .into_response();
        }
    };
    let swarm_mode = state.swarm_mode.read().map(|g| *g).unwrap_or_default();
    let policy = SeatPolicy::from_seats(swarm_mode, &seats_snapshot);

    let Some(resolution) = resolve_seat_for_request(
        &seats_snapshot,
        &requested,
        &meta,
        has_image,
        swarm_mode,
    ) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": {
                    "message": format!("No running ENDPOINT seat matches '{requested}'"),
                    "type": "seat_unavailable",
                }
            })),
        )
            .into_response();
    };

    let seat = resolution.seat;
    if let Some(from) = resolution.rerouted_from {
        let init_tag = meta.history_init.as_deref().unwrap_or("unknown");
        let reason_tag = if swarm_mode == SwarmMode::Tiered && from.parallel <= 1 {
            " (Tiered requires BRAIN --parallel >= 2 for specialist slots)"
        } else {
            ""
        };
        let msg = format!(
            "Rerouted spawned subagent {} (init={init_tag}) from {} ({}) -> {} ({}, port {}){reason_tag}",
            meta.label(),
            from.alias,
            from.seat_id,
            seat.alias,
            seat.seat_id,
            seat.port
        );
        log::warn!("[seat-router] {msg}");
        state.emit_notice(RouterNotice {
            kind: "subagent_rerouted".to_string(),
            seat_id: from.seat_id,
            target_seat_id: Some(seat.seat_id.clone()),
            thread_id: meta.thread_id.clone(),
            agent_name: meta.agent_name.clone(),
            message: msg,
        });
    }

    if has_image && !seat.vision {
        log::warn!(
            "[seat-router] Rejected image request on non-vision seat '{}' (port {})",
            seat.alias,
            seat.port
        );
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": {
                    "message": format!(
                        "Vision is not enabled on seat '{}' — enable VISION (mmproj) on this engine in OPS.",
                        seat.alias
                    ),
                    "type": "invalid_request_error",
                    "code": "vision_not_enabled",
                }
            })),
        )
            .into_response();
    }

    let (in_flight_guard, pinned_id_slot) =
        acquire_seat_guard(&state, &seat, &meta, policy.has_worker_seat).await;

    if let Some(obj) = body.as_object_mut() {
        obj.insert("model".to_string(), Value::String(seat.upstream_model.clone()));
        if let Some(slot_id) = pinned_id_slot {
            if !obj.contains_key("id_slot") {
                obj.insert("id_slot".to_string(), json!(slot_id));
            }
        }
        if !seat.reasoning_levels.is_empty() {
            if let Some(eff_val) = obj
                .get_mut("reasoning")
                .and_then(|r| r.as_object_mut())
                .and_then(|r| r.get_mut("effort"))
            {
                if let Some(req_eff) = eff_val.as_str() {
                    if let Some(clamped) = clamp_effort_for_levels(req_eff, &seat.reasoning_levels) {
                        if !req_eff.eq_ignore_ascii_case(clamped) {
                            *eff_val = Value::String(clamped.to_string());
                        }
                    }
                }
            }
        }
    }
    let normalized = normalize_responses_input(&mut body, policy);

    let url = format!("http://127.0.0.1:{}/v1/responses", seat.port);
    let upstream = match state.client.post(&url).json(&body).send().await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": {
                        "message": format!("Upstream seat {} (port {}) error: {e}", seat.seat_id, seat.port),
                        "type": "upstream_error",
                    }
                })),
            )
                .into_response();
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);

    if !status.is_success() {
        let err_text = upstream.text().await.unwrap_or_default();
        let lower = err_text.to_ascii_lowercase();
        let is_transient = status == StatusCode::SERVICE_UNAVAILABLE
            || lower.contains("loading model")
            || lower.contains("unavailable");
        if status == StatusCode::INTERNAL_SERVER_ERROR && !is_transient {
            let parsed_msg = serde_json::from_str::<Value>(&err_text)
                .ok()
                .and_then(|v| v.get("error")?.get("message")?.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| err_text.chars().take(300).collect());
            log::warn!(
                "[seat-router] Converting upstream 500 on '{}' (port {}) to 400: {}",
                seat.alias,
                seat.port,
                parsed_msg
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": parsed_msg,
                        "type": "invalid_request_error",
                    }
                })),
            )
                .into_response();
        }
        let mut resp = Response::new(Body::from(err_text));
        *resp.status_mut() = status;
        return resp;
    }

    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| HeaderValue::from_str(s).ok());

    let is_sse = content_type
        .as_ref()
        .and_then(|ct| ct.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("text/event-stream"));

    let need_sse_rewrite =
        is_sse && (!normalized.ns_map.is_empty() || normalized.has_spawn_agent_tool);

    let body = if need_sse_rewrite {
        let notice_cb = state.notice_cb.read().ok().and_then(|g| g.clone());
        let brain_spec_in_flight = seats_snapshot
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("brain"))
            .and_then(|b| {
                state
                    .guard_tracker
                    .lock()
                    .ok()
                    .map(|g| g.in_flight_specialists(&b.seat_id))
            })
            .unwrap_or(0);
        let ctx = Arc::new(SseRewriteCtx {
            ns_map: normalized.ns_map,
            seats: seats_snapshot,
            policy,
            brain_spec_in_flight,
            brain_spec_assigned: Mutex::new(HashMap::new()),
            source_seat_id: seat.seat_id.clone(),
            source_thread_id: meta.thread_id.clone(),
            notified_calls: Mutex::new(HashSet::new()),
            notice_cb,
        });
        let byte_stream = upstream.bytes_stream().fuse();
        let rewritten = futures_util::stream::unfold(
            (Some(byte_stream), Vec::<u8>::new(), ctx),
            |(mut stream_opt, mut buf, ctx)| async move {
                loop {
                    if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                        let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                        let raw_str = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]);
                        let raw_line = raw_str.trim_end_matches('\r');
                        let out_line = rewrite_sse_line_with_ctx(raw_line, &ctx);
                        let chunk = Bytes::from(format!("{out_line}\n"));
                        return Some((
                            Ok::<Bytes, std::io::Error>(chunk),
                            (stream_opt, buf, ctx),
                        ));
                    }
                    let Some(ref mut stream) = stream_opt else {
                        if buf.is_empty() {
                            return None;
                        }
                        let raw_str = String::from_utf8_lossy(&buf);
                        let raw_line = raw_str.trim_end_matches('\r');
                        let out_line = rewrite_sse_line_with_ctx(raw_line, &ctx);
                        buf.clear();
                        let chunk = Bytes::from(out_line);
                        return Some((Ok(chunk), (None, buf, ctx)));
                    };
                    match stream.next().await {
                        Some(Ok(bytes)) => {
                            buf.extend_from_slice(&bytes);
                        }
                        Some(Err(e)) => {
                            stream_opt = None;
                            buf.clear();
                            return Some((
                                Err(std::io::Error::other(e.to_string())),
                                (stream_opt, buf, ctx),
                            ));
                        }
                        None => {
                            stream_opt = None;
                        }
                    }
                }
            },
        )
        .map(move |chunk| {
            let _keep = &in_flight_guard;
            let _req = &req_counter;
            chunk
        });
        Body::from_stream(rewritten)
    } else {
        Body::from_stream(upstream.bytes_stream().map(move |chunk| {
            let _keep = &in_flight_guard;
            let _req = &req_counter;
            chunk
        }))
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    if let Some(ct) = content_type {
        resp.headers_mut().insert(axum::http::header::CONTENT_TYPE, ct);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_seats() -> Vec<SeatTarget> {
        vec![
            SeatTarget {
                seat_id: "seat:0".into(),
                alias: "BRAIN".into(),
                port: 8888,
                upstream_model: "BRAIN".into(),
                role: "brain".into(),
                slot_idx: 0,
                vision: false,
                parallel: 1,
                slot_ctx: 0,
                reasoning_levels: Vec::new(),
            },
            SeatTarget {
                seat_id: "seat:1".into(),
                alias: "WORKER".into(),
                port: 8889,
                upstream_model: "WORKER".into(),
                role: "worker".into(),
                slot_idx: 1,
                vision: true,
                parallel: 4,
                slot_ctx: 0,
                reasoning_levels: Vec::new(),
            },
        ]
    }

    #[test]
    fn resolve_by_seat_id_alias_and_default() {
        let seats = sample_seats();
        assert_eq!(resolve_seat(&seats, "seat:1").unwrap().port, 8889);
        assert_eq!(resolve_seat(&seats, "seat:WORKER").unwrap().port, 8889);
        assert_eq!(resolve_seat(&seats, "worker").unwrap().port, 8889);
        assert_eq!(resolve_seat(&seats, "default").unwrap().port, 8888);
        assert!(resolve_seat(&seats, "seat:99").is_none());
    }

    #[test]
    fn detects_image_inputs_in_responses_body() {
        let text_only = json!({
            "model": "seat:0",
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]
        });
        assert!(!request_contains_image(&text_only));

        let with_img = json!({
            "model": "seat:0",
            "input": [{ "role": "user", "content": [{ "type": "input_image", "image_url": "data:image/png;base64,abc" }] }]
        });
        assert!(request_contains_image(&with_img));
    }

    #[test]
    fn rewrites_non_initial_system_and_developer_roles_to_user() {
        let mut body = json!({
            "input": [
                { "role": "developer", "content": "sys" },
                { "role": "user", "content": "hi" },
                { "role": "developer", "content": "mid-turn ctx" },
                { "role": "system", "content": "another" }
            ]
        });
        let wp_no_worker = SeatPolicy {
            mode: SwarmMode::WorkerPool,
            has_worker_seat: false,
            brain_parallel: 1,
        };
        normalize_responses_input(&mut body, wp_no_worker);
        let arr = body["input"].as_array().unwrap();
        assert_eq!(arr[0]["role"], "developer");
        assert_eq!(arr[1]["role"], "user");
        assert_eq!(arr[2]["role"], "user");
        assert_eq!(arr[3]["role"], "user");
    }

    #[test]
    fn flattens_namespace_tools_and_strips_web_search() {
        let mut body = json!({
            "tools": [
                { "type": "function", "name": "exec_command" },
                {
                    "type": "namespace",
                    "name": "collaboration",
                    "tools": [
                        { "type": "function", "name": "spawn_agent" },
                        { "type": "function", "name": "wait_agent" }
                    ]
                },
                { "type": "web_search" }
            ]
        });
        let wp_no_worker = SeatPolicy {
            mode: SwarmMode::WorkerPool,
            has_worker_seat: false,
            brain_parallel: 1,
        };
        let ns_map = normalize_responses_input(&mut body, wp_no_worker).ns_map;
        let names: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["exec_command", "spawn_agent", "wait_agent"]);
        assert_eq!(ns_map.get("spawn_agent").map(String::as_str), Some("collaboration"));

        let sse = r#"data: {"type":"response.output_item.done","item":{"type":"function_call","name":"spawn_agent","arguments":"{}"}}"#;
        let rewritten = rewrite_sse_line(
            sse,
            &ns_map,
            &[],
            wp_no_worker,
            &mut |_, _| false,
            &mut |_, _| {},
        );
        assert!(rewritten.contains(r#""namespace":"collaboration""#));

        let delta = r#"data: {"type":"response.output_text.delta","delta":"hi"}"#;
        assert_eq!(
            rewrite_sse_line(
                delta,
                &ns_map,
                &[],
                wp_no_worker,
                &mut |_, _| false,
                &mut |_, _| {},
            ),
            delta
        );
    }

    #[test]
    fn sanitizes_input_items_and_drops_unsupported_types() {
        let mut body = json!({
            "input": [
                { "role": "developer", "content": "sys" },
                { "type": "function_call", "name": "spawn_agent", "namespace": "collaboration", "call_id": "c1", "arguments": "{}" },
                { "type": "ghost_snapshot", "data": {} },
                { "type": "subagent_notification", "content": [{ "type": "text", "text": "Analyze files" }, { "type": "summary_text", "summary": "hi" }, { "type": "unknown_meta" }, { "type": "input_image", "image_url": "data:image/png;base64,a" }] },
                { "type": "function_call_output", "call_id": "c1", "output": "ok" }
            ]
        });
        let wp_no_worker = SeatPolicy {
            mode: SwarmMode::WorkerPool,
            has_worker_seat: false,
            brain_parallel: 1,
        };
        normalize_responses_input(&mut body, wp_no_worker);
        let arr = body["input"].as_array().unwrap();
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[0]["type"], "message");
        assert!(arr[1].get("namespace").is_none());
        assert_eq!(arr[2]["type"], "message");
        assert_eq!(arr[2]["role"], "user");
        assert_eq!(arr[2]["content"][0]["type"], "input_text");
        assert_eq!(arr[2]["content"][1]["type"], "input_text");
        assert_eq!(arr[2]["content"][1]["text"], "hi");
        assert_eq!(arr[2]["content"][2]["type"], "input_image");
        assert_eq!(arr[3]["type"], "function_call_output");

        let mut spawn_body = json!({
            "input": [{
                "type": "agent_message",
                "author": "/root",
                "recipient": "/root/w1",
                "content": [
                    { "type": "input_text", "text": "Message Type: NEW_TASK\nPayload:\n" },
                    { "type": "encrypted_content", "encrypted_content": "ECHO_SECRET_NONCE_42" }
                ]
            }]
        });
        normalize_responses_input(&mut spawn_body, wp_no_worker);
        let parts = spawn_body["input"][0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1]["type"], "input_text");
        assert_eq!(parts[1]["text"], "ECHO_SECRET_NONCE_42");
    }

    #[test]
    fn sse_byte_buffer_preserves_split_multibyte_utf8() {
        let mut buf: Vec<u8> = Vec::new();
        let line = "data: {\"delta\":\"🔥\"}\n".as_bytes();
        // Split right inside the 4-byte UTF-8 emoji sequence.
        let split = line.len() - 4;
        buf.extend_from_slice(&line[..split]);
        assert!(buf.iter().position(|&b| b == b'\n').is_none());
        buf.extend_from_slice(&line[split..]);
        let pos = buf.iter().position(|&b| b == b'\n').unwrap();
        let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
        let decoded = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]).into_owned();
        assert!(!decoded.contains('\u{FFFD}'));
        assert!(decoded.contains("🔥"));
    }

    #[test]
    fn sanitizes_spawn_agent_tool_schema_and_strips_cloud_models() {
        let mut body = json!({
            "tools": [
                {
                    "type": "namespace",
                    "name": "collaboration",
                    "tools": [
                        {
                            "type": "function",
                            "name": "spawn_agent",
                            "description": "\n        Available model overrides (optional; inherited parent model is preferred):\n- `gpt-6.2-sol`: Fast model.\n- `gpt-6-luna`: Cheap model.\n        Spawns an agent to work on the specified task.\n\nNote that passing `fork_turns=\"none\"` will not pass any surrounding context to the spawned subagent.",
                            "parameters": {
                                "type": "object",
                                "properties": {
                                    "agent_type": {
                                        "type": "string",
                                        "description": "Agent type override for the new agent. Omit unless explicitly asked.\nAvailable roles:\nworker: {}"
                                    },
                                    "fork_turns": {
                                        "type": "string",
                                        "enum": ["none", "all"],
                                        "description": "Parent history to inherit. Defaults to `all`."
                                    },
                                    "model": {
                                        "type": "string",
                                        "description": "Model override for the new agent."
                                    }
                                }
                            }
                        }
                    ]
                }
            ]
        });

        let wp_policy = SeatPolicy {
            mode: SwarmMode::WorkerPool,
            has_worker_seat: true,
            brain_parallel: 1,
        };
        let normalized = normalize_responses_input(&mut body, wp_policy);
        assert!(normalized.has_spawn_agent_tool);
        assert_eq!(
            normalized.ns_map.get("spawn_agent").map(String::as_str),
            Some("collaboration")
        );
        let spawn = &body["tools"][0];
        let desc = spawn["description"].as_str().unwrap();
        assert!(!desc.contains("gpt-6.2-sol"));
        assert!(!desc.contains("gpt-6-luna"));
        assert!(desc.contains("Spawns an agent"));
        assert!(desc.contains("seat:worker"));
        let at_desc = spawn["parameters"]["properties"]["agent_type"]["description"]
            .as_str()
            .unwrap();
        assert!(at_desc.contains("Available roles:"));
        assert!(!at_desc.contains("Omit unless explicitly asked"));
        let ft_prop = &spawn["parameters"]["properties"]["fork_turns"];
        let ft_desc = ft_prop["description"].as_str().unwrap();
        assert!(ft_desc.contains("Always \"none\""));
        assert!(ft_desc.contains("disabled"));
        assert_eq!(ft_prop["enum"], json!(["none"]));
    }

    #[test]
    fn normalizes_spawn_agent_arguments_across_edge_cases() {
        let seats = sample_seats();
        let wp_policy = SeatPolicy::from_seats(SwarmMode::WorkerPool, &seats);

        // 1) Default trap: omitted agent_type & fork_turns with worker seat -> injects worker + none.
        let norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"review_a","message":"Read src/main.rs"}"#,
            &seats,
            wp_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&norm.arguments).unwrap();
        assert_eq!(v["agent_type"], "worker");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(v["task_name"], "review_a");
        assert_eq!(norm.target_seat_id.as_deref(), Some("seat:worker"));

        // 2) Already properly specified -> no-op.
        assert!(normalize_spawn_agent_arguments(
            r#"{"task_name":"a","message":"hi","agent_type":"worker","fork_turns":"none"}"#,
            &seats,
            wp_policy,
            false,
        )
        .is_none());

        // 3) Explicit agent_type with omitted or "all" fork_turns (would crash codex) -> forces "none".
        let norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"a","message":"hi","agent_type":"explorer","fork_turns":"all"}"#,
            &seats,
            wp_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&norm.arguments).unwrap();
        assert_eq!(v["agent_type"], "explorer");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(norm.target_seat_id.as_deref(), Some("seat:worker"));

        // 4) Hallucinated cloud model -> drops bogus model and routes to worker + none.
        let norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"a","message":"hi","model":"gpt-6-luna"}"#,
            &seats,
            wp_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&norm.arguments).unwrap();
        assert!(v.get("model").is_none());
        assert_eq!(v["agent_type"], "worker");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(norm.target_seat_id.as_deref(), Some("seat:worker"));

        // 5) Explicit valid local seat:brain with omitted fork_turns -> keeps seat:brain, sets fork_turns=none.
        let norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"a","message":"hi","model":"seat:brain"}"#,
            &seats,
            wp_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&norm.arguments).unwrap();
        assert_eq!(v["model"], "seat:brain");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(norm.target_seat_id.as_deref(), Some("seat:brain"));

        // 6) Explicit fork_turns="all" without agent_type/model -> forced to "none" + default worker.
        let wp_all_norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"a","message":"hi","fork_turns":"all"}"#,
            &seats,
            wp_policy,
            false,
        )
        .unwrap();
        let wp_all_v: Value = serde_json::from_str(&wp_all_norm.arguments).unwrap();
        assert_eq!(wp_all_v["agent_type"], "worker");
        assert_eq!(wp_all_v["fork_turns"], "none");
        assert_eq!(wp_all_norm.target_seat_id.as_deref(), Some("seat:worker"));

        // 7) Empty arguments (output_item.added) or truncated JSON -> untouched.
        assert!(normalize_spawn_agent_arguments("", &seats, wp_policy, false).is_none());
        assert!(normalize_spawn_agent_arguments("{\"task_name\":", &seats, wp_policy, false).is_none());

        // 8) Explicit fork_turns="none" and "all" with omitted agent_type both normalize in Tiered,
        //    while explicit agent_type="worker" + fork_turns="none" remains a no-op, and single-engine BRAIN
        //    forces fork_turns="all" -> "none".
        let tiered_policy = SeatPolicy::from_seats(SwarmMode::Tiered, &seats);
        let tiered_norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"t1","message":"Run tests","fork_turns":"none"}"#,
            &seats,
            tiered_policy,
            false,
        )
        .unwrap();
        let tv: Value = serde_json::from_str(&tiered_norm.arguments).unwrap();
        assert_eq!(tv["agent_type"], "worker");
        assert_eq!(tv["fork_turns"], "none");
        assert!(normalize_spawn_agent_arguments(
            r#"{"task_name":"t2","message":"hi","agent_type":"worker","fork_turns":"none"}"#,
            &seats,
            tiered_policy,
            false,
        )
        .is_none());
        let tiered_all_norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"t3","message":"hi","fork_turns":"all"}"#,
            &seats,
            tiered_policy,
            false,
        )
        .unwrap();
        let tv_all: Value = serde_json::from_str(&tiered_all_norm.arguments).unwrap();
        assert_eq!(tv_all["agent_type"], "worker");
        assert_eq!(tv_all["fork_turns"], "none");
        assert_eq!(tiered_all_norm.target_seat_id.as_deref(), Some("seat:worker"));

        let single_brain = vec![seats[0].clone()];
        let single_policy = SeatPolicy::from_seats(SwarmMode::WorkerPool, &single_brain);
        let single_all = normalize_spawn_agent_arguments(
            r#"{"task_name":"t4","message":"hi","fork_turns":"all"}"#,
            &single_brain,
            single_policy,
            false,
        )
        .unwrap();
        let sv_all: Value = serde_json::from_str(&single_all.arguments).unwrap();
        assert_eq!(sv_all["fork_turns"], "none");
        assert_eq!(single_all.target_seat_id.as_deref(), Some("seat:brain"));
    }

    #[test]
    fn reroutes_spawned_subagents_off_brain_and_preserves_root_and_compaction() {
        let seats = sample_seats();
        let empty_body = json!({});

        // Root request -> stays on BRAIN.
        let mut root_hdrs = HeaderMap::new();
        root_hdrs.insert("thread-id", HeaderValue::from_static("root-1"));
        let root_meta = extract_request_meta(&root_hdrs, &empty_body);
        assert!(!root_meta.is_spawned_subagent());
        let res = resolve_seat_for_request(&seats, "seat:0", &root_meta, false, SwarmMode::WorkerPool).unwrap();
        assert_eq!(res.seat.port, 8888);
        assert!(res.rerouted_from.is_none());

        // Spawned subagent hitting inherited seat:0 -> rerouted to WORKER.
        let mut sub_hdrs = HeaderMap::new();
        sub_hdrs.insert("thread-id", HeaderValue::from_static("child-1"));
        sub_hdrs.insert("x-codex-parent-thread-id", HeaderValue::from_static("root-1"));
        sub_hdrs.insert("x-openai-subagent", HeaderValue::from_static("collab_spawn"));
        let sub_meta = extract_request_meta(&sub_hdrs, &empty_body);
        assert!(sub_meta.is_spawned_subagent());
        let res = resolve_seat_for_request(&seats, "seat:0", &sub_meta, false, SwarmMode::WorkerPool).unwrap();
        assert_eq!(res.seat.port, 8889);
        assert_eq!(res.rerouted_from.unwrap().port, 8888);

        // Explicit seat:brain opt-in -> respected.
        let res = resolve_seat_for_request(&seats, "seat:brain", &sub_meta, false, SwarmMode::WorkerPool).unwrap();
        assert_eq!(res.seat.port, 8888);
        assert!(res.rerouted_from.is_none());

        // Compaction helper -> NOT treated as spawned worker, stays on BRAIN.
        let mut compact_hdrs = HeaderMap::new();
        compact_hdrs.insert("thread-id", HeaderValue::from_static("root-1"));
        compact_hdrs.insert("x-codex-parent-thread-id", HeaderValue::from_static("root-1"));
        compact_hdrs.insert("x-openai-subagent", HeaderValue::from_static("compact"));
        let compact_meta = extract_request_meta(&compact_hdrs, &empty_body);
        assert!(!compact_meta.is_spawned_subagent());
        let res = resolve_seat_for_request(&seats, "seat:0", &compact_meta, false, SwarmMode::WorkerPool).unwrap();
        assert_eq!(res.seat.port, 8888);
        assert!(res.rerouted_from.is_none());

        // Vision safety: when BRAIN has vision and WORKER does not, image subagent stays on BRAIN.
        let mut vision_brain_only = sample_seats();
        vision_brain_only[0].vision = true;
        vision_brain_only[1].vision = false;
        let res = resolve_seat_for_request(&vision_brain_only, "seat:0", &sub_meta, true, SwarmMode::WorkerPool).unwrap();
        assert_eq!(res.seat.port, 8888);
        assert!(res.rerouted_from.is_none());

        // When WORKER has vision, image subagent reroutes cleanly to WORKER.
        let res = resolve_seat_for_request(&seats, "seat:0", &sub_meta, true, SwarmMode::WorkerPool).unwrap();
        assert_eq!(res.seat.port, 8889);
        assert!(res.rerouted_from.is_some());
    }

    #[tokio::test]
    async fn end_to_end_normalizes_spawn_agent_and_reroutes_subagent_http() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let brain_hits = Arc::new(AtomicUsize::new(0));
        let worker_hits = Arc::new(AtomicUsize::new(0));

        // Mock BRAIN upstream returning a default spawn_agent call (missing agent_type/fork_turns).
        let brain_hits_c = brain_hits.clone();
        let brain_app = Router::new().route(
            "/v1/responses",
            post(move |Json(_body): Json<Value>| {
                let hits = brain_hits_c.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let fc = json!({
                        "type": "function_call",
                        "id": "fc_1",
                        "call_id": "call_1",
                        "name": "spawn_agent",
                        "arguments": r#"{"task_name":"review_x","message":"Inspect file"}"#,
                    });
                    let done_ev = json!({ "type": "response.output_item.done", "item": fc });
                    let comp_ev = json!({ "type": "response.completed", "response": { "output": [fc] } });
                    let sse = format!("data: {done_ev}\n\ndata: {comp_ev}\n\n");
                    let mut resp = Response::new(Body::from(sse));
                    resp.headers_mut().insert(
                        axum::http::header::CONTENT_TYPE,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    resp
                }
            }),
        );
        let brain_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let brain_port = brain_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(brain_listener, brain_app).await;
        });

        // Mock WORKER upstream.
        let worker_hits_c = worker_hits.clone();
        let worker_app = Router::new().route(
            "/v1/responses",
            post(move |Json(_body): Json<Value>| {
                let hits = worker_hits_c.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let mut resp = Response::new(Body::from("data: {\"type\":\"response.completed\"}\n\n"));
                    resp.headers_mut().insert(
                        axum::http::header::CONTENT_TYPE,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    resp
                }
            }),
        );
        let worker_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let worker_port = worker_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(worker_listener, worker_app).await;
        });

        let router = start_seat_router().await.unwrap();
        router.update_seats(vec![
            SeatTarget {
                seat_id: "seat:0".into(),
                alias: "BRAIN".into(),
                port: brain_port,
                upstream_model: "BRAIN".into(),
                role: "brain".into(),
                slot_idx: 0,
                vision: false,
                parallel: 1,
                slot_ctx: 0,
                reasoning_levels: Vec::new(),
            },
            SeatTarget {
                seat_id: "seat:1".into(),
                alias: "WORKER".into(),
                port: worker_port,
                upstream_model: "WORKER".into(),
                role: "worker".into(),
                slot_idx: 1,
                vision: false,
                parallel: 4,
                slot_ctx: 0,
                reasoning_levels: Vec::new(),
            },
        ]);

        let notices: Arc<Mutex<Vec<RouterNotice>>> = Arc::new(Mutex::new(Vec::new()));
        let notices_cb = notices.clone();
        router.set_notice_callback(Arc::new(move |n| {
            notices_cb.lock().unwrap().push(n);
        }));

        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/v1/responses", router.port());

        // 1) Root turn -> BRAIN emits spawn_agent without agent_type/fork_turns -> router normalizes SSE.
        let resp = client
            .post(&url)
            .bearer_auth(router.auth_token())
            .header("thread-id", "root-1")
            .json(&json!({
                "model": "seat:0",
                "input": [{ "role": "user", "content": "spawn" }],
                "tools": [{
                    "type": "namespace",
                    "name": "collaboration",
                    "tools": [{ "type": "function", "name": "spawn_agent" }]
                }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let text = resp.text().await.unwrap();
        assert!(text.contains(r#""namespace":"collaboration""#));
        assert!(text.contains(r#"\"agent_type\":\"worker\""#));
        assert!(text.contains(r#"\"fork_turns\":\"none\""#));
        assert_eq!(brain_hits.load(Ordering::SeqCst), 1);
        assert_eq!(worker_hits.load(Ordering::SeqCst), 0);

        // 2) Subagent request still targeting seat:0 -> automatically rerouted to WORKER.
        let resp2 = client
            .post(&url)
            .bearer_auth(router.auth_token())
            .header("thread-id", "child-1")
            .header("x-codex-parent-thread-id", "root-1")
            .header("x-openai-subagent", "collab_spawn")
            .json(&json!({
                "model": "seat:0",
                "input": [{ "role": "user", "content": "work" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp2.status(), 200);
        let _ = resp2.text().await.unwrap();
        assert_eq!(brain_hits.load(Ordering::SeqCst), 1);
        assert_eq!(worker_hits.load(Ordering::SeqCst), 1);

        let recorded = notices.lock().unwrap();
        // spawn_normalized must be deduped across output_item.done + response.completed.
        assert_eq!(
            recorded.iter().filter(|n| n.kind == "spawn_normalized").count(),
            1
        );
        assert_eq!(
            recorded.iter().filter(|n| n.kind == "subagent_rerouted").count(),
            1
        );

        router.shutdown();
    }

    #[tokio::test]
    async fn single_slot_guard_serializes_concurrent_subagents_and_flags_thrash() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_concurrent = Arc::new(AtomicUsize::new(0));

        let in_flight_c = in_flight.clone();
        let max_c = max_concurrent.clone();
        let slow_brain = Router::new().route(
            "/v1/responses",
            post(move |Json(_body): Json<Value>| {
                let cur = in_flight_c.clone();
                let max = max_c.clone();
                async move {
                    let now = cur.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(now, Ordering::SeqCst);
                    let cur_drop = cur.clone();
                    // Stream two chunks across 80ms so permit must be held across the full SSE body.
                    let stream = futures_util::stream::unfold((0u8, Some(cur_drop)), |(step, counter)| async move {
                        match step {
                            0 => {
                                tokio::time::sleep(Duration::from_millis(40)).await;
                                Some((Ok::<Bytes, std::io::Error>(Bytes::from("data: {\"type\":\"response.created\"}\n\n")), (1, counter)))
                            }
                            1 => {
                                tokio::time::sleep(Duration::from_millis(40)).await;
                                if let Some(c) = counter {
                                    c.fetch_sub(1, Ordering::SeqCst);
                                }
                                Some((Ok(Bytes::from("data: {\"type\":\"response.completed\"}\n\n")), (2, None)))
                            }
                            _ => None,
                        }
                    });
                    let mut resp = Response::new(Body::from_stream(stream));
                    resp.headers_mut().insert(
                        axum::http::header::CONTENT_TYPE,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    resp
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let brain_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, slow_brain).await;
        });

        let router = start_seat_router().await.unwrap();
        // Only BRAIN (parallel=1), no WORKER seat running.
        router.update_seats(vec![SeatTarget {
            seat_id: "seat:0".into(),
            alias: "BRAIN".into(),
            port: brain_port,
            upstream_model: "BRAIN".into(),
            role: "brain".into(),
            slot_idx: 0,
            vision: false,
            parallel: 1,
            slot_ctx: 0,
            reasoning_levels: Vec::new(),
        }]);

        let notices: Arc<Mutex<Vec<RouterNotice>>> = Arc::new(Mutex::new(Vec::new()));
        let notices_cb = notices.clone();
        router.set_notice_callback(Arc::new(move |n| {
            notices_cb.lock().unwrap().push(n);
        }));

        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/v1/responses", router.port());
        let tok = router.auth_token().to_string();

        let fire = |tid: &'static str| {
            let c = client.clone();
            let u = url.clone();
            let t = tok.clone();
            async move {
                let r = c
                    .post(&u)
                    .bearer_auth(&t)
                    .header("thread-id", tid)
                    .header("x-codex-parent-thread-id", "root-1")
                    .header("x-openai-subagent", "collab_spawn")
                    .json(&json!({
                        "model": "seat:0",
                        "input": [{ "role": "user", "content": tid }]
                    }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 200);
                let body = r.text().await.unwrap();
                assert!(body.contains("response.completed"));
            }
        };

        tokio::join!(fire("sub-1"), fire("sub-2"), fire("sub-3"));

        assert_eq!(
            max_concurrent.load(Ordering::SeqCst),
            1,
            "1-slot BRAIN must never see concurrent upstream requests"
        );
        assert_eq!(in_flight.load(Ordering::SeqCst), 0);

        let recorded = notices.lock().unwrap();
        assert!(
            recorded.iter().any(|n| n.kind == "brain_contention"),
            "expected brain_contention notice, got: {:?}",
            *recorded
        );
        assert!(
            recorded.iter().any(|n| n.kind == "brain_subagent_thrash"),
            "expected brain_subagent_thrash notice, got: {:?}",
            *recorded
        );

        router.shutdown();
    }

    #[test]
    fn swarm_modes_sanitize_schema_and_normalize_spawn_args() {
        let mut seats_multi = sample_seats();
        seats_multi[0].parallel = 3;

        let make_tool_body = || {
            json!({
                "tools": [{
                    "type": "namespace",
                    "name": "collaboration",
                    "tools": [{
                        "type": "function",
                        "name": "spawn_agent",
                        "description": "Available model overrides:\n- `gpt-6-luna`: fast\nSpawns an agent.\n\nNote that passing `fork_turns=\"none\"` may lack context.",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "agent_type": {
                                    "type": "string",
                                    "description": "Omit unless explicitly asked.\nAvailable roles:\nworker: {\nFast worker\n}\nspecialist: {\nHigh-IQ BRAIN specialist\n}\nexplorer: {\nExplorer\n}"
                                },
                                "fork_turns": { "type": "string", "description": "Defaults to all." },
                                "model": { "type": "string", "description": "Model override." }
                            }
                        }
                    }]
                }]
            })
        };

        let wp_policy = SeatPolicy::from_seats(SwarmMode::WorkerPool, &seats_multi);
        let tiered_policy = SeatPolicy::from_seats(SwarmMode::Tiered, &seats_multi);
        let tiered_1slot = SeatPolicy::from_seats(SwarmMode::Tiered, &sample_seats());
        let bf_policy = SeatPolicy::from_seats(SwarmMode::BrainFirst, &seats_multi);

        // WorkerPool hides specialist block and redirects explicit specialist -> worker.
        let mut body_wp = make_tool_body();
        normalize_responses_input(&mut body_wp, wp_policy);
        let at_wp = body_wp["tools"][0]["parameters"]["properties"]["agent_type"]["description"]
            .as_str()
            .unwrap();
        assert!(!at_wp.contains("specialist: {"));
        assert!(at_wp.contains("worker: {"));
        let norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"hard","message":"Fix race","agent_type":"specialist"}"#,
            &seats_multi,
            wp_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&norm.arguments).unwrap();
        assert_eq!(v["agent_type"], "worker");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(norm.target_seat_id.as_deref(), Some("seat:worker"));

        // Tiered with BRAIN parallel=3 exposes specialist, keeps explicit specialist, defaults omitted -> worker.
        let mut body_tiered = make_tool_body();
        normalize_responses_input(&mut body_tiered, tiered_policy);
        let at_tiered =
            body_tiered["tools"][0]["parameters"]["properties"]["agent_type"]["description"]
                .as_str()
                .unwrap();
        assert!(at_tiered.contains("specialist: {"));
        let spec_norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"review","message":"Audit lock","agent_type":"specialist"}"#,
            &seats_multi,
            tiered_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&spec_norm.arguments).unwrap();
        assert_eq!(v["agent_type"], "specialist");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(spec_norm.target_seat_id.as_deref(), Some("seat:brain"));
        let def_norm = normalize_spawn_agent_arguments(
            r#"{"task_name":"grep","message":"Find files"}"#,
            &seats_multi,
            tiered_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&def_norm.arguments).unwrap();
        assert_eq!(v["agent_type"], "worker");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(def_norm.target_seat_id.as_deref(), Some("seat:worker"));

        // Tiered degraded on 1-slot BRAIN redirects specialist -> worker to protect root slot 0.
        let degraded = normalize_spawn_agent_arguments(
            r#"{"task_name":"review","message":"Audit lock","agent_type":"specialist"}"#,
            &sample_seats(),
            tiered_1slot,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&degraded.arguments).unwrap();
        assert_eq!(v["agent_type"], "worker");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(degraded.target_seat_id.as_deref(), Some("seat:worker"));

        // BrainFirst defaults omitted args -> specialist + fork_turns=none, keeps explorer.
        let bf_def = normalize_spawn_agent_arguments(
            r#"{"task_name":"code","message":"Refactor parser"}"#,
            &seats_multi,
            bf_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&bf_def.arguments).unwrap();
        assert_eq!(v["agent_type"], "specialist");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(bf_def.target_seat_id.as_deref(), Some("seat:brain"));
        let bf_exp = normalize_spawn_agent_arguments(
            r#"{"task_name":"find","message":"List files","agent_type":"explorer"}"#,
            &seats_multi,
            bf_policy,
            false,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&bf_exp.arguments).unwrap();
        assert_eq!(v["agent_type"], "explorer");
        assert_eq!(v["fork_turns"], "none");
        assert_eq!(bf_exp.target_seat_id.as_deref(), Some("seat:worker"));
    }

    #[test]
    fn swarm_modes_resolve_subagent_routing_rules() {
        let mut seats_multi = sample_seats();
        seats_multi[0].parallel = 3;
        let seats_single = sample_seats();

        let mut sub_hdrs = HeaderMap::new();
        sub_hdrs.insert("thread-id", HeaderValue::from_static("child-1"));
        sub_hdrs.insert("x-codex-parent-thread-id", HeaderValue::from_static("root-1"));
        sub_hdrs.insert("x-openai-subagent", HeaderValue::from_static("collab_spawn"));
        let sub_meta = extract_request_meta(&sub_hdrs, &json!({}));

        // Tiered + multi-slot BRAIN: explicit seat:brain stays on BRAIN; inherited seat:0 reroutes to WORKER.
        let spec = resolve_seat_for_request(
            &seats_multi,
            "seat:brain",
            &sub_meta,
            false,
            SwarmMode::Tiered,
        )
        .unwrap();
        assert_eq!(spec.seat.port, 8888);
        assert!(spec.rerouted_from.is_none());

        let inherited = resolve_seat_for_request(
            &seats_multi,
            "seat:0",
            &sub_meta,
            false,
            SwarmMode::Tiered,
        )
        .unwrap();
        assert_eq!(inherited.seat.port, 8889);
        assert!(inherited.rerouted_from.is_some());

        // Tiered + 1-slot BRAIN: even explicit seat:brain degrades safely to WORKER.
        let degraded = resolve_seat_for_request(
            &seats_single,
            "seat:brain",
            &sub_meta,
            false,
            SwarmMode::Tiered,
        )
        .unwrap();
        assert_eq!(degraded.seat.port, 8889);
        assert!(degraded.rerouted_from.is_some());

        // BrainFirst: subagents targeting BRAIN stay on BRAIN; seat:worker still uses WORKER.
        let bf_brain = resolve_seat_for_request(
            &seats_multi,
            "seat:0",
            &sub_meta,
            false,
            SwarmMode::BrainFirst,
        )
        .unwrap();
        assert_eq!(bf_brain.seat.port, 8888);
        assert!(bf_brain.rerouted_from.is_none());

        let bf_worker = resolve_seat_for_request(
            &seats_multi,
            "seat:worker",
            &sub_meta,
            false,
            SwarmMode::BrainFirst,
        )
        .unwrap();
        assert_eq!(bf_worker.seat.port, 8889);
        assert!(bf_worker.rerouted_from.is_none());
    }

    #[tokio::test]
    async fn multi_slot_brain_reserves_root_slot_and_caps_specialists_at_p_minus_1() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let sub_in_flight = Arc::new(AtomicUsize::new(0));
        let max_sub_concurrent = Arc::new(AtomicUsize::new(0));
        let root_slots_seen: Arc<Mutex<Vec<Option<i64>>>> = Arc::new(Mutex::new(Vec::new()));
        let spec_slots_seen: Arc<Mutex<Vec<Option<i64>>>> = Arc::new(Mutex::new(Vec::new()));

        let sub_cur_c = sub_in_flight.clone();
        let sub_max_c = max_sub_concurrent.clone();
        let root_slots_c = root_slots_seen.clone();
        let spec_slots_c = spec_slots_seen.clone();
        let brain_app = Router::new().route(
            "/v1/responses",
            post(move |Json(body): Json<Value>| {
                let cur = sub_cur_c.clone();
                let max = sub_max_c.clone();
                let rs = root_slots_c.clone();
                let ss = spec_slots_c.clone();
                async move {
                    let id_slot = body.get("id_slot").and_then(|v| v.as_i64());
                    let is_root = body["input"][0]["content"].as_str() == Some("ROOT_TURN");
                    if is_root {
                        rs.lock().unwrap().push(id_slot);
                        let mut resp = Response::new(Body::from(
                            "data: {\"type\":\"response.completed\",\"tag\":\"root\"}\n\n",
                        ));
                        resp.headers_mut().insert(
                            axum::http::header::CONTENT_TYPE,
                            HeaderValue::from_static("text/event-stream"),
                        );
                        return resp;
                    }
                    ss.lock().unwrap().push(id_slot);
                    let now = cur.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(now, Ordering::SeqCst);
                    let cur_drop = cur.clone();
                    let stream = futures_util::stream::unfold(
                        (0u8, Some(cur_drop)),
                        |(step, counter)| async move {
                            match step {
                                0 => {
                                    tokio::time::sleep(Duration::from_millis(55)).await;
                                    Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from(
                                            "data: {\"type\":\"response.created\"}\n\n",
                                        )),
                                        (1, counter),
                                    ))
                                }
                                1 => {
                                    tokio::time::sleep(Duration::from_millis(55)).await;
                                    if let Some(c) = counter {
                                        c.fetch_sub(1, Ordering::SeqCst);
                                    }
                                    Some((
                                        Ok(Bytes::from(
                                            "data: {\"type\":\"response.completed\"}\n\n",
                                        )),
                                        (2, None),
                                    ))
                                }
                                _ => None,
                            }
                        },
                    );
                    let mut resp = Response::new(Body::from_stream(stream));
                    resp.headers_mut().insert(
                        axum::http::header::CONTENT_TYPE,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    resp
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let brain_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, brain_app).await;
        });

        let router = start_seat_router().await.unwrap();
        router.set_swarm_mode(SwarmMode::Tiered);
        // BRAIN parallel=3 -> 1 slot reserved for root, max 2 concurrent specialists.
        router.update_seats(vec![
            SeatTarget {
                seat_id: "seat:0".into(),
                alias: "BRAIN".into(),
                port: brain_port,
                upstream_model: "BRAIN".into(),
                role: "brain".into(),
                slot_idx: 0,
                vision: false,
                parallel: 3,
                slot_ctx: 0,
                reasoning_levels: Vec::new(),
            },
            SeatTarget {
                seat_id: "seat:1".into(),
                alias: "WORKER".into(),
                port: 1,
                upstream_model: "WORKER".into(),
                role: "worker".into(),
                slot_idx: 1,
                vision: false,
                parallel: 4,
                slot_ctx: 0,
                reasoning_levels: Vec::new(),
            },
        ]);

        let notices: Arc<Mutex<Vec<RouterNotice>>> = Arc::new(Mutex::new(Vec::new()));
        let notices_cb = notices.clone();
        router.set_notice_callback(Arc::new(move |n| {
            notices_cb.lock().unwrap().push(n);
        }));

        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/v1/responses", router.port());
        let tok = router.auth_token().to_string();

        let fire_spec = |tid: &'static str| {
            let c = client.clone();
            let u = url.clone();
            let t = tok.clone();
            async move {
                let r = c
                    .post(&u)
                    .bearer_auth(&t)
                    .header("thread-id", tid)
                    .header("x-codex-parent-thread-id", "root-1")
                    .header("x-openai-subagent", "collab_spawn")
                    .json(&json!({
                        "model": "seat:brain",
                        "input": [{ "role": "user", "content": tid }]
                    }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 200);
                let _ = r.text().await.unwrap();
            }
        };

        let root_task = {
            let c = client.clone();
            let u = url.clone();
            let t = tok.clone();
            async move {
                // Start root turn while all 2 specialist slots are busy and 2 more are queued.
                tokio::time::sleep(Duration::from_millis(25)).await;
                let t0 = Instant::now();
                let r = c
                    .post(&u)
                    .bearer_auth(&t)
                    .header("thread-id", "root-1")
                    .json(&json!({
                        "model": "seat:0",
                        "input": [{ "role": "user", "content": "ROOT_TURN" }]
                    }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 200);
                let text = r.text().await.unwrap();
                assert!(text.contains("root"));
                t0.elapsed()
            }
        };

        let (_, _, _, _, root_elapsed) = tokio::join!(
            fire_spec("spec-1"),
            fire_spec("spec-2"),
            fire_spec("spec-3"),
            fire_spec("spec-4"),
            root_task
        );

        assert_eq!(
            max_sub_concurrent.load(Ordering::SeqCst),
            2,
            "3-slot BRAIN must cap concurrent specialists to P-1 = 2"
        );
        assert!(
            root_elapsed < Duration::from_millis(80),
            "root turn must bypass specialist cap (took {:?})",
            root_elapsed
        );
        assert_eq!(sub_in_flight.load(Ordering::SeqCst), 0);

        let root_slots = root_slots_seen.lock().unwrap();
        assert_eq!(*root_slots, vec![Some(0)], "root turn must pin to id_slot=0 (S1)");
        let spec_slots = spec_slots_seen.lock().unwrap();
        assert_eq!(spec_slots.len(), 4);
        assert!(
            spec_slots.iter().all(|s| matches!(s, Some(1) | Some(2))),
            "specialists on 3-slot BRAIN must pin exclusively to slots 1..2 (never 0), got: {:?}",
            *spec_slots
        );

        let recorded = notices.lock().unwrap();
        assert!(
            recorded.iter().any(|n| n.kind == "brain_subagent_cap"),
            "expected brain_subagent_cap notice when 4 specialists hit 2-slot cap, got: {:?}",
            *recorded
        );

        router.shutdown();
    }

    fn meta_from(pairs: &[(&'static str, &'static str)]) -> RequestMeta {
        let mut hdrs = HeaderMap::new();
        for (k, v) in pairs {
            hdrs.insert(*k, HeaderValue::from_static(v));
        }
        extract_request_meta(&hdrs, &json!({}))
    }

    #[test]
    fn only_root_prefix_requests_occupy_brain_root_slot() {
        let root = meta_from(&[("thread-id", "root-1")]);
        assert!(root.occupies_root_slot());

        let root_compact = meta_from(&[
            ("thread-id", "root-1"),
            ("x-codex-parent-thread-id", "root-1"),
            ("x-openai-subagent", "compact"),
        ]);
        assert!(root_compact.occupies_root_slot());
        assert!(!root_compact.is_child_owned());

        let root_compact_no_parent =
            meta_from(&[("thread-id", "root-1"), ("x-openai-subagent", "compact")]);
        assert!(root_compact_no_parent.occupies_root_slot());

        let child_compact = meta_from(&[
            ("thread-id", "child-1"),
            ("x-codex-parent-thread-id", "root-1"),
            ("x-openai-subagent", "compact"),
        ]);
        assert!(!child_compact.is_spawned_subagent());
        assert!(child_compact.is_child_owned());
        assert!(!child_compact.occupies_root_slot());

        let spawned = meta_from(&[
            ("thread-id", "child-1"),
            ("x-codex-parent-thread-id", "root-1"),
            ("x-openai-subagent", "collab_spawn"),
        ]);
        assert!(!spawned.occupies_root_slot());

        // Root-owned helpers with a different prompt stay on BRAIN but off slot 0.
        let guardian = meta_from(&[("thread-id", "root-1"), ("x-openai-subagent", "guardian")]);
        assert!(!guardian.is_child_owned());
        assert!(!guardian.occupies_root_slot());
    }

    #[test]
    fn child_compaction_follows_child_off_brain() {
        let seats = sample_seats();
        let child_compact = meta_from(&[
            ("thread-id", "child-1"),
            ("x-codex-parent-thread-id", "root-1"),
            ("x-openai-subagent", "compact"),
        ]);
        let res = resolve_seat_for_request(
            &seats,
            "seat:0",
            &child_compact,
            false,
            SwarmMode::WorkerPool,
        )
        .unwrap();
        assert_eq!(res.seat.role, "worker");
        assert!(res.rerouted_from.is_some());
    }

    #[test]
    fn known_child_thread_and_request_kind_compaction_stay_off_root_slot() {
        let mut tracker = SeatGuardTracker::default();
        tracker.record_known_child("child-1");
        assert!(tracker.is_known_child("child-1"));
        assert!(!tracker.is_known_child("root-1"));

        // Even if Codex omits x-codex-parent-thread-id and uses request_kind="compaction",
        // known_child_thread keeps the child compaction off BRAIN slot 0.
        let meta_hdr = serde_json::json!({
            "thread_id": "child-1",
            "request_kind": "compaction"
        })
        .to_string();
        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            "x-codex-turn-metadata",
            HeaderValue::from_str(&meta_hdr).unwrap(),
        );
        let mut meta = extract_request_meta(&hdrs, &json!({}));
        assert!(meta.is_compaction());
        meta.known_child_thread = tracker.is_known_child(meta.thread_id.as_deref().unwrap());
        assert!(meta.is_child_owned());
        assert!(!meta.occupies_root_slot());
    }

    #[test]
    fn forked_history_child_stays_on_brain_off_slot_zero() {
        let mut seats = sample_seats();
        seats[0].parallel = 3;

        let turn_meta = json!({
            "thread_id": "child-fork",
            "parent_thread_id": "root-1",
            "history_initialization": "warm_fork",
            "forked_from_thread_id": "root-1"
        })
        .to_string();
        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            "x-codex-turn-metadata",
            HeaderValue::from_str(&turn_meta).unwrap(),
        );
        hdrs.insert("x-openai-subagent", HeaderValue::from_static("collab_spawn"));
        let meta = extract_request_meta(&hdrs, &json!({}));
        assert!(meta.is_forked_history());
        assert!(meta.is_child_owned());
        assert!(!meta.occupies_root_slot());

        let res = resolve_seat_for_request(&seats, "seat:0", &meta, false, SwarmMode::WorkerPool)
            .unwrap();
        assert_eq!(res.seat.role, "brain");
        assert!(res.rerouted_from.is_none());
    }

    #[test]
    fn brain_first_spills_default_spawns_past_spec_slots_consistently_across_sse_events() {
        let mut seats = sample_seats();
        seats[0].parallel = 3; // spec_slots = 2
        let policy = SeatPolicy::from_seats(SwarmMode::BrainFirst, &seats);
        let notices: Arc<Mutex<Vec<RouterNotice>>> = Arc::new(Mutex::new(Vec::new()));
        let notices_cb = notices.clone();

        let ctx = SseRewriteCtx {
            ns_map: HashMap::from([("spawn_agent".into(), "collaboration".into())]),
            seats,
            policy,
            brain_spec_in_flight: 0,
            brain_spec_assigned: Mutex::new(HashMap::new()),
            source_seat_id: "seat:0".into(),
            source_thread_id: Some("root-1".into()),
            notified_calls: Mutex::new(HashSet::new()),
            notice_cb: Some(Arc::new(move |n| {
                notices_cb.lock().unwrap().push(n);
            })),
        };

        let make_fc = |call_id: &str| {
            json!({
                "type": "function_call",
                "id": call_id,
                "call_id": call_id,
                "name": "spawn_agent",
                "arguments": r#"{"task_name":"sub","message":"Do work"}"#,
            })
        };

        let calls = [make_fc("c1"), make_fc("c2"), make_fc("c3"), make_fc("c4")];
        let mut done_types: Vec<String> = Vec::new();
        for fc in &calls {
            let line = format!(
                "data: {}",
                json!({ "type": "response.output_item.done", "item": fc })
            );
            let out = rewrite_sse_line_with_ctx(&line, &ctx);
            let v: Value = serde_json::from_str(out.strip_prefix("data: ").unwrap()).unwrap();
            let args: Value =
                serde_json::from_str(v["item"]["arguments"].as_str().unwrap()).unwrap();
            done_types.push(args["agent_type"].as_str().unwrap().to_string());
        }
        assert_eq!(done_types, vec!["specialist", "specialist", "worker", "worker"]);

        // response.completed repeats all 4 calls -> must preserve the exact same per-call_id assignment.
        let comp_line = format!(
            "data: {}",
            json!({ "type": "response.completed", "response": { "output": calls } })
        );
        let comp_out = rewrite_sse_line_with_ctx(&comp_line, &ctx);
        let comp_v: Value =
            serde_json::from_str(comp_out.strip_prefix("data: ").unwrap()).unwrap();
        let comp_types: Vec<String> = comp_v["response"]["output"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                let args: Value =
                    serde_json::from_str(item["arguments"].as_str().unwrap()).unwrap();
                args["agent_type"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(comp_types, done_types);

        let recorded = notices.lock().unwrap();
        let targets: Vec<Option<&str>> = recorded
            .iter()
            .map(|n| n.target_seat_id.as_deref())
            .collect();
        assert_eq!(
            targets,
            vec![
                Some("seat:brain"),
                Some("seat:brain"),
                Some("seat:worker"),
                Some("seat:worker"),
            ]
        );
    }

    #[test]
    fn brain_first_spills_explicit_fork_none_spawns_past_spec_slots() {
        let mut seats = sample_seats();
        seats[0].parallel = 3; // spec_slots = 2
        let policy = SeatPolicy::from_seats(SwarmMode::BrainFirst, &seats);

        let ctx = SseRewriteCtx {
            ns_map: HashMap::from([("spawn_agent".into(), "collaboration".into())]),
            seats,
            policy,
            brain_spec_in_flight: 0,
            brain_spec_assigned: Mutex::new(HashMap::new()),
            source_seat_id: "seat:0".into(),
            source_thread_id: Some("root-1".into()),
            notified_calls: Mutex::new(HashSet::new()),
            notice_cb: None,
        };

        let make_fc = |call_id: &str| {
            json!({
                "type": "function_call",
                "id": call_id,
                "call_id": call_id,
                "name": "spawn_agent",
                "arguments": if call_id == "c3" || call_id == "c4" {
                    r#"{"task_name":"sub","message":"Do work","fork_turns":"all"}"#
                } else {
                    r#"{"task_name":"sub","message":"Do work","fork_turns":"none"}"#
                },
            })
        };

        let calls = [make_fc("c1"), make_fc("c2"), make_fc("c3"), make_fc("c4")];
        let mut done_types: Vec<String> = Vec::new();
        for fc in &calls {
            let line = format!(
                "data: {}",
                json!({ "type": "response.output_item.done", "item": fc })
            );
            let out = rewrite_sse_line_with_ctx(&line, &ctx);
            let v: Value = serde_json::from_str(out.strip_prefix("data: ").unwrap()).unwrap();
            let args: Value =
                serde_json::from_str(v["item"]["arguments"].as_str().unwrap()).unwrap();
            done_types.push(args["agent_type"].as_str().unwrap().to_string());
            assert_eq!(args["fork_turns"], "none");
        }
        assert_eq!(done_types, vec!["specialist", "specialist", "worker", "worker"]);
    }

    #[tokio::test]
    async fn stalled_stream_read_timeout_releases_specialist_slot() {
        let req_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let req_count_c = req_count.clone();
        let brain_app = Router::new().route(
            "/v1/responses",
            post(move |Json(_body): Json<Value>| {
                let n = req_count_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move {
                    if n == 0 {
                        // First request sends one SSE chunk and then stalls indefinitely.
                        let stream = futures_util::stream::unfold(0u8, |step| async move {
                            match step {
                                0 => Some((
                                    Ok::<Bytes, std::io::Error>(Bytes::from(
                                        "data: {\"type\":\"response.created\"}\n\n",
                                    )),
                                    1,
                                )),
                                _ => {
                                    futures_util::future::pending::<()>().await;
                                    None
                                }
                            }
                        });
                        let mut resp = Response::new(Body::from_stream(stream));
                        resp.headers_mut().insert(
                            axum::http::header::CONTENT_TYPE,
                            HeaderValue::from_static("text/event-stream"),
                        );
                        resp
                    } else {
                        let mut resp = Response::new(Body::from(
                            "data: {\"type\":\"response.completed\"}\n\n",
                        ));
                        resp.headers_mut().insert(
                            axum::http::header::CONTENT_TYPE,
                            HeaderValue::from_static("text/event-stream"),
                        );
                        resp
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let brain_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, brain_app).await;
        });

        let router = start_seat_router_with_read_timeout(Duration::from_millis(120))
            .await
            .unwrap();
        // parallel=2 -> 1 root slot (0), 1 specialist slot (1).
        router.update_seats(vec![SeatTarget {
            seat_id: "seat:0".into(),
            alias: "BRAIN".into(),
            port: brain_port,
            upstream_model: "BRAIN".into(),
            role: "brain".into(),
            slot_idx: 0,
            vision: false,
            parallel: 2,
            slot_ctx: 0,
            reasoning_levels: Vec::new(),
        }]);
        router.set_swarm_mode(SwarmMode::BrainFirst);

        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/v1/responses", router.port());

        // First specialist stalls mid-stream -> read_timeout aborts stream and drops guard.
        let r1 = client
            .post(&url)
            .bearer_auth(router.auth_token())
            .header("thread-id", "spec-stalled")
            .header("x-codex-parent-thread-id", "root-1")
            .header("x-openai-subagent", "collab_spawn")
            .json(&json!({
                "model": "seat:brain",
                "input": [{ "role": "user", "content": "stall" }]
            }))
            .send()
            .await
            .unwrap();
        let _ = r1.text().await;

        // Second specialist must not hang behind the dead first request.
        let r2 = tokio::time::timeout(
            Duration::from_secs(2),
            client
                .post(&url)
                .bearer_auth(router.auth_token())
                .header("thread-id", "spec-next")
                .header("x-codex-parent-thread-id", "root-1")
                .header("x-openai-subagent", "collab_spawn")
                .json(&json!({
                    "model": "seat:brain",
                    "input": [{ "role": "user", "content": "ok" }]
                }))
                .send(),
        )
        .await
        .expect("slot should be released after read timeout")
        .unwrap();
        assert_eq!(r2.status(), 200);
        let body2 = r2.text().await.unwrap();
        assert!(body2.contains("response.completed"));

        router.shutdown();
    }

    #[test]
    fn spawn_agent_pins_model_and_clamps_reasoning_effort_across_mismatched_seats() {
        let mut seats = sample_seats();
        seats[0].reasoning_levels = vec!["low".into(), "medium".into(), "xhigh".into()];
        seats[0].parallel = 3;
        seats[1].reasoning_levels = vec![
            "none".into(),
            "minimal".into(),
            "low".into(),
            "medium".into(),
            "high".into(),
            "max".into(),
        ];
        let tiered = SeatPolicy::from_seats(SwarmMode::Tiered, &seats);

        // 1) Root on seat:0 (xhigh capable) spawns worker without reasoning_effort:
        //    must pin model=seat:worker + worker default effort (medium) so inherited xhigh never fails.
        let n1 = normalize_spawn_agent_arguments_for_source(
            r#"{"task_name":"w1","message":"Build CLI","agent_type":"worker","fork_turns":"none"}"#,
            &seats,
            tiered,
            false,
            Some("seat:0"),
        )
        .expect("should pin worker default effort across incompatible seats");
        let v1: Value = serde_json::from_str(&n1.arguments).unwrap();
        assert_eq!(v1["agent_type"], "worker");
        assert_eq!(v1["model"], "seat:worker");
        assert_eq!(v1["reasoning_effort"], "medium");

        // 2) Root on seat:0 spawns worker with explicit reasoning_effort="high" and NO model:
        //    must pin model=seat:worker (so Codex validates against seat:worker, NOT seat:0) and keep "high".
        let n2 = normalize_spawn_agent_arguments_for_source(
            r#"{"task_name":"w1","message":"Build CLI","agent_type":"worker","reasoning_effort":"high","fork_turns":"none"}"#,
            &seats,
            tiered,
            false,
            Some("seat:0"),
        )
        .expect("should pin model=seat:worker for explicit reasoning_effort");
        let v2: Value = serde_json::from_str(&n2.arguments).unwrap();
        assert_eq!(v2["model"], "seat:worker");
        assert_eq!(v2["reasoning_effort"], "high");

        // 3) Root spawns with reasoning_effort="high" and agent_type="default" (or omitted):
        //    must replace default -> worker, set fork_turns=none, pin model=seat:worker, keep "high".
        let n3 = normalize_spawn_agent_arguments_for_source(
            r#"{"task_name":"w2","message":"Tests","agent_type":"default","reasoning_effort":"high"}"#,
            &seats,
            tiered,
            false,
            Some("seat:0"),
        )
        .expect("should replace agent_type=default");
        let v3: Value = serde_json::from_str(&n3.arguments).unwrap();
        assert_eq!(v3["agent_type"], "worker");
        assert_eq!(v3["fork_turns"], "none");
        assert_eq!(v3["model"], "seat:worker");
        assert_eq!(v3["reasoning_effort"], "high");

        // 4) Unsupported effort on target seat is clamped cleanly:
        //    - xhigh on worker (max rank below xhigh is high) -> clamped to high
        //    - high on specialist/brain (low/medium/xhigh) -> clamped to medium
        let n4 = normalize_spawn_agent_arguments_for_source(
            r#"{"task_name":"w3","message":"Hard","agent_type":"worker","reasoning_effort":"xhigh","fork_turns":"none"}"#,
            &seats,
            tiered,
            false,
            Some("seat:0"),
        )
        .unwrap();
        let v4: Value = serde_json::from_str(&n4.arguments).unwrap();
        assert_eq!(v4["model"], "seat:worker");
        assert_eq!(v4["reasoning_effort"], "high");

        let n5 = normalize_spawn_agent_arguments_for_source(
            r#"{"task_name":"s1","message":"Arch","agent_type":"specialist","reasoning_effort":"high","fork_turns":"none"}"#,
            &seats,
            tiered,
            false,
            Some("seat:0"),
        )
        .unwrap();
        let v5: Value = serde_json::from_str(&n5.arguments).unwrap();
        assert_eq!(v5["model"], "seat:brain");
        assert_eq!(v5["reasoning_effort"], "medium");
    }

    #[test]
    fn sanitizes_exec_command_schema_when_blackwell_fs_mcp_is_present() {
        let wp_no_worker = SeatPolicy {
            mode: SwarmMode::WorkerPool,
            has_worker_seat: false,
            brain_parallel: 1,
        };
        let mut body = json!({
            "tools": [
                { "type": "function", "name": "exec_command", "description": "Run a shell command." },
                {
                    "type": "namespace",
                    "name": "mcp__blackwell",
                    "tools": [
                        { "type": "function", "name": "read_file" },
                        { "type": "function", "name": "fs_batch" },
                        { "type": "function", "name": "win_run_batch" }
                    ]
                }
            ]
        });
        normalize_responses_input(&mut body, wp_no_worker);
        let desc = body["tools"][0]["description"].as_str().unwrap();
        assert!(desc.contains("BLACKWELL OPS RULE (MANDATORY)"), "got: {desc}");
        assert!(desc.contains("fs_batch"));
        assert!(desc.contains("win_run_batch"));
        assert!(desc.contains("Run a shell command."));
    }
}
