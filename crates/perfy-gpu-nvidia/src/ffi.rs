//! The NVML declarations Perfy uses and their safe wrappers (CP.1, DEC-122 C-D1).
//!
//! Provenance (C-D1): every declaration below is written by hand from NVIDIA's public NVML API Reference
//! (`docs.nvidia.com/deploy/nvml-api/latest/`, last updated 2026-09-09): the function signatures from the groups
//! "Initialization and Cleanup", "System Queries" and "Device Queries", the structures from their pages
//! (`nvmlPciInfo_t`, `nvmlMemory_t`, `nvmlUtilization_t`), `nvmlDevice_t` (an opaque pointer, "Device Structs").
//! Numeric values the current pages do not print (enumerators, buffer sizes, clock-event bits) are from the archived
//! R535 reference of the same documentation (`docs.nvidia.com/deploy/archive/R535/nvml-api/`). No text of NVIDIA's
//! `nvml.h` is copied, generated from or committed: the header's licence notice (and its disclaimer) applies to the
//! header's code, which Perfy does not use (dependencies.md, NVML). Struct versions whose encoding the documentation
//! does not give (`nvmlMemory_v2`, `nvmlTemperature_v1`) are avoided: Perfy calls `nvmlDeviceGetMemoryInfo` (v1) and
//! `nvmlDeviceGetTemperature` (deprecated, kept for binary compatibility) instead.
//!
//! Every function is resolved by name with `GetProcAddress` from a module that `perfy-win` verified and loaded
//! ([`crate::monitor`]); a versioned name falls back to the unversioned one where both are documented. Each call
//! returns an `nvmlReturn_t` (a C `enum`, 32 bits on Windows); x64 has a single calling convention. Read-only: no
//! `Set*`, reset or event function is declared.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::codes;
use perfy_win::vendor::VendorModule;
use std::ffi::{CStr, c_char, c_int, c_uint, c_ulonglong, c_void};
use std::marker::PhantomData;
use std::ptr::NonNull;

/// `nvmlDevice_t`: `typedef struct nvmlDevice_st* nvmlDevice_t` (opaque; never dereferenced by Perfy).
type RawDevice = *mut c_void;

/// A device handle from [`Nvml::device`]: only this module creates one, and its lifetime is the borrow of the
/// [`Nvml`] that gave it out (R26-F04), so every call gets a handle of a live session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device<'a>(NonNull<c_void>, PhantomData<&'a Nvml>);

impl Device<'_> {
    fn raw(self) -> RawDevice {
        self.0.as_ptr()
    }
}

/// `NVML_DEVICE_NAME_V2_BUFFER_SIZE` (96 bytes, NUL included).
pub const NAME_BUFFER: usize = 96;
/// `NVML_SYSTEM_DRIVER_VERSION_BUFFER_SIZE` and `NVML_SYSTEM_NVML_VERSION_BUFFER_SIZE` (80 bytes).
pub const VERSION_BUFFER: usize = 80;
/// Most devices Perfy reads (the agent declares at most 8 GPUs in all).
pub const MAX_DEVICES: u32 = 16;

/// `NVML_TEMPERATURE_GPU`: the GPU die sensor.
pub const TEMPERATURE_GPU: c_int = 0;
/// `NVML_CLOCK_GRAPHICS`.
pub const CLOCK_GRAPHICS: c_int = 0;
/// `NVML_CLOCK_MEM`.
pub const CLOCK_MEM: c_int = 2;
/// `NVML_PCIE_UTIL_TX_BYTES`.
pub const PCIE_UTIL_TX_BYTES: c_int = 0;
/// `NVML_PCIE_UTIL_RX_BYTES`.
pub const PCIE_UTIL_RX_BYTES: c_int = 1;
/// `NVML_PSTATE_UNKNOWN`; `NVML_PSTATE_0` to `NVML_PSTATE_15` are 0 to 15.
pub const PSTATE_UNKNOWN: c_int = 32;

/// `NVML_DEVICE_PCI_BUS_ID_BUFFER_V2_SIZE`.
const BUS_ID_LEGACY: usize = 16;
/// `NVML_DEVICE_PCI_BUS_ID_BUFFER_SIZE`.
const BUS_ID: usize = 32;

