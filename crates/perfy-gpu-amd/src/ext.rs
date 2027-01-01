//! Vtables of the metric interfaces that `amd-adlx` does not declare: `IADLXGPUMetrics1`, `2`, `3` and
//! `IADLXGPUMetricsSupport1`, `2`, `3` (ADLX 1.3 to 1.5, `docs/design/sensors.md` section 5.4).
//!
//! Each one extends the previous interface by appending methods, so its vtable is the `amd-adlx` vtable of
//! the base interface followed by the added slots. Only the method order and C signatures are written
//! here (no header text); they were checked against the ADLX SDK headers of the pinned `amd-adlx` commit
//! during the M4a.0 audit. They are kept as facts about an interface that a program needs to call it, not as a
//! copy of AMD's files (DEC-263, which also says when they are removed).
//!
//! An extended vtable is used only for an object that `QueryInterface` returned for that exact interface
//! name, never by assuming that a base object carries the longer vtable.

#![allow(non_snake_case)]

use amd_adlx::{
    ADLX_RESULT, IADLXGPUMetricsSupportVtbl, IADLXGPUMetricsVtbl, adlx_bool, adlx_double, adlx_int,
};
use std::ffi::c_void;

/// A getter slot of a metrics object: `ADLX_RESULT (*)(IADLXGPUMetricsN* pThis, T* data)`.
pub type Get<T> = unsafe extern "system" fn(this: *mut c_void, data: *mut T) -> ADLX_RESULT;
/// `ADLX_RESULT (*)(IADLXGPUMetricsSupportN* pThis, adlx_bool* supported)`.
pub type IsSupported =
    unsafe extern "system" fn(this: *mut c_void, supported: *mut adlx_bool) -> ADLX_RESULT;
/// `ADLX_RESULT (*)(IADLXGPUMetricsSupportN* pThis, adlx_int* minValue, adlx_int* maxValue)`.
pub type Range = unsafe extern "system" fn(
    this: *mut c_void,
    min: *mut adlx_int,
    max: *mut adlx_int,
) -> ADLX_RESULT;

/// Slots added by `IADLXGPUMetrics1` (ADLX 1.3).
#[repr(C)]
pub struct MetricsAdded1 {
    pub GPUMemoryTemperature: Get<adlx_double>,
    pub NPUFrequency: Get<adlx_int>,
    pub NPUActivityLevel: Get<adlx_int>,
}

/// Slot added by `IADLXGPUMetrics2` (ADLX 1.4).
#[repr(C)]
pub struct MetricsAdded2 {
    pub GPUSharedMemory: Get<adlx_int>,
}

/// Slot added by `IADLXGPUMetrics3` (ADLX 1.5).
#[repr(C)]
pub struct MetricsAdded3 {
    pub GPUFanDuty: Get<adlx_int>,
}

#[repr(C)]
pub struct Metrics1Vtbl {
    pub base: IADLXGPUMetricsVtbl,
    pub added1: MetricsAdded1,
}

#[repr(C)]
pub struct Metrics2Vtbl {
    pub base: IADLXGPUMetricsVtbl,
    pub added1: MetricsAdded1,
    pub added2: MetricsAdded2,
}

#[repr(C)]
pub struct Metrics3Vtbl {
    pub base: IADLXGPUMetricsVtbl,
    pub added1: MetricsAdded1,
    pub added2: MetricsAdded2,
    pub added3: MetricsAdded3,
}

/// Slots added by `IADLXGPUMetricsSupport1` (ADLX 1.3).
#[repr(C)]
pub struct SupportAdded1 {
    pub IsSupportedGPUMemoryTemperature: IsSupported,
    pub GetGPUMemoryTemperatureRange: Range,
    pub IsSupportedNPUFrequency: IsSupported,
    pub GetNPUFrequencyRange: Range,
    pub IsSupportedNPUActivityLevel: IsSupported,
    pub GetNPUActivityLevelRange: Range,
}

/// Slots added by `IADLXGPUMetricsSupport2` (ADLX 1.4).
#[repr(C)]
pub struct SupportAdded2 {
    pub IsSupportedGPUSharedMemory: IsSupported,
    pub GetGPUSharedMemoryRange: Range,
}

/// Slots added by `IADLXGPUMetricsSupport3` (ADLX 1.5).
#[repr(C)]
pub struct SupportAdded3 {
    pub IsSupportedGPUFanDuty: IsSupported,
    pub GetGPUFanDutyRange: Range,
}

#[repr(C)]
pub struct Support1Vtbl {
    pub base: IADLXGPUMetricsSupportVtbl,
    pub added1: SupportAdded1,
}

#[repr(C)]
pub struct Support2Vtbl {
    pub base: IADLXGPUMetricsSupportVtbl,
    pub added1: SupportAdded1,
    pub added2: SupportAdded2,
}

#[repr(C)]
pub struct Support3Vtbl {
    pub base: IADLXGPUMetricsSupportVtbl,
    pub added1: SupportAdded1,
    pub added2: SupportAdded2,
    pub added3: SupportAdded3,
}

/// An ADLX object: its first and only field is the vtable pointer.
#[repr(C)]
pub struct Object<V> {
    pub vtbl: *const V,
}

const SLOT: usize = size_of::<usize>();

// Slot counts of the C vtables (3 IADLXInterface slots included).
const _: () = assert!(size_of::<IADLXGPUMetricsVtbl>() == 15 * SLOT);
const _: () = assert!(size_of::<Metrics1Vtbl>() == 18 * SLOT);
const _: () = assert!(size_of::<Metrics2Vtbl>() == 19 * SLOT);
const _: () = assert!(size_of::<Metrics3Vtbl>() == 20 * SLOT);
const _: () = assert!(size_of::<IADLXGPUMetricsSupportVtbl>() == 25 * SLOT);
const _: () = assert!(size_of::<Support1Vtbl>() == 31 * SLOT);
const _: () = assert!(size_of::<Support2Vtbl>() == 33 * SLOT);
const _: () = assert!(size_of::<Support3Vtbl>() == 35 * SLOT);
const _: () = assert!(std::mem::offset_of!(Metrics3Vtbl, added3) == 19 * SLOT);
const _: () = assert!(std::mem::offset_of!(Support3Vtbl, added3) == 33 * SLOT);
