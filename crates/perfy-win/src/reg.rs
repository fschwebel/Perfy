//! Read-only registry values of `HKEY_LOCAL_MACHINE`, of device keys and (per-user settings) of
//! `HKEY_CURRENT_USER` (inventory, docs/design/sensors.md
//! section 12). Keys are opened with `KEY_QUERY_VALUE` only (plus `READ_CONTROL` for [`hklm_key_strings`]);
//! nothing is ever written.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, split_multi_sz, wide_until_nul, wide_z};
use crate::error::{Error, Result};
use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_BINARY, REG_EXPAND_SZ,
    REG_MULTI_SZ, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetKeySecurity, RegGetValueW,
    RegOpenKeyExW, RegQueryValueExW,
};

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
/// `READ_CONTROL`: read the key's owner and DACL.
const READ_CONTROL: u32 = 0x0002_0000;
/// Largest key descriptor accepted.
const MAX_DESCRIPTOR_BYTES: u32 = 64 << 10;
/// Largest value accepted (a machine `Path` is at most 32 KiB of UTF-16; an EDID at most 32 KiB).
pub const MAX_VALUE_BYTES: usize = 64 << 10;

/// An open registry key, closed on drop.
pub struct Key(HKEY);

impl Key {
    /// Takes ownership of a key handle returned by a successful open call.
    ///
    /// # Safety
    /// `key` must be an open registry key that nothing else closes.
    pub(crate) unsafe fn from_raw(key: HKEY) -> Key {
        Key(key)
    }

    pub(crate) fn raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open call and is closed once, here.
        unsafe { RegCloseKey(self.0) };
    }
}