/// `nvmlPciInfo_t` (`nvmlDeviceGetPciInfo_v3`): members in the documented order.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PciInfo {
    pub bus_id_legacy: [c_char; BUS_ID_LEGACY],
    pub domain: c_uint,
    pub bus: c_uint,
    pub device: c_uint,
    /// The combined 16-bit device id (high) and 16-bit vendor id (low).
    pub pci_device_id: c_uint,
    pub pci_sub_system_id: c_uint,
    /// `domain:bus:device.function`, NUL-terminated.
    pub bus_id: [c_char; BUS_ID],
}
const _: () = assert!(size_of::<PciInfo>() == 68);

impl PciInfo {
    fn zeroed() -> PciInfo {
        PciInfo {
            bus_id_legacy: [0; BUS_ID_LEGACY],
            domain: 0,
            bus: 0,
            device: 0,
            pci_device_id: 0,
            pci_sub_system_id: 0,
            bus_id: [0; BUS_ID],
        }
    }
}

/// `nvmlMemory_t` (v1): bytes.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Memory {
    pub total: c_ulonglong,
    pub free: c_ulonglong,
    pub used: c_ulonglong,
}
const _: () = assert!(size_of::<Memory>() == 24);

/// `nvmlUtilization_t`: percent of the last sample period.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Utilization {
    pub gpu: c_uint,
    pub memory: c_uint,
}
const _: () = assert!(size_of::<Utilization>() == 8);

type InitFn = unsafe extern "C" fn() -> c_int;
type CountFn = unsafe extern "C" fn(*mut c_uint) -> c_int;
type HandleFn = unsafe extern "C" fn(c_uint, *mut RawDevice) -> c_int;
type TextFn = unsafe extern "C" fn(*mut c_char, c_uint) -> c_int;
type DeviceTextFn = unsafe extern "C" fn(RawDevice, *mut c_char, c_uint) -> c_int;
type PciFn = unsafe extern "C" fn(RawDevice, *mut PciInfo) -> c_int;
type U32Fn = unsafe extern "C" fn(RawDevice, *mut c_uint) -> c_int;
type U64Fn = unsafe extern "C" fn(RawDevice, *mut c_ulonglong) -> c_int;
type EnumU32Fn = unsafe extern "C" fn(RawDevice, c_int, *mut c_uint) -> c_int;
type IndexU32Fn = unsafe extern "C" fn(RawDevice, c_uint, *mut c_uint) -> c_int;
type MemoryFn = unsafe extern "C" fn(RawDevice, *mut Memory) -> c_int;
type UtilizationFn = unsafe extern "C" fn(RawDevice, *mut Utilization) -> c_int;
type PstateFn = unsafe extern "C" fn(RawDevice, *mut c_int) -> c_int;

/// The symbols Perfy resolves, by role, each with its documented fallback name: (preferred, fallback).
pub const SYMBOLS: [(&str, Option<&str>); 24] = [
    ("nvmlInit_v2", Some("nvmlInit")),
    ("nvmlShutdown", None),
    ("nvmlDeviceGetCount_v2", Some("nvmlDeviceGetCount")),
    (
        "nvmlDeviceGetHandleByIndex_v2",
        Some("nvmlDeviceGetHandleByIndex"),
    ),
    ("nvmlSystemGetDriverVersion", None),
    ("nvmlSystemGetNVMLVersion", None),
    ("nvmlDeviceGetName", None),
    ("nvmlDeviceGetPciInfo_v3", None),
    ("nvmlDeviceGetTemperature", None),
    ("nvmlDeviceGetPowerUsage", None),
    ("nvmlDeviceGetTotalEnergyConsumption", None),
    ("nvmlDeviceGetClockInfo", None),
    ("nvmlDeviceGetNumFans", None),
    ("nvmlDeviceGetFanSpeed_v2", None),
    ("nvmlDeviceGetFanSpeed", None),
    ("nvmlDeviceGetMemoryInfo", None),
    ("nvmlDeviceGetUtilizationRates", None),
    ("nvmlDeviceGetPerformanceState", None),
    (
        "nvmlDeviceGetCurrentClocksEventReasons",
        Some("nvmlDeviceGetCurrentClocksThrottleReasons"),
    ),
    ("nvmlDeviceGetCurrPcieLinkGeneration", None),
    ("nvmlDeviceGetCurrPcieLinkWidth", None),
    ("nvmlDeviceGetPcieThroughput", None),
    // Item 411 (G-12): the link the card and the system allow, which the current link is compared with under load.
    ("nvmlDeviceGetMaxPcieLinkGeneration", None),
    ("nvmlDeviceGetMaxPcieLinkWidth", None),
];

