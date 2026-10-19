//! The two OS checks that the Ryzen Master SDK's `CPlatform::Init` (Platform.dll 3.1.1.5478) performs
//! before it calls into Device.dll, re-run by the M0b.5b diagnostic helper just before `Init` so that a
//! failure of `Init` can be placed before or after them (static analysis of 2026-10-04): the product type
//! must be a workstation (`VerifyVersionInfoW` on `VER_PRODUCT_TYPE`), and `NetWkstaGetInfo(NULL, 100)`
//! must succeed with a major version of at least 10.
//!
//! [`workstation_info`] calls `NetWkstaGetInfo` through `netapi32.dll` only when that module is already loaded
//! (Platform.dll imports it, so it is loaded once the SDK is). The M0b.5c diagnostic (`rm_probe --wksta-diag`)
//! loads it itself, explicitly and from System32 only ([`load_netapi32`]), and calls levels 100 and 102
//! ([`workstation_call`]). No Perfy binary imports `netapi32.dll`. Only the version numbers are returned,
//! never the computer name, domain name, LAN root or logged-on user count the call also reports.
//!
//! M0b.5c finding (BC-64): `NetWkstaGetInfo` lives in `wkscli.dll`, a delay-load import of `netapi32.dll`.
//! In a process that called `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` (every Perfy binary,
//! `crate::dll::restrict_dll_search_to_system32`) that delay load fails and the call returns 87
//! (ERROR_INVALID_PARAMETER) within microseconds, without reaching the workstation service; a bare-name
//! `LoadLibraryExW("wkscli.dll", LOAD_WITH_ALTERED_SEARCH_PATH)` fails the same way there. Loading
//! `wkscli.dll` from System32 first ([`preload_wkscli`]) lets the delay load bind to it.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{GetLastError, HMODULE, SetLastError};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32,
    LoadLibraryExW,
};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemWindowsDirectoryW, OSVERSIONINFOEXW, VER_PRODUCT_TYPE, VerSetConditionMask,
    VerifyVersionInfoW,
};

/// `VER_EQUAL` and `VER_NT_WORKSTATION` (winnt.h).
const VER_EQUAL: u8 = 1;
const VER_NT_WORKSTATION: u8 = 1;
/// `ERROR_OLD_WIN_VERSION`: what `VerifyVersionInfoW` leaves when the condition does not hold.
const ERROR_OLD_WIN_VERSION: u32 = 1150;

/// Whether the product type is a workstation, as `CPlatform::Init` tests it.
pub fn is_workstation() -> Result<bool> {
    let mut info = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: u32::try_from(size_of::<OSVERSIONINFOEXW>()).unwrap_or(0),
        wProductType: VER_NT_WORKSTATION,
        ..Default::default()
    };
    // SAFETY: plain value computation, no pointers.
    let mask = unsafe { VerSetConditionMask(0, VER_PRODUCT_TYPE, VER_EQUAL) };
    // SAFETY: `info` is a valid OSVERSIONINFOEXW with its size set, alive for the call.
    let ok = unsafe { VerifyVersionInfoW(&mut info, VER_PRODUCT_TYPE, mask) };
    if ok != 0 {
        return Ok(true);
    }
    let e = Error::last("VerifyVersionInfoW");
    match e {
        Error::Os { code, .. } if code == ERROR_OLD_WIN_VERSION => Ok(false),
        other => Err(other),
    }
}

/// What `NetWkstaGetInfo(NULL, 100)` answered in this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workstation {
    /// `netapi32.dll` is not loaded in this process (nothing was called).
    NotLoaded,
    /// The call failed with this `NET_API_STATUS`.
    Failed(u32),
    /// The major and minor version of `WKSTA_INFO_100`.
    Version { major: u32, minor: u32 },
}

