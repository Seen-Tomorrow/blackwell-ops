//! Unified external MCP adapter (`mcp_client`) supporting Streamable HTTP and
//! Stdio JSON-RPC 2.0 transports.
//!
//! Discovers tools from configured MCP servers (`initialize` + `tools/list`)
//! and wraps each external tool as a first-class in-process `bw_agent::tools::Tool`
//! (`mcp__<server_id>__<tool_name>`) routed through the exact same
//! `SecurityPolicy`, `ApprovalGate`, and hash-chained `AuditLog` as built-ins.

use crate::llm::{BoxFuture, ToolSchema};
use crate::policy::{PolicyDecision, PolicyMode, SecurityPolicy, ToolPack};
use crate::tools::mcp_stdio::StdioMcpClient;
use crate::tools::{Tool, ToolContext, ToolOutput, ToolRegistry};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 30;
const DEFAULT_STDIO_TIMEOUT_SECS: u64 = 30;
const MCP_TOOL_PREFIX: &str = "mcp__";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpTransport {
    Http {
        endpoint_url: String,
        #[serde(default)]
        bearer_token_secret_key: Option<String>,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub id: String,
    pub enabled: bool,
    #[serde(default)]
    pub require_approval: bool,
    pub transport: McpTransport,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerReloadStatus {
    pub id: String,
    pub ok: bool,
    pub tool_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpReloadReport {
    pub removed_tools: usize,
    pub registered_tools: usize,
    pub servers: Vec<McpServerReloadStatus>,
    pub errors: Vec<String>,
}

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
    qualified_name: String,
    remote_name: String,
    description: String,
    input_schema: Value,
}

impl Tool for ExternalMcpTool {
    fn name(&self) -> &str {
        &self.qualified_name
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Mcp
    }

    fn is_mutating(&self) -> bool {
        self.server.require_approval
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.qualified_name.clone(),
            description: format!("[MCP:{}] {}", self.server.id, self.description),
            parameters: self.input_schema.clone(),
        }
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        check_mcp_policy(
            &self.server.id,
            &self.qualified_name,
            &self.remote_name,
            self.server.require_approval,
            self.summarize_call(args),
            policy,
        )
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
            mcp_result_to_output(&result)
        })
    }
}

struct StdioMcpTool {
    server_id: String,
    require_approval: bool,
    client: Arc<StdioMcpClient>,
    qualified_name: String,
    remote_name: String,
    description: String,
    input_schema: Value,
    timeout: Duration,
}

impl Tool for StdioMcpTool {
    fn name(&self) -> &str {
        &self.qualified_name
    }

    fn pack(&self) -> ToolPack {
        ToolPack::Mcp
    }

    fn is_mutating(&self) -> bool {
        self.require_approval
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: self.qualified_name.clone(),
            description: format!("[MCP:{}] {}", self.server_id, self.description),
            parameters: self.input_schema.clone(),
        }
    }

    fn check_policy(&self, args: &Value, policy: &SecurityPolicy) -> PolicyDecision {
        check_mcp_policy(
            &self.server_id,
            &self.qualified_name,
            &self.remote_name,
            self.require_approval,
            self.summarize_call(args),
            policy,
        )
    }

    fn execute<'a>(
        &'a self,
        args: Value,
        _ctx: &'a ToolContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOutput> {
        let client = self.client.clone();
        let remote = self.remote_name.clone();
        let timeout = self.timeout;
        Box::pin(async move {
            match client.call_tool(&remote, args, timeout, cancel).await {
                Ok(result) => mcp_result_to_output(&result),
                Err(err) => ToolOutput::err(err),
            }
        })
    }
}

