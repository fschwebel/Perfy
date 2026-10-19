//! An ADLX session over a verified, loaded `amdadlx64.dll`, and the read-only queries of the M0b.6
//! capability dump: GPUs, the performance-monitoring ranges, the metric support map and one current
//! sample; and the manual-power-tuning getters (the power limit as a percentage, #79). Nothing here sets
//! a value, starts tracking or changes a driver setting: the `Set*` slots of the tuning vtables are
//! never called.
//!
//! The DLL is loaded only by `perfy_win::vendor` (verified System32 copy); the entry points
//! `ADLXInitialize`, `ADLXTerminate` and `ADLXQueryFullVersion` are resolved here, never through the
//! `amd-adlx` helper loader. Every interface returned by ADLX is held in an [`Iface`], released on drop and
//! tied to the [`Session`] lifetime, so none outlives `ADLXTerminate`.

#![deny(clippy::arithmetic_side_effects, clippy::unwrap_used)]

use crate::ext::{
    Metrics1Vtbl, Metrics2Vtbl, Metrics3Vtbl, MetricsAdded1, MetricsAdded2, MetricsAdded3, Object,
    Support1Vtbl, Support2Vtbl, Support3Vtbl, SupportAdded1, SupportAdded2, SupportAdded3,
};
use amd_adlx::{
    ADLX_FULL_VERSION, ADLX_IntRange, ADLX_OK, ADLX_RESULT, IADLXGPU, IADLXGPUList,
    IADLXGPUListVtbl, IADLXGPUMetrics, IADLXGPUMetricsSupport, IADLXGPUMetricsSupportVtbl,
    IADLXGPUMetricsVtbl, IADLXGPUTuningServices, IADLXGPUTuningServicesVtbl, IADLXGPUVtbl,
    IADLXInterface, IADLXInterfaceVtbl, IADLXManualPowerTuning, IADLXManualPowerTuningVtbl,
    IADLXPerformanceMonitoringServices, IADLXPerformanceMonitoringServicesVtbl, IADLXSystem,
    adlx_bool, adlx_double, adlx_int, adlx_int64, adlx_succeeded, adlx_uint, iid,
};
use perfy_win::vendor::VendorModule;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

/// The ADLX version Perfy requests from the runtime: 1.5.0.124, the `amd-adlx` interface set.
pub const REQUESTED_VERSION: u64 = ADLX_FULL_VERSION;

/// Longest ADLX string copied (GPU name, vendor id, PnP string); a longer one is cut there.
const MAX_STRING: usize = 1024;

type InitializeFn = unsafe extern "C" fn(u64, *mut *mut IADLXSystem) -> ADLX_RESULT;
type TerminateFn = unsafe extern "C" fn() -> ADLX_RESULT;
type QueryFullVersionFn = unsafe extern "C" fn(*mut u64) -> ADLX_RESULT;

/// Why ADLX could not be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// The verified DLL lacks a required export.
    MissingExport(&'static str),
    /// `ADLXInitialize` failed (ADLX_RESULT code) or returned no system interface (code 0).
    Initialize(ADLX_RESULT),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingExport(name) => write!(f, "export {name} not found"),
            Self::Initialize(code) => write!(f, "ADLXInitialize failed with ADLX_RESULT {code}"),
        }
    }
}

/// An initialised ADLX runtime. Dropping it calls `ADLXTerminate`, then frees the DLL.
pub struct Session {
    system: NonNull<IADLXSystem>,
    terminate: TerminateFn,
    full_version: Option<u64>,
    // Dropped after `Drop::drop` (field drops follow it): the library is freed after `ADLXTerminate`.
    _module: VendorModule,
}

/// Resolves the export `name` of `module` as a function pointer of type `F`.
///
/// # Safety
/// `F` must be an `extern` function-pointer type matching the export's real signature.
unsafe fn export<F: Copy>(module: &VendorModule, name: &'static CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    let address = module.proc_address(name)?;
    // SAFETY: `F` is a function-pointer type of pointer size (asserted above) whose signature matches
    // the export (the caller's contract); a non-null export address is a valid value of it.
    Some(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address.as_ptr()) })
}

