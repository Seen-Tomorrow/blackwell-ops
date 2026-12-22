//! Zero-spawn Windows CPU temperature sampler.
//!
//! Priority order (all in-process, zero subprocesses, zero Ring0 drivers):
//! 1. HWiNFO shared memory (`Global\HWiNFO_SENS_SM2` / `Local\HWiNFO_SENS_SM2`)
//! 2. Core Temp shared memory (`CoreTempMappingObjectEx` / `CoreTempMappingObject`)
//! 3. MSI Afterburner shared memory (`MAHMSharedMemory`)
//! 4. AIDA64 shared memory (`AIDA64_SensorValues`)
//! 5. FanControl `SensorsRPC` named pipe (`\\.\pipe\FanControl`, GrpcDotNetNamedPipes)
//! 6. Windows PDH `\Thermal Zone Information(*)\Temperature` (native ACPI thermal zones)
//!
//! Desktop AMD/Intel boards that omit ACPI thermal zones simply return `None` until the
//! user runs HWiNFO (Shared Memory enabled), Core Temp, MSI Afterburner, AIDA64, or
//! FanControl (accessible when running at the same privilege level), at which point
//! readings pick up automatically without restarting the app.

use std::sync::Mutex;
use std::time::{Duration, Instant};

const MIN_VALID_TEMP_C: f64 = 5.0;
const MAX_VALID_TEMP_C: f64 = 125.0;
const SHM_MISS_REPROBE_INTERVAL: Duration = Duration::from_secs(2);

static CPU_TEMP_SAMPLER: Mutex<Option<CpuTempSampler>> = Mutex::new(None);

/// Read the current CPU temperature in °C, or `None` if no sensor source is available.
pub fn sample_cpu_temp_c() -> Option<f32> {
    let mut guard = CPU_TEMP_SAMPLER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let sampler = guard.get_or_insert_with(CpuTempSampler::new);
    sampler.sample()
}

fn round_tenth(temp_c: f64) -> f32 {
    ((temp_c * 10.0).round() / 10.0) as f32
}

fn valid_temp_c(temp_c: f64) -> bool {
    temp_c.is_finite() && (MIN_VALID_TEMP_C..=MAX_VALID_TEMP_C).contains(&temp_c)
}

/// Convert PDH / ACPI thermal zone temperature (Kelvin or tenths-of-Kelvin) to °C.
pub fn kelvin_to_celsius(raw: f64) -> Option<f64> {
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let c = if raw > 1000.0 {
        // ACPI tenths-of-Kelvin (e.g. 3152 -> 42.05 °C)
        (raw / 10.0) - 273.15
    } else {
        // Standard PDH Kelvin (e.g. 315.15 -> 42.0 °C)
        raw - 273.15
    };
    if valid_temp_c(c) {
        Some(c)
    } else {
        None
    }
}

fn cstr_slice(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn read_f32_le(bytes: &[u8], offset: usize) -> Option<f32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(f32::from_le_bytes(slice.try_into().ok()?))
}

fn read_f64_le(bytes: &[u8], offset: usize) -> Option<f64> {
    let slice = bytes.get(offset..offset + 8)?;
    Some(f64::from_le_bytes(slice.try_into().ok()?))
}

/// Parse an `HWiNFO_SENSORS_SHARED_MEM2` snapshot and pick the best CPU temperature in °C.
pub fn parse_hwinfo_cpu_temp(bytes: &[u8]) -> Option<f32> {
    // Header is 44 bytes (packed): Signature@0, SensorOff@20, SensorSz@24, SensorCnt@28,
    // ReadingOff@32, ReadingSz@36, ReadingCnt@40.
    if bytes.len() < 44 || &bytes[0..4] != b"HWiS" {
        return None;
    }
    let sensor_off = read_u32_le(bytes, 20)? as usize;
    let sensor_sz = read_u32_le(bytes, 24)? as usize;
    let sensor_cnt = (read_u32_le(bytes, 28)? as usize).min(512);
    let reading_off = read_u32_le(bytes, 32)? as usize;
    let reading_sz = read_u32_le(bytes, 36)? as usize;
    let reading_cnt = (read_u32_le(bytes, 40)? as usize).min(8192);

    // Minimum HWiNFO_SENSORS_READING_ELEMENT through `Value` (f64 @ 284..292).
    if reading_sz < 292 {
        return None;
    }

    let sensor_name_lower = |idx: usize| -> String {
        if sensor_sz < 136 || idx >= sensor_cnt {
            return String::new();
        }
        let Some(base) = idx.checked_mul(sensor_sz).and_then(|d| sensor_off.checked_add(d)) else {
            return String::new();
        };
        let Some(slice) = bytes.get(base + 8..base + 136) else {
            return String::new();
        };
        cstr_slice(slice).to_ascii_lowercase()
    };

    const SENSOR_TYPE_TEMP: u32 = 1;
    let mut best: Option<(u8, f64)> = None;

    for i in 0..reading_cnt {
        let Some(base) = i
            .checked_mul(reading_sz)
            .and_then(|d| reading_off.checked_add(d))
        else {
            break;
        };
        if base + 292 > bytes.len() {
            break;
        }
        let t_reading = read_u32_le(bytes, base)?;
        if t_reading != SENSOR_TYPE_TEMP {
            continue;
        }
        let sensor_idx = read_u32_le(bytes, base + 4)? as usize;
        let label = cstr_slice(&bytes[base + 12..base + 140]).to_ascii_lowercase();
        let unit = cstr_slice(&bytes[base + 268..base + 284]);
        let raw_val = read_f64_le(bytes, base + 284)?;
        if !raw_val.is_finite() {
            continue;
        }
        let temp_c = if unit.contains('F') || unit.contains('f') {
            (raw_val - 32.0) * 5.0 / 9.0
        } else {
            raw_val
        };
        if !valid_temp_c(temp_c) {
            continue;
        }

        let sensor = sensor_name_lower(sensor_idx);
        let sensor_is_non_cpu = sensor.contains("gpu")
            || sensor.contains("nvme")
            || sensor.contains("drive")
            || sensor.contains("dimm")
            || sensor.contains("motherboard")
            || sensor.contains("chipset");
        let sensor_is_cpu = sensor.contains("cpu") && !sensor_is_non_cpu;

        let rank = if label == "cpu (tctl/tdie)"
            || label == "cpu tctl/tdie"
            || label == "cpu package"
            || label == "core max"
        {
            Some(0u8)
        } else if label.contains("tctl/tdie")
            || label.contains("cpu die (average)")
            || label.contains("cpu package")
            || label == "cpu (tdie)"
        {
            Some(1u8)
        } else if sensor_is_cpu
            && (label.contains("tdie")
                || label.contains("tctl")
                || label.contains("core max")
                || label.contains("package"))
        {
            Some(2u8)
        } else if sensor_is_cpu && (label == "cpu" || label.contains("core")) {
            Some(3u8)
        } else {
            None
        };

        if let Some(r) = rank {
            if best.map_or(true, |(best_r, _)| r < best_r) {
                best = Some((r, temp_c));
                if r == 0 {
                    break;
                }
            }
        }
    }

    best.map(|(_, t)| round_tenth(t))
}

