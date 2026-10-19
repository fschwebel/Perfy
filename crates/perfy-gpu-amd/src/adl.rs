//! A minimal, read-only ADL session over a verified, loaded `atiadlxx.dll` (sensors.md §5.5, M4a.7): the adapter
//! list and the PMLog sensor table of one adapter (`ADL2_New_QueryPMLogData_Get`).
//!
//! Provenance (SG3a-06, dependencies.md §11): the structures [`AdapterInfo`], [`SingleSensorData`] and
//! [`PmLogDataOutput`], the constants `ADL_OK`, `ADL_MAX_PATH` and `ADL_PMLOG_MAX_SENSORS`, the sensor codes of
//! [`SENSORS`] (`ADL_PMLOG_SENSORS`) and the allocation callback type are re-typed from the MIT headers
//! `include/adl_structures.h`, `adl_defines.h` and `adl_sdk.h` of `GPUOpen-LibrariesAndSDKs/display-library` at
//! `84c881cb2136f04287eb3af12de00a9e2867aa9e`; no header text is copied or committed. The five function signatures
//! (`ADL2_Main_Control_Create`, `ADL2_Main_Control_Destroy`, `ADL2_Adapter_NumberOfAdapters_Get`,
//! `ADL2_Adapter_AdapterInfo_Get`, `ADL2_New_QueryPMLogData_Get`) are interface facts of the exported functions
//! (all return an ADL status `int`; x64 has one calling convention).
//!
//! Read-only: `ADL2_New_QueryPMLogData_Get` reads the driver's current sensor table; nothing is started, set or
//! logged (the `ADL2_Overdrive8_PMLog_ShareMemory_*` functions that ADL 18.1 recommends instead start logging in the
//! driver, so they are not used). The allocation callback serves at most [`MAX_ALLOCATIONS`] blocks of at most
//! [`MAX_ALLOCATION`] bytes, never freed (none of the functions used allocates; a bounded leak if one ever does).

#![deny(clippy::arithmetic_side_effects, clippy::unwrap_used)]

use perfy_win::vendor::VendorModule;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `ADL_OK`.
pub const ADL_OK: c_int = 0;
/// `ADL_MAX_PATH`.
const ADL_MAX_PATH: usize = 256;
/// `ADL_PMLOG_MAX_SENSORS`.
pub const PMLOG_MAX_SENSORS: usize = 256;
/// Most adapters read (ADL lists one entry per display output of each GPU).
pub const MAX_ADAPTERS: usize = 64;
/// Most blocks the allocation callback hands out.
pub const MAX_ALLOCATIONS: usize = 64;
/// Largest block the allocation callback hands out.
pub const MAX_ALLOCATION: usize = 1 << 20;

/// `AdapterInfo` (adl_structures.h, Windows layout).
#[repr(C)]
pub struct AdapterInfo {
    size: c_int,
    adapter_index: c_int,
    udid: [c_char; ADL_MAX_PATH],
    bus_number: c_int,
    device_number: c_int,
    function_number: c_int,
    vendor_id: c_int,
    adapter_name: [c_char; ADL_MAX_PATH],
    display_name: [c_char; ADL_MAX_PATH],
    present: c_int,
    exist: c_int,
    driver_path: [c_char; ADL_MAX_PATH],
    driver_path_ext: [c_char; ADL_MAX_PATH],
    pnp_string: [c_char; ADL_MAX_PATH],
    os_display_index: c_int,
}
const _: () = assert!(size_of::<AdapterInfo>() == 1572);

impl AdapterInfo {
    fn zeroed() -> AdapterInfo {
        AdapterInfo {
            size: 0,
            adapter_index: 0,
            udid: [0; ADL_MAX_PATH],
            bus_number: 0,
            device_number: 0,
            function_number: 0,
            vendor_id: 0,
            adapter_name: [0; ADL_MAX_PATH],
            display_name: [0; ADL_MAX_PATH],
            present: 0,
            exist: 0,
            driver_path: [0; ADL_MAX_PATH],
            driver_path_ext: [0; ADL_MAX_PATH],
            pnp_string: [0; ADL_MAX_PATH],
            os_display_index: 0,
        }
    }
}

/// `ADLSingleSensorData`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SingleSensorData {
    supported: c_int,
    value: c_int,
}
const _: () = assert!(size_of::<SingleSensorData>() == 8);

/// `ADLPMLogDataOutput`.
#[repr(C)]
pub struct PmLogDataOutput {
    size: c_int,
    sensors: [SingleSensorData; PMLOG_MAX_SENSORS],
}
const _: () = assert!(size_of::<PmLogDataOutput>() == 2052);

