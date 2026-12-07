//! Windows-native PC/Server servicing MCP tools for the embedded Codex harness:
//! - `win_who_locks`      — Win32 Restart Manager API (`rstrtmgr.dll`), exact PID locking a file
//! - `win_events`         — Deduplicated, grouped Windows Event Log summaries
//! - `win_hw_tree`        — PnP parent -> child hardware bus tree with driver & problem codes
//! - `win_services_ports` — Windows services + listening TCP/UDP ports mapped to PID & binary
//!
//! All four tools are read-only and safe in Standard mode (with richer detail in Admin mode).

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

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
            "name": "win_who_locks",
            "description": "Identify which Windows processes currently hold a lock on a file/DLL using the Win32 Restart Manager API (rstrtmgr.dll). Works non-elevated; returns PID, process name, and type.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or workspace-relative file path to check" },
                    "root": { "type": "string", "description": "Optional explicit workspace root for relative paths" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "win_events",
            "description": "Query Windows Event Logs (System, Application, WHEA-Logger, Kernel-PnP, etc.) and return deduplicated, grouped error/warning summaries with hit counts and first/last timestamps.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "log": { "type": "string", "description": "Event log name (default 'System'; e.g. 'Application', 'Microsoft-Windows-Kernel-PnP/Configuration')" },
                    "level": { "type": "string", "enum": ["critical", "error", "warning", "info", "all"], "description": "Minimum severity filter (default 'warning' = critical+error+warning)" },
                    "hours": { "type": "integer", "minimum": 1, "maximum": 720, "description": "Lookback window in hours (default 24, max 720)" },
                    "provider": { "type": "string", "description": "Optional substring filter on provider/source name (e.g. 'nvlddmkm', 'WHEA', 'disk')" },
                    "event_id": { "type": "integer", "minimum": 1, "description": "Optional exact Event ID filter" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max grouped entries to return (default 40)" }
                }
            }
        }),
        json!({
            "name": "win_hw_tree",
            "description": "Inspect present Windows Plug-and-Play devices with parent->child bus ancestry, status, problem code, driver version, and first-install/last-arrival timestamps. Skips disconnected phantom devices by default (set include_phantom=true to include them).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on friendly name, class, manufacturer, or InstanceId (e.g. 'Kingston', 'USB', 'NVMe', 'NVIDIA')" },
                    "problems_only": { "type": "boolean", "description": "Only show present devices with non-OK status or problem code != 0 (default false)" },
                    "include_phantom": { "type": "boolean", "description": "Include disconnected/phantom historical devices (default false)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 150, "description": "Max matched devices to expand (default 40)" }
                }
            }
        }),
        json!({
            "name": "win_services_ports",
            "description": "Inspect Windows services (status, start mode, PID, binary path) and/or listening TCP/UDP ports mapped to owning PID, process name, and executable path.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["both", "services", "ports"], "description": "What to inspect (default 'both')" },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on service name, display name, process name, or port number" },
                    "running_only": { "type": "boolean", "description": "For services: only show Running services (default false)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max items per section (default 60)" }
                }
            }
        }),
        json!({
            "name": "win_pe_inspect",
            "description": "Pure-Rust PE binary/DLL/driver inspector: reports architecture, subsystem, all imported DLLs (highlighting missing DLLs on disk/System32/PATH), and optional Authenticode signature status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or workspace-relative path to .exe/.dll/.sys" },
                    "root": { "type": "string", "description": "Optional explicit workspace root for relative paths" },
                    "check_signature": { "type": "boolean", "description": "Also verify Authenticode signature (default true)" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "win_autoruns",
            "description": "One-call audit of Windows startup/persistence locations (HKLM/HKCU Run & RunOnce, Startup folders, Scheduled Tasks, auto-start Services), flagging missing targets.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on name, command, or location" },
                    "include_microsoft": { "type": "boolean", "description": "Include Microsoft scheduled tasks & services (default false)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max entries to return (default 80)" }
                }
            }
        }),
        json!({
            "name": "win_reg_read",
            "description": "Read a Windows Registry key (HKLM\\..., HKCU\\..., HKCR\\...) returning its subkeys and values cleanly without PowerShell provider quoting issues.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Registry key path, e.g. 'HKLM\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers'" },
                    "value": { "type": "string", "description": "Optional specific value name to read" }
                },
                "required": ["key"]
            }
        }),
        json!({
            "name": "win_reg_snapshot",
            "description": "Export a Windows Registry key to a timestamped .reg rollback checkpoint file before making servicing changes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Registry key path to snapshot (e.g. 'HKLM\\SOFTWARE\\...')" },
                    "label": { "type": "string", "description": "Optional short label for the checkpoint filename" }
                },
                "required": ["key"]
            }
        }),
        json!({
            "name": "win_disk_health",
            "description": "Inspect physical disk / NVMe SMART health counters: bus type, media type, health status, wear %, temperature (C), read/write errors, and power-on hours.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "win_recycle",
            "description": "Safely move one or more files/folders to the Windows Recycle Bin (recoverable, never permanent delete). Pass either `path` (single) or `paths` (array for batch cleanup in one approval). Refuses drive roots and Windows system directories.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Single absolute or workspace-relative file or folder path" },
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Batch list of file or folder paths to move to Recycle Bin in one call"
                    },
                    "root": { "type": "string", "description": "Optional workspace root for resolving relative paths" }
                }
            }
        }),
    ]
}

/// Encode a PowerShell script as UTF-16LE Base64 for `-EncodedCommand` (100% immune to quoting).
fn encode_ps_utf16le_base64(script: &str) -> String {
    use base64::Engine;
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(&bytes)
}

