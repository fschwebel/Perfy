//! Ryzen Master Monitoring SDK shim, Rust side: the fixed-layout record of `shim/rm_shim.h` and, with
//! feature `rmsdk`, the calls into the first-party C++ shim (`shim/rm_shim.cpp`). Without the feature
//! every entry point reports [`ShimError::BuiltWithoutFeature`].
//!
//! The helper (M4b) verifies and loads `Device.dll`, then `Platform.dll`, through
//! `perfy_win::vendor::load`, looks up `GetPlatform` (under both export names) and passes its address to
//! [`Shim::init`]. Vendor FFI is allowed in this crate only for this purpose.

// Shared by `rm_probe` and the `--helper rmsdk` process of `perfy-broker` (M4b); each binary uses a part.
#![allow(dead_code)]

use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::NonNull;

/// `PERFY_RM_ABI_VERSION`.
pub const ABI_VERSION: u32 = 1;
/// `PERFY_RM_MAX_CORES`.
pub const MAX_CORES: usize = 64;

/// `PERFY_RM_HAS_*` bits of [`CpuRecord::array_flags`].
pub const HAS_EFFECTIVE_FREQ: u32 = 0x1;
pub const HAS_C0_RESIDENCY: u32 = 0x2;
pub const HAS_CURRENT_FREQ: u32 = 0x4;
pub const HAS_CURRENT_TEMP: u32 = 0x8;

/// Mirror of `PerfyRmCpuRecord` (`shim/rm_shim.h`); `rm_shim.cpp` asserts the same size and offsets.
/// Values are raw SDK values: -1 means "not available".
#[repr(C)]
#[derive(Clone, Debug, PartialEq)]
pub struct CpuRecord {
    pub abi_version: u32,
    pub sdk_status: i32,
    pub oc_mode: u32,
    pub core_count: u32,
    pub cores_reported: u32,
    pub array_flags: u32,
    pub peak_core_voltage: f64,
    pub peak_core_voltage_1: f64,
    pub soc_voltage: f64,
    pub temperature: f64,
    pub avg_core_voltage: f64,
    pub avg_core_voltage_1: f64,
    pub peak_speed: f64,
    pub ppt_limit: f32,
    pub ppt_value: f32,
    pub tdc_limit_vdd: f32,
    pub tdc_value_vdd: f32,
    pub tdc_value_vdd_1: f32,
    pub edc_limit_vdd: f32,
    pub edc_value_vdd: f32,
    pub edc_value_vdd_1: f32,
    pub chtc_limit: f32,
    pub fclk_p0_freq: f32,
    pub cclk_fmax: f32,
    pub tdc_limit_soc: f32,
    pub tdc_value_soc: f32,
    pub edc_limit_soc: f32,
    pub edc_value_soc: f32,
    pub vddcr_vdd_power: f32,
    pub vddcr_soc_power: f32,
    pub tdc_limit_ccd: f32,
    pub tdc_value_ccd: f32,
    pub edc_limit_ccd: f32,
    pub edc_value_ccd: f32,
    pub reserved: u32,
    pub effective_freq: [f64; MAX_CORES],
    pub c0_residency: [f64; MAX_CORES],
    pub current_freq: [f64; MAX_CORES],
    pub current_temp: [f64; MAX_CORES],
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<CpuRecord>() == 2216);
    assert!(offset_of!(CpuRecord, peak_core_voltage) == 24);
    assert!(offset_of!(CpuRecord, ppt_limit) == 80);
    assert!(offset_of!(CpuRecord, edc_value_ccd) == 160);
    assert!(offset_of!(CpuRecord, effective_freq) == 168);
    assert!(offset_of!(CpuRecord, c0_residency) == 680);
    assert!(offset_of!(CpuRecord, current_freq) == 1192);
    assert!(offset_of!(CpuRecord, current_temp) == 1704);
};

impl CpuRecord {
    /// An all-zero record (what the shim writes before filling it).
    pub fn zeroed() -> Self {
        Self {
            abi_version: 0,
            sdk_status: 0,
            oc_mode: 0,
            core_count: 0,
            cores_reported: 0,
            array_flags: 0,
            peak_core_voltage: 0.0,
            peak_core_voltage_1: 0.0,
            soc_voltage: 0.0,
            temperature: 0.0,
            avg_core_voltage: 0.0,
            avg_core_voltage_1: 0.0,
            peak_speed: 0.0,
            ppt_limit: 0.0,
            ppt_value: 0.0,
            tdc_limit_vdd: 0.0,
            tdc_value_vdd: 0.0,
            tdc_value_vdd_1: 0.0,
            edc_limit_vdd: 0.0,
            edc_value_vdd: 0.0,
            edc_value_vdd_1: 0.0,
            chtc_limit: 0.0,
            fclk_p0_freq: 0.0,
            cclk_fmax: 0.0,
            tdc_limit_soc: 0.0,
            tdc_value_soc: 0.0,
            edc_limit_soc: 0.0,
            edc_value_soc: 0.0,
            vddcr_vdd_power: 0.0,
            vddcr_soc_power: 0.0,
            tdc_limit_ccd: 0.0,
            tdc_value_ccd: 0.0,
            edc_limit_ccd: 0.0,
            edc_value_ccd: 0.0,
            reserved: 0,
            effective_freq: [0.0; MAX_CORES],
            c0_residency: [0.0; MAX_CORES],
            current_freq: [0.0; MAX_CORES],
            current_temp: [0.0; MAX_CORES],
        }
    }

