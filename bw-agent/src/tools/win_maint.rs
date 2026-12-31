//! Guarded Windows maintenance operations (`win_maint`).
//!
//! Typed, recoverable maintenance actions:
//! - `action: "recycle"` — move file(s)/folder(s) to the Windows Recycle Bin
//! - `action: "reg_snapshot"` — export a Windows Registry key to a timestamped `.reg` checkpoint
//!
//! Always hard-blocked in `ReadOnly`, prompts via `ApprovalGate` in `Ask`,
//! denied in `Block`, and enforces tamper + drive-root/system-dir guards even in `Allow`.

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, PolicyMode, SecurityPolicy, ToolPack};
use crate::tools::{win_core, Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub struct WinMaintTool;

impl Tool for WinMaintTool {
    fn name(&self) -> &str {
        "win_maint"
    }

    fn pack(&self) -> ToolPack {
        ToolPack::WinAdmin
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.name().into(),
            description: "Guarded, recoverable Windows maintenance operations: 'recycle' (move 1+ files/folders to the Recycle Bin — never permanent delete; refuses drive roots and Windows system directories) and 'reg_snapshot' (export a Registry key to a timestamped .reg rollback checkpoint).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["recycle", "reg_snapshot"] },
                    "path": { "type": "string", "description": "Single path for action='recycle'" },
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Batch paths for action='recycle'"
                    },
                    "key": { "type": "string", "description": "Registry key path for action='reg_snapshot' (e.g. HKLM\\SOFTWARE\\...)" },
                    "label": { "type": "string", "description": "Optional checkpoint filename label for action='reg_snapshot'" }
                },
                "required": ["action"]
            }),
        }
    }

    fn summarize_call(&self, args: &Value) -> String {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("?");
        match action {
            "recycle" => {
                if let Some(arr) = args.get("paths").and_then(Value::as_array) {
                    format!("recycle {} path(s)", arr.len())
                } else {
                    format!(
                        "recycle {}",
                        args.get("path").and_then(Value::as_str).unwrap_or("?")
                    )
                }
            }
            "reg_snapshot" => format!(
                "reg_snapshot {}",
                args.get("key").and_then(Value::as_str).unwrap_or("?")
            ),
            other => format!("win_maint:{other}"),
        }
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if !policy.is_tool_visible(self.pack(), true) {
            return PolicyDecision::Deny {
                reason: "Tool 'win_maint' is disabled by active security policy".into(),
            };
        }
        if policy.is_planning_read_only() {
            return PolicyDecision::Deny {
                reason: "Tool 'win_maint' is disabled while in read-only Plan Mode".into(),
            };
        }
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        if action == "recycle" {
            // Check every target path against tamper protection & workspace jail.
            let mut targets = Vec::new();
            if let Some(p) = args.get("path").and_then(Value::as_str) {
                targets.push(p);
            }
            if let Some(arr) = args.get("paths").and_then(Value::as_array) {
                for item in arr {
                    if let Some(p) = item.as_str() {
                        targets.push(p);
                    }
                }
            }
            for t in &targets {
                if let Err(dec) = policy.check_file_write(t) {
                    return dec;
                }
            }
            return match policy.mode() {
                PolicyMode::ReadOnly => PolicyDecision::Deny {
                    reason: "Recycle Bin operations are disabled in Read-Only mode".into(),
                },
                PolicyMode::Block => PolicyDecision::Deny {
                    reason: "Blocked by policy (Recycle Bin cleanup)".into(),
                },
                PolicyMode::Ask => PolicyDecision::Ask {
                    reason: "Move file(s) to Windows Recycle Bin".into(),
                    summary: targets.join(", "),
                },
                PolicyMode::Allow => PolicyDecision::Allow,
            };
        }
        if action == "reg_snapshot" {
            return match policy.mode() {
                PolicyMode::ReadOnly => PolicyDecision::Deny {
                    reason: "Registry snapshot operations are disabled in Read-Only mode".into(),
                },
                PolicyMode::Block => PolicyDecision::Deny {
                    reason: "Blocked by policy (Registry snapshot)".into(),
                },
                PolicyMode::Ask => PolicyDecision::Ask {
                    reason: "Export Windows Registry key snapshot".into(),
                    summary: self.summarize_call(args),
                },
                PolicyMode::Allow => PolicyDecision::Allow,
            };
        }
        PolicyDecision::Allow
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
                        "win_maint",
                        args,
                        &ctx.workspace_root,
                        None,
                        None,
                        cancel,
                    )
                    .await;
            }
            execute_win_maint_local(args, &ctx.workspace_root).await
        })
    }
}

pub(crate) async fn execute_win_maint_local(
    args: Value,
    workspace_root: &std::path::Path,
) -> ToolOutput {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ws_root = workspace_root.to_path_buf();
    let res = tokio::task::spawn_blocking(move || match action.as_str() {
        "recycle" => win_core::run_win_recycle(&args, Some(&ws_root)),
        "reg_snapshot" => win_core::run_win_reg_snapshot(&args),
        other => Err(format!("Unsupported win_maint action '{other}'")),
    })
    .await
    .unwrap_or_else(|e| Err(format!("win_maint task panicked: {e}")));

    match res {
        Ok(out) => ToolOutput::ok(out),
        Err(e) => ToolOutput::err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WorkspacePolicy;

    #[test]
    fn reg_snapshot_enforces_planning_readonly_ask_block_and_allow() {
        let tool = WinMaintTool;
        let policy = SecurityPolicy::new(
            WorkspacePolicy::single_root(std::env::temp_dir()),
            None,
        );
        let args = json!({ "action": "reg_snapshot", "key": "HKCU\\Software\\Test" });

        policy.set_mode(PolicyMode::Ask);
        assert!(matches!(tool.check_policy(&args, &policy), PolicyDecision::Ask { .. }));

        policy.set_mode(PolicyMode::Block);
        assert!(matches!(tool.check_policy(&args, &policy), PolicyDecision::Deny { .. }));

        policy.set_mode(PolicyMode::ReadOnly);
        assert!(matches!(tool.check_policy(&args, &policy), PolicyDecision::Deny { .. }));

        policy.set_mode(PolicyMode::Allow);
        assert_eq!(tool.check_policy(&args, &policy), PolicyDecision::Allow);

        policy.set_planning_read_only(true);
        assert!(matches!(tool.check_policy(&args, &policy), PolicyDecision::Deny { .. }));
    }
}
