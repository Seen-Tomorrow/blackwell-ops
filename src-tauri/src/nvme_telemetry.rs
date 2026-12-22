//! Native Win32 NVMe / SSD live telemetry (per-drive PDH I/O + IOCTL model/capacity/temperature).
//!
//! Runs zero child processes and requires no elevation (`FILE_ANY_ACCESS` = 0 on `\\.\PhysicalDriveN`).
//! Demand-driven poller: starts when `scan_nvme_telemetry` is called (HW monitor open) and exits
//! automatically after `NVME_IDLE_STOP_MS` of inactivity so idle CPU/IO cost is zero.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Single physical NVMe (or fallback internal SSD) telemetry snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NvmeDriveInfo {
    /// PhysicalDrive index (`\\.\PhysicalDrive{index}`).
    pub index: u32,
    /// Product/model string (e.g. `"Samsung SSD 990 PRO 4TB"`).
    pub name: String,
    /// Mounted drive letters on this physical drive (e.g. `"C:"` or `"D: E:"`).
    pub letters: String,
    /// Bus type label (`"NVMe"`, `"SATA"`, `"RAID"`, etc.).
    pub bus: String,
    /// Drive capacity in GiB.
    pub size_gb: f32,
    /// Live read throughput in MiB/s.
    pub read_mib_per_s: f32,
    /// Live write throughput in MiB/s.
    pub write_mib_per_s: f32,
    /// Live busy percentage (`% Disk Time`, clamped 0..100).
    pub active_percent: f32,
    /// Live composite temperature in °C (native NVMe SMART / storage temperature IOCTL).
    pub temp_c: Option<f32>,
    /// Mounted volume used space in GiB (summed across mounted drive letters on this disk).
    pub volume_used_gb: f32,
    /// Mounted volume total space in GiB (summed across mounted drive letters on this disk).
    pub volume_total_gb: f32,
    /// Remaining drive health percentage (`100 - percentage_used`, from NVMe SMART Log Page 0x02).
    pub health_percent: Option<u8>,
}

/// Cap noisy PDH spikes (Gen5 NVMe ~15 GiB/s; headroom to 25 GiB/s).
const MAX_RATE_MIB_PER_S: f32 = 25.0 * 1024.0;
const NVME_IDLE_STOP_MS: u64 = 5000;
const TEMP_REFRESH_INTERVAL: Duration = Duration::from_secs(3);

static NVME_CACHE: Mutex<Vec<NvmeDriveInfo>> = Mutex::new(Vec::new());
static NVME_POLLER_STARTED: AtomicBool = AtomicBool::new(false);
static NVME_LAST_USE: Mutex<Option<Instant>> = Mutex::new(None);

fn clamp_rate_mib(mib: f32) -> f32 {
    if !mib.is_finite() || mib < 0.0 {
        0.0
    } else {
        mib.min(MAX_RATE_MIB_PER_S)
    }
}

fn clamp_percent(pct: f32) -> f32 {
    if !pct.is_finite() || pct < 0.0 {
        0.0
    } else {
        pct.min(100.0)
    }
}