/// `WKSTA_INFO_100` (lmwksta.h); only the version fields are read.
#[repr(C)]
struct WkstaInfo100 {
    platform_id: u32,
    computername: *mut u16,
    langroup: *mut u16,
    ver_major: u32,
    ver_minor: u32,
}

const _: () = assert!(std::mem::offset_of!(WkstaInfo100, ver_major) == 0x18);

type NetWkstaGetInfoFn = unsafe extern "system" fn(*const u16, u32, *mut *mut u8) -> u32;
type NetApiBufferFreeFn = unsafe extern "system" fn(*mut c_void) -> u32;

/// `NetWkstaGetInfo(NULL, 100)` through the already loaded `netapi32.dll`, as `CPlatform::Init` calls it.
pub fn workstation_info() -> Result<Workstation> {
    if !crate::dll::is_loaded(NETAPI32) {
        return Ok(Workstation::NotLoaded);
    }
    let call = workstation_call(100)?;
    Ok(match call.version {
        Some((major, minor)) => Workstation::Version { major, minor },
        None if call.status == 0 => Workstation::Failed(u32::MAX),
        None => Workstation::Failed(call.status),
    })
}

/// `netapi32.dll`, the module `Platform.dll` imports `NetWkstaGetInfo` from.
pub const NETAPI32: &str = "netapi32.dll";

/// One `NetWkstaGetInfo(NULL, level)` call: what it returned and what it left (M0b.5c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WkstaCall {
    pub level: u32,
    /// The `NET_API_STATUS` returned.
    pub status: u32,
    /// `GetLastError()` right after the call (set to 0 just before it).
    pub last_error: u32,
    /// Major and minor version, when the call succeeded with a buffer.
    pub version: Option<(u32, u32)>,
    /// Duration of the call alone, in microseconds.
    pub micros: u64,
}

/// Loads `netapi32.dll` from System32 only (see [`load_system32`]) and returns the full path of the loaded
/// module.
pub fn load_netapi32() -> Result<String> {
    load_system32(NETAPI32)
}

/// `wkscli.dll`, the workstation-service client that `netapi32.dll` delay-loads for `NetWkstaGetInfo`.
pub const WKSCLI: &str = "wkscli.dll";

/// Loads `wkscli.dll` from System32 only (see [`load_system32`]), so that `netapi32.dll`'s delay load of it
/// binds to the loaded module even after `SetDefaultDllDirectories(System32)` (BC-64), and returns its full
/// path.
pub fn preload_wkscli() -> Result<String> {
    load_system32(WKSCLI)
}

/// The System32 modules that the Ryzen Master SDK's `Init` reaches only through an on-demand load the
/// restricted DLL search refuses (BC-64), preloaded by the SDK helper before the SDK is loaded. Measured on
/// 2026-10-04: `Device.dll` and `Platform.dll` have no delay-load imports; under the restriction the delay
/// loads of `advapi32.dll` (`cryptsp.dll`), `setupapi.dll` (`devobj.dll`) and `netapi32.dll`
/// (`netutils.dll`) work, and only `netapi32.dll`'s load of `wkscli.dll` fails.
pub const SDK_ON_DEMAND_MODULES: [&str; 1] = [WKSCLI];

/// Loads every module of [`SDK_ON_DEMAND_MODULES`] from System32 by full path ([`load_system32`]) and
/// returns their paths, in order; stops at the first that fails.
pub fn preload_sdk_on_demand_modules() -> Result<Vec<String>> {
    SDK_ON_DEMAND_MODULES
        .iter()
        .map(|file| load_system32(file))
        .collect()
}

/// The Windows folder (`GetSystemWindowsDirectoryW`, not the `SystemRoot` variable of the environment).
pub fn system_root() -> Result<String> {
    let mut buf = [0u16; 512];
    let len = u32::try_from(buf.len()).unwrap_or(0);
    // SAFETY: `buf` is writable for `len` units.
    let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), len) };
    let n = usize::try_from(n).unwrap_or(0);
    if n == 0 || n >= buf.len() {
        return Err(Error::last("GetSystemWindowsDirectoryW"));
    }
    Ok(String::from_utf16_lossy(buf.get(..n).unwrap_or(&[])))
}