fn check_mcp_policy(
    server_id: &str,
    qualified_name: &str,
    remote_name: &str,
    require_approval: bool,
    arg_summary: String,
    policy: &SecurityPolicy,
) -> PolicyDecision {
    if !policy.is_tool_visible(ToolPack::Mcp, require_approval) {
        return PolicyDecision::Deny {
            reason: format!("External MCP tool '{qualified_name}' is disabled by active security policy"),
        };
    }
    if policy.is_planning_read_only() && require_approval {
        return PolicyDecision::Deny {
            reason: format!("External MCP tool '{qualified_name}' is disabled while in read-only Plan Mode"),
        };
    }
    if policy.mode() == PolicyMode::ReadOnly && require_approval {
        return PolicyDecision::Deny {
            reason: format!("External MCP tool '{qualified_name}' is disabled in Read-Only mode"),
        };
    }
    if require_approval {
        match policy.mode() {
            PolicyMode::Ask => PolicyDecision::Ask {
                reason: format!("External MCP server '{server_id}' call"),
                summary: format!("{remote_name} {arg_summary}"),
            },
            PolicyMode::Block | PolicyMode::ReadOnly => PolicyDecision::Deny {
                reason: format!("External MCP tool '{qualified_name}' blocked by policy"),
            },
            PolicyMode::Allow => PolicyDecision::Allow,
        }
    } else {
        PolicyDecision::Allow
    }
}