    /// The valid part of a per-core array (`core_count` entries, at most [`MAX_CORES`]).
    pub fn cores<'a>(&self, array: &'a [f64; MAX_CORES]) -> &'a [f64] {
        let n = usize::try_from(self.core_count)
            .unwrap_or(MAX_CORES)
            .min(MAX_CORES);
        array.get(..n).unwrap_or(&[])
    }
}

/// `PERFY_RM_DIAG_VERSION`, `PERFY_RM_DIAG_MAX_EVENTS`, `PERFY_RM_DIAG_TEXT`.
pub const DIAG_VERSION: u32 = 1;
pub const DIAG_MAX_EVENTS: usize = 16;
pub const DIAG_TEXT: usize = 120;

/// `PERFY_RM_STAGE_*`: the last stage [`Shim::init_diag`] entered.
pub const STAGE_NONE: i32 = 0;
pub const STAGE_GET_PLATFORM: i32 = 1;
pub const STAGE_INIT: i32 = 2;
pub const STAGE_GET_DEVICE: i32 = 3;
pub const STAGE_DONE: i32 = 4;
/// [`Shim::read_cpu_diag`]: `GetCPUParameters` (#148).
pub const STAGE_READ: i32 = 5;

/// `PERFY_RM_EVENT_*`.
pub const EVENT_DEBUG_STRING: u32 = 1;
pub const EVENT_EXCEPTION: u32 = 2;

/// `AOD_DEVICE_TYPE::dtCPU` of the SDK headers.
pub const DEVICE_TYPE_CPU: u32 = 0;
/// `PerfyRmInitDiag::device_type` when no device was obtained.
pub const NO_DEVICE: u32 = u32::MAX;
/// `PerfyRmInitDiag::events_seen` when the vectored handler could not be registered.
pub const NO_HANDLER: u32 = u32::MAX;

/// Mirror of `PerfyRmDiagEvent`: one first-chance event seen while the SDK initialised.
#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagEvent {
    pub kind: u32,
    pub code: u32,
    /// C++ exception: the image base of the throwing module; otherwise the exception address.
    pub origin: u64,
    pub text: [u8; DIAG_TEXT],
}

impl DiagEvent {
    /// The debug-string text (printable ASCII by construction; anything else is dropped).
    pub fn text(&self) -> String {
        self.text
            .iter()
            .take_while(|b| **b != 0)
            .filter(|b| (0x20..0x7f).contains(*b))
            .map(|b| char::from(*b))
            .collect()
    }
}

/// Mirror of `PerfyRmInitDiag` (`shim/rm_shim.h`); `rm_shim.cpp` asserts the same size and offsets.
#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitDiag {
    pub diag_version: u32,
    pub stage: i32,
    pub result: i32,
    /// `IPlatform::Init`: 1 true, 0 false, -1 not reached or did not return.
    pub init_returned: i32,
    /// `GetLastError` right after `IPlatform::Init` (set to 0 before the call).
    pub last_error: u32,
    pub init_ms: u32,
    pub device_type: u32,
    pub events_seen: u32,
    pub events_stored: u32,
    pub seh_code: u32,
    pub events: [DiagEvent; DIAG_MAX_EVENTS],
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<DiagEvent>() == 136);
    assert!(offset_of!(DiagEvent, text) == 16);
    assert!(size_of::<InitDiag>() == 2216);
    assert!(offset_of!(InitDiag, events) == 40);
};

impl InitDiag {
    /// An all-zero record (the shim zeroes it again before filling it).
    pub fn zeroed() -> Self {
        const EMPTY: DiagEvent = DiagEvent {
            kind: 0,
            code: 0,
            origin: 0,
            text: [0; DIAG_TEXT],
        };
        Self {
            diag_version: 0,
            stage: STAGE_NONE,
            result: 0,
            init_returned: -1,
            last_error: 0,
            init_ms: 0,
            device_type: NO_DEVICE,
            events_seen: 0,
            events_stored: 0,
            seh_code: 0,
            events: [EMPTY; DIAG_MAX_EVENTS],
        }
    }

    /// The stored events (at most [`DIAG_MAX_EVENTS`]).
    pub fn events(&self) -> &[DiagEvent] {
        let n = usize::try_from(self.events_stored)
            .unwrap_or(DIAG_MAX_EVENTS)
            .min(DIAG_MAX_EVENTS);
        self.events.get(..n).unwrap_or(&[])
    }

    /// The name of the last stage entered.
    pub fn stage_name(&self) -> &'static str {
        match self.stage {
            STAGE_NONE => "none",
            STAGE_GET_PLATFORM => "GetPlatform",
            STAGE_INIT => "Init",
            STAGE_GET_DEVICE => "GetDevice",
            STAGE_DONE => "done",
            STAGE_READ => "GetCPUParameters",
            _ => "unknown",
        }
    }
}

/// `PERFY_RM_NOT_CALLED`: an identity getter that was not called (an earlier one threw).
pub const NOT_CALLED: i32 = i32::MIN;

/// Mirror of `PerfyRmCpuIdentity` (#148): the CPU device's read-only identity getters. Each status is the
/// getter's return value (`ICPUEx.h` documents 0 success and -1 failure; any other value is kept as returned) or
/// [`NOT_CALLED`]; a value means
/// something only with status 0.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuIdentity {
    pub core_count_status: i32,
    pub core_count: u32,
    pub family_status: i32,
    pub family: u32,
    pub model_status: i32,
    pub model: u32,
    pub stepping_status: i32,
    pub stepping: u32,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<CpuIdentity>() == 32);
    assert!(offset_of!(CpuIdentity, stepping) == 28);
};

