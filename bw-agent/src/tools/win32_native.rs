//! Pure-Rust native Win32 FFI helpers for the harness MCP tools.
//!
//! Replaces all Windows PowerShell 5.1 subprocess wrappers with direct calls into
//! standard Windows system DLLs (`iphlpapi`, `cfgmgr32`, `advapi32`, `kernel32`,
//! `wintrust`, `crypt32`, `shlwapi`, `shell32`, `ole32`), plus native `schtasks.exe`
//! for non-elevated Scheduled Tasks enumeration. Zero extra crate dependencies.

use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct NetAdapterInfo {
    pub name: String,
    pub desc: String,
    pub status: String,
    pub speed: String,
    pub mac: String,
    pub drv: String,
    pub ipv4: String,
    pub ipv6: String,
    pub gw: String,
    pub dns: String,
}

#[derive(Debug, Clone)]
pub struct FirewallRuleInfo {
    pub raw_name: String,
    pub display_name: String,
    pub group: String,
    pub direction: String,
    pub action: String,
    pub enabled: bool,
    pub profile: String,
    pub protocol: String,
    pub local_port: String,
    pub program: String,
}

#[derive(Debug, Clone)]
pub struct PnpDeviceInfo {
    pub id: String,
    pub name: String,
    pub cls: String,
    pub status: String,
    pub problem_code: u32,
    pub driver_version: String,
    pub first_install: String,
    pub last_arrival: String,
    pub ancestry: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WinServiceInfo {
    pub name: String,
    pub display_name: String,
    pub state: String,
    pub start_mode: String,
    pub pid: u32,
    pub binary_path: String,
}

#[derive(Debug, Clone)]
pub struct ListeningPortInfo {
    pub proto: &'static str,
    pub addr: String,
    pub port: u16,
    pub pid: u32,
}

#[derive(Debug, Clone)]
pub struct ScheduledTaskInfo {
    pub task_path: String,
    pub task_name: String,
    pub enabled: bool,
    pub command: String,
}

#[derive(Debug, Clone)]
pub struct DiskHealthInfo {
    pub num: u32,
    pub name: String,
    pub bus: String,
    pub media: String,
    pub health: String,
    pub gb: f64,
    pub temp_c: Option<i64>,
    pub wear_pct: Option<i64>,
    pub power_on_hours: Option<u64>,
    pub media_errors: Option<u64>,
}

// ---------------------------------------------------------------------------
// Pure platform-independent parsers (unit-testable everywhere)
// ---------------------------------------------------------------------------

pub fn format_link_speed(bps: u64) -> String {
    if bps == 0 || bps == u64::MAX {
        return "0 bps".to_string();
    }
    if bps >= 1_000_000_000 {
        let gbps = bps as f64 / 1_000_000_000.0;
        if (gbps - gbps.round()).abs() < 0.01 {
            format!("{} Gbps", gbps.round() as u64)
        } else {
            format!("{gbps:.1} Gbps")
        }
    } else if bps >= 1_000_000 {
        let mbps = bps as f64 / 1_000_000.0;
        if (mbps - mbps.round()).abs() < 0.01 {
            format!("{} Mbps", mbps.round() as u64)
        } else {
            format!("{mbps:.1} Mbps")
        }
    } else if bps >= 1_000 {
        format!("{} Kbps", bps / 1_000)
    } else {
        format!("{bps} bps")
    }
}

pub fn format_firewall_protocol(proto: &str) -> String {
    match proto.trim() {
        "" | "*" => "Any".to_string(),
        "6" => "TCP".to_string(),
        "17" => "UDP".to_string(),
        "1" => "ICMPv4".to_string(),
        "58" => "ICMPv6".to_string(),
        "47" => "GRE".to_string(),
        "2" => "IGMP".to_string(),
        other => other.to_string(),
    }
}

/// Parse an MS-FASP Windows Firewall registry value (`v2.33|Action=Allow|Active=TRUE|...`).
pub fn parse_firewall_rule_value(
    raw_name: &str,
    value: &str,
    resolve_indirect: &mut impl FnMut(&str) -> String,
) -> Option<FirewallRuleInfo> {
    if !value.contains('|') {
        return None;
    }
    let mut action = "Allow".to_string();
    let mut enabled = true;
    let mut direction = "Inbound".to_string();
    let mut protocol = "Any".to_string();
    let mut lports: Vec<String> = Vec::new();
    let mut profiles: Vec<String> = Vec::new();
    let mut program = "Any".to_string();
    let mut display_name = String::new();
    let mut group = String::new();

    for part in value.split('|') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        match k {
            "Action" => {
                action = match v.to_ascii_lowercase().as_str() {
                    "allow" => "Allow".to_string(),
                    "block" => "Block".to_string(),
                    _ => v.to_string(),
                };
            }
            "Active" => {
                enabled = v.eq_ignore_ascii_case("TRUE");
            }
            "Dir" => {
                direction = match v.to_ascii_lowercase().as_str() {
                    "in" => "Inbound".to_string(),
                    "out" => "Outbound".to_string(),
                    _ => v.to_string(),
                };
            }
            "Protocol" => {
                protocol = format_firewall_protocol(v);
            }
            "LPort" => {
                if !v.is_empty() {
                    lports.push(v.to_string());
                }
            }
            "Profile" => {
                if !v.is_empty() && !profiles.iter().any(|p| p.eq_ignore_ascii_case(v)) {
                    profiles.push(v.to_string());
                }
            }
            "App" => {
                if !v.is_empty() {
                    program = v.to_string();
                }
            }
            "Name" => {
                display_name = resolve_indirect(v);
            }
            "EmbedCtxt" => {
                group = resolve_indirect(v);
            }
            _ => {}
        }
    }

    if display_name.is_empty() {
        display_name = raw_name.to_string();
    }
    let profile = if profiles.is_empty() {
        "Any".to_string()
    } else {
        profiles.join(", ")
    };
    let local_port = if lports.is_empty() {
        "Any".to_string()
    } else {
        lports.join(",")
    };

    Some(FirewallRuleInfo {
        raw_name: raw_name.to_string(),
        display_name,
        group,
        direction,
        action,
        enabled,
        profile,
        protocol,
        local_port,
        program,
    })
}

/// Parse an NVMe SMART / Health Information Log (Log Page `0x02`, 512 bytes).
/// Returns `(critical_warning, temp_c, wear_pct, power_on_hours, media_errors)`.
pub fn parse_nvme_health_log(buf: &[u8]) -> Option<(u8, Option<i64>, Option<i64>, Option<u64>, Option<u64>)> {
    if buf.len() < 176 {
        return None;
    }
    let crit = buf[0];
    let temp_k = u16::from_le_bytes([buf[1], buf[2]]) as i64;
    let temp_c = if (250..=450).contains(&temp_k) {
        Some(temp_k - 273)
    } else {
        None
    };
    let wear = buf[5] as i64;
    let wear_pct = if (0..=255).contains(&wear) {
        Some(wear)
    } else {
        None
    };
    let hours = u64::from_le_bytes(buf[128..136].try_into().ok()?);
    let media_errors = u64::from_le_bytes(buf[160..168].try_into().ok()?);
    Some((crit, temp_c, wear_pct, Some(hours), Some(media_errors)))
}

/// Parse one RFC-4180 CSV line (`schtasks.exe /query /fo CSV /v`).
pub fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    fields.push(cur);
    fields
}

/// Parse `schtasks.exe /query /fo CSV /v` stdout into scheduled task entries.
pub fn parse_schtasks_csv(csv: &str) -> Vec<ScheduledTaskInfo> {
    let mut lines = csv.lines();
    let Some(header_line) = lines.next() else {
        return Vec::new();
    };
    let headers = parse_csv_line(header_line);
    let col = |names: &[&str]| -> Option<usize> {
        headers.iter().position(|h| {
            let hl = h.trim().to_ascii_lowercase();
            names.iter().any(|n| hl == *n)
        })
    };
    // Support English header names and fall back to fixed positional indices for localized Windows.
    let idx_task_name = col(&["taskname"]).unwrap_or(1);
    let idx_status = col(&["status"]).unwrap_or(3);
    let idx_task_to_run = col(&["task to run"]).unwrap_or(8);
    let idx_state = col(&["scheduled task state"]).unwrap_or(11);

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols = parse_csv_line(trimmed);
        let full = cols.get(idx_task_name).map(|s| s.trim()).unwrap_or("");
        if full.is_empty() || full.eq_ignore_ascii_case("TaskName") {
            continue;
        }
        if !seen.insert(full.to_string()) {
            continue;
        }
        let status = cols.get(idx_status).map(|s| s.trim()).unwrap_or("");
        let state = cols.get(idx_state).map(|s| s.trim()).unwrap_or("");
        let enabled = !state.eq_ignore_ascii_case("Disabled")
            && !status.eq_ignore_ascii_case("Disabled");
        let cmd = cols.get(idx_task_to_run).map(|s| s.trim()).unwrap_or("");

        let (task_path, task_name) = match full.rfind('\\') {
            Some(pos) => (&full[..=pos], &full[pos + 1..]),
            None => ("\\", full),
        };
        out.push(ScheduledTaskInfo {
            task_path: task_path.to_string(),
            task_name: task_name.to_string(),
            enabled,
            command: cmd.to_string(),
        });
    }
    out
}

/// Extract the executable path from a command line string (handles quoted paths and
/// unquoted Windows paths containing spaces, e.g. `C:\Program Files\App\foo.exe /arg`).
pub fn extract_command_executable(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    const EXTS: &[&str] = &[
        ".exe", ".com", ".bat", ".cmd", ".msi", ".msc", ".vbs", ".wsf", ".ps1", ".lnk", ".scr",
    ];
    let mut best_end: Option<usize> = None;
    for ext in EXTS {
        let mut search_from = 0usize;
        while let Some(pos) = lower[search_from..].find(ext) {
            let end = search_from + pos + ext.len();
            let boundary_ok = match lower.as_bytes().get(end) {
                None => true,
                Some(&b) => b.is_ascii_whitespace() || b == b',' || b == b';',
            };
            if boundary_ok {
                best_end = Some(best_end.map_or(end, |cur| cur.min(end)));
                break;
            }
            search_from = end;
        }
    }
    if let Some(end) = best_end {
        return trimmed[..end].to_string();
    }
    trimmed.split_whitespace().next().unwrap_or("").to_string()
}