/// Parse a `CORE_TEMP_SHARED_DATA` / `CoreTempSharedDataEx` snapshot and return CPU max °C.
pub fn parse_coretemp_cpu_temp(bytes: &[u8]) -> Option<f32> {
    // Common prefix layout:
    // uiLoad[256] (0..1024), uiTjMax[128] (1024..1536), uiCoreCnt (1536..1540),
    // uiCPUCnt (1540..1544), fTemp[256] (1544..2568), fVID..fMultiplier (2568..2584),
    // sCPUName[100] (2584..2684), ucFahrenheit (2684), ucDeltaToTjMax (2685).
    if bytes.len() < 2686 {
        return None;
    }
    let core_cnt = (read_u32_le(bytes, 1536)? as usize).min(256);
    if core_cnt == 0 {
        return None;
    }
    let tj_max = read_u32_le(bytes, 1024)? as f64;
    let is_fahrenheit = bytes[2684] != 0;
    let is_delta = bytes[2685] != 0;

    let mut max_temp: Option<f64> = None;
    for i in 0..core_cnt {
        let raw = read_f32_le(bytes, 1544 + i * 4)? as f64;
        if !raw.is_finite() {
            continue;
        }
        let mut t = if is_delta && tj_max > 0.0 {
            tj_max - raw
        } else {
            raw
        };
        if is_fahrenheit {
            t = (t - 32.0) * 5.0 / 9.0;
        }
        if valid_temp_c(t) {
            max_temp = Some(max_temp.map_or(t, |cur| cur.max(t)));
        }
    }

    max_temp.map(round_tenth)
}

/// Parse an MSI Afterburner `MAHMSharedMemory` snapshot and return CPU temperature in °C.
pub fn parse_afterburner_cpu_temp(bytes: &[u8]) -> Option<f32> {
    if bytes.len() < 32 {
        return None;
    }
    let sig = read_u32_le(bytes, 0)?;
    // 'MAHM' (0x4D41484D) or 'MHAM' depending on literal endianness.
    if sig != 0x4D41_484D && sig != 0x4D48_414D {
        return None;
    }
    let header_sz = read_u32_le(bytes, 8)? as usize;
    let entry_cnt = (read_u32_le(bytes, 12)? as usize).min(1024);
    let entry_sz = read_u32_le(bytes, 16)? as usize;
    if header_sz < 32 || entry_sz < 0x518 {
        return None;
    }

    let mut best: Option<(u8, f64)> = None;
    for i in 0..entry_cnt {
        let Some(base) = i.checked_mul(entry_sz).and_then(|d| header_sz.checked_add(d)) else {
            break;
        };
        if base + 0x518 > bytes.len() {
            break;
        }
        let name = cstr_slice(&bytes[base..base + 260]).to_ascii_lowercase();
        let units = cstr_slice(&bytes[base + 260..base + 520]);
        let raw = read_f32_le(bytes, base + 0x514)? as f64;
        if !raw.is_finite() || raw >= 1e10 {
            continue;
        }
        let temp_c = if units.contains('F') || units.contains('f') {
            (raw - 32.0) * 5.0 / 9.0
        } else {
            raw
        };
        if !valid_temp_c(temp_c) {
            continue;
        }
        let rank = if name == "cpu temperature" || name == "cpu package temperature" {
            Some(0u8)
        } else if name.starts_with("cpu") && name.contains("temp") {
            Some(1u8)
        } else {
            None
        };
        if let Some(r) = rank {
            if best.map_or(true, |(br, _)| r < br) {
                best = Some((r, temp_c));
                if r == 0 {
                    break;
                }
            }
        }
    }
    best.map(|(_, t)| round_tenth(t))
}

/// Parse an AIDA64 `AIDA64_SensorValues` XML shared-memory snapshot for CPU temperature in °C.
pub fn parse_aida64_cpu_temp(bytes: &[u8]) -> Option<f32> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = std::str::from_utf8(&bytes[..end]).ok()?;
    let mut best: Option<(u8, f64)> = None;
    let mut rem = text;
    while let Some(pos) = rem.find("<temp>") {
        let after = &rem[pos + 6..];
        let Some(close) = after.find("</temp>") else {
            break;
        };
        let block = &after[..close];
        rem = &after[close + 7..];

        let tag = |name: &str| -> Option<&str> {
            let open = format!("<{name}>");
            let close = format!("</{name}>");
            let s = block.find(&open)? + open.len();
            let e = block[s..].find(&close)?;
            Some(block[s..s + e].trim())
        };
        let id = tag("id").unwrap_or("").to_ascii_uppercase();
        let label = tag("label").unwrap_or("").to_ascii_lowercase();
        let val: f64 = tag("value")?.parse().ok()?;
        if !valid_temp_c(val) {
            continue;
        }
        let rank = if id == "TCPU" || id == "TCPUPKG" || id == "TDIODE" || label == "cpu diode" || label == "cpu package" {
            Some(0u8)
        } else if id.starts_with("TCPU") || label == "cpu" || label.starts_with("cpu ") {
            Some(1u8)
        } else {
            None
        };
        if let Some(r) = rank {
            if best.map_or(true, |(br, _)| r < br) {
                best = Some((r, val));
                if r == 0 {
                    break;
                }
            }
        }
    }
    best.map(|(_, t)| round_tenth(t))
}

