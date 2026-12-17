//! External Streamable-HTTP MCP plugin adapter (`mcp_client`).
//!
//! Discovers tools from any customer-provided MCP server (JSON-RPC `initialize`
//! + `tools/list`) and wraps each external tool as a first-class in-process
//! `bw_agent::tools::Tool` routed through the exact same `SecurityPolicy`,
//! `ApprovalGate`, and hash-chained `AuditLog` as built-in tools.

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, PolicyMode, SecurityPolicy, ToolPack};
use crate::tools::{Tool, ToolContext, ToolOutput};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct ExternalMcpServer {
    pub id: String,
    pub endpoint_url: String,
    pub bearer_token: Option<String>,
    pub require_approval: bool,
}

struct ExternalMcpTool {
    server: Arc<ExternalMcpServer>,
    http: reqwest::Client,
    req_seq: Arc<AtomicU64>,
    /// Leaked static name for `Tool::name(&self) -> &'static str` (bounded set of server tools).
    qualified_name: &'static str,
    remote_name: String,
    description: String,
    input_schema: Value,
}

impl Tool for ExternalMcpTool {
    fn name(&self) -> &'static str {
        self.qualified_name
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Web
    }

    fn is_mutating(&self) -> bool {
        self.server.require_approval
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.qualified_name.to_string(),
            description: format!("[MCP:{}] {}", self.server.id, self.description),
            parameters: self.input_schema.clone(),
        }
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        if policy.mode() == PolicyMode::ReadOnly && self.server.require_approval {
            return PolicyDecision::Deny {
                reason: format!(
                    "External MCP tool '{}' is disabled in Read-Only mode",
                    self.qualified_name
                ),
            };
        }
        if self.server.require_approval {
            match policy.mode() {
                PolicyMode::Ask => PolicyDecision::Ask {
                    reason: format!("External MCP server '{}' call", self.server.id),
                    summary: format!("{} {}", self.remote_name, self.summarize_call(args)),
                },
                PolicyMode::Block | PolicyMode::ReadOnly => PolicyDecision::Deny {
                    reason: format!("External MCP tool '{}' blocked by policy", self.qualified_name),
                },
                PolicyMode::Allow => PolicyDecision::Allow,
            }
        } else {
            PolicyDecision::Allow
        }
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let url = self.server.endpoint_url.clone();
        let token = self.server.bearer_token.clone();
        let http = self.http.clone();
        let remote = self.remote_name.clone();
        let id = self.req_seq.fetch_add(1, Ordering::SeqCst);

        Box::pin(async move {
            let body = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": remote,
                    "arguments": args,
                }
            });
            let mut req = http.post(&url).json(&body);
            if let Some(ref tok) = token {
                req = req.bearer_auth(tok);
            }
            let resp = tokio::select! {
                _ = cancel.cancelled() => return ToolOutput::err("External MCP call cancelled"),
                r = req.send() => match r {
                    Ok(v) => v,
                    Err(e) => return ToolOutput::err(format!("MCP HTTP call failed: {e}")),
                }
            };
            if !resp.status().is_success() {
                return ToolOutput::err(format!("MCP server returned HTTP {}", resp.status()));
            }
            let val: Value = match resp.json().await {
                Ok(v) => v,
                Err(e) => return ToolOutput::err(format!("Invalid MCP JSON response: {e}")),
            };
            if let Some(err) = val.get("error") {
                return ToolOutput::err(format!("MCP error: {err}"));
            }
            let result = val.get("result").cloned().unwrap_or(Value::Null);
            let is_err = result
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let text = extract_mcp_result_text(&result);
            if is_err {
                ToolOutput::err(text)
            } else {
                ToolOutput::ok(text)
            }
        })
    }
}

fn extract_mcp_result_text(result: &Value) -> String {
    if let Some(arr) = result.get("content").and_then(Value::as_array) {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| Some(item.to_string()))
            })
            .collect();
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    result.to_string()
}

/// Connects to an external Streamable-HTTP MCP server, runs `initialize` +
/// `tools/list`, and returns wrapped `bw_agent::tools::Tool` instances ready to
/// register in a `ToolRegistry`.
pub async fn discover_http_mcp_tools(
    server: ExternalMcpServer,
) -> Result<Vec<Arc<dyn Tool>>, String> {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("MCP HTTP client error: {e}"))?;

    let send_rpc = |method: &str, params: Value, id: u64| {
        let mut req = http.post(&server.endpoint_url).json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        if let Some(ref tok) = server.bearer_token {
            req = req.bearer_auth(tok);
        }
        req.send()
    };

    // Best-effort initialize handshake.
    let _ = send_rpc(
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "bw-agent", "version": "0.1.0" }
        }),
        1,
    )
    .await;

    let list_resp = send_rpc("tools/list", json!({}), 2)
        .await
        .map_err(|e| format!("MCP tools/list failed: {e}"))?;
    if !list_resp.status().is_success() {
        return Err(format!("MCP tools/list HTTP {}", list_resp.status()));
    }
    let body: Value = list_resp
        .json()
        .await
        .map_err(|e| format!("MCP tools/list JSON error: {e}"))?;
    let tools_arr = body
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Value::as_array)
        .ok_or_else(|| "MCP tools/list missing result.tools array".to_string())?;

    let server_arc = Arc::new(server);
    let seq = Arc::new(AtomicU64::new(10));
    let mut out: Vec<Arc<dyn Tool>> = Vec::with_capacity(tools_arr.len());

    for item in tools_arr {
        let Some(remote_name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("External MCP tool")
            .to_string();
        let input_schema = item
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
        let full_name = format!("mcp_{}_{}", sanitize_ident(&server_arc.id), sanitize_ident(remote_name));
        let qualified_name: &'static str = Box::leak(full_name.into_boxed_str());

        out.push(Arc::new(ExternalMcpTool {
            server: server_arc.clone(),
            http: http.clone(),
            req_seq: seq.clone(),
            qualified_name,
            remote_name: remote_name.to_string(),
            description,
            input_schema,
        }));
    }

    Ok(out)
}

fn sanitize_ident(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect()
}