fn run_ps_json(script: &str) -> Result<Value, String> {
    let encoded = encode_ps_utf16le_base64(script);
    let mut cmd = Command::new("powershell.exe");
    apply_no_window(&mut cmd);
    // Isolate Windows PowerShell 5.1 from inherited PowerShell 7 PSModulePath entries
    // (avoids Microsoft.PowerShell.Security type-data conflicts on Get-AuthenticodeSignature).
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

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

// ---------------------------------------------------------------------------
// 1. win_who_locks — Win32 Restart Manager API (rstrtmgr.dll)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod restart_manager {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const CCH_RM_SESSION_KEY: usize = 32;
    const CCH_RM_MAX_APP_NAME: usize = 255;
    const CCH_RM_MAX_SVC_NAME: usize = 63;
    const ERROR_MORE_DATA: u32 = 234;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RmUniqueProcess {
        dw_process_id: u32,
        process_start_time: FileTime,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RmProcessInfo {
        process: RmUniqueProcess,
        str_app_name: [u16; CCH_RM_MAX_APP_NAME + 1],
        str_service_short_name: [u16; CCH_RM_MAX_SVC_NAME + 1],
        application_type: u32,
        app_status: u32,
        ts_session_id: u32,
        b_restartable: i32,
    }

    #[link(name = "rstrtmgr")]
    extern "system" {
        fn RmStartSession(
            p_session_handle: *mut u32,
            dw_session_flags: u32,
            str_session_key: *mut u16,
        ) -> u32;
        fn RmRegisterResources(
            dw_session_handle: u32,
            n_files: u32,
            rgs_file_names: *const *const u16,
            n_applications: u32,
            rg_applications: *const std::ffi::c_void,
            n_services: u32,
            rgs_service_names: *const *const u16,
        ) -> u32;
        fn RmGetList(
            dw_session_handle: u32,
            pn_proc_info_needed: *mut u32,
            pn_proc_info: *mut u32,
            rg_affected_apps: *mut RmProcessInfo,
            lpdw_reboot_reasons: *mut u32,
        ) -> u32;
        fn RmEndSession(dw_session_handle: u32) -> u32;
    }

    fn utf16_z(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_utf16_z(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn app_type_label(code: u32) -> &'static str {
        match code {
            0 => "Unknown",
            1 => "MainWindow",
            2 => "OtherWindow",
            3 => "Service",
            4 => "Explorer",
            5 => "Console",
            1000 => "Critical",
            _ => "Other",
        }
    }

    pub fn query_locks(path: &Path) -> Result<Vec<(u32, String, String, &'static str)>, String> {
        let wide = utf16_z(path.as_os_str());
        let mut session: u32 = 0;
        let mut key = [0u16; CCH_RM_SESSION_KEY + 1];

        let err = unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) };
        if err != 0 {
            return Err(format!("RmStartSession failed with Win32 error {err}"));
        }

        let result = (|| {
            let ptr = wide.as_ptr();
            let err = unsafe {
                RmRegisterResources(
                    session,
                    1,
                    &ptr,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                )
            };
            if err != 0 {
                return Err(format!("RmRegisterResources failed with Win32 error {err}"));
            }

            let mut needed: u32 = 0;
            let mut count: u32 = 0;
            let mut reboot_reasons: u32 = 0;
            let err = unsafe {
                RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    std::ptr::null_mut(),
                    &mut reboot_reasons,
                )
            };
            if err == 0 {
                return Ok(Vec::new());
            }
            if err != ERROR_MORE_DATA {
                return Err(format!("RmGetList failed with Win32 error {err}"));
            }

            let mut infos = vec![
                RmProcessInfo {
                    process: RmUniqueProcess {
                        dw_process_id: 0,
                        process_start_time: FileTime {
                            dw_low_date_time: 0,
                            dw_high_date_time: 0,
                        },
                    },
                    str_app_name: [0u16; CCH_RM_MAX_APP_NAME + 1],
                    str_service_short_name: [0u16; CCH_RM_MAX_SVC_NAME + 1],
                    application_type: 0,
                    app_status: 0,
                    ts_session_id: 0,
                    b_restartable: 0,
                };
                needed as usize
            ];
            count = needed;
            let err = unsafe {
                RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    infos.as_mut_ptr(),
                    &mut reboot_reasons,
                )
            };
            if err != 0 {
                return Err(format!("RmGetList(2) failed with Win32 error {err}"));
            }

            let mut out = Vec::with_capacity(count as usize);
            for info in infos.into_iter().take(count as usize) {
                out.push((
                    info.process.dw_process_id,
                    from_utf16_z(&info.str_app_name),
                    from_utf16_z(&info.str_service_short_name),
                    app_type_label(info.application_type),
                ));
            }
            Ok(out)
        })();

        unsafe {
            let _ = RmEndSession(session);
        }
        result
    }
}

pub fn run_win_who_locks(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required string argument 'path'".to_string())?;
    let root = crate::mcp_fs::resolve_root_for_win(args, default_root)?;
    let resolved = crate::mcp_fs::resolve_path_for_win(raw_path, &root)?;
    if !resolved.exists() {
        return Err(format!(
            "path does not exist: {} (root: {})",
            resolved.display(),
            root.display()
        ));
    }

    #[cfg(windows)]
    {
        let locks = restart_manager::query_locks(&resolved)?;
        if locks.is_empty() {
            return Ok(format!("No processes locking {}", resolved.display()));
        }
        let mut lines = vec![format!(
            "{} process(es) locking {}:",
            locks.len(),
            resolved.display()
        )];
        for (pid, app_name, svc_name, kind) in locks {
            if svc_name.is_empty() {
                lines.push(format!("- PID {pid} | {app_name} ({kind})"));
            } else {
                lines.push(format!("- PID {pid} | {app_name} [service: {svc_name}] ({kind})"));
            }
        }
        Ok(lines.join("\n"))
    }
    #[cfg(not(windows))]
    {
        Err("win_who_locks is only supported on Windows".to_string())
    }
}

// ---------------------------------------------------------------------------
// 2. win_events — Native wevtutil.exe RenderedXml parser + deduplicator
// ---------------------------------------------------------------------------

fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rem = s;
    while let Some(amp) = rem.find('&') {
        out.push_str(&rem[..amp]);
        let after = &rem[amp + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            let decoded = match ent {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "amp" => Some('&'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                if matches!(ch, '\r' | '\n' | '\t') {
                    out.push(' ');
                } else {
                    out.push(ch);
                }
                rem = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rem = after;
    }
    out.push_str(rem);
    out
}

fn extract_tag_body<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open_prefix = format!("<{tag}");
    let start_tag = xml.find(&open_prefix)?;
    let rest = &xml[start_tag + open_prefix.len()..];
    let next_ch = rest.chars().next()?;
    if next_ch != '>' && !next_ch.is_whitespace() && next_ch != '/' {
        return None;
    }
    let gt = rest.find('>')?;
    if rest[..gt].ends_with('/') {
        return Some("");
    }
    let body_start = start_tag + open_prefix.len() + gt + 1;
    let close_tag = format!("</{tag}>");
    let body_end_rel = xml[body_start..].find(&close_tag)?;
    Some(&xml[body_start..body_start + body_end_rel])
}

fn extract_attr<'a>(xml: &'a str, tag: &str, attr: &str) -> Option<&'a str> {
    let open_prefix = format!("<{tag}");
    let start_tag = xml.find(&open_prefix)?;
    let rest = &xml[start_tag + open_prefix.len()..];
    let gt = rest.find('>')?;
    let attrs = &rest[..gt];
    for quote in ['\'', '"'] {
        let pat = format!("{attr}={quote}");
        if let Some(pos) = attrs.find(&pat) {
            let val_start = pos + pat.len();
            if let Some(end) = attrs[val_start..].find(quote) {
                return Some(&attrs[val_start..val_start + end]);
            }
        }
    }
    None
}

fn extract_all_data_values(event_xml: &str) -> Vec<String> {
    let Some(ed) = extract_tag_body(event_xml, "EventData") else {
        return Vec::new();
    };
    let mut vals = Vec::new();
    let mut rem = ed;
    while let Some(pos) = rem.find("<Data") {
        let after = &rem[pos + 5..];
        let Some(gt) = after.find('>') else { break };
        if after[..gt].ends_with('/') {
            rem = &after[gt + 1..];
            continue;
        }
        let content = &after[gt + 1..];
        let Some(end) = content.find("</Data>") else { break };
        let v = xml_unescape(content[..end].trim());
        if !v.is_empty() {
            vals.push(v);
        }
        rem = &content[end + 7..];
    }
    vals
}

