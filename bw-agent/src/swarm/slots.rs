//! Sticky physical `id_slot` lease manager & zero-eviction wave admission queue.
//!
//! Design invariant for maximum `llama-server` throughput:
//! - Root BRAIN permanently owns `id_slot = 0` on the primary BRAIN engine.
//! - Each active subagent reserves and holds ONE physical `(engine, id_slot)`
//!   across its entire multi-turn task so its KV cache stays 100% hot.
//! - When requested subagents exceed available spare physical slots, excess
//!   subagents wait in a FIFO admission queue in Rust (never touching
//!   `llama-server`) until a running subagent finishes and drops its `SlotLease`.

use crate::policy::ToolPackPolicy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmMode {
    /// All subagents route to WORKER pool (if live); BRAIN stays dedicated to root.
    #[default]
    WorkerPool,
    /// `explorer`/`worker` -> WORKER; `specialist` -> BRAIN spare slots (reserving S0 for root).
    Tiered,
    /// `specialist`/`worker` -> BRAIN spare slots first; `explorer` -> WORKER if live.
    BrainFirst,
}

impl SwarmMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkerPool => "worker_pool",
            Self::Tiered => "tiered",
            Self::BrainFirst => "brain_first",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tiered" => Self::Tiered,
            "brain_first" | "brain-first" => Self::BrainFirst,
            _ => Self::WorkerPool,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Root,
    Explorer,
    Worker,
    Specialist,
}