/// Why the NVML session could not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// A required export (and its fallback) is missing.
    MissingExport(&'static str),
    /// `nvmlInit_v2` (or `nvmlInit`) returned this code.
    Init(i32),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingExport(name) => write!(f, "export {name} not found"),
            Self::Init(code) => write!(f, "nvmlInit failed with {}", codes::text(*code)),
        }
    }
}

/// A failed call: the NVML code, or [`codes::FUNCTION_NOT_FOUND`] when the export is missing.
pub type Call<T> = Result<T, i32>;

/// Resolves `name`, then `fallback`, as `F`; returns the function and the name found.
///
/// # Safety
/// `F` must be the `extern "C"` function-pointer type of both exports (the documented signature).
unsafe fn export<F: Copy>(
    module: &VendorModule,
    name: &'static str,
    fallback: Option<&'static str>,
) -> Option<(F, &'static str)> {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    for candidate in std::iter::once(name).chain(fallback) {
        let Ok(c_name) = std::ffi::CString::new(candidate) else {
            continue;
        };
        if let Some(address) = module.proc_address(&c_name) {
            // SAFETY: `F` is a pointer-sized function-pointer type matching the export (the caller's contract).
            return Some((
                unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address.as_ptr()) },
                candidate,
            ));
        }
    }
    None
}

/// Resolves the symbol of role `index` of [`SYMBOLS`].
///
/// # Safety
/// `F` must be the documented signature of that role.
unsafe fn role<F: Copy>(module: &VendorModule, index: usize) -> Option<(F, &'static str)> {
    let (name, fallback) = SYMBOLS.get(index).copied()?;
    // SAFETY: forwarded from the caller.
    unsafe { export(module, name, fallback) }
}

