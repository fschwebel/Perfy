//! PawnIOLib, Rust side (M9.5, sensors.md §10): the four exports the PawnIO helper calls, resolved from the module
//! the vendor loader verified and loaded (`perfy_win::vendor::load`: held handle, admin-only folder, SHA-256,
//! version, signer `namazso.eu`). Vendor FFI is allowed in this crate only for this purpose and the Ryzen Master
//! shim.
//!
//! The signatures are those of `PawnIOLib.h` 2.2.0 (installed with PawnIO, read as data; no header is committed):
//!
//! - `HRESULT pawnio_open(PHANDLE handle)`
//! - `HRESULT pawnio_load(HANDLE handle, const UCHAR* blob, SIZE_T size)`
//! - `HRESULT pawnio_execute(HANDLE handle, PCSTR name, const ULONG64* in, SIZE_T in_size, PULONG64 out,
//!   SIZE_T out_size, PSIZE_T return_size)` (sizes in 64-bit cells; the name is cut to 31 characters)
//! - `HRESULT pawnio_close(HANDLE handle)`
//!
//! `STDAPICALLTYPE` is the platform convention on x64 (`extern "system"`). The library's source (tag 2.2.0) opens
//! `\Device\PawnIO` for read and write and sends buffered I/O controls; it calls no SCM, registry or file API.
//! Only [`Executor::execute`] reaches `pawnio_execute`, and only the helper's allow-list ([`crate::broker::pawnio_calls`])
//! chooses its function name and inputs.

use perfy_win::vendor::VendorModule;
use std::ffi::{CStr, c_char, c_void};
use std::rc::Rc;

type Handle = *mut c_void;
type OpenFn = unsafe extern "system" fn(*mut Handle) -> i32;
type LoadFn = unsafe extern "system" fn(Handle, *const u8, usize) -> i32;
type ExecuteFn = unsafe extern "system" fn(
    Handle,
    *const c_char,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> i32;
type CloseFn = unsafe extern "system" fn(Handle) -> i32;

/// Longest function name PawnIOLib passes on whole.
pub const MAX_FUNCTION_NAME: usize = 31;
/// Most input cells a call may carry (the allow-list uses at most 4).
pub const MAX_INPUTS: usize = 16;
/// Most output cells a call may ask for (the allow-list uses at most 3).
pub const MAX_OUTPUTS: usize = 16;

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

/// The loaded, verified PawnIOLib with its exports.
pub struct PawnIoLib {
    open: OpenFn,
    load: LoadFn,
    execute: ExecuteFn,
    close: CloseFn,
    // Dropped last: the function pointers above point into it.
    _module: VendorModule,
}

/// A failed PawnIOLib call: the HRESULT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hresult(pub i32);

impl Hresult {
    /// The value as the unsigned code of a status record.
    pub fn code(self) -> u32 {
        self.0.cast_unsigned()
    }
}

impl PawnIoLib {
    /// Resolves the four exports of the verified module.
    pub fn new(module: VendorModule) -> Result<Rc<PawnIoLib>, String> {
        // SAFETY: each type is the export's signature from PawnIOLib.h 2.2.0 (module documentation); the module
        // is the verified PawnIOLib.dll of the pinned build.
        let open = unsafe { export::<OpenFn>(&module, c"pawnio_open") };
        // SAFETY: as above.
        let load = unsafe { export::<LoadFn>(&module, c"pawnio_load") };
        // SAFETY: as above.
        let execute = unsafe { export::<ExecuteFn>(&module, c"pawnio_execute") };
        // SAFETY: as above.
        let close = unsafe { export::<CloseFn>(&module, c"pawnio_close") };
        match (open, load, execute, close) {
            (Some(open), Some(load), Some(execute), Some(close)) => Ok(Rc::new(PawnIoLib {
                open,
                load,
                execute,
                close,
                _module: module,
            })),
            _ => Err(
                "PawnIOLib.dll lacks one of pawnio_open, pawnio_load, pawnio_execute, pawnio_close"
                    .to_owned(),
            ),
        }
    }

    /// `pawnio_open`: a new executor (one module per executor).
    pub fn open(self: &Rc<Self>) -> Result<Executor, Hresult> {
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: `open` is the verified export with this signature; `handle` is a valid out pointer.
        let hr = unsafe { (self.open)(&mut handle) };
        if hr < 0 || handle.is_null() {
            return Err(Hresult(hr));
        }
        Ok(Executor {
            lib: Rc::clone(self),
            handle,
        })
    }
}

/// An open PawnIO executor; dropping it calls `pawnio_close`.
pub struct Executor {
    lib: Rc<PawnIoLib>,
    handle: Handle,
}

impl Executor {
    /// `pawnio_load`: loads a module blob (the verified bytes of a pinned module file).
    pub fn load(&mut self, blob: &[u8]) -> Result<(), Hresult> {
        // SAFETY: `load` is the verified export; `blob` is valid for `blob.len()` bytes during the call; the
        // handle is open.
        let hr = unsafe { (self.lib.load)(self.handle, blob.as_ptr(), blob.len()) };
        if hr < 0 { Err(Hresult(hr)) } else { Ok(()) }
    }

    /// `pawnio_execute`: runs `function` of the loaded module with `input`, writing at most `output.len()`
    /// cells; returns how many it wrote. Names longer than [`MAX_FUNCTION_NAME`] and buffers longer than
    /// [`MAX_INPUTS`] or [`MAX_OUTPUTS`] are refused before the call.
    pub fn execute(
        &mut self,
        function: &CStr,
        input: &[u64],
        output: &mut [u64],
    ) -> Result<usize, Hresult> {
        if function.count_bytes() > MAX_FUNCTION_NAME
            || input.len() > MAX_INPUTS
            || output.len() > MAX_OUTPUTS
        {
            // E_INVALIDARG.
            return Err(Hresult(0x8007_0057_u32.cast_signed()));
        }
        let mut written = 0usize;
        // SAFETY: `execute` is the verified export; `function` is NUL-terminated; `input` and `output` are valid
        // for their lengths (in 64-bit cells) during the call; `written` is a valid out pointer; the handle is
        // open.
        let hr = unsafe {
            (self.lib.execute)(
                self.handle,
                function.as_ptr(),
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
                output.len(),
                &mut written,
            )
        };
        if hr < 0 {
            return Err(Hresult(hr));
        }
        Ok(written.min(output.len()))
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        // SAFETY: `close` is the verified export; the handle came from `pawnio_open` and is closed once.
        let _ = unsafe { (self.lib.close)(self.handle) };
    }
}