/// Failure of a shim call (the `PERFY_RM_E_*` codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShimError {
    /// Built without feature `rmsdk` (reason code `BuiltWithoutFeature`).
    BuiltWithoutFeature,
    /// A second [`Shim`] while one is alive.
    AlreadyActive,
    Argument,
    State,
    InitFailed,
    NoCpu,
    /// `GetCPUParameters` returned this status.
    Sdk(i32),
    CppException,
    /// A structured exception with this code; the shim is poisoned and the helper must exit.
    Seh(u32),
    Poisoned,
    /// A code the Rust side does not know (ABI mismatch).
    Unknown(i32),
}

impl ShimError {
    fn from_code(code: i32, sdk_status: i32, seh_code: u32) -> Self {
        match code {
            1 => Self::Argument,
            2 => Self::State,
            3 => Self::InitFailed,
            4 => Self::NoCpu,
            5 => Self::Sdk(sdk_status),
            6 => Self::CppException,
            7 => Self::Seh(seh_code),
            8 => Self::Poisoned,
            other => Self::Unknown(other),
        }
    }

    /// Whether the helper process must exit (the SDK state is unknown).
    pub fn is_fatal(self) -> bool {
        matches!(self, Self::Seh(_) | Self::Poisoned)
    }
}

/// The marker of a build that carries the shim (feature `rmsdk`), empty otherwise. `perfy-broker --version` and
/// rm_probe's report print it, so its bytes stay in the executable; `cargo xtask msi` and `cargo xtask hardening`
/// look for them (`RMSDK_MARKER`, xtask/src/msi.rs), since the C++ runtime is linked into the executable (DEC-186)
/// and no import shows the shim any more.
#[cfg(feature = "rmsdk")]
pub const SHIM_MARKER: &str = "perfy-rmsdk-shim/1";
#[cfg(not(feature = "rmsdk"))]
pub const SHIM_MARKER: &str = "";

#[cfg(feature = "rmsdk")]
mod ffi {
    use super::CpuRecord;
    use std::ffi::c_void;

    // First-party C ABI of shim/rm_shim.h, compiled by build.rs into the static library perfy_rm_shim.
    #[link(name = "perfy_rm_shim", kind = "static")]
    unsafe extern "C" {
        pub fn perfy_rm_init(get_platform: *mut c_void) -> i32;
        pub fn perfy_rm_init_diag(get_platform: *mut c_void, diag: *mut super::InitDiag) -> i32;
        pub fn perfy_rm_diag_info(out: *mut u32);
        pub fn perfy_rm_read_cpu(out: *mut CpuRecord) -> i32;
        pub fn perfy_rm_read_cpu_diag(out: *mut CpuRecord, diag: *mut super::InitDiag) -> i32;
        pub fn perfy_rm_cpu_identity(out: *mut super::CpuIdentity) -> i32;
        pub fn perfy_rm_shutdown() -> i32;
        pub safe fn perfy_rm_seh_code() -> u32;
        pub fn perfy_rm_abi_info(out: *mut u32);
    }
}

/// The layout the shim was compiled with: ABI version, record size, `sizeof(CPUParameters)` and
/// `sizeof(EffectiveFreqData)` of the SDK headers used.
#[cfg(feature = "rmsdk")]
pub fn abi_info() -> [u32; 4] {
    let mut out = [0u32; 4];
    // SAFETY: `out` is a writable array of the 4 u32 the function writes; it calls nothing else.
    unsafe { ffi::perfy_rm_abi_info(out.as_mut_ptr()) };
    out
}

/// The diagnostics layout the shim was compiled with: version, `sizeof(PerfyRmInitDiag)` and
/// `sizeof(PerfyRmDiagEvent)`.
#[cfg(feature = "rmsdk")]
pub fn diag_info() -> [u32; 3] {
    let mut out = [0u32; 3];
    // SAFETY: `out` is a writable array of the 3 u32 the function writes; it calls nothing else.
    unsafe { ffi::perfy_rm_diag_info(out.as_mut_ptr()) };
    out
}

/// Only one shim may be initialised per process (its C++ state is global).
#[cfg(feature = "rmsdk")]
static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An initialised SDK. Neither `Send` nor `Sync`: the shim is single-threaded. Dropping it calls
/// `IPlatform::UnInit`.
#[derive(Debug)]
pub struct Shim {
    _single_thread: PhantomData<*mut ()>,
}

impl Shim {
    /// Initialises the SDK through the shim.
    ///
    /// # Safety
    ///
    /// `get_platform` must be the address of a function with the signature `IPlatform& GetPlatform(void)`
    /// (Platform.dll's export, or the tests' fake), in a module that stays loaded while the returned
    /// value and every record read through it are in use.
    #[cfg(feature = "rmsdk")]
    pub unsafe fn init(get_platform: NonNull<c_void>) -> Result<Self, ShimError> {
        // SAFETY: the caller's guarantees are those of `init_diag`.
        unsafe { Self::init_diag(get_platform) }.0
    }