struct CpuTempSampler {
    last_shm_miss: Option<Instant>,
    #[cfg(windows)]
    pdh: PdhThermalState,
}

impl CpuTempSampler {
    fn new() -> Self {
        Self {
            last_shm_miss: None,
            #[cfg(windows)]
            pdh: PdhThermalState::Uninit,
        }
    }

    fn sample(&mut self) -> Option<f32> {
        #[cfg(windows)]
        {
            let should_probe_shm = match self.last_shm_miss {
                None => true,
                Some(t) => Instant::now().saturating_duration_since(t) >= SHM_MISS_REPROBE_INTERVAL,
            };
            if should_probe_shm {
                if let Some(temp) = sample_shared_memory_windows() {
                    self.last_shm_miss = None;
                    return Some(temp);
                }
                self.last_shm_miss = Some(Instant::now());
            }
            self.pdh.sample()
        }
        #[cfg(not(windows))]
        {
            let _ = &self.last_shm_miss;
            None
        }
    }
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn read_shared_memory_with<T>(name: &str, parser: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    use std::mem;
    use std::ptr;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery, FILE_MAP_READ,
        MEMORY_BASIC_INFORMATION,
    };

    let wide = to_wide_null(name);
    let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
    if handle.is_null() {
        return None;
    }

    let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0) };
    let result = if !view.Value.is_null() {
        let mut mbi = unsafe { mem::zeroed::<MEMORY_BASIC_INFORMATION>() };
        let queried = unsafe {
            VirtualQuery(
                view.Value,
                &mut mbi,
                mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        let out = if queried != 0 && mbi.RegionSize > 0 {
            // Cap copy to 16 MiB defensively; HWiNFO/CoreTemp mappings are < 1 MiB.
            let len = mbi.RegionSize.min(16 * 1024 * 1024);
            let slice = unsafe { std::slice::from_raw_parts(view.Value as *const u8, len) };
            parser(slice)
        } else {
            None
        };
        unsafe {
            let _ = UnmapViewOfFile(view);
        }
        out
    } else {
        None
    };

    unsafe {
        let _ = CloseHandle(handle);
    }
    let _ = ptr::null::<u8>();
    result
}

#[cfg(windows)]
fn sample_shared_memory_windows() -> Option<f32> {
    for name in &[r"Global\HWiNFO_SENS_SM2", r"Local\HWiNFO_SENS_SM2"] {
        if let Some(temp) = read_shared_memory_with(name, parse_hwinfo_cpu_temp) {
            return Some(temp);
        }
    }
    for name in &["CoreTempMappingObjectEx", "CoreTempMappingObject"] {
        if let Some(temp) = read_shared_memory_with(name, parse_coretemp_cpu_temp) {
            return Some(temp);
        }
    }
    for name in &["MAHMSharedMemory", r"Global\MAHMSharedMemory"] {
        if let Some(temp) = read_shared_memory_with(name, parse_afterburner_cpu_temp) {
            return Some(temp);
        }
    }
    for name in &["AIDA64_SensorValues", r"Global\AIDA64_SensorValues"] {
        if let Some(temp) = read_shared_memory_with(name, parse_aida64_cpu_temp) {
            return Some(temp);
        }
    }
    if let Some(temp) = sample_fancontrol_cpu_temp() {
        return Some(temp);
    }
    None
}

// ── FanControl GrpcDotNetNamedPipes SensorsRPC client (pure Rust, zero DLLs) ──

fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn decode_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *pos < bytes.len() && shift < 64 {
        let b = bytes[*pos];
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn skip_proto_field(bytes: &[u8], pos: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            decode_varint(bytes, pos)?;
            Some(())
        }
        1 => {
            *pos = pos.checked_add(8)?;
            (*pos <= bytes.len()).then_some(())
        }
        2 => {
            let len = decode_varint(bytes, pos)? as usize;
            *pos = pos.checked_add(len)?;
            (*pos <= bytes.len()).then_some(())
        }
        5 => {
            *pos = pos.checked_add(4)?;
            (*pos <= bytes.len()).then_some(())
        }
        _ => None,
    }
}

fn push_delimited(msg: &[u8], out: &mut Vec<u8>) {
    encode_varint(msg.len() as u64, out);
    out.extend_from_slice(msg);
}