fn mcp_result_to_output(result: &Value) -> ToolOutput {
    let is_err = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = extract_mcp_result_text(result);
    if is_err {
        ToolOutput::err(text)
    } else {
        ToolOutput::ok(text)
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

pub fn format_mcp_tool_name(server_id: &str, remote_name: &str) -> String {
    format!(
        "{MCP_TOOL_PREFIX}{}__{}",
        sanitize_ident(server_id),
        sanitize_ident(remote_name)
    )
}

/// Connects to an external Streamable-HTTP MCP server, runs `initialize` +
/// `tools/list`, and returns wrapped `bw_agent::tools::Tool` instances ready to
/// register in a `ToolRegistry`.
pub async fn discover_http_mcp_tools(
    server: ExternalMcpServer,
) -> Result<Vec<Arc<dyn Tool>>, String> {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(DEFAULT_HTTP_TIMEOUT_SECS))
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
        let qualified_name = format_mcp_tool_name(&server_arc.id, remote_name);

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

/// Manages active external MCP server connections (HTTP + Stdio) and supports
/// zero-leak hot-reloading into a `ToolRegistry`.
#[derive(Default)]
pub struct McpManager {
    stdio_clients: Mutex<Vec<Arc<StdioMcpClient>>>,
}

impl McpManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_configs(path: &Path) -> Result<Vec<McpServerConfig>, String> {
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("Failed to read MCP config '{}': {e}", path.display()))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str::<Vec<McpServerConfig>>(trimmed)
            .map_err(|e| format!("Invalid MCP config JSON '{}': {e}", path.display()))
    }

    pub fn save_configs(path: &Path, configs: &[McpServerConfig]) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    format!("Failed to create MCP config dir '{}': {e}", parent.display())
                })?;
            }
        }
        let json = serde_json::to_string_pretty(configs)
            .map_err(|e| format!("Failed to serialize MCP configs: {e}"))?;
        std::fs::write(path, format!("{json}\n"))
            .map_err(|e| format!("Failed to write MCP config '{}': {e}", path.display()))
    }

    /// Removes all prior `mcp__` tools from `registry`, shuts down old stdio
    /// clients, connects each enabled server, registers discovered tools, and
    /// records per-server errors without aborting other servers.
    pub async fn reload_into(
        &self,
        configs: &[McpServerConfig],
        registry: &mut ToolRegistry,
        resolve_secret: impl Fn(&str) -> Option<String>,
    ) -> McpReloadReport {
        let removed_tools = registry.remove_prefix(MCP_TOOL_PREFIX);
        self.shutdown_all();

        let mut report = McpReloadReport {
            removed_tools,
            ..Default::default()
        };
        let timeout = Duration::from_secs(DEFAULT_STDIO_TIMEOUT_SECS);

        for cfg in configs {
            if !cfg.enabled {
                continue;
            }
            if cfg.id.trim().is_empty() {
                let err = "MCP server config has an empty 'id'".to_string();
                report.errors.push(err.clone());
                report.servers.push(McpServerReloadStatus {
                    id: cfg.id.clone(),
                    ok: false,
                    tool_count: 0,
                    error: Some(err),
                });
                continue;
            }

            let discovered: Result<Vec<Arc<dyn Tool>>, String> = match &cfg.transport {
                McpTransport::Http {
                    endpoint_url,
                    bearer_token_secret_key,
                } => {
                    let bearer_token = bearer_token_secret_key
                        .as_deref()
                        .map(str::trim)
                        .filter(|k| !k.is_empty())
                        .and_then(&resolve_secret);
                    discover_http_mcp_tools(ExternalMcpServer {
                        id: cfg.id.clone(),
                        endpoint_url: endpoint_url.clone(),
                        bearer_token,
                        require_approval: cfg.require_approval,
                    })
                    .await
                }
                McpTransport::Stdio { command, args, env } => {
                    match StdioMcpClient::connect(command, args, env, timeout).await {
                        Ok(client) => {
                            let client_arc = Arc::new(client);
                            match client_arc
                                .list_tools(timeout, CancellationToken::new())
                                .await
                            {
                                Ok(infos) => {
                                    self.stdio_clients.lock().push(client_arc.clone());
                                    let tools = infos
                                        .into_iter()
                                        .map(|info| {
                                            let qualified_name =
                                                format_mcp_tool_name(&cfg.id, &info.name);
                                            Arc::new(StdioMcpTool {
                                                server_id: cfg.id.clone(),
                                                require_approval: cfg.require_approval,
                                                client: client_arc.clone(),
                                                qualified_name,
                                                remote_name: info.name,
                                                description: info.description,
                                                input_schema: info.input_schema,
                                                timeout,
                                            }) as Arc<dyn Tool>
                                        })
                                        .collect();
                                    Ok(tools)
                                }
                                Err(err) => {
                                    client_arc.shutdown();
                                    Err(err)
                                }
                            }
                        }
                        Err(err) => Err(err),
                    }
                }
            };

            match discovered {
                Ok(tools) => {
                    let count = tools.len();
                    for tool in tools {
                        registry.register(tool);
                    }
                    report.registered_tools += count;
                    report.servers.push(McpServerReloadStatus {
                        id: cfg.id.clone(),
                        ok: true,
                        tool_count: count,
                        error: None,
                    });
                }
                Err(err) => {
                    let msg = format!("MCP server '{}': {err}", cfg.id);
                    report.errors.push(msg.clone());
                    report.servers.push(McpServerReloadStatus {
                        id: cfg.id.clone(),
                        ok: false,
                        tool_count: 0,
                        error: Some(err),
                    });
                }
            }
        }

        report
    }

    pub fn active_stdio_count(&self) -> usize {
        self.stdio_clients.lock().len()
    }

    pub fn shutdown_all(&self) {
        let clients: Vec<Arc<StdioMcpClient>> = self.stdio_clients.lock().drain(..).collect();
        for client in clients {
            client.shutdown();
        }
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

fn sanitize_ident(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::WorkspacePolicy;

    #[test]
    fn mcp_config_round_trip_serde() {
        let dir = std::env::temp_dir().join(format!(
            "bw-mcp-cfg-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let path = dir.join("mcp-servers.json");
        let mut env = BTreeMap::new();
        env.insert("FOO".to_string(), "bar".to_string());
        let configs = vec![
            McpServerConfig {
                id: "docs".to_string(),
                enabled: true,
                require_approval: false,
                transport: McpTransport::Http {
                    endpoint_url: "http://127.0.0.1:8080/mcp".to_string(),
                    bearer_token_secret_key: Some("docs_token".to_string()),
                },
            },
            McpServerConfig {
                id: "local".to_string(),
                enabled: false,
                require_approval: true,
                transport: McpTransport::Stdio {
                    command: "node".to_string(),
                    args: vec!["server.js".to_string()],
                    env,
                },
            },
        ];

        McpManager::save_configs(&path, &configs).unwrap();
        let loaded = McpManager::load_configs(&path).unwrap();
        assert_eq!(loaded, configs);

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"type\": \"http\""));
        assert!(raw.contains("\"type\": \"stdio\""));
        assert!(raw.contains("\"requireApproval\": true"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn mcp_manager_reload_replaces_tools_cleanly_in_alphabetical_order() {
        let dir = std::env::temp_dir().join(format!(
            "bw-mcp-reload-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("mock_tools.ps1");
        let content = r#"[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$tools = $env:MOCK_TOOLS -split ','
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $msg = $line | ConvertFrom-Json
    if ($msg.method -eq 'initialize') {
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ protocolVersion = '2025-03-26'; capabilities = @{} } } | ConvertTo-Json -Compress -Depth 5
        [Console]::Out.WriteLine($resp); [Console]::Out.Flush()
    } elseif ($msg.method -eq 'tools/list') {
        $list = @()
        foreach ($t in $tools) {
            if (-not [string]::IsNullOrWhiteSpace($t)) {
                $list += @{ name = $t; description = "tool $t"; inputSchema = @{ type = 'object' } }
            }
        }
        $resp = @{ jsonrpc = '2.0'; id = $msg.id; result = @{ tools = $list } } | ConvertTo-Json -Compress -Depth 6
        [Console]::Out.WriteLine($resp); [Console]::Out.Flush()
    }
}
"#;
        std::fs::write(&script, content).unwrap();

        let make_cfg = |id: &str, tool_csv: &str| {
            let mut env = BTreeMap::new();
            env.insert("MOCK_TOOLS".to_string(), tool_csv.to_string());
            McpServerConfig {
                id: id.to_string(),
                enabled: true,
                require_approval: false,
                transport: McpTransport::Stdio {
                    command: "powershell.exe".to_string(),
                    args: vec![
                        "-NoLogo".into(),
                        "-NoProfile".into(),
                        "-NonInteractive".into(),
                        "-ExecutionPolicy".into(),
                        "Bypass".into(),
                        "-File".into(),
                        script.to_string_lossy().to_string(),
                    ],
                    env,
                },
            }
        };

        let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&dir), None);
        let manager = McpManager::new();
        let mut reg = ToolRegistry::new();

        let bad_cfg = McpServerConfig {
            id: "broken".to_string(),
            enabled: true,
            require_approval: false,
            transport: McpTransport::Stdio {
                command: "nonexistent-bw-mcp-bin-xyz".to_string(),
                args: vec![],
                env: BTreeMap::new(),
            },
        };

        // First reload: broken server fails without aborting valid server.
        let r1 = manager
            .reload_into(&[bad_cfg, make_cfg("Srv", "zeta,alpha")], &mut reg, |_| None)
            .await;
        assert_eq!(r1.removed_tools, 0);
        assert_eq!(r1.registered_tools, 2);
        assert_eq!(r1.errors.len(), 1);
        assert_eq!(manager.active_stdio_count(), 1);
        let names1: Vec<String> = reg
            .visible_schemas(&policy)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names1, vec!["mcp__srv__alpha", "mcp__srv__zeta"]);

        // Second reload: replaces prior mcp__ tools completely with zero leaked names.
        let r2 = manager
            .reload_into(&[make_cfg("srv2", "beta")], &mut reg, |_| None)
            .await;
        assert_eq!(r2.removed_tools, 2);
        assert_eq!(r2.registered_tools, 1);
        assert!(r2.errors.is_empty());
        assert_eq!(manager.active_stdio_count(), 1);
        let names2: Vec<String> = reg
            .visible_schemas(&policy)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names2, vec!["mcp__srv2__beta"]);

        // Reload with empty list clears all tools and shuts down stdio clients.
        let r3 = manager.reload_into(&[], &mut reg, |_| None).await;
        assert_eq!(r3.removed_tools, 1);
        assert_eq!(r3.registered_tools, 0);
        assert_eq!(manager.active_stdio_count(), 0);
        assert!(reg.visible_schemas(&policy).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