    /// [`Shim::init`] with the shim's diagnostics (M0b.5b): the stage reached, `Init`'s return value,
    /// `GetLastError` right after it, its duration, the CPU device type and the first-chance events
    /// (exceptions and `OutputDebugString` texts of every thread) seen while it ran. The diagnostics
    /// are returned whatever the outcome.
    ///
    /// # Safety
    ///
    /// As [`Shim::init`].
    #[cfg(feature = "rmsdk")]
    pub unsafe fn init_diag(
        get_platform: NonNull<c_void>,
    ) -> (Result<Self, ShimError>, Box<InitDiag>) {
        let mut diag = Box::new(InitDiag::zeroed());
        if ACTIVE.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return (Err(ShimError::AlreadyActive), diag);
        }
        // SAFETY: the caller guarantees that `get_platform` is a GetPlatform-compatible function that
        // stays loaded; `diag` is a valid, writable InitDiag whose layout matches PerfyRmInitDiag (size
        // and offsets asserted on both sides); the shim contains every C++ and structured exception, and
        // no other shim call runs concurrently (ACTIVE was false, and Shim is neither Send nor Sync).
        let code = unsafe { ffi::perfy_rm_init_diag(get_platform.as_ptr(), &mut *diag) };
        if code != 0 {
            ACTIVE.store(false, std::sync::atomic::Ordering::Release);
            return (
                Err(ShimError::from_code(code, 0, ffi::perfy_rm_seh_code())),
                diag,
            );
        }
        (
            Ok(Self {
                _single_thread: PhantomData,
            }),
            diag,
        )
    }

    /// Without feature `rmsdk`: always [`ShimError::BuiltWithoutFeature`].
    ///
    /// # Safety
    ///
    /// None needed (nothing is called); the signature matches the feature build.
    #[cfg(not(feature = "rmsdk"))]
    pub unsafe fn init(_get_platform: NonNull<c_void>) -> Result<Self, ShimError> {
        Err(ShimError::BuiltWithoutFeature)
    }

    /// Without feature `rmsdk`: [`ShimError::BuiltWithoutFeature`] and an empty record.
    ///
    /// # Safety
    ///
    /// None needed (nothing is called); the signature matches the feature build.
    #[cfg(not(feature = "rmsdk"))]
    pub unsafe fn init_diag(
        _get_platform: NonNull<c_void>,
    ) -> (Result<Self, ShimError>, Box<InitDiag>) {
        (
            Err(ShimError::BuiltWithoutFeature),
            Box::new(InitDiag::zeroed()),
        )
    }

    /// One `GetCPUParameters` sample, copied out of SDK memory by the shim.
    #[cfg(feature = "rmsdk")]
    pub fn read_cpu(&mut self) -> Result<Box<CpuRecord>, ShimError> {
        let mut record = Box::new(CpuRecord::zeroed());
        // SAFETY: `record` is a valid, writable CpuRecord whose layout matches PerfyRmCpuRecord (size and
        // offsets asserted on both sides); `&mut self` serialises shim calls.
        let code = unsafe { ffi::perfy_rm_read_cpu(&mut *record) };
        if code != 0 {
            return Err(ShimError::from_code(
                code,
                record.sdk_status,
                ffi::perfy_rm_seh_code(),
            ));
        }
        if record.abi_version != ABI_VERSION {
            return Err(ShimError::Unknown(-1));
        }
        Ok(record)
    }

    /// Without feature `rmsdk`: unreachable in practice ([`Shim::init`] never succeeds).
    #[cfg(not(feature = "rmsdk"))]
    pub fn read_cpu(&mut self) -> Result<Box<CpuRecord>, ShimError> {
        Err(ShimError::BuiltWithoutFeature)
    }

    /// [`Shim::read_cpu`] with diagnostics (#148, `rm_probe` only): the first-chance events (exceptions and
    /// `OutputDebugString` texts of every thread) seen while `GetCPUParameters` ran, `GetLastError` right after
    /// it and its duration (in `InitDiag::last_error` and `init_ms`; stage [`STAGE_READ`]). The diagnostics are
    /// returned whatever the outcome.
    #[cfg(feature = "rmsdk")]
    pub fn read_cpu_diag(&mut self) -> (Result<Box<CpuRecord>, ShimError>, Box<InitDiag>) {
        let mut record = Box::new(CpuRecord::zeroed());
        let mut diag = Box::new(InitDiag::zeroed());
        // SAFETY: `record` and `diag` are valid, writable values whose layouts match PerfyRmCpuRecord and
        // PerfyRmInitDiag (size and offsets asserted on both sides); `&mut self` serialises shim calls.
        let code = unsafe { ffi::perfy_rm_read_cpu_diag(&mut *record, &mut *diag) };
        if code != 0 {
            let e = ShimError::from_code(code, record.sdk_status, ffi::perfy_rm_seh_code());
            return (Err(e), diag);
        }
        if record.abi_version != ABI_VERSION {
            return (Err(ShimError::Unknown(-1)), diag);
        }
        (Ok(record), diag)
    }

    /// Without feature `rmsdk`: unreachable in practice ([`Shim::init`] never succeeds).
    #[cfg(not(feature = "rmsdk"))]
    pub fn read_cpu_diag(&mut self) -> (Result<Box<CpuRecord>, ShimError>, Box<InitDiag>) {
        (
            Err(ShimError::BuiltWithoutFeature),
            Box::new(InitDiag::zeroed()),
        )
    }

    /// The CPU device's identity through its read-only getters (#148, `rm_probe` only). `Err` only when the shim
    /// call itself failed (a getter's failure is its status in the record).
    #[cfg(feature = "rmsdk")]
    pub fn cpu_identity(&mut self) -> Result<CpuIdentity, ShimError> {
        let mut out = CpuIdentity::default();
        // SAFETY: `out` is a valid, writable CpuIdentity whose layout matches PerfyRmCpuIdentity (size and
        // offsets asserted on both sides); `&mut self` serialises shim calls.
        let code = unsafe { ffi::perfy_rm_cpu_identity(&mut out) };
        if code != 0 {
            return Err(ShimError::from_code(code, 0, ffi::perfy_rm_seh_code()));
        }
        Ok(out)
    }

    /// Without feature `rmsdk`: unreachable in practice ([`Shim::init`] never succeeds).
    #[cfg(not(feature = "rmsdk"))]
    pub fn cpu_identity(&mut self) -> Result<CpuIdentity, ShimError> {
        Err(ShimError::BuiltWithoutFeature)
    }
}