/// Loads the System32 DLL `file` (a plain file name) by its full path `<Windows>\System32\<file>` with
/// `LOAD_LIBRARY_SEARCH_SYSTEM32` (its static imports resolve from System32 only), checks that the loaded
/// module is that file ([`is_system32_module`]) and returns its full path. The module stays loaded for the
/// life of the process (the reference is never released).
fn load_system32(file: &str) -> Result<String> {
    load_system32_module(file).map(|(_, path)| path)
}

/// [`load_system32`] with the module handle, for callers that resolve exports of the module themselves
/// (`crate::comsec` resolves the COM functions of System32 `ole32.dll` this way, so that no Perfy executable
/// imports `ole32.dll`: it loads `user32.dll`, after which a Win32k disable fails, measured 2026-10-04; BC-76). The module is never freed, so the handle stays valid for the life of the process.
pub(crate) fn load_system32_module(file: &str) -> Result<(HMODULE, String)> {
    if file.is_empty() || file.contains(['\\', '/', ':']) {
        return Err(Error::Unsupported {
            api: "LoadLibraryExW",
            what: "a System32 module name with a folder",
        });
    }
    let root = system_root()?;
    let name = wide_z(&format!("{root}\\System32\\{file}"));
    // SAFETY: `name` is NUL-terminated and outlives the call; the reserved file handle is null; the flag
    // restricts the search of the module's imports to System32.
    let module = unsafe {
        LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        return Err(Error::last("LoadLibraryExW"));
    }
    let mut buf = vec![0u16; 1024];
    let len = u32::try_from(buf.len()).unwrap_or(0);
    // SAFETY: `module` was just loaded and is never freed; `buf` is writable for `len` units.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), len) };
    let n = usize::try_from(n).unwrap_or(0);
    if n == 0 || n >= buf.len() {
        return Err(Error::last("GetModuleFileNameW"));
    }
    let path = String::from_utf16_lossy(buf.get(..n).unwrap_or(&[]));
    if !is_system32_module(&path, file, &root) {
        return Err(Error::Unsupported {
            api: "LoadLibraryExW",
            what: "a module loaded from outside System32",
        });
    }
    Ok((module, path))
}

/// `true` when `path` is `<system_root>\System32\<file>` (ASCII case-insensitive, with or without the `\\?\`
/// prefix).
pub fn is_system32_module(path: &str, file: &str, system_root: &str) -> bool {
    let path = path.strip_prefix("\\\\?\\").unwrap_or(path);
    path.eq_ignore_ascii_case(&format!("{system_root}\\System32\\{file}"))
}

