//! Core agent runtime: immutable prompt builder, JSONL session store,
//! KV-aware context manager, and parallel-tool streaming turn loop.

pub mod checkpoint;
pub mod context;
pub mod loop_runner;
pub mod metrics;
pub mod plan_mode;
pub mod prompt;
pub mod scheduler;
pub mod session;
pub mod skills;

pub use checkpoint::{
    CheckpointFileEntry, CheckpointManager, RevertReport, TurnCheckpointSummary,
};
pub use loop_runner::{AgentRuntime, FileLockMap, RunTurnConfig, SteerQueue, TurnOutcome};
pub use metrics::{BenchmarkCollector, BenchmarkSummary};
pub use scheduler::{AutomationScheduler, ScheduleEntry, ScheduleKind, SchedulePolicyMode};
pub use session::{SessionMeta, SessionState, SessionStore};
