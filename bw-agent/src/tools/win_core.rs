//! Windows-native PC/Server servicing MCP tools for the embedded Codex harness:
//! - `win_who_locks`      — Win32 Restart Manager API (`rstrtmgr.dll`), exact PID locking a file
//! - `win_events`         — Deduplicated, grouped Windows Event Log summaries
//! - `win_hw_tree`        — PnP parent -> child hardware bus tree with driver & problem codes
//! - `win_services_ports` — Windows services + listening TCP/UDP ports mapped to PID & binary
//!
//! All four tools are read-only and safe in Standard mode (with richer detail in Admin mode).

use serde_json::{json, Value};
fn resolve_root_for_win(args: &Value, default_root: Option<&Path>) -> Result<std::path::PathBuf, String> {
    if let Some(r) = args.get("root").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(std::path::PathBuf::from(r));
    }
    if let Some(dr) = default_root {
        return Ok(dr.to_path_buf());
    }
    std::env::current_dir().map_err(|e| format!("cannot resolve working directory: {e}"))
}

fn resolve_path_for_win(raw_path: &str, root: &Path) -> Result<std::path::PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("path cannot be empty".to_string());
    }
    let p = std::path::PathBuf::from(trimmed);
    Ok(if p.is_absolute() { p } else { root.join(p) })
}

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
                if err == 5 {
                    return Err(
                        "who_locks Access Denied (Win32 error 5): target file is locked by a system/elevated process or requires Administrator privileges."
                            .to_string(),
                    );
                }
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
                if err == 5 {
                    return Err(
                        "who_locks Access Denied (Win32 error 5): target file is locked by a system/elevated process or requires Administrator privileges."
                            .to_string(),
                    );
                }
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
    let root = resolve_root_for_win(args, default_root)?;
    let resolved = resolve_path_for_win(raw_path, &root)?;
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
// 3. win_hw_tree — Native Win32 cfgmgr32.dll PnP bus tree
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

    let devs = crate::tools::win32_native::enumerate_pnp_devices(
        filter,
        problems_only,
        include_phantom,
        limit,
    )?;
    if devs.is_empty() {
        return Ok("[no matching PnP devices]".to_string());
    }

    let mut lines = vec![format!("Matched {} PnP device(s):", devs.len())];
    for d in &devs {
        let mut meta = vec![format!("status={}", d.status)];
        if d.problem_code != 0 {
            meta.push(format!("CM_PROB={}", d.problem_code));
        }
        if !d.driver_version.is_empty() {
            meta.push(format!("drv={}", d.driver_version));
        }
        if !d.first_install.is_empty() {
            meta.push(format!("first={}", d.first_install));
        }
        if !d.last_arrival.is_empty() {
            meta.push(format!("arrived={}", d.last_arrival));
        }
        lines.push(format!("- [{}] {} ({}) | {}", d.cls, d.name, meta.join(", "), d.id));
        if !d.ancestry.is_empty() {
            lines.push(format!("    parent chain: {}", d.ancestry.join(" <- ")));
        }
    }
    Ok(lines.join("\n"))
}