impl Session {
    /// Initialises ADLX from `module`, a verified and loaded `amdadlx64.dll`.
    pub fn start(module: VendorModule) -> Result<Self, StartError> {
        // SAFETY: the types are the C signatures of ADLX.h (ADLXQueryFullVersion_Fn, ADLXInitialize_Fn,
        // ADLXTerminate_Fn, all ADLX_CDECL_CALL).
        let query: Option<QueryFullVersionFn> = unsafe { export(&module, c"ADLXQueryFullVersion") };
        // SAFETY: as above.
        let init: Option<InitializeFn> = unsafe { export(&module, c"ADLXInitialize") };
        // SAFETY: as above.
        let terminate: Option<TerminateFn> = unsafe { export(&module, c"ADLXTerminate") };
        let init = init.ok_or(StartError::MissingExport("ADLXInitialize"))?;
        let terminate = terminate.ok_or(StartError::MissingExport("ADLXTerminate"))?;
        let full_version = query.and_then(|q| {
            let mut v = 0u64;
            // SAFETY: `v` is a valid out pointer for the call.
            let r = unsafe { q(&mut v) };
            (r == ADLX_OK).then_some(v)
        });
        let mut system: *mut IADLXSystem = std::ptr::null_mut();
        // SAFETY: `system` is a valid out pointer; the version is the one whose interfaces amd-adlx
        // declares.
        let r = unsafe { init(REQUESTED_VERSION, &mut system) };
        if !adlx_succeeded(r) {
            return Err(StartError::Initialize(r));
        }
        let Some(system) = NonNull::new(system) else {
            // SAFETY: initialisation succeeded, so it is ended once before the library is freed.
            unsafe { terminate() };
            return Err(StartError::Initialize(0));
        };
        Ok(Self {
            system,
            terminate,
            full_version,
            _module: module,
        })
    }

    /// `ADLXQueryFullVersion` of the runtime (major << 48 | minor << 32 | release << 16 | build), if
    /// exported and successful.
    pub fn full_version(&self) -> Option<u64> {
        self.full_version
    }

    fn system_vtbl(&self) -> &amd_adlx::IADLXSystemVtbl {
        // SAFETY: `system` is the live IADLXSystem from ADLXInitialize; its first field is the vtable
        // pointer, valid until ADLXTerminate (after every borrow of self).
        let vtbl = unsafe { (*self.system.as_ptr()).pVtbl };
        // SAFETY: as above; the vtable is static data of the runtime.
        unsafe { &*vtbl }
    }

    /// The GPUs ADLX reports.
    pub fn gpus(&self) -> Result<Vec<Gpu<'_>>, ADLX_RESULT> {
        let mut list: *mut IADLXGPUList = std::ptr::null_mut();
        // SAFETY: `system` is live and `list` is a valid out pointer.
        let r = unsafe { (self.system_vtbl().GetGPUs)(self.system.as_ptr(), &mut list) };
        check(r)?;
        // SAFETY: GetGPUs returned an acquired IADLXGPUList (or null, refused by from_raw).
        let list = unsafe { Iface::<IADLXGPUList>::from_raw(self, list) }.ok_or(0)?;
        let vt = list.vtbl();
        // SAFETY: `list` is live.
        let size = unsafe { (vt.Size)(list.as_ptr()) };
        let mut out = Vec::new();
        for i in 0..size.min(64) {
            let mut gpu: *mut IADLXGPU = std::ptr::null_mut();
            // SAFETY: `list` is live, `i` is below its size and `gpu` is a valid out pointer.
            let r = unsafe { (vt.At_GPUList)(list.as_ptr(), i, &mut gpu) };
            check(r)?;
            // SAFETY: At_GPUList returned an acquired IADLXGPU (or null, refused by from_raw).
            let gpu = unsafe { Iface::<IADLXGPU>::from_raw(self, gpu) }.ok_or(0)?;
            out.push(Gpu { iface: gpu });
        }
        Ok(out)
    }

    /// The performance-monitoring services.
    pub fn performance(&self) -> Result<Performance<'_>, ADLX_RESULT> {
        let mut services: *mut IADLXPerformanceMonitoringServices = std::ptr::null_mut();
        // SAFETY: `system` is live and `services` is a valid out pointer.
        let r = unsafe {
            (self.system_vtbl().GetPerformanceMonitoringServices)(
                self.system.as_ptr(),
                &mut services,
            )
        };
        check(r)?;
        // SAFETY: the call returned an acquired interface (or null, refused by from_raw).
        let iface = unsafe { Iface::from_raw(self, services) }.ok_or(0)?;
        Ok(Performance { iface })
    }

    /// The GPU tuning services (read-only here: the manual power limit's support, range and current
    /// value; #79).
    pub fn tuning(&self) -> Result<Tuning<'_>, ADLX_RESULT> {
        let mut services: *mut IADLXGPUTuningServices = std::ptr::null_mut();
        // SAFETY: `system` is live and `services` is a valid out pointer.
        let r = unsafe {
            (self.system_vtbl().GetGPUTuningServices)(self.system.as_ptr(), &mut services)
        };
        check(r)?;
        // SAFETY: the call returned an acquired interface (or null, refused by from_raw).
        let iface = unsafe { Iface::from_raw(self, services) }.ok_or(0)?;
        Ok(Tuning { iface })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: ADLXInitialize succeeded once; every Iface borrowed self and is gone, so no interface
        // is used after this call. The library is freed afterwards, when `_module` drops.
        unsafe { (self.terminate)() };
    }
}

