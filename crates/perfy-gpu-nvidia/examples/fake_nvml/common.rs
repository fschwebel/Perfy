//! The behaviour of the fake `nvml.dll` (test-only, std only, no NVIDIA code or header): the NVML calls Perfy makes,
//! answered from a script the test hands over through the control export `perfy_fake_nvml_script`.
//!
//! Script: one `key = value` per line, `#` starts a comment. Global keys: `init` (the code `nvmlInit` returns,
//! default 0), `devices` (default 1), `count` (overrides the device count call: a number or `!code`), `driver`,
//! `nvml` (version texts). Per device N: `dN.name`, `dN.pci` (`domain:bus:device.function`), `dN.pci_id` (hex),
//! `dN.temp`, `dN.power_mw`, `dN.energy_mj`, `dN.clock_graphics`, `dN.clock_mem`, `dN.fans`, `dN.fanK` (per fan),
//! `dN.fan` (the unversioned call), `dN.mem_total`, `dN.mem_used`, `dN.util_gpu`, `dN.util_mem`, `dN.pstate`,
//! `dN.reasons`, `dN.pcie_gen`, `dN.pcie_width`, `dN.pcie_tx`, `dN.pcie_rx`, `dN.pcie_gen_max`, `dN.pcie_width_max`.
//! A value `!code` makes the call return
//! that NVML code; a missing key returns NOT_SUPPORTED (3). Every call before a successful init returns
//! UNINITIALIZED (1). Each loaded copy of the DLL has its own state, so tests load their own copy.

#![allow(clippy::missing_safety_doc, dead_code)]

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_ulonglong, c_void};
use std::sync::Mutex;

pub const SUCCESS: c_int = 0;
pub const UNINITIALIZED: c_int = 1;
pub const INVALID_ARGUMENT: c_int = 2;
pub const NOT_SUPPORTED: c_int = 3;
pub const INSUFFICIENT_SIZE: c_int = 7;

#[derive(Default)]
struct State {
    keys: HashMap<String, String>,
    initialised: u32,
    inits: u32,
    shutdowns: u32,
    field_reads: u32,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(guard.get_or_insert_with(State::default))
}

/// Replaces the script.
pub fn set_script(text: &str) {
    let keys = text
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default())
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    with(|s| s.keys = keys);
}

/// Counters: 0 successful inits, 1 shutdowns, 2 live initialisations, 3 device field reads.
pub fn counter(which: u32) -> u32 {
    with(|s| match which {
        0 => s.inits,
        1 => s.shutdowns,
        2 => s.initialised,
        3 => s.field_reads,
        _ => u32::MAX,
    })
}

/// The script value of `key`: `Ok(text)`, `Err(code)` for `!code`, NOT_SUPPORTED when missing.
fn value(key: &str) -> Result<String, c_int> {
    with(|s| {
        if s.initialised == 0 {
            return Err(UNINITIALIZED);
        }
        match s.keys.get(key) {
            None => Err(NOT_SUPPORTED),
            Some(v) => match v.strip_prefix('!') {
                Some(code) => Err(code.trim().parse().unwrap_or(999)),
                None => Ok(v.clone()),
            },
        }
    })
}

fn number(key: &str) -> Result<u64, c_int> {
    let v = value(key)?;
    let parsed = match v.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => v.parse(),
    };
    parsed.map_err(|_| 999)
}

fn devices() -> u32 {
    with(|s| {
        s.keys
            .get("devices")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1)
    })
}

/// The device index of a handle (handles are index + 1).
fn index(device: *mut c_void) -> Result<u32, c_int> {
    let i = (device as usize).checked_sub(1).ok_or(INVALID_ARGUMENT)?;
    let i = u32::try_from(i).map_err(|_| INVALID_ARGUMENT)?;
    if i < devices() {
        Ok(i)
    } else {
        Err(INVALID_ARGUMENT)
    }
}

fn device_number(device: *mut c_void, field: &str) -> Result<u64, c_int> {
    with(|s| s.field_reads = s.field_reads.saturating_add(1));
    let i = index(device)?;
    number(&format!("d{i}.{field}"))
}