/// Builds a GrpcDotNetNamedPipes request packet (`RequestInit` + `PayloadInfo` + payload + `StreamEnd`).
pub(crate) fn build_fancontrol_request_packet(method: &str, payload: &[u8]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(method.len() + payload.len() + 32);

    // TransportMessage #1: field 1 = RequestInit { field 1 = methodFullName }
    let mut req_init = Vec::with_capacity(method.len() + 4);
    req_init.push(0x0A); // field 1, len-delimited
    encode_varint(method.len() as u64, &mut req_init);
    req_init.extend_from_slice(method.as_bytes());
    let mut tm1 = Vec::with_capacity(req_init.len() + 4);
    tm1.push(0x0A); // field 1, len-delimited
    encode_varint(req_init.len() as u64, &mut tm1);
    tm1.extend_from_slice(&req_init);
    push_delimited(&tm1, &mut pkt);

    // TransportMessage #2: field 3 = PayloadInfo { field 1 = size, field 2 = in_same_packet (true) }
    let mut pinfo = Vec::with_capacity(8);
    if !payload.is_empty() {
        pinfo.push(0x08); // field 1, varint
        encode_varint(payload.len() as u64, &mut pinfo);
    }
    pinfo.push(0x10); // field 2, varint
    pinfo.push(0x01); // true
    let mut tm2 = Vec::with_capacity(pinfo.len() + 4);
    tm2.push(0x1A); // field 3, len-delimited
    encode_varint(pinfo.len() as u64, &mut tm2);
    tm2.extend_from_slice(&pinfo);
    push_delimited(&tm2, &mut pkt);
    pkt.extend_from_slice(payload);

    // TransportMessage #3: field 4 = RequestControl::StreamEnd (2)
    push_delimited(&[0x20, 0x02], &mut pkt);
    pkt
}

fn encode_read_sensor_values_req(id: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 4);
    out.push(0x0A); // field 1 (repeated string ids)
    encode_varint(id.len() as u64, &mut out);
    out.extend_from_slice(id.as_bytes());
    out
}

#[derive(Debug, PartialEq)]
pub(crate) struct FanControlSensor {
    pub id: String,
    pub sensor_type: u32,
    pub name: String,
    pub origin: String,
    pub value: Option<f32>,
}

fn parse_sensor_message(bytes: &[u8]) -> Option<FanControlSensor> {
    let mut pos = 0usize;
    let mut id = String::new();
    let mut sensor_type = 0u32;
    let mut name = String::new();
    let mut origin = String::new();
    let mut value = None;
    while pos < bytes.len() {
        let tag = decode_varint(bytes, &mut pos)?;
        let field = tag >> 3;
        let wt = tag & 7;
        match (field, wt) {
            (1, 2) => {
                let len = decode_varint(bytes, &mut pos)? as usize;
                let s = bytes.get(pos..pos + len)?;
                id = String::from_utf8_lossy(s).into_owned();
                pos += len;
            }
            (2, 0) => {
                sensor_type = decode_varint(bytes, &mut pos)? as u32;
            }
            (3, 2) => {
                let len = decode_varint(bytes, &mut pos)? as usize;
                let s = bytes.get(pos..pos + len)?;
                name = String::from_utf8_lossy(s).into_owned();
                pos += len;
            }
            (4, 2) => {
                let len = decode_varint(bytes, &mut pos)? as usize;
                let s = bytes.get(pos..pos + len)?;
                origin = String::from_utf8_lossy(s).into_owned();
                pos += len;
            }
            (5, 5) => {
                let s = bytes.get(pos..pos + 4)?;
                value = Some(f32::from_le_bytes(s.try_into().ok()?));
                pos += 4;
            }
            _ => skip_proto_field(bytes, &mut pos, wt)?,
        }
    }
    Some(FanControlSensor {
        id,
        sensor_type,
        name,
        origin,
        value,
    })
}

/// Parses repeated `SensorMessage` (field 1) from `GetAllSensorsReply` or `ReadSensorValuesReply`.
pub(crate) fn parse_fancontrol_sensors_reply(payload: &[u8]) -> Vec<FanControlSensor> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < payload.len() {
        let Some(tag) = decode_varint(payload, &mut pos) else {
            break;
        };
        let field = tag >> 3;
        let wt = tag & 7;
        if field == 1 && wt == 2 {
            let Some(len) = decode_varint(payload, &mut pos) else {
                break;
            };
            let len = len as usize;
            let Some(slice) = payload.get(pos..pos + len) else {
                break;
            };
            pos += len;
            if let Some(sensor) = parse_sensor_message(slice) {
                out.push(sensor);
            }
        } else if skip_proto_field(payload, &mut pos, wt).is_none() {
            break;
        }
    }
    out
}

/// Picks the best CPU die/package temperature sensor from FanControl's sensor list.
pub(crate) fn select_fancontrol_cpu_temp(sensors: &[FanControlSensor]) -> Option<(String, f32)> {
    const SENSOR_TYPE_TEMPERATURE: u32 = 3;
    let mut best: Option<(u8, &str, f64)> = None;

    for s in sensors {
        if s.sensor_type != SENSOR_TYPE_TEMPERATURE {
            continue;
        }
        let Some(val) = s.value else {
            continue;
        };
        let v = val as f64;
        if !valid_temp_c(v) {
            continue;
        }
        let name_l = s.name.to_ascii_lowercase();
        let orig_l = s.origin.to_ascii_lowercase();
        let id_l = s.id.to_ascii_lowercase();

        // Skip obvious non-CPU devices (GPUs, NVMe drives, motherboard/VRM/RAM).
        let is_non_cpu = orig_l.contains("nvidia")
            || orig_l.contains("geforce")
            || orig_l.contains("rtx")
            || orig_l.contains("radeon")
            || orig_l.contains("nvme")
            || orig_l.contains("ssd")
            || id_l.contains("/gpu")
            || id_l.contains("/nvme")
            || name_l.contains("gpu")
            || name_l.contains("hotspot")
            || name_l.contains("memory junction")
            || name_l.contains("vrm")
            || name_l.contains("chipset")
            || name_l.contains("dimm");
        if is_non_cpu {
            continue;
        }

        let is_cpu_origin = orig_l.contains("cpu")
            || orig_l.contains("ryzen")
            || orig_l.contains("intel")
            || orig_l.contains("amd")
            || orig_l.contains("threadripper")
            || orig_l.contains("xeon")
            || id_l.contains("cpu");
        if !is_cpu_origin && !name_l.contains("cpu") && !name_l.contains("tctl") && !name_l.contains("tdie") {
            continue;
        }

        let priority = if name_l.contains("tctl/tdie") || name_l.contains("cpu package") || name_l == "package" {
            1
        } else if name_l.contains("tdie") || name_l.contains("tctl") {
            2
        } else if name_l.contains("ccd") || name_l.contains("core max") || name_l.contains("core average") {
            3
        } else if name_l.contains("core") || name_l.contains("cpu") {
            4
        } else {
            5
        };

        let replace = match best {
            None => true,
            Some((bp, _, bv)) => priority < bp || (priority == bp && v > bv),
        };
        if replace {
            best = Some((priority, s.id.as_str(), v));
        }
    }

    best.map(|(_, id, v)| (id.to_string(), round_tenth(v)))
}

