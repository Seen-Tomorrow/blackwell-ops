//! Native multi-agent swarm orchestration (`SlotLeasePool` + `SwarmCoordinator`).

pub mod coordinator;
pub mod slots;

pub use coordinator::{
    CancelAgentResult, ModelClientFactory, SpawnAgentSpec, SubagentReport, SwarmCoordinator,
    SwarmTurnRefresh,
};
pub use slots::{
    AgentRole, SeatSpec, SlotCapacitySnapshot, SlotLease, SlotLeasePool, SwarmMode,
};