fn level_name_from_num(lvl: u64) -> &'static str {
    match lvl {
        1 => "Critical",
        2 => "Error",
        3 => "Warning",
        4 | 0 => "Information",
        5 => "Verbose",
        _ => "Info",
    }
}

pub fn run_win_events(args: &Value) -> Result<String, String> {
    let log = args
        .get("log")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("System");
    let event_id = args.get("event_id").and_then(|v| v.as_u64());
    let default_level = if event_id.is_some() { "all" } else { "warning" };
    let level = args
        .get("level")
        .and_then(|v| v.as_str())
        .unwrap_or(default_level)
        .to_ascii_lowercase();
    let hours = args
        .get("hours")
        .and_then(|v| v.as_u64())
        .unwrap_or(24)
        .clamp(1, 720);
    let provider = args
        .get("provider")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(40)
        .clamp(1, 200) as usize;

    let level_xpath = match level.as_str() {
        "critical" => Some("Level=1"),
        "error" => Some("(Level=1 or Level=2)"),
        "warning" => Some("(Level=1 or Level=2 or Level=3)"),
        "info" => Some("(Level>=0 and Level<=4)"),
        "all" => None,
        other => {
            return Err(format!(
                "invalid 'level': '{other}' (expected critical|error|warning|info|all)"
            ))
        }
    };

    let ms = hours.saturating_mul(3_600_000);
    let mut clauses = vec![format!("TimeCreated[timediff(@SystemTime) <= {ms}]")];
    if let Some(lx) = level_xpath {
        clauses.push(lx.to_string());
    }
    if let Some(id) = event_id {
        clauses.push(format!("EventID={id}"));
    }
    let query = format!("/q:*[System[{}]]", clauses.join(" and "));

    let mut cmd = Command::new("wevtutil.exe");
    apply_no_window(&mut cmd);
    cmd.args(["qe", log, &query, "/rd:true", "/c:1500", "/f:RenderedXml"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = cmd
        .output()
        .map_err(|e| format!("failed to launch wevtutil.exe: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() {
        let lower = stderr.to_ascii_lowercase();
        if lower.contains("access is denied") || lower.contains("unauthorized") {
            return Err(format!(
                "Access denied reading Event Log '{log}': {stderr} (enable Admin mode in Harness to read protected logs like Security)"
            ));
        }
        return Err(format!(
            "Event Log '{log}' error: {}",
            if stderr.is_empty() {
                format!("wevtutil exited with {:?}", output.status.code())
            } else {
                stderr
            }
        ));
    }

    let provider_lower = provider.map(|p| p.to_ascii_lowercase());

    struct Group {
        count: usize,
        first_ts: String,
        last_ts: String,
        level: String,
        source: String,
        id: u64,
        sample_msg: String,
    }
    let mut groups: BTreeMap<(String, u64, String, String), Group> = BTreeMap::new();
    let mut matched_raw = 0usize;

    let mut rem: &str = &stdout;
    while let Some(ev_start) = rem.find("<Event") {
        let after_start = &rem[ev_start..];
        let Some(ev_end_rel) = after_start.find("</Event>") else {
            break;
        };
        let ev_xml = &after_start[..ev_end_rel + 8];
        rem = &after_start[ev_end_rel + 8..];

        let src = extract_attr(ev_xml, "Provider", "Name")
            .map(xml_unescape)
            .unwrap_or_else(|| "Unknown".to_string());
        if let Some(ref flt) = provider_lower {
            if !src.to_ascii_lowercase().contains(flt) {
                continue;
            }
        }
        matched_raw += 1;

        let id = extract_tag_body(ev_xml, "EventID")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let sys_part = extract_tag_body(ev_xml, "System").unwrap_or(ev_xml);
        let lvl_num = extract_tag_body(sys_part, "Level")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(4);
        let rend_lvl = extract_tag_body(ev_xml, "RenderingInfo")
            .and_then(|ri| extract_tag_body(ri, "Level"))
            .map(|s| xml_unescape(s.trim()))
            .filter(|s| !s.is_empty());
        let lvl = rend_lvl.unwrap_or_else(|| level_name_from_num(lvl_num).to_string());

        let raw_ts = extract_attr(sys_part, "TimeCreated", "SystemTime").unwrap_or("");
        let ts = if raw_ts.len() >= 19 {
            raw_ts[..19].replace('T', " ")
        } else {
            raw_ts.to_string()
        };

        let rendered_msg = extract_tag_body(ev_xml, "RenderingInfo")
            .and_then(|ri| extract_tag_body(ri, "Message"))
            .map(|m| {
                xml_unescape(m)
                    .replace("\r\n", " ")
                    .replace('\n', " ")
                    .replace('\r', " ")
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();

        let msg = if rendered_msg.is_empty()
            || rendered_msg.contains("cannot be found")
            || rendered_msg.contains("message resource")
        {
            let pvals = extract_all_data_values(ev_xml);
            if pvals.is_empty() {
                rendered_msg
            } else {
                format!("props=[{}]", pvals.join(" | "))
            }
        } else {
            rendered_msg
        };

        let sig: String = msg.chars().take(80).collect();
        let sample: String = msg.chars().take(240).collect();
        let key = (src.clone(), id, lvl.clone(), sig);
        groups
            .entry(key)
            .and_modify(|g| {
                g.count += 1;
                if !ts.is_empty() && (g.first_ts.is_empty() || ts < g.first_ts) {
                    g.first_ts = ts.clone();
                }
                if !ts.is_empty() && ts > g.last_ts {
                    g.last_ts = ts.clone();
                }
            })
            .or_insert_with(|| Group {
                count: 1,
                first_ts: ts.clone(),
                last_ts: ts,
                level: lvl,
                source: src,
                id,
                sample_msg: sample,
            });
    }

    if matched_raw == 0 {
        return Ok(format!(
            "[no matching events in '{log}' over last {hours}h (level={level})]"
        ));
    }

    let mut ranked: Vec<Group> = groups.into_values().collect();
    ranked.sort_by(|a, b| b.last_ts.cmp(&a.last_ts).then_with(|| b.count.cmp(&a.count)));
    let total_groups = ranked.len();

    let mut out = vec![format!(
        "Event Log '{log}' (last {hours}h, level={level}): {matched_raw} raw events -> {total_groups} unique groups"
    )];
    for g in ranked.into_iter().take(limit) {
        let span = if g.count == 1 {
            g.last_ts
        } else {
            format!("{}..{}", g.first_ts, g.last_ts)
        };
        out.push(format!(
            "- [{}] {} #{} x{} ({}) | {}",
            g.level, g.source, g.id, g.count, span, g.sample_msg
        ));
    }
    if total_groups > limit {
        out.push(format!("[truncated to {limit} of {total_groups} unique groups]"));
    }
    Ok(out.join("\n"))
}

// ---------------------------------------------------------------------------
// 3. win_hw_tree — PnP hardware bus tree with driver & timestamps
// ---------------------------------------------------------------------------

pub fn run_win_hw_tree(args: &Value) -> Result<String, String> {
    let filter = args
        .get("filter")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let problems_only = args
        .get("problems_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let include_phantom = args
        .get("include_phantom")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(40)
        .clamp(1, 150) as usize;

    let filter_ps = ps_single_quote(filter);
    let problems_ps = if problems_only { "$true" } else { "$false" };
    let present_flag = if include_phantom { "" } else { "-PresentOnly" };

    let script = format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$flt = {filter_ps}
$probOnly = {problems_ps}
$allDevs = @(Get-PnpDevice {present_flag})
$nameById = @{{}}
foreach ($d in $allDevs) {{
  if ($d.InstanceId) {{ $nameById[$d.InstanceId] = $d.FriendlyName }}
}}
$devs = $allDevs
if ($probOnly) {{
  $devs = $devs | Where-Object {{ $_.Status -ne 'OK' -or ($_.Problem -ne $null -and $_.Problem -ne 0) }}
}}
if ($flt -ne '') {{
  $devs = $devs | Where-Object {{
    $_.FriendlyName -like "*$flt*" -or $_.Class -like "*$flt*" -or $_.InstanceId -like "*$flt*" -or $_.Manufacturer -like "*$flt*"
  }}
}}
$devs = @($devs | Select-Object -First {limit})
$parentCache = @{{}}
$out = @($devs | ForEach-Object {{
  $id = $_.InstanceId
  $props = Get-PnpDeviceProperty -InstanceId $id -KeyName 'DEVPKEY_Device_Parent','DEVPKEY_Device_DriverVersion','DEVPKEY_Device_FirstInstallDate','DEVPKEY_Device_LastArrivalDate','DEVPKEY_Device_ProblemCode'
  $pmap = @{{}}
  foreach ($p in $props) {{ $pmap[$p.KeyName] = $p.Data }}
  $chain = @()
  $cur = $pmap['DEVPKEY_Device_Parent']
  $depth = 0
  while ($cur -and $depth -lt 5) {{
    $pName = $nameById[$cur]
    $pLabel = if ($pName) {{ "$pName [$cur]" }} else {{ $cur }}
    $chain += $pLabel
    if (-not $parentCache.ContainsKey($cur)) {{
      $nextP = Get-PnpDeviceProperty -InstanceId $cur -KeyName 'DEVPKEY_Device_Parent'
      $parentCache[$cur] = if ($nextP) {{ $nextP.Data }} else {{ $null }}
    }}
    $cur = $parentCache[$cur]
    $depth++
  }}
  [PSCustomObject]@{{
    name = $_.FriendlyName
    cls = $_.Class
    status = $_.Status
    prob = $pmap['DEVPKEY_Device_ProblemCode']
    drv = $pmap['DEVPKEY_Device_DriverVersion']
    first = if ($pmap['DEVPKEY_Device_FirstInstallDate']) {{ ([datetime]$pmap['DEVPKEY_Device_FirstInstallDate']).ToString('yyyy-MM-dd HH:mm') }} else {{ '' }}
    last = if ($pmap['DEVPKEY_Device_LastArrivalDate']) {{ ([datetime]$pmap['DEVPKEY_Device_LastArrivalDate']).ToString('yyyy-MM-dd HH:mm') }} else {{ '' }}
    id = $id
    ancestry = $chain
  }}
}})
ConvertTo-Json -InputObject $out -Depth 4 -Compress
"#
    );

    let val = run_ps_json(&script)?;
    let arr = match val {
        Value::Array(a) => a,
        Value::Object(o) => vec![Value::Object(o)],
        _ => Vec::new(),
    };
    if arr.is_empty() {
        return Ok("[no matching PnP devices]".to_string());
    }

    let mut lines = vec![format!("Matched {} PnP device(s):", arr.len())];
    for d in &arr {
        let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("(unnamed)");
        let cls = d.get("cls").and_then(|v| v.as_str()).unwrap_or("?");
        let status = d.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let prob = d.get("prob").and_then(|v| v.as_u64()).unwrap_or(0);
        let drv = d.get("drv").and_then(|v| v.as_str()).unwrap_or("");
        let first = d.get("first").and_then(|v| v.as_str()).unwrap_or("");
        let last = d.get("last").and_then(|v| v.as_str()).unwrap_or("");
        let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("");

        let mut meta = vec![format!("status={status}")];
        if prob != 0 {
            meta.push(format!("CM_PROB={prob}"));
        }
        if !drv.is_empty() {
            meta.push(format!("drv={drv}"));
        }
        if !first.is_empty() {
            meta.push(format!("first={first}"));
        }
        if !last.is_empty() {
            meta.push(format!("arrived={last}"));
        }
        lines.push(format!("- [{cls}] {name} ({}) | {id}", meta.join(", ")));
        if let Some(anc) = d.get("ancestry").and_then(|v| v.as_array()) {
            if !anc.is_empty() {
                let chain: Vec<&str> = anc.iter().filter_map(|v| v.as_str()).collect();
                lines.push(format!("    parent chain: {}", chain.join(" <- ")));
            }
        }
    }
    Ok(lines.join("\n"))
}

// ---------------------------------------------------------------------------
// 4. win_services_ports — Services + listening TCP/UDP ports mapped to PID
// ---------------------------------------------------------------------------

pub fn run_win_services_ports(args: &Value) -> Result<String, String> {
    let mode = args
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("both")
        .to_ascii_lowercase();
    if !matches!(mode.as_str(), "both" | "services" | "ports") {
        return Err(format!(
            "invalid 'mode': '{mode}' (expected both|services|ports)"
        ));
    }
    let filter = args
        .get("filter")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let running_only = args
        .get("running_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(60)
        .clamp(1, 200) as usize;

    let filter_ps = ps_single_quote(filter);
    let mode_ps = ps_single_quote(&mode);
    let run_only_ps = if running_only { "$true" } else { "$false" };

    let script = format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$flt = {filter_ps}
$mode = {mode_ps}
$runOnly = {run_only_ps}
$procs = @{{}}
Get-CimInstance Win32_Process | ForEach-Object {{
  $procs[[int]$_.ProcessId] = @{{ name = $_.Name; exe = $_.ExecutablePath }}
}}
$svcs = @()
if ($mode -eq 'both' -or $mode -eq 'services') {{
  $rawSvc = Get-CimInstance Win32_Service
  if ($runOnly) {{ $rawSvc = $rawSvc | Where-Object {{ $_.State -eq 'Running' }} }}
  if ($flt -ne '') {{
    $rawSvc = $rawSvc | Where-Object {{
      $_.Name -like "*$flt*" -or $_.DisplayName -like "*$flt*" -or $_.PathName -like "*$flt*"
    }}
  }}
  $svcs = @($rawSvc | Select-Object -First {limit} | ForEach-Object {{
    [PSCustomObject]@{{
      name = $_.Name
      disp = $_.DisplayName
      state = $_.State
      start = $_.StartMode
      pid = $_.ProcessId
      path = $_.PathName
    }}
  }})
}}
$ports = @()
if ($mode -eq 'both' -or $mode -eq 'ports') {{
  $tcp = Get-NetTCPConnection -State Listen | ForEach-Object {{
    $p = $procs[[int]$_.OwningProcess]
    [PSCustomObject]@{{
      proto = 'TCP'
      addr = $_.LocalAddress
      port = $_.LocalPort
      pid = $_.OwningProcess
      proc = if ($p) {{ $p.name }} else {{ '' }}
      exe = if ($p) {{ $p.exe }} else {{ '' }}
    }}
  }}
  $udp = Get-NetUDPEndpoint | ForEach-Object {{
    $p = $procs[[int]$_.OwningProcess]
    [PSCustomObject]@{{
      proto = 'UDP'
      addr = $_.LocalAddress
      port = $_.LocalPort
      pid = $_.OwningProcess
      proc = if ($p) {{ $p.name }} else {{ '' }}
      exe = if ($p) {{ $p.exe }} else {{ '' }}
    }}
  }}
  $allP = @($tcp) + @($udp)
  if ($flt -ne '') {{
    $allP = $allP | Where-Object {{
      "$($_.port)" -like "*$flt*" -or $_.proc -like "*$flt*" -or $_.exe -like "*$flt*"
    }}
  }}
  $ports = @($allP | Sort-Object port, proto | Select-Object -First {limit})
}}
ConvertTo-Json -InputObject ([PSCustomObject]@{{ services = $svcs; ports = $ports }}) -Depth 4 -Compress
"#
    );

    let val = run_ps_json(&script)?;
    let mut out = Vec::new();

    if mode == "both" || mode == "services" {
        let svcs = val
            .get("services")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        out.push(format!("=== Services ({}) ===", svcs.len()));
        for s in &svcs {
            let name = s.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let disp = s.get("disp").and_then(|v| v.as_str()).unwrap_or("");
            let state = s.get("state").and_then(|v| v.as_str()).unwrap_or("");
            let start = s.get("start").and_then(|v| v.as_str()).unwrap_or("");
            let pid = s.get("pid").and_then(|v| v.as_u64()).unwrap_or(0);
            let path = s.get("path").and_then(|v| v.as_str()).unwrap_or("");
            out.push(format!(
                "- {name} ({disp}) | {state}/{start} | PID {pid} | {path}"
            ));
        }
    }

    if mode == "both" || mode == "ports" {
        let ports = val
            .get("ports")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        out.push(format!("=== Listening Ports ({}) ===", ports.len()));
        for p in &ports {
            let proto = p.get("proto").and_then(|v| v.as_str()).unwrap_or("");
            let addr = p.get("addr").and_then(|v| v.as_str()).unwrap_or("");
            let port = p.get("port").and_then(|v| v.as_u64()).unwrap_or(0);
            let pid = p.get("pid").and_then(|v| v.as_u64()).unwrap_or(0);
            let proc = p.get("proc").and_then(|v| v.as_str()).unwrap_or("");
            let exe = p.get("exe").and_then(|v| v.as_str()).unwrap_or("");
            if exe.is_empty() {
                out.push(format!("- {proto} {addr}:{port} | PID {pid} {proc}"));
            } else {
                out.push(format!("- {proto} {addr}:{port} | PID {pid} {proc} ({exe})"));
            }
        }
    }

    Ok(out.join("\n"))
}

// ---------------------------------------------------------------------------
// 5. win_pe_inspect — Pure-Rust PE header + Import Table + Signature
// ---------------------------------------------------------------------------

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(off)?, *b.get(off + 1)?]))
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(off)?,
        *b.get(off + 1)?,
        *b.get(off + 2)?,
        *b.get(off + 3)?,
    ]))
}