/// `NetWkstaGetInfo(NULL, level)` for level 100 or 102 (`WKSTA_INFO_100`/`_102`, whose version fields are at
/// the same offsets), through the `netapi32.dll` already loaded in this process: status, last error, version
/// and duration. Fails when the module is not loaded or the level is another one.
pub fn workstation_call(level: u32) -> Result<WkstaCall> {
    if level != 100 && level != 102 {
        return Err(Error::Unsupported {
            api: "NetWkstaGetInfo",
            what: "a level other than 100 or 102",
        });
    }
    let name = wide_z(NETAPI32);
    // SAFETY: `name` is NUL-terminated and outlives the call; no reference is taken on the module.
    let module = unsafe { GetModuleHandleW(name.as_ptr()) };
    if module.is_null() {
        return Err(Error::Unsupported {
            api: "GetModuleHandleW",
            what: "netapi32.dll is not loaded",
        });
    }
    // SAFETY: `module` is a loaded module (just looked up) and the name is NUL-terminated.
    let get = unsafe { GetProcAddress(module, c"NetWkstaGetInfo".as_ptr().cast()) };
    // SAFETY: as above.
    let free = unsafe { GetProcAddress(module, c"NetApiBufferFree".as_ptr().cast()) };
    let (Some(get), Some(free)) = (get, free) else {
        return Err(Error::Unsupported {
            api: "GetProcAddress",
            what: "NetWkstaGetInfo or NetApiBufferFree in netapi32.dll",
        });
    };
    // SAFETY: the export has this documented signature (lmwksta.h).
    let get = unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, NetWkstaGetInfoFn>(get)
    };
    // SAFETY: the export has this documented signature (lmapibuf.h).
    let free = unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, NetApiBufferFreeFn>(free)
    };
    let mut buf: *mut u8 = std::ptr::null_mut();
    let start = std::time::Instant::now();
    // SAFETY: sets the calling thread's last-error value; no preconditions.
    unsafe { SetLastError(0) };
    // SAFETY: a null server name means the local computer; level 100 or 102; `buf` is a valid out pointer.
    // The module stays loaded: it is never freed by Perfy once loaded (by an import or load_netapi32).
    let status = unsafe { get(std::ptr::null(), level, &mut buf) };
    // SAFETY: reads the calling thread's last-error value; no preconditions.
    let last_error = unsafe { GetLastError() };
    let micros = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    let mut version = None;
    if !buf.is_null() {
        if status == 0 {
            // SAFETY: on success `buf` points to a WKSTA_INFO_100 or WKSTA_INFO_102 allocated by the call
            // and alive until freed below; both start with the WKSTA_INFO_100 layout, and only the two
            // version fields are read.
            version = Some(unsafe {
                let info = &*buf.cast::<WkstaInfo100>();
                (info.ver_major, info.ver_minor)
            });
        }
        // SAFETY: a buffer returned by NetWkstaGetInfo is freed once, after the last read.
        unsafe { free(buf.cast()) };
    }
    Ok(WkstaCall {
        level,
        status,
        last_error,
        version,
        micros,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn this_windows_11_is_a_workstation() {
        assert_eq!(is_workstation(), Ok(true));
    }

    /// Without netapi32.dll in the process nothing is called; with it (loaded here from System32 only for
    /// the test), the local workstation reports Windows 10 or later.
    #[test]
    fn the_workstation_query_needs_netapi32_and_reports_the_version() {
        if !crate::dll::is_loaded("netapi32.dll") {
            assert_eq!(workstation_info(), Ok(Workstation::NotLoaded));
        }
        let path = format!(
            "{}\\System32\\netapi32.dll",
            std::env::var("SystemRoot").unwrap()
        );
        let wide = wide_z(&path);
        // SAFETY: a full System32 path, NUL-terminated; the module stays loaded for the process.
        let module = unsafe {
            windows_sys::Win32::System::LibraryLoader::LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        assert!(!module.is_null());
        match workstation_info().unwrap() {
            Workstation::Version { major, .. } => assert!(major >= 10, "{major}"),
            other => panic!("{other:?}"),
        }
    }

    /// M0b.5c: only `<SystemRoot>\System32\<file>` passes the path check, whatever the case.
    #[test]
    fn the_module_path_check_accepts_only_system32() {
        let root = r"C:\Windows";
        let check = |path: &str, file: &str| is_system32_module(path, file, root);
        assert!(check(r"C:\Windows\System32\netapi32.dll", NETAPI32));
        assert!(check(r"\\?\c:\windows\system32\NETAPI32.DLL", NETAPI32));
        assert!(check(r"C:\Windows\System32\wkscli.dll", WKSCLI));
        assert!(!check(r"C:\Windows\SysWOW64\netapi32.dll", NETAPI32));
        assert!(!check(r"C:\Windows\System32\x\netapi32.dll", NETAPI32));
        assert!(!check(r"C:\Windows\System32\netapi32.dll", WKSCLI));
        assert!(!check(r"C:\Users\x\netapi32.dll", NETAPI32));
    }

    /// BC-64 (M0b.5c): after `SetDefaultDllDirectories(System32)`, which every Perfy binary calls first,
    /// `netapi32.dll` cannot delay-load `wkscli.dll`: the call fails with 87 (ERROR_INVALID_PARAMETER)
    /// without loading it. This is what every batch-2 helper met. Runs in its own process under nextest.
    #[test]
    fn the_restricted_dll_search_breaks_the_delay_load_of_wkscli() {
        crate::dll::restrict_dll_search_to_system32().unwrap();
        load_netapi32().unwrap();
        let call = workstation_call(100).unwrap();
        assert_eq!((call.status, call.version), (87, None), "{call:?}");
        assert!(!crate::dll::is_loaded(WKSCLI), "wkscli.dll was not loaded");
    }

    /// BC-64 (M0b.5c): with `wkscli.dll` loaded from System32 first, both levels work under the restricted
    /// DLL search. Runs in its own process under nextest.
    #[test]
    fn preloading_wkscli_makes_the_call_work_under_the_restricted_search() {
        crate::dll::restrict_dll_search_to_system32().unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        let wkscli = preload_wkscli().unwrap();
        assert!(is_system32_module(&wkscli, WKSCLI, &root), "{wkscli}");
        load_netapi32().unwrap();
        for level in [100, 102] {
            let call = workstation_call(level).unwrap();
            assert_eq!(call.status, 0, "{call:?}");
            assert!(
                call.version.is_some_and(|(major, _)| major >= 10),
                "{call:?}"
            );
        }
    }

    /// BC-64: the SDK helper's preload list loads, under the restricted search, from System32 by full path,
    /// and leaves `NetWkstaGetInfo` working. Runs in its own process under nextest.
    #[test]
    fn the_sdk_on_demand_modules_preload_from_system32() {
        crate::dll::restrict_dll_search_to_system32().unwrap();
        let root = system_root().unwrap();
        assert!(
            root.eq_ignore_ascii_case(&std::env::var("SystemRoot").unwrap()),
            "{root}"
        );
        let paths = preload_sdk_on_demand_modules().unwrap();
        assert_eq!(paths.len(), SDK_ON_DEMAND_MODULES.len());
        for (path, file) in paths.iter().zip(SDK_ON_DEMAND_MODULES) {
            assert!(is_system32_module(path, file, &root), "{path}");
        }
        load_netapi32().unwrap();
        assert_eq!(workstation_call(100).unwrap().status, 0);
    }

    #[test]
    fn module_names_with_a_folder_are_refused_before_any_load() {
        for bad in ["", r"..\wkscli.dll", r"C:\x\wkscli.dll", "x/wkscli.dll"] {
            assert!(
                matches!(load_system32(bad), Err(Error::Unsupported { .. })),
                "{bad}"
            );
        }
    }

    #[test]
    fn levels_other_than_100_and_102_are_refused_before_any_call() {
        for level in [0, 101, 103, 1013] {
            assert!(
                matches!(workstation_call(level), Err(Error::Unsupported { .. })),
                "{level}"
            );
        }
    }

    /// M0b.5c: the explicit load resolves netapi32.dll from System32, and level 100 then reports Windows 10 or
    /// later for the current (non-elevated) user, in a process that kept the default DLL search.
    #[test]
    fn an_explicit_system32_load_allows_both_levels() {
        let path = load_netapi32().unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        assert!(is_system32_module(&path, NETAPI32, &root), "{path}");
        let call = workstation_call(100).unwrap();
        assert_eq!((call.level, call.status), (100, 0), "{call:?}");
        assert!(
            call.version.is_some_and(|(major, _)| major >= 10),
            "{call:?}"
        );
        let call = workstation_call(102).unwrap();
        assert_eq!(call.level, 102);
        assert_eq!(call.version.is_some(), call.status == 0, "{call:?}");
    }
}
