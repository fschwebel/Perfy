//! The BitLocker protection state of the fixed volumes from the shell property
//! `System.Volume.BitLockerProtection` (sensors.md §2, advisor.md D1): no WMI, no administrator rights, readable
//! by the user (the agent, M4a).
//!
//! The functions come from System32 `ole32.dll` (`CoInitializeEx`, `CoUninitialize`, `PropVariantClear`),
//! `propsys.dll` (`PSGetPropertyKeyFromName`) and `shell32.dll` (`SHGetPropertyStoreFromParsingName`), loaded by
//! full path when the state is read (`crate::oscheck::load_system32_module`, as `crate::comsec` does), not
//! imported, so a process that never reads it never maps the shell. The read runs on a thread of its own in a
//! single-threaded apartment, which is initialised and uninitialised there.
//!
//! `IPropertyStore` (propsys.h, `{886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99}`) and `PROPVARIANT` (propidlbase.h,
//! 24 bytes on x64) are hand-declared below with asserted sizes; only `GetValue` and `Release` are called.

use crate::error::{Error, Result};
use std::ffi::c_void;
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
use windows_sys::core::GUID;

/// The canonical property name.
pub const BITLOCKER_PROTECTION: &str = "System.Volume.BitLockerProtection";

/// `DRIVE_FIXED` (fileapi.h).
const DRIVE_FIXED: u32 = 3;
/// `COINIT_APARTMENTTHREADED` (objbase.h).
const COINIT_APARTMENTTHREADED: u32 = 0x2;
/// `GPS_DEFAULT` (propsys.h).
const GPS_DEFAULT: i32 = 0;
/// `VT_EMPTY`, `VT_I4`, `VT_UI4` (wtypes.h).
const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_UI4: u16 = 19;

/// `IID_IPropertyStore`.
const IID_IPROPERTY_STORE: GUID = GUID::from_u128(0x886d8eeb_8cf2_4446_8d02_cdba1dbdcf99);

/// `PROPERTYKEY` (wtypes.h): a format id and a property id.
#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: GUID,
    pid: u32,
}
const _: () = assert!(size_of::<PropertyKey>() == 20);

/// `PROPVARIANT` (propidlbase.h): the type, three reserved words and a 16-byte union (x64).
#[repr(C)]
struct PropVariant {
    vt: u16,
    reserved: [u16; 3],
    data: [u64; 2],
}
const _: () = assert!(size_of::<PropVariant>() == 24);

/// The `IPropertyStore` vtable (propsys.h): IUnknown, then GetCount, GetAt, GetValue, SetValue, Commit.
#[repr(C)]
struct PropertyStoreVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_count: usize,
    get_at: usize,
    get_value: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> i32,
    set_value: usize,
    commit: usize,
}

type CoInitializeExFn = unsafe extern "system" fn(*const c_void, u32) -> i32;
type CoUninitializeFn = unsafe extern "system" fn();
type PropVariantClearFn = unsafe extern "system" fn(*mut PropVariant) -> i32;
type PsGetPropertyKeyFromNameFn = unsafe extern "system" fn(*const u16, *mut PropertyKey) -> i32;
type ShGetPropertyStoreFn =
    unsafe extern "system" fn(*const u16, *mut c_void, i32, *const GUID, *mut *mut c_void) -> i32;

struct Api {
    co_initialize_ex: CoInitializeExFn,
    co_uninitialize: CoUninitializeFn,
    prop_variant_clear: PropVariantClearFn,
    key_from_name: PsGetPropertyKeyFromNameFn,
    store_from_parsing_name: ShGetPropertyStoreFn,
}

/// Resolves `name` in System32 `module` (loaded by full path, never freed) as a function pointer.
///
/// # Safety
/// `F` must be the export's exact `extern "system"` function-pointer type.
unsafe fn resolve<F: Copy>(module: &str, name: &'static std::ffi::CStr) -> Result<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    let (handle, _path) = crate::oscheck::load_system32_module(module)?;
    // SAFETY: `handle` is a loaded module that is never freed; `name` is NUL-terminated.
    let proc = unsafe { GetProcAddress(handle, name.as_ptr().cast()) };
    let Some(proc) = proc else {
        return Err(Error::last("GetProcAddress"));
    };
    // SAFETY: `F` is the export's function-pointer type (the caller's contract), of pointer size (asserted).
    Ok(unsafe { std::mem::transmute_copy::<unsafe extern "system" fn() -> isize, F>(&proc) })
}

fn api() -> Result<Api> {
    // SAFETY (each call): the type is the documented signature of the export (objbase.h, propvarutil.h,
    // propsys.h, shobjidl_core.h).
    Ok(Api {
        // SAFETY: see above.
        co_initialize_ex: unsafe { resolve("ole32.dll", c"CoInitializeEx")? },
        // SAFETY: see above.
        co_uninitialize: unsafe { resolve("ole32.dll", c"CoUninitialize")? },
        // SAFETY: see above.
        prop_variant_clear: unsafe { resolve("ole32.dll", c"PropVariantClear")? },
        // SAFETY: see above.
        key_from_name: unsafe { resolve("propsys.dll", c"PSGetPropertyKeyFromName")? },
        // SAFETY: see above.
        store_from_parsing_name: unsafe {
            resolve("shell32.dll", c"SHGetPropertyStoreFromParsingName")?
        },
    })
}