/// Parse a Windows PDH `PhysicalDisk` instance string such as `"0 C:"`, `"1 D: E:"`, or `"2"`.
/// Returns `None` for `"_Total"` or non-numeric entries.
pub(crate) fn parse_pdh_disk_instance(inst: &str) -> Option<(u32, String)> {
    let trimmed = inst.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("_Total") {
        return None;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let idx: u32 = parts.next()?.parse().ok()?;
    let letters = parts
        .next()
        .map(|rest| {
            rest.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    Some((idx, letters))
}

/// Parse NVMe SMART/Health Information Log Page (0x02):
/// composite temperature (bytes 1..=2, Kelvin) and remaining health (`100 - byte[5]`).
pub(crate) fn parse_nvme_health_log(log: &[u8]) -> (Option<f32>, Option<u8>) {
    let temp_c = if log.len() >= 3 {
        let temp_k = u16::from_le_bytes([log[1], log[2]]) as i32;
        let c = temp_k - 273;
        if (1..=120).contains(&c) {
            Some(c as f32)
        } else {
            None
        }
    } else {
        None
    };
    let health_pct = if log.len() >= 6 {
        let used = log[5].min(100);
        Some(100u8.saturating_sub(used))
    } else {
        None
    };
    (temp_c, health_pct)
}

fn clean_drive_name(vendor: &str, product: &str) -> String {
    let v = vendor.split_whitespace().collect::<Vec<_>>().join(" ");
    let p = product.split_whitespace().collect::<Vec<_>>().join(" ");
    if !v.is_empty() && !p.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase()) {
        format!("{v} {p}").trim().to_string()
    } else if !p.is_empty() {
        p
    } else {
        "NVMe Drive".to_string()
    }
}

fn nvme_used_recently() -> bool {
    let last = NVME_LAST_USE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .to_owned();
    match last {
        Some(at) => {
            Instant::now().saturating_duration_since(at)
                < Duration::from_millis(NVME_IDLE_STOP_MS)
        }
        None => false,
    }
}

fn ensure_nvme_poller() {
    if crate::debug_flags::flags().disable_disk_io {
        return;
    }
    if NVME_POLLER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Err(e) = std::thread::Builder::new()
        .name("nvme-telemetry-pdh".into())
        .spawn(nvme_poller_thread)
    {
        NVME_POLLER_STARTED.store(false, Ordering::SeqCst);
        log::warn!("[nvme] telemetry poller failed to start: {}", e);
    }
}

/// Returns live per-NVMe drive telemetry. Starts the demand-driven PDH poller on first call.
#[tauri::command]
pub async fn scan_nvme_telemetry() -> Result<Vec<NvmeDriveInfo>, String> {
    *NVME_LAST_USE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
    ensure_nvme_poller();
    let snapshot = NVME_CACHE
        .lock()
        .map_err(|e| format!("nvme telemetry cache lock poisoned: {}", e))?
        .clone();
    Ok(snapshot)
}

#[cfg(windows)]
fn nvme_poller_thread() {
    let mut sampler = match win32::PdhNvmeSampler::new() {
        Ok(s) => s,
        Err(e) => {
            NVME_POLLER_STARTED.store(false, Ordering::SeqCst);
            log::warn!("[nvme] sampler init failed: {}", e);
            return;
        }
    };

    // Publish initial static + temperature snapshot right away so the UI paints immediately.
    if let Ok(initial) = sampler.sample(true) {
        if let Ok(mut cache) = NVME_CACHE.lock() {
            *cache = initial;
        }
    }
    let mut last_temp = Instant::now();

    loop {
        let interval_ms = crate::telemetry::current_disk_io_poll_ms();
        std::thread::sleep(Duration::from_millis(interval_ms));
        if !nvme_used_recently() {
            NVME_POLLER_STARTED.store(false, Ordering::SeqCst);
            log::debug!("[nvme] telemetry poller idle — stopped");
            return;
        }

        let refresh_temp = Instant::now().saturating_duration_since(last_temp)
            >= TEMP_REFRESH_INTERVAL;
        if refresh_temp {
            last_temp = Instant::now();
        }

        match sampler.sample(refresh_temp) {
            Ok(drives) => {
                if let Ok(mut cache) = NVME_CACHE.lock() {
                    *cache = drives;
                }
            }
            Err(e) => log::debug!("[nvme] sample failed: {}", e),
        }
    }
}

#[cfg(not(windows))]
fn nvme_poller_thread() {
    loop {
        std::thread::sleep(Duration::from_millis(
            crate::telemetry::current_disk_io_poll_ms(),
        ));
        if !nvme_used_recently() {
            NVME_POLLER_STARTED.store(false, Ordering::SeqCst);
            return;
        }
    }
}

#[cfg(windows)]
mod win32 {
    use super::{
        clamp_percent, clamp_rate_mib, clean_drive_name, parse_nvme_health_log,
        parse_pdh_disk_instance, NvmeDriveInfo,
    };
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::thread;
    use std::time::Duration;
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhEnumObjectItemsW,
        PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA,
        PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PERF_DETAIL_WIZARD,
    };

    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;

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
    const BUS_TYPE_USB: u32 = 7;
    const BUS_TYPE_NVME: u32 = 17;

    const PDH_MORE_DATA: u32 = 0x8000_07D2;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lpFileName: *const u16,
            dwDesiredAccess: u32,
            dwShareMode: u32,
            lpSecurityAttributes: *const c_void,
            dwCreationDisposition: u32,
            dwFlagsAndAttributes: u32,
            hTemplateFile: *mut c_void,
        ) -> *mut c_void;
        fn DeviceIoControl(
            hDevice: *mut c_void,
            dwIoControlCode: u32,
            lpInBuffer: *const c_void,
            nInBufferSize: u32,
            lpOutBuffer: *mut c_void,
            nOutBufferSize: u32,
            lpBytesReturned: *mut u32,
            lpOverlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
        fn GetDiskFreeSpaceExW(
            lpDirectoryName: *const u16,
            lpFreeBytesAvailableToCaller: *mut u64,
            lpTotalNumberOfBytes: *mut u64,
            lpTotalNumberOfFreeBytes: *mut u64,
        ) -> i32;
    }

    fn to_wide_z(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn bus_type_name(code: u32) -> &'static str {
        match code {
            1 => "SCSI",
            3 => "ATA",
            7 => "USB",
            8 => "RAID",
            10 => "SAS",
            11 => "SATA",
            16 => "Spaces",
            17 => "NVMe",
            _ => "SSD",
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

    fn open_physical_drive(index: u32) -> Option<*mut c_void> {
        let path = format!(r"\\.\PhysicalDrive{index}");
        let wide = to_wide_z(&path);
        // SAFETY: wide is null-terminated UTF-16; desired_access = 0 works non-elevated for storage queries.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(h)
        }
    }

    fn query_device_property(handle: *mut c_void) -> Option<(String, u32)> {
        let query = [STORAGE_DEVICE_PROPERTY, PROPERTY_STANDARD_QUERY, 0u32];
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
        Some((clean_drive_name(&vendor, &product), bus_type))
    }

    fn query_is_ssd(handle: *mut c_void, bus_type: u32) -> bool {
        if bus_type == BUS_TYPE_NVME {
            return true;
        }
        let query = [
            STORAGE_DEVICE_SEEK_PENALTY_PROPERTY,
            PROPERTY_STANDARD_QUERY,
            0u32,
        ];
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
        ok != 0 && ret >= 9 && out[8] == 0
    }

    fn query_size_gb(handle: *mut c_void) -> f32 {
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
        (bytes as f64 / (1024.0 * 1024.0 * 1024.0)) as f32
    }

    fn query_nvme_smart_health(handle: *mut c_void) -> (Option<f32>, Option<u8>) {
        let mut buf = vec![0u8; 8 + 40 + 512];
        buf[0..4].copy_from_slice(&STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY.to_le_bytes());
        buf[4..8].copy_from_slice(&PROPERTY_STANDARD_QUERY.to_le_bytes());
        buf[8..12].copy_from_slice(&PROTOCOL_TYPE_NVME.to_le_bytes());
        buf[12..16].copy_from_slice(&NVME_DATA_TYPE_LOG_PAGE.to_le_bytes());
        buf[16..20].copy_from_slice(&NVME_LOG_PAGE_HEALTH_INFO.to_le_bytes());
        buf[20..24].copy_from_slice(&0u32.to_le_bytes());
        buf[24..28].copy_from_slice(&40u32.to_le_bytes());
        buf[28..32].copy_from_slice(&512u32.to_le_bytes());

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
            return (None, None);
        }
        let Ok(off_bytes) = buf[24..28].try_into() else {
            return (None, None);
        };
        let Ok(len_bytes) = buf[28..32].try_into() else {
            return (None, None);
        };
        let data_off = u32::from_le_bytes(off_bytes) as usize;
        let data_len = u32::from_le_bytes(len_bytes) as usize;
        let Some(start) = 8usize.checked_add(data_off) else {
            return (None, None);
        };
        let Some(end) = start.checked_add(data_len).map(|e| e.min(ret as usize)) else {
            return (None, None);
        };
        if end <= start {
            return (None, None);
        }
        parse_nvme_health_log(&buf[start..end])
    }

    fn query_storage_temp_fallback(handle: *mut c_void) -> Option<f32> {
        let query = [
            STORAGE_DEVICE_TEMPERATURE_PROPERTY,
            PROPERTY_STANDARD_QUERY,
            0u32,
        ];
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
        let info_count = u16::from_le_bytes(out[12..14].try_into().ok()?);
        if info_count == 0 {
            return None;
        }
        let temp = i16::from_le_bytes(out[26..28].try_into().ok()?) as i32;
        if (1..=120).contains(&temp) {
            Some(temp as f32)
        } else {
            None
        }
    }

    fn query_drive_smart(index: u32, is_nvme: bool) -> (Option<f32>, Option<u8>) {
        let Some(handle) = open_physical_drive(index) else {
            return (None, None);
        };
        let (temp, health) = if is_nvme {
            let (t, h) = query_nvme_smart_health(handle);
            (t.or_else(|| query_storage_temp_fallback(handle)), h)
        } else {
            (query_storage_temp_fallback(handle), None)
        };
        unsafe {
            CloseHandle(handle);
        }
        (temp, health)
    }

    fn query_volume_usage_gb(letters: &str) -> (f32, f32) {
        let mut total_bytes: u64 = 0;
        let mut free_bytes: u64 = 0;
        for token in letters.split_whitespace() {
            let clean = token.trim_end_matches('\\');
            if clean.len() < 2 || !clean.ends_with(':') {
                continue;
            }
            let root = format!("{clean}\\");
            let wide = to_wide_z(&root);
            let mut avail = 0u64;
            let mut total = 0u64;
            let mut free = 0u64;
            let ok = unsafe {
                GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free)
            };
            if ok != 0 && total > 0 {
                total_bytes = total_bytes.saturating_add(total);
                free_bytes = free_bytes.saturating_add(free.min(total));
            }
        }
        if total_bytes == 0 {
            return (0.0, 0.0);
        }
        let gib = 1024.0 * 1024.0 * 1024.0;
        let used = total_bytes.saturating_sub(free_bytes) as f64 / gib;
        let total = total_bytes as f64 / gib;
        (used as f32, total as f32)
    }

    /// Enumerates PDH `PhysicalDisk` instances -> `physical_index => (raw_instance_name, letters)`.
    fn enum_pdh_physical_disk_instances() -> HashMap<u32, (String, String)> {
        let obj_w = to_wide_z("PhysicalDisk");
        let mut c_len = 0u32;
        let mut i_len = 0u32;
        let status = unsafe {
            PdhEnumObjectItemsW(
                ptr::null(),
                ptr::null(),
                obj_w.as_ptr(),
                ptr::null_mut(),
                &mut c_len,
                ptr::null_mut(),
                &mut i_len,
                PERF_DETAIL_WIZARD,
                0,
            )
        };
        if status != PDH_MORE_DATA || i_len == 0 {
            return HashMap::new();
        }
        let mut counters = vec![0u16; c_len.max(1) as usize];
        let mut instances = vec![0u16; i_len as usize];
        let status = unsafe {
            PdhEnumObjectItemsW(
                ptr::null(),
                ptr::null(),
                obj_w.as_ptr(),
                counters.as_mut_ptr(),
                &mut c_len,
                instances.as_mut_ptr(),
                &mut i_len,
                PERF_DETAIL_WIZARD,
                0,
            )
        };
        if status != 0 {
            return HashMap::new();
        }

        let mut map = HashMap::new();
        for slice in instances.split(|&ch| ch == 0) {
            if slice.is_empty() {
                break;
            }
            let inst = String::from_utf16_lossy(slice);
            if let Some((idx, letters)) = parse_pdh_disk_instance(&inst) {
                map.insert(idx, (inst, letters));
            }
        }
        map
    }

    struct DriveSlot {
        index: u32,
        name: String,
        letters: String,
        bus: String,
        is_nvme: bool,
        size_gb: f32,
        read_counter: Option<PDH_HCOUNTER>,
        write_counter: Option<PDH_HCOUNTER>,
        active_counter: Option<PDH_HCOUNTER>,
        temp_c: Option<f32>,
        health_percent: Option<u8>,
        volume_used_gb: f32,
        volume_total_gb: f32,
    }

    fn add_counter(query: PDH_HQUERY, path: &str) -> Option<PDH_HCOUNTER> {
        let wide = to_wide_z(path);
        let mut counter: PDH_HCOUNTER = ptr::null_mut();
        let status = unsafe { PdhAddEnglishCounterW(query, wide.as_ptr(), 0, &mut counter) };
        if status == 0 {
            Some(counter)
        } else {
            None
        }
    }

    fn counter_double(counter: Option<PDH_HCOUNTER>) -> f64 {
        let Some(c) = counter else {
            return 0.0;
        };
        unsafe {
            let mut fmt_type = 0u32;
            let mut val = std::mem::zeroed::<PDH_FMT_COUNTERVALUE>();
            let status = PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, &mut fmt_type, &mut val);
            if status == 0
                && (val.CStatus == PDH_CSTATUS_VALID_DATA || val.CStatus == PDH_CSTATUS_NEW_DATA)
            {
                val.Anonymous.doubleValue
            } else {
                0.0
            }
        }
    }

    pub struct PdhNvmeSampler {
        query: PDH_HQUERY,
        slots: Vec<DriveSlot>,
    }

    impl PdhNvmeSampler {
        pub fn new() -> Result<Self, String> {
            let pdh_instances = enum_pdh_physical_disk_instances();

            struct Discovered {
                index: u32,
                name: String,
                bus_type: u32,
                is_ssd: bool,
                size_gb: f32,
            }
            let mut all = Vec::new();
            for index in 0..16u32 {
                let Some(handle) = open_physical_drive(index) else {
                    continue;
                };
                let prop = query_device_property(handle);
                let size_gb = query_size_gb(handle);
                let is_ssd = prop
                    .as_ref()
                    .map(|(_, bus)| query_is_ssd(handle, *bus))
                    .unwrap_or(false);
                unsafe {
                    CloseHandle(handle);
                }
                if let Some((name, bus_type)) = prop {
                    all.push(Discovered {
                        index,
                        name,
                        bus_type,
                        is_ssd,
                        size_gb,
                    });
                }
            }

            // Prefer NVMe drives; fall back to internal non-USB SSDs if no NVMe is present.
            let mut selected: Vec<Discovered> = all
                .iter()
                .filter(|d| d.bus_type == BUS_TYPE_NVME)
                .map(|d| Discovered {
                    index: d.index,
                    name: d.name.clone(),
                    bus_type: d.bus_type,
                    is_ssd: d.is_ssd,
                    size_gb: d.size_gb,
                })
                .collect();
            if selected.is_empty() {
                selected = all
                    .into_iter()
                    .filter(|d| d.is_ssd && d.bus_type != BUS_TYPE_USB)
                    .collect();
            }

            let mut query: PDH_HQUERY = ptr::null_mut();
            let status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) };
            if status != 0 {
                return Err(format!("PdhOpenQueryW (nvme) failed: {status}"));
            }

            let mut slots = Vec::with_capacity(selected.len());
            for d in selected {
                let is_nvme = d.bus_type == BUS_TYPE_NVME;
                let (inst, letters) = pdh_instances
                    .get(&d.index)
                    .cloned()
                    .unwrap_or_else(|| (String::new(), String::new()));

                let (read_counter, write_counter, active_counter) = if !inst.is_empty() {
                    (
                        add_counter(query, &format!(r"\PhysicalDisk({inst})\Disk Read Bytes/sec")),
                        add_counter(query, &format!(r"\PhysicalDisk({inst})\Disk Write Bytes/sec")),
                        add_counter(query, &format!(r"\PhysicalDisk({inst})\% Disk Time")),
                    )
                } else {
                    (None, None, None)
                };

                slots.push(DriveSlot {
                    index: d.index,
                    name: d.name,
                    letters,
                    bus: bus_type_name(d.bus_type).to_string(),
                    is_nvme,
                    size_gb: d.size_gb,
                    read_counter,
                    write_counter,
                    active_counter,
                    temp_c: None,
                    health_percent: None,
                    volume_used_gb: 0.0,
                    volume_total_gb: 0.0,
                });
            }

            // Warm-up baseline sample for PDH rate counters.
            if !slots.is_empty() {
                let _ = unsafe { PdhCollectQueryData(query) };
                thread::sleep(Duration::from_millis(80));
                let _ = unsafe { PdhCollectQueryData(query) };
            }

            Ok(Self { query, slots })
        }

        pub fn sample(&mut self, refresh_temp: bool) -> Result<Vec<NvmeDriveInfo>, String> {
            if self.slots.is_empty() {
                return Ok(Vec::new());
            }
            let status = unsafe { PdhCollectQueryData(self.query) };
            if status != 0 {
                return Err(format!("PdhCollectQueryData (nvme) failed: {status}"));
            }

            let mut out = Vec::with_capacity(self.slots.len());
            for slot in &mut self.slots {
                if refresh_temp {
                    let (t, h) = query_drive_smart(slot.index, slot.is_nvme);
                    slot.temp_c = t;
                    slot.health_percent = h;
                    let (used, total) = query_volume_usage_gb(&slot.letters);
                    slot.volume_used_gb = used;
                    slot.volume_total_gb = total;
                }
                let read_bps = counter_double(slot.read_counter) as f32;
                let write_bps = counter_double(slot.write_counter) as f32;
                let active = counter_double(slot.active_counter) as f32;
                out.push(NvmeDriveInfo {
                    index: slot.index,
                    name: slot.name.clone(),
                    letters: slot.letters.clone(),
                    bus: slot.bus.clone(),
                    size_gb: slot.size_gb,
                    read_mib_per_s: clamp_rate_mib(read_bps / (1024.0 * 1024.0)),
                    write_mib_per_s: clamp_rate_mib(write_bps / (1024.0 * 1024.0)),
                    active_percent: clamp_percent(active),
                    temp_c: slot.temp_c,
                    volume_used_gb: slot.volume_used_gb,
                    volume_total_gb: slot.volume_total_gb,
                    health_percent: slot.health_percent,
                });
            }
            Ok(out)
        }
    }

    impl Drop for PdhNvmeSampler {
        fn drop(&mut self) {
            if !self.query.is_null() {
                unsafe {
                    let _ = PdhCloseQuery(self.query);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pdh_disk_instances() {
        assert_eq!(parse_pdh_disk_instance("0 C:"), Some((0, "C:".to_string())));
        assert_eq!(
            parse_pdh_disk_instance("1 D: E:"),
            Some((1, "D: E:".to_string()))
        );
        assert_eq!(parse_pdh_disk_instance("2"), Some((2, String::new())));
        assert_eq!(parse_pdh_disk_instance("_Total"), None);
        assert_eq!(parse_pdh_disk_instance(""), None);
    }

    #[test]
    fn parses_nvme_health_temperature_and_wear() {
        // 315 K = 42 C, percentage_used = 3 -> health = 97%
        let mut log = [0u8; 16];
        let k: u16 = 315;
        log[1..3].copy_from_slice(&k.to_le_bytes());
        log[5] = 3;
        assert_eq!(parse_nvme_health_log(&log), (Some(42.0), Some(97)));

        // 0 K -> out of range temp, 0% used -> 100% health
        let zero = [0u8; 16];
        assert_eq!(parse_nvme_health_log(&zero), (None, Some(100)));
        assert_eq!(parse_nvme_health_log(&[0u8; 2]), (None, None));
    }

    #[test]
    fn clamps_rates_and_percentages() {
        assert_eq!(clamp_rate_mib(-5.0), 0.0);
        assert_eq!(clamp_rate_mib(f32::NAN), 0.0);
        assert_eq!(clamp_rate_mib(999_999.0), MAX_RATE_MIB_PER_S);
        assert_eq!(clamp_percent(-1.0), 0.0);
        assert_eq!(clamp_percent(140.0), 100.0);
    }
}
