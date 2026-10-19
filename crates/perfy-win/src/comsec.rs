//! COM security preset of the Ryzen Master helper (threat model section 9.5, SG1-12): before any vendor
//! DLL loads, `CoInitializeEx` and then `CoInitializeSecurity` with a descriptor that admits SYSTEM only,
//! packet-privacy authentication, impersonation level and `EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL`.
//! `CoInitializeSecurity` is process-wide and can be called once: a later call by the SDK (`Device.dll`
//! imports it) then fails with `RPC_E_TOO_LATE` instead of opening COM to every caller.
//!
//! The two functions are resolved from System32 `ole32.dll`, loaded by full path when the preset runs
//! (`crate::oscheck::load_system32_module`), not imported (M4b): `ole32.dll` loads `user32.dll`, `gdi32.dll`
//! and `win32u.dll`, and once those are in a process `SetProcessMitigationPolicy` refuses the Win32k system-call
//! disable with error 19 (measured 2026-10-04). The broker's executable also hosts the Ryzen Master helper; it no
//! longer applies that policy (SG3B-F02: the helper would inherit it) but keeps it possible, so no Perfy executable
//! imports `ole32.dll`.

use crate::error::{Error, Result};
use std::ffi::c_void;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{MakeAbsoluteSD, PSECURITY_DESCRIPTOR};
use windows_sys::Win32::System::Com::{
    COINIT_MULTITHREADED, EOAC_DISABLE_AAA, EOAC_NO_CUSTOM_MARSHAL, RPC_C_AUTHN_LEVEL,
    RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL, RPC_C_IMP_LEVEL_IMPERSONATE,
    SOLE_AUTHENTICATION_SERVICE,
};
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

/// The access descriptor: owner and group SYSTEM, COM_RIGHTS_EXECUTE (0x1) for SYSTEM only.
pub const COM_SECURITY_SDDL: &str = "O:SYG:SYD:(A;;0x1;;;SY)";
/// `RPC_E_TOO_LATE`: `CoInitializeSecurity` was already called in this process.
pub const RPC_E_TOO_LATE: i32 = 0x8001_0119_u32 as i32;
/// The module the COM functions are resolved from (System32 only).
pub const OLE32: &str = "ole32.dll";

/// `CoInitializeEx` (objbase.h).
type CoInitializeExFn = unsafe extern "system" fn(*const c_void, u32) -> i32;
/// `CoInitializeSecurity` (objbase.h), with the parameter types of `windows-sys`.
type CoInitializeSecurityFn = unsafe extern "system" fn(
    PSECURITY_DESCRIPTOR,
    i32,
    *const SOLE_AUTHENTICATION_SERVICE,
    *const c_void,
    RPC_C_AUTHN_LEVEL,
    RPC_C_IMP_LEVEL,
    *const c_void,
    u32,
    *const c_void,
) -> i32;

/// The two COM functions of System32 `ole32.dll`.
struct Com {
    initialize_ex: CoInitializeExFn,
    initialize_security: CoInitializeSecurityFn,
}

/// Loads System32 `ole32.dll` by full path (never freed) and resolves the two functions.
fn com() -> Result<Com> {
    let (module, _path) = crate::oscheck::load_system32_module(OLE32)?;
    // SAFETY: `module` is a loaded module that is never freed; the name is NUL-terminated.
    let ex = unsafe { GetProcAddress(module, c"CoInitializeEx".as_ptr().cast()) };
    // SAFETY: as above.
    let security = unsafe { GetProcAddress(module, c"CoInitializeSecurity".as_ptr().cast()) };
    let (Some(ex), Some(security)) = (ex, security) else {
        return Err(Error::last("GetProcAddress"));
    };
    Ok(Com {
        // SAFETY: `CoInitializeEx` of ole32.dll has exactly the signature of `CoInitializeExFn`
        // (objbase.h; the windows-sys declaration); the module stays loaded for the life of the process.
        initialize_ex: unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CoInitializeExFn>(ex)
        },
        // SAFETY: `CoInitializeSecurity` of ole32.dll has exactly the signature of
        // `CoInitializeSecurityFn` (objbase.h; the windows-sys declaration); the module stays loaded.
        initialize_security: unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CoInitializeSecurityFn>(
                security,
            )
        },
    })
}

/// Calls `CoInitializeSecurity` once with `sddl` and the preset's levels and capabilities; returns
/// the HRESULT (0 on success).
fn initialize_security(sddl: &str) -> Result<i32> {
    let com = com()?;
    let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `sd` is a valid out pointer; the size
    // pointer may be null.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(Error::last(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW",
        ));
    }
    let result = with_absolute(sd, |absolute| {
        let capabilities = u32::try_from(EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL).unwrap_or(0);
        // SAFETY: `initialize_security` is ole32's CoInitializeSecurity (signature checked in `com`);
        // `absolute` is a valid absolute security descriptor with owner, group and DACL, alive for the call
        // (COM requires the absolute format); -1 lets COM choose the authentication services; the reserved
        // pointers and the authentication list are null as documented.
        unsafe {
            (com.initialize_security)(
                absolute,
                -1,
                std::ptr::null(),
                std::ptr::null(),
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                std::ptr::null(),
                capabilities,
                std::ptr::null(),
            )
        }
    });
    // SAFETY: `sd` was allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW with LocalAlloc
    // and is freed once, after its absolute copy is no longer used.
    unsafe { LocalFree(sd) };
    result
}

