//! Pure-Rust 5-field cron parser and persistent automation scheduler
//! (one-shot timers and recurring cron jobs with unattended safety defaults).

use crate::llm::BoxFuture;
use crate::policy::PolicyMode;
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Timelike, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const DEFAULT_TICK_INTERVAL: Duration = Duration::from_secs(1);
const MIN_TICK_INTERVAL: Duration = Duration::from_millis(1);
const MAX_CRON_SEARCH_YEARS: i32 = 28;
static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);
static SCHEDULE_ID_SEQ: AtomicU64 = AtomicU64::new(1);

/// Parsed 5-field cron expression (`minute hour dom month dow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: BTreeSet<u32>,
    hours: BTreeSet<u32>,
    doms: BTreeSet<u32>,
    months: BTreeSet<u32>,
    dows: BTreeSet<u32>,
    dom_wildcard: bool,
    dow_wildcard: bool,
}

impl CronSchedule {
    /// Parses a standard 5-field cron expression (`minute hour dom month dow`).
    ///
    /// Supports `*`, `*/step`, `a-b`, `a-b/step`, comma lists, and single
    /// values. Sunday is accepted as both `0` and `7` (normalized to `0`).
    pub fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "Invalid cron expression '{expr}': expected 5 fields (minute hour dom month dow), got {}",
                fields.len()
            ));
        }

        let minutes = parse_cron_field(fields[0], 0, 59, false, "minute")?.0;
        let hours = parse_cron_field(fields[1], 0, 23, false, "hour")?.0;
        let (doms, dom_wildcard) = parse_cron_field(fields[2], 1, 31, false, "day-of-month")?;
        let months = parse_cron_field(fields[3], 1, 12, false, "month")?.0;
        let (dows, dow_wildcard) = parse_cron_field(fields[4], 0, 7, true, "day-of-week")?;

        Ok(Self {
            minutes,
            hours,
            doms,
            months,
            dows,
            dom_wildcard,
            dow_wildcard,
        })
    }

    /// Returns `true` if `dt` (UTC) satisfies this cron expression.
    ///
    /// Uses standard cron DOM/DOW semantics: if both DOM and DOW are
    /// restricted (neither is `*`), a date matches if either matches. If one
    /// is `*`, only the other must match.
    pub fn matches(&self, dt: DateTime<Utc>) -> bool {
        if !self.minutes.contains(&dt.minute())
            || !self.hours.contains(&dt.hour())
            || !self.months.contains(&dt.month())
        {
            return false;
        }

        let dom_match = self.doms.contains(&dt.day());
        let dow = dt.weekday().num_days_from_sunday(); // Sun = 0 .. Sat = 6
        let dow_match = self.dows.contains(&dow);

        if !self.dom_wildcard && !self.dow_wildcard {
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }

    /// Returns the earliest minute strictly after `after` matching this cron
    /// expression, or `None` if no matching timestamp exists within the search
    /// horizon.
    pub fn next_run_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let base_naive = after
            .naive_utc()
            .with_second(0)?
            .with_nanosecond(0)?
            .checked_add_signed(TimeDelta::minutes(1))?;

        let max_year = base_naive.year().saturating_add(MAX_CRON_SEARCH_YEARS);
        let mut year = base_naive.year();
        let mut month = base_naive.month();
        let mut day = base_naive.day();
        let mut hour = base_naive.hour();
        let mut minute = base_naive.minute();

        while year <= max_year {
            if !self.months.contains(&month) {
                month += 1;
                day = 1;
                hour = 0;
                minute = 0;
                if month > 12 {
                    year += 1;
                    month = 1;
                }
                continue;
            }

            let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else {
                month += 1;
                day = 1;
                hour = 0;
                minute = 0;
                if month > 12 {
                    year += 1;
                    month = 1;
                }
                continue;
            };

            let dom_match = self.doms.contains(&day);
            let dow_match = self.dows.contains(&date.weekday().num_days_from_sunday());
            let day_ok = if !self.dom_wildcard && !self.dow_wildcard {
                dom_match || dow_match
            } else {
                dom_match && dow_match
            };

            if !day_ok {
                day += 1;
                hour = 0;
                minute = 0;
                continue;
            }

            if !self.hours.contains(&hour) {
                hour += 1;
                minute = 0;
                if hour > 23 {
                    day += 1;
                    hour = 0;
                }
                continue;
            }

            if !self.minutes.contains(&minute) {
                minute += 1;
                if minute > 59 {
                    hour += 1;
                    minute = 0;
                    if hour > 23 {
                        day += 1;
                        hour = 0;
                    }
                }
                continue;
            }

            let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(
                NaiveDateTime::new(date, time),
                Utc,
            ));
        }

        None
    }
}

