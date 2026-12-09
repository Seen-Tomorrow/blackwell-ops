//! Blackwell OPS local harness bridge.
//!
//! Hosts the in-process Codex Seat Router and the local Windows / filesystem /
//! network / web MCP tools, decoupled from Tauri so `mcp_dev` can hot-reload
//! in ~2 seconds during development.

pub mod digest;
pub mod mcp_fs;
pub mod mcp_net;
pub mod mcp_web;
pub mod mcp_win;
pub mod runner_win;
pub mod seat_router;
mod win32_native;