fn check(r: ADLX_RESULT) -> Result<(), ADLX_RESULT> {
    if adlx_succeeded(r) { Ok(()) } else { Err(r) }
}

/// An ADLX object type: a `#[repr(C)]` struct whose only field is a pointer to `Vtbl`.
///
/// # Safety
/// `Vtbl` must start with the three `IADLXInterface` slots (`Acquire`, `Release`, `QueryInterface`),
/// and `IID` must be the interface name whose `QueryInterface` returns an object with this layout.
pub unsafe trait Interface {
    type Vtbl;
    const IID: &'static str;
}

macro_rules! interface {
    ($t:ty, $v:ty, $iid:literal) => {
        // SAFETY: the vtable layout is the C one of the named interface (amd-adlx, audited at M4a.0, or
        // crate::ext); it starts with Acquire, Release and QueryInterface.
        unsafe impl Interface for $t {
            type Vtbl = $v;
            const IID: &'static str = $iid;
        }
    };
}

interface!(IADLXGPUList, IADLXGPUListVtbl, "IADLXGPUList");
interface!(IADLXGPU, IADLXGPUVtbl, "IADLXGPU");
interface!(
    IADLXPerformanceMonitoringServices,
    IADLXPerformanceMonitoringServicesVtbl,
    "IADLXPerformanceMonitoringServices"
);
interface!(
    IADLXGPUMetricsSupport,
    IADLXGPUMetricsSupportVtbl,
    "IADLXGPUMetricsSupport"
);
interface!(IADLXGPUMetrics, IADLXGPUMetricsVtbl, "IADLXGPUMetrics");
interface!(
    Object<Support1Vtbl>,
    Support1Vtbl,
    "IADLXGPUMetricsSupport1"
);
interface!(
    Object<Support2Vtbl>,
    Support2Vtbl,
    "IADLXGPUMetricsSupport2"
);
interface!(
    Object<Support3Vtbl>,
    Support3Vtbl,
    "IADLXGPUMetricsSupport3"
);
interface!(IADLXInterface, IADLXInterfaceVtbl, "IADLXInterface");
interface!(
    IADLXGPUTuningServices,
    IADLXGPUTuningServicesVtbl,
    "IADLXGPUTuningServices"
);
interface!(
    IADLXManualPowerTuning,
    IADLXManualPowerTuningVtbl,
    "IADLXManualPowerTuning"
);
interface!(Object<Metrics1Vtbl>, Metrics1Vtbl, "IADLXGPUMetrics1");
interface!(Object<Metrics2Vtbl>, Metrics2Vtbl, "IADLXGPUMetrics2");
interface!(Object<Metrics3Vtbl>, Metrics3Vtbl, "IADLXGPUMetrics3");

/// One acquired ADLX interface, released on drop, valid while the session lives.
pub struct Iface<'s, T: Interface> {
    ptr: NonNull<T>,
    session: &'s Session,
}

impl<'s, T: Interface> Iface<'s, T> {
    /// Takes ownership of one reference.
    ///
    /// # Safety
    /// `ptr` is null or an acquired reference to a live object of type `T` of `session`'s runtime.
    unsafe fn from_raw(session: &'s Session, ptr: *mut T) -> Option<Self> {
        NonNull::new(ptr).map(|ptr| Self { ptr, session })
    }

    fn as_ptr(&self) -> *mut T {
        self.ptr.as_ptr()
    }

    /// The object as `this` of a slot declared with another object type (same object, base or
    /// extended vtable).
    fn this<U>(&self) -> *mut U {
        self.ptr.as_ptr().cast()
    }

    fn vtbl(&self) -> &T::Vtbl {
        // SAFETY: the object is live (one reference held) and its first field is the vtable pointer
        // (Interface contract).
        let vtbl = unsafe { *self.ptr.as_ptr().cast::<*const T::Vtbl>() };
        // SAFETY: the vtable is static data of the runtime, valid while the object lives.
        unsafe { &*vtbl }
    }