fn parse_cron_field(
    raw: &str,
    min: u32,
    max: u32,
    is_dow: bool,
    label: &str,
) -> Result<(BTreeSet<u32>, bool), String> {
    if raw.is_empty() {
        return Err(format!("Empty cron {label} field"));
    }

    let is_wildcard = raw == "*";
    let mut values = BTreeSet::new();

    for part in raw.split(',') {
        if part.is_empty() {
            return Err(format!("Invalid empty item in cron {label} field '{raw}'"));
        }

        let mut slash_iter = part.split('/');
        let base = slash_iter.next().unwrap_or_default();
        let step_str = slash_iter.next();
        if slash_iter.next().is_some() {
            return Err(format!("Invalid step syntax '{part}' in cron {label} field"));
        }

        let step: u32 = match step_str {
            Some(s) => {
                let parsed: u32 = s.parse().map_err(|_| {
                    format!("Invalid step '{s}' in cron {label} field '{raw}'")
                })?;
                if parsed == 0 {
                    return Err(format!("Step must be >= 1 in cron {label} field '{raw}'"));
                }
                parsed
            }
            None => 1,
        };

        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((lo_s, hi_s)) = base.split_once('-') {
            let lo = parse_cron_value(lo_s, min, max, label)?;
            let hi = parse_cron_value(hi_s, min, max, label)?;
            if lo > hi {
                return Err(format!(
                    "Invalid range '{base}' (start > end) in cron {label} field"
                ));
            }
            (lo, hi)
        } else {
            if step_str.is_some() {
                return Err(format!(
                    "Invalid step target '{base}' in cron {label} field '{raw}'; use '*/step' or 'a-b/step'"
                ));
            }
            let val = parse_cron_value(base, min, max, label)?;
            (val, val)
        };

        let mut cur = start;
        while cur <= end {
            let normalized = if is_dow && cur == 7 { 0 } else { cur };
            values.insert(normalized);
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    if values.is_empty() {
        return Err(format!("Cron {label} field '{raw}' matched no values"));
    }

    Ok((values, is_wildcard))
}

fn parse_cron_value(raw: &str, min: u32, max: u32, label: &str) -> Result<u32, String> {
    let val: u32 = raw
        .parse()
        .map_err(|_| format!("Invalid integer '{raw}' in cron {label} field"))?;
    if val < min || val > max {
        return Err(format!(
            "Value {val} out of range ({min}..={max}) in cron {label} field"
        ));
    }
    Ok(val)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    OneShot,
    Cron,
}

/// Safe unattended policy modes for scheduled executions.
/// Scheduled runs default to `ReadOnly` and can never wait on interactive approvals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SchedulePolicyMode {
    #[default]
    ReadOnly,
    Block,
}

impl SchedulePolicyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Block => "block",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "readonly" | "read-only" | "read_only" => Ok(Self::ReadOnly),
            "block" => Ok(Self::Block),
            other => Err(format!(
                "Invalid policy_mode '{other}': unattended schedules only allow 'readonly' or 'block'"
            )),
        }
    }

    pub fn to_policy_mode(self) -> PolicyMode {
        match self {
            Self::ReadOnly => PolicyMode::ReadOnly,
            Self::Block => PolicyMode::Block,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleEntry {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub kind: ScheduleKind,
    pub duration_seconds: Option<u64>,
    pub cron_expression: Option<String>,
    pub enabled: bool,
    pub max_iterations: Option<u32>,
    pub iterations_run: u32,
    pub policy_mode: SchedulePolicyMode,
    pub created_at_ms: i64,
    pub next_run_at_ms: Option<i64>,
    pub last_run_at_ms: Option<i64>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
}

pub type ScheduleTriggerFn = Arc<
    dyn Fn(ScheduleEntry, CancellationToken) -> BoxFuture<'static, Result<String, String>>
        + Send
        + Sync,
>;

struct SchedulerState {
    entries: Vec<ScheduleEntry>,
    cancel_token: CancellationToken,
    ticker_handle: Option<JoinHandle<()>>,
    trigger_handles: Vec<JoinHandle<()>>,
}

struct SchedulerInner {
    store_path: PathBuf,
    trigger: ScheduleTriggerFn,
    tick_interval: Duration,
    state: Mutex<SchedulerState>,
}

impl SchedulerInner {
    fn persist(&self, entries: &[ScheduleEntry]) -> Result<(), String> {
        write_entries_atomic(&self.store_path, entries)
    }

    fn shutdown(&self) {
        let (cancel_token, ticker_handle, trigger_handles) = {
            let mut state = self.state.lock();
            let cancel_token = state.cancel_token.clone();
            let ticker_handle = state.ticker_handle.take();
            let trigger_handles = std::mem::take(&mut state.trigger_handles);
            (cancel_token, ticker_handle, trigger_handles)
        };
        cancel_token.cancel();
        if let Some(handle) = ticker_handle {
            handle.abort();
        }
        for handle in trigger_handles {
            handle.abort();
        }
    }

    fn tick_once_at(self: &Arc<Self>, now: DateTime<Utc>) -> Vec<ScheduleEntry> {
        let now_ms = now.timestamp_millis();
        let mut fired = Vec::new();
        let (cancel_token, persist_result) = {
            let mut state = self.state.lock();
            state.trigger_handles.retain(|h| !h.is_finished());

            for entry in &mut state.entries {
                if !entry.enabled {
                    continue;
                }
                let Some(due_ms) = entry.next_run_at_ms else {
                    continue;
                };
                if due_ms > now_ms {
                    continue;
                }

                entry.iterations_run = entry.iterations_run.saturating_add(1);
                entry.last_run_at_ms = Some(now_ms);
                entry.last_status = Some("running".to_string());
                entry.last_error = None;

                match entry.kind {
                    ScheduleKind::OneShot => {
                        entry.enabled = false;
                        entry.next_run_at_ms = None;
                    }
                    ScheduleKind::Cron => {
                        if entry
                            .max_iterations
                            .is_some_and(|max| entry.iterations_run >= max)
                        {
                            entry.enabled = false;
                            entry.next_run_at_ms = None;
                        } else if let Some(ref expr) = entry.cron_expression {
                            match CronSchedule::parse(expr)
                                .ok()
                                .and_then(|c| c.next_run_after(now))
                            {
                                Some(next_dt) => entry.next_run_at_ms = Some(next_dt.timestamp_millis()),
                                None => {
                                    entry.enabled = false;
                                    entry.next_run_at_ms = None;
                                }
                            }
                        } else {
                            entry.enabled = false;
                            entry.next_run_at_ms = None;
                        }
                    }
                }

                fired.push(entry.clone());
            }

            let persist_result = if !fired.is_empty() {
                self.persist(&state.entries)
            } else {
                Ok(())
            };
            (state.cancel_token.clone(), persist_result)
        };

        if let Err(err) = persist_result {
            log::warn!("[bw-agent/scheduler] failed to persist fired schedules: {err}");
        }

        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            for entry in &fired {
                let inner = Arc::clone(self);
                let trigger = Arc::clone(&self.trigger);
                let child_cancel = cancel_token.child_token();
                let entry_for_task = entry.clone();
                let entry_id = entry.id.clone();

                let handle = rt.spawn(async move {
                    let result = (trigger)(entry_for_task, child_cancel).await;
                    let mut state = inner.state.lock();
                    if let Some(target) = state.entries.iter_mut().find(|e| e.id == entry_id) {
                        match result {
                            Ok(_) => {
                                target.last_status = Some("ok".to_string());
                                target.last_error = None;
                            }
                            Err(err) => {
                                target.last_status = Some("error".to_string());
                                target.last_error = Some(err);
                            }
                        }
                        if let Err(e) = inner.persist(&state.entries) {
                            log::warn!(
                                "[bw-agent/scheduler] failed to persist completion for '{entry_id}': {e}"
                            );
                        }
                    }
                });

                self.state.lock().trigger_handles.push(handle);
            }
        }

        fired
    }
}

/// Persistent scheduler managing one-shot timers and 5-field cron automations.
pub struct AutomationScheduler {
    inner: Arc<SchedulerInner>,
}

impl AutomationScheduler {
    pub fn new(store_path: PathBuf, trigger: ScheduleTriggerFn) -> Self {
        let entries = load_entries(&store_path);
        Self {
            inner: Arc::new(SchedulerInner {
                store_path,
                trigger,
                tick_interval: DEFAULT_TICK_INTERVAL,
                state: Mutex::new(SchedulerState {
                    entries,
                    cancel_token: CancellationToken::new(),
                    ticker_handle: None,
                    trigger_handles: Vec::new(),
                }),
            }),
        }
    }

    /// Configures the background ticker polling interval (for deterministic tests).
    pub fn with_tick_interval(mut self, interval: Duration) -> Self {
        let clamped = interval.max(MIN_TICK_INTERVAL);
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.tick_interval = clamped;
        }
        self
    }

    pub fn store_path(&self) -> &Path {
        &self.inner.store_path
    }

    /// Spawns the background tokio ticker if it is not already running.
    pub fn start(&self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            log::warn!("[bw-agent/scheduler] start() called outside a tokio runtime");
            return;
        };

        let mut state = self.inner.state.lock();
        if state
            .ticker_handle
            .as_ref()
            .is_some_and(|h| !h.is_finished())
        {
            return;
        }

        if state.cancel_token.is_cancelled() {
            state.cancel_token = CancellationToken::new();
        }
        let cancel = state.cancel_token.clone();
        let interval = self.inner.tick_interval;
        let inner = Arc::clone(&self.inner);

        let handle = rt.spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(interval) => {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let _ = inner.tick_once_at(Utc::now());
                    }
                }
            }
        });
        state.ticker_handle = Some(handle);
    }

    pub fn is_running(&self) -> bool {
        self.inner
            .state
            .lock()
            .ticker_handle
            .as_ref()
            .is_some_and(|h| !h.is_finished())
    }

    pub fn add_one_shot(
        &self,
        name: String,
        prompt: String,
        duration_seconds: u64,
        policy_mode: SchedulePolicyMode,
    ) -> Result<ScheduleEntry, String> {
        let name = validate_non_empty(&name, "name")?;
        let prompt = validate_non_empty(&prompt, "prompt")?;
        if duration_seconds < 1 {
            return Err("duration_seconds must be >= 1".to_string());
        }
        let secs_i64 = i64::try_from(duration_seconds)
            .map_err(|_| "duration_seconds is too large".to_string())?;
        let delta = TimeDelta::try_seconds(secs_i64)
            .ok_or_else(|| "duration_seconds overflows timestamp range".to_string())?;

        let now = Utc::now();
        let next_run = now
            .checked_add_signed(delta)
            .ok_or_else(|| "duration_seconds overflows timestamp range".to_string())?;
        let now_ms = now.timestamp_millis();

        let entry = ScheduleEntry {
            id: next_schedule_id(now_ms),
            name,
            prompt,
            kind: ScheduleKind::OneShot,
            duration_seconds: Some(duration_seconds),
            cron_expression: None,
            enabled: true,
            max_iterations: None,
            iterations_run: 0,
            policy_mode,
            created_at_ms: now_ms,
            next_run_at_ms: Some(next_run.timestamp_millis()),
            last_run_at_ms: None,
            last_status: None,
            last_error: None,
        };

        let mut state = self.inner.state.lock();
        state.entries.push(entry.clone());
        if let Err(err) = self.inner.persist(&state.entries) {
            state.entries.pop();
            return Err(err);
        }
        Ok(entry)
    }

    pub fn add_cron(
        &self,
        name: String,
        prompt: String,
        cron_expression: String,
        max_iterations: Option<u32>,
        policy_mode: SchedulePolicyMode,
    ) -> Result<ScheduleEntry, String> {
        let name = validate_non_empty(&name, "name")?;
        let prompt = validate_non_empty(&prompt, "prompt")?;
        let cron_expression = validate_non_empty(&cron_expression, "cron_expression")?;
        let cron = CronSchedule::parse(&cron_expression)?;

        if let Some(max) = max_iterations {
            if max < 1 {
                return Err("max_iterations must be >= 1".to_string());
            }
        }

        let now = Utc::now();
        let next_run = cron
            .next_run_after(now)
            .ok_or_else(|| format!("Cron expression '{cron_expression}' has no upcoming run"))?;
        let now_ms = now.timestamp_millis();

        let entry = ScheduleEntry {
            id: next_schedule_id(now_ms),
            name,
            prompt,
            kind: ScheduleKind::Cron,
            duration_seconds: None,
            cron_expression: Some(cron_expression),
            enabled: true,
            max_iterations,
            iterations_run: 0,
            policy_mode,
            created_at_ms: now_ms,
            next_run_at_ms: Some(next_run.timestamp_millis()),
            last_run_at_ms: None,
            last_status: None,
            last_error: None,
        };

        let mut state = self.inner.state.lock();
        state.entries.push(entry.clone());
        if let Err(err) = self.inner.persist(&state.entries) {
            state.entries.pop();
            return Err(err);
        }
        Ok(entry)
    }

    pub fn list(&self) -> Vec<ScheduleEntry> {
        self.inner.state.lock().entries.clone()
    }

    pub fn toggle(&self, id: &str, enabled: bool) -> Result<ScheduleEntry, String> {
        let now = Utc::now();
        let mut state = self.inner.state.lock();
        let idx = state
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| format!("Schedule '{id}' not found"))?;

        let prev_enabled = state.entries[idx].enabled;
        let prev_next = state.entries[idx].next_run_at_ms;

        if enabled {
            let next_run_at_ms = match state.entries[idx].kind {
                ScheduleKind::OneShot => {
                    let secs = state.entries[idx].duration_seconds.unwrap_or(1).max(1);
                    let secs_i64 = i64::try_from(secs)
                        .map_err(|_| "duration_seconds is too large".to_string())?;
                    let delta = TimeDelta::try_seconds(secs_i64)
                        .ok_or_else(|| "duration_seconds overflows timestamp range".to_string())?;
                    let dt = now
                        .checked_add_signed(delta)
                        .ok_or_else(|| "duration_seconds overflows timestamp range".to_string())?;
                    Some(dt.timestamp_millis())
                }
                ScheduleKind::Cron => {
                    let expr = state.entries[idx]
                        .cron_expression
                        .as_deref()
                        .ok_or_else(|| format!("Cron schedule '{id}' missing cron_expression"))?;
                    let cron = CronSchedule::parse(expr)?;
                    let dt = cron
                        .next_run_after(now)
                        .ok_or_else(|| format!("Cron expression '{expr}' has no upcoming run"))?;
                    Some(dt.timestamp_millis())
                }
            };
            state.entries[idx].enabled = true;
            state.entries[idx].next_run_at_ms = next_run_at_ms;
        } else {
            state.entries[idx].enabled = false;
            state.entries[idx].next_run_at_ms = None;
        }

        if let Err(err) = self.inner.persist(&state.entries) {
            state.entries[idx].enabled = prev_enabled;
            state.entries[idx].next_run_at_ms = prev_next;
            return Err(err);
        }

        Ok(state.entries[idx].clone())
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let mut state = self.inner.state.lock();
        let Some(idx) = state.entries.iter().position(|e| e.id == id) else {
            return Ok(false);
        };
        let removed = state.entries.remove(idx);
        if let Err(err) = self.inner.persist(&state.entries) {
            state.entries.insert(idx, removed);
            return Err(err);
        }
        Ok(true)
    }

    /// Marks due entries as fired at `now`, updates recurrence/disable state,
    /// persists to disk, and spawns trigger futures on the active tokio runtime.
    pub fn tick_once_at(&self, now: DateTime<Utc>) -> Vec<ScheduleEntry> {
        self.inner.tick_once_at(now)
    }

    /// Cancels the background ticker token and aborts pending ticker/trigger tasks.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