fn rva_to_offset(rva: u32, sections: &[(u32, u32, u32, u32)]) -> Option<usize> {
    for &(vaddr, _vsize, raw_ptr, raw_size) in sections {
        if rva >= vaddr {
            let delta = rva - vaddr;
            if delta < raw_size {
                return raw_ptr.checked_add(delta).map(|v| v as usize);
            }
        }
    }
    None
}

fn read_cstr(b: &[u8], off: usize) -> Option<String> {
    if off >= b.len() {
        return None;
    }
    let slice = &b[off..];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len().min(260));
    Some(String::from_utf8_lossy(&slice[..end]).into_owned())
}

fn dll_exists_on_system(dll: &str, exe_dir: Option<&Path>) -> bool {
    let lower = dll.to_ascii_lowercase();
    if lower.starts_with("api-ms-win-") || lower.starts_with("ext-ms-win-") {
        return true; // Windows virtual API set
    }
    if let Some(dir) = exe_dir {
        if dir.join(dll).is_file() {
            return true;
        }
    }
    if let Ok(sysroot) = std::env::var("SystemRoot") {
        let sys32 = Path::new(&sysroot).join("System32").join(dll);
        if sys32.is_file() {
            return true;
        }
        let syswow = Path::new(&sysroot).join("SysWOW64").join(dll);
        if syswow.is_file() {
            return true;
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(dll).is_file() {
                return true;
            }
        }
    }
    false
}