#[cfg(windows)]
mod fancontrol_ipc {
    use super::{
        build_fancontrol_request_packet, decode_varint, encode_read_sensor_values_req,
        parse_fancontrol_sensors_reply, round_tenth, select_fancontrol_cpu_temp, skip_proto_field,
        to_wide_null, valid_temp_c,
    };
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::Mutex;

    const PIPE_PATH: &str = r"\\.\pipe\FanControl";
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const PIPE_READMODE_MESSAGE: u32 = 0x0000_0002;
    const ERROR_MORE_DATA: u32 = 234;
    const ERROR_IO_PENDING: u32 = 997;
    const WAIT_OBJECT_0: u32 = 0;
    const PIPE_WAIT_MS: u32 = 50;
    const IO_TIMEOUT_MS: u32 = 150;

    static CACHED_SENSOR_ID: Mutex<Option<String>> = Mutex::new(None);

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn WaitNamedPipeW(lpNamedPipeName: *const u16, nTimeOut: u32) -> i32;
        fn CreateFileW(
            lpFileName: *const u16,
            dwDesiredAccess: u32,
            dwShareMode: u32,
            lpSecurityAttributes: *const c_void,
            dwCreationDisposition: u32,
            dwFlagsAndAttributes: u32,
            hTemplateFile: *mut c_void,
        ) -> *mut c_void;
        fn SetNamedPipeHandleState(
            hNamedPipe: *mut c_void,
            lpMode: *const u32,
            lpMaxCollectionCount: *const u32,
            lpCollectDataTimeout: *const u32,
        ) -> i32;
        fn CreateEventW(
            lpEventAttributes: *const c_void,
            bManualReset: i32,
            bInitialState: i32,
            lpName: *const u16,
        ) -> *mut c_void;
        fn ResetEvent(hEvent: *mut c_void) -> i32;
        fn WaitForSingleObject(hHandle: *mut c_void, dwMilliseconds: u32) -> u32;
        fn GetOverlappedResult(
            hFile: *mut c_void,
            lpOverlapped: *mut Overlapped,
            lpNumberOfBytesTransferred: *mut u32,
            bWait: i32,
        ) -> i32;
        fn CancelIoEx(hFile: *mut c_void, lpOverlapped: *mut Overlapped) -> i32;
        fn WriteFile(
            hFile: *mut c_void,
            lpBuffer: *const u8,
            nNumberOfBytesToWrite: u32,
            lpNumberOfBytesWritten: *mut u32,
            lpOverlapped: *mut Overlapped,
        ) -> i32;
        fn ReadFile(
            hFile: *mut c_void,
            lpBuffer: *mut u8,
            nNumberOfBytesToRead: u32,
            lpNumberOfBytesRead: *mut u32,
            lpOverlapped: *mut Overlapped,
        ) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    fn write_all_timed(handle: *mut c_void, event: *mut c_void, data: &[u8]) -> bool {
        unsafe {
            let _ = ResetEvent(event);
        }
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: event,
        };
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                data.as_ptr(),
                data.len() as u32,
                &mut written,
                &mut ov,
            )
        };
        if ok != 0 {
            return written as usize == data.len();
        }
        if unsafe { GetLastError() } != ERROR_IO_PENDING {
            return false;
        }
        let wait = unsafe { WaitForSingleObject(event, IO_TIMEOUT_MS) };
        if wait != WAIT_OBJECT_0 {
            // Cancel and drain before `ov` leaves the stack so the kernel never writes freed stack memory.
            unsafe {
                let _ = CancelIoEx(handle, &mut ov);
                let mut ignored = 0u32;
                let _ = GetOverlappedResult(handle, &mut ov, &mut ignored, 1);
            }
            return false;
        }
        let ok2 = unsafe { GetOverlappedResult(handle, &mut ov, &mut written, 0) };
        ok2 != 0 && written as usize == data.len()
    }

    fn read_pipe_message(handle: *mut c_void, event: *mut c_void) -> Option<Vec<u8>> {
        let mut msg = Vec::new();
        let mut chunk = [0u8; 16384];
        for _ in 0..64 {
            unsafe {
                let _ = ResetEvent(event);
            }
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: event,
            };
            let mut n = 0u32;
            let ok = unsafe {
                ReadFile(
                    handle,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut n,
                    &mut ov,
                )
            };
            if ok != 0 {
                msg.extend_from_slice(&chunk[..n as usize]);
                return Some(msg);
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_MORE_DATA {
                msg.extend_from_slice(&chunk[..n as usize]);
                continue;
            }
            if err != ERROR_IO_PENDING {
                return None;
            }
            let wait = unsafe { WaitForSingleObject(event, IO_TIMEOUT_MS) };
            if wait != WAIT_OBJECT_0 {
                unsafe {
                    let _ = CancelIoEx(handle, &mut ov);
                    let mut ignored = 0u32;
                    let _ = GetOverlappedResult(handle, &mut ov, &mut ignored, 1);
                }
                return None;
            }
            let ok2 = unsafe { GetOverlappedResult(handle, &mut ov, &mut n, 0) };
            msg.extend_from_slice(&chunk[..n as usize]);
            if ok2 != 0 {
                return Some(msg);
            }
            if unsafe { GetLastError() } != ERROR_MORE_DATA {
                return None;
            }
        }
        None
    }

    fn parse_payload_info(bytes: &[u8]) -> Option<(usize, bool)> {
        let mut pos = 0usize;
        let mut size = 0usize;
        let mut in_same = false;
        while pos < bytes.len() {
            let tag = decode_varint(bytes, &mut pos)?;
            match (tag >> 3, tag & 7) {
                (1, 0) => size = decode_varint(bytes, &mut pos)? as usize,
                (2, 0) => in_same = decode_varint(bytes, &mut pos)? != 0,
                (_, wt) => skip_proto_field(bytes, &mut pos, wt)?,
            }
        }
        Some((size, in_same))
    }

    fn call_rpc(method: &str, req_payload: &[u8]) -> Option<Vec<u8>> {
        let wide = to_wide_null(PIPE_PATH);
        if unsafe { WaitNamedPipeW(wide.as_ptr(), PIPE_WAIT_MS) } == 0 {
            return None;
        }
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }

        let result = (|| -> Option<Vec<u8>> {
            let mode = PIPE_READMODE_MESSAGE;
            let _ = unsafe { SetNamedPipeHandleState(handle, &mode, ptr::null(), ptr::null()) };

            let packet = build_fancontrol_request_packet(method, req_payload);
            if !write_all_timed(handle, event, &packet) {
                return None;
            }

            let mut reply_payload: Option<Vec<u8>> = None;
            for _ in 0..16 {
                let pkt = read_pipe_message(handle, event)?;
                let mut pos = 0usize;
                let mut done = false;
                while pos < pkt.len() {
                    let tm_len = decode_varint(&pkt, &mut pos)? as usize;
                    let tm = pkt.get(pos..pos + tm_len)?;
                    pos += tm_len;

                    let mut tpos = 0usize;
                    while tpos < tm.len() {
                        let tag = decode_varint(tm, &mut tpos)?;
                        let field = tag >> 3;
                        let wt = tag & 7;
                        if field == 3 && wt == 2 {
                            let plen = decode_varint(tm, &mut tpos)? as usize;
                            let pinfo = tm.get(tpos..tpos + plen)?;
                            tpos += plen;
                            let (sz, in_same) = parse_payload_info(pinfo)?;
                            if in_same {
                                let slice = pkt.get(pos..pos + sz)?;
                                pos += sz;
                                reply_payload = Some(slice.to_vec());
                            } else {
                                let mut sep = read_pipe_message(handle, event)?;
                                if sep.len() > sz {
                                    // Separate packets may carry a 4-byte LE size prefix.
                                    if sep.len() == sz + 4 {
                                        sep.drain(0..4);
                                    } else {
                                        sep.truncate(sz);
                                    }
                                }
                                reply_payload = Some(sep);
                            }
                        } else if field == 5 && wt == 2 {
                            skip_proto_field(tm, &mut tpos, wt)?;
                            done = true;
                        } else {
                            skip_proto_field(tm, &mut tpos, wt)?;
                        }
                    }
                }
                if done || reply_payload.is_some() {
                    break;
                }
            }
            reply_payload
        })();

        unsafe {
            CloseHandle(event);
            CloseHandle(handle);
        }
        result
    }

    pub fn sample() -> Option<f32> {
        // Fast path: poll only the cached CPU sensor id.
        let cached = CACHED_SENSOR_ID
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(id) = cached {
            let req = encode_read_sensor_values_req(&id);
            if let Some(payload) = call_rpc("/SensorsRPC/ReadSensorValues", &req) {
                let sensors = parse_fancontrol_sensors_reply(&payload);
                if let Some(val) = sensors.first().and_then(|s| s.value) {
                    let v = val as f64;
                    if valid_temp_c(v) {
                        return Some(round_tenth(v));
                    }
                }
            }
            // Cached id went stale or FanControl restarted — clear and re-discover below.
            *CACHED_SENSOR_ID.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }

        let payload = call_rpc("/SensorsRPC/GetAllSensors", &[])?;
        let sensors = parse_fancontrol_sensors_reply(&payload);
        let (id, temp_c) = select_fancontrol_cpu_temp(&sensors)?;
        *CACHED_SENSOR_ID.lock().unwrap_or_else(|p| p.into_inner()) = Some(id);
        Some(temp_c)
    }
}

