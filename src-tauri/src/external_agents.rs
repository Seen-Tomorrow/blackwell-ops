//! Shared helpers for the isolated Codex harness (`harness/`) and SHA-256 pack verification.

use sha2::Digest;
use std::path::Path;

/// Read a stamp/file, trim whitespace; `None` when missing or empty.
pub fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Version-stamp path inside an agent's tools dir (`<tools>/version.txt`).
pub fn version_stamp_path(tools_dir: &Path) -> std::path::PathBuf {
    tools_dir.join("version.txt")
}

/// Emit a debug line to the Blackwell Output Console.
pub fn emit_dbg(line: &str) {
    crate::output_console::emit_blackwell_output_console_debug_line(line);
}

/// SHA-256 hex digest (used for standalone-pack integrity).
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = sha2::Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}