pub fn run_win_pe_inspect(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let raw_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required string argument 'path'".to_string())?;
    let check_sig = args
        .get("check_signature")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let root = crate::mcp_fs::resolve_root_for_win(args, default_root)?;
    let resolved = crate::mcp_fs::resolve_path_for_win(raw_path, &root)?;

    const MAX_PE_INSPECT_BYTES: u64 = 128 * 1024 * 1024;
    let meta = std::fs::metadata(&resolved)
        .map_err(|e| format!("stat PE '{}' failed: {e}", resolved.display()))?;
    if meta.len() > MAX_PE_INSPECT_BYTES {
        return Err(format!(
            "PE '{}' is {} bytes (exceeds 128 MiB inspection cap)",
            resolved.display(),
            meta.len()
        ));
    }
    let bytes = std::fs::read(&resolved)
        .map_err(|e| format!("read PE '{}' failed: {e}", resolved.display()))?;
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return Err(format!("{} is not a valid PE binary (missing MZ header)", resolved.display()));
    }
    let pe_off = read_u32_le(&bytes, 0x3C).ok_or("truncated DOS header")? as usize;
    if bytes.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return Err(format!("{} is not a valid PE binary (missing PE\\0\\0 signature)", resolved.display()));
    }

    let machine = read_u16_le(&bytes, pe_off + 4).unwrap_or(0);
    let arch = match machine {
        0x8664 => "x86_64 (AMD64)",
        0x014c => "x86 (i386)",
        0xaa64 => "ARM64",
        other => {
            return Err(format!("unknown PE machine 0x{other:04x}"));
        }
    };
    let num_sections = read_u16_le(&bytes, pe_off + 6).unwrap_or(0) as usize;
    let opt_size = read_u16_le(&bytes, pe_off + 20).unwrap_or(0) as usize;
    let opt_off = pe_off + 24;
    let opt_magic = read_u16_le(&bytes, opt_off).unwrap_or(0);
    let is_pe32_plus = opt_magic == 0x20B;
    let subsystem_code = read_u16_le(&bytes, opt_off + 68).unwrap_or(0);
    let subsystem = match subsystem_code {
        1 => "Native/Driver",
        2 => "Windows GUI",
        3 => "Windows Console",
        _ => "Other",
    };

    // DataDirectory[1] = Import Table
    let dd_off = opt_off + if is_pe32_plus { 112 } else { 96 };
    let import_rva = read_u32_le(&bytes, dd_off + 8).unwrap_or(0);

    let sec_off = opt_off + opt_size;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let s = sec_off + i * 40;
        if s + 40 > bytes.len() {
            break;
        }
        let vsize = read_u32_le(&bytes, s + 8).unwrap_or(0);
        let vaddr = read_u32_le(&bytes, s + 12).unwrap_or(0);
        let raw_size = read_u32_le(&bytes, s + 16).unwrap_or(0);
        let raw_ptr = read_u32_le(&bytes, s + 20).unwrap_or(0);
        sections.push((vaddr, vsize, raw_ptr, raw_size));
    }

    let mut imports = Vec::new();
    let mut missing = Vec::new();
    let exe_dir = resolved.parent();
    if import_rva != 0 {
        if let Some(mut desc_off) = rva_to_offset(import_rva, &sections) {
            for _ in 0..512 {
                if desc_off + 20 > bytes.len() {
                    break;
                }
                let name_rva = read_u32_le(&bytes, desc_off + 12).unwrap_or(0);
                if name_rva == 0 {
                    break;
                }
                if let Some(name_off) = rva_to_offset(name_rva, &sections) {
                    if let Some(dll) = read_cstr(&bytes, name_off) {
                        if !dll.is_empty() {
                            if !dll_exists_on_system(&dll, exe_dir) {
                                missing.push(dll.clone());
                            }
                            imports.push(dll);
                        }
                    }
                }
                desc_off += 20;
            }
        }
    }

    let mut out = vec![
        format!("PE: {}", resolved.display()),
        format!("Arch: {arch} | Subsystem: {subsystem} | Size: {} bytes", bytes.len()),
    ];
    if check_sig {
        let sig_script = format!(
            "$s = Get-AuthenticodeSignature -LiteralPath {}; [PSCustomObject]@{{ status = \"$($s.Status)\"; signer = if ($s.SignerCertificate) {{ $s.SignerCertificate.Subject }} else {{ '' }} }} | ConvertTo-Json -Compress",
            ps_single_quote(&resolved.to_string_lossy())
        );
        if let Ok(sig) = run_ps_json(&sig_script) {
            let raw_status = sig.get("status").and_then(|v| v.as_str()).unwrap_or("").trim();
            let status = if raw_status.is_empty() { "Unknown" } else { raw_status };
            let signer = sig.get("signer").and_then(|v| v.as_str()).unwrap_or("").trim();
            if signer.is_empty() {
                out.push(format!("Signature: {status}"));
            } else {
                out.push(format!("Signature: {status} ({signer})"));
            }
        }
    }
    if missing.is_empty() {
        out.push(format!("Imports ({}): all resolved", imports.len()));
    } else {
        out.push(format!("MISSING DLLs ({}): {}", missing.len(), missing.join(", ")));
        out.push(format!("All Imports ({}):", imports.len()));
    }
    if !imports.is_empty() {
        out.push(format!("  {}", imports.join(", ")));
    }
    Ok(out.join("\n"))
}

