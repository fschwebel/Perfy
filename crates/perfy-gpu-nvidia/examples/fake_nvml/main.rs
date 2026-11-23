//! Test-only stand-in for `nvml.dll` of a current driver (every symbol Perfy resolves, versioned names included);
//! behaviour and script format in `common.rs`. Built as `perfy_fake_nvml.dll`; loaded only by perfy-gpu-nvidia's
//! unit tests through `perfy_win::vendor::load_test_dll`, never shipped.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "common.rs"]
mod common;

use common::{Memory, PciInfo, Utilization};
use std::ffi::{c_char, c_int, c_uint, c_ulonglong, c_void};

/// Control export: replaces the script with the `len` UTF-8 bytes at `text`; 0 on success.
///
/// # Safety
/// `text` is valid for `len` byte reads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn perfy_fake_nvml_script(text: *const u8, len: usize) -> c_int {
    if text.is_null() {
        return common::INVALID_ARGUMENT;
    }
    // SAFETY: `text` is non-null and valid for `len` byte reads (the caller's contract).
    let bytes = unsafe { std::slice::from_raw_parts(text, len) };
    match std::str::from_utf8(bytes) {
        Ok(s) => {
            common::set_script(s);
            common::SUCCESS
        }
        Err(_) => common::INVALID_ARGUMENT,
    }
}

/// Control export: 0 successful inits, 1 shutdowns, 2 live initialisations, 3 device field reads.
#[unsafe(no_mangle)]
pub extern "C" fn perfy_fake_nvml_counter(which: c_uint) -> c_uint {
    common::counter(which)
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlInit_v2() -> c_int {
    common::init()
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlInit() -> c_int {
    common::init()
}

#[unsafe(no_mangle)]
pub extern "C" fn nvmlShutdown() -> c_int {
    common::shutdown()
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetCount_v2(out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::count(out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetHandleByIndex_v2(i: c_uint, out: *mut *mut c_void) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::handle(i, out) }
}

/// # Safety
/// NVML contract: `buf` is null or valid for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlSystemGetDriverVersion(buf: *mut c_char, len: c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::system_text("driver", "999.99", buf, len) }
}

/// # Safety
/// NVML contract: `buf` is null or valid for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlSystemGetNVMLVersion(buf: *mut c_char, len: c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::system_text("nvml", "99.999.99", buf, len) }
}

/// # Safety
/// NVML contract: `buf` is null or valid for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetName(d: *mut c_void, buf: *mut c_char, len: c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::name(d, buf, len) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetPciInfo_v3(d: *mut c_void, out: *mut PciInfo) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::pci(d, out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetTemperature(
    d: *mut c_void,
    s: c_int,
    out: *mut c_uint,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::temperature(d, s, out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetPowerUsage(d: *mut c_void, out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u32_field(d, "power_mw", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetTotalEnergyConsumption(
    d: *mut c_void,
    out: *mut c_ulonglong,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u64_field(d, "energy_mj", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetClockInfo(
    d: *mut c_void,
    k: c_int,
    out: *mut c_uint,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::clock(d, k, out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetNumFans(d: *mut c_void, out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u32_field(d, "fans", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetFanSpeed_v2(
    d: *mut c_void,
    fan: c_uint,
    out: *mut c_uint,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::fan_v2(d, fan, out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetFanSpeed(d: *mut c_void, out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u32_field(d, "fan", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetMemoryInfo(d: *mut c_void, out: *mut Memory) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::memory(d, out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetUtilizationRates(
    d: *mut c_void,
    out: *mut Utilization,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::utilization(d, out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetPerformanceState(d: *mut c_void, out: *mut c_int) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::pstate(d, out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetCurrentClocksEventReasons(
    d: *mut c_void,
    out: *mut c_ulonglong,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u64_field(d, "reasons", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetCurrPcieLinkGeneration(
    d: *mut c_void,
    out: *mut c_uint,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u32_field(d, "pcie_gen", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetCurrPcieLinkWidth(d: *mut c_void, out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u32_field(d, "pcie_width", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetMaxPcieLinkGeneration(
    d: *mut c_void,
    out: *mut c_uint,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u32_field(d, "pcie_gen_max", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetMaxPcieLinkWidth(d: *mut c_void, out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u32_field(d, "pcie_width_max", out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetPcieThroughput(
    d: *mut c_void,
    c: c_int,
    out: *mut c_uint,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::pcie_throughput(d, c, out) }
}
