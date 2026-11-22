//! DLL search-path hardening.
//!
//! Every Perfy binary calls [`restrict_dll_search_to_system32`] first in `main()` (right after
//! [`crate::errormode::turn_off_dialogs`], item 414), so that no later
//! `LoadLibrary` by Perfy or by a dependency (for example glow's EGL fallback) can resolve a bare DLL
//! name from the application folder, the current folder or a user-writable `PATH` entry. Imports
//! resolved by the loader before `main()` are covered by the per-exe import allow-list instead.

use std::io;

use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    SetDefaultDllDirectories,
};

/// Restricts this process's default DLL search path to `%SystemRoot%\System32`.
///
/// The setting is process-wide and cannot be widened again by Perfy code. It fails only on systems
/// without the API (before Windows 8), which Perfy does not support.
pub fn restrict_dll_search_to_system32() -> io::Result<()> {
    // SAFETY: the function takes a flags value only (no pointers) and validates it; the call has no
    // memory-safety preconditions.
    let ok = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `true` when a module named `name` (for example `perfos.dll`) is loaded in this process. Takes no
/// reference on the module.
pub fn is_loaded(name: &str) -> bool {
    let wide = crate::bytes::wide_z(name);
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; GetModuleHandleW only
    // looks the name up in the loaded-module list and returns a handle without a reference count.
    let module = unsafe { GetModuleHandleW(wide.as_ptr()) };
    !module.is_null()
}

/// The full path of the loaded module named `name` (for example `wkscli.dll`), `None` when no such module
/// is loaded. Takes no reference on the module. Callers record where a module came from (M0b5C-F01), not
/// the path itself, unless the path holds no user folder.
pub fn loaded_path(name: &str) -> Option<String> {
    let wide = crate::bytes::wide_z(name);
    // SAFETY: as in `is_loaded`: a NUL-terminated name, looked up without a reference.
    let module = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let len = u32::try_from(buf.len()).unwrap_or(0);
    // SAFETY: `buf` is writable for `len` units; `module` was just returned for a loaded module, which
    // Perfy never frees while it runs.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), len) };
    let n = usize::try_from(n)
        .ok()
        .filter(|n| *n > 0 && *n < buf.len())?;
    Some(String::from_utf16_lossy(buf.get(..n)?))
}

/// The module of this process that contains `address`: its file name (the last path component only, so
/// that no folder of the machine is reported) and the offset of `address` from the module's base. `None`
/// when no loaded module contains it. Takes no reference on the module.
pub fn module_of(address: usize) -> Option<(String, usize)> {
    let mut module = std::ptr::null_mut();
    // SAFETY: with FROM_ADDRESS the second argument is an address that is only looked up, never
    // dereferenced; UNCHANGED_REFCOUNT takes no reference; `module` is a valid out pointer.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if ok == 0 || module.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let len = u32::try_from(buf.len()).unwrap_or(0);
    // SAFETY: `buf` is writable for `len` units; `module` was just returned for a loaded module.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), len) };
    let n = usize::try_from(n).unwrap_or(0);
    let path = String::from_utf16_lossy(buf.get(..n)?);
    let leaf = path.rsplit('\\').next().unwrap_or("").to_owned();
    Some((leaf, address.wrapping_sub(module as usize)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loaded_module_has_its_full_path() {
        let ntdll = loaded_path("ntdll.dll").expect("ntdll is always loaded");
        let root = crate::oscheck::system_root().expect("Windows folder");
        assert!(
            crate::oscheck::is_system32_module(&ntdll, "ntdll.dll", &root),
            "{ntdll}"
        );
        assert_eq!(loaded_path("perfy-no-such-module.dll"), None);
    }

    #[test]
    fn an_address_is_placed_in_its_module() {
        let here =
            module_of(an_address_is_placed_in_its_module as *const () as usize).expect("a module");
        let exe = std::env::current_exe().expect("exe");
        let name = exe.file_name().and_then(|n| n.to_str()).expect("name");
        assert!(here.0.eq_ignore_ascii_case(name), "{here:?}");
        assert!(here.1 > 0);
        assert_eq!(module_of(0x10), None);
    }
    use perfy_testkit::TestDir;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

    const ERROR_MOD_NOT_FOUND: i32 = 126;
    const ERROR_BAD_EXE_FORMAT: i32 = 193;

    /// Error code of `LoadLibraryW(name)`, or `None` if a module was loaded (and freed again).
    fn load_error(name: &str) -> Option<i32> {
        let wide: Vec<u16> = std::ffi::OsStr::new(name)
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            return io::Error::last_os_error().raw_os_error();
        }
        // SAFETY: `module` is a handle returned by the successful `LoadLibraryW` above, freed once.
        unsafe { FreeLibrary(module) };
        None
    }

    /// The probe is a file that is not a PE image: the loader reports "bad format" when it finds it
    /// and "not found" when it does not search its folder, so no foreign code is ever executed.
    #[test]
    fn search_no_longer_reaches_the_current_folder() {
        // The DLL search restriction and the current folder are process-wide: run alone (SG1S-F09).
        const NAME: &str = "dll::tests::search_no_longer_reaches_the_current_folder";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        // Item 414 (BC-3187): the first load reaches the probe, which the loader reports as a Bad Image dialog that
        // waits for a click unless the dialogs are off in this process (the test harness does not turn them off, and
        // what it inherits depends on how the gate was started).
        crate::errormode::turn_off_dialogs();
        let dir = TestDir::new("dll-search");
        let name = format!("perfy-probe-{}.dll", std::process::id());
        std::fs::write(dir.join(&name), b"not a PE image").expect("write probe");
        std::env::set_current_dir(dir.path()).expect("enter test folder");

        assert_eq!(
            load_error(&name),
            Some(ERROR_BAD_EXE_FORMAT),
            "the default search must find the probe in the current folder before hardening"
        );
        restrict_dll_search_to_system32().expect("SetDefaultDllDirectories");
        assert_eq!(load_error(&name), Some(ERROR_MOD_NOT_FOUND));

        std::env::set_current_dir(std::env::temp_dir()).expect("leave test folder");
    }

    #[test]
    fn system32_dlls_still_load_by_name() {
        restrict_dll_search_to_system32().expect("SetDefaultDllDirectories");
        assert_eq!(load_error("version.dll"), None);
    }
}