impl Drop for AutomationScheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn validate_non_empty(raw: &str, field: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("Missing required non-empty string parameter '{field}'"));
    }
    Ok(trimmed.to_string())
}

fn next_schedule_id(now_ms: i64) -> String {
    let seq = SCHEDULE_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("sched-{now_ms}-{seq}")
}

fn load_entries(path: &Path) -> Vec<ScheduleEntry> {
    if !path.is_file() {
        return Vec::new();
    }
    match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<Vec<ScheduleEntry>>(&raw) {
            Ok(entries) => entries,
            Err(err) => {
                log::warn!(
                    "[bw-agent/scheduler] ignoring invalid schedule store {}: {err}",
                    path.display()
                );
                Vec::new()
            }
        },
        Err(err) => {
            log::warn!(
                "[bw-agent/scheduler] failed to read schedule store {}: {err}",
                path.display()
            );
            Vec::new()
        }
    }
}

fn write_entries_atomic(path: &Path, entries: &[ScheduleEntry]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "Failed to create schedule store dir {}: {e}",
                parent.display()
            )
        })?;
    }

    let json = serde_json::to_string_pretty(entries)
        .map_err(|e| format!("Failed to serialize schedules: {e}"))?;
    let payload = format!("{}\n", json.replace("\r\n", "\n"));

    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("automations.json");
    let tmp_path = path.with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

    if let Err(e) = std::fs::write(&tmp_path, payload.as_bytes()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to write temp schedule file {}: {e}",
            tmp_path.display()
        ));
    }

    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to rename schedule file {} -> {}: {e}",
            tmp_path.display(),
            path.display()
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::atomic::AtomicUsize;

    fn temp_store_path(label: &str) -> PathBuf {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("bw-agent-sched-{label}-{}-{seq}", std::process::id()))
            .join("automations.json")
    }

    fn cleanup_store(path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }

    fn noop_trigger() -> ScheduleTriggerFn {
        Arc::new(|_entry, _cancel| Box::pin(async { Ok("ok".to_string()) }))
    }

    #[test]
    fn cron_parser_supports_wildcards_steps_ranges_lists_and_sunday_0_7() {
        let c = CronSchedule::parse("*/15 9-17 * 1,6 7").expect("valid cron");
        // 2026-01-04 is Sunday
        let sun_ok = Utc.with_ymd_and_hms(2026, 1, 4, 9, 30, 0).unwrap();
        let sun_bad_min = Utc.with_ymd_and_hms(2026, 1, 4, 9, 31, 0).unwrap();
        let sun_bad_month = Utc.with_ymd_and_hms(2026, 2, 1, 9, 30, 0).unwrap();
        let mon_bad_dow = Utc.with_ymd_and_hms(2026, 1, 5, 9, 30, 0).unwrap();
        assert!(c.matches(sun_ok));
        assert!(!c.matches(sun_bad_min));
        assert!(!c.matches(sun_bad_month));
        assert!(!c.matches(mon_bad_dow));

        // 0 and 7 both match Sunday; range with step works
        let c2 = CronSchedule::parse("0-30/10 8 * * 0").expect("valid cron");
        assert!(c2.matches(Utc.with_ymd_and_hms(2026, 1, 4, 8, 20, 0).unwrap()));
        assert!(!c2.matches(Utc.with_ymd_and_hms(2026, 1, 4, 8, 25, 0).unwrap()));

        // Range 5-7 includes Fri(5), Sat(6), Sun(0)
        let c3 = CronSchedule::parse("0 12 * * 5-7").expect("valid cron");
        assert!(c3.matches(Utc.with_ymd_and_hms(2026, 1, 2, 12, 0, 0).unwrap())); // Fri
        assert!(c3.matches(Utc.with_ymd_and_hms(2026, 1, 3, 12, 0, 0).unwrap())); // Sat
        assert!(c3.matches(Utc.with_ymd_and_hms(2026, 1, 4, 12, 0, 0).unwrap())); // Sun
        assert!(!c3.matches(Utc.with_ymd_and_hms(2026, 1, 5, 12, 0, 0).unwrap())); // Mon
    }

    #[test]
    fn cron_dom_and_dow_use_standard_or_semantics_when_both_restricted() {
        // 15th of the month OR any Friday
        let c = CronSchedule::parse("0 10 15 * 5").expect("valid cron");
        // 2026-01-15 is Thursday (DOM matches, DOW does not)
        assert!(c.matches(Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap()));
        // 2026-01-16 is Friday (DOW matches, DOM does not)
        assert!(c.matches(Utc.with_ymd_and_hms(2026, 1, 16, 10, 0, 0).unwrap()));
        // 2026-01-14 is Wednesday (neither matches)
        assert!(!c.matches(Utc.with_ymd_and_hms(2026, 1, 14, 10, 0, 0).unwrap()));

        // When only DOM is restricted (DOW is *), only DOM must match
        let dom_only = CronSchedule::parse("0 10 15 * *").expect("valid cron");
        assert!(dom_only.matches(Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap()));
        assert!(!dom_only.matches(Utc.with_ymd_and_hms(2026, 1, 16, 10, 0, 0).unwrap()));

        // When only DOW is restricted (DOM is *), only DOW must match
        let dow_only = CronSchedule::parse("0 10 * * 5").expect("valid cron");
        assert!(!dow_only.matches(Utc.with_ymd_and_hms(2026, 1, 15, 10, 0, 0).unwrap()));
        assert!(dow_only.matches(Utc.with_ymd_and_hms(2026, 1, 16, 10, 0, 0).unwrap()));
    }

    #[test]
    fn cron_parser_rejects_invalid_expressions() {
        for bad in [
            "",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 0 *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "10-5 * * * *",
            "1,,2 * * * *",
            "5/2 * * * *",
            "1-5/2/3 * * * *",
            "abc * * * *",
        ] {
            assert!(
                CronSchedule::parse(bad).is_err(),
                "expected cron '{bad}' to fail parsing"
            );
        }
    }

    #[test]
    fn cron_next_run_after_skips_to_strictly_later_minute() {
        let c = CronSchedule::parse("*/15 * * * *").unwrap();
        let after = Utc.with_ymd_and_hms(2026, 1, 1, 10, 15, 0).unwrap();
        let next = c.next_run_after(after).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 1, 1, 10, 30, 0).unwrap());

        // Impossible date Feb 31 yields None
        let impossible = CronSchedule::parse("0 0 31 2 *").unwrap();
        assert!(impossible.next_run_after(after).is_none());
    }

    #[tokio::test]
    async fn one_shot_timer_fires_and_auto_disables() {
        let path = temp_store_path("oneshot");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let trigger: ScheduleTriggerFn = Arc::new(move |_entry, _cancel| {
            hits_clone.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok("done".to_string()) })
        });

        let sched = AutomationScheduler::new(path.clone(), trigger);
        let entry = sched
            .add_one_shot("ping".into(), "say hi".into(), 60, SchedulePolicyMode::ReadOnly)
            .unwrap();
        assert!(entry.enabled);
        let due_at = DateTime::from_timestamp_millis(entry.next_run_at_ms.unwrap()).unwrap();

        // Not due yet
        assert!(sched
            .tick_once_at(due_at - TimeDelta::seconds(1))
            .is_empty());

        // Fires once and auto-disables
        let fired = sched.tick_once_at(due_at);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].iterations_run, 1);
        assert!(!fired[0].enabled);
        assert!(fired[0].next_run_at_ms.is_none());

        // Subsequent ticks do not re-fire
        assert!(sched
            .tick_once_at(due_at + TimeDelta::minutes(5))
            .is_empty());

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let listed = sched.list();
        assert_eq!(listed[0].last_status.as_deref(), Some("ok"));
        assert!(listed[0].last_error.is_none());

        sched.shutdown();
        cleanup_store(&path);
    }

    #[tokio::test]
    async fn cron_max_iterations_stops_automatically() {
        let path = temp_store_path("maxiter");
        let sched = AutomationScheduler::new(path.clone(), noop_trigger());
        let entry = sched
            .add_cron(
                "heartbeat".into(),
                "check status".into(),
                "* * * * *".into(),
                Some(2),
                SchedulePolicyMode::Block,
            )
            .unwrap();

        let first_due = DateTime::from_timestamp_millis(entry.next_run_at_ms.unwrap()).unwrap();
        let f1 = sched.tick_once_at(first_due);
        assert_eq!(f1.len(), 1);
        assert_eq!(f1[0].iterations_run, 1);
        assert!(f1[0].enabled);
        assert!(f1[0].next_run_at_ms.is_some());

        let second_due = DateTime::from_timestamp_millis(f1[0].next_run_at_ms.unwrap()).unwrap();
        let f2 = sched.tick_once_at(second_due);
        assert_eq!(f2.len(), 1);
        assert_eq!(f2[0].iterations_run, 2);
        assert!(!f2[0].enabled);
        assert!(f2[0].next_run_at_ms.is_none());

        assert!(sched
            .tick_once_at(second_due + TimeDelta::minutes(10))
            .is_empty());

        sched.shutdown();
        cleanup_store(&path);
    }

    #[test]
    fn persistence_reload_uses_lf_and_supports_toggle_and_delete() {
        let path = temp_store_path("persist");
        let sched = AutomationScheduler::new(path.clone(), noop_trigger());
        let e1 = sched
            .add_one_shot("t1".into(), "p1".into(), 120, SchedulePolicyMode::ReadOnly)
            .unwrap();
        let e2 = sched
            .add_cron("c1".into(), "p2".into(), "0 * * * *".into(), None, SchedulePolicyMode::Block)
            .unwrap();

        // Check LF-only on disk
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains('\r'), "automations.json must use LF line endings");
        assert!(raw.ends_with('\n'));

        // Toggle off & back on
        let disabled = sched.toggle(&e2.id, false).unwrap();
        assert!(!disabled.enabled);
        assert!(disabled.next_run_at_ms.is_none());
        let reenabled = sched.toggle(&e2.id, true).unwrap();
        assert!(reenabled.enabled);
        assert!(reenabled.next_run_at_ms.is_some());

        // Delete
        assert!(sched.delete(&e1.id).unwrap());
        assert!(!sched.delete("missing-id").unwrap());

        // Reload in new scheduler instance
        let reloaded = AutomationScheduler::new(path.clone(), noop_trigger());
        let items = reloaded.list();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, e2.id);
        assert!(items[0].enabled);
        assert_eq!(items[0].policy_mode, SchedulePolicyMode::Block);

        cleanup_store(&path);
    }

    #[tokio::test]
    async fn shutdown_stops_background_ticker_cleanly() {
        let path = temp_store_path("shutdown");
        let sched = AutomationScheduler::new(path.clone(), noop_trigger())
            .with_tick_interval(Duration::from_millis(10));
        sched.start();
        assert!(sched.is_running());

        tokio::time::sleep(Duration::from_millis(30)).await;
        sched.shutdown();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!sched.is_running());

        cleanup_store(&path);
    }
}