/// The protection value of one volume: `None` when the property is empty (not a BitLocker-capable volume).
fn protection(api: &Api, key: &PropertyKey, root: &str) -> Result<Option<i64>> {
    let path: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
    let mut store: *mut c_void = std::ptr::null_mut();
    // SAFETY: `path` is NUL-terminated and outlives the call; no bind context; the IID is IPropertyStore and
    // `store` is a valid out pointer.
    let hr = unsafe {
        (api.store_from_parsing_name)(
            path.as_ptr(),
            std::ptr::null_mut(),
            GPS_DEFAULT,
            &IID_IPROPERTY_STORE,
            &mut store,
        )
    };
    if hr < 0 || store.is_null() {
        return Err(Error::hr("SHGetPropertyStoreFromParsingName", hr));
    }
    // SAFETY: `store` is a live IPropertyStore (one reference, owned here); its first field is the vtable
    // pointer.
    let vtbl_ptr = unsafe { *store.cast::<*const PropertyStoreVtbl>() };
    // SAFETY: the vtable is static data of the implementation, valid while the object lives.
    let vtbl = unsafe { &*vtbl_ptr };
    let mut value = PropVariant {
        vt: VT_EMPTY,
        reserved: [0; 3],
        data: [0; 2],
    };
    // SAFETY: `store` is live; `key` and `value` are valid for the call.
    let hr = unsafe { (vtbl.get_value)(store, key, &mut value) };
    let result = if hr < 0 {
        Err(Error::hr("IPropertyStore::GetValue", hr))
    } else {
        let low = value.data[0];
        Ok(match value.vt {
            VT_EMPTY => None,
            // The low 32 bits of the union hold the integer.
            VT_I4 => Some(i64::from((low & 0xFFFF_FFFF) as u32 as i32)),
            VT_UI4 => Some(i64::from((low & 0xFFFF_FFFF) as u32)),
            _ => {
                return {
                    // SAFETY: `value` was filled by GetValue and is cleared once.
                    unsafe { (api.prop_variant_clear)(&mut value) };
                    // SAFETY: releases the one reference held here.
                    unsafe { (vtbl.release)(store) };
                    Err(Error::Malformed {
                        api: "IPropertyStore::GetValue",
                        what: "BitLockerProtection is not a 32-bit integer",
                    })
                };
            }
        })
    };
    // SAFETY: `value` was initialised (VT_EMPTY) or filled by GetValue; it is cleared once.
    unsafe { (api.prop_variant_clear)(&mut value) };
    // SAFETY: releases the one reference held here; the store is not used afterwards.
    unsafe { (vtbl.release)(store) };
    result
}

/// The fixed volumes' drive letters (`GetLogicalDrives`, `GetDriveTypeW` = `DRIVE_FIXED`).
pub fn fixed_drive_letters() -> Vec<u8> {
    // SAFETY: no precondition.
    let mask = unsafe { GetLogicalDrives() };
    (0u8..26)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| b'A'.saturating_add(i))
        .filter(|&letter| {
            let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
            // SAFETY: `root` is a NUL-terminated root path.
            unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
        })
        .collect()
}

/// The protection value of each volume of `letters`, each with its own result (item 460: one volume whose read
/// failed lost the states of every volume); `Err` when the property key or COM cannot be set up.
fn read_all(letters: &[u8]) -> Result<Vec<(u8, Result<Option<i64>>)>> {
    let api = api()?;
    // SAFETY: first COM call of this (new) thread; reserved pointer null.
    let hr = unsafe { (api.co_initialize_ex)(std::ptr::null(), COINIT_APARTMENTTHREADED) };
    if hr < 0 {
        return Err(Error::hr("CoInitializeEx", hr));
    }
    let name: Vec<u16> = BITLOCKER_PROTECTION.encode_utf16().chain(Some(0)).collect();
    let mut key = PropertyKey {
        fmtid: GUID::from_u128(0),
        pid: 0,
    };
    // SAFETY: `name` is NUL-terminated; `key` is a valid out pointer.
    let hr = unsafe { (api.key_from_name)(name.as_ptr(), &mut key) };
    let result = if hr < 0 {
        Err(Error::hr("PSGetPropertyKeyFromName", hr))
    } else {
        Ok(letters
            .iter()
            .map(|&letter| {
                let root = format!("{}:\\", char::from(letter));
                (letter, protection(&api, &key, &root))
            })
            .collect())
    };
    // SAFETY: balances the successful CoInitializeEx of this thread.
    unsafe { (api.co_uninitialize)() };
    result
}

/// The raw `System.Volume.BitLockerProtection` value of each fixed volume, in drive-letter order, each with its own
/// result (`Ok(None)`: the property is empty for that volume; `Err`: that volume's read failed, item 460). Runs on a
/// thread of its own (a single-threaded COM apartment).
pub fn bitlocker_protection() -> Result<Vec<(u8, Result<Option<i64>>)>> {
    let letters = fixed_drive_letters();
    std::thread::Builder::new()
        .name("perfy-shell-property".to_owned())
        .spawn(move || read_all(&letters))
        .map_err(|_| Error::Unsupported {
            api: "CreateThread",
            what: "no thread for the shell property read",
        })?
        .join()
        .unwrap_or(Err(Error::Malformed {
            api: "SHGetPropertyStoreFromParsingName",
            what: "the shell property read panicked",
        }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The system volume is fixed, and the property reads as an integer or as empty for every fixed volume.
    #[test]
    fn os_every_fixed_volume_has_a_protection_value_or_none() {
        let letters = fixed_drive_letters();
        assert!(!letters.is_empty());
        let states = bitlocker_protection().unwrap();
        assert_eq!(states.iter().map(|(l, _)| *l).collect::<Vec<_>>(), letters);
        for (_, state) in states {
            let state = state.unwrap();
            assert!(state.is_none_or(|v| (0..=255).contains(&v)), "{state:?}");
        }
    }
}