/// A text buffer as a string, cut at the first NUL (invalid UTF-8 replaced).
pub fn text(field: &[c_char]) -> String {
    let bytes: Vec<u8> = field
        .iter()
        .map(|c| c.cast_unsigned())
        .take_while(|&b| b != 0)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn check(code: c_int) -> Call<()> {
    if code == codes::SUCCESS {
        Ok(())
    } else {
        Err(code)
    }
}

/// An initialised NVML library. Dropping it calls `nvmlShutdown` once, then frees the DLL.
pub struct Nvml {
    shutdown: InitFn,
    count: CountFn,
    handle: HandleFn,
    driver_version: Option<TextFn>,
    nvml_version: Option<TextFn>,
    name: Option<DeviceTextFn>,
    pci: Option<PciFn>,
    temperature: Option<EnumU32Fn>,
    power: Option<U32Fn>,
    energy: Option<U64Fn>,
    clock: Option<EnumU32Fn>,
    num_fans: Option<U32Fn>,
    fan_v2: Option<IndexU32Fn>,
    fan: Option<U32Fn>,
    memory: Option<MemoryFn>,
    utilization: Option<UtilizationFn>,
    pstate: Option<PstateFn>,
    clock_events: Option<U64Fn>,
    pcie_gen: Option<U32Fn>,
    pcie_width: Option<U32Fn>,
    pcie_throughput: Option<EnumU32Fn>,
    pcie_gen_max: Option<U32Fn>,
    pcie_width_max: Option<U32Fn>,
    /// The names resolved, in [`SYMBOLS`] order (`None`: neither name exported).
    resolved: Vec<Option<&'static str>>,
    module: VendorModule,
}

impl Nvml {
    /// Resolves the symbols of `module` (a verified, loaded `nvml.dll`, or the tests' fake) and calls
    /// `nvmlInit_v2`. The device count and handle functions are resolved as a pair: both `_v2` names, or both
    /// unversioned ones (the documentation warns that `_v1` and `_v2` may count and index devices differently).
    pub fn start(module: VendorModule) -> Result<Nvml, StartError> {
        let mut resolved = vec![None; SYMBOLS.len()];
        macro_rules! take {
            ($index:expr, $ty:ty) => {{
                // SAFETY: `$ty` is the documented signature of symbol role `$index` (SYMBOLS and the type aliases
                // above are kept in step; module documentation).
                let found: Option<($ty, &'static str)> = unsafe { role(&module, $index) };
                if let (Some((_, name)), Some(slot)) = (&found, resolved.get_mut($index)) {
                    *slot = Some(*name);
                }
                found.map(|(f, _)| f)
            }};
        }
        let init = take!(0, InitFn).ok_or(StartError::MissingExport("nvmlInit_v2"))?;
        let shutdown = take!(1, InitFn).ok_or(StartError::MissingExport("nvmlShutdown"))?;
        let pair = |count: &'static str, handle: &'static str| {
            // SAFETY: `CountFn` is the documented signature of both device count functions.
            let c: Option<(CountFn, &str)> = unsafe { export(&module, count, None) };
            // SAFETY: `HandleFn` is the documented signature of both handle-by-index functions.
            let h: Option<(HandleFn, &str)> = unsafe { export(&module, handle, None) };
            c.zip(h)
        };
        let pair = pair("nvmlDeviceGetCount_v2", "nvmlDeviceGetHandleByIndex_v2")
            .or_else(|| pair("nvmlDeviceGetCount", "nvmlDeviceGetHandleByIndex"));
        let Some(((count, count_name), (handle, handle_name))) = pair else {
            return Err(StartError::MissingExport("nvmlDeviceGetCount_v2"));
        };
        if let Some(slot) = resolved.get_mut(2) {
            *slot = Some(count_name);
        }
        if let Some(slot) = resolved.get_mut(3) {
            *slot = Some(handle_name);
        }
        let driver_version = take!(4, TextFn);
        let nvml_version = take!(5, TextFn);
        let name = take!(6, DeviceTextFn);
        let pci = take!(7, PciFn);
        let temperature = take!(8, EnumU32Fn);
        let power = take!(9, U32Fn);
        let energy = take!(10, U64Fn);
        let clock = take!(11, EnumU32Fn);
        let num_fans = take!(12, U32Fn);
        let fan_v2 = take!(13, IndexU32Fn);
        let fan = take!(14, U32Fn);
        let memory = take!(15, MemoryFn);
        let utilization = take!(16, UtilizationFn);
        let pstate = take!(17, PstateFn);
        let clock_events = take!(18, U64Fn);
        let pcie_gen = take!(19, U32Fn);
        let pcie_width = take!(20, U32Fn);
        let pcie_throughput = take!(21, EnumU32Fn);
        let pcie_gen_max = take!(22, U32Fn);
        let pcie_width_max = take!(23, U32Fn);
        // SAFETY: `nvmlInit_v2` (or `nvmlInit`) takes no argument; NVML reference-counts initialisations and
        // `Drop` calls `nvmlShutdown` once for this one.
        let r = unsafe { init() };
        if r != codes::SUCCESS {
            return Err(StartError::Init(r));
        }
        Ok(Nvml {
            shutdown,
            count,
            handle,
            driver_version,
            nvml_version,
            name,
            pci,
            temperature,
            power,
            energy,
            clock,
            num_fans,
            fan_v2,
            fan,
            memory,
            utilization,
            pstate,
            clock_events,
            pcie_gen,
            pcie_width,
            pcie_throughput,
            pcie_gen_max,
            pcie_width_max,
            resolved,
            module,
        })
    }

    /// The path the library was loaded from.
    pub fn path(&self) -> &str {
        self.module.path()
    }

    /// The name resolved for each role of [`SYMBOLS`] (`None`: missing).
    pub fn resolved(&self) -> &[Option<&'static str>] {
        &self.resolved
    }

    fn system_text(f: Option<TextFn>) -> Call<String> {
        let f = f.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut buf = [0 as c_char; VERSION_BUFFER];
        // SAFETY: `buf` is writable for its documented size, passed as the length; NVML writes a NUL-terminated
        // string of at most that length.
        check(unsafe { f(buf.as_mut_ptr(), VERSION_BUFFER as c_uint) })?;
        Ok(text(&buf))
    }

    /// `nvmlSystemGetDriverVersion`.
    pub fn driver_version(&self) -> Call<String> {
        Self::system_text(self.driver_version)
    }

    /// `nvmlSystemGetNVMLVersion`.
    pub fn nvml_version(&self) -> Call<String> {
        Self::system_text(self.nvml_version)
    }

    /// The device count (`nvmlDeviceGetCount_v2`), capped at [`MAX_DEVICES`].
    pub fn count(&self) -> Call<u32> {
        let mut n: c_uint = 0;
        // SAFETY: `n` is a valid out pointer for the call.
        check(unsafe { (self.count)(&mut n) })?;
        Ok(n.min(MAX_DEVICES))
    }

    /// The handle of device `index` (`nvmlDeviceGetHandleByIndex_v2`); valid while `self` lives.
    pub fn device(&self, index: u32) -> Call<Device<'_>> {
        let mut device: RawDevice = std::ptr::null_mut();
        // SAFETY: `device` is a valid out pointer; any index is accepted (NVML checks it).
        check(unsafe { (self.handle)(index, &mut device) })?;
        NonNull::new(device)
            .map(|d| Device(d, PhantomData))
            .ok_or(codes::UNKNOWN)
    }

    /// `nvmlDeviceGetName`.
    pub fn name(&self, device: Device<'_>) -> Call<String> {
        let f = self.name.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut buf = [0 as c_char; NAME_BUFFER];
        // SAFETY: `device` came from `self.device` of this live session; `buf` is writable for the length passed.
        check(unsafe { f(device.raw(), buf.as_mut_ptr(), NAME_BUFFER as c_uint) })?;
        Ok(text(&buf))
    }

    /// `nvmlDeviceGetPciInfo_v3`.
    pub fn pci(&self, device: Device<'_>) -> Call<PciInfo> {
        let f = self.pci.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut info = PciInfo::zeroed();
        // SAFETY: `device` came from `self.device` of this live session; `info` is a valid, initialised
        // nvmlPciInfo_t.
        check(unsafe { f(device.raw(), &mut info) })?;
        Ok(info)
    }

    fn u32_of(f: Option<U32Fn>, device: Device<'_>) -> Call<u32> {
        let f = f.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut v: c_uint = 0;
        // SAFETY: `device` came from `device()` of the live session that owns `f`; `v` is a valid out pointer.
        check(unsafe { f(device.raw(), &mut v) })?;
        Ok(v)
    }

    fn u64_of(f: Option<U64Fn>, device: Device<'_>) -> Call<u64> {
        let f = f.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut v: c_ulonglong = 0;
        // SAFETY: `device` came from `device()` of the live session that owns `f`; `v` is a valid out pointer.
        check(unsafe { f(device.raw(), &mut v) })?;
        Ok(v)
    }

    fn enum_u32_of(f: Option<EnumU32Fn>, device: Device<'_>, which: c_int) -> Call<u32> {
        let f = f.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut v: c_uint = 0;
        // SAFETY: `device` came from `device()` of the live session that owns `f`; `which` is a documented
        // enumerator of the function's enum argument; `v` is a valid out pointer.
        check(unsafe { f(device.raw(), which, &mut v) })?;
        Ok(v)
    }

    /// `nvmlDeviceGetTemperature(NVML_TEMPERATURE_GPU)`: °C.
    pub fn temperature(&self, device: Device<'_>) -> Call<u32> {
        Self::enum_u32_of(self.temperature, device, TEMPERATURE_GPU)
    }

    /// `nvmlDeviceGetPowerUsage`: mW (board, averaged over 1 s on Ampere and newer).
    pub fn power(&self, device: Device<'_>) -> Call<u32> {
        Self::u32_of(self.power, device)
    }

    /// `nvmlDeviceGetTotalEnergyConsumption`: mJ since the driver was last reloaded.
    pub fn energy(&self, device: Device<'_>) -> Call<u64> {
        Self::u64_of(self.energy, device)
    }

    /// `nvmlDeviceGetClockInfo(NVML_CLOCK_GRAPHICS)`: MHz.
    pub fn graphics_clock(&self, device: Device<'_>) -> Call<u32> {
        Self::enum_u32_of(self.clock, device, CLOCK_GRAPHICS)
    }

    /// `nvmlDeviceGetClockInfo(NVML_CLOCK_MEM)`: MHz.
    pub fn memory_clock(&self, device: Device<'_>) -> Call<u32> {
        Self::enum_u32_of(self.clock, device, CLOCK_MEM)
    }

    /// The intended fan speed in % of the maximum (may exceed 100): the highest of `nvmlDeviceGetFanSpeed_v2`
    /// over `nvmlDeviceGetNumFans` fans (at most 8), else `nvmlDeviceGetFanSpeed`.
    pub fn fan_percent(&self, device: Device<'_>) -> Call<u32> {
        let per_fan = Self::u32_of(self.num_fans, device).and_then(|n| {
            let f = self.fan_v2.ok_or(codes::FUNCTION_NOT_FOUND)?;
            let mut best: Call<u32> = Err(codes::NOT_SUPPORTED);
            for fan in 0..n.min(8) {
                let mut v: c_uint = 0;
                // SAFETY: `device` came from `device()` of this live session; `fan` is below the fan count NVML
                // reported; `v` is a valid out pointer.
                if check(unsafe { f(device.raw(), fan, &mut v) }).is_ok() {
                    best = Ok(best.map_or(v, |b| b.max(v)));
                }
            }
            best
        });
        per_fan.or_else(|_| Self::u32_of(self.fan, device))
    }

    /// `nvmlDeviceGetMemoryInfo` (v1): bytes.
    pub fn memory(&self, device: Device<'_>) -> Call<Memory> {
        let f = self.memory.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut m = Memory::default();
        // SAFETY: `device` came from `self.device` of this live session; `m` is a valid nvmlMemory_t.
        check(unsafe { f(device.raw(), &mut m) })?;
        Ok(m)
    }

    /// `nvmlDeviceGetUtilizationRates`: percent.
    pub fn utilization(&self, device: Device<'_>) -> Call<Utilization> {
        let f = self.utilization.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut u = Utilization::default();
        // SAFETY: `device` came from `self.device` of this live session; `u` is a valid nvmlUtilization_t.
        check(unsafe { f(device.raw(), &mut u) })?;
        Ok(u)
    }

    /// `nvmlDeviceGetPerformanceState`: 0 (P0, highest) to 15, or [`PSTATE_UNKNOWN`].
    pub fn pstate(&self, device: Device<'_>) -> Call<i32> {
        let f = self.pstate.ok_or(codes::FUNCTION_NOT_FOUND)?;
        let mut p: c_int = PSTATE_UNKNOWN;
        // SAFETY: `device` came from `self.device` of this live session; `p` is a valid out pointer for the
        // nvmlPstates_t (C enum) result.
        check(unsafe { f(device.raw(), &mut p) })?;
        Ok(p)
    }

    /// `nvmlDeviceGetCurrentClocksEventReasons` (or the deprecated `...ThrottleReasons`): a bit mask.
    pub fn clock_events(&self, device: Device<'_>) -> Call<u64> {
        Self::u64_of(self.clock_events, device)
    }

    /// `nvmlDeviceGetCurrPcieLinkGeneration`.
    pub fn pcie_generation(&self, device: Device<'_>) -> Call<u32> {
        Self::u32_of(self.pcie_gen, device)
    }

    /// `nvmlDeviceGetCurrPcieLinkWidth`: lanes.
    pub fn pcie_width(&self, device: Device<'_>) -> Call<u32> {
        Self::u32_of(self.pcie_width, device)
    }

    /// `nvmlDeviceGetPcieThroughput(TX)`: KB/s over a 20 ms window.
    pub fn pcie_tx(&self, device: Device<'_>) -> Call<u32> {
        Self::enum_u32_of(self.pcie_throughput, device, PCIE_UTIL_TX_BYTES)
    }

    /// `nvmlDeviceGetPcieThroughput(RX)`: KB/s over a 20 ms window.
    pub fn pcie_rx(&self, device: Device<'_>) -> Call<u32> {
        Self::enum_u32_of(self.pcie_throughput, device, PCIE_UTIL_RX_BYTES)
    }

    /// `nvmlDeviceGetMaxPcieLinkGeneration`: the highest generation this device and the system allow.
    pub fn pcie_generation_max(&self, device: Device<'_>) -> Call<u32> {
        Self::u32_of(self.pcie_gen_max, device)
    }

    /// `nvmlDeviceGetMaxPcieLinkWidth`: the widest link this device and the system allow, lanes.
    pub fn pcie_width_max(&self, device: Device<'_>) -> Call<u32> {
        Self::u32_of(self.pcie_width_max, device)
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: `nvmlShutdown` takes no argument and is called once for the successful `nvmlInit` of `start`;
        // the library is freed afterwards, when `module` drops.
        unsafe { (self.shutdown)() };
    }
}

/// The documented name of the `CStr` form of a symbol, for diagnostics.
pub fn symbol_names() -> impl Iterator<Item = &'static str> {
    SYMBOLS
        .iter()
        .flat_map(|(n, f)| std::iter::once(*n).chain(*f))
}