// ---------------------------------------------------------------------------
// 4. win_services_ports — Native Win32 SCM + iphlpapi TCP/UDP + Toolhelp32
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

    let flt_lower = filter.to_ascii_lowercase();
    let mut out = Vec::new();

    if mode == "both" || mode == "services" {
        let svcs: Vec<_> = crate::tools::win32_native::enumerate_services()?
            .into_iter()
            .filter(|s| !running_only || s.state.eq_ignore_ascii_case("Running"))
            .filter(|s| {
                if flt_lower.is_empty() {
                    return true;
                }
                s.name.to_ascii_lowercase().contains(&flt_lower)
                    || s.display_name.to_ascii_lowercase().contains(&flt_lower)
                    || s.binary_path.to_ascii_lowercase().contains(&flt_lower)
            })
            .take(limit)
            .collect();
        out.push(format!("=== Services ({}) ===", svcs.len()));
        for s in &svcs {
            out.push(format!(
                "- {} ({}) | {}/{} | PID {} | {}",
                s.name, s.display_name, s.state, s.start_mode, s.pid, s.binary_path
            ));
        }
    }

    if mode == "both" || mode == "ports" {
        let procs = crate::tools::win32_native::snapshot_processes();
        let mut ports: Vec<_> = crate::tools::win32_native::enumerate_listening_ports()?
            .into_iter()
            .map(|p| {
                let (proc_name, exe) = procs
                    .get(&p.pid)
                    .cloned()
                    .unwrap_or_else(|| (String::new(), String::new()));
                (p, proc_name, exe)
            })
            .filter(|(p, proc_name, exe)| {
                if flt_lower.is_empty() {
                    return true;
                }
                p.port.to_string().contains(&flt_lower)
                    || proc_name.to_ascii_lowercase().contains(&flt_lower)
                    || exe.to_ascii_lowercase().contains(&flt_lower)
            })
            .collect();
        ports.sort_by(|(a, _, _), (b, _, _)| a.port.cmp(&b.port).then_with(|| a.proto.cmp(b.proto)));
        ports.truncate(limit);

        out.push(format!("=== Listening Ports ({}) ===", ports.len()));
        for (p, proc_name, exe) in &ports {
            if exe.is_empty() {
                out.push(format!("- {} {}:{} | PID {} {}", p.proto, p.addr, p.port, p.pid, proc_name));
            } else {
                out.push(format!(
                    "- {} {}:{} | PID {} {} ({})",
                    p.proto, p.addr, p.port, p.pid, proc_name, exe
                ));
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
    let root = resolve_root_for_win(args, default_root)?;
    let resolved = resolve_path_for_win(raw_path, &root)?;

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
        let (status, signer) = crate::tools::win32_native::verify_pe_authenticode(&resolved);
        if signer.is_empty() {
            out.push(format!("Signature: {status}"));
        } else {
            out.push(format!("Signature: {status} ({signer})"));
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
// 6. win_autoruns — Native Win32 Registry, Startup folders, schtasks, SCM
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

    let mut items: Vec<(&'static str, String, String, String)> = Vec::new();

    // 1. Registry Run / RunOnce keys
    let run_keys = [
        (
            crate::tools::win32_native::HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        ),
        (
            crate::tools::win32_native::HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
        ),
        (
            crate::tools::win32_native::HKEY_CURRENT_USER,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
            r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        ),
        (
            crate::tools::win32_native::HKEY_CURRENT_USER,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
            r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
        ),
        (
            crate::tools::win32_native::HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
        ),
    ];
    for (root, subkey, label) in run_keys {
        for (name, val) in crate::tools::win32_native::reg_enum_string_values(root, subkey) {
            items.push(("Registry", label.to_string(), name, val));
        }
    }

    // 2. Startup folders
    for dir in crate::tools::win32_native::startup_folder_paths() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.eq_ignore_ascii_case("desktop.ini") {
                        continue;
                    }
                    let full = entry.path().to_string_lossy().into_owned();
                    items.push(("StartupFolder", dir.clone(), name, full));
                }
            }
        }
    }

    // 3 & 4. Enabled Scheduled Tasks (30s cached) + Auto-start Services in parallel
    let (tasks, svcs_res) = std::thread::scope(|s| {
        let t_handle = s.spawn(crate::tools::win32_native::enumerate_scheduled_tasks);
        let s_handle = s.spawn(crate::tools::win32_native::enumerate_services);
        (
            t_handle.join().unwrap_or_default(),
            s_handle.join().unwrap_or_else(|_| Ok(Vec::new())),
        )
    });
    for task in tasks {
        if !task.enabled {
            continue;
        }
        if !include_ms && task.task_path.to_ascii_lowercase().starts_with(r"\microsoft\") {
            continue;
        }
        items.push(("ScheduledTask", task.task_path, task.task_name, task.command));
    }
    if let Ok(svcs) = svcs_res {
        for s in svcs {
            if !s.start_mode.eq_ignore_ascii_case("Auto") {
                continue;
            }
            if !include_ms
                && s.binary_path
                    .to_ascii_lowercase()
                    .contains(r"\windows\system32\")
            {
                continue;
            }
            items.push(("AutoService", s.state, s.name, s.binary_path));
        }
    }

    let flt_lower = filter.to_ascii_lowercase();
    let matched: Vec<_> = items
        .into_iter()
        .filter(|(kind, loc, name, cmd)| {
            if flt_lower.is_empty() {
                return true;
            }
            kind.to_ascii_lowercase().contains(&flt_lower)
                || name.to_ascii_lowercase().contains(&flt_lower)
                || cmd.to_ascii_lowercase().contains(&flt_lower)
                || loc.to_ascii_lowercase().contains(&flt_lower)
        })
        .take(limit)
        .collect();

    if matched.is_empty() {
        return Ok("[no matching autorun entries]".to_string());
    }
    let mut out = vec![format!("Autoruns ({} entries):", matched.len())];
    for (kind, loc, name, cmd) in &matched {
        let exe_raw = crate::tools::win32_native::extract_command_executable(cmd);
        let exe = crate::tools::win32_native::expand_env_strings(&exe_raw);
        let is_drive_path = exe.len() >= 3
            && exe.as_bytes()[0].is_ascii_alphabetic()
            && exe.as_bytes()[1] == b':'
            && exe.as_bytes()[2] == b'\\';
        let missing = is_drive_path && !Path::new(&exe).exists();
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
// 8. win_disk_health — Native Win32 IOCTL_STORAGE_QUERY_PROPERTY + NVMe SMART
// ---------------------------------------------------------------------------

pub fn run_win_disk_health() -> Result<String, String> {
    let disks = crate::tools::win32_native::enumerate_physical_disks()?;
    if disks.is_empty() {
        return Ok("[no physical disks reported]".to_string());
    }
    let mut lines = vec![format!("Physical Disks ({}):", disks.len())];
    for d in &disks {
        let mut smart = Vec::new();
        if let Some(t) = d.temp_c {
            smart.push(format!("{t}C"));
        }
        if let Some(w) = d.wear_pct {
            smart.push(format!("wear={w}%"));
        }
        if let Some(h) = d.power_on_hours {
            smart.push(format!("{h}h"));
        }
        if let Some(err) = d.media_errors {
            smart.push(format!("mediaErr={err}"));
        }
        let smart_str = if smart.is_empty() {
            "SMART=n/a (may need Admin)".to_string()
        } else {
            smart.join(", ")
        };
        lines.push(format!(
            "- Disk {}: {} | {} GB {}/{} | {} | {}",
            d.num, d.name, d.gb, d.bus, d.media, d.health, smart_str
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

    let root = resolve_root_for_win(args, default_root)?;
    let sys_root = std::env::var("SystemRoot")
        .unwrap_or_else(|_| "C:\\Windows".to_string())
        .to_ascii_lowercase();

    let mut targets: Vec<std::path::PathBuf> = Vec::with_capacity(raw_paths.len());
    for raw in &raw_paths {
        let target = resolve_path_for_win(raw, &root)?;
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
            "mode": "both",
            "limit": 8
        }))
        .unwrap();
        assert!(sp.contains("=== Services ("), "got: {sp}");
        assert!(sp.contains("=== Listening Ports ("), "got: {sp}");

        let sp_ev = run_win_services_ports(&json!({
            "mode": "services",
            "filter": "EventLog",
            "limit": 5
        }))
        .unwrap();
        assert!(sp_ev.contains("EventLog"), "got: {sp_ev}");
    }

    #[test]
    fn win_hw_tree_and_autoruns_return_structured_output() {
        let hw = run_win_hw_tree(&json!({ "filter": "Display", "limit": 5 })).unwrap();
        assert!(hw.contains("Matched ") && hw.contains("parent chain:"), "got: {hw}");

        let ar = run_win_autoruns(&json!({ "include_microsoft": true, "limit": 12 })).unwrap();
        assert!(ar.contains("Autoruns ("), "got: {ar}");

        let ar_tasks = run_win_autoruns(&json!({
            "filter": "ScheduledTask",
            "include_microsoft": true,
            "limit": 6
        }))
        .unwrap();
        assert!(ar_tasks.contains("[ScheduledTask]"), "got: {ar_tasks}");

        let ar_svcs = run_win_autoruns(&json!({
            "filter": "AutoService",
            "include_microsoft": false,
            "limit": 6
        }))
        .unwrap();
        assert!(ar_svcs.contains("[AutoService]"), "got: {ar_svcs}");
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