/// `ADL_PMLOG_SENSORS` codes and names (reserved codes 59-70 left out).
pub const SENSORS: [(usize, &str); 62] = [
    (1, "CLK_GFXCLK"),
    (2, "CLK_MEMCLK"),
    (3, "CLK_SOCCLK"),
    (4, "CLK_UVDCLK1"),
    (5, "CLK_UVDCLK2"),
    (6, "CLK_VCECLK"),
    (7, "CLK_VCNCLK"),
    (8, "TEMPERATURE_EDGE"),
    (9, "TEMPERATURE_MEM"),
    (10, "TEMPERATURE_VRVDDC"),
    (11, "TEMPERATURE_VRMVDD"),
    (12, "TEMPERATURE_LIQUID"),
    (13, "TEMPERATURE_PLX"),
    (14, "FAN_RPM"),
    (15, "FAN_PERCENTAGE"),
    (16, "SOC_VOLTAGE"),
    (17, "SOC_POWER"),
    (18, "SOC_CURRENT"),
    (19, "INFO_ACTIVITY_GFX"),
    (20, "INFO_ACTIVITY_MEM"),
    (21, "GFX_VOLTAGE"),
    (22, "MEM_VOLTAGE"),
    (23, "ASIC_POWER"),
    (24, "TEMPERATURE_VRSOC"),
    (25, "TEMPERATURE_VRMVDD0"),
    (26, "TEMPERATURE_VRMVDD1"),
    (27, "TEMPERATURE_HOTSPOT"),
    (28, "TEMPERATURE_GFX"),
    (29, "TEMPERATURE_SOC"),
    (30, "GFX_POWER"),
    (31, "GFX_CURRENT"),
    (32, "TEMPERATURE_CPU"),
    (33, "CPU_POWER"),
    (34, "CLK_CPUCLK"),
    (35, "THROTTLER_STATUS"),
    (36, "CLK_VCN1CLK1"),
    (37, "CLK_VCN1CLK2"),
    (38, "SMART_POWERSHIFT_CPU"),
    (39, "SMART_POWERSHIFT_DGPU"),
    (40, "BUS_SPEED"),
    (41, "BUS_LANES"),
    (42, "TEMPERATURE_LIQUID0"),
    (43, "TEMPERATURE_LIQUID1"),
    (44, "CLK_FCLK"),
    (45, "THROTTLER_STATUS_CPU"),
    (46, "SSPAIRED_ASICPOWER"),
    (47, "SSTOTAL_POWERLIMIT"),
    (48, "SSAPU_POWERLIMIT"),
    (49, "SSDGPU_POWERLIMIT"),
    (50, "TEMPERATURE_HOTSPOT_GCD"),
    (51, "TEMPERATURE_HOTSPOT_MCD"),
    (52, "THROTTLE_PERCENTAGE_TEMP_GFX"),
    (53, "THROTTLE_PERCENTAGE_TEMP_MEM"),
    (54, "THROTTLE_PERCENTAGE_TEMP_VR"),
    (55, "THROTTLE_PERCENTAGE_POWER"),
    (56, "THROTTLE_PERCENTAGE_TDC"),
    (57, "THROTTLE_PERCENTAGE_VMAX"),
    (58, "BUS_CURR_MAX_SPEED"),
    (71, "CLK_NPUCLK"),
    (72, "NPU_BUSY_AVG"),
    (73, "BOARD_POWER"),
    (74, "TEMPERATURE_INTAKE"),
];

/// The name of a sensor code.
pub fn sensor_name(code: usize) -> Option<&'static str> {
    SENSORS.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

type MallocCallback = unsafe extern "system" fn(c_int) -> *mut c_void;
type MainControlCreateFn =
    unsafe extern "system" fn(MallocCallback, c_int, *mut *mut c_void) -> c_int;
type MainControlDestroyFn = unsafe extern "system" fn(*mut c_void) -> c_int;
type NumberOfAdaptersFn = unsafe extern "system" fn(*mut c_void, *mut c_int) -> c_int;
type AdapterInfoFn = unsafe extern "system" fn(*mut c_void, *mut AdapterInfo, c_int) -> c_int;
type QueryPmLogFn = unsafe extern "system" fn(*mut c_void, c_int, *mut PmLogDataOutput) -> c_int;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