    fn base_vtbl(&self) -> &IADLXInterfaceVtbl {
        // SAFETY: as in `vtbl`; every Interface vtable starts with the IADLXInterface slots.
        let vtbl = unsafe { *self.ptr.as_ptr().cast::<*const IADLXInterfaceVtbl>() };
        // SAFETY: as in `vtbl`.
        unsafe { &*vtbl }
    }

    /// `QueryInterface` for `U`; the result is a separate reference.
    pub fn query<U: Interface>(&self) -> Result<Iface<'s, U>, ADLX_RESULT> {
        let name = iid::wide(U::IID);
        let mut out: *mut c_void = std::ptr::null_mut();
        // SAFETY: the object is live, `name` is a NUL-terminated UTF-16 interface name that outlives
        // the call and `out` is a valid out pointer.
        let r = unsafe {
            (self.base_vtbl().QueryInterface)(
                self.this::<IADLXInterface>(),
                name.as_ptr(),
                &mut out,
            )
        };
        check(r)?;
        Ok(Iface {
            ptr: NonNull::new(out.cast::<U>()).ok_or(0)?,
            session: self.session,
        })
    }
}

impl<T: Interface> Drop for Iface<'_, T> {
    fn drop(&mut self) {
        // SAFETY: this Iface owns one reference to a live object; it is released exactly once.
        unsafe { (self.base_vtbl().Release)(self.this::<IADLXInterface>()) };
    }
}

/// Copies an ADLX string (owned by the interface) of at most [`MAX_STRING`] bytes.
fn read_string(get: impl FnOnce(*mut *const c_char) -> ADLX_RESULT) -> Result<String, ADLX_RESULT> {
    let mut p: *const c_char = std::ptr::null();
    check(get(&mut p))?;
    if p.is_null() {
        return Ok(String::new());
    }
    let mut bytes = Vec::new();
    for i in 0..MAX_STRING {
        // SAFETY: ADLX returns a NUL-terminated string owned by the live interface; the loop stops at
        // its NUL, so offset `i` lies inside it.
        let at = unsafe { p.add(i) };
        // SAFETY: `at` points inside the string (above).
        let b = unsafe { *at };
        if b == 0 {
            break;
        }
        bytes.push(b.cast_unsigned());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read<T: Copy + Default>(get: impl FnOnce(*mut T) -> ADLX_RESULT) -> Result<T, ADLX_RESULT> {
    let mut v = T::default();
    check(get(&mut v))?;
    Ok(v)
}

fn read_bool(get: impl FnOnce(*mut adlx_bool) -> ADLX_RESULT) -> Result<bool, ADLX_RESULT> {
    read::<adlx_bool>(get).map(|b| b != 0)
}

fn read_range(
    get: impl FnOnce(*mut adlx_int, *mut adlx_int) -> ADLX_RESULT,
) -> Result<(i32, i32), ADLX_RESULT> {
    let (mut lo, mut hi) = (0, 0);
    check(get(&mut lo, &mut hi))?;
    Ok((lo, hi))
}

/// Facts of one GPU (no serial number exists in the ADLX GPU interface; `UniqueId` and the BIOS part
/// number are not read).
#[derive(Clone, Debug, PartialEq)]
pub struct GpuInfo {
    pub name: Result<String, ADLX_RESULT>,
    pub vendor_id: Result<String, ADLX_RESULT>,
    pub device_id: Result<String, ADLX_RESULT>,
    pub revision_id: Result<String, ADLX_RESULT>,
    /// `ADLX_GPU_TYPE`: 0 undefined, 1 integrated, 2 discrete.
    pub gpu_type: Result<i32, ADLX_RESULT>,
    /// `TotalVRAM`, in ADLX "MB".
    pub total_vram_mb: Result<adlx_uint, ADLX_RESULT>,
    pub vram_type: Result<String, ADLX_RESULT>,
    /// `PNPString`: the device instance id.
    pub pnp: Result<String, ADLX_RESULT>,
}

pub struct Gpu<'s> {
    iface: Iface<'s, IADLXGPU>,
}

impl Gpu<'_> {
    pub fn info(&self) -> GpuInfo {
        let vt = self.iface.vtbl();
        let this = self.iface.as_ptr();
        // SAFETY (every call below): `this` is the live GPU object and the out pointer is valid for the
        // call; the slot signatures are the audited amd-adlx ones.
        GpuInfo {
            // SAFETY: see above.
            name: read_string(|p| unsafe { (vt.Name)(this, p) }),
            // SAFETY: see above.
            vendor_id: read_string(|p| unsafe { (vt.VendorId)(this, p) }),
            // SAFETY: see above.
            device_id: read_string(|p| unsafe { (vt.DeviceId)(this, p) }),
            // SAFETY: see above.
            revision_id: read_string(|p| unsafe { (vt.RevisionId)(this, p) }),
            // SAFETY: see above.
            gpu_type: read(|p| unsafe { (vt.Type)(this, p) }),
            // SAFETY: see above.
            total_vram_mb: read(|p| unsafe { (vt.TotalVRAM)(this, p) }),
            // SAFETY: see above.
            vram_type: read_string(|p| unsafe { (vt.VRAMType)(this, p) }),
            // SAFETY: see above.
            pnp: read_string(|p| unsafe { (vt.PNPString)(this, p) }),
        }
    }

    /// `PNPString` only: the device instance id, read at each sample to check the GPU order (SG3A-F14).
    pub fn pnp(&self) -> Result<String, ADLX_RESULT> {
        let vt = self.iface.vtbl();
        let this = self.iface.as_ptr();
        // SAFETY: `this` is the live GPU object and the out pointer is valid for the call; the slot signature is
        // the audited amd-adlx one (the same call as in `info`).
        read_string(|p| unsafe { (vt.PNPString)(this, p) })
    }
}