// ---------------------------------------------------------------------------
// 6. win_autoruns — Startup, Run keys, Scheduled Tasks, Auto Services
// ---------------------------------------------------------------------------

pub fn run_win_autoruns(args: &Value) -> Result<String, String> {
    let filter = args
        .get("filter")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let include_ms = args
        .get("include_microsoft")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(80)
        .clamp(1, 200) as usize;

    let filter_ps = ps_single_quote(filter);
    let inc_ms_ps = if include_ms { "$true" } else { "$false" };

    let script = format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$flt = {filter_ps}
$incMs = {inc_ms_ps}
$items = New-Object System.Collections.Generic.List[object]

$runKeys = @(
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run',
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce',
  'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run',
  'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce',
  'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run'
)
foreach ($rk in $runKeys) {{
  $props = Get-ItemProperty -Path $rk
  if ($props) {{
    foreach ($p in $props.PSObject.Properties) {{
      if ($p.Name -like 'PS*') {{ continue }}
      $items.Add([PSCustomObject]@{{ kind = 'Registry'; loc = $rk; name = $p.Name; cmd = "$($p.Value)" }})
    }}
  }}
}}

$startupDirs = @(
  [Environment]::GetFolderPath('Startup'),
  [Environment]::GetFolderPath('CommonStartup')
)
foreach ($sd in $startupDirs) {{
  if ($sd -and (Test-Path -LiteralPath $sd)) {{
    Get-ChildItem -LiteralPath $sd -File | ForEach-Object {{
      $items.Add([PSCustomObject]@{{ kind = 'StartupFolder'; loc = $sd; name = $_.Name; cmd = $_.FullName }})
    }}
  }}
}}

Get-ScheduledTask | Where-Object {{ $_.State -ne 'Disabled' }} | ForEach-Object {{
  if (-not $incMs -and $_.TaskPath -like '\Microsoft\*') {{ return }}
  $act = ($_.Actions | ForEach-Object {{ "$($_.Execute) $($_.Arguments)".Trim() }}) -join '; '
  $items.Add([PSCustomObject]@{{ kind = 'ScheduledTask'; loc = $_.TaskPath; name = $_.TaskName; cmd = $act }})
}}

Get-CimInstance Win32_Service -Filter "StartMode='Auto'" | ForEach-Object {{
  if (-not $incMs -and $_.PathName -like '*\Windows\system32\*') {{ return }}
  $items.Add([PSCustomObject]@{{ kind = 'AutoService'; loc = $_.State; name = $_.Name; cmd = "$($_.PathName)" }})
}}

$res = $items
if ($flt -ne '') {{
  $res = $res | Where-Object {{ $_.name -like "*$flt*" -or $_.cmd -like "*$flt*" -or $_.loc -like "*$flt*" }}
}}
$res = @($res | Select-Object -First {limit} | ForEach-Object {{
  $missing = $false
  $raw = "$($_.cmd)".Trim()
  if ($raw -ne '') {{
    $exe = ''
    if ($raw.StartsWith('"')) {{
      $q2 = $raw.IndexOf('"', 1)
      if ($q2 -gt 1) {{ $exe = $raw.Substring(1, $q2 - 1) }}
    }} else {{
      $exe = ($raw -split '\s+', 2)[0]
    }}
    $exe = [Environment]::ExpandEnvironmentVariables($exe)
    if ($exe -match '^[A-Za-z]:\\' -and -not (Test-Path -LiteralPath $exe)) {{
      $missing = $true
    }}
  }}
  [PSCustomObject]@{{ kind = $_.kind; loc = $_.loc; name = $_.name; cmd = $_.cmd; missing = $missing }}
}})
ConvertTo-Json -InputObject $res -Depth 3 -Compress
"#
    );

    let val = run_ps_json(&script)?;
    let arr = match val {
        Value::Array(a) => a,
        Value::Object(o) => vec![Value::Object(o)],
        _ => Vec::new(),
    };
    if arr.is_empty() {
        return Ok("[no matching autorun entries]".to_string());
    }
    let mut out = vec![format!("Autoruns ({} entries):", arr.len())];
    for item in &arr {
        let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let loc = item.get("loc").and_then(|v| v.as_str()).unwrap_or("");
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let cmd = item.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
        let missing = item.get("missing").and_then(|v| v.as_bool()).unwrap_or(false);
        let tag = if missing { " [MISSING]" } else { "" };
        out.push(format!("- [{kind}]{tag} {name} ({loc}) -> {cmd}"));
    }
    Ok(out.join("\n"))
}