/// Converts a self-relative descriptor into the absolute format COM requires (`MakeAbsoluteSD`) and
/// runs `f` with it; the buffers of the absolute descriptor live until `f` returns.
fn with_absolute(
    relative: PSECURITY_DESCRIPTOR,
    f: impl FnOnce(PSECURITY_DESCRIPTOR) -> i32,
) -> Result<i32> {
    let mut sizes = [0u32; 5];
    let [sd_len, dacl_len, sacl_len, owner_len, group_len] = &mut sizes;
    // SAFETY: a first call with null buffers and zero sizes asks for the sizes (it fails by design).
    unsafe {
        MakeAbsoluteSD(
            relative,
            std::ptr::null_mut(),
            sd_len,
            std::ptr::null_mut(),
            dacl_len,
            std::ptr::null_mut(),
            sacl_len,
            std::ptr::null_mut(),
            owner_len,
            std::ptr::null_mut(),
            group_len,
        )
    };
    if sizes.iter().any(|&s| s > 64 * 1024) || sizes.first() == Some(&0) {
        return Err(Error::last("MakeAbsoluteSD"));
    }
    // 8-byte aligned buffers of the reported sizes (at least one word each).
    let mut bufs: Vec<Vec<u64>> = sizes
        .iter()
        .map(|&s| vec![0u64; usize::try_from(s).unwrap_or(0).div_ceil(8).max(1)])
        .collect();
    let mut ptrs = bufs.iter_mut().map(|b| b.as_mut_ptr().cast::<c_void>());
    let (Some(sd), Some(dacl), Some(sacl), Some(owner), Some(group)) = (
        ptrs.next(),
        ptrs.next(),
        ptrs.next(),
        ptrs.next(),
        ptrs.next(),
    ) else {
        return Err(Error::last("MakeAbsoluteSD"));
    };
    let [sd_len, dacl_len, sacl_len, owner_len, group_len] = &mut sizes;
    // SAFETY: every buffer is writable for the size reported by the first call and 8-byte aligned; the
    // relative descriptor is valid.
    let ok = unsafe {
        MakeAbsoluteSD(
            relative,
            sd,
            sd_len,
            dacl.cast(),
            dacl_len,
            sacl.cast(),
            sacl_len,
            owner,
            owner_len,
            group,
            group_len,
        )
    };
    if ok == 0 {
        return Err(Error::last("MakeAbsoluteSD"));
    }
    let hr = f(sd);
    drop(bufs);
    Ok(hr)
}

/// Initialises COM on the calling thread (multithreaded apartment) and sets the process-wide COM
/// security preset ([`COM_SECURITY_SDDL`]; the helper runs as SYSTEM, so SYSTEM may own the descriptor).
/// Fails if COM security was already set in this process (`RPC_E_TOO_LATE`).
pub fn preset() -> Result<()> {
    preset_with(COM_SECURITY_SDDL)
}

/// The preset with another descriptor: the tests, which do not run as SYSTEM, use their own account as
/// owner and group (SIDs the caller may assign) and keep the same SYSTEM-only access.
pub fn preset_with(sddl: &str) -> Result<()> {
    let com = com()?;
    // SAFETY: `initialize_ex` is ole32's CoInitializeEx (signature checked in `com`); the reserved parameter
    // is null; the apartment flag is valid. S_FALSE (already initialised in the same apartment) is accepted.
    let hr = unsafe { (com.initialize_ex)(std::ptr::null(), COINIT_MULTITHREADED as u32) };
    if hr < 0 {
        return Err(Error::hr("CoInitializeEx", hr));
    }
    match initialize_security(sddl)? {
        0 => Ok(()),
        hr => Err(Error::hr("CoInitializeSecurity", hr)),
    }
}

/// What a later `CoInitializeSecurity` call (for example by vendor code) gets: the HRESULT of a second
/// call with an open descriptor that would admit everyone. After [`preset`] it is `RPC_E_TOO_LATE`.
pub fn later_call_result() -> Result<i32> {
    initialize_security("O:SYG:SYD:(A;;0x1;;;WD)")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs in its own process under nextest: the preset succeeds once, and a later attempt to open COM
    /// security to Everyone is refused with RPC_E_TOO_LATE.
    #[test]
    fn the_preset_is_set_first_and_cannot_be_replaced() {
        let me = crate::process::token_dump().unwrap().user;
        let sddl = COM_SECURITY_SDDL.replace("O:SYG:SY", &format!("O:{me}G:{me}"));
        assert!(sddl.ends_with("D:(A;;0x1;;;SY)"), "{sddl}");
        preset_with(&sddl).unwrap();
        let root = crate::oscheck::system_root().unwrap();
        let ole32 = crate::dll::loaded_path(OLE32).unwrap();
        assert!(
            crate::oscheck::is_system32_module(&ole32, OLE32, &root),
            "{ole32}"
        );
        assert_eq!(later_call_result(), Ok(RPC_E_TOO_LATE));
        assert_eq!(
            preset_with(&sddl),
            Err(Error::hr("CoInitializeSecurity", RPC_E_TOO_LATE))
        );
    }
}