/// An inclusive `[min, max]` range with a step, as ADLX reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntRange {
    pub min: i32,
    pub max: i32,
    pub step: i32,
}

/// The support state of one metric.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetricSupport {
    pub metric: &'static str,
    /// `None` when the runtime's interface level does not have the metric.
    pub supported: Option<Result<bool, ADLX_RESULT>>,
    pub range: Option<Result<(i32, i32), ADLX_RESULT>>,
}

/// One metric of the current sample, in ADLX units.
#[derive(Clone, Debug, PartialEq)]
pub struct MetricValue {
    pub metric: &'static str,
    pub value: Result<f64, ADLX_RESULT>,
}

/// ADLX metric names (as `docs/design/sensors.md` §5.4 lists them) and their ADLX units.
pub const METRICS: [(&str, &str); 16] = [
    ("GPUUsage", "%"),
    ("GPUClockSpeed", "MHz"),
    ("GPUVRAMClockSpeed", "MHz"),
    ("GPUTemperature", "degC"),
    ("GPUHotspotTemperature", "degC"),
    ("GPUPower", "W"),
    ("GPUTotalBoardPower", "W"),
    ("GPUFanSpeed", "rpm"),
    ("GPUVRAM", "MB"),
    ("GPUVoltage", "mV"),
    ("GPUIntakeTemperature", "degC"),
    ("GPUMemoryTemperature", "degC"),
    ("NPUFrequency", "MHz"),
    ("NPUActivityLevel", "%"),
    ("GPUSharedMemory", "MB"),
    ("GPUFanDuty", "%"),
];

/// The highest `IADLXGPUMetricsSupportN` / `IADLXGPUMetricsN` level the runtime returned (0 = base).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Levels {
    pub support: u8,
    pub metrics: u8,
}

pub struct Performance<'s> {
    iface: Iface<'s, IADLXPerformanceMonitoringServices>,
}

macro_rules! support {
    ($out:ident, $vt:expr, $this:expr, $name:literal, $is:ident, $range:ident) => {
        $out.push(MetricSupport {
            metric: $name,
            // SAFETY: `$this` is the live support object of this vtable; the out pointer is valid.
            supported: Some(read_bool(|p| unsafe { ($vt.$is)($this, p) })),
            // SAFETY: as above, two valid out pointers.
            range: Some(read_range(|lo, hi| unsafe { ($vt.$range)($this, lo, hi) })),
        })
    };
}

macro_rules! value {
    ($out:ident, $vt:expr, $this:expr, $name:literal, $get:ident, $t:ty) => {
        $out.push(MetricValue {
            metric: $name,
            // SAFETY: `$this` is the live metrics object of this vtable; the out pointer is valid.
            value: read::<$t>(|p| unsafe { ($vt.$get)($this, p) }).map(f64::from),
        })
    };
}

