//! Windows Network Stack servicing MCP tools for the embedded Codex harness:
//! - `win_net_adapters`   — NIC link speed, status, driver version, MAC, IPv4/IPv6, gateway, DNS
//! - `win_net_diag`       — Pure-Rust sub-second DNS resolution + TCP port connect latency test
//! - `win_firewall_rules` — Active Windows Defender Firewall rules by name, port, or program

use serde_json::{json, Value};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn apply_no_window(_cmd: &mut Command) {}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "win_net_adapters",
            "description": "Inspect Windows network adapters: media status, link speed, driver version, MAC, IPv4/IPv6 addresses, default gateway, and DNS servers in one call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on adapter name, description, or IP (e.g. 'Realtek', 'Ethernet', 'Wi-Fi')" },
                    "up_only": { "type": "boolean", "description": "Only show adapters with Status == Up (default false)" }
                }
            }
        }),
        json!({
            "name": "win_net_diag",
            "description": "Pure-Rust sub-second DNS resolution + TCP port reachability & latency check (replaces slow Test-NetConnection).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Hostname or IP address to resolve and test (e.g. '1.1.1.1', 'github.com')" },
                    "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "TCP port to test (default 443)" },
                    "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 15000, "description": "Connect timeout in milliseconds (default 3000)" }
                },
                "required": ["host"]
            }
        }),
        json!({
            "name": "win_firewall_rules",
            "description": "Inspect Windows Defender Firewall rules (Inbound/Outbound, Allow/Block, profile, port, program).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on rule DisplayName, Name, Group, or Port" },
                    "direction": { "type": "string", "enum": ["inbound", "outbound", "both"], "description": "Direction filter (default 'inbound')" },
                    "enabled_only": { "type": "boolean", "description": "Only show enabled rules (default true)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 150, "description": "Max rules to return (default 50)" }
                }
            }
        }),
    ]
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn encode_ps_utf16le_base64(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i] as u32;
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if i + 1 < bytes.len() { TABLE[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if i + 2 < bytes.len() { TABLE[(triple & 0x3F) as usize] as char } else { '=' });
        i += 3;
    }
    out
}