// ---------------------------------------------------------------------------
// 7. win_reg_read + win_reg_snapshot
// ---------------------------------------------------------------------------

fn normalize_reg_key(raw: &str) -> String {
    let t = raw.trim().trim_matches('"').replace('/', "\\");
    if let Some(rest) = t.strip_prefix("HKEY_LOCAL_MACHINE\\") {
        format!("HKLM\\{rest}")
    } else if let Some(rest) = t.strip_prefix("HKEY_CURRENT_USER\\") {
        format!("HKCU\\{rest}")
    } else if let Some(rest) = t.strip_prefix("HKEY_CLASSES_ROOT\\") {
        format!("HKCR\\{rest}")
    } else if let Some(rest) = t.strip_prefix("HKEY_USERS\\") {
        format!("HKU\\{rest}")
    } else {
        t
    }
}

pub fn run_win_reg_read(args: &Value) -> Result<String, String> {
    let raw_key = args
        .get("key")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required string argument 'key'".to_string())?;
    let value_name = args
        .get("value")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let key = normalize_reg_key(raw_key);
    let mut cmd = Command::new("reg.exe");
    apply_no_window(&mut cmd);
    cmd.args(["query", &key]);
    if let Some(v) = value_name {
        cmd.args(["/v", v]);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = cmd
        .output()
        .map_err(|e| format!("reg.exe query failed: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        return Err(if stderr.is_empty() {
            format!("reg.exe query '{key}' failed (exit {:?})", out.status.code())
        } else {
            format!("reg.exe query '{key}': {stderr}")
        });
    }
    if stdout.is_empty() {
        return Ok(format!("[key '{key}' has no values]"));
    }
    let formatted: Vec<String> = stdout
        .lines()
        .map(|line| {
            if line.len() > 260 {
                let mut end = 240;
                while end > 0 && !line.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}... [truncated {} chars]", &line[..end], line.len() - end)
            } else {
                line.to_string()
            }
        })
        .collect();
    Ok(formatted.join("\n"))
}

