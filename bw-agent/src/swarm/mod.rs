//! Native multi-agent swarm orchestration (`SlotLeasePool` + `SwarmCoordinator`).

pub mod coordinator;
pub mod slots;

pub use coordinator::{
    ModelClientFactory, SpawnAgentSpec, SubagentReport, SwarmCoordinator,
};
pub use slots::{
    AgentRole, SeatSpec, SlotCapacitySnapshot, SlotLease, SlotLeasePool, SwarmMode,
};