fn run_ps_json(script: &str) -> Result<Value, String> {
    let encoded = encode_ps_utf16le_base64(script);
    let mut cmd = Command::new("powershell.exe");
    apply_no_window(&mut cmd);
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    cmd.env(
        "PSModulePath",
        format!("{sys_root}\\System32\\WindowsPowerShell\\v1.0\\Modules"),
    );
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &encoded,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let output = cmd
        .output()
        .map_err(|e| format!("failed to launch powershell.exe: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() && stdout.is_empty() {
        return Err(if stderr.is_empty() {
            format!("powershell exited with {:?}", output.status.code())
        } else {
            stderr
        });
    }
    if stdout.is_empty() {
        return Ok(json!([]));
    }
    serde_json::from_str::<Value>(&stdout)
        .map_err(|e| format!("failed to parse JSON from PowerShell: {e} (stderr: {stderr})"))
}

// ---------------------------------------------------------------------------
// 1. win_net_adapters
// ---------------------------------------------------------------------------

pub fn run_win_net_adapters(args: &Value) -> Result<String, String> {
    let filter = args
        .get("filter")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let up_only = args
        .get("up_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let filter_ps = ps_single_quote(filter);
    let up_ps = if up_only { "$true" } else { "$false" };

    let script = format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$flt = {filter_ps}
$upOnly = {up_ps}
$ipMap = @{{}}
Get-NetIPConfiguration | ForEach-Object {{
  $ipMap[$_.InterfaceIndex] = $_
}}
$adapters = @(Get-NetAdapter)
if ($upOnly) {{ $adapters = $adapters | Where-Object {{ $_.Status -eq 'Up' }} }}
$out = @($adapters | ForEach-Object {{
  $cfg = $ipMap[$_.ifIndex]
  $v4 = if ($cfg -and $cfg.IPv4Address) {{ ($cfg.IPv4Address | ForEach-Object {{ "$($_.IPAddress)/$($_.PrefixLength)" }}) -join ', ' }} else {{ '' }}
  $gw = if ($cfg -and $cfg.IPv4DefaultGateway) {{ ($cfg.IPv4DefaultGateway | ForEach-Object {{ $_.NextHop }}) -join ', ' }} else {{ '' }}
  $dns = if ($cfg -and $cfg.DNSServer) {{ ($cfg.DNSServer | ForEach-Object {{ $_.ServerAddresses }} | Where-Object {{ $_ -notlike 'fec0:*' }}) -join ', ' }} else {{ '' }}
  [PSCustomObject]@{{
    name = $_.Name
    desc = $_.InterfaceDescription
    status = "$($_.Status)"
    speed = $_.LinkSpeed
    mac = $_.MacAddress
    drv = $_.DriverVersion
    ipv4 = $v4
    gw = $gw
    dns = $dns
  }}
}})
if ($flt -ne '') {{
  $out = @($out | Where-Object {{ $_.name -like "*$flt*" -or $_.desc -like "*$flt*" -or $_.ipv4 -like "*$flt*" }})
}}
ConvertTo-Json -InputObject $out -Depth 3 -Compress
"#
    );

    let val = run_ps_json(&script)?;
    let arr = match val {
        Value::Array(a) => a,
        Value::Object(o) => vec![Value::Object(o)],
        _ => Vec::new(),
    };
    if arr.is_empty() {
        return Ok("[no matching network adapters]".to_string());
    }
    let mut lines = vec![format!("Network Adapters ({}):", arr.len())];
    for a in &arr {
        let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let desc = a.get("desc").and_then(|v| v.as_str()).unwrap_or("");
        let status = a.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let speed = a.get("speed").and_then(|v| v.as_str()).unwrap_or("");
        let mac = a.get("mac").and_then(|v| v.as_str()).unwrap_or("");
        let drv = a.get("drv").and_then(|v| v.as_str()).unwrap_or("");
        let ipv4 = a.get("ipv4").and_then(|v| v.as_str()).unwrap_or("");
        let gw = a.get("gw").and_then(|v| v.as_str()).unwrap_or("");
        let dns = a.get("dns").and_then(|v| v.as_str()).unwrap_or("");

        lines.push(format!("- {name} [{status}, {speed}] | {desc} | drv={drv} | MAC={mac}"));
        if !ipv4.is_empty() || !gw.is_empty() || !dns.is_empty() {
            lines.push(format!("    IPv4={ipv4} | GW={gw} | DNS={dns}"));
        }
    }
    Ok(lines.join("\n"))
}

// ---------------------------------------------------------------------------
// 2. win_net_diag — Pure-Rust DNS + TCP connect latency check
// ---------------------------------------------------------------------------

pub fn run_win_net_diag(args: &Value) -> Result<String, String> {
    let host = args
        .get("host")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required string argument 'host'".to_string())?;
    let port = args
        .get("port")
        .and_then(|v| v.as_u64())
        .unwrap_or(443)
        .clamp(1, 65535) as u16;
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(3000)
        .clamp(100, 15000);

    let dns_start = Instant::now();
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for '{host}': {e}"))?
        .collect();
    let dns_ms = dns_start.elapsed().as_millis();

    if addrs.is_empty() {
        return Err(format!("DNS returned no addresses for '{host}'"));
    }

    let timeout = Duration::from_millis(timeout_ms);
    let mut lines = vec![format!(
        "Net Diag: {host}:{port} (DNS resolved {} addr(s) in {dns_ms} ms)",
        addrs.len()
    )];
    for addr in addrs.iter().take(6) {
        let t0 = Instant::now();
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(_) => {
                let rtt = t0.elapsed().as_millis();
                lines.push(format!("- {addr} -> REACHABLE ({rtt} ms)"));
            }
            Err(e) => {
                let rtt = t0.elapsed().as_millis();
                lines.push(format!("- {addr} -> FAILED after {rtt} ms ({e})"));
            }
        }
    }
    Ok(lines.join("\n"))
}

