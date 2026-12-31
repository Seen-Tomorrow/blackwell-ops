//! Batched read-only Windows diagnostics tool (`win_diag_batch`).
//!
//! Collapses all 12 pure-Rust Win32 FFI diagnostic operations into ONE parallel
//! batch tool under a proportional water-filling byte budget — saving ~2.5k KV
//! system-prompt tokens on every turn while enabling full system triage in 1 turn.

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::ToolPack;
use crate::tools::digest::{self, BatchEntry};
use crate::tools::{net_core, win_core, Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

const MAX_DIAG_OPS: usize = 12;
const DEFAULT_DIAG_BUDGET: usize = 28_000;
const MAX_DIAG_BUDGET: usize = 64_000;

pub struct WinDiagBatchTool;

impl Tool for WinDiagBatchTool {
    fn name(&self) -> &'static str {
        "win_diag_batch"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::WinDiag
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Run 1 to 12 read-only pure-Rust Win32 system diagnostics in parallel under a shared byte budget (zero PowerShell overhead). Supported ops: 'events' (Windows Event Log), 'hw_tree' (PnP hardware/driver tree), 'services' (Windows services), 'ports' (listening TCP/UDP -> PID/exe), 'who_locks' (Restart Manager file lock PIDs), 'pe_inspect' (PE imports + Authenticode), 'autoruns' (startup/persistence audit), 'reg_read' (Registry read), 'disk_health' (NVMe/SMART), 'net_adapters' (NIC/IP/DNS), 'net_diag' (DNS + TCP latency), 'firewall_rules'.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "description": "1 to 12 read-only Windows diagnostic operations to run in parallel",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": {
                                    "type": "string",
                                    "enum": [
                                        "events",
                                        "hw_tree",
                                        "services",
                                        "ports",
                                        "who_locks",
                                        "pe_inspect",
                                        "autoruns",
                                        "reg_read",
                                        "disk_health",
                                        "net_adapters",
                                        "net_diag",
                                        "firewall_rules"
                                    ]
                                },
                                "filter": { "type": "string", "description": "Optional case-insensitive substring filter" },
                                "path": { "type": "string", "description": "File path for who_locks / pe_inspect" },
                                "key": { "type": "string", "description": "Registry key path for reg_read (e.g. HKLM\\...)" },
                                "value": { "type": "string", "description": "Optional registry value name for reg_read" },
                                "log": { "type": "string", "description": "Event log name for events (default 'System')" },
                                "level": { "type": "string", "enum": ["critical", "error", "warning", "info", "all"] },
                                "hours": { "type": "integer", "minimum": 1, "maximum": 720 },
                                "provider": { "type": "string", "description": "Event provider substring filter" },
                                "event_id": { "type": "integer", "minimum": 1 },
                                "host": { "type": "string", "description": "Hostname or IP for net_diag" },
                                "port": { "type": "integer", "minimum": 1, "maximum": 65535 },
                                "direction": { "type": "string", "enum": ["inbound", "outbound", "both"] },
                                "running_only": { "type": "boolean" },
                                "problems_only": { "type": "boolean" },
                                "include_phantom": { "type": "boolean" },
                                "check_signature": { "type": "boolean" },
                                "include_microsoft": { "type": "boolean" },
                                "up_only": { "type": "boolean" },
                                "enabled_only": { "type": "boolean" },
                                "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                                "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 15000 }
                            },
                            "required": ["op"]
                        }
                    },
                    "max_output_bytes": { "type": "integer", "minimum": 2000, "maximum": 64000, "description": "Total response byte budget (default 28000, cap 64000)" }
                },
                "required": ["ops"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let ops: Vec<&str> = args
            .get("ops")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.get("op").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        if ops.is_empty() {
            "win_diag_batch".into()
        } else {
            format!("diag: {}", ops.join(", "))
        }
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            if let Some(ref elev) = ctx.elevated_executor {
                return elev
                    .execute(
                        "win_diag_batch",
                        args,
                        &ctx.workspace_root,
                        None,
                        None,
                        cancel,
                    )
                    .await;
            }
            execute_win_diag_batch_local(args, &ctx.workspace_root).await
        })
    }
}

pub(crate) async fn execute_win_diag_batch_local(
    args: Value,
    workspace_root: &std::path::Path,
) -> ToolOutput {
    let Some(ops) = args.get("ops").and_then(Value::as_array).cloned() else {
        return ToolOutput::err("Missing required array parameter 'ops'");
    };
    if ops.is_empty() || ops.len() > MAX_DIAG_OPS {
        return ToolOutput::err(format!(
            "'ops' must contain between 1 and {MAX_DIAG_OPS} diagnostic operations"
        ));
    }
    let budget = args
        .get("max_output_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_DIAG_BUDGET as u64)
        .clamp(2_000, MAX_DIAG_BUDGET as u64) as usize;

    let mut handles = Vec::with_capacity(ops.len());
    for (idx, mut op_val) in ops.into_iter().enumerate() {
        let ws_root = workspace_root.to_path_buf();
        handles.push(tokio::task::spawn_blocking(move || {
            let op_t0 = std::time::Instant::now();
            let kind = op_val
                .get("op")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let body = match kind.as_str() {
                "events" => win_core::run_win_events(&op_val),
                "hw_tree" => win_core::run_win_hw_tree(&op_val),
                "services" => {
                    if let Some(obj) = op_val.as_object_mut() {
                        obj.insert("mode".into(), json!("services"));
                    }
                    win_core::run_win_services_ports(&op_val)
                }
                "ports" => {
                    if let Some(obj) = op_val.as_object_mut() {
                        obj.insert("mode".into(), json!("ports"));
                    }
                    win_core::run_win_services_ports(&op_val)
                }
                "who_locks" => win_core::run_win_who_locks(&op_val, Some(&ws_root)),
                "pe_inspect" => win_core::run_win_pe_inspect(&op_val, Some(&ws_root)),
                "autoruns" => win_core::run_win_autoruns(&op_val),
                "reg_read" => win_core::run_win_reg_read(&op_val),
                "disk_health" => win_core::run_win_disk_health(),
                "net_adapters" => net_core::run_win_net_adapters(&op_val),
                "net_diag" => net_core::run_win_net_diag(&op_val),
                "firewall_rules" => net_core::run_win_firewall_rules(&op_val),
                other => Err(format!("Unsupported win_diag op '{other}'")),
            }
            .unwrap_or_else(|e| format!("[error: {e}]"));
            let header = format!(
                "=== [{idx}] win_diag:{kind} ({}ms) ===",
                op_t0.elapsed().as_millis()
            );
            BatchEntry { header, body }
        }));
    }

    let mut entries = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(e) => entries.push(e),
            Err(e) => entries.push(BatchEntry {
                header: "=== [panic] ===".into(),
                body: format!("[error: {e}]"),
            }),
        }
    }

    ToolOutput::ok(digest::format_batch_waterfill(entries, budget))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_diag_schema_preserves_limit_after_filters_for_gbnf() {
        let s = serde_json::to_string(&WinDiagBatchTool.schema().parameters).unwrap();
        let pos = |k: &str| s.find(&format!("\"{k}\"")).unwrap_or_else(|| panic!("missing {k}"));
        assert!(pos("op") < pos("running_only"));
        assert!(pos("running_only") < pos("limit"));
        assert!(pos("filter") < pos("limit"));
        assert!(pos("limit") < pos("timeout_ms"));
    }
}