#[cfg(windows)]
fn sample_fancontrol_cpu_temp() -> Option<f32> {
    fancontrol_ipc::sample()
}

#[cfg(windows)]
enum PdhThermalState {
    Uninit,
    Ready(PdhThermalSampler),
    Unavailable,
}

#[cfg(windows)]
impl PdhThermalState {
    fn sample(&mut self) -> Option<f32> {
        if matches!(self, Self::Uninit) {
            match PdhThermalSampler::new() {
                Ok(s) => *self = Self::Ready(s),
                Err(e) => {
                    log::debug!("PDH thermal zone sampler unavailable: {e}");
                    *self = Self::Unavailable;
                }
            }
        }
        match self {
            Self::Ready(s) => s.sample(),
            Self::Uninit | Self::Unavailable => None,
        }
    }
}

#[cfg(windows)]
struct PdhThermalSampler {
    query: windows_sys::Win32::System::Performance::PDH_HQUERY,
    counter: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
}

#[cfg(windows)]
unsafe impl Send for PdhThermalSampler {}

#[cfg(windows)]
impl PdhThermalSampler {
    fn new() -> Result<Self, String> {
        use std::ptr;
        use windows_sys::Win32::System::Performance::{
            PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW,
        };

        let mut query = ptr::null_mut();
        let st = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) };
        if st != 0 {
            return Err(format!("PdhOpenQueryW failed ({st})"));
        }
        let path = to_wide_null(r"\Thermal Zone Information(*)\Temperature");
        let mut counter = ptr::null_mut();
        let st = unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) };
        if st != 0 {
            unsafe {
                let _ = PdhCloseQuery(query);
            }
            return Err(format!("PdhAddEnglishCounterW thermal failed ({st})"));
        }
        let st = unsafe { PdhCollectQueryData(query) };
        if st != 0 {
            unsafe {
                let _ = PdhCloseQuery(query);
            }
            return Err(format!("PdhCollectQueryData thermal failed ({st})"));
        }
        Ok(Self { query, counter })
    }

    fn sample(&mut self) -> Option<f32> {
        use std::ptr;
        use windows_sys::Win32::System::Performance::{
            PdhCollectQueryData, PdhGetFormattedCounterArrayW, PDH_CSTATUS_NEW_DATA,
            PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
        };

        let st = unsafe { PdhCollectQueryData(self.query) };
        if st != 0 {
            return None;
        }
        let mut buf_size = 0u32;
        let mut item_count = 0u32;
        let st = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                ptr::null_mut(),
            )
        };
        if st != PDH_MORE_DATA || buf_size == 0 || item_count == 0 {
            return None;
        }

        // Allocate aligned buffer sized in u64 words so PDH_FMT_COUNTERVALUE_ITEM_W is aligned.
        let words = (buf_size as usize).div_ceil(std::mem::size_of::<u64>());
        let mut raw_buf = vec![0u64; words];
        let items_ptr = raw_buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        let st = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                items_ptr,
            )
        };
        if st != 0 {
            return None;
        }

        let items = unsafe { std::slice::from_raw_parts(items_ptr, item_count as usize) };
        let mut best_cpu_zone: Option<f64> = None;
        let mut best_any_zone: Option<f64> = None;

        for item in items {
            let status = item.FmtValue.CStatus;
            if status != PDH_CSTATUS_VALID_DATA && status != PDH_CSTATUS_NEW_DATA {
                continue;
            }
            let raw_k = unsafe { item.FmtValue.Anonymous.doubleValue };
            let Some(temp_c) = kelvin_to_celsius(raw_k) else {
                continue;
            };
            best_any_zone = Some(best_any_zone.map_or(temp_c, |cur| cur.max(temp_c)));
            if !item.szName.is_null() {
                let name = wide_ptr_to_string(item.szName).to_ascii_lowercase();
                if name.contains("cpu") || name.contains("tz0") || name.contains("thm") {
                    best_cpu_zone = Some(best_cpu_zone.map_or(temp_c, |cur| cur.max(temp_c)));
                }
            }
        }

        best_cpu_zone.or(best_any_zone).map(round_tenth)
    }
}