/// Whether `name` is one of the symbols Perfy may resolve (the fake's export list is checked against it).
pub fn is_known_symbol(name: &CStr) -> bool {
    name.to_str().is_ok_and(|n| symbol_names().any(|s| s == n))
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn fixed_strings_stop_at_the_first_nul() {
        let mut field = [0 as c_char; 8];
        for (i, b) in b"RTX\0x".iter().enumerate() {
            field[i] = b.cast_signed();
        }
        assert_eq!(text(&field), "RTX");
        assert_eq!(text(&[0x41; 4]), "AAAA", "no NUL: the whole field");
    }

    #[test]
    fn symbol_roles_are_unique_and_read_only() {
        let names: Vec<&str> = symbol_names().collect();
        for (i, n) in names.iter().enumerate() {
            assert!(n.starts_with("nvml"), "{n}");
            assert!(names.iter().skip(i + 1).all(|m| m != n), "{n} twice");
            for verb in [
                "Set", "Reset", "Clear", "Register", "EventSet", "Create", "Destroy",
            ] {
                assert!(!n.contains(verb), "{n}: not read-only");
            }
        }
        assert!(is_known_symbol(c"nvmlInit"));
        assert!(!is_known_symbol(c"nvmlDeviceSetPowerManagementLimit"));
    }

    /// BC-2630 (the class of N4-GPUCAP-07, DEC-107): Perfy resolves only the names of [`SYMBOLS`], whose read-only
    /// check is above. `export` takes a `&str`, so every name it can resolve is a string literal of a production
    /// file: each one that is an NVML name is in the table; and `proc_address` (which takes a `CStr`) is called by
    /// `export` only, so no `c"..."` name reaches the DLL past it. Test-only files are not scanned, and the
    /// needles are built from parts so that this test does not match itself.
    #[test]
    #[allow(clippy::arithmetic_side_effects, clippy::unwrap_used)]
    fn only_the_names_of_the_symbol_table_are_resolved() {
        let quoted = ["\"", "nvml"].concat();
        let lookup = ["proc_", "address("].concat();
        let production = [
            ("codes.rs", include_str!("codes.rs")),
            ("ffi.rs", include_str!("ffi.rs")),
            ("lib.rs", include_str!("lib.rs")),
            ("monitor.rs", include_str!("monitor.rs")),
            ("pins.rs", include_str!("pins.rs")),
            ("report.rs", include_str!("report.rs")),
            ("units.rs", include_str!("units.rs")),
        ];
        // Declared under `#[cfg(test)]` (`lib.rs`, and the `#[path]` modules of `monitor.rs` and `report.rs`).
        let test_only = ["fake.rs", "monitor_tests.rs", "report_tests.rs"];
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                production.iter().any(|(n, _)| *n == name) || test_only.contains(&name.as_str()),
                "{name} is not scanned: add it to this list"
            );
        }
        let mut lookups = 0;
        for (file, src) in production {
            for (at, _) in src.match_indices(quoted.as_str()) {
                if src[..at].ends_with('c') {
                    continue;
                }
                let name: String = src[at + 1..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if name.chars().nth(4).is_some_and(|c| c.is_ascii_uppercase()) {
                    assert!(
                        symbol_names().any(|s| s == name),
                        "{file}: {name} is not in SYMBOLS (DEC-107: read-only calls only)"
                    );
                }
            }
            lookups += src.matches(lookup.as_str()).count();
        }
        assert_eq!(lookups, 1, "proc_address is called by `export` only");
    }
}
