//! Registry writes of the installer's custom action (M3b, architecture.md §4 and §7.3): the admin-only key
//! `HKLM\SOFTWARE\Perfy` (value `ReaderSid`) and its `Setup` subkey, which holds the rollback journal.
//!
//! Keys are created with an explicit protected descriptor and the descriptor is set again on an existing key,
//! so the key never keeps an inherited or earlier DACL. Values are written and read with explicit types. The
//! hive is a parameter so that tests run in `HKEY_CURRENT_USER` under a unique `Software\perfy-test-<id>`
//! path; the custom action passes [`Hive::LocalMachine`] only.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, split_multi_sz, wide_until_nul, wide_z};
use crate::error::{Error, Result};
use crate::sddl::SecurityDescriptor;
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_QUERY_VALUE, KEY_WOW64_64KEY,
    REG_OPTION_NON_VOLATILE, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW,
    RegGetKeySecurity, RegOpenKeyExW, RegQueryValueExW, RegSetKeySecurity, RegSetValueExW,
};
/// The string types of [`RawValue::kind`].
pub use windows_sys::Win32::System::Registry::{REG_EXPAND_SZ, REG_MULTI_SZ, REG_SZ};

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
/// `READ_CONTROL`: read the key's owner and DACL.
const READ_CONTROL: u32 = 0x0002_0000;
/// Largest key descriptor accepted.
const MAX_DESCRIPTOR_BYTES: u32 = 64 << 10;
const MAX_VALUE_BYTES: usize = 64 << 10;

/// The hive of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hive {
    LocalMachine,
    /// Tests only: the current user's hive.
    CurrentUser,
}

impl Hive {
    fn raw(self) -> HKEY {
        match self {
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
            Hive::CurrentUser => HKEY_CURRENT_USER,
        }
    }
}

/// An open key with write access, closed on drop.
pub struct WriteKey(HKEY);

impl Drop for WriteKey {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful RegCreateKeyExW or RegOpenKeyExW and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn status(api: &'static str, code: u32) -> Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(Error::win32(api, code))
    }
}