// ---------------------------------------------------------------------------
// Windows native implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::{c_void, OsStr};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::os::windows::ffi::OsStrExt;
    use std::process::{Command, Stdio};
    use std::ptr;

    pub const HKEY_CURRENT_USER: usize = 0x8000_0001;
    pub const HKEY_LOCAL_MACHINE: usize = 0x8000_0002;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WOW64_64KEY: u32 = 0x0100;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const ERROR_SUCCESS: u32 = 0;
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    const ERROR_MORE_DATA: u32 = 234;
    const ERROR_BUFFER_OVERFLOW: u32 = 111;

    pub fn to_wide_z(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn from_wide_z(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub unsafe fn from_wide_ptr(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while len < 32_768 && *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }

    pub unsafe fn from_cstr_ptr(p: *const u8) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while len < 4096 && *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf8_lossy(std::slice::from_raw_parts(p, len)).into_owned()
    }

    // ── kernel32 ─────────────────────────────────────────────────────────────

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FILETIME {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SYSTEMTIME {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }

    #[repr(C)]
    struct PROCESSENTRY32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const GENERIC_READ: u32 = 0x8000_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn CloseHandle(h: *mut c_void) -> i32;
        fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, size: u32) -> u32;
        fn FileTimeToLocalFileTime(ft: *const FILETIME, local: *mut FILETIME) -> i32;
        fn FileTimeToSystemTime(ft: *const FILETIME, st: *mut SYSTEMTIME) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snap: *mut c_void, entry: *mut PROCESSENTRY32W) -> i32;
        fn Process32NextW(snap: *mut c_void, entry: *mut PROCESSENTRY32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            proc_handle: *mut c_void,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            sec_attrs: *const c_void,
            creation_disposition: u32,
            flags_and_attrs: u32,
            template_file: *mut c_void,
        ) -> *mut c_void;
        fn DeviceIoControl(
            device: *mut c_void,
            ioctl_code: u32,
            in_buf: *const c_void,
            in_len: u32,
            out_buf: *mut c_void,
            out_len: u32,
            bytes_returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub fn expand_env_strings(raw: &str) -> String {
        if !raw.contains('%') {
            return raw.to_string();
        }
        let w = to_wide_z(raw);
        let needed = unsafe { ExpandEnvironmentStringsW(w.as_ptr(), ptr::null_mut(), 0) };
        if needed == 0 || needed > 32_768 {
            return raw.to_string();
        }
        let mut buf = vec![0u16; needed as usize];
        let written = unsafe { ExpandEnvironmentStringsW(w.as_ptr(), buf.as_mut_ptr(), needed) };
        if written == 0 {
            raw.to_string()
        } else {
            from_wide_z(&buf)
        }
    }

    fn format_filetime_local(ft_raw: u64) -> String {
        if ft_raw == 0 {
            return String::new();
        }
        let ft = FILETIME {
            low: ft_raw as u32,
            high: (ft_raw >> 32) as u32,
        };
        let mut local = FILETIME { low: 0, high: 0 };
        let mut st = SYSTEMTIME::default();
        unsafe {
            if FileTimeToLocalFileTime(&ft, &mut local) == 0 {
                return String::new();
            }
            if FileTimeToSystemTime(&local, &mut st) == 0 {
                return String::new();
            }
        }
        if st.year < 1980 || st.year > 2200 {
            return String::new();
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            st.year, st.month, st.day, st.hour, st.minute
        )
    }

    // ── advapi32 (Registry + SCM) ────────────────────────────────────────────

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: *mut c_void,
            subkey: *const u16,
            options: u32,
            sam: u32,
            result: *mut *mut c_void,
        ) -> u32;
        fn RegCloseKey(hkey: *mut c_void) -> u32;
        fn RegQueryValueExW(
            hkey: *mut c_void,
            value_name: *const u16,
            reserved: *const u32,
            val_type: *mut u32,
            data: *mut u8,
            cb_data: *mut u32,
        ) -> u32;
        fn RegEnumKeyExW(
            hkey: *mut c_void,
            index: u32,
            name: *mut u16,
            cch_name: *mut u32,
            reserved: *const u32,
            class: *mut u16,
            cch_class: *mut u32,
            last_write: *mut FILETIME,
        ) -> u32;
        fn RegEnumValueW(
            hkey: *mut c_void,
            index: u32,
            value_name: *mut u16,
            cch_value_name: *mut u32,
            reserved: *const u32,
            val_type: *mut u32,
            data: *mut u8,
            cb_data: *mut u32,
        ) -> u32;

        fn OpenSCManagerW(machine: *const u16, db: *const u16, access: u32) -> *mut c_void;
        fn CloseServiceHandle(handle: *mut c_void) -> i32;
        fn EnumServicesStatusExW(
            scm: *mut c_void,
            info_level: u32,
            service_type: u32,
            service_state: u32,
            services: *mut u8,
            cb_buf_size: u32,
            pcb_bytes_needed: *mut u32,
            lp_services_returned: *mut u32,
            lp_resume_handle: *mut u32,
            psz_group_name: *const u16,
        ) -> i32;
        fn OpenServiceW(scm: *mut c_void, name: *const u16, access: u32) -> *mut c_void;
        fn QueryServiceConfigW(
            service: *mut c_void,
            config: *mut u8,
            cb_buf_size: u32,
            pcb_bytes_needed: *mut u32,
        ) -> i32;
    }

    pub struct RegKey(*mut c_void);
    impl Drop for RegKey {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    pub fn reg_open_read(root: usize, subkey: &str) -> Option<RegKey> {
        let sub_w = to_wide_z(subkey);
        let mut h: *mut c_void = ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                root as *mut c_void,
                sub_w.as_ptr(),
                0,
                KEY_READ | KEY_WOW64_64KEY,
                &mut h,
            )
        };
        if rc == ERROR_SUCCESS && !h.is_null() {
            Some(RegKey(h))
        } else {
            None
        }
    }

    fn reg_read_string(key: &RegKey, name: &str) -> Option<String> {
        let name_w = to_wide_z(name);
        let mut typ = 0u32;
        let mut cb = 0u32;
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                ptr::null(),
                &mut typ,
                ptr::null_mut(),
                &mut cb,
            )
        };
        if rc != ERROR_SUCCESS || cb == 0 || (typ != REG_SZ && typ != REG_EXPAND_SZ) {
            return None;
        }
        let mut buf = vec![0u16; (cb as usize).div_ceil(2)];
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                ptr::null(),
                &mut typ,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        Some(from_wide_z(&buf))
    }

    fn reg_enum_subkeys(key: &RegKey) -> Vec<String> {
        let mut out = Vec::new();
        let mut name_buf = [0u16; 260];
        let mut idx = 0u32;
        loop {
            let mut cch = name_buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    key.0,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut cch,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_SUCCESS {
                out.push(String::from_utf16_lossy(&name_buf[..cch as usize]));
            }
            idx += 1;
            if idx > 16_384 {
                break;
            }
        }
        out
    }

    pub fn reg_enum_string_values(root: usize, subkey: &str) -> Vec<(String, String)> {
        let Some(key) = reg_open_read(root, subkey) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut name_buf = vec![0u16; 512];
        let mut data_buf = vec![0u8; 4096];
        let mut idx = 0u32;
        loop {
            let mut cch_name = name_buf.len() as u32;
            let mut typ = 0u32;
            let mut cb_data = data_buf.len() as u32;
            let mut rc = unsafe {
                RegEnumValueW(
                    key.0,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut cch_name,
                    ptr::null(),
                    &mut typ,
                    data_buf.as_mut_ptr(),
                    &mut cb_data,
                )
            };
            if rc == ERROR_MORE_DATA {
                if cb_data as usize > data_buf.len() && cb_data <= 256 * 1024 {
                    data_buf.resize(cb_data as usize + 4, 0);
                }
                cch_name = name_buf.len() as u32;
                cb_data = data_buf.len() as u32;
                rc = unsafe {
                    RegEnumValueW(
                        key.0,
                        idx,
                        name_buf.as_mut_ptr(),
                        &mut cch_name,
                        ptr::null(),
                        &mut typ,
                        data_buf.as_mut_ptr(),
                        &mut cb_data,
                    )
                };
            }
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_SUCCESS && (typ == REG_SZ || typ == REG_EXPAND_SZ) {
                let name = String::from_utf16_lossy(&name_buf[..cch_name as usize]);
                let words = (cb_data as usize) / 2;
                let mut u16s = Vec::with_capacity(words);
                for chunk in data_buf[..words * 2].chunks_exact(2) {
                    u16s.push(u16::from_le_bytes([chunk[0], chunk[1]]));
                }
                let val = from_wide_z(&u16s);
                out.push((name, val));
            }
            idx += 1;
            if idx > 32_768 {
                break;
            }
        }
        out
    }

    // ── shlwapi / shell32 / ole32 ────────────────────────────────────────────

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct GUID {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    #[link(name = "shlwapi")]
    extern "system" {
        fn SHLoadIndirectString(
            psz_source: *const u16,
            psz_out_buf: *mut u16,
            cch_out_buf: u32,
            ppv_reserved: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const GUID,
            flags: u32,
            token: *mut c_void,
            ppsz_path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(pv: *mut c_void);
    }

    pub fn load_indirect_string(raw: &str) -> String {
        if !raw.starts_with('@') {
            return raw.to_string();
        }
        let src = to_wide_z(raw);
        let mut out = [0u16; 512];
        let hr = unsafe {
            SHLoadIndirectString(src.as_ptr(), out.as_mut_ptr(), out.len() as u32, ptr::null_mut())
        };
        if hr >= 0 {
            let s = from_wide_z(&out);
            if !s.is_empty() {
                return s;
            }
        }
        raw.to_string()
    }

    pub fn startup_folder_paths() -> Vec<String> {
        // FOLDERID_Startup = {B97D20BB-F46A-4C97-BA10-5E3608430854}
        const FOLDERID_STARTUP: GUID = GUID {
            data1: 0xB97D_20BB,
            data2: 0xF46A,
            data3: 0x4C97,
            data4: [0xBA, 0x10, 0x5E, 0x36, 0x08, 0x43, 0x08, 0x54],
        };
        // FOLDERID_CommonStartup = {82A5EA35-D9CD-47C5-9629-E15D2F714E6E}
        const FOLDERID_COMMON_STARTUP: GUID = GUID {
            data1: 0x82A5_EA35,
            data2: 0xD9CD,
            data3: 0x47C5,
            data4: [0x96, 0x29, 0xE1, 0x5D, 0x2F, 0x71, 0x4E, 0x6E],
        };
        let mut paths = Vec::new();
        for guid in &[FOLDERID_STARTUP, FOLDERID_COMMON_STARTUP] {
            let mut p: *mut u16 = ptr::null_mut();
            let hr = unsafe { SHGetKnownFolderPath(guid, 0, ptr::null_mut(), &mut p) };
            if hr >= 0 && !p.is_null() {
                let s = unsafe { from_wide_ptr(p) };
                unsafe { CoTaskMemFree(p as *mut c_void) };
                if !s.is_empty() {
                    paths.push(s);
                }
            }
        }
        paths
    }

    // ── Process Snapshot (kernel32 Toolhelp32) ───────────────────────────────

    pub fn snapshot_processes() -> HashMap<u32, (String, String)> {
        let mut map = HashMap::new();
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return map;
        }
        let _guard = HandleGuard(snap);

        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dw_size = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if unsafe { Process32FirstW(snap, &mut entry) } == 0 {
            return map;
        }
        let mut path_buf = [0u16; 1024];
        loop {
            let pid = entry.th32_process_id;
            let name = from_wide_z(&entry.sz_exe_file);
            let exe = if pid > 4 {
                let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if !h.is_null() {
                    let _pg = HandleGuard(h);
                    let mut len = path_buf.len() as u32;
                    if unsafe { QueryFullProcessImageNameW(h, 0, path_buf.as_mut_ptr(), &mut len) } != 0 {
                        String::from_utf16_lossy(&path_buf[..len as usize])
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            map.insert(pid, (name, exe));
            entry.dw_size = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
        map
    }

    // ── Services (advapi32 SCM) ──────────────────────────────────────────────

    struct ScHandle(*mut c_void);
    impl Drop for ScHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = CloseServiceHandle(self.0);
                }
            }
        }
    }

    #[repr(C)]
    struct SERVICE_STATUS_PROCESS {
        dw_service_type: u32,
        dw_current_state: u32,
        dw_controls_accepted: u32,
        dw_win32_exit_code: u32,
        dw_service_specific_exit_code: u32,
        dw_check_point: u32,
        dw_wait_hint: u32,
        dw_process_id: u32,
        dw_service_flags: u32,
    }

    #[repr(C)]
    struct ENUM_SERVICE_STATUS_PROCESSW {
        lp_service_name: *const u16,
        lp_display_name: *const u16,
        service_status_process: SERVICE_STATUS_PROCESS,
    }

    #[repr(C)]
    struct QUERY_SERVICE_CONFIGW {
        dw_service_type: u32,
        dw_start_type: u32,
        dw_error_control: u32,
        lp_binary_path_name: *const u16,
        lp_load_order_group: *const u16,
        dw_tag_id: u32,
        lp_dependencies: *const u16,
        lp_service_start_name: *const u16,
        lp_display_name: *const u16,
    }

    fn svc_state_label(code: u32) -> &'static str {
        match code {
            1 => "Stopped",
            2 => "StartPending",
            3 => "StopPending",
            4 => "Running",
            5 => "ContinuePending",
            6 => "PausePending",
            7 => "Paused",
            _ => "Unknown",
        }
    }

    fn svc_start_label(code: u32) -> &'static str {
        match code {
            0 => "Boot",
            1 => "System",
            2 => "Auto",
            3 => "Manual",
            4 => "Disabled",
            _ => "Unknown",
        }
    }

    pub fn enumerate_services() -> Result<Vec<WinServiceInfo>, String> {
        const SC_MANAGER_ENUMERATE_SERVICE: u32 = 0x0004;
        const SERVICE_QUERY_CONFIG: u32 = 0x0001;
        const SC_ENUM_PROCESS_INFO: u32 = 0;
        const SERVICE_WIN32: u32 = 0x0000_0030;
        const SERVICE_STATE_ALL: u32 = 3;

        let scm_raw = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ENUMERATE_SERVICE) };
        if scm_raw.is_null() {
            return Err("OpenSCManagerW failed".to_string());
        }
        let scm = ScHandle(scm_raw);

        let mut needed = 0u32;
        let mut count = 0u32;
        let mut resume = 0u32;
        unsafe {
            let _ = EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                ptr::null_mut(),
                0,
                &mut needed,
                &mut count,
                &mut resume,
                ptr::null(),
            );
        }
        if needed == 0 {
            return Ok(Vec::new());
        }

        let words = (needed as usize + 4096).div_ceil(8);
        let mut buf = vec![0u64; words];
        let buf_len = (buf.len() * 8) as u32;
        resume = 0;
        let ok = unsafe {
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr() as *mut u8,
                buf_len,
                &mut needed,
                &mut count,
                &mut resume,
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err("EnumServicesStatusExW failed".to_string());
        }

        let entries = unsafe {
            std::slice::from_raw_parts(
                buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW,
                count as usize,
            )
        };

        let mut cfg_buf = vec![0u64; 1024]; // 8 KiB reusable buffer for QueryServiceConfigW
        let mut out = Vec::with_capacity(entries.len());
        for e in entries {
            let name = unsafe { from_wide_ptr(e.lp_service_name) };
            let display_name = unsafe { from_wide_ptr(e.lp_display_name) };
            let state = svc_state_label(e.service_status_process.dw_current_state).to_string();
            let pid = e.service_status_process.dw_process_id;

            let mut start_mode = String::new();
            let mut binary_path = String::new();
            let svc_raw = unsafe { OpenServiceW(scm.0, e.lp_service_name, SERVICE_QUERY_CONFIG) };
            if !svc_raw.is_null() {
                let svc = ScHandle(svc_raw);
                let mut cfg_needed = 0u32;
                let cap = (cfg_buf.len() * 8) as u32;
                if unsafe {
                    QueryServiceConfigW(
                        svc.0,
                        cfg_buf.as_mut_ptr() as *mut u8,
                        cap,
                        &mut cfg_needed,
                    )
                } != 0
                {
                    let cfg = unsafe { &*(cfg_buf.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
                    start_mode = svc_start_label(cfg.dw_start_type).to_string();
                    binary_path = unsafe { from_wide_ptr(cfg.lp_binary_path_name) };
                }
            }

            out.push(WinServiceInfo {
                name,
                display_name,
                state,
                start_mode,
                pid,
                binary_path,
            });
        }
        Ok(out)
    }

    // ── Listening TCP/UDP Ports & Network Adapters (iphlpapi.dll) ────────────

    const AF_UNSPEC: u32 = 0;
    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    const TCP_TABLE_OWNER_PID_LISTENER: u32 = 3;
    const UDP_TABLE_OWNER_PID: u32 = 1;
    const GAA_FLAG_INCLUDE_PREFIX: u32 = 0x0010;
    const GAA_FLAG_INCLUDE_GATEWAYS: u32 = 0x0080;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

    #[repr(C)]
    struct MIB_TCPROW_OWNER_PID {
        dw_state: u32,
        dw_local_addr: u32,
        dw_local_port: u32,
        dw_remote_addr: u32,
        dw_remote_port: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    struct MIB_TCP6ROW_OWNER_PID {
        uc_local_addr: [u8; 16],
        dw_local_scope_id: u32,
        dw_local_port: u32,
        uc_remote_addr: [u8; 16],
        dw_remote_scope_id: u32,
        dw_remote_port: u32,
        dw_state: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    struct MIB_UDPROW_OWNER_PID {
        dw_local_addr: u32,
        dw_local_port: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    struct MIB_UDP6ROW_OWNER_PID {
        uc_local_addr: [u8; 16],
        dw_local_scope_id: u32,
        dw_local_port: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    struct SOCKET_ADDRESS {
        lp_sockaddr: *const u8,
        i_sockaddr_length: i32,
    }

    #[repr(C)]
    struct IP_ADAPTER_UNICAST_ADDRESS_LH {
        length: u32,
        flags: u32,
        next: *const IP_ADAPTER_UNICAST_ADDRESS_LH,
        address: SOCKET_ADDRESS,
        prefix_origin: u32,
        suffix_origin: u32,
        dad_state: u32,
        valid_lifetime: u32,
        preferred_lifetime: u32,
        lease_lifetime: u32,
        on_link_prefix_length: u8,
    }

    #[repr(C)]
    struct IP_ADAPTER_ADDR_NODE {
        length: u32,
        reserved: u32,
        next: *const IP_ADAPTER_ADDR_NODE,
        address: SOCKET_ADDRESS,
    }

    #[repr(C)]
    struct IP_ADAPTER_ADDRESSES_LH {
        length: u32,
        if_index: u32,
        next: *const IP_ADAPTER_ADDRESSES_LH,
        adapter_name: *const u8,
        first_unicast_address: *const IP_ADAPTER_UNICAST_ADDRESS_LH,
        first_anycast_address: *const c_void,
        first_multicast_address: *const c_void,
        first_dns_server_address: *const IP_ADAPTER_ADDR_NODE,
        dns_suffix: *const u16,
        description: *const u16,
        friendly_name: *const u16,
        physical_address: [u8; 8],
        physical_address_length: u32,
        flags: u32,
        mtu: u32,
        if_type: u32,
        oper_status: u32,
        ipv6_if_index: u32,
        zone_indices: [u32; 16],
        first_prefix: *const c_void,
        transmit_link_speed: u64,
        receive_link_speed: u64,
        first_wins_server_address: *const c_void,
        first_gateway_address: *const IP_ADAPTER_ADDR_NODE,
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            table: *mut c_void,
            size: *mut u32,
            order: i32,
            af: u32,
            table_class: u32,
            reserved: u32,
        ) -> u32;
        fn GetExtendedUdpTable(
            table: *mut c_void,
            size: *mut u32,
            order: i32,
            af: u32,
            table_class: u32,
            reserved: u32,
        ) -> u32;
        fn GetAdaptersAddresses(
            family: u32,
            flags: u32,
            reserved: *const c_void,
            adapter_addresses: *mut c_void,
            size_pointer: *mut u32,
        ) -> u32;
    }

    fn net_port(raw_dword: u32) -> u16 {
        u16::from_be(raw_dword as u16)
    }

    unsafe fn format_sockaddr(sa: &SOCKET_ADDRESS) -> Option<(u16, String)> {
        if sa.lp_sockaddr.is_null() || sa.i_sockaddr_length < 8 {
            return None;
        }
        let family = u16::from_ne_bytes([*sa.lp_sockaddr, *sa.lp_sockaddr.add(1)]);
        if family == AF_INET as u16 && sa.i_sockaddr_length >= 8 {
            let b = [
                *sa.lp_sockaddr.add(4),
                *sa.lp_sockaddr.add(5),
                *sa.lp_sockaddr.add(6),
                *sa.lp_sockaddr.add(7),
            ];
            Some((family, Ipv4Addr::from(b).to_string()))
        } else if family == AF_INET6 as u16 && sa.i_sockaddr_length >= 24 {
            let mut b = [0u8; 16];
            ptr::copy_nonoverlapping(sa.lp_sockaddr.add(8), b.as_mut_ptr(), 16);
            Some((family, Ipv6Addr::from(b).to_string()))
        } else {
            None
        }
    }

    pub fn enumerate_listening_ports() -> Result<Vec<ListeningPortInfo>, String> {
        let mut out = Vec::new();

        // TCP IPv4 listeners
        {
            let mut sz = 0u32;
            unsafe {
                let _ = GetExtendedTcpTable(
                    ptr::null_mut(),
                    &mut sz,
                    0,
                    AF_INET,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                );
            }
            if sz > 0 {
                let mut buf = vec![0u32; (sz as usize + 64).div_ceil(4)];
                sz = (buf.len() * 4) as u32;
                if unsafe {
                    GetExtendedTcpTable(
                        buf.as_mut_ptr() as *mut c_void,
                        &mut sz,
                        0,
                        AF_INET,
                        TCP_TABLE_OWNER_PID_LISTENER,
                        0,
                    )
                } == ERROR_SUCCESS
                {
                    let n = buf[0] as usize;
                    let rows = unsafe {
                        std::slice::from_raw_parts(
                            buf.as_ptr().add(1) as *const MIB_TCPROW_OWNER_PID,
                            n,
                        )
                    };
                    for r in rows {
                        out.push(ListeningPortInfo {
                            proto: "TCP",
                            addr: Ipv4Addr::from(r.dw_local_addr.to_ne_bytes()).to_string(),
                            port: net_port(r.dw_local_port),
                            pid: r.dw_owning_pid,
                        });
                    }
                }
            }
        }

        // TCP IPv6 listeners
        {
            let mut sz = 0u32;
            unsafe {
                let _ = GetExtendedTcpTable(
                    ptr::null_mut(),
                    &mut sz,
                    0,
                    AF_INET6,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                );
            }
            if sz > 0 {
                let mut buf = vec![0u32; (sz as usize + 64).div_ceil(4)];
                sz = (buf.len() * 4) as u32;
                if unsafe {
                    GetExtendedTcpTable(
                        buf.as_mut_ptr() as *mut c_void,
                        &mut sz,
                        0,
                        AF_INET6,
                        TCP_TABLE_OWNER_PID_LISTENER,
                        0,
                    )
                } == ERROR_SUCCESS
                {
                    let n = buf[0] as usize;
                    let rows = unsafe {
                        std::slice::from_raw_parts(
                            buf.as_ptr().add(1) as *const MIB_TCP6ROW_OWNER_PID,
                            n,
                        )
                    };
                    for r in rows {
                        out.push(ListeningPortInfo {
                            proto: "TCP",
                            addr: Ipv6Addr::from(r.uc_local_addr).to_string(),
                            port: net_port(r.dw_local_port),
                            pid: r.dw_owning_pid,
                        });
                    }
                }
            }
        }

        // UDP IPv4 endpoints
        {
            let mut sz = 0u32;
            unsafe {
                let _ = GetExtendedUdpTable(
                    ptr::null_mut(),
                    &mut sz,
                    0,
                    AF_INET,
                    UDP_TABLE_OWNER_PID,
                    0,
                );
            }
            if sz > 0 {
                let mut buf = vec![0u32; (sz as usize + 64).div_ceil(4)];
                sz = (buf.len() * 4) as u32;
                if unsafe {
                    GetExtendedUdpTable(
                        buf.as_mut_ptr() as *mut c_void,
                        &mut sz,
                        0,
                        AF_INET,
                        UDP_TABLE_OWNER_PID,
                        0,
                    )
                } == ERROR_SUCCESS
                {
                    let n = buf[0] as usize;
                    let rows = unsafe {
                        std::slice::from_raw_parts(
                            buf.as_ptr().add(1) as *const MIB_UDPROW_OWNER_PID,
                            n,
                        )
                    };
                    for r in rows {
                        out.push(ListeningPortInfo {
                            proto: "UDP",
                            addr: Ipv4Addr::from(r.dw_local_addr.to_ne_bytes()).to_string(),
                            port: net_port(r.dw_local_port),
                            pid: r.dw_owning_pid,
                        });
                    }
                }
            }
        }

        // UDP IPv6 endpoints
        {
            let mut sz = 0u32;
            unsafe {
                let _ = GetExtendedUdpTable(
                    ptr::null_mut(),
                    &mut sz,
                    0,
                    AF_INET6,
                    UDP_TABLE_OWNER_PID,
                    0,
                );
            }
            if sz > 0 {
                let mut buf = vec![0u32; (sz as usize + 64).div_ceil(4)];
                sz = (buf.len() * 4) as u32;
                if unsafe {
                    GetExtendedUdpTable(
                        buf.as_mut_ptr() as *mut c_void,
                        &mut sz,
                        0,
                        AF_INET6,
                        UDP_TABLE_OWNER_PID,
                        0,
                    )
                } == ERROR_SUCCESS
                {
                    let n = buf[0] as usize;
                    let rows = unsafe {
                        std::slice::from_raw_parts(
                            buf.as_ptr().add(1) as *const MIB_UDP6ROW_OWNER_PID,
                            n,
                        )
                    };
                    for r in rows {
                        out.push(ListeningPortInfo {
                            proto: "UDP",
                            addr: Ipv6Addr::from(r.uc_local_addr).to_string(),
                            port: net_port(r.dw_local_port),
                            pid: r.dw_owning_pid,
                        });
                    }
                }
            }
        }

        Ok(out)
    }

    fn load_nic_driver_versions() -> HashMap<String, String> {
        let mut map = HashMap::new();
        let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
        let Some(root) = reg_open_read(HKEY_LOCAL_MACHINE, base) else {
            return map;
        };
        for sub in reg_enum_subkeys(&root) {
            if sub.len() != 4 || !sub.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let sub_path = format!(r"{base}\{sub}");
            let Some(k) = reg_open_read(HKEY_LOCAL_MACHINE, &sub_path) else {
                continue;
            };
            if let (Some(guid), Some(ver)) = (
                reg_read_string(&k, "NetCfgInstanceId"),
                reg_read_string(&k, "DriverVersion"),
            ) {
                map.insert(guid.to_ascii_lowercase(), ver);
            }
        }
        map
    }

    pub fn enumerate_net_adapters() -> Result<Vec<NetAdapterInfo>, String> {
        let flags = GAA_FLAG_INCLUDE_PREFIX | GAA_FLAG_INCLUDE_GATEWAYS;
        let mut sz = 32_768u32;
        let mut buf = vec![0u64; (sz as usize).div_ceil(8)];
        let mut rc = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC,
                flags,
                ptr::null(),
                buf.as_mut_ptr() as *mut c_void,
                &mut sz,
            )
        };
        if rc == ERROR_BUFFER_OVERFLOW {
            buf.resize((sz as usize + 1024).div_ceil(8), 0);
            sz = (buf.len() * 8) as u32;
            rc = unsafe {
                GetAdaptersAddresses(
                    AF_UNSPEC,
                    flags,
                    ptr::null(),
                    buf.as_mut_ptr() as *mut c_void,
                    &mut sz,
                )
            };
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("GetAdaptersAddresses failed with Win32 error {rc}"));
        }

        let drv_map = load_nic_driver_versions();
        let mut out = Vec::new();
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = unsafe { &*cur };
            cur = a.next;
            if a.if_type == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }

            let guid = unsafe { from_cstr_ptr(a.adapter_name) }.to_ascii_lowercase();
            let name = unsafe { from_wide_ptr(a.friendly_name) };
            let desc = unsafe { from_wide_ptr(a.description) };
            let status = match a.oper_status {
                1 => "Up",
                2 => "Down",
                3 => "Testing",
                4 => "Unknown",
                5 => "Dormant",
                6 => "NotPresent",
                7 => "LowerLayerDown",
                _ => "Unknown",
            }
            .to_string();

            let link_bps = if a.transmit_link_speed != 0 && a.transmit_link_speed != u64::MAX {
                a.transmit_link_speed
            } else if a.receive_link_speed != 0 && a.receive_link_speed != u64::MAX {
                a.receive_link_speed
            } else {
                0
            };
            let speed = format_link_speed(link_bps);

            let mac_len = (a.physical_address_length as usize).min(a.physical_address.len());
            let mac = a.physical_address[..mac_len]
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join("-");
            let drv = drv_map.get(&guid).cloned().unwrap_or_default();

            let mut v4_list = Vec::new();
            let mut v6_list = Vec::new();
            let mut ua = a.first_unicast_address;
            while !ua.is_null() {
                let u = unsafe { &*ua };
                ua = u.next;
                // Skip deprecated IPv6 addresses (IpDadStateDeprecated == 2).
                if let Some((fam, ip)) = unsafe { format_sockaddr(&u.address) } {
                    let cidr = format!("{ip}/{}", u.on_link_prefix_length);
                    if fam == AF_INET as u16 {
                        v4_list.push(cidr);
                    } else if fam == AF_INET6 as u16 && u.dad_state != 2 {
                        v6_list.push(cidr);
                    }
                }
            }

            let mut gw_list = Vec::new();
            let mut ga = a.first_gateway_address;
            while !ga.is_null() {
                let g = unsafe { &*ga };
                ga = g.next;
                if let Some((fam, ip)) = unsafe { format_sockaddr(&g.address) } {
                    if fam == AF_INET as u16 {
                        gw_list.push(ip);
                    }
                }
            }

            let mut dns_list = Vec::new();
            let mut da = a.first_dns_server_address;
            while !da.is_null() {
                let d = unsafe { &*da };
                da = d.next;
                if let Some((_, ip)) = unsafe { format_sockaddr(&d.address) } {
                    if !ip.starts_with("fec0:") {
                        dns_list.push(ip);
                    }
                }
            }

            out.push(NetAdapterInfo {
                name,
                desc,
                status,
                speed,
                mac,
                drv,
                ipv4: v4_list.join(", "),
                ipv6: v6_list.join(", "),
                gw: gw_list.join(", "),
                dns: dns_list.join(", "),
            });
        }
        Ok(out)
    }

    // ── Firewall Rules (Registry + SHLoadIndirectString) ─────────────────────

    pub fn enumerate_firewall_rules() -> Result<Vec<FirewallRuleInfo>, String> {
        let mut raw_entries = reg_enum_string_values(
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules",
        );
        raw_entries.extend(reg_enum_string_values(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Policies\Microsoft\WindowsFirewall\FirewallRules",
        ));

        let mut indirect_cache: HashMap<String, String> = HashMap::new();
        let mut resolve = |s: &str| -> String {
            if !s.starts_with('@') {
                return s.to_string();
            }
            if let Some(hit) = indirect_cache.get(s) {
                return hit.clone();
            }
            let resolved = load_indirect_string(s);
            indirect_cache.insert(s.to_string(), resolved.clone());
            resolved
        };

        let mut out = Vec::with_capacity(raw_entries.len());
        for (name, val) in raw_entries {
            if let Some(rule) = parse_firewall_rule_value(&name, &val, &mut resolve) {
                out.push(rule);
            }
        }
        Ok(out)
    }

    // ── PnP Hardware Tree (cfgmgr32.dll) ─────────────────────────────────────

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct DEVPROPKEY {
        fmtid: GUID,
        pid: u32,
    }

    const CR_SUCCESS: u32 = 0;
    const CR_BUFFER_SMALL: u32 = 26;
    const CM_GETIDLIST_FILTER_PRESENT: u32 = 0x0000_0100;
    const CM_LOCATE_DEVNODE_NORMAL: u32 = 0x0000_0000;
    const CM_LOCATE_DEVNODE_PHANTOM: u32 = 0x0000_0001;
    const DN_HAS_PROBLEM: u32 = 0x0000_0400;
    const DEVPROP_TYPE_UINT32: u32 = 7;
    const DEVPROP_TYPE_FILETIME: u32 = 16;
    const DEVPROP_TYPE_STRING: u32 = 18;

    const GUID_DEVPROP_BASE: GUID = GUID {
        data1: 0xA45C_254E,
        data2: 0xDF1C,
        data3: 0x4EFD,
        data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0],
    };
    const GUID_DEVPROP_DRV: GUID = GUID {
        data1: 0xA8B8_65DD,
        data2: 0x2E3D,
        data3: 0x4094,
        data4: [0xAD, 0x97, 0xE5, 0x93, 0xA7, 0x0C, 0x75, 0xD6],
    };
    const GUID_DEVPROP_DATES: GUID = GUID {
        data1: 0x83DA_6326,
        data2: 0x97A6,
        data3: 0x4088,
        data4: [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29],
    };
    const GUID_DEVPROP_STATE: GUID = GUID {
        data1: 0x4340_A6C5,
        data2: 0x93FA,
        data3: 0x4706,
        data4: [0x97, 0x2C, 0x7B, 0x64, 0x80, 0x08, 0xA5, 0xA7],
    };

    const DEVPKEY_DEVICE_DEVICEDESC: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_BASE, pid: 2 };
    const DEVPKEY_DEVICE_CLASS: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_BASE, pid: 9 };
    const DEVPKEY_DEVICE_MANUFACTURER: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_BASE, pid: 13 };
    const DEVPKEY_DEVICE_FRIENDLYNAME: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_BASE, pid: 14 };
    const DEVPKEY_DEVICE_DRIVERVERSION: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_DRV, pid: 3 };
    const DEVPKEY_DEVICE_FIRSTINSTALLDATE: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_DATES, pid: 101 };
    const DEVPKEY_DEVICE_LASTARRIVALDATE: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_DATES, pid: 102 };
    const DEVPKEY_DEVICE_PROBLEMCODE: DEVPROPKEY = DEVPROPKEY { fmtid: GUID_DEVPROP_STATE, pid: 3 };

    #[link(name = "cfgmgr32")]
    extern "system" {
        fn CM_Get_Device_ID_List_SizeW(pul_len: *mut u32, psz_filter: *const u16, ul_flags: u32) -> u32;
        fn CM_Get_Device_ID_ListW(
            psz_filter: *const u16,
            buffer: *mut u16,
            buffer_len: u32,
            ul_flags: u32,
        ) -> u32;
        fn CM_Locate_DevNodeW(pdn_dev_inst: *mut u32, p_device_id: *const u16, ul_flags: u32) -> u32;
        fn CM_Get_DevNode_Status(
            pul_status: *mut u32,
            pul_problem_number: *mut u32,
            dn_dev_inst: u32,
            ul_flags: u32,
        ) -> u32;
        fn CM_Get_DevNode_PropertyW(
            dn_dev_inst: u32,
            property_key: *const DEVPROPKEY,
            property_type: *mut u32,
            property_buffer: *mut u8,
            property_buffer_size: *mut u32,
            ul_flags: u32,
        ) -> u32;
        fn CM_Get_Parent(pdn_dev_inst: *mut u32, dn_dev_inst: u32, ul_flags: u32) -> u32;
        fn CM_Get_Device_IDW(
            dn_dev_inst: u32,
            buffer: *mut u16,
            buffer_len: u32,
            ul_flags: u32,
        ) -> u32;
    }

    fn cm_prop_string(devinst: u32, key: &DEVPROPKEY) -> String {
        let mut ptype = 0u32;
        let mut cb = 512u32;
        let mut buf = vec![0u16; 256];
        let mut rc = unsafe {
            CM_Get_DevNode_PropertyW(
                devinst,
                key,
                &mut ptype,
                buf.as_mut_ptr() as *mut u8,
                &mut cb,
                0,
            )
        };
        if rc == CR_BUFFER_SMALL && cb <= 65_536 {
            buf.resize((cb as usize).div_ceil(2), 0);
            rc = unsafe {
                CM_Get_DevNode_PropertyW(
                    devinst,
                    key,
                    &mut ptype,
                    buf.as_mut_ptr() as *mut u8,
                    &mut cb,
                    0,
                )
            };
        }
        if rc == CR_SUCCESS && ptype == DEVPROP_TYPE_STRING {
            from_wide_z(&buf)
        } else {
            String::new()
        }
    }

    fn cm_prop_u32(devinst: u32, key: &DEVPROPKEY) -> Option<u32> {
        let mut ptype = 0u32;
        let mut val = 0u32;
        let mut cb = 4u32;
        let rc = unsafe {
            CM_Get_DevNode_PropertyW(
                devinst,
                key,
                &mut ptype,
                (&mut val as *mut u32) as *mut u8,
                &mut cb,
                0,
            )
        };
        if rc == CR_SUCCESS && ptype == DEVPROP_TYPE_UINT32 {
            Some(val)
        } else {
            None
        }
    }

    fn cm_prop_filetime(devinst: u32, key: &DEVPROPKEY) -> u64 {
        let mut ptype = 0u32;
        let mut val = 0u64;
        let mut cb = 8u32;
        let rc = unsafe {
            CM_Get_DevNode_PropertyW(
                devinst,
                key,
                &mut ptype,
                (&mut val as *mut u64) as *mut u8,
                &mut cb,
                0,
            )
        };
        if rc == CR_SUCCESS && ptype == DEVPROP_TYPE_FILETIME {
            val
        } else {
            0
        }
    }

    fn cm_device_id(devinst: u32) -> String {
        let mut buf = [0u16; 512];
        let rc = unsafe { CM_Get_Device_IDW(devinst, buf.as_mut_ptr(), buf.len() as u32, 0) };
        if rc == CR_SUCCESS {
            from_wide_z(&buf)
        } else {
            String::new()
        }
    }

    pub fn enumerate_pnp_devices(
        filter: &str,
        problems_only: bool,
        include_phantom: bool,
        limit: usize,
    ) -> Result<Vec<PnpDeviceInfo>, String> {
        let list_flags = if include_phantom {
            0
        } else {
            CM_GETIDLIST_FILTER_PRESENT
        };
        let mut list_len = 0u32;
        let rc = unsafe { CM_Get_Device_ID_List_SizeW(&mut list_len, ptr::null(), list_flags) };
        if rc != CR_SUCCESS || list_len == 0 {
            return Err(format!("CM_Get_Device_ID_List_SizeW failed (CR={rc})"));
        }
        let mut multi = vec![0u16; list_len as usize + 16];
        let rc = unsafe {
            CM_Get_Device_ID_ListW(ptr::null(), multi.as_mut_ptr(), multi.len() as u32, list_flags)
        };
        if rc != CR_SUCCESS {
            return Err(format!("CM_Get_Device_ID_ListW failed (CR={rc})"));
        }

        let mut ids = Vec::new();
        let mut start = 0usize;
        while start < multi.len() && multi[start] != 0 {
            let mut end = start;
            while end < multi.len() && multi[end] != 0 {
                end += 1;
            }
            ids.push(String::from_utf16_lossy(&multi[start..end]));
            start = end + 1;
        }

        let locate_flags = if include_phantom {
            CM_LOCATE_DEVNODE_PHANTOM
        } else {
            CM_LOCATE_DEVNODE_NORMAL
        };
        let flt_lower = filter.to_ascii_lowercase();

        // First pass: filter cheaply and collect matching devinsts.
        let mut matched: Vec<(String, u32, String, String, String, u32)> = Vec::new();
        for id in ids {
            let id_w = to_wide_z(&id);
            let mut devinst = 0u32;
            if unsafe { CM_Locate_DevNodeW(&mut devinst, id_w.as_ptr(), locate_flags) } != CR_SUCCESS {
                continue;
            }
            let mut dn_status = 0u32;
            let mut dn_prob = 0u32;
            let present = unsafe { CM_Get_DevNode_Status(&mut dn_status, &mut dn_prob, devinst, 0) } == CR_SUCCESS;
            let prob = if present {
                dn_prob
            } else {
                cm_prop_u32(devinst, &DEVPKEY_DEVICE_PROBLEMCODE).unwrap_or(0)
            };
            let status_str = if !present {
                "Unknown".to_string()
            } else if prob != 0 || (dn_status & DN_HAS_PROBLEM) != 0 {
                "Error".to_string()
            } else {
                "OK".to_string()
            };

            if problems_only && status_str == "OK" && prob == 0 {
                continue;
            }

            let mut name = cm_prop_string(devinst, &DEVPKEY_DEVICE_FRIENDLYNAME);
            if name.is_empty() {
                name = cm_prop_string(devinst, &DEVPKEY_DEVICE_DEVICEDESC);
            }
            let cls = cm_prop_string(devinst, &DEVPKEY_DEVICE_CLASS);
            let mfg = cm_prop_string(devinst, &DEVPKEY_DEVICE_MANUFACTURER);

            if !flt_lower.is_empty() {
                let hit = name.to_ascii_lowercase().contains(&flt_lower)
                    || cls.to_ascii_lowercase().contains(&flt_lower)
                    || id.to_ascii_lowercase().contains(&flt_lower)
                    || mfg.to_ascii_lowercase().contains(&flt_lower);
                if !hit {
                    continue;
                }
            }

            matched.push((id, devinst, name, cls, status_str, prob));
            if matched.len() >= limit {
                break;
            }
        }

        // Second pass: expand driver version, timestamps, and up-to-5-hop parent chain for matched devices only.
        let mut out = Vec::with_capacity(matched.len());
        for (id, devinst, name, cls, status, problem_code) in matched {
            let driver_version = cm_prop_string(devinst, &DEVPKEY_DEVICE_DRIVERVERSION);
            let first_install = format_filetime_local(cm_prop_filetime(devinst, &DEVPKEY_DEVICE_FIRSTINSTALLDATE));
            let last_arrival = format_filetime_local(cm_prop_filetime(devinst, &DEVPKEY_DEVICE_LASTARRIVALDATE));

            let mut ancestry = Vec::new();
            let mut cur = devinst;
            for _ in 0..5 {
                let mut parent = 0u32;
                if unsafe { CM_Get_Parent(&mut parent, cur, 0) } != CR_SUCCESS || parent == 0 {
                    break;
                }
                let pid_str = cm_device_id(parent);
                if pid_str.is_empty() {
                    break;
                }
                let mut pname = cm_prop_string(parent, &DEVPKEY_DEVICE_FRIENDLYNAME);
                if pname.is_empty() {
                    pname = cm_prop_string(parent, &DEVPKEY_DEVICE_DEVICEDESC);
                }
                if pname.is_empty() {
                    ancestry.push(pid_str);
                } else {
                    ancestry.push(format!("{pname} [{pid_str}]"));
                }
                cur = parent;
            }

            out.push(PnpDeviceInfo {
                id,
                name: if name.is_empty() { "(unnamed)".to_string() } else { name },
                cls: if cls.is_empty() { "?".to_string() } else { cls },
                status,
                problem_code,
                driver_version,
                first_install,
                last_arrival,
                ancestry,
            });
        }
        Ok(out)
    }

    // ── Authenticode Verification (wintrust.dll + crypt32.dll) ───────────────

    #[repr(C)]
    struct WINTRUST_FILE_INFO {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *const GUID,
    }

    #[repr(C)]
    struct WINTRUST_CATALOG_INFO {
        cb_struct: u32,
        dw_catalog_version: u32,
        pcwsz_catalog_file_path: *const u16,
        pcwsz_member_tag: *const u16,
        pcwsz_member_file_path: *const u16,
        h_member_file: *mut c_void,
        pb_calculated_file_hash: *const u8,
        cb_calculated_file_hash: u32,
        pc_catalog_context: *const c_void,
        h_cat_admin: *mut c_void,
    }

    #[repr(C)]
    struct WINTRUST_DATA {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_union: *mut c_void,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *const u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    #[repr(C)]
    struct CATALOG_INFO {
        cb_struct: u32,
        wsz_catalog_file: [u16; 260],
    }

    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_CHOICE_CATALOG: u32 = 2;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_REVOCATION_CHECK_NONE: u32 = 0x0010;
    const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x1000;

    const WINTRUST_ACTION_GENERIC_VERIFY_V2: GUID = GUID {
        data1: 0x00AA_C56B,
        data2: 0xCD44,
        data3: 0x11D0,
        data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
    };

    #[link(name = "wintrust")]
    extern "system" {
        fn WinVerifyTrust(
            hwnd: *mut c_void,
            pg_action_id: *mut GUID,
            p_wvt_data: *mut WINTRUST_DATA,
        ) -> i32;
        fn CryptCATAdminAcquireContext2(
            ph_cat_admin: *mut *mut c_void,
            pg_subsystem: *const GUID,
            pwsz_hash_algorithm: *const u16,
            p_strong_hash_policy: *const c_void,
            dw_flags: u32,
        ) -> i32;
        fn CryptCATAdminReleaseContext(h_cat_admin: *mut c_void, dw_flags: u32) -> i32;
        fn CryptCATAdminCalcHashFromFileHandle2(
            h_cat_admin: *mut c_void,
            h_file: *mut c_void,
            pcb_hash: *mut u32,
            pb_hash: *mut u8,
            dw_flags: u32,
        ) -> i32;
        fn CryptCATAdminEnumCatalogFromHash(
            h_cat_admin: *mut c_void,
            pb_hash: *const u8,
            cb_hash: u32,
            dw_flags: u32,
            ph_prev_cat_info: *mut *mut c_void,
        ) -> *mut c_void;
        fn CryptCATAdminReleaseCatalogContext(
            h_cat_admin: *mut c_void,
            h_cat_info: *mut c_void,
            dw_flags: u32,
        ) -> i32;
        fn CryptCATCatalogInfoFromContext(
            h_cat_info: *mut c_void,
            ps_cat_info: *mut CATALOG_INFO,
            dw_flags: u32,
        ) -> i32;
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptQueryObject(
            dw_object_type: u32,
            pv_object: *const c_void,
            dw_expected_content_type_flags: u32,
            dw_expected_format_type_flags: u32,
            dw_flags: u32,
            pdw_msg_and_cert_encoding_type: *mut u32,
            pdw_content_type: *mut u32,
            pdw_format_type: *mut u32,
            ph_cert_store: *mut *mut c_void,
            ph_msg: *mut *mut c_void,
            ppv_context: *mut *const c_void,
        ) -> i32;
        fn CertEnumCertificatesInStore(
            h_cert_store: *mut c_void,
            p_prev_cert_context: *const c_void,
        ) -> *const c_void;
        fn CertFreeCertificateContext(p_cert_context: *const c_void) -> i32;
        fn CertCloseStore(h_cert_store: *mut c_void, dw_flags: u32) -> i32;
        fn CryptMsgClose(h_crypt_msg: *mut c_void) -> i32;
        fn CertGetNameStringW(
            p_cert_context: *const c_void,
            dw_type: u32,
            dw_flags: u32,
            pv_type_para: *const c_void,
            psz_name_string: *mut u16,
            cch_name_string: u32,
        ) -> u32;
    }

    fn extract_signer_subject_from_file(path_w: &[u16]) -> String {
        const CERT_QUERY_OBJECT_FILE: u32 = 1;
        const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED: u32 = 1 << 10;
        const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED: u32 = 1 << 8;
        const CERT_QUERY_FORMAT_FLAG_BINARY: u32 = 1 << 1;
        const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;

        let mut store: *mut c_void = ptr::null_mut();
        let mut msg: *mut c_void = ptr::null_mut();
        let ok = unsafe {
            CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                path_w.as_ptr() as *const c_void,
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED | CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut store,
                &mut msg,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return String::new();
        }
        let mut signer = String::new();
        if !store.is_null() {
            // Find the leaf (first non-CA or first available) certificate in the embedded PKCS7 store.
            let mut cert = unsafe { CertEnumCertificatesInStore(store, ptr::null()) };
            let mut buf = [0u16; 256];
            while !cert.is_null() {
                let n = unsafe {
                    CertGetNameStringW(
                        cert,
                        CERT_NAME_SIMPLE_DISPLAY_TYPE,
                        0,
                        ptr::null(),
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                    )
                };
                if n > 1 {
                    let candidate = from_wide_z(&buf);
                    if !candidate.is_empty() {
                        let lower = candidate.to_ascii_lowercase();
                        // Prefer leaf publisher cert over Root/Intermediate/Timestamping CA certs.
                        let is_ca_or_tsa = lower.contains("root authority")
                            || lower.contains("root certificate")
                            || lower.contains("pca ")
                            || lower.contains("time-stamp")
                            || lower.contains("timestamp");
                        if signer.is_empty() || !is_ca_or_tsa {
                            signer = candidate;
                            if !is_ca_or_tsa {
                                unsafe {
                                    let _ = CertFreeCertificateContext(cert);
                                }
                                break;
                            }
                        }
                    }
                }
                cert = unsafe { CertEnumCertificatesInStore(store, cert) };
            }
            unsafe {
                let _ = CertCloseStore(store, 0);
            }
        }
        if !msg.is_null() {
            unsafe {
                let _ = CryptMsgClose(msg);
            }
        }
        signer
    }

    fn verify_catalog_signature(path_w: &[u16]) -> Option<(i32, String)> {
        let hfile = unsafe {
            CreateFileW(
                path_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if hfile == INVALID_HANDLE_VALUE || hfile.is_null() {
            return None;
        }
        let _fg = HandleGuard(hfile);

        for algo in ["SHA256", "SHA1"] {
            let algo_w = to_wide_z(algo);
            let mut cat_admin: *mut c_void = ptr::null_mut();
            if unsafe {
                CryptCATAdminAcquireContext2(
                    &mut cat_admin,
                    ptr::null(),
                    algo_w.as_ptr(),
                    ptr::null(),
                    0,
                )
            } == 0
                || cat_admin.is_null()
            {
                continue;
            }
            let mut hash_len = 0u32;
            unsafe {
                let _ = CryptCATAdminCalcHashFromFileHandle2(
                    cat_admin,
                    hfile,
                    &mut hash_len,
                    ptr::null_mut(),
                    0,
                );
            }
            let res = if hash_len > 0 && hash_len <= 128 {
                let mut hash = vec![0u8; hash_len as usize];
                if unsafe {
                    CryptCATAdminCalcHashFromFileHandle2(
                        cat_admin,
                        hfile,
                        &mut hash_len,
                        hash.as_mut_ptr(),
                        0,
                    )
                } != 0
                {
                    let cat_info = unsafe {
                        CryptCATAdminEnumCatalogFromHash(
                            cat_admin,
                            hash.as_ptr(),
                            hash_len,
                            0,
                            ptr::null_mut(),
                        )
                    };
                    if !cat_info.is_null() {
                        let mut ci = CATALOG_INFO {
                            cb_struct: std::mem::size_of::<CATALOG_INFO>() as u32,
                            wsz_catalog_file: [0u16; 260],
                        };
                        let ok = unsafe { CryptCATCatalogInfoFromContext(cat_info, &mut ci, 0) };
                        let found = if ok != 0 {
                            let tag_hex: String = hash.iter().map(|b| format!("{b:02X}")).collect();
                            let tag_w = to_wide_z(&tag_hex);
                            let mut wci = WINTRUST_CATALOG_INFO {
                                cb_struct: std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32,
                                dw_catalog_version: 0,
                                pcwsz_catalog_file_path: ci.wsz_catalog_file.as_ptr(),
                                pcwsz_member_tag: tag_w.as_ptr(),
                                pcwsz_member_file_path: path_w.as_ptr(),
                                h_member_file: hfile,
                                pb_calculated_file_hash: hash.as_ptr(),
                                cb_calculated_file_hash: hash_len,
                                pc_catalog_context: ptr::null(),
                                h_cat_admin: cat_admin,
                            };
                            let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
                            let mut data = WINTRUST_DATA {
                                cb_struct: std::mem::size_of::<WINTRUST_DATA>() as u32,
                                p_policy_callback_data: ptr::null_mut(),
                                p_sip_client_data: ptr::null_mut(),
                                dw_ui_choice: WTD_UI_NONE,
                                fdw_revocation_checks: WTD_REVOKE_NONE,
                                dw_union_choice: WTD_CHOICE_CATALOG,
                                p_union: (&mut wci as *mut WINTRUST_CATALOG_INFO) as *mut c_void,
                                dw_state_action: WTD_STATEACTION_VERIFY,
                                h_wvt_state_data: ptr::null_mut(),
                                pwsz_url_reference: ptr::null(),
                                dw_prov_flags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
                                dw_ui_context: 0,
                                p_signature_settings: ptr::null_mut(),
                            };
                            let rc = unsafe { WinVerifyTrust(INVALID_HANDLE_VALUE, &mut action, &mut data) };
                            data.dw_state_action = WTD_STATEACTION_CLOSE;
                            unsafe {
                                let _ = WinVerifyTrust(INVALID_HANDLE_VALUE, &mut action, &mut data);
                            }
                            let signer = if rc == 0 {
                                extract_signer_subject_from_file(&ci.wsz_catalog_file)
                            } else {
                                String::new()
                            };
                            Some((rc, signer))
                        } else {
                            None
                        };
                        unsafe {
                            let _ = CryptCATAdminReleaseCatalogContext(cat_admin, cat_info, 0);
                        }
                        found
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            unsafe {
                let _ = CryptCATAdminReleaseContext(cat_admin, 0);
            }
            if res.is_some() {
                return res;
            }
        }
        None
    }

    pub fn verify_pe_authenticode(path: &Path) -> (String, String) {
        let path_w = to_wide_z(&path.to_string_lossy());
        let mut wfi = WINTRUST_FILE_INFO {
            cb_struct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwsz_file_path: path_w.as_ptr(),
            h_file: ptr::null_mut(),
            pg_known_subject: ptr::null(),
        };
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let mut data = WINTRUST_DATA {
            cb_struct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            p_policy_callback_data: ptr::null_mut(),
            p_sip_client_data: ptr::null_mut(),
            dw_ui_choice: WTD_UI_NONE,
            fdw_revocation_checks: WTD_REVOKE_NONE,
            dw_union_choice: WTD_CHOICE_FILE,
            p_union: (&mut wfi as *mut WINTRUST_FILE_INFO) as *mut c_void,
            dw_state_action: WTD_STATEACTION_VERIFY,
            h_wvt_state_data: ptr::null_mut(),
            pwsz_url_reference: ptr::null(),
            dw_prov_flags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
            dw_ui_context: 0,
            p_signature_settings: ptr::null_mut(),
        };
        let mut rc = unsafe { WinVerifyTrust(INVALID_HANDLE_VALUE, &mut action, &mut data) };
        data.dw_state_action = WTD_STATEACTION_CLOSE;
        unsafe {
            let _ = WinVerifyTrust(INVALID_HANDLE_VALUE, &mut action, &mut data);
        }

        const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;
        const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = 0x800B_0003u32 as i32;
        const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001u32 as i32;
        const TRUST_E_BAD_DIGEST: i32 = 0x8009_6010u32 as i32;
        const CERT_E_EXPIRED: i32 = 0x800B_0101u32 as i32;
        const CERT_E_UNTRUSTEDROOT: i32 = 0x800B_0109u32 as i32;
        const CERT_E_REVOKED: i32 = 0x800B_010Cu32 as i32;
        const TRUST_E_EXPLICIT_DISTRUST: i32 = 0x800B_0111u32 as i32;

        let mut signer = if rc == 0 {
            extract_signer_subject_from_file(&path_w)
        } else {
            String::new()
        };

        if rc == TRUST_E_NOSIGNATURE {
            if let Some((cat_rc, cat_signer)) = verify_catalog_signature(&path_w) {
                rc = cat_rc;
                signer = cat_signer;
            }
        }

        let status = match rc {
            0 => "Valid".to_string(),
            TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => {
                "NotSigned".to_string()
            }
            TRUST_E_BAD_DIGEST => "HashMismatch".to_string(),
            CERT_E_EXPIRED => "Expired".to_string(),
            CERT_E_REVOKED | TRUST_E_EXPLICIT_DISTRUST => "Revoked".to_string(),
            CERT_E_UNTRUSTEDROOT => "NotTrusted".to_string(),
            other => format!("Invalid (0x{:08X})", other as u32),
        };
        (status, signer)
    }

    // ── Physical Disks & NVMe SMART (kernel32 DeviceIoControl) ───────────────

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
    const STORAGE_DEVICE_PROPERTY: u32 = 0;
    const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
    const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 50;
    const STORAGE_DEVICE_TEMPERATURE_PROPERTY: u32 = 52;
    const PROPERTY_STANDARD_QUERY: u32 = 0;
    const PROTOCOL_TYPE_NVME: u32 = 3;
    const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
    const NVME_LOG_PAGE_HEALTH_INFO: u32 = 0x02;

    fn bus_type_name(code: u32) -> &'static str {
        match code {
            1 => "SCSI",
            2 => "ATAPI",
            3 => "ATA",
            4 => "1394",
            5 => "SSA",
            6 => "Fibre",
            7 => "USB",
            8 => "RAID",
            9 => "iSCSI",
            10 => "SAS",
            11 => "SATA",
            12 => "SD",
            13 => "MMC",
            14 | 15 => "Virtual",
            16 => "Spaces",
            17 => "NVMe",
            18 => "SCM",
            19 => "UFS",
            _ => "Unknown",
        }
    }

    fn read_cstr_at(buf: &[u8], off: usize) -> String {
        if off == 0 || off >= buf.len() {
            return String::new();
        }
        let s = &buf[off..];
        let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
        String::from_utf8_lossy(&s[..end]).trim().to_string()
    }

    fn query_disk_device_property(handle: *mut c_void) -> Option<(String, u32)> {
        let mut query = [0u32; 3];
        query[0] = STORAGE_DEVICE_PROPERTY;
        query[1] = PROPERTY_STANDARD_QUERY;
        let mut out = vec![0u8; 2048];
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                query.as_ptr() as *const c_void,
                12,
                out.as_mut_ptr() as *mut c_void,
                out.len() as u32,
                &mut ret,
                ptr::null_mut(),
            )
        };
        if ok == 0 || (ret as usize) < 36 {
            return None;
        }
        let vendor_off = u32::from_le_bytes(out[12..16].try_into().ok()?) as usize;
        let product_off = u32::from_le_bytes(out[16..20].try_into().ok()?) as usize;
        let bus_type = u32::from_le_bytes(out[28..32].try_into().ok()?);
        let vendor = read_cstr_at(&out[..ret as usize], vendor_off);
        let product = read_cstr_at(&out[..ret as usize], product_off);
        let name = if !vendor.is_empty()
            && !product.to_ascii_lowercase().starts_with(&vendor.to_ascii_lowercase())
        {
            format!("{vendor} {product}").trim().to_string()
        } else if !product.is_empty() {
            product
        } else {
            "Physical Disk".to_string()
        };
        Some((name, bus_type))
    }

    fn query_disk_media_type(handle: *mut c_void, bus_type: u32) -> String {
        let mut query = [0u32; 3];
        query[0] = STORAGE_DEVICE_SEEK_PENALTY_PROPERTY;
        query[1] = PROPERTY_STANDARD_QUERY;
        let mut out = [0u8; 16];
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                query.as_ptr() as *const c_void,
                12,
                out.as_mut_ptr() as *mut c_void,
                out.len() as u32,
                &mut ret,
                ptr::null_mut(),
            )
        };
        if ok != 0 && ret >= 9 {
            return if out[8] == 0 {
                "SSD".to_string()
            } else {
                "HDD".to_string()
            };
        }
        if bus_type == 17 {
            "SSD".to_string()
        } else {
            "Unspecified".to_string()
        }
    }

    fn query_disk_size_gb(handle: *mut c_void) -> f64 {
        // DISK_GEOMETRY_EX: DISK_GEOMETRY (24 bytes) + LARGE_INTEGER DiskSize (8 bytes @ offset 24).
        let mut out = [0u8; 128];
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
                ptr::null(),
                0,
                out.as_mut_ptr() as *mut c_void,
                out.len() as u32,
                &mut ret,
                ptr::null_mut(),
            )
        };
        if ok == 0 || ret < 32 {
            return 0.0;
        }
        let bytes = i64::from_le_bytes(out[24..32].try_into().unwrap_or([0; 8]));
        if bytes <= 0 {
            return 0.0;
        }
        let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        (gb * 10.0).round() / 10.0
    }

    fn query_nvme_health(handle: *mut c_void) -> Option<(u8, Option<i64>, Option<i64>, Option<u64>, Option<u64>)> {
        // STORAGE_PROPERTY_QUERY (8 bytes) + STORAGE_PROTOCOL_SPECIFIC_DATA (40 bytes) + 512 bytes data = 560 bytes.
        let mut buf = vec![0u8; 8 + 40 + 512];
        buf[0..4].copy_from_slice(&STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY.to_le_bytes());
        buf[4..8].copy_from_slice(&PROPERTY_STANDARD_QUERY.to_le_bytes());
        // STORAGE_PROTOCOL_SPECIFIC_DATA @ 8
        buf[8..12].copy_from_slice(&PROTOCOL_TYPE_NVME.to_le_bytes());
        buf[12..16].copy_from_slice(&NVME_DATA_TYPE_LOG_PAGE.to_le_bytes());
        buf[16..20].copy_from_slice(&NVME_LOG_PAGE_HEALTH_INFO.to_le_bytes());
        buf[20..24].copy_from_slice(&0u32.to_le_bytes());
        buf[24..28].copy_from_slice(&40u32.to_le_bytes()); // ProtocolDataOffset
        buf[28..32].copy_from_slice(&512u32.to_le_bytes()); // ProtocolDataLength

        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                buf.as_ptr() as *const c_void,
                buf.len() as u32,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut ret,
                ptr::null_mut(),
            )
        };
        if ok == 0 || (ret as usize) < 48 {
            return None;
        }
        let data_off = u32::from_le_bytes(buf[24..28].try_into().ok()?) as usize;
        let data_len = u32::from_le_bytes(buf[28..32].try_into().ok()?) as usize;
        let start = 8usize.checked_add(data_off)?;
        let end = start.checked_add(data_len)?.min(ret as usize);
        if end <= start {
            return None;
        }
        parse_nvme_health_log(&buf[start..end])
    }

    fn query_storage_temp_fallback(handle: *mut c_void) -> Option<i64> {
        let mut query = [0u32; 3];
        query[0] = STORAGE_DEVICE_TEMPERATURE_PROPERTY;
        query[1] = PROPERTY_STANDARD_QUERY;
        let mut out = vec![0u8; 256];
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                query.as_ptr() as *const c_void,
                12,
                out.as_mut_ptr() as *mut c_void,
                out.len() as u32,
                &mut ret,
                ptr::null_mut(),
            )
        };
        if ok == 0 || (ret as usize) < 36 {
            return None;
        }
        // STORAGE_TEMPERATURE_DATA_DESCRIPTOR: Version(4), Size(4), CriticalTemp(2), WarningTemp(2),
        // InfoCount(2), Reserved0(2), Reserved1(8), TemperatureInfo[0] @ 24: Index(2), Temperature(2 @ 26)...
        let info_count = u16::from_le_bytes(out[12..14].try_into().ok()?);
        if info_count == 0 {
            return None;
        }
        let temp = i16::from_le_bytes(out[26..28].try_into().ok()?) as i64;
        if (1..=120).contains(&temp) {
            Some(temp)
        } else {
            None
        }
    }

    pub fn enumerate_physical_disks() -> Result<Vec<DiskHealthInfo>, String> {
        let mut out = Vec::new();
        for num in 0..32u32 {
            let dev_path = format!(r"\\.\PhysicalDrive{num}");
            let dev_w = to_wide_z(&dev_path);
            let h = unsafe {
                CreateFileW(
                    dev_w.as_ptr(),
                    0, // FILE_ANY_ACCESS: works non-elevated for storage property queries
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    ptr::null(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                continue;
            }
            let _guard = HandleGuard(h);

            let Some((name, bus_code)) = query_disk_device_property(h) else {
                continue;
            };
            let bus = bus_type_name(bus_code).to_string();
            let media = query_disk_media_type(h, bus_code);
            let gb = query_disk_size_gb(h);

            let mut health = "Healthy".to_string();
            let mut temp_c = None;
            let mut wear_pct = None;
            let mut power_on_hours = None;
            let mut media_errors = None;

            if bus_code == 17 {
                if let Some((crit, t, w, h_on, m_err)) = query_nvme_health(h) {
                    if crit != 0 {
                        health = format!("Warning (crit=0x{crit:02X})");
                    }
                    temp_c = t;
                    wear_pct = w;
                    power_on_hours = h_on;
                    media_errors = m_err;
                }
            }
            if temp_c.is_none() {
                temp_c = query_storage_temp_fallback(h);
            }

            out.push(DiskHealthInfo {
                num,
                name,
                bus,
                media,
                health,
                gb,
                temp_c,
                wear_pct,
                power_on_hours,
                media_errors,
            });
        }
        Ok(out)
    }

    // ── Scheduled Tasks (native schtasks.exe, non-elevated, ~75 ms) ──────────

    pub fn enumerate_scheduled_tasks() -> Vec<ScheduledTaskInfo> {
        use std::os::windows::process::CommandExt;
        use std::sync::{Mutex, OnceLock};
        use std::time::{Duration, Instant};

        const CACHE_TTL: Duration = Duration::from_secs(30);
        static CACHE: OnceLock<Mutex<Option<(Instant, Vec<ScheduledTaskInfo>)>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(None));
        if let Ok(guard) = cache.lock() {
            if let Some((ts, ref cached)) = *guard {
                if ts.elapsed() < CACHE_TTL {
                    return cached.clone();
                }
            }
        }

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new("schtasks.exe");
        cmd.creation_flags(CREATE_NO_WINDOW)
            .args(["/query", "/fo", "CSV", "/v"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let Ok(out) = cmd.output() else {
            return Vec::new();
        };
        if !out.status.success() && out.stdout.is_empty() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let parsed = parse_schtasks_csv(&text);
        if let Ok(mut guard) = cache.lock() {
            *guard = Some((Instant::now(), parsed.clone()));
        }
        parsed
    }
}

#[cfg(windows)]
pub use imp::{
    enumerate_firewall_rules, enumerate_listening_ports, enumerate_net_adapters,
    enumerate_physical_disks, enumerate_pnp_devices, enumerate_scheduled_tasks,
    enumerate_services, expand_env_strings, reg_enum_string_values, snapshot_processes,
    startup_folder_paths, verify_pe_authenticode, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
};

#[cfg(not(windows))]
pub fn enumerate_net_adapters() -> Result<Vec<NetAdapterInfo>, String> {
    Err("win_net_adapters is only supported on Windows".to_string())
}
#[cfg(not(windows))]
pub fn enumerate_firewall_rules() -> Result<Vec<FirewallRuleInfo>, String> {
    Err("win_firewall_rules is only supported on Windows".to_string())
}
#[cfg(not(windows))]
pub fn enumerate_pnp_devices(
    _filter: &str,
    _problems_only: bool,
    _include_phantom: bool,
    _limit: usize,
) -> Result<Vec<PnpDeviceInfo>, String> {
    Err("win_hw_tree is only supported on Windows".to_string())
}
#[cfg(not(windows))]
pub fn enumerate_services() -> Result<Vec<WinServiceInfo>, String> {
    Err("win_services_ports is only supported on Windows".to_string())
}
#[cfg(not(windows))]
pub fn enumerate_listening_ports() -> Result<Vec<ListeningPortInfo>, String> {
    Err("win_services_ports is only supported on Windows".to_string())
}
#[cfg(not(windows))]
pub fn snapshot_processes() -> HashMap<u32, (String, String)> {
    HashMap::new()
}
#[cfg(not(windows))]
pub fn verify_pe_authenticode(_path: &Path) -> (String, String) {
    ("Unknown".to_string(), String::new())
}
#[cfg(not(windows))]
pub fn enumerate_physical_disks() -> Result<Vec<DiskHealthInfo>, String> {
    Err("win_disk_health is only supported on Windows".to_string())
}
#[cfg(not(windows))]
pub fn enumerate_scheduled_tasks() -> Vec<ScheduledTaskInfo> {
    Vec::new()
}
#[cfg(not(windows))]
pub fn reg_enum_string_values(_root: usize, _subkey: &str) -> Vec<(String, String)> {
    Vec::new()
}
#[cfg(not(windows))]
pub fn startup_folder_paths() -> Vec<String> {
    Vec::new()
}
#[cfg(not(windows))]
pub fn expand_env_strings(raw: &str) -> String {
    raw.to_string()
}
#[cfg(not(windows))]
pub const HKEY_CURRENT_USER: usize = 0;
#[cfg(not(windows))]
pub const HKEY_LOCAL_MACHINE: usize = 0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firewall_rule_parser_decodes_fasp_fields_and_resolves_indirect() {
        let raw = "v2.33|Action=Allow|Active=TRUE|Dir=In|Protocol=6|LPort=8080|LPort=8081|Profile=Private|Profile=Domain|App=C:\\app\\srv.exe|Name=@My.dll,-100|EmbedCtxt=@My.dll,-200|";
        let mut resolver = |s: &str| -> String {
            match s {
                "@My.dll,-100" => "My Server Inbound".to_string(),
                "@My.dll,-200" => "My Server Group".to_string(),
                other => other.to_string(),
            }
        };
        let r = parse_firewall_rule_value("{GUID}", raw, &mut resolver).expect("parsed rule");
        assert_eq!(r.display_name, "My Server Inbound");
        assert_eq!(r.group, "My Server Group");
        assert_eq!(r.direction, "Inbound");
        assert_eq!(r.action, "Allow");
        assert!(r.enabled);
        assert_eq!(r.protocol, "TCP");
        assert_eq!(r.local_port, "8080,8081");
        assert_eq!(r.profile, "Private, Domain");
        assert_eq!(r.program, r"C:\app\srv.exe");
    }

    #[test]
    fn nvme_health_log_parser_extracts_temp_wear_hours_errors() {
        let mut buf = vec![0u8; 512];
        buf[0] = 0; // healthy
        buf[1..3].copy_from_slice(&315u16.to_le_bytes()); // 315 K == 42 C
        buf[5] = 4; // 4% wear
        buf[128..136].copy_from_slice(&1234u64.to_le_bytes()); // power-on hours
        buf[160..168].copy_from_slice(&0u64.to_le_bytes()); // media errors
        let (crit, temp, wear, hours, errs) = parse_nvme_health_log(&buf).expect("parsed");
        assert_eq!(crit, 0);
        assert_eq!(temp, Some(42));
        assert_eq!(wear, Some(4));
        assert_eq!(hours, Some(1234));
        assert_eq!(errs, Some(0));
    }

    #[test]
    fn schtasks_csv_parser_handles_quoted_commands_and_dedups() {
        let csv = "\"HostName\",\"TaskName\",\"Next Run Time\",\"Status\",\"Logon Mode\",\"Last Run Time\",\"Last Result\",\"Author\",\"Task To Run\",\"Start In\",\"Comment\",\"Scheduled Task State\"\n\"BOX\",\"\\MyApp\\Sync\",\"N/A\",\"Ready\",\"Interactive\",\"N/A\",\"0\",\"Me\",\"\"\"C:\\Program Files\\App\\sync.exe\"\" --bg\",\"N/A\",\"desc\",\"Enabled\"\n\"BOX\",\"\\MyApp\\Old\",\"N/A\",\"Disabled\",\"Interactive\",\"N/A\",\"0\",\"Me\",\"C:\\old.exe\",\"N/A\",\"desc\",\"Disabled\"\n";
        let tasks = parse_schtasks_csv(csv);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].task_path, "\\MyApp\\");
        assert_eq!(tasks[0].task_name, "Sync");
        assert!(tasks[0].enabled);
        assert_eq!(tasks[0].command, "\"C:\\Program Files\\App\\sync.exe\" --bg");
        assert!(!tasks[1].enabled);
    }

    #[test]
    fn link_speed_and_command_exe_format_cleanly() {
        assert_eq!(format_link_speed(10_000_000_000), "10 Gbps");
        assert_eq!(format_link_speed(2_500_000_000), "2.5 Gbps");
        assert_eq!(format_link_speed(100_000_000), "100 Mbps");
        assert_eq!(
            extract_command_executable("\"C:\\Program Files\\Foo\\bar.exe\" --flag"),
            "C:\\Program Files\\Foo\\bar.exe"
        );
        assert_eq!(
            extract_command_executable("C:\\Tools\\run.exe -x"),
            "C:\\Tools\\run.exe"
        );
        assert_eq!(
            extract_command_executable(
                "C:\\Program Files (x86)\\GOG Galaxy\\GalaxyClient.exe /launchViaAutoStart"
            ),
            "C:\\Program Files (x86)\\GOG Galaxy\\GalaxyClient.exe"
        );
        assert_eq!(
            extract_command_executable(
                "C:\\Windows\\system32\\rundll32.exe C:\\Windows\\System32\\LogiLDA.dll,LogiFetch"
            ),
            "C:\\Windows\\system32\\rundll32.exe"
        );
    }
}