/// `ADL_MAIN_MALLOC_CALLBACK`: a bounded number of bounded blocks from the Rust allocator, never freed.
unsafe extern "system" fn allocate(size: c_int) -> *mut c_void {
    let Ok(size) = usize::try_from(size) else {
        return std::ptr::null_mut();
    };
    if size == 0
        || size > MAX_ALLOCATION
        || ALLOCATIONS.fetch_add(1, Ordering::SeqCst) >= MAX_ALLOCATIONS
    {
        return std::ptr::null_mut();
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(size, 16) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `layout` has a non-zero size (checked above); a null result is passed on as ADL expects.
    unsafe { std::alloc::alloc_zeroed(layout) }.cast()
}

/// Why ADL could not be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    MissingExport(&'static str),
    /// `ADL2_Main_Control_Create` failed with this ADL status, or returned no context (status 0).
    Create(c_int),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingExport(name) => write!(f, "export {name} not found"),
            Self::Create(code) => {
                write!(f, "ADL2_Main_Control_Create failed with ADL status {code}")
            }
        }
    }
}

/// One ADL adapter entry (several entries may name one GPU, one per display output).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub index: c_int,
    pub vendor_id: c_int,
    pub bus: c_int,
    pub device: c_int,
    pub function: c_int,
    pub name: String,
    /// The PnP device instance id (upper case).
    pub pnp: String,
}

/// One supported PMLog sensor and its raw value (ADL units: MHz, °C, rpm, %, mV, W, bit fields, codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sensor {
    pub code: usize,
    pub value: c_int,
}

/// An initialised ADL context. Dropping it calls `ADL2_Main_Control_Destroy`, then frees the DLL.
pub struct Session {
    context: std::ptr::NonNull<c_void>,
    destroy: MainControlDestroyFn,
    number_of_adapters: NumberOfAdaptersFn,
    adapter_info: AdapterInfoFn,
    query_pmlog: Option<QueryPmLogFn>,
    _module: VendorModule,
}

/// Resolves the export `name` of `module` as `F`.
///
/// # Safety
/// `F` must be the export's `extern "system"` function-pointer type.
unsafe fn export<F: Copy>(module: &VendorModule, name: &'static CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    let address = module.proc_address(name)?;
    // SAFETY: `F` is a pointer-sized function-pointer type matching the export (the caller's contract).
    Some(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address.as_ptr()) })
}

