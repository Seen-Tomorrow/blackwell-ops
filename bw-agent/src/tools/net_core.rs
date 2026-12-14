//! Windows Network Stack servicing MCP tools for the embedded Codex harness:
//! - `win_net_adapters`   — Pure-Rust Win32 `GetAdaptersAddresses` + Registry NIC driver version
//! - `win_net_diag`       — Pure-Rust sub-second DNS resolution + TCP port connect latency test
//! - `win_firewall_rules` — Pure-Rust Windows Firewall registry store + `SHLoadIndirectString`

use serde_json::{json, Value};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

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

// ---------------------------------------------------------------------------
// 1. win_net_adapters — Pure Win32 iphlpapi.dll GetAdaptersAddresses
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

    let flt = filter.to_ascii_lowercase();
    let adapters: Vec<_> = crate::tools::win32_native::enumerate_net_adapters()?
        .into_iter()
        .filter(|a| !up_only || a.status.eq_ignore_ascii_case("Up"))
        .filter(|a| {
            if flt.is_empty() {
                return true;
            }
            a.name.to_ascii_lowercase().contains(&flt)
                || a.desc.to_ascii_lowercase().contains(&flt)
                || a.ipv4.to_ascii_lowercase().contains(&flt)
                || a.ipv6.to_ascii_lowercase().contains(&flt)
        })
        .collect();

    if adapters.is_empty() {
        return Ok("[no matching network adapters]".to_string());
    }
    let mut lines = vec![format!("Network Adapters ({}):", adapters.len())];
    for a in &adapters {
        lines.push(format!(
            "- {} [{}, {}] | {} | drv={} | MAC={}",
            a.name, a.status, a.speed, a.desc, a.drv, a.mac
        ));
        if !a.ipv4.is_empty() || !a.ipv6.is_empty() || !a.gw.is_empty() || !a.dns.is_empty() {
            if a.ipv6.is_empty() {
                lines.push(format!("    IPv4={} | GW={} | DNS={}", a.ipv4, a.gw, a.dns));
            } else {
                lines.push(format!(
                    "    IPv4={} | IPv6={} | GW={} | DNS={}",
                    a.ipv4, a.ipv6, a.gw, a.dns
                ));
            }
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
// 3. win_firewall_rules — Pure Win32 Registry + SHLoadIndirectString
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

    let want_dir = match direction.as_str() {
        "inbound" => Some("Inbound"),
        "outbound" => Some("Outbound"),
        "both" => None,
        other => {
            return Err(format!(
                "invalid 'direction': '{other}' (expected inbound|outbound|both)"
            ))
        }
    };

    let is_port_flt = !filter.is_empty() && filter.bytes().all(|b| b.is_ascii_digit());
    let flt_lower = filter.to_ascii_lowercase();

    let matched: Vec<_> = crate::tools::win32_native::enumerate_firewall_rules()?
        .into_iter()
        .filter(|r| !enabled_only || r.enabled)
        .filter(|r| want_dir.map_or(true, |d| r.direction.eq_ignore_ascii_case(d)))
        .filter(|r| {
            if filter.is_empty() {
                return true;
            }
            if is_port_flt {
                return r.local_port.contains(filter);
            }
            r.display_name.to_ascii_lowercase().contains(&flt_lower)
                || r.raw_name.to_ascii_lowercase().contains(&flt_lower)
                || r.group.to_ascii_lowercase().contains(&flt_lower)
                || r.program.to_ascii_lowercase().contains(&flt_lower)
        })
        .take(limit)
        .collect();

    if matched.is_empty() {
        return Ok("[no matching Windows Firewall rules]".to_string());
    }
    let mut lines = vec![format!("Firewall Rules ({}):", matched.len())];
    for r in &matched {
        lines.push(format!(
            "- [{}/{}] {} | {}:{} | profile={} | prog={}",
            r.direction, r.action, r.display_name, r.protocol, r.local_port, r.profile, r.program
        ));
    }
    Ok(lines.join("\n"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn win_net_adapters_diag_and_firewall_return_structured_output() {
        let adapters = run_win_net_adapters(&json!({})).unwrap();
        assert!(adapters.contains("Network Adapters"), "got: {adapters}");

        let fw = run_win_firewall_rules(&json!({ "direction": "both", "enabled_only": true, "limit": 8 })).unwrap();
        assert!(fw.contains("Firewall Rules"), "got: {fw}");

        // Loopback TCP listener to test win_net_diag offline/deterministically
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let diag = run_win_net_diag(&json!({ "host": "127.0.0.1", "port": port, "timeout_ms": 1000 })).unwrap();
        assert!(diag.contains("REACHABLE"), "got: {diag}");
        drop(listener);
    }
}