/// Creates (or opens) `hive\subkey` in the 64-bit view with `sddl` as its descriptor, which is also applied
/// to an existing key (protected DACL).
pub fn create_key(hive: Hive, subkey: &str, sddl: &str) -> Result<WriteKey> {
    let mut sd = SecurityDescriptor::from_sddl(sddl)?;
    let sa = sd.attributes();
    let wide = wide_z(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    let mut disposition = 0u32;
    // SAFETY: the predefined hive is valid; `wide` is NUL-terminated; `sa` points at the descriptor owned by
    // `sd`; the out pointers are writable; all outlive the call.
    let code = unsafe {
        RegCreateKeyExW(
            hive.raw(),
            wide.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            &sa,
            &mut key,
            &mut disposition,
        )
    };
    status("RegCreateKeyExW", code)?;
    let key = WriteKey(key);
    // SAFETY: the key is open with KEY_ALL_ACCESS (WRITE_DAC); the descriptor is valid for the call.
    let code = unsafe {
        RegSetKeySecurity(
            key.0,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            sd.bytes().as_ptr().cast_mut().cast(),
        )
    };
    status("RegSetKeySecurity", code)?;
    Ok(key)
}

/// Opens an existing `hive\subkey` for writing; `Ok(None)` when it does not exist.
pub fn open_key(hive: Hive, subkey: &str) -> Result<Option<WriteKey>> {
    let wide = wide_z(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: the predefined hive is valid; `wide` is NUL-terminated; `key` is writable.
    let code = unsafe {
        RegOpenKeyExW(
            hive.raw(),
            wide.as_ptr(),
            0,
            KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    match code {
        ERROR_SUCCESS => Ok(Some(WriteKey(key))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        other => Err(Error::win32("RegOpenKeyExW", other)),
    }
}

fn set(key: &WriteKey, name: &str, kind: u32, data: &[u8]) -> Result<()> {
    let wide = wide_z(name);
    let bytes = u32::try_from(data.len()).map_err(|_| Error::TooLarge {
        api: "RegSetValueExW",
        needed: data.len(),
    })?;
    // SAFETY: the key is open for writing; `wide` is NUL-terminated; `data` spans `bytes` bytes.
    let code = unsafe { RegSetValueExW(key.0, wide.as_ptr(), 0, kind, data.as_ptr(), bytes) };
    status("RegSetValueExW", code)
}

/// UTF-16 units as the registry stores them (little-endian bytes).
fn unit_bytes(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|u| u.to_le_bytes()).collect()
}

/// Writes `value` as `REG_SZ`.
pub fn set_string(key: &WriteKey, name: &str, value: &str) -> Result<()> {
    set(key, name, REG_SZ, &unit_bytes(&wide_z(value)))
}

/// Writes `values` as `REG_MULTI_SZ` (no entry may be empty or contain a NUL).
pub fn set_multi(key: &WriteKey, name: &str, values: &[String]) -> Result<()> {
    if values.iter().any(|v| v.is_empty() || v.contains('\0')) {
        return Err(Error::Malformed {
            api: "RegSetValueExW",
            what: "empty or NUL-containing REG_MULTI_SZ entry",
        });
    }
    let mut units: Vec<u16> = Vec::new();
    for v in values {
        units.extend(v.encode_utf16());
        units.push(0);
    }
    units.push(0);
    set(key, name, REG_MULTI_SZ, &unit_bytes(&units))
}

/// Writes back a string value exactly as [`read_value`] returned it (type and bytes), so a rollback restores
/// what an administrator wrote, blank entries included; a value of another type is refused.
pub fn set_value(key: &WriteKey, name: &str, value: &RawValue) -> Result<()> {
    if !value.is_string() {
        return Err(Error::Malformed {
            api: "RegSetValueExW",
            what: "value is not REG_SZ, REG_EXPAND_SZ or REG_MULTI_SZ",
        });
    }
    set(key, name, value.kind, &value.data)
}

/// Deletes value `name`; `Ok(false)` when it did not exist.
pub fn delete_value(key: &WriteKey, name: &str) -> Result<bool> {
    let wide = wide_z(name);
    // SAFETY: the key is open for writing; `wide` is NUL-terminated.
    match unsafe { RegDeleteValueW(key.0, wide.as_ptr()) } {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        other => Err(Error::win32("RegDeleteValueW", other)),
    }
}

/// Most names [`value_names`] and [`subkey_names`] return: Perfy's key holds a handful; more is refused.
pub const MAX_NAMES: u32 = 1024;
/// The longest value name the registry stores, in UTF-16 units (16383, with room for the NUL).
const VALUE_NAME_UNITS: usize = 16_384;
/// The longest key name the registry stores, in UTF-16 units (255, with room for the NUL).
const KEY_NAME_UNITS: usize = 256;
/// `ERROR_NO_MORE_ITEMS`.
const ERROR_NO_MORE_ITEMS: u32 = 259;

/// The names of the values of `key`, the default value as an empty name (R475-F4: what a real uninstall deletes
/// while it keeps the broker's safety marks). More than [`MAX_NAMES`] is an error.
pub fn value_names(key: &WriteKey) -> Result<Vec<String>> {
    enum_names(VALUE_NAME_UNITS, "RegEnumValueW", |index, buf, len| {
        // SAFETY: the key is open; `buf` is writable for `*len` units; type and data are not asked for.
        unsafe {
            windows_sys::Win32::System::Registry::RegEnumValueW(
                key.0,
                index,
                buf,
                len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        }
    })
}

/// The names of the subkeys of `key`. More than [`MAX_NAMES`] is an error.
pub fn subkey_names(key: &WriteKey) -> Result<Vec<String>> {
    enum_names(KEY_NAME_UNITS, "RegEnumKeyExW", |index, buf, len| {
        // SAFETY: the key is open; `buf` is writable for `*len` units; class and time are not asked for.
        unsafe {
            windows_sys::Win32::System::Registry::RegEnumKeyExW(
                key.0,
                index,
                buf,
                len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        }
    })
}

/// Calls `call(index, buffer, units)` for index 0, 1, ... until `ERROR_NO_MORE_ITEMS`; each success gives the
/// name of `units` UTF-16 units the call wrote into the buffer.
fn enum_names(
    units: usize,
    api: &'static str,
    call: impl Fn(u32, *mut u16, *mut u32) -> u32,
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut buf = vec![0u16; units];
    for index in 0..=MAX_NAMES {
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        match call(index, buf.as_mut_ptr(), &mut len) {
            ERROR_SUCCESS => {}
            ERROR_NO_MORE_ITEMS => return Ok(out),
            other => return Err(Error::win32(api, other)),
        }
        if index == MAX_NAMES {
            break;
        }
        let written = usize::try_from(len).unwrap_or(usize::MAX);
        let name = buf.get(..written).ok_or(Error::Malformed {
            api,
            what: "a name longer than its buffer",
        })?;
        out.push(String::from_utf16_lossy(name));
    }
    Err(Error::Malformed {
        api,
        what: "more names than a Perfy key holds",
    })
}

/// Deletes `hive\subkey` with every subkey and value; `Ok(false)` when it did not exist.
pub fn delete_tree(hive: Hive, subkey: &str) -> Result<bool> {
    let Some(parent_path) = subkey.rsplit_once('\\') else {
        return Err(Error::Malformed {
            api: "RegDeleteTreeW",
            what: "a top-level key is never deleted",
        });
    };
    let Some(parent) = open_key(hive, parent_path.0)? else {
        return Ok(false);
    };
    let child = wide_z(parent_path.1);
    // SAFETY: the parent key is open with KEY_ALL_ACCESS; `child` is NUL-terminated.
    match unsafe { RegDeleteTreeW(parent.0, child.as_ptr()) } {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(false),
        other => return Err(Error::win32("RegDeleteTreeW", other)),
    }
    // RegDeleteTreeW leaves the key itself; delete it through its parent.
    let code = {
        use windows_sys::Win32::System::Registry::RegDeleteKeyExW;
        // SAFETY: as above; the 64-bit view.
        unsafe { RegDeleteKeyExW(parent.0, child.as_ptr(), KEY_WOW64_64KEY, 0) }
    };
    match code {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(true),
        other => Err(Error::win32("RegDeleteKeyExW", other)),
    }
}

/// A value's type and data exactly as stored, read by [`read_value`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawValue {
    /// The registry type (`REG_SZ`, `REG_EXPAND_SZ`, `REG_MULTI_SZ`, ...).
    pub kind: u32,
    /// The data, as many bytes as the registry returned.
    pub data: Vec<u8>,
}

impl RawValue {
    /// `REG_SZ`, `REG_EXPAND_SZ` or `REG_MULTI_SZ`.
    pub fn is_string(&self) -> bool {
        matches!(self.kind, REG_SZ | REG_EXPAND_SZ | REG_MULTI_SZ)
    }

    /// The strings of a string value (`REG_SZ` and `REG_EXPAND_SZ`, unexpanded, give one, `REG_MULTI_SZ` one
    /// per entry up to the first empty one). Other types are an error.
    pub fn strings(&self) -> Result<Vec<String>> {
        // An odd trailing byte becomes the low byte of a last unit, as a UTF-16 buffer would read it.
        let units: Vec<u16> = self
            .data
            .chunks(2)
            .map(|c| {
                u16::from_le_bytes([
                    c.first().copied().unwrap_or(0),
                    c.get(1).copied().unwrap_or(0),
                ])
            })
            .collect();
        match self.kind {
            // REG_EXPAND_SZ is returned as stored, never expanded with this process's environment.
            REG_SZ | REG_EXPAND_SZ => Ok(vec![wide_until_nul(&units)]),
            REG_MULTI_SZ => Ok(split_multi_sz(&units)
                .iter()
                .map(|u| String::from_utf16_lossy(u))
                .collect()),
            _ => Err(Error::Malformed {
                api: "RegQueryValueExW",
                what: "value is not REG_SZ or REG_MULTI_SZ",
            }),
        }
    }
}

/// The strings of value `name` of `hive\subkey` ([`RawValue::strings`]);
/// `Ok(None)` when the key or the value does not exist. Other types are an error.
pub fn read_strings(hive: Hive, subkey: &str, name: &str) -> Result<Option<Vec<String>>> {
    read_value(hive, subkey, name)?
        .map(|v| v.strings())
        .transpose()
}

/// The type and data of value `name` of `hive\subkey`, any type, at most 64 KiB; `Ok(None)` when the key or
/// the value does not exist.
pub fn read_value(hive: Hive, subkey: &str, name: &str) -> Result<Option<RawValue>> {
    match open_for(hive, subkey, KEY_QUERY_VALUE)? {
        Some(key) => query_value(&key, name),
        None => Ok(None),
    }
}

/// A key's owner and DACL with one of its values, read through one handle ([`read_value_and_descriptor`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyValue {
    /// Self-relative security descriptor (owner and DACL), for `crate::secdesc::parse`.
    pub descriptor: Vec<u8>,
    /// The value; `None` when it does not exist.
    pub value: Option<RawValue>,
}

/// `hive\subkey` opened once with `KEY_QUERY_VALUE | READ_CONTROL`: its owner and DACL and the value `name`
/// read through the same handle, so the value belongs to the key whose descriptor was read (R475b-1: a value
/// is kept only from a key no other trustee could write, the check the collector makes on the key it reads
/// with `crate::reg::hklm_key_strings`). `Ok(None)` when the key does not exist.
pub fn read_value_and_descriptor(hive: Hive, subkey: &str, name: &str) -> Result<Option<KeyValue>> {
    let Some(key) = open_for(hive, subkey, KEY_QUERY_VALUE | READ_CONTROL)? else {
        return Ok(None);
    };
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a size query: the descriptor pointer is null, `needed` is a valid in/out pointer holding 0, and
    // the key is open with READ_CONTROL for the call.
    let code = unsafe { RegGetKeySecurity(key.0, info, std::ptr::null_mut(), &mut needed) };
    if code != ERROR_INSUFFICIENT_BUFFER || needed == 0 || needed > MAX_DESCRIPTOR_BYTES {
        return Err(Error::win32("RegGetKeySecurity", code));
    }
    let mut buf = AlignedBuf::zeroed(usize::try_from(needed).unwrap_or(0));
    let mut len = buf.capacity_u32();
    // SAFETY: `buf` is a writable, 8-byte aligned buffer of `len` bytes that outlives the call; `len` is a
    // valid in/out pointer; the key is open for the call.
    let code = unsafe { RegGetKeySecurity(key.0, info, buf.as_mut_ptr(), &mut len) };
    status("RegGetKeySecurity", code)?;
    buf.set_len(usize::try_from(len).unwrap_or(0));
    Ok(Some(KeyValue {
        descriptor: buf.bytes().to_vec(),
        value: query_value(&key, name)?,
    }))
}

/// `hive\subkey` opened in the 64-bit view with `access`; `Ok(None)` when it does not exist.
fn open_for(hive: Hive, subkey: &str, access: u32) -> Result<Option<WriteKey>> {
    let wide = wide_z(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: the predefined hive is valid; `wide` is NUL-terminated; `key` is writable.
    let code = unsafe {
        RegOpenKeyExW(
            hive.raw(),
            wide.as_ptr(),
            0,
            access | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    match code {
        ERROR_SUCCESS => Ok(Some(WriteKey(key))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        other => Err(Error::win32("RegOpenKeyExW", other)),
    }
}

/// The type and data of value `name` of an open key, at most 64 KiB; `Ok(None)` when it does not exist.
fn query_value(key: &WriteKey, name: &str) -> Result<Option<RawValue>> {
    let value = wide_z(name);
    let mut size = 512usize;
    loop {
        let mut buf = vec![0u8; size];
        let mut kind = 0u32;
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: the key is open; `value` is NUL-terminated; `buf` is writable for `len` bytes.
        let code = unsafe {
            RegQueryValueExW(
                key.0,
                value.as_ptr(),
                std::ptr::null(),
                &mut kind,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        let needed = usize::try_from(len).unwrap_or(usize::MAX);
        match code {
            ERROR_SUCCESS => {
                buf.truncate(needed.min(buf.len()));
                return Ok(Some(RawValue { kind, data: buf }));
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn test_key(label: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!(
            "Software\\perfy-test-{label}-{}-{nanos}",
            std::process::id()
        )
    }

    /// R475-F4: the value and subkey names of a key, the default value as an empty name, a long name whole; an
    /// empty key gives none.
    #[test]
    fn os_value_and_subkey_names_are_enumerated() {
        let path = test_key("names");
        let user = crate::token::process_user_sid().unwrap();
        let sddl = format!("D:P(A;CI;KA;;;{user})(A;CI;KA;;;S-1-5-18)");
        let key = create_key(Hive::CurrentUser, &path, &sddl).unwrap();
        assert!(value_names(&key).unwrap().is_empty());
        assert!(subkey_names(&key).unwrap().is_empty());
        let long = "V".repeat(300);
        for name in ["RmsdkDisabled", "", long.as_str(), "Caf\u{e9}"] {
            set_string(&key, name, "x").unwrap();
        }
        let sub = create_key(Hive::CurrentUser, &format!("{path}\\Setup"), &sddl).unwrap();
        drop(sub);
        let mut values = value_names(&key).unwrap();
        values.sort();
        let mut want = vec![
            String::new(),
            "Caf\u{e9}".to_owned(),
            "RmsdkDisabled".to_owned(),
            long.clone(),
        ];
        want.sort();
        assert_eq!(values, want);
        assert_eq!(subkey_names(&key).unwrap(), ["Setup"]);
        drop(key);
        assert!(delete_tree(Hive::CurrentUser, &path).unwrap());
    }

    #[test]
    fn os_values_round_trip_and_the_tree_is_deleted() {
        let path = test_key("reg");
        let user = crate::token::process_user_sid().unwrap();
        let sddl = format!("D:P(A;CI;KA;;;{user})(A;CI;KA;;;S-1-5-18)");
        let key = create_key(Hive::CurrentUser, &path, &sddl).unwrap();
        set_string(&key, "ReaderSid", "S-1-5-21-1-2-3-1001").unwrap();
        let journal = vec!["groups:S-1-5-32-558".to_owned(), "dir:created".to_owned()];
        let setup = create_key(Hive::CurrentUser, &format!("{path}\\Setup"), &sddl).unwrap();
        set_multi(&setup, "Journal", &journal).unwrap();
        drop((key, setup));
        assert_eq!(
            read_strings(Hive::CurrentUser, &path, "ReaderSid").unwrap(),
            Some(vec!["S-1-5-21-1-2-3-1001".to_owned()])
        );
        assert_eq!(
            read_strings(Hive::CurrentUser, &format!("{path}\\Setup"), "Journal").unwrap(),
            Some(journal)
        );
        assert_eq!(
            read_strings(Hive::CurrentUser, &path, "Absent").unwrap(),
            None
        );
        let key = open_key(Hive::CurrentUser, &path).unwrap().unwrap();
        assert!(delete_value(&key, "ReaderSid").unwrap());
        assert!(!delete_value(&key, "ReaderSid").unwrap());
        drop(key);
        assert!(delete_tree(Hive::CurrentUser, &path).unwrap());
        assert!(!delete_tree(Hive::CurrentUser, &path).unwrap());
        assert!(open_key(Hive::CurrentUser, &path).unwrap().is_none());
    }

    /// R475b-1: the descriptor read with a value is the key's own (its owner, and a write right granted to a
    /// foreign trustee shows); a missing key is `None`, a missing value `value: None`.
    #[test]
    fn os_a_value_is_read_with_its_keys_owner_and_dacl() {
        let path = test_key("descriptor");
        let user = crate::token::process_user_sid().unwrap();
        let trusted = [user.as_str(), crate::secdesc::SYSTEM];
        let key = create_key(
            Hive::CurrentUser,
            &path,
            &format!("D:P(A;CI;KA;;;{user})(A;CI;KA;;;S-1-5-18)(A;CI;KR;;;S-1-5-32-545)"),
        )
        .unwrap();
        set_string(&key, "ReaderSid", "S-1-5-21-1-2-3-1001").unwrap();
        let read = read_value_and_descriptor(Hive::CurrentUser, &path, "ReaderSid")
            .unwrap()
            .unwrap();
        assert_eq!(
            read.value,
            read_value(Hive::CurrentUser, &path, "ReaderSid").unwrap()
        );
        let parsed = crate::secdesc::parse(&read.descriptor).unwrap();
        assert_eq!(parsed.owner.as_deref(), Some(user.as_str()));
        assert!(crate::secdesc::key_writable_only_by(&parsed, &trusted).is_ok());
        drop(key);
        let key = create_key(
            Hive::CurrentUser,
            &path,
            &format!("D:P(A;CI;KA;;;{user})(A;CI;KA;;;S-1-5-18)(A;CI;KW;;;S-1-1-0)"),
        )
        .unwrap();
        drop(key);
        let read = read_value_and_descriptor(Hive::CurrentUser, &path, "Absent")
            .unwrap()
            .unwrap();
        assert_eq!(read.value, None);
        let parsed = crate::secdesc::parse(&read.descriptor).unwrap();
        assert!(crate::secdesc::key_writable_only_by(&parsed, &trusted).is_err());
        assert!(delete_tree(Hive::CurrentUser, &path).unwrap());
        assert_eq!(
            read_value_and_descriptor(Hive::CurrentUser, &path, "ReaderSid").unwrap(),
            None
        );
    }

    /// A string value is written back with its type and exact bytes: a list with an empty entry inside (which
    /// `read_strings` stops at), an unexpanded `REG_EXPAND_SZ`, a `REG_SZ` with blanks; another type is
    /// refused. (A string stored without its terminator reads back with one: RegQueryValueExW adds it when the
    /// buffer has room, so only terminated strings are exact; the decoding of an odd length is checked alone.)
    #[test]
    fn raw_string_values_round_trip_and_other_types_are_refused() {
        let path = test_key("raw");
        let user = crate::token::process_user_sid().unwrap();
        let key = create_key(Hive::CurrentUser, &path, &format!("D:P(A;CI;KA;;;{user})")).unwrap();
        let bytes =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let cases = [
            RawValue {
                kind: REG_MULTI_SZ,
                data: bytes("A\0\0B\0\0"),
            },
            RawValue {
                kind: REG_EXPAND_SZ,
                data: bytes("%SystemRoot%\0"),
            },
            RawValue {
                kind: REG_SZ,
                data: bytes(" A \0"),
            },
        ];
        for value in &cases {
            set_value(&key, "V", value).unwrap();
            assert_eq!(
                read_value(Hive::CurrentUser, &path, "V").unwrap().as_ref(),
                Some(value)
            );
        }
        assert_eq!(cases[0].strings().unwrap(), ["A"]);
        assert_eq!(cases[1].strings().unwrap(), ["%SystemRoot%"]);
        assert_eq!(cases[2].strings().unwrap(), [" A "]);
        let odd = RawValue {
            kind: REG_SZ,
            data: vec![0x41, 0, 0x42],
        };
        assert_eq!(odd.strings().unwrap(), ["AB"]);
        let dword = RawValue {
            kind: 4,
            data: vec![1, 0, 0, 0],
        };
        assert!(set_value(&key, "D", &dword).is_err());
        assert!(dword.strings().is_err());
        drop(key);
        assert!(delete_tree(Hive::CurrentUser, &path).unwrap());
    }

    #[test]
    fn empty_multi_entries_and_top_level_deletes_are_refused() {
        let path = test_key("refuse");
        let user = crate::token::process_user_sid().unwrap();
        let key = create_key(Hive::CurrentUser, &path, &format!("D:P(A;CI;KA;;;{user})")).unwrap();
        assert!(set_multi(&key, "J", &[String::new()]).is_err());
        drop(key);
        assert!(delete_tree(Hive::CurrentUser, "NoBackslash").is_err());
        assert!(delete_tree(Hive::CurrentUser, &path).unwrap());
    }

    /// A standard user cannot create the machine key.
    #[test]
    fn os_a_standard_user_cannot_create_a_machine_key() {
        if crate::process::token_dump().unwrap().elevated {
            return;
        }
        assert!(
            create_key(
                Hive::LocalMachine,
                &test_key("hklm"),
                "D:P(A;CI;KA;;;S-1-5-18)"
            )
            .is_err()
        );
    }
}