/// The raw data and registry type of value `name` of an open key; `None` when the value does not exist.
pub fn query(key: &Key, name: &str) -> Result<Option<(u32, Vec<u8>)>> {
    let wide = wide_z(name);
    let mut size = 1024usize;
    loop {
        let mut buf = vec![0u8; size];
        let mut kind = 0u32;
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: the key is open with KEY_QUERY_VALUE; `wide` is NUL-terminated; `buf` is writable for
        // `len` bytes; `kind` and `len` are writable; all outlive the call.
        let status = unsafe {
            RegQueryValueExW(
                key.raw(),
                wide.as_ptr(),
                std::ptr::null(),
                &mut kind,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        let needed = usize::try_from(len).unwrap_or(usize::MAX);
        match status {
            ERROR_SUCCESS => {
                buf.truncate(needed.min(buf.len()));
                return Ok(Some((kind, buf)));
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA if needed > size && needed <= MAX_VALUE_BYTES => size = needed,
            ERROR_MORE_DATA => {
                return Err(Error::TooLarge {
                    api: "RegQueryValueExW",
                    needed,
                });
            }
            other => return Err(Error::win32("RegQueryValueExW", other)),
        }
    }
}

/// A binary value (`REG_BINARY`) of an open key; `None` when absent.
pub fn query_binary(key: &Key, name: &str) -> Result<Option<Vec<u8>>> {
    match query(key, name)? {
        None => Ok(None),
        Some((REG_BINARY, data)) => Ok(Some(data)),
        Some(_) => Err(Error::Malformed {
            api: "RegQueryValueExW",
            what: "value is not REG_BINARY",
        }),
    }
}

/// The UTF-16 code units of registry string data (without trailing NULs handled by the caller).
fn units(data: &[u8]) -> Vec<u16> {
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect()
}

/// The strings of string data of type `kind`: one string for `REG_SZ` and `REG_EXPAND_SZ` (cut at the first
/// NUL), the list of a `REG_MULTI_SZ`; `None` for other types.
pub fn strings_of(kind: u32, data: &[u8]) -> Option<Vec<String>> {
    let u = units(data);
    match kind {
        REG_SZ | REG_EXPAND_SZ => Some(vec![wide_until_nul(&u)]),
        REG_MULTI_SZ => Some(
            split_multi_sz(&u)
                .iter()
                .map(|s| String::from_utf16_lossy(s))
                .collect(),
        ),
        _ => None,
    }
}

/// A string value of `HKEY_LOCAL_MACHINE\<subkey>`: `REG_SZ`, `REG_EXPAND_SZ` (expanded with this process's
/// environment by `RegGetValueW`) or `REG_MULTI_SZ` (one string per entry); `None` when the value does not
/// exist.
pub fn hklm_strings(subkey: &str, value: &str) -> Result<Option<Vec<String>>> {
    let sub = wide_z(subkey);
    strings_value(HKEY_LOCAL_MACHINE, Some(sub.as_slice()), value)
}

/// A key's owner and DACL with one of its string values ([`hklm_key_strings`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStrings {
    /// Self-relative security descriptor (owner and DACL), for `crate::secdesc::parse`.
    pub descriptor: Vec<u8>,
    /// The value; `None` when it does not exist.
    pub value: Option<Vec<String>>,
}

/// `HKEY_LOCAL_MACHINE\<subkey>` opened once with `KEY_QUERY_VALUE | READ_CONTROL`: its owner and DACL (a
/// self-relative descriptor for `crate::secdesc::parse`) and the string value `value` read through the same
/// handle, so the value belongs to the key whose descriptor was read. `None` when the key does not exist; the
/// value is `None` when it does not exist.
pub fn hklm_key_strings(subkey: &str, value: &str) -> Result<Option<KeyStrings>> {
    let sub = wide_z(subkey);
    let mut raw: HKEY = std::ptr::null_mut();
    // SAFETY: the predefined key is valid; `sub` is NUL-terminated and outlives the call; `raw` is a valid out
    // pointer.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            0,
            KEY_QUERY_VALUE | READ_CONTROL,
            &mut raw,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(None),
        other => return Err(Error::win32("RegOpenKeyExW", other)),
    }
    // SAFETY: `raw` was just opened by a successful RegOpenKeyExW and nothing else closes it.
    let key = unsafe { Key::from_raw(raw) };
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a size query: the descriptor pointer is null, `needed` is a valid in/out pointer holding 0, and
    // the key handle is open for the call.
    let status = unsafe { RegGetKeySecurity(key.raw(), info, std::ptr::null_mut(), &mut needed) };
    if status != ERROR_INSUFFICIENT_BUFFER || needed == 0 || needed > MAX_DESCRIPTOR_BYTES {
        return Err(Error::win32("RegGetKeySecurity", status));
    }
    let mut buf = AlignedBuf::zeroed(usize::try_from(needed).unwrap_or(0));
    let mut len = buf.capacity_u32();
    // SAFETY: `buf` is a writable, 8-byte aligned buffer of `len` bytes that outlives the call; `len` is a
    // valid in/out pointer; the key handle is open for the call.
    let status = unsafe { RegGetKeySecurity(key.raw(), info, buf.as_mut_ptr(), &mut len) };
    if status != ERROR_SUCCESS {
        return Err(Error::win32("RegGetKeySecurity", status));
    }
    buf.set_len(usize::try_from(len).unwrap_or(0));
    let descriptor = buf.bytes().to_vec();
    let value = strings_value(key.raw(), None, value)?;
    Ok(Some(KeyStrings { descriptor, value }))
}

/// A string value of `root` (or of its `subkey`): `REG_SZ`, `REG_EXPAND_SZ` (expanded) or `REG_MULTI_SZ`.
fn strings_value(root: HKEY, subkey: Option<&[u16]>, value: &str) -> Result<Option<Vec<String>>> {
    let sub = subkey.map_or(std::ptr::null(), <[u16]>::as_ptr);
    let name = wide_z(value);
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_RT_REG_MULTI_SZ;
    let mut size = 2048usize;
    loop {
        let mut buf = vec![0u8; size];
        let mut kind = 0u32;
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `root` is the predefined key or an open key the caller holds for the call; `sub` is null or
        // NUL-terminated (`wide_z`); `name` is NUL-terminated; `buf` is writable for `len` bytes; `kind` and
        // `len` are writable; all outlive the call. RegGetValueW opens the subkey with KEY_QUERY_VALUE and
        // closes it itself.
        let status = unsafe {
            RegGetValueW(
                root,
                sub,
                name.as_ptr(),
                flags,
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        let needed = usize::try_from(len).unwrap_or(usize::MAX);
        match status {
            ERROR_SUCCESS => {
                buf.truncate(needed.min(buf.len()));
                // An expanded REG_EXPAND_SZ is returned as REG_SZ.
                return strings_of(kind, &buf).map(Some).ok_or(Error::Malformed {
                    api: "RegGetValueW",
                    what: "value is not a string",
                });
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA if needed > size && needed <= MAX_VALUE_BYTES => size = needed,
            ERROR_MORE_DATA => {
                return Err(Error::TooLarge {
                    api: "RegGetValueW",
                    needed,
                });
            }
            other => return Err(Error::win32("RegGetValueW", other)),
        }
    }
}

/// A binary value (`REG_BINARY`) of `HKEY_LOCAL_MACHINE\<subkey>`; `None` when the value does not exist. Any
/// other type is refused by `RegGetValueW` (`ERROR_UNSUPPORTED_TYPE`).
pub fn hklm_binary(subkey: &str, value: &str) -> Result<Option<Vec<u8>>> {
    binary(HKEY_LOCAL_MACHINE, subkey, value)
}

/// A binary value (`REG_BINARY`) of `HKEY_CURRENT_USER\<subkey>` (the calling thread's user; Windows' Startup apps
/// state, read by the window); `None` when the value or the key does not exist.
pub fn hkcu_binary(subkey: &str, value: &str) -> Result<Option<Vec<u8>>> {
    binary(HKEY_CURRENT_USER, subkey, value)
}

fn binary(root: HKEY, subkey: &str, value: &str) -> Result<Option<Vec<u8>>> {
    let sub = wide_z(subkey);
    let name = wide_z(value);
    let mut size = 64usize;
    loop {
        let mut buf = vec![0u8; size];
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `root` is a predefined key; `sub` and `name` are NUL-terminated; `buf` is writable for
        // `len` bytes; `len` is writable; the type pointer may be null; all outlive the call. RegGetValueW
        // opens the subkey with KEY_QUERY_VALUE and closes it itself.
        let status = unsafe {
            RegGetValueW(
                root,
                sub.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_BINARY,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        let needed = usize::try_from(len).unwrap_or(usize::MAX);
        match status {
            ERROR_SUCCESS => {
                buf.truncate(needed.min(buf.len()));
                return Ok(Some(buf));
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA if needed > size && needed <= MAX_VALUE_BYTES => size = needed,
            ERROR_MORE_DATA => {
                return Err(Error::TooLarge {
                    api: "RegGetValueW",
                    needed,
                });
            }
            other => return Err(Error::win32("RegGetValueW", other)),
        }
    }
}

/// A `REG_DWORD` value of `HKEY_LOCAL_MACHINE\<subkey>`; `None` when the value or the key does not exist.
/// Any other type is refused by `RegGetValueW` (`ERROR_UNSUPPORTED_TYPE`).
pub fn hklm_dword(subkey: &str, value: &str) -> Result<Option<u32>> {
    dword(HKEY_LOCAL_MACHINE, subkey, value)
}

/// A `REG_DWORD` value of `HKEY_CURRENT_USER\<subkey>` (the calling thread's user; per-user settings such as
/// Game Mode, read by the agent); `None` when the value or the key does not exist.
pub fn hkcu_dword(subkey: &str, value: &str) -> Result<Option<u32>> {
    dword(HKEY_CURRENT_USER, subkey, value)
}

fn dword(root: HKEY, subkey: &str, value: &str) -> Result<Option<u32>> {
    let sub = wide_z(subkey);
    let name = wide_z(value);
    let mut data = 0u32;
    let mut len = 4u32;
    // SAFETY: `root` is a predefined key; `sub` and `name` are NUL-terminated; `data` is writable for
    // `len` (4) bytes; `len` is writable; the type pointer may be null; all outlive the call. RegGetValueW
    // opens the subkey with KEY_QUERY_VALUE and closes it itself.
    let status = unsafe {
        RegGetValueW(
            root,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            std::ptr::from_mut(&mut data).cast(),
            &mut len,
        )
    };
    match status {
        ERROR_SUCCESS if len == 4 => Ok(Some(data)),
        ERROR_SUCCESS => Err(Error::Malformed {
            api: "RegGetValueW",
            what: "REG_DWORD of unexpected size",
        }),
        ERROR_FILE_NOT_FOUND => Ok(None),
        other => Err(Error::win32("RegGetValueW", other)),
    }
}

/// `KEY_QUERY_VALUE`, the only access this module opens keys with.
pub const QUERY_ONLY: u32 = KEY_QUERY_VALUE;

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn string_data_is_cut_at_nul_and_multi_strings_are_split() {
        assert_eq!(
            strings_of(REG_SZ, &utf16("C:\\Windows\0junk")),
            Some(vec!["C:\\Windows".to_owned()])
        );
        assert_eq!(
            strings_of(REG_MULTI_SZ, &utf16("?:\\pagefile.sys\0D:\\x 0 0\0\0")),
            Some(vec!["?:\\pagefile.sys".to_owned(), "D:\\x 0 0".to_owned()])
        );
        assert_eq!(strings_of(REG_BINARY, &[1, 2]), None);
        assert_eq!(
            strings_of(REG_SZ, &[0x41, 0, 0x42]),
            Some(vec!["A".to_owned()]),
            "odd byte dropped"
        );
    }

    #[test]
    fn os_machine_path_and_paging_files_are_readable_without_privileges() {
        let env = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
        let path = hklm_strings(env, "Path").unwrap().expect("a machine Path");
        assert_eq!(path.len(), 1);
        assert!(
            path[0].to_ascii_lowercase().contains("system32"),
            "the expanded machine Path holds System32"
        );
        let mm = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
        assert!(hklm_strings(mm, "PagingFiles").is_ok());
        assert_eq!(hklm_strings(mm, "NoSuchValuePerfyTest").unwrap(), None);
    }

    #[test]
    fn os_processor_update_revision_is_a_readable_binary_value() {
        let cpu = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
        let rev = hklm_binary(cpu, "Update Revision").unwrap();
        assert!(rev.is_some_and(|r| r.len() == 4 || r.len() == 8));
        assert_eq!(hklm_binary(cpu, "NoSuchValuePerfyTest").unwrap(), None);
        assert!(
            hklm_binary(cpu, "ProcessorNameString").is_err(),
            "a string is refused"
        );
    }

    #[test]
    fn os_dword_values_are_readable_and_absent_keys_are_none() {
        let cpu = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
        assert!(hklm_dword(cpu, "~MHz").unwrap().is_some_and(|mhz| mhz > 0));
        assert!(
            hklm_dword(cpu, "ProcessorNameString").is_err(),
            "a string is refused"
        );
        assert_eq!(hklm_dword(cpu, "NoSuchValuePerfyTest").unwrap(), None);
        assert_eq!(
            hklm_dword(r"SOFTWARE\NoSuchKeyPerfyTest", "x").unwrap(),
            None
        );
    }

    /// Per-user values: `Control Panel\Desktop` exists in every profile; its `PaintDesktopVersion` is a
    /// `REG_DWORD` when set; a missing key or value is `None`; a string is refused.
    #[test]
    fn os_current_user_dword_values_are_readable() {
        let desktop = r"Control Panel\Desktop";
        assert!(hkcu_dword(desktop, "PaintDesktopVersion").is_ok());
        assert!(
            hkcu_dword(desktop, "WheelScrollLines").is_err(),
            "a string is refused"
        );
        assert_eq!(hkcu_dword(desktop, "NoSuchValuePerfyTest").unwrap(), None);
        assert_eq!(
            hkcu_dword(r"Software\NoSuchKeyPerfyTest", "x").unwrap(),
            None
        );
    }

    /// SG2 B1-F03: a key's owner and DACL and a value come from one handle; an existing system key has a trusted
    /// owner and a DACL; a missing key or value is `None`.
    #[test]
    fn os_key_descriptor_and_value_are_read_through_one_handle() {
        let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let read = hklm_key_strings(key, "ProductName").unwrap().expect("key");
        assert!(read.value.is_some_and(|v| v.len() == 1 && !v[0].is_empty()));
        let d = crate::secdesc::parse(&read.descriptor).expect("descriptor");
        // Its owner is a trusted account (some service SIDs may set values here, so the full policy is not
        // asserted on a system key).
        assert!(
            d.owner
                .as_deref()
                .is_some_and(|o| crate::secdesc::TRUSTED.contains(&o)),
            "{:?}",
            d.owner
        );
        assert!(d.dacl.is_some_and(|aces| !aces.is_empty()));
        let none = hklm_key_strings(key, "NoSuchValuePerfyTest")
            .unwrap()
            .expect("key");
        assert_eq!(none.value, None);
        assert_eq!(
            hklm_key_strings(r"SOFTWARE\NoSuchKeyPerfyTest", "x").unwrap(),
            None
        );
    }
}