impl<'s> Performance<'s> {
    fn range(
        &self,
        get: impl FnOnce(*mut ADLX_IntRange) -> ADLX_RESULT,
    ) -> Result<IntRange, ADLX_RESULT> {
        let mut r = ADLX_IntRange {
            minValue: 0,
            maxValue: 0,
            step: 0,
        };
        check(get(&mut r))?;
        Ok(IntRange {
            min: r.minValue,
            max: r.maxValue,
            step: r.step,
        })
    }

    /// `GetSamplingIntervalRange`, in ms.
    pub fn sampling_interval_range(&self) -> Result<IntRange, ADLX_RESULT> {
        let vt = self.iface.vtbl();
        let this = self.iface.as_ptr();
        // SAFETY: `this` is the live services object and the out pointer is valid.
        self.range(|p| unsafe { (vt.GetSamplingIntervalRange)(this, p) })
    }

    /// `GetSamplingInterval`, in ms.
    pub fn sampling_interval(&self) -> Result<i32, ADLX_RESULT> {
        let vt = self.iface.vtbl();
        let this = self.iface.as_ptr();
        // SAFETY: as above.
        read(|p| unsafe { (vt.GetSamplingInterval)(this, p) })
    }

    /// `GetMaxPerformanceMetricsHistorySizeRange`, in s.
    pub fn history_size_range(&self) -> Result<IntRange, ADLX_RESULT> {
        let vt = self.iface.vtbl();
        let this = self.iface.as_ptr();
        // SAFETY: as above.
        self.range(|p| unsafe { (vt.GetMaxPerformanceMetricsHistorySizeRange)(this, p) })
    }

    /// The support map of `gpu`: every metric of [`METRICS`] with its supported flag and range, from
    /// the highest `IADLXGPUMetricsSupportN` the runtime returns.
    pub fn support(&self, gpu: &Gpu<'s>) -> Result<(Vec<MetricSupport>, u8), ADLX_RESULT> {
        let vt = self.iface.vtbl();
        let mut raw: *mut IADLXGPUMetricsSupport = std::ptr::null_mut();
        // SAFETY: both objects are live and `raw` is a valid out pointer.
        let r = unsafe {
            (vt.GetSupportedGPUMetrics)(self.iface.as_ptr(), gpu.iface.as_ptr(), &mut raw)
        };
        check(r)?;
        // SAFETY: the call returned an acquired IADLXGPUMetricsSupport (or null, refused).
        let base = unsafe { Iface::from_raw(self.session(), raw) }.ok_or(0)?;
        let mut out = Vec::new();
        let bv = base.vtbl();
        let this = base.as_ptr();
        support!(
            out,
            bv,
            this,
            "GPUUsage",
            IsSupportedGPUUsage,
            GetGPUUsageRange
        );
        support!(
            out,
            bv,
            this,
            "GPUClockSpeed",
            IsSupportedGPUClockSpeed,
            GetGPUClockSpeedRange
        );
        support!(
            out,
            bv,
            this,
            "GPUVRAMClockSpeed",
            IsSupportedGPUVRAMClockSpeed,
            GetGPUVRAMClockSpeedRange
        );
        support!(
            out,
            bv,
            this,
            "GPUTemperature",
            IsSupportedGPUTemperature,
            GetGPUTemperatureRange
        );
        support!(
            out,
            bv,
            this,
            "GPUHotspotTemperature",
            IsSupportedGPUHotspotTemperature,
            GetGPUHotspotTemperatureRange
        );
        support!(
            out,
            bv,
            this,
            "GPUPower",
            IsSupportedGPUPower,
            GetGPUPowerRange
        );
        support!(
            out,
            bv,
            this,
            "GPUTotalBoardPower",
            IsSupportedGPUTotalBoardPower,
            GetGPUTotalBoardPowerRange
        );
        support!(
            out,
            bv,
            this,
            "GPUFanSpeed",
            IsSupportedGPUFanSpeed,
            GetGPUFanSpeedRange
        );
        support!(
            out,
            bv,
            this,
            "GPUVRAM",
            IsSupportedGPUVRAM,
            GetGPUVRAMRange
        );
        support!(
            out,
            bv,
            this,
            "GPUVoltage",
            IsSupportedGPUVoltage,
            GetGPUVoltageRange
        );
        support!(
            out,
            bv,
            this,
            "GPUIntakeTemperature",
            IsSupportedGPUIntakeTemperature,
            GetGPUIntakeTemperatureRange
        );
        let level = if let Ok(s3) = base.query::<Object<Support3Vtbl>>() {
            let v = s3.vtbl();
            support_added(
                &mut out,
                s3.this(),
                &v.added1,
                Some(&v.added2),
                Some(&v.added3),
            );
            3
        } else if let Ok(s2) = base.query::<Object<Support2Vtbl>>() {
            let v = s2.vtbl();
            support_added(&mut out, s2.this(), &v.added1, Some(&v.added2), None);
            2
        } else if let Ok(s1) = base.query::<Object<Support1Vtbl>>() {
            let v = s1.vtbl();
            support_added(&mut out, s1.this(), &v.added1, None, None);
            1
        } else {
            support_added_missing(&mut out, 0);
            0
        };
        Ok((out, level))
    }