// ---------------------------------------------------------------------------
// 3. win_firewall_rules
// ---------------------------------------------------------------------------

pub fn run_win_firewall_rules(args: &Value) -> Result<String, String> {
    let filter = args
        .get("filter")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("inbound")
        .to_ascii_lowercase();
    let enabled_only = args
        .get("enabled_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(50)
        .clamp(1, 150) as usize;

    let dir_ps = match direction.as_str() {
        "inbound" => "'Inbound'",
        "outbound" => "'Outbound'",
        "both" => "''",
        other => return Err(format!("invalid 'direction': '{other}' (expected inbound|outbound|both)")),
    };
    let filter_ps = ps_single_quote(filter);
    let enabled_ps = if enabled_only { "$true" } else { "$false" };

    let script = format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$flt = {filter_ps}
$dir = {dir_ps}
$enOnly = {enabled_ps}
$rules = Get-NetFirewallRule
if ($enOnly) {{ $rules = $rules | Where-Object {{ $_.Enabled -eq 'True' }} }}
if ($dir -ne '') {{ $rules = $rules | Where-Object {{ "$($_.Direction)" -eq $dir }} }}
if ($flt -ne '') {{
  $rules = $rules | Where-Object {{
    $_.DisplayName -like "*$flt*" -or $_.Name -like "*$flt*" -or $_.DisplayGroup -like "*$flt*"
  }}
}}
$rules = @($rules | Select-Object -First {limit})
$out = @($rules | ForEach-Object {{
  $pf = $_ | Get-NetFirewallPortFilter
  $af = $_ | Get-NetFirewallApplicationFilter
  [PSCustomObject]@{{
    name = $_.DisplayName
    dir = "$($_.Direction)"
    action = "$($_.Action)"
    prof = "$($_.Profile)"
    proto = if ($pf) {{ "$($pf.Protocol)" }} else {{ 'Any' }}
    lport = if ($pf) {{ "$($pf.LocalPort)" }} else {{ 'Any' }}
    prog = if ($af) {{ "$($af.Program)" }} else {{ 'Any' }}
  }}
}})
ConvertTo-Json -InputObject $out -Depth 3 -Compress
"#
    );

    let val = run_ps_json(&script)?;
    let arr = match val {
        Value::Array(a) => a,
        Value::Object(o) => vec![Value::Object(o)],
        _ => Vec::new(),
    };
    if arr.is_empty() {
        return Ok("[no matching Windows Firewall rules]".to_string());
    }
    let mut lines = vec![format!("Firewall Rules ({}):", arr.len())];
    for r in &arr {
        let name = r.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let dir = r.get("dir").and_then(|v| v.as_str()).unwrap_or("");
        let action = r.get("action").and_then(|v| v.as_str()).unwrap_or("");
        let prof = r.get("prof").and_then(|v| v.as_str()).unwrap_or("");
        let proto = r.get("proto").and_then(|v| v.as_str()).unwrap_or("Any");
        let lport = r.get("lport").and_then(|v| v.as_str()).unwrap_or("Any");
        let prog = r.get("prog").and_then(|v| v.as_str()).unwrap_or("Any");
        lines.push(format!(
            "- [{dir}/{action}] {name} | {proto}:{lport} | profile={prof} | prog={prog}"
        ));
    }
    Ok(lines.join("\n"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn win_net_adapters_and_diag_return_structured_output() {
        let adapters = run_win_net_adapters(&json!({})).unwrap();
        assert!(adapters.contains("Network Adapters"), "got: {adapters}");

        // Loopback TCP listener to test win_net_diag offline/deterministically
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let diag = run_win_net_diag(&json!({ "host": "127.0.0.1", "port": port, "timeout_ms": 1000 })).unwrap();
        assert!(diag.contains("REACHABLE"), "got: {diag}");
        drop(listener);
    }
}