impl Drop for Shim {
    fn drop(&mut self) {
        #[cfg(feature = "rmsdk")]
        {
            // SAFETY: the shim was initialised by `init` and `&mut self` serialises shim calls; the
            // result is ignored because nothing more can be done at this point.
            let _ = unsafe { ffi::perfy_rm_shutdown() };
            ACTIVE.store(false, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Test support: runs one test of this test binary alone in a new process (M0b5B-F08, as SG1S-F09 in
/// perfy-win). The shim's state is process-wide (one active shim, permanent poisoning), so a test that
/// initialises it holds only in a process where no other shim test ran: nextest gives each test its own
/// process, `cargo test` runs them all in one.
#[cfg(test)]
pub(crate) mod fresh {
    const ENV: &str = "PERFY_BROKER_FRESH_TEST";

    /// `true` in the process that [`run`] started for the test `name`.
    pub fn is_child(name: &str) -> bool {
        std::env::var(ENV).is_ok_and(|v| v == name)
    }

    /// Runs the test `name` (its full path in this binary) alone in a new process of this test binary
    /// and panics with its output unless exactly that one test ran and passed.
    pub fn run(name: &str) {
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([name, "--exact", "--nocapture", "--test-threads", "1"])
            .env(ENV, name)
            .output()
            .expect("the child test process");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("test result: ok. 1 passed"),
            "{name} in its own process:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_is_zeroed_and_its_core_view_is_bounded() {
        let mut r = CpuRecord::zeroed();
        assert!(r.cores(&r.effective_freq).is_empty());
        r.core_count = 3;
        assert_eq!(r.cores(&r.effective_freq).len(), 3);
        r.core_count = 1000;
        assert_eq!(r.cores(&r.effective_freq).len(), MAX_CORES);
    }

    #[test]
    fn only_structured_exceptions_are_fatal() {
        assert!(ShimError::Seh(0xC000_0005).is_fatal());
        assert!(ShimError::Poisoned.is_fatal());
        assert!(!ShimError::CppException.is_fatal());
        assert!(!ShimError::Sdk(-1).is_fatal());
        assert_eq!(ShimError::from_code(5, -1, 0), ShimError::Sdk(-1));
        assert_eq!(ShimError::from_code(42, 0, 0), ShimError::Unknown(42));
    }

    #[cfg(not(feature = "rmsdk"))]
    #[test]
    fn without_the_feature_the_shim_reports_built_without_feature() {
        // SAFETY: without the feature nothing is called through the pointer.
        let r = unsafe { Shim::init(NonNull::dangling()) };
        assert_eq!(r.unwrap_err(), ShimError::BuiltWithoutFeature);
    }

    /// The compiled shim agrees with this mirror and with the public SDK 3.1.1.5478 layout (BC: FFI
    /// layout, docs/dev/bug-classes.md).
    #[cfg(feature = "rmsdk")]
    #[test]
    fn the_compiled_shim_has_the_asserted_layout() {
        let size = u32::try_from(size_of::<CpuRecord>()).unwrap();
        assert_eq!(abi_info(), [ABI_VERSION, size, 192, 40]);
        assert_eq!(diag_info(), [DIAG_VERSION, 2216, 136]);
    }

    #[test]
    fn the_diagnostics_record_starts_empty_and_bounds_its_events() {
        let mut d = InitDiag::zeroed();
        assert!(d.events().is_empty());
        assert_eq!((d.init_returned, d.device_type), (-1, NO_DEVICE));
        assert_eq!(d.stage_name(), "none");
        d.events_stored = 1000;
        assert_eq!(d.events().len(), DIAG_MAX_EVENTS);
        d.stage = 42;
        assert_eq!(d.stage_name(), "unknown");
        let mut e = d.events[0].clone();
        e.text[..5].copy_from_slice(b"ab\x01c\0");
        assert_eq!(e.text(), "abc");
    }

    #[cfg(not(feature = "rmsdk"))]
    #[test]
    fn without_the_feature_the_diagnostics_are_empty() {
        // SAFETY: without the feature nothing is called through the pointer.
        let (r, d) = unsafe { Shim::init_diag(NonNull::dangling()) };
        assert_eq!(r.unwrap_err(), ShimError::BuiltWithoutFeature);
        assert_eq!(*d, InitDiag::zeroed());
    }

    /// Regression (SG1-F06): the production shim library holds no symbol of the test double, which is
    /// a separate library (linked by the test above only).
    #[cfg(feature = "rmsdk")]
    #[test]
    fn the_production_shim_library_has_no_fake_symbols() {
        let dir = std::path::Path::new(env!("OUT_DIR"));
        let contains = |lib: &str, needle: &[u8]| {
            let bytes = std::fs::read(dir.join(lib)).unwrap();
            bytes.windows(needle.len()).any(|w| w == needle)
        };
        assert!(contains("perfy_rm_fake.lib", b"perfy_rm_fake_set_mode"));
        assert!(contains("perfy_rm_shim.lib", b"perfy_rm_init"));
        assert!(!contains("perfy_rm_shim.lib", b"perfy_rm_fake"));
        assert!(!contains("perfy_rm_shim.lib", b"FakePlatform"));
    }

    /// Drives the real shim against the first-party fake SDK (shim/rm_fake.cpp): no AMD file is loaded.
    /// One test, in order, because the shim's state is global and the last step poisons it.
    #[cfg(feature = "rmsdk")]
    #[test]
    fn the_shim_copies_records_and_contains_failures_of_a_fake_sdk() {
        const NAME: &str =
            "rmsdk::tests::the_shim_copies_records_and_contains_failures_of_a_fake_sdk";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        // The fake is its own static library, linked only here (SG1-F06).
        #[link(name = "perfy_rm_fake", kind = "static")]
        unsafe extern "C" {
            fn perfy_rm_fake_get_platform();
            safe fn perfy_rm_fake_set_mode(mode: i32);
            safe fn perfy_rm_fake_inits() -> i32;
            safe fn perfy_rm_fake_uninits() -> i32;
        }
        let fake = NonNull::new(perfy_rm_fake_get_platform as *mut c_void).unwrap();
        // SAFETY: `fake` is the fake's GetPlatform (IPlatform& (void)), linked into this test binary.
        let init = || unsafe { Shim::init(fake) };

        // SAFETY: as above.
        let init_diag = || unsafe { Shim::init_diag(fake) };

        perfy_rm_fake_set_mode(1); // Init throws a C++ exception
        let (r, d) = init_diag();
        assert_eq!(r.unwrap_err(), ShimError::CppException);
        assert_eq!((d.stage, d.init_returned, d.result), (STAGE_INIT, -1, 6));
        assert_eq!(
            d.events()[0].code,
            0xE06D_7363,
            "the throw is seen first-chance"
        );
        assert_ne!(d.events()[0].origin, 0, "the throwing module's image base");
        perfy_rm_fake_set_mode(2); // Init returns false
        let (r, d) = init_diag();
        assert_eq!(r.unwrap_err(), ShimError::InitFailed);
        assert_eq!(
            (d.diag_version, d.stage, d.init_returned, d.last_error),
            (DIAG_VERSION, STAGE_INIT, 0, 0)
        );
        assert_eq!((d.events_seen, d.device_type), (0, NO_DEVICE));
        perfy_rm_fake_set_mode(8); // Init fails noisily: debug strings, an inner throw, last error
        let (r, d) = init_diag();
        assert_eq!(r.unwrap_err(), ShimError::InitFailed);
        assert_eq!((d.init_returned, d.last_error), (0, 1722));
        let texts: Vec<String> = d
            .events()
            .iter()
            .filter(|e| e.kind == EVENT_DEBUG_STRING)
            .map(DiagEvent::text)
            .collect();
        assert_eq!(
            texts.first().map(String::as_str),
            Some("fake: workstation query failed")
        );
        assert!(
            texts.iter().any(|t| t.starts_with("fake wide")),
            "OutputDebugStringW is recorded once, as ASCII: {texts:?}"
        );
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(
            d.events()
                .iter()
                .any(|e| e.kind == EVENT_EXCEPTION && e.code == 0xE06D_7363),
            "a C++ exception caught inside Init is seen"
        );
        assert_eq!(d.events_seen, d.events_stored);
        perfy_rm_fake_set_mode(3); // no CPU device: the platform is uninitialised again
        let uninits = perfy_rm_fake_uninits();
        let (r, d) = init_diag();
        assert_eq!(r.unwrap_err(), ShimError::NoCpu);
        assert_eq!(
            (d.stage, d.init_returned, d.device_type),
            (STAGE_GET_DEVICE, 1, NO_DEVICE)
        );
        assert_eq!(perfy_rm_fake_uninits(), uninits + 1);

        perfy_rm_fake_set_mode(0);
        let (shim, d) = init_diag();
        let mut shim = shim.unwrap();
        assert_eq!((d.stage, d.result, d.init_returned), (STAGE_DONE, 0, 1));
        assert_eq!(d.device_type, DEVICE_TYPE_CPU);
        assert_eq!(perfy_rm_fake_inits(), 5);
        let (again, d) = init_diag();
        assert_eq!(again.unwrap_err(), ShimError::AlreadyActive);
        assert_eq!(d.stage, STAGE_NONE, "a second shim never reaches the SDK");
        assert_eq!(init().unwrap_err(), ShimError::AlreadyActive);
        let r = shim.read_cpu().unwrap();
        assert_eq!(r.abi_version, ABI_VERSION);
        assert_eq!((r.sdk_status, r.oc_mode), (0, 5));
        assert_eq!((r.core_count, r.cores_reported), (4, 4));
        assert_eq!(
            r.array_flags,
            HAS_EFFECTIVE_FREQ | HAS_C0_RESIDENCY | HAS_CURRENT_TEMP
        );
        assert_eq!(r.cores(&r.effective_freq), [4500.5, 4400.25, 0.0, 5550.0]);
        assert_eq!(r.cores(&r.c0_residency), [99.5, 50.0, 0.0, 12.5]);
        assert_eq!(r.cores(&r.current_freq), [0.0; 4]);
        assert_eq!(r.cores(&r.current_temp), [55.0, 56.0, 57.0, 58.0]);
        assert_eq!(
            (r.peak_core_voltage, r.peak_core_voltage_1, r.soc_voltage),
            (1.35, -1.0, 1.2)
        );
        assert_eq!((r.temperature, r.peak_speed), (61.5, 5550.0));
        assert_eq!((r.avg_core_voltage, r.avg_core_voltage_1), (1.1, -1.0));
        assert_eq!((r.ppt_limit, r.ppt_value), (200.0, 88.5));
        assert_eq!(
            (r.tdc_limit_vdd, r.tdc_value_vdd, r.tdc_value_vdd_1),
            (160.0, 40.25, -1.0)
        );
        assert_eq!(
            (r.edc_limit_vdd, r.edc_value_vdd, r.edc_value_vdd_1),
            (225.0, 90.0, -1.0)
        );
        assert_eq!(
            (r.chtc_limit, r.fclk_p0_freq, r.cclk_fmax),
            (95.0, 2033.0, 5750.0)
        );
        assert_eq!(
            (
                r.tdc_limit_soc,
                r.tdc_value_soc,
                r.edc_limit_soc,
                r.edc_value_soc
            ),
            (25.0, 8.5, 30.0, 9.5)
        );
        assert_eq!((r.vddcr_vdd_power, r.vddcr_soc_power), (70.5, 12.25));
        assert_eq!(
            (
                r.tdc_limit_ccd,
                r.tdc_value_ccd,
                r.edc_limit_ccd,
                r.edc_value_ccd
            ),
            (-1.0, -1.0, -1.0, -1.0)
        );
        assert_eq!(r.reserved, 0);

        perfy_rm_fake_set_mode(7); // 200 cores reported: the copy stops at MAX_CORES
        let r = shim.read_cpu().unwrap();
        assert_eq!((r.core_count, r.cores_reported), (64, 200));
        assert_eq!(r.effective_freq[63], 63.0);

        perfy_rm_fake_set_mode(4); // GetCPUParameters returns -1
        assert_eq!(shim.read_cpu().unwrap_err(), ShimError::Sdk(-1));

        // #148: a failing read with diagnostics records what the SDK said while it failed.
        perfy_rm_fake_set_mode(10);
        let (r, d) = shim.read_cpu_diag();
        assert_eq!(r.unwrap_err(), ShimError::Sdk(-1));
        assert_eq!(
            (d.stage, d.result, d.last_error, d.init_returned),
            (STAGE_READ, 5, 31, -1)
        );
        assert_eq!(d.stage_name(), "GetCPUParameters");
        let texts: Vec<String> = d
            .events()
            .iter()
            .filter(|e| e.kind == EVENT_DEBUG_STRING)
            .map(DiagEvent::text)
            .collect();
        assert_eq!(texts, ["fake: metrics table not ready"]);
        assert!(
            d.events()
                .iter()
                .any(|e| e.kind == EVENT_EXCEPTION && e.code == 0xE06D_7363 && e.origin != 0),
            "a C++ exception caught inside the read is seen: {:?}",
            d.events()
        );
        perfy_rm_fake_set_mode(0);
        let (r, d) = shim.read_cpu_diag();
        assert_eq!(r.unwrap().ppt_value, 88.5);
        assert_eq!((d.stage, d.result, d.events_seen), (STAGE_READ, 0, 0));
        // The identity getters: values with status 0; failures and a throw keep their statuses.
        assert_eq!(
            shim.cpu_identity().unwrap(),
            CpuIdentity {
                core_count_status: 0,
                core_count: 16,
                family_status: 0,
                family: 0x1A,
                model_status: 0,
                model: 0x44,
                stepping_status: 0,
                stepping: 0,
            }
        );
        perfy_rm_fake_set_mode(11);
        let id = shim.cpu_identity().unwrap();
        assert_eq!(
            (
                id.core_count_status,
                id.family_status,
                id.model_status,
                id.stepping_status
            ),
            (-1, 4, -1, -1)
        );
        perfy_rm_fake_set_mode(12);
        assert_eq!(shim.cpu_identity().unwrap_err(), ShimError::CppException);
        perfy_rm_fake_set_mode(5); // GetCPUParameters throws
        assert_eq!(shim.read_cpu().unwrap_err(), ShimError::CppException);

        // Dropping uninitialises; a new init works (resume path).
        let uninits = perfy_rm_fake_uninits();
        drop(shim);
        assert_eq!(perfy_rm_fake_uninits(), uninits + 1);
        perfy_rm_fake_set_mode(0);
        let mut shim = init().unwrap();

        perfy_rm_fake_set_mode(6); // GetCPUParameters raises an access violation
        assert_eq!(shim.read_cpu().unwrap_err(), ShimError::Seh(0xC000_0005));
        assert_eq!(shim.read_cpu().unwrap_err(), ShimError::Poisoned);
        drop(shim);
        assert_eq!(init().unwrap_err(), ShimError::Poisoned);
        let (r, d) = init_diag();
        assert_eq!(r.unwrap_err(), ShimError::Poisoned);
        assert_eq!((d.stage, d.result), (STAGE_NONE, 8));
    }

    /// A structured exception inside `Init` is contained, recorded (stage, code, first-chance event) and
    /// poisons the shim. Its own test (process) under nextest: the poisoning is permanent.
    #[cfg(feature = "rmsdk")]
    #[test]
    fn the_shim_records_a_fault_inside_init() {
        const NAME: &str = "rmsdk::tests::the_shim_records_a_fault_inside_init";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        #[link(name = "perfy_rm_fake", kind = "static")]
        unsafe extern "C" {
            fn perfy_rm_fake_get_platform();
            safe fn perfy_rm_fake_set_mode(mode: i32);
        }
        let fake = NonNull::new(perfy_rm_fake_get_platform as *mut c_void).unwrap();
        perfy_rm_fake_set_mode(9);
        // SAFETY: `fake` is the fake's GetPlatform (IPlatform& (void)), linked into this test binary.
        let (r, d) = unsafe { Shim::init_diag(fake) };
        assert_eq!(r.unwrap_err(), ShimError::Seh(0xC000_0005));
        assert_eq!((d.stage, d.init_returned, d.result), (STAGE_INIT, -1, 7));
        assert_eq!(d.seh_code, 0xC000_0005);
        assert!(
            d.events()
                .iter()
                .any(|e| e.kind == EVENT_EXCEPTION && e.code == 0xC000_0005 && e.origin != 0),
            "{:?}",
            d.events()
        );
        perfy_rm_fake_set_mode(0);
        // SAFETY: as above.
        let again = unsafe { Shim::init(fake) };
        assert_eq!(again.unwrap_err(), ShimError::Poisoned);
    }

    /// Review L3 of #148: the diagnostic exports (the identity getters and the read with a vectored handler) are
    /// for `rm_probe` only. The shim library is linked into the broker too, so a source scan keeps every broker
    /// source (`src/main.rs`, `src/broker/`) from calling them; using them there needs a change of this test and
    /// its review.
    #[test]
    fn the_broker_never_calls_the_probe_only_diagnostics() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src.join("main.rs")];
        for entry in std::fs::read_dir(src.join("broker")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
        assert!(files.len() > 10, "{files:?}");
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            for call in [
                "cpu_identity(",
                "read_cpu_diag(",
                "perfy_rm_cpu_identity",
                "perfy_rm_read_cpu_diag",
            ] {
                assert!(
                    !text.contains(call),
                    "{}: calls {call}, a probe-only diagnostic",
                    path.display()
                );
            }
        }
    }

    /// C++ source `src` with its comments and the text of its string and character literals blanked (one blank
    /// per character, line breaks kept).
    fn cpp_code(src: &str) -> String {
        let s: Vec<char> = src.chars().collect();
        let mut out = String::with_capacity(src.len());
        let mut i = 0;
        while i < s.len() {
            let end = match (s[i], s.get(i + 1)) {
                ('/', Some('/')) => (i..s.len()).find(|&j| s[j] == '\n').unwrap_or(s.len()),
                ('/', Some('*')) => (i + 2..s.len())
                    .find(|&j| s[j] == '*' && s.get(j + 1) == Some(&'/'))
                    .map_or(s.len(), |j| j + 2),
                ('"' | '\'', _) => {
                    let mut j = i + 1;
                    while j < s.len() && s[j] != s[i] {
                        j += if s[j] == '\\' { 2 } else { 1 };
                    }
                    (j + 1).min(s.len())
                }
                _ => {
                    out.push(s[i]);
                    i += 1;
                    continue;
                }
            };
            out.extend(
                s[i..end]
                    .iter()
                    .map(|c| if *c == '\n' { '\n' } else { ' ' }),
            );
            i = end;
        }
        out
    }

    /// The member functions `code` calls: `.Name(` or `->Name(`, spaces allowed, with an upper-case first letter
    /// (the SDK's style; the shim's own fields and the C library are lower-case).
    fn member_calls(code: &str) -> Vec<String> {
        let s: Vec<char> = code.chars().collect();
        let mut out = Vec::new();
        for (i, c) in s.iter().enumerate() {
            let member = match c {
                '.' => s.get(i + 1) != Some(&'.') && (i == 0 || s[i - 1] != '.'),
                '>' => i > 0 && s[i - 1] == '-',
                _ => false,
            };
            if !member {
                continue;
            }
            let Some(start) = (i + 1..s.len()).find(|&j| !s[j].is_whitespace()) else {
                continue;
            };
            if !s[start].is_ascii_uppercase() {
                continue;
            }
            let name: String = s[start..]
                .iter()
                .take_while(|c| c.is_alphanumeric() || **c == '_')
                .collect();
            let after = start + name.chars().count();
            if (after..s.len())
                .find(|&j| !s[j].is_whitespace())
                .is_some_and(|j| s[j] == '(')
            {
                out.push(name);
            }
        }
        out
    }

    /// BC-2630 (the class of N4-GPUCAP-07, DEC-107): the shim calls only the SDK members it needs to read: the
    /// platform's `Init`, `GetIDeviceManager` and `UnInit`, the device manager's `GetDevice`, the device's `GetType`
    /// and the CPU's `GetCPUParameters`, with `GetCoreCount`, `GetFamily`, `GetModel` and `GetStepping` for the
    /// probe's identity check (#148). The CPU interface also has setters (tuning writes); a source scan of
    /// `shim/rm_shim.cpp` (comments and literals blanked) fails on any other member call, so one needs a deliberate
    /// change of this list and its review.
    #[test]
    fn the_shim_calls_only_the_listed_sdk_readers() {
        const ALLOWED: [&str; 10] = [
            "Init",
            "GetIDeviceManager",
            "GetDevice",
            "GetType",
            "GetCPUParameters",
            "GetCoreCount",
            "GetFamily",
            "GetModel",
            "GetStepping",
            "UnInit",
        ];
        let found = member_calls(&cpp_code(include_str!("../shim/rm_shim.cpp")));
        for name in &found {
            assert!(
                ALLOWED.contains(&name.as_str()),
                "rm_shim.cpp calls {name}: not an allowed SDK reader (DEC-107)"
            );
        }
        for name in ALLOWED {
            assert!(
                found.iter().any(|f| f == name),
                "{name} is no longer called: remove it from the list"
            );
            for word in ["Set", "Reset", "Apply", "Enable", "Disable", "Write"] {
                assert!(!name.contains(word), "{name}: a writer ({word})");
            }
        }
        // The scan sees a member call through `.` or `->`, with spaces, and none in a comment or a literal.
        let writer = "void w() {\n  g_cpu->SetLimit(1);\n  platform . ApplySettings (p);\n  \
                      // g_cpu->SetOther(1);\n  /* g_cpu->SetMore(1); */\n  const char *t = \"g_cpu->SetText(1)\";\n  \
                      char c = '(';\n  d->stage = 2.5;\n}\n";
        assert_eq!(
            member_calls(&cpp_code(writer)),
            ["SetLimit", "ApplySettings"]
        );
    }
}