/// Writes `v` to `out`.
///
/// # Safety
/// `out` is null or valid for a write of `T`.
unsafe fn put<T>(out: *mut T, v: Result<T, c_int>) -> c_int {
    if out.is_null() {
        return INVALID_ARGUMENT;
    }
    match v {
        Ok(v) => {
            // SAFETY: `out` is non-null and valid for a write of `T` (the caller's contract).
            unsafe { out.write(v) };
            SUCCESS
        }
        Err(code) => code,
    }
}

/// Writes `text` NUL-terminated to `buf` of `len` bytes.
///
/// # Safety
/// `buf` is null or valid for `len` byte writes.
unsafe fn put_text(buf: *mut c_char, len: c_uint, text: Result<String, c_int>) -> c_int {
    let text = match text {
        Ok(t) => t,
        Err(code) => return code,
    };
    if buf.is_null() {
        return INVALID_ARGUMENT;
    }
    let bytes = text.as_bytes();
    if bytes.len() >= len as usize {
        return INSUFFICIENT_SIZE;
    }
    for (i, b) in bytes.iter().chain(std::iter::once(&0)).enumerate() {
        // SAFETY: `i <= bytes.len() < len`, so the offset stays in the caller's buffer.
        let slot = unsafe { buf.add(i) };
        // SAFETY: `slot` lies in the caller's buffer, valid for byte writes.
        unsafe { slot.write(b.cast_signed()) };
    }
    SUCCESS
}

fn narrow(v: Result<u64, c_int>) -> Result<c_uint, c_int> {
    v.and_then(|v| c_uint::try_from(v).map_err(|_| 999))
}

pub fn init() -> c_int {
    with(|s| {
        let code = s
            .keys
            .get("init")
            .and_then(|v| v.parse().ok())
            .unwrap_or(SUCCESS);
        if code == SUCCESS {
            s.initialised += 1;
            s.inits += 1;
        }
        code
    })
}