pub fn run_win_reg_snapshot(args: &Value) -> Result<String, String> {
    let raw_key = args
        .get("key")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required string argument 'key'".to_string())?;
    let label = args
        .get("label")
        .and_then(|v| v.as_str())
        .map(|s| {
            s.chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "snapshot".to_string());

    let key = normalize_reg_key(raw_key);
    let dir = std::env::temp_dir().join("blackwell-reg-checkpoints");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("create checkpoint dir failed: {e}"))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out_file = dir.join(format!("{ts}-{label}.reg"));

    let mut cmd = Command::new("reg.exe");
    apply_no_window(&mut cmd);
    cmd.args(["export", &key])
        .arg(&out_file)
        .arg("/y")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = cmd
        .output()
        .map_err(|e| format!("reg.exe export failed: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("reg.exe export '{key}' failed: {stderr}"));
    }
    Ok(format!(
        "Snapshot saved: {}\nRestore with: reg.exe import \"{}\"",
        out_file.display(),
        out_file.display()
    ))
}

// ---------------------------------------------------------------------------
// 8. win_disk_health — Physical disk / NVMe SMART counters
// ---------------------------------------------------------------------------

pub fn run_win_disk_health() -> Result<String, String> {
    let script = r#"$ErrorActionPreference = 'SilentlyContinue'
$disks = @(Get-PhysicalDisk | ForEach-Object {
  $rel = $_ | Get-StorageReliabilityCounter
  [PSCustomObject]@{
    num = $_.DeviceId
    name = $_.FriendlyName
    bus = "$($_.BusType)"
    media = "$($_.MediaType)"
    health = "$($_.HealthStatus)"
    op = "$($_.OperationalStatus)"
    gb = [math]::Round($_.Size / 1GB, 1)
    temp = if ($rel) { $rel.Temperature } else { $null }
    wear = if ($rel) { $rel.Wear } else { $null }
    readErr = if ($rel) { $rel.ReadErrorsTotal } else { $null }
    writeErr = if ($rel) { $rel.WriteErrorsTotal } else { $null }
    hours = if ($rel) { $rel.PowerOnHours } else { $null }
  }
})
ConvertTo-Json -InputObject $disks -Depth 3 -Compress
"#;

    let val = run_ps_json(script)?;
    let arr = match val {
        Value::Array(a) => a,
        Value::Object(o) => vec![Value::Object(o)],
        _ => Vec::new(),
    };
    if arr.is_empty() {
        return Ok("[no physical disks reported by Get-PhysicalDisk]".to_string());
    }
    let mut lines = vec![format!("Physical Disks ({}):", arr.len())];
    for d in &arr {
        let num = d.get("num").and_then(|v| v.as_str()).unwrap_or("?");
        let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let bus = d.get("bus").and_then(|v| v.as_str()).unwrap_or("?");
        let media = d.get("media").and_then(|v| v.as_str()).unwrap_or("?");
        let health = d.get("health").and_then(|v| v.as_str()).unwrap_or("?");
        let gb = d.get("gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let mut smart = Vec::new();
        if let Some(t) = d.get("temp").and_then(|v| v.as_i64()) {
            smart.push(format!("{t}C"));
        }
        if let Some(w) = d.get("wear").and_then(|v| v.as_i64()) {
            smart.push(format!("wear={w}%"));
        }
        if let Some(h) = d.get("hours").and_then(|v| v.as_i64()) {
            smart.push(format!("{h}h"));
        }
        if let Some(re) = d.get("readErr").and_then(|v| v.as_i64()) {
            smart.push(format!("readErr={re}"));
        }
        if let Some(we) = d.get("writeErr").and_then(|v| v.as_i64()) {
            smart.push(format!("writeErr={we}"));
        }
        let smart_str = if smart.is_empty() {
            "SMART=n/a (may need Admin)".to_string()
        } else {
            smart.join(", ")
        };
        lines.push(format!(
            "- Disk {num}: {name} | {gb} GB {bus}/{media} | {health} | {smart_str}"
        ));
    }
    Ok(lines.join("\n"))
}

// ---------------------------------------------------------------------------
// 10. win_recycle — Native Win32 Recycle Bin (shell32.dll SHFileOperationW)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win_shell_recycle {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    const FO_DELETE: u32 = 0x0003;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;

    #[repr(C)]
    struct SHFILEOPSTRUCTW {
        hwnd: *mut core::ffi::c_void,
        w_func: u32,
        p_from: *const u16,
        p_to: *const u16,
        f_flags: u16,
        f_any_operations_aborted: i32,
        h_name_mappings: *mut core::ffi::c_void,
        lpsz_progress_title: *const u16,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHFileOperationW(lp_file_op: *mut SHFILEOPSTRUCTW) -> i32;
    }

    pub fn move_many_to_recycle_bin(paths: &[std::path::PathBuf]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        // SHFileOperationW accepts multiple NUL-separated paths terminated by an extra NUL.
        let mut wide: Vec<u16> = Vec::new();
        for p in paths {
            wide.extend(OsStr::new(p).encode_wide());
            wide.push(0);
        }
        wide.push(0);

        let mut op = SHFILEOPSTRUCTW {
            hwnd: core::ptr::null_mut(),
            w_func: FO_DELETE,
            p_from: wide.as_ptr(),
            p_to: core::ptr::null(),
            f_flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
            f_any_operations_aborted: 0,
            h_name_mappings: core::ptr::null_mut(),
            lpsz_progress_title: core::ptr::null(),
        };

        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc != 0 {
            return Err(format!(
                "SHFileOperationW failed with code {rc} (0x{rc:X}) for {} path(s)",
                paths.len()
            ));
        }
        if op.f_any_operations_aborted != 0 {
            return Err("Recycle Bin operation was aborted".to_string());
        }
        Ok(())
    }
}

pub fn run_win_recycle(args: &Value, default_root: Option<&Path>) -> Result<String, String> {
    let mut raw_paths: Vec<String> = Vec::new();
    if let Some(single) = args.get("path").and_then(|v| v.as_str()) {
        if !single.trim().is_empty() {
            raw_paths.push(single.to_string());
        }
    }
    if let Some(arr) = args.get("paths").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                if !s.trim().is_empty() {
                    raw_paths.push(s.to_string());
                }
            }
        }
    }
    if raw_paths.is_empty() {
        return Err("missing required argument 'path' or non-empty 'paths' array".to_string());
    }

    let root = crate::mcp_fs::resolve_root_for_win(args, default_root)?;
    let sys_root = std::env::var("SystemRoot")
        .unwrap_or_else(|_| "C:\\Windows".to_string())
        .to_ascii_lowercase();

    let mut targets: Vec<std::path::PathBuf> = Vec::with_capacity(raw_paths.len());
    for raw in &raw_paths {
        let target = crate::mcp_fs::resolve_path_for_win(raw, &root)?;
        if !target.exists() {
            return Err(format!("path does not exist: {}", target.display()));
        }
        // Canonicalize via GetFinalPathNameByHandleW to resolve junctions, symlinks,
        // 8.3 short names, and `..` before checking protected paths.
        let canon = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
        let canon_str = canon.to_string_lossy().replace('/', "\\");
        let stripped = canon_str
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| canon_str.strip_prefix(r"\\?\").map(|s| s.to_string()))
            .unwrap_or_else(|| canon_str.clone());
        let trimmed = stripped.trim_end_matches('\\');
        if trimmed.len() <= 2 && trimmed.ends_with(':') {
            return Err(format!("refusing to recycle drive root: {trimmed}"));
        }
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.starts_with(r"\\") {
            return Err(format!("refusing to recycle UNC path (not backed by Recycle Bin): {trimmed}"));
        }
        if lower == sys_root || lower.starts_with(&format!("{sys_root}\\")) {
            return Err(format!(
                "refusing to recycle protected Windows system path: {trimmed}"
            ));
        }
        let protected_roots = [
            std::env::var("USERPROFILE").ok(),
            std::env::var("ProgramFiles").ok(),
            std::env::var("ProgramFiles(x86)").ok(),
            std::env::var("ProgramData").ok(),
        ];
        for root_opt in protected_roots.into_iter().flatten() {
            let norm_root = root_opt.trim_end_matches('\\').to_ascii_lowercase();
            if !norm_root.is_empty() && lower == norm_root {
                return Err(format!(
                    "refusing to recycle protected root directory: {trimmed}"
                ));
            }
        }
        if lower.ends_with("harness-delete-guard.json")
            || lower.ends_with(r"codex-home\config.toml")
            || lower.ends_with(r"codex-home\agents.md")
            || lower.contains(r"codex-home\rules")
        {
            return Err(format!(
                "refusing to recycle protected harness policy path: {trimmed}"
            ));
        }
        targets.push(std::path::PathBuf::from(trimmed));
    }

    #[cfg(windows)]
    {
        win_shell_recycle::move_many_to_recycle_bin(&targets)?;
        if targets.len() == 1 {
            Ok(format!("Moved to Windows Recycle Bin: {}", targets[0].display()))
        } else {
            let preview: Vec<String> = targets
                .iter()
                .take(10)
                .map(|p| format!("  - {}", p.display()))
                .collect();
            let extra = if targets.len() > 10 {
                format!("\n  ... and {} more", targets.len() - 10)
            } else {
                String::new()
            };
            Ok(format!(
                "Moved {} items to Windows Recycle Bin:\n{}{}",
                targets.len(),
                preview.join("\n"),
                extra
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = targets;
        Err("win_recycle is only available on Windows".to_string())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn win_who_locks_detects_open_file_handle_from_current_process() {
        let dir = std::env::temp_dir().join(format!("blackwell-lock-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file_path = dir.join("locked.bin");
        let _handle = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&file_path)
            .unwrap();

        let out = run_win_who_locks(
            &json!({ "path": file_path.to_string_lossy() }),
            Some(&dir),
        )
        .unwrap();
        let pid_str = format!("PID {}", std::process::id());
        assert!(out.contains(&pid_str), "expected {pid_str} in: {out}");

        drop(_handle);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn win_events_and_services_ports_return_structured_output() {
        let ev = run_win_events(&json!({ "log": "System", "hours": 24, "limit": 5 })).unwrap();
        assert!(!ev.is_empty());

        let missing = run_win_events(&json!({ "log": "BogusLogXYZ_DoesNotExist", "hours": 24 }));
        assert!(missing.is_err(), "expected error for nonexistent log, got: {missing:?}");

        let sp = run_win_services_ports(&json!({
            "mode": "services",
            "filter": "EventLog",
            "limit": 5
        }))
        .unwrap();
        assert!(sp.contains("EventLog"), "got: {sp}");
    }

    #[test]
    fn win_pe_inspect_parses_notepad_and_reg_read_reads_windows_version() {
        let pe = run_win_pe_inspect(
            &json!({ "path": "C:\\Windows\\System32\\notepad.exe", "check_signature": true }),
            None,
        )
        .unwrap();
        assert!(pe.contains("x86_64") || pe.contains("ARM64"), "got: {pe}");
        assert!(pe.contains("Imports ("), "got: {pe}");
        assert!(pe.contains("Signature: Valid"), "expected Valid signature, got: {pe}");

        let reg = run_win_reg_read(&json!({
            "key": "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
            "value": "ProductName"
        }))
        .unwrap();
        assert!(reg.contains("ProductName"), "got: {reg}");

        let disks = run_win_disk_health().unwrap();
        assert!(disks.contains("Physical Disks"), "got: {disks}");

        assert_eq!(
            xml_unescape("Line1&#13;&#10;&#9;Line2 &amp; &#x41;"),
            "Line1   Line2 & A"
        );
    }

    #[test]
    fn win_recycle_refuses_drive_root_and_system_path() {
        assert!(run_win_recycle(&json!({ "path": "C:\\" }), None).is_err());
        assert!(run_win_recycle(&json!({ "path": "C:\\Windows\\System32\\notepad.exe" }), None).is_err());
    }
}
