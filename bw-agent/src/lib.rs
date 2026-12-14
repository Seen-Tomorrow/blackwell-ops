//! BW Native Agent Runtime (`bw-agent`).
//!
//! Standalone, Windows-native local LLM agent core with zero Tauri or UI
//! coupling. Talks directly to `llama-server` via `/v1/chat/completions`,
//! `/props`, and `/slots`, executes tools in-process with Win32 Job Object
//! isolation, enforces typed B2B security policies + hash-chained audit logs,
//! and exposes a clean `ModelClient` trait ready for future Frontier Cloud
//! master-brain orchestration.

pub mod events;
pub mod llm;
pub mod policy;
pub mod runtime;
pub mod swarm;
pub mod tools;