#[cfg(windows)]
fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 256 {
        let ch = unsafe { *ptr.add(len) };
        if ch == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
}

#[cfg(windows)]
impl Drop for PdhThermalSampler {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Performance::PdhCloseQuery;
        if !self.query.is_null() {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_cstr(dst: &mut [u8], s: &str) {
        let bytes = s.as_bytes();
        let n = bytes.len().min(dst.len().saturating_sub(1));
        dst[..n].copy_from_slice(&bytes[..n]);
        dst[n] = 0;
    }

    fn build_hwinfo_blob(
        sensors: &[&str],
        readings: &[(u32, u32, &str, &str, f64)],
    ) -> Vec<u8> {
        const HEADER_SZ: usize = 44;
        const SENSOR_SZ: usize = 264;
        const READING_SZ: usize = 316;
        let sensor_off = HEADER_SZ;
        let reading_off = sensor_off + sensors.len() * SENSOR_SZ;
        let total = reading_off + readings.len() * READING_SZ;
        let mut buf = vec![0u8; total];

        buf[0..4].copy_from_slice(b"HWiS");
        buf[20..24].copy_from_slice(&(sensor_off as u32).to_le_bytes());
        buf[24..28].copy_from_slice(&(SENSOR_SZ as u32).to_le_bytes());
        buf[28..32].copy_from_slice(&(sensors.len() as u32).to_le_bytes());
        buf[32..36].copy_from_slice(&(reading_off as u32).to_le_bytes());
        buf[36..40].copy_from_slice(&(READING_SZ as u32).to_le_bytes());
        buf[40..44].copy_from_slice(&(readings.len() as u32).to_le_bytes());

        for (i, name) in sensors.iter().enumerate() {
            let base = sensor_off + i * SENSOR_SZ;
            write_cstr(&mut buf[base + 8..base + 136], name);
        }
        for (i, &(t_reading, sensor_idx, label, unit, val)) in readings.iter().enumerate() {
            let base = reading_off + i * READING_SZ;
            buf[base..base + 4].copy_from_slice(&t_reading.to_le_bytes());
            buf[base + 4..base + 8].copy_from_slice(&sensor_idx.to_le_bytes());
            write_cstr(&mut buf[base + 12..base + 140], label);
            write_cstr(&mut buf[base + 268..base + 284], unit);
            buf[base + 284..base + 292].copy_from_slice(&val.to_le_bytes());
        }
        buf
    }

    #[test]
    fn hwinfo_prefers_cpu_tctl_over_gpu_and_nvme_temps() {
        let blob = build_hwinfo_blob(
            &[
                "GPU [#0]: NVIDIA RTX PRO 6000",
                "CPU [#0]: AMD Ryzen 9 9950X3D: Enhanced",
                "Drive: NVMe SSD",
            ],
            &[
                (1, 0, "GPU Temperature", "C", 45.0),
                (1, 2, "Drive Temperature", "C", 38.0),
                (1, 1, "CPU (Tctl/Tdie)", "C", 64.37),
                (1, 1, "CPU CCD1 (Tdie)", "C", 59.1),
            ],
        );
        assert_eq!(parse_hwinfo_cpu_temp(&blob), Some(64.4));
    }

    #[test]
    fn hwinfo_converts_fahrenheit_and_ignores_dead_signature() {
        let mut blob = build_hwinfo_blob(
            &["CPU [#0]: Intel Core i9-14900K"],
            &[(1, 0, "CPU Package", "F", 158.0)], // 158 F == 70.0 C
        );
        assert_eq!(parse_hwinfo_cpu_temp(&blob), Some(70.0));

        blob[0..4].copy_from_slice(b"DEAD");
        assert_eq!(parse_hwinfo_cpu_temp(&blob), None);
    }

    #[test]
    fn coretemp_reads_max_core_and_handles_delta_and_fahrenheit() {
        let mut buf = vec![0u8; 2688];
        buf[1024..1028].copy_from_slice(&100u32.to_le_bytes()); // TjMax = 100
        buf[1536..1540].copy_from_slice(&3u32.to_le_bytes()); // 3 cores
        buf[1544..1548].copy_from_slice(&52.0f32.to_le_bytes());
        buf[1548..1552].copy_from_slice(&61.4f32.to_le_bytes());
        buf[1552..1556].copy_from_slice(&58.0f32.to_le_bytes());
        assert_eq!(parse_coretemp_cpu_temp(&buf), Some(61.4));

        // Delta-to-TjMax mode: TjMax=100, deltas 40 / 28 / 35 -> hottest core = 72.0 C
        buf[2685] = 1;
        buf[1544..1548].copy_from_slice(&40.0f32.to_le_bytes());
        buf[1548..1552].copy_from_slice(&28.0f32.to_le_bytes());
        buf[1552..1556].copy_from_slice(&35.0f32.to_le_bytes());
        assert_eq!(parse_coretemp_cpu_temp(&buf), Some(72.0));

        // Direct Fahrenheit mode: 149 F -> 65.0 C
        buf[2685] = 0;
        buf[2684] = 1;
        buf[1536..1540].copy_from_slice(&1u32.to_le_bytes());
        buf[1544..1548].copy_from_slice(&149.0f32.to_le_bytes());
        assert_eq!(parse_coretemp_cpu_temp(&buf), Some(65.0));
    }

    #[test]
    fn kelvin_conversion_handles_pdh_and_acpi_tenths_and_rejects_nonsense() {
        assert!((kelvin_to_celsius(323.15).unwrap() - 50.0).abs() < 0.01);
        assert!((kelvin_to_celsius(3231.5).unwrap() - 50.0).abs() < 0.01);
        assert_eq!(kelvin_to_celsius(0.0), None);
        assert_eq!(kelvin_to_celsius(200.0), None); // -73 C rejected
        assert_eq!(kelvin_to_celsius(500.0), None); // 226 C rejected
    }

    #[test]
    fn afterburner_and_aida64_parsers_extract_cpu_temp() {
        let mut mahm = vec![0u8; 32 + 1324 * 2];
        mahm[0..4].copy_from_slice(&0x4D41_484Du32.to_le_bytes());
        mahm[8..12].copy_from_slice(&32u32.to_le_bytes());
        mahm[12..16].copy_from_slice(&2u32.to_le_bytes());
        mahm[16..20].copy_from_slice(&1324u32.to_le_bytes());
        write_cstr(&mut mahm[32..32 + 260], "GPU temperature");
        write_cstr(&mut mahm[32 + 260..32 + 520], "C");
        mahm[32 + 0x514..32 + 0x518].copy_from_slice(&44.0f32.to_le_bytes());
        let e2 = 32 + 1324;
        write_cstr(&mut mahm[e2..e2 + 260], "CPU temperature");
        write_cstr(&mut mahm[e2 + 260..e2 + 520], "C");
        mahm[e2 + 0x514..e2 + 0x518].copy_from_slice(&67.8f32.to_le_bytes());
        assert_eq!(parse_afterburner_cpu_temp(&mahm), Some(67.8));

        let xml = b"<temp><id>TGPU1</id><label>GPU</label><value>41</value></temp><temp><id>TCPUPKG</id><label>CPU Package</label><value>62.5</value></temp>\0";
        assert_eq!(parse_aida64_cpu_temp(xml), Some(62.5));
    }

    #[test]
    fn fancontrol_wire_packet_matches_grpc_namedpipes_and_selects_tctl_tdie() {
        let pkt = build_fancontrol_request_packet("/SensorsRPC/GetAllSensors", &[]);
        // Exact 38-byte packet serialized by GrpcDotNetNamedPipes.WriteTransaction
        assert_eq!(
            pkt,
            vec![
                0x1D, 0x0A, 0x1B, 0x0A, 0x19, b'/', b'S', b'e', b'n', b's', b'o', b'r', b's',
                b'R', b'P', b'C', b'/', b'G', b'e', b't', b'A', b'l', b'l', b'S', b'e', b'n',
                b's', b'o', b'r', b's', 0x04, 0x1A, 0x02, 0x10, 0x01, 0x02, 0x20, 0x02,
            ]
        );

        let sensors = vec![
            FanControlSensor {
                id: "/gpu-nvidia/0/temperature/0".into(),
                sensor_type: 3,
                name: "GPU Core".into(),
                origin: "NVIDIA RTX PRO 6000".into(),
                value: Some(32.0),
            },
            FanControlSensor {
                id: "/amdcpu/0/temperature/2".into(),
                sensor_type: 3,
                name: "Core (Tctl/Tdie)".into(),
                origin: "AMD Ryzen 9 9950X3D".into(),
                value: Some(58.4),
            },
            FanControlSensor {
                id: "/amdcpu/0/temperature/3".into(),
                sensor_type: 3,
                name: "CCD1 (Tdie)".into(),
                origin: "AMD Ryzen 9 9950X3D".into(),
                value: Some(52.1),
            },
        ];
        let picked = select_fancontrol_cpu_temp(&sensors).unwrap();
        assert_eq!(picked.0, "/amdcpu/0/temperature/2");
        assert_eq!(picked.1, 58.4);
    }
}
