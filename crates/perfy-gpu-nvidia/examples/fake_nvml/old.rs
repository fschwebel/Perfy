//! Test-only stand-in for `nvml.dll` of an older driver: only the unversioned symbols (`nvmlInit`,
//! `nvmlDeviceGetCount`, `nvmlDeviceGetHandleByIndex`, `nvmlDeviceGetFanSpeed`, the deprecated
//! `nvmlDeviceGetCurrentClocksThrottleReasons`), no `_v2`/`_v3` symbol, no PCI info, no clock, PCIe, energy or
//! performance-state call. Behaviour and script format in `common.rs`. Built as `perfy_fake_nvml_old.dll`; tests
//! only.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "common.rs"]
mod common;

use common::{Memory, Utilization};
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
pub unsafe extern "C" fn nvmlDeviceGetCount(out: *mut c_uint) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::count(out) }
}

/// # Safety
/// NVML contract: `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvmlDeviceGetHandleByIndex(i: c_uint, out: *mut *mut c_void) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::handle(i, out) }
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
pub unsafe extern "C" fn nvmlDeviceGetCurrentClocksThrottleReasons(
    d: *mut c_void,
    out: *mut c_ulonglong,
) -> c_int {
    // SAFETY: forwarded from the caller.
    unsafe { common::u64_field(d, "reasons", out) }
}