/// A fixed-size C string field as text (cut at the first NUL; invalid UTF-8 replaced).
fn text(field: &[c_char]) -> String {
    let bytes: Vec<u8> = field
        .iter()
        .map(|c| c.cast_unsigned())
        .take_while(|&b| b != 0)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Session {
    /// Initialises ADL (`ADL2_Main_Control_Create` with connected adapters only) from `module`, a verified and
    /// loaded `atiadlxx.dll`.
    pub fn start(module: VendorModule) -> Result<Session, StartError> {
        let create: Option<MainControlCreateFn> =
            // SAFETY: the type is the export's signature (module documentation).
            unsafe { export(&module, c"ADL2_Main_Control_Create") };
        let destroy: Option<MainControlDestroyFn> =
            // SAFETY: the type is the export's signature (module documentation).
            unsafe { export(&module, c"ADL2_Main_Control_Destroy") };
        let number: Option<NumberOfAdaptersFn> =
            // SAFETY: the type is the export's signature (module documentation).
            unsafe { export(&module, c"ADL2_Adapter_NumberOfAdapters_Get") };
        let info: Option<AdapterInfoFn> =
            // SAFETY: the type is the export's signature (module documentation).
            unsafe { export(&module, c"ADL2_Adapter_AdapterInfo_Get") };
        let query: Option<QueryPmLogFn> =
            // SAFETY: the type is the export's signature (module documentation).
            unsafe { export(&module, c"ADL2_New_QueryPMLogData_Get") };
        let create = create.ok_or(StartError::MissingExport("ADL2_Main_Control_Create"))?;
        let destroy = destroy.ok_or(StartError::MissingExport("ADL2_Main_Control_Destroy"))?;
        let number = number.ok_or(StartError::MissingExport(
            "ADL2_Adapter_NumberOfAdapters_Get",
        ))?;
        let info = info.ok_or(StartError::MissingExport("ADL2_Adapter_AdapterInfo_Get"))?;
        let mut context: *mut c_void = std::ptr::null_mut();
        // SAFETY: `allocate` matches ADL_MAIN_MALLOC_CALLBACK and lives for the process; 1 = connected adapters
        // only; `context` is a valid out pointer.
        let r = unsafe { create(allocate, 1, &mut context) };
        if r != ADL_OK {
            return Err(StartError::Create(r));
        }
        let Some(context) = std::ptr::NonNull::new(context) else {
            return Err(StartError::Create(ADL_OK));
        };
        Ok(Session {
            context,
            destroy,
            number_of_adapters: number,
            adapter_info: info,
            query_pmlog: query,
            _module: module,
        })
    }

    /// Whether the runtime still exports `ADL2_New_QueryPMLogData_Get` (deprecated in ADL 18.1).
    pub fn has_pmlog_query(&self) -> bool {
        self.query_pmlog.is_some()
    }

    /// The adapter entries (at most [`MAX_ADAPTERS`]).
    pub fn adapters(&self) -> Result<Vec<Adapter>, c_int> {
        let mut n: c_int = 0;
        // SAFETY: the context is live and `n` is a valid out pointer.
        let r = unsafe { (self.number_of_adapters)(self.context.as_ptr(), &mut n) };
        if r != ADL_OK {
            return Err(r);
        }
        let n = usize::try_from(n).unwrap_or(0).min(MAX_ADAPTERS);
        if n == 0 {
            return Ok(Vec::new());
        }
        let mut infos: Vec<AdapterInfo> = (0..n).map(|_| AdapterInfo::zeroed()).collect();
        let bytes = n.saturating_mul(size_of::<AdapterInfo>());
        let size = c_int::try_from(bytes).map_err(|_| -1)?;
        // SAFETY: the buffer holds `n` initialised AdapterInfo slots and `size` is its byte size, which ADL does not
        // write beyond; the context is live.
        let r = unsafe { (self.adapter_info)(self.context.as_ptr(), infos.as_mut_ptr(), size) };
        if r != ADL_OK {
            return Err(r);
        }
        Ok(infos
            .iter()
            .map(|a| Adapter {
                index: a.adapter_index,
                vendor_id: a.vendor_id,
                bus: a.bus_number,
                device: a.device_number,
                function: a.function_number,
                name: text(&a.adapter_name),
                pnp: text(&a.pnp_string).to_ascii_uppercase(),
            })
            .collect())
    }

    /// The supported PMLog sensors of adapter `index` with their current values, in code order.
    pub fn pmlog(&self, index: c_int) -> Result<Vec<Sensor>, c_int> {
        let Some(query) = self.query_pmlog else {
            return Err(-8);
        };
        let mut out = PmLogDataOutput {
            size: c_int::try_from(size_of::<PmLogDataOutput>()).unwrap_or(c_int::MAX),
            sensors: [SingleSensorData::default(); PMLOG_MAX_SENSORS],
        };
        // SAFETY: the context is live; `out` is a valid, initialised ADLPMLogDataOutput with its size set.
        let r = unsafe { query(self.context.as_ptr(), index, &mut out) };
        if r != ADL_OK {
            return Err(r);
        }
        Ok(out
            .sensors
            .iter()
            .enumerate()
            .filter(|(_, s)| s.supported != 0)
            .map(|(code, s)| Sensor {
                code,
                value: s.value,
            })
            .collect())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the context came from a successful ADL2_Main_Control_Create and is destroyed once; the library is
        // freed afterwards, when `_module` drops.
        unsafe { (self.destroy)(self.context.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensor_codes_are_unique_and_named() {
        for (i, (code, name)) in SENSORS.iter().enumerate() {
            assert!(*code < PMLOG_MAX_SENSORS && !name.is_empty());
            assert!(
                SENSORS
                    .iter()
                    .skip(i.saturating_add(1))
                    .all(|(c, _)| c != code),
                "{code}"
            );
        }
        assert_eq!(sensor_name(35), Some("THROTTLER_STATUS"));
        assert_eq!(sensor_name(60), None, "reserved");
    }

    #[test]
    fn fixed_strings_stop_at_the_first_nul() {
        let mut field = [0 as c_char; 8];
        for (i, b) in b"AMD\0x".iter().enumerate() {
            field[i] = b.cast_signed();
        }
        assert_eq!(text(&field), "AMD");
        assert_eq!(text(&[0x41; 4]), "AAAA", "no NUL: the whole field");
    }

    #[test]
    fn the_allocation_callback_refuses_unbounded_sizes() {
        let too_large = c_int::try_from(MAX_ALLOCATION.saturating_add(1)).unwrap_or(c_int::MAX);
        for size in [0, -1, too_large] {
            // SAFETY: the callback accepts any size; refused sizes return null without allocating.
            let block = unsafe { allocate(size) };
            assert!(block.is_null(), "{size}");
        }
    }
}