    /// One current sample of `gpu` (`GetCurrentGPUMetrics`): the ADLX timestamp in ms and every metric of
    /// [`METRICS`] the runtime's highest `IADLXGPUMetricsN` has, supported or not (an unsupported one
    /// reads as its error code).
    pub fn current(&self, gpu: &Gpu<'s>) -> Result<(i64, Vec<MetricValue>, u8), ADLX_RESULT> {
        let vt = self.iface.vtbl();
        let mut raw: *mut IADLXGPUMetrics = std::ptr::null_mut();
        // SAFETY: both objects are live and `raw` is a valid out pointer.
        let r =
            unsafe { (vt.GetCurrentGPUMetrics)(self.iface.as_ptr(), gpu.iface.as_ptr(), &mut raw) };
        check(r)?;
        // SAFETY: the call returned an acquired IADLXGPUMetrics (or null, refused).
        let base = unsafe { Iface::from_raw(self.session(), raw) }.ok_or(0)?;
        let bv = base.vtbl();
        let this = base.as_ptr();
        // SAFETY: `this` is the live metrics object and the out pointer is valid.
        let stamp = read::<adlx_int64>(|p| unsafe { (bv.TimeStamp)(this, p) })?;
        let mut out = Vec::new();
        value!(out, bv, this, "GPUUsage", GPUUsage, adlx_double);
        value!(out, bv, this, "GPUClockSpeed", GPUClockSpeed, adlx_int);
        value!(
            out,
            bv,
            this,
            "GPUVRAMClockSpeed",
            GPUVRAMClockSpeed,
            adlx_int
        );
        value!(out, bv, this, "GPUTemperature", GPUTemperature, adlx_double);
        value!(
            out,
            bv,
            this,
            "GPUHotspotTemperature",
            GPUHotspotTemperature,
            adlx_double
        );
        value!(out, bv, this, "GPUPower", GPUPower, adlx_double);
        value!(
            out,
            bv,
            this,
            "GPUTotalBoardPower",
            GPUTotalBoardPower,
            adlx_double
        );
        value!(out, bv, this, "GPUFanSpeed", GPUFanSpeed, adlx_int);
        value!(out, bv, this, "GPUVRAM", GPUVRAM, adlx_int);
        value!(out, bv, this, "GPUVoltage", GPUVoltage, adlx_int);
        value!(
            out,
            bv,
            this,
            "GPUIntakeTemperature",
            GPUIntakeTemperature,
            adlx_double
        );
        let level = if let Ok(m3) = base.query::<Object<Metrics3Vtbl>>() {
            let v = m3.vtbl();
            metrics_added(
                &mut out,
                m3.this(),
                &v.added1,
                Some(&v.added2),
                Some(&v.added3),
            );
            3
        } else if let Ok(m2) = base.query::<Object<Metrics2Vtbl>>() {
            let v = m2.vtbl();
            metrics_added(&mut out, m2.this(), &v.added1, Some(&v.added2), None);
            2
        } else if let Ok(m1) = base.query::<Object<Metrics1Vtbl>>() {
            let v = m1.vtbl();
            metrics_added(&mut out, m1.this(), &v.added1, None, None);
            1
        } else {
            0
        };
        Ok((stamp, out, level))
    }

    fn session(&self) -> &'s Session {
        self.iface.session
    }
}

fn support_added(
    out: &mut Vec<MetricSupport>,
    this: *mut c_void,
    a1: &SupportAdded1,
    a2: Option<&SupportAdded2>,
    a3: Option<&SupportAdded3>,
) {
    support!(
        out,
        a1,
        this,
        "GPUMemoryTemperature",
        IsSupportedGPUMemoryTemperature,
        GetGPUMemoryTemperatureRange
    );
    support!(
        out,
        a1,
        this,
        "NPUFrequency",
        IsSupportedNPUFrequency,
        GetNPUFrequencyRange
    );
    support!(
        out,
        a1,
        this,
        "NPUActivityLevel",
        IsSupportedNPUActivityLevel,
        GetNPUActivityLevelRange
    );
    match a2 {
        Some(a2) => support!(
            out,
            a2,
            this,
            "GPUSharedMemory",
            IsSupportedGPUSharedMemory,
            GetGPUSharedMemoryRange
        ),
        None => support_added_missing(out, 14),
    }
    match a3 {
        Some(a3) => support!(
            out,
            a3,
            this,
            "GPUFanDuty",
            IsSupportedGPUFanDuty,
            GetGPUFanDutyRange
        ),
        None => support_added_missing(out, 15),
    }
}