pub fn shutdown() -> c_int {
    with(|s| {
        if s.initialised == 0 {
            return UNINITIALIZED;
        }
        s.initialised -= 1;
        s.shutdowns += 1;
        SUCCESS
    })
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn count(out: *mut c_uint) -> c_int {
    let v = match value("count") {
        Err(NOT_SUPPORTED) => Ok(devices()),
        Err(code) => Err(code),
        Ok(v) => v.parse().map_err(|_| 999),
    };
    // SAFETY: forwarded from the caller.
    unsafe { put(out, v) }
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn handle(i: c_uint, out: *mut *mut c_void) -> c_int {
    let v = match value("devices") {
        Err(UNINITIALIZED) => Err(UNINITIALIZED),
        _ if i < devices() => Ok((i as usize + 1) as *mut c_void),
        _ => Err(INVALID_ARGUMENT),
    };
    // SAFETY: forwarded from the caller.
    unsafe { put(out, v) }
}

/// # Safety
/// `buf` is null or valid for `len` bytes.
pub unsafe fn system_text(key: &str, default: &str, buf: *mut c_char, len: c_uint) -> c_int {
    let v = match value(key) {
        Err(NOT_SUPPORTED) => Ok(default.to_owned()),
        other => other,
    };
    // SAFETY: forwarded from the caller.
    unsafe { put_text(buf, len, v) }
}

/// # Safety
/// `buf` is null or valid for `len` bytes.
pub unsafe fn name(device: *mut c_void, buf: *mut c_char, len: c_uint) -> c_int {
    let v = index(device).and_then(|i| match value(&format!("d{i}.name")) {
        Err(NOT_SUPPORTED) => Ok(format!("Fake GPU {i}")),
        other => other,
    });
    // SAFETY: forwarded from the caller.
    unsafe { put_text(buf, len, v) }
}

/// The layout of `nvmlPciInfo_t` (perfy-gpu-nvidia `ffi::PciInfo`, from the public documentation).
#[repr(C)]
pub struct PciInfo {
    bus_id_legacy: [c_char; 16],
    domain: c_uint,
    bus: c_uint,
    device: c_uint,
    pci_device_id: c_uint,
    pci_sub_system_id: c_uint,
    bus_id: [c_char; 32],
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn pci(device: *mut c_void, out: *mut PciInfo) -> c_int {
    let v = index(device).and_then(|i| {
        let text = value(&format!("d{i}.pci"))?;
        let id = number(&format!("d{i}.pci_id")).unwrap_or(0x2786_10DE);
        let (rest, function) = text.rsplit_once('.').ok_or(999)?;
        let mut parts = rest.split(':').map(|p| u32::from_str_radix(p, 16));
        let (Some(Ok(domain)), Some(Ok(bus)), Some(Ok(dev))) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err(999);
        };
        let long = format!("{domain:08X}:{bus:02X}:{dev:02X}.{function}");
        let short = format!("{domain:04X}:{bus:02X}:{dev:02X}.{function}");
        let mut info = PciInfo {
            bus_id_legacy: [0; 16],
            domain,
            bus,
            device: dev,
            pci_device_id: c_uint::try_from(id).map_err(|_| 999)?,
            pci_sub_system_id: 0,
            bus_id: [0; 32],
        };
        for (slot, b) in info.bus_id.iter_mut().zip(long.bytes()) {
            *slot = b.cast_signed();
        }
        for (slot, b) in info.bus_id_legacy.iter_mut().zip(short.bytes()) {
            *slot = b.cast_signed();
        }
        Ok(info)
    });
    // SAFETY: forwarded from the caller.
    unsafe { put(out, v) }
}

/// A device value of `field` as `unsigned int`.
///
/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn u32_field(device: *mut c_void, field: &str, out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { put(out, narrow(device_number(device, field))) }
}

/// A device value of `field` as `unsigned long long`.
///
/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn u64_field(device: *mut c_void, field: &str, out: *mut c_ulonglong) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { put(out, device_number(device, field)) }
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn temperature(device: *mut c_void, sensor: c_int, out: *mut c_uint) -> c_int {
    if sensor != 0 {
        return INVALID_ARGUMENT;
    }
    // SAFETY: forwarded from the caller.
    unsafe { u32_field(device, "temp", out) }
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn clock(device: *mut c_void, kind: c_int, out: *mut c_uint) -> c_int {
    let field = match kind {
        0 => "clock_graphics",
        2 => "clock_mem",
        _ => return NOT_SUPPORTED,
    };
    // SAFETY: forwarded from the caller.
    unsafe { u32_field(device, field, out) }
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn fan_v2(device: *mut c_void, fan: c_uint, out: *mut c_uint) -> c_int {
    let fans = device_number(device, "fans").unwrap_or(0);
    if u64::from(fan) >= fans {
        return INVALID_ARGUMENT;
    }
    // SAFETY: forwarded from the caller.
    unsafe { u32_field(device, &format!("fan{fan}"), out) }
}

/// The layout of `nvmlMemory_t`.
#[repr(C)]
pub struct Memory {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn memory(device: *mut c_void, out: *mut Memory) -> c_int {
    let v = device_number(device, "mem_total").and_then(|total| {
        let used = device_number(device, "mem_used")?;
        Ok(Memory {
            total,
            free: total.saturating_sub(used),
            used,
        })
    });
    // SAFETY: forwarded from the caller.
    unsafe { put(out, v) }
}

/// The layout of `nvmlUtilization_t`.
#[repr(C)]
pub struct Utilization {
    gpu: c_uint,
    memory: c_uint,
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn utilization(device: *mut c_void, out: *mut Utilization) -> c_int {
    let v = narrow(device_number(device, "util_gpu")).and_then(|gpu| {
        Ok(Utilization {
            gpu,
            memory: narrow(device_number(device, "util_mem"))?,
        })
    });
    // SAFETY: forwarded from the caller.
    unsafe { put(out, v) }
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn pstate(device: *mut c_void, out: *mut c_int) -> c_int {
    let v = device_number(device, "pstate").and_then(|p| c_int::try_from(p).map_err(|_| 999));
    // SAFETY: forwarded from the caller.
    unsafe { put(out, v) }
}

/// # Safety
/// `out` is null or a valid pointer.
pub unsafe fn pcie_throughput(device: *mut c_void, counter: c_int, out: *mut c_uint) -> c_int {
    let field = match counter {
        0 => "pcie_tx",
        1 => "pcie_rx",
        _ => return INVALID_ARGUMENT,
    };
    // `pcie_delay_ms`: the call waits like a counter window would.
    let delay = with(|s| {
        s.keys
            .get("pcie_delay_ms")
            .and_then(|v| v.parse::<u64>().ok())
    });
    if let Some(ms) = delay {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    // SAFETY: forwarded from the caller.
    unsafe { u32_field(device, field, out) }
}