impl AgentRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Explorer => "explorer",
            Self::Worker => "worker",
            Self::Specialist => "specialist",
        }
    }

    pub fn parse_subagent(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "worker" | "builder" | "editor" => Self::Worker,
            "specialist" | "expert" | "reviewer" => Self::Specialist,
            "explorer" | "research" | "reader" | _ => Self::Explorer,
        }
    }

    pub fn forces_read_only(self) -> bool {
        matches!(self, Self::Explorer)
    }

    /// Computes effective least-privilege tool packs for this role.
    pub fn effective_packs(self, base: &ToolPackPolicy) -> ToolPackPolicy {
        match self {
            Self::Root => base.clone(),
            Self::Explorer => ToolPackPolicy {
                fs: base.fs,
                edit: false,
                exec: false,
                win_diag: base.win_diag,
                win_admin: false,
                web: base.web,
                mcp: false,
                browser: false,
                swarm: false,
            },
            Self::Worker => ToolPackPolicy {
                fs: base.fs,
                edit: base.edit,
                exec: base.exec,
                win_diag: false,
                win_admin: false,
                web: false,
                mcp: false,
                browser: false,
                swarm: false,
            },
            Self::Specialist => ToolPackPolicy {
                fs: base.fs,
                edit: base.edit,
                exec: base.exec,
                win_diag: base.win_diag,
                win_admin: base.win_admin,
                web: base.web,
                mcp: base.mcp,
                browser: base.browser,
                swarm: false,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatSpec {
    pub seat_id: String,
    pub alias: String,
    /// `"brain"` or `"worker"`
    pub role: String,
    pub port: u16,
    pub model_name: String,
    pub parallel: usize,
    pub slot_ctx: u64,
    pub reasoning_levels: Vec<String>,
    pub vision: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub audio: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotCapacitySnapshot {
    pub swarm_mode: String,
    pub brain_spare_slots: usize,
    pub worker_slots: usize,
    pub total_subagent_slots: usize,
    pub active_leases: usize,
    pub queued_count: usize,
}

#[derive(Debug, Clone)]
struct PhysicalSlot {
    seat: SeatSpec,
    slot_id: i32,
    is_brain_pool: bool,
    leased: bool,
}

struct PoolState {
    mode: SwarmMode,
    slots: Vec<PhysicalSlot>,
    next_ticket: u64,
    wait_queue: VecDeque<u64>,
}

pub struct SlotLeasePool {
    state: Arc<Mutex<PoolState>>,
    notify: Arc<Notify>,
}

/// RAII lease holding a physical `(SeatSpec, id_slot)` until the subagent ends.
pub struct SlotLease {
    pool_state: Arc<Mutex<PoolState>>,
    notify: Arc<Notify>,
    slot_idx: usize,
    pub seat: SeatSpec,
    pub slot_id: i32,
}

impl Drop for SlotLease {
    fn drop(&mut self) {
        {
            let mut st = self.pool_state.lock();
            if let Some(slot) = st.slots.get_mut(self.slot_idx) {
                slot.leased = false;
            }
        }
        self.notify.notify_waiters();
    }
}

/// RAII reservation in the FIFO admission queue so overflow spawns immediately
/// reflect accurate `queued_count` and never leak tickets if cancelled/dropped early.
pub struct QueueTicket {
    pool_state: Arc<Mutex<PoolState>>,
    notify: Arc<Notify>,
    ticket: u64,
    initial_pos: usize,
    consumed: bool,
}

impl QueueTicket {
    pub fn initial_position(&self) -> usize {
        self.initial_pos
    }

    fn into_ticket(mut self) -> u64 {
        self.consumed = true;
        self.ticket
    }
}

impl Drop for QueueTicket {
    fn drop(&mut self) {
        if !self.consumed {
            {
                let mut st = self.pool_state.lock();
                st.wait_queue.retain(|&x| x != self.ticket);
            }
            self.notify.notify_waiters();
        }
    }
}

pub enum SlotReservation {
    Leased(SlotLease),
    Queued(QueueTicket),
    NoSlots,
}

impl SlotLeasePool {
    /// Builds the physical subagent slot table from live `SeatSpec`s.
    ///
    /// - Primary BRAIN (`role == "brain"` or first engine): reserves `id_slot = 0`
    ///   for root and exposes `1..parallel` as specialist slots.
    /// - WORKER engines (`role == "worker"`): exposes `0..parallel` as worker slots.
    /// - Single-engine `parallel == 1` fallback: exposes 1 serialized slot (`id_slot = 0`)
    ///   so single-slot workstations can still run sequential subagents while root waits.
    pub fn new(seats: Vec<SeatSpec>, mode: SwarmMode) -> Self {
        let mut slots = Vec::new();
        let brain_seat_id = seats
            .iter()
            .find(|s| s.role.eq_ignore_ascii_case("brain"))
            .or_else(|| seats.first())
            .map(|s| s.seat_id.clone());

        for seat in &seats {
            let par = seat.parallel.max(1);
            let is_primary_brain = brain_seat_id.as_deref() == Some(seat.seat_id.as_str());
            if is_primary_brain {
                // S0 is permanently owned by root; spare slots start at 1.
                for slot_id in 1..par {
                    slots.push(PhysicalSlot {
                        seat: seat.clone(),
                        slot_id: slot_id as i32,
                        is_brain_pool: true,
                        leased: false,
                    });
                }
            } else {
                for slot_id in 0..par {
                    slots.push(PhysicalSlot {
                        seat: seat.clone(),
                        slot_id: slot_id as i32,
                        is_brain_pool: seat.role.eq_ignore_ascii_case("brain"),
                        leased: false,
                    });
                }
            }
        }

        // Single-slot fallback when only one parallel=1 engine is live.
        if slots.is_empty() {
            if let Some(first) = seats.first() {
                slots.push(PhysicalSlot {
                    seat: first.clone(),
                    slot_id: 0,
                    is_brain_pool: true,
                    leased: false,
                });
            }
        }

        Self {
            state: Arc::new(Mutex::new(PoolState {
                mode,
                slots,
                next_ticket: 1,
                wait_queue: VecDeque::new(),
            })),
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn capacity_snapshot(&self) -> SlotCapacitySnapshot {
        let st = self.state.lock();
        let brain_spare_slots = st.slots.iter().filter(|s| s.is_brain_pool).count();
        let worker_slots = st.slots.iter().filter(|s| !s.is_brain_pool).count();
        let active_leases = st.slots.iter().filter(|s| s.leased).count();
        SlotCapacitySnapshot {
            swarm_mode: st.mode.as_str().to_string(),
            brain_spare_slots,
            worker_slots,
            total_subagent_slots: st.slots.len(),
            active_leases,
            queued_count: st.wait_queue.len(),
        }
    }

    /// Synchronously claims a free slot or enqueues a FIFO ticket so callers such as
    /// `spawn_agents` report accurate `active_leases` / `queued_count` immediately.
    pub fn reserve_now(&self, role: AgentRole) -> SlotReservation {
        let mut st = self.state.lock();
        if st.slots.is_empty() {
            return SlotReservation::NoSlots;
        }
        if st.wait_queue.is_empty() {
            if let Some(idx) = pick_free_slot_index(&st.slots, st.mode, role) {
                st.slots[idx].leased = true;
                let seat = st.slots[idx].seat.clone();
                let slot_id = st.slots[idx].slot_id;
                return SlotReservation::Leased(SlotLease {
                    pool_state: self.state.clone(),
                    notify: self.notify.clone(),
                    slot_idx: idx,
                    seat,
                    slot_id,
                });
            }
        }
        let ticket = st.next_ticket;
        st.next_ticket += 1;
        st.wait_queue.push_back(ticket);
        let pos = st.wait_queue.len();
        SlotReservation::Queued(QueueTicket {
            pool_state: self.state.clone(),
            notify: self.notify.clone(),
            ticket,
            initial_pos: pos,
            consumed: false,
        })
    }

    /// Acquires a sticky physical `(SeatSpec, id_slot)` lease for `role`.
    /// Calls `on_queued(position)` once if the subagent must wait in the wave
    /// admission queue until a physical slot frees up.
    pub async fn acquire<F>(
        &self,
        role: AgentRole,
        cancel: CancellationToken,
        on_queued: F,
    ) -> Result<SlotLease, String>
    where
        F: FnMut(usize),
    {
        self.acquire_with_ticket(role, cancel, None, on_queued).await
    }

    /// Same as `acquire`, continuing an already-reserved FIFO `QueueTicket`.
    pub async fn acquire_with_ticket<F>(
        &self,
        role: AgentRole,
        cancel: CancellationToken,
        pre_ticket: Option<QueueTicket>,
        mut on_queued: F,
    ) -> Result<SlotLease, String>
    where
        F: FnMut(usize),
    {
        let mut my_ticket: Option<u64> = None;
        if let Some(qt) = pre_ticket {
            let pos = qt.initial_position();
            my_ticket = Some(qt.into_ticket());
            on_queued(pos);
        }

        loop {
            if cancel.is_cancelled() {
                if let Some(t) = my_ticket {
                    self.remove_ticket(t);
                }
                return Err("Cancelled while waiting for physical slot".to_string());
            }

            let notified = self.notify.notified();
            {
                let mut st = self.state.lock();
                if st.slots.is_empty() {
                    if let Some(t) = my_ticket {
                        st.wait_queue.retain(|&x| x != t);
                        drop(st);
                        self.notify.notify_waiters();
                    }
                    return Err("No running llama-server engine slots available for swarm".to_string());
                }

                let is_front = match my_ticket {
                    None => st.wait_queue.is_empty(),
                    Some(t) => st.wait_queue.front().copied() == Some(t),
                };

                if is_front {
                    if let Some(idx) = pick_free_slot_index(&st.slots, st.mode, role) {
                        if let Some(t) = my_ticket {
                            st.wait_queue.retain(|&x| x != t);
                        }
                        st.slots[idx].leased = true;
                        let seat = st.slots[idx].seat.clone();
                        let slot_id = st.slots[idx].slot_id;
                        // Wake next waiter in case another slot is also free.
                        self.notify.notify_waiters();
                        return Ok(SlotLease {
                            pool_state: self.state.clone(),
                            notify: self.notify.clone(),
                            slot_idx: idx,
                            seat,
                            slot_id,
                        });
                    }
                }

                if my_ticket.is_none() {
                    let ticket = st.next_ticket;
                    st.next_ticket += 1;
                    st.wait_queue.push_back(ticket);
                    my_ticket = Some(ticket);
                    let pos = st.wait_queue.len();
                    drop(st);
                    on_queued(pos);
                }
            }

            tokio::select! {
                _ = cancel.cancelled() => {
                    if let Some(t) = my_ticket {
                        self.remove_ticket(t);
                    }
                    return Err("Cancelled while waiting for physical slot".to_string());
                }
                _ = notified => {}
            }
        }
    }

    fn remove_ticket(&self, ticket: u64) {
        {
            let mut st = self.state.lock();
            st.wait_queue.retain(|&x| x != ticket);
        }
        self.notify.notify_waiters();
    }
}

/// Default native `llama-server` hard thinking token cap per role.
/// Prevents local reasoning models from burning 3-4 minutes in 30k-token thinking loops.
pub fn default_reasoning_budget_tokens(role: AgentRole) -> Option<i32> {
    match role {
        AgentRole::Explorer => Some(1536),
        AgentRole::Worker => Some(2560),
        AgentRole::Specialist => Some(6144),
        AgentRole::Root => None,
    }
}

/// Canonical reasoning-effort ladder from lowest to highest compute.
const EFFORT_LADDER: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn effort_rank(level: &str) -> Option<usize> {
    let low = level.trim().to_ascii_lowercase();
    EFFORT_LADDER.iter().position(|&k| k == low)
}

/// Resolves and clamps a subagent's `reasoning_effort` against the target seat's
/// `/props`-reported `supported` levels so subagents never fall back to unbounded
/// reasoning when `spawn_agents` omits `reasoning_effort`.
///
/// Defaults when omitted:
/// - `Explorer` / `Worker`: `"low"` (fast, focused tool execution)
/// - `Specialist`: inherits `root_effort` if provided, else `"medium"`
pub fn resolve_reasoning_effort(
    requested: Option<&str>,
    role: AgentRole,
    root_effort: Option<&str>,
    supported: &[String],
) -> Option<String> {
    if supported.is_empty() {
        return None;
    }

    let desired = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match role {
            AgentRole::Specialist => root_effort
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("medium"),
            AgentRole::Explorer | AgentRole::Worker => "low",
            AgentRole::Root => root_effort
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("medium"),
        });

    if let Some(exact) = supported.iter().find(|s| s.eq_ignore_ascii_case(desired)) {
        return Some(exact.clone());
    }

    if let Some(target_rank) = effort_rank(desired) {
        // Prefer the highest supported level <= target_rank (never accidentally escalate).
        let mut best_le: Option<(usize, &String)> = None;
        let mut best_gt: Option<(usize, &String)> = None;
        for cand in supported {
            if let Some(r) = effort_rank(cand) {
                if r <= target_rank {
                    if best_le.is_none_or(|(br, _)| r > br) {
                        best_le = Some((r, cand));
                    }
                } else if best_gt.is_none_or(|(br, _)| r < br) {
                    best_gt = Some((r, cand));
                }
            }
        }
        if let Some((_, c)) = best_le.or(best_gt) {
            return Some(c.clone());
        }
    }

    supported.first().cloned()
}

fn pick_free_slot_index(slots: &[PhysicalSlot], mode: SwarmMode, role: AgentRole) -> Option<usize> {
    let has_worker_pool = slots.iter().any(|s| !s.is_brain_pool);
    let has_brain_spare = slots.iter().any(|s| s.is_brain_pool);

    let prefer_brain = match mode {
        SwarmMode::WorkerPool => !has_worker_pool,
        SwarmMode::Tiered => matches!(role, AgentRole::Specialist) && has_brain_spare,
        SwarmMode::BrainFirst => {
            !matches!(role, AgentRole::Explorer) && has_brain_spare
        }
    };

    // First pass: preferred pool.
    if let Some(idx) = slots
        .iter()
        .position(|s| !s.leased && s.is_brain_pool == prefer_brain)
    {
        return Some(idx);
    }

    // Fallback: in WorkerPool mode, strictly keep BRAIN spare slots untouched
    // when a WORKER engine exists (wait for a WORKER slot instead of evicting/stealing BRAIN).
    if mode == SwarmMode::WorkerPool && has_worker_pool {
        return None;
    }

    // In Tiered/BrainFirst, allow overflow to the other pool if free.
    slots.iter().position(|s| !s.leased)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(id: &str, role: &str, port: u16, parallel: usize) -> SeatSpec {
        SeatSpec {
            seat_id: id.into(),
            alias: role.to_uppercase(),
            role: role.into(),
            port,
            model_name: role.into(),
            parallel,
            slot_ctx: 32_768,
            reasoning_levels: vec![],
            vision: false,
            video: false,
            audio: false,
        }
    }

    #[tokio::test]
    async fn sticky_slot_pool_reserves_brain_s0_and_queues_overflow_without_double_lease() {
        // 2x BRAIN (S0=root, S1=specialist) + 2x WORKER (S0, S1)
        let pool = Arc::new(SlotLeasePool::new(
            vec![seat("seat:0", "brain", 8080, 2), seat("seat:1", "worker", 8081, 2)],
            SwarmMode::Tiered,
        ));
        let cap = pool.capacity_snapshot();
        assert_eq!(cap.brain_spare_slots, 1);
        assert_eq!(cap.worker_slots, 2);
        assert_eq!(cap.total_subagent_slots, 3);

        // Specialist gets BRAIN S1 (never S0!).
        let spec_lease = pool
            .acquire(AgentRole::Specialist, CancellationToken::new(), |_| {})
            .await
            .unwrap();
        assert_eq!(spec_lease.seat.seat_id, "seat:0");
        assert_eq!(spec_lease.slot_id, 1);

        // Two workers fill WORKER S0 & S1.
        let w1 = pool
            .acquire(AgentRole::Worker, CancellationToken::new(), |_| {})
            .await
            .unwrap();
        let w2 = pool
            .acquire(AgentRole::Worker, CancellationToken::new(), |_| {})
            .await
            .unwrap();
        assert_eq!(w1.seat.seat_id, "seat:1");
        assert_eq!(w2.seat.seat_id, "seat:1");
        assert_ne!(w1.slot_id, w2.slot_id);

        // 4th subagent queues until w1 finishes & drops its lease.
        let queued_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let qf = queued_flag.clone();
        let pool_c = pool.clone();
        let waiter = tokio::spawn(async move {
            pool_c
                .acquire(AgentRole::Worker, CancellationToken::new(), move |pos| {
                    assert!(pos >= 1);
                    qf.store(true, std::sync::atomic::Ordering::SeqCst);
                })
                .await
                .unwrap()
        });

        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(queued_flag.load(std::sync::atomic::Ordering::SeqCst));
        let released_slot = w1.slot_id;
        drop(w1);

        let w3 = waiter.await.unwrap();
        assert_eq!(w3.seat.seat_id, "seat:1");
        assert_eq!(w3.slot_id, released_slot);

        drop(w2);
        drop(w3);
        drop(spec_lease);
        assert_eq!(pool.capacity_snapshot().active_leases, 0);
    }

    #[test]
    fn resolve_reasoning_effort_defaults_and_clamps_without_escalating() {
        let brain_levels = vec!["low".into(), "medium".into(), "xhigh".into()];
        let worker_levels = vec![
            "none".into(),
            "minimal".into(),
            "low".into(),
            "medium".into(),
            "high".into(),
            "max".into(),
        ];

        // Workers & explorers default to "low" when omitted.
        assert_eq!(
            resolve_reasoning_effort(None, AgentRole::Worker, Some("xhigh"), &worker_levels),
            Some("low".into())
        );
        assert_eq!(
            resolve_reasoning_effort(None, AgentRole::Explorer, Some("xhigh"), &worker_levels),
            Some("low".into())
        );
        // Specialist inherits root effort or defaults to "medium".
        assert_eq!(
            resolve_reasoning_effort(None, AgentRole::Specialist, Some("low"), &brain_levels),
            Some("low".into())
        );
        assert_eq!(
            resolve_reasoning_effort(None, AgentRole::Specialist, None, &brain_levels),
            Some("medium".into())
        );
        // Requested "high" on [low, medium, xhigh] clamps down to "medium" (never escalates to xhigh).
        assert_eq!(
            resolve_reasoning_effort(Some("high"), AgentRole::Specialist, None, &brain_levels),
            Some("medium".into())
        );
        // Unsupported seat returns None.
        assert_eq!(
            resolve_reasoning_effort(Some("low"), AgentRole::Worker, None, &[]),
            None
        );
    }

    #[test]
    fn reserve_now_reports_immediate_active_leases_and_queued_count_with_raii_cleanup() {
        let pool = SlotLeasePool::new(
            vec![seat("seat:0", "brain", 8080, 1), seat("seat:1", "worker", 8081, 2)],
            SwarmMode::WorkerPool,
        );
        let r1 = pool.reserve_now(AgentRole::Worker);
        let r2 = pool.reserve_now(AgentRole::Worker);
        let r3 = pool.reserve_now(AgentRole::Worker);
        assert!(matches!(r1, SlotReservation::Leased(_)));
        assert!(matches!(r2, SlotReservation::Leased(_)));
        assert!(matches!(r3, SlotReservation::Queued(_)));

        let snap = pool.capacity_snapshot();
        assert_eq!(snap.active_leases, 2);
        assert_eq!(snap.queued_count, 1);

        drop(r3);
        assert_eq!(pool.capacity_snapshot().queued_count, 0);
        drop(r1);
        drop(r2);
        assert_eq!(pool.capacity_snapshot().active_leases, 0);
    }

    #[test]
    fn parse_subagent_fails_closed_to_explorer() {
        assert_eq!(AgentRole::parse_subagent("worker"), AgentRole::Worker);
        assert_eq!(AgentRole::parse_subagent("specialist"), AgentRole::Specialist);
        assert_eq!(AgentRole::parse_subagent("explorer"), AgentRole::Explorer);
        assert_eq!(AgentRole::parse_subagent(""), AgentRole::Explorer);
        assert_eq!(AgentRole::parse_subagent("unknown-role"), AgentRole::Explorer);
    }
}