/// Records the metrics of [`METRICS`] from index `from` on as absent from the runtime's interface level.
fn support_added_missing(out: &mut Vec<MetricSupport>, from: usize) {
    for (name, _) in METRICS.iter().skip(from) {
        if out.iter().all(|m| m.metric != *name) {
            out.push(MetricSupport {
                metric: name,
                supported: None,
                range: None,
            });
        }
    }
}

fn metrics_added(
    out: &mut Vec<MetricValue>,
    this: *mut c_void,
    a1: &MetricsAdded1,
    a2: Option<&MetricsAdded2>,
    a3: Option<&MetricsAdded3>,
) {
    value!(
        out,
        a1,
        this,
        "GPUMemoryTemperature",
        GPUMemoryTemperature,
        adlx_double
    );
    value!(out, a1, this, "NPUFrequency", NPUFrequency, adlx_int);
    value!(
        out,
        a1,
        this,
        "NPUActivityLevel",
        NPUActivityLevel,
        adlx_int
    );
    if let Some(a2) = a2 {
        value!(out, a2, this, "GPUSharedMemory", GPUSharedMemory, adlx_int);
    }
    if let Some(a3) = a3 {
        value!(out, a3, this, "GPUFanDuty", GPUFanDuty, adlx_int);
    }
}

/// The manual power limit of one GPU, as ADLX reports it: percentages of the card's default limit
/// (`IADLXManualPowerTuning`), never watts. The caller converts with the board-power sensor's range
/// maximum, which is the watt value of `range.max` percent (GP-06, probed 2026-10-17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerLimit {
    /// `GetPowerLimitRange`: the slider's range and step, in %.
    pub range: IntRange,
    /// `GetPowerLimit`: the current setting, in %.
    pub current_pct: i32,
}

/// The GPU tuning services, read-only (see [`Session::tuning`]).
pub struct Tuning<'s> {
    iface: Iface<'s, IADLXGPUTuningServices>,
}

impl Tuning<'_> {
    /// Whether manual power tuning is supported for `gpu`, and if so its range and current value.
    /// `Ok(None)` when unsupported. Only getters are called; `SetPowerLimit` and `SetTDCLimit` of the
    /// same vtable are never called.
    pub fn power_limit(&self, gpu: &Gpu<'_>) -> Result<Option<PowerLimit>, ADLX_RESULT> {
        let vt = self.iface.vtbl();
        let this = self.iface.as_ptr();
        // SAFETY: both objects are live and the out pointer is valid.
        let supported = read_bool(|p| unsafe {
            (vt.IsSupportedManualPowerTuning)(this, gpu.iface.as_ptr(), p)
        })?;
        if !supported {
            return Ok(None);
        }
        let mut raw: *mut IADLXInterface = std::ptr::null_mut();
        // SAFETY: both objects are live and `raw` is a valid out pointer.
        let r = unsafe { (vt.GetManualPowerTuning)(this, gpu.iface.as_ptr(), &mut raw) };
        check(r)?;
        // SAFETY: the call returned an acquired interface (or null, refused by from_raw).
        let base =
            unsafe { Iface::<IADLXInterface>::from_raw(self.iface.session, raw) }.ok_or(0)?;
        let tuning = base.query::<IADLXManualPowerTuning>()?;
        let vt = tuning.vtbl();
        let this = tuning.as_ptr();
        let mut range = ADLX_IntRange {
            minValue: 0,
            maxValue: 0,
            step: 0,
        };
        // SAFETY: `this` is the live tuning object and `range` is a valid out pointer.
        check(unsafe { (vt.GetPowerLimitRange)(this, &mut range) })?;
        // SAFETY: as above.
        let current_pct = read(|p| unsafe { (vt.GetPowerLimit)(this, p) })?;
        Ok(Some(PowerLimit {
            range: IntRange {
                min: range.minValue,
                max: range.maxValue,
                step: range.step,
            },
            current_pct,
        }))
    }
}
