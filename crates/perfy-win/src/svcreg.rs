//! Read-only snapshot of the service keys under `HKLM\SYSTEM\CurrentControlSet\Services` (SG1S-F03).
//!
//! The SCM snapshot of [`crate::scm`] reads the SCM's in-memory database. A service key created, or an
//! `ImagePath`, `Start`, `Type` or `ObjectName` value written directly in the registry, takes effect at the
//! next boot and does not appear there before. SYSTEM vendor code keeps write access to these keys through
//! their DACL after its privileges are removed, so the Ryzen Master helper sequence compares this snapshot
//! too: every subkey with its last-write time and the raw data of the four values above (no expansion of
//! `REG_EXPAND_SZ`). A new or vanished key, a changed value, a key that became readable or unreadable, and a
//! last-write time that changed while the four values did not (another value of the key, such as
//! `FailureCommand`, was written, or a subkey was created or deleted) are side effects; a vanished key is
//! one only for the pinned driver (BC-2512). A changed `Type` value is a side effect even between two
//! Win32-only types: DEC-165 exempts only the type the SCM reports, which Windows changed in memory without a
//! registry write in the case seen live (`P9RdrService_<luid>`, registry `Type` 0xE0 while the SCM reported
//! 0xF0); an exempted registry `Type` change would matter only when its write left the last-write time
//! unchanged (set back after the write), so it would add a blind spot and fix no case (SVC-F01). Measured on
//! 2026-10-04, non-elevated: 849 keys, all readable, no last-write time changed in 180 s of idle.
//!
//! Every key is opened with `KEY_ENUMERATE_SUB_KEYS` or `KEY_QUERY_VALUE` only; nothing is ever written.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, RegCloseKey, RegEnumKeyExW,
    RegOpenKeyExW, RegQueryValueExW,
};

/// The key whose subkeys are the services and drivers, under `HKEY_LOCAL_MACHINE`.
pub const SERVICES_KEY: &str = "SYSTEM\\CurrentControlSet\\Services";
/// The values compared for every service key, in this order in [`ServiceKey::values`].
pub const VALUES: [&str; 4] = ["ImagePath", "Start", "Type", "ObjectName"];

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
/// Largest value accepted (an `ImagePath` is far shorter).
const MAX_VALUE_BYTES: usize = 64 << 10;
/// Largest number of subkeys accepted (a Windows 11 machine has about 1 000).
const MAX_KEYS: u32 = 65_536;

/// One value of a service key: absent, its registry type and raw data, or the Win32 error of the read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegValue {
    Missing,
    Data { kind: u32, data: Vec<u8> },
    Failed(u32),
}

/// One service key of a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceKey {
    /// The subkey name (the service name).
    pub name: String,
    /// The key's last-write time (`FILETIME` as 100 ns units since 1601).
    pub last_write: u64,
    /// The values of [`VALUES`], in order; all `Missing` when the key could not be opened.
    pub values: [RegValue; 4],
    /// The Win32 error of opening the key for `KEY_QUERY_VALUE`, if it failed.
    pub open_error: Option<u32>,
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful RegOpenKeyExW and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Opens `path` under `parent` with `access`; the Win32 error code on failure.
fn open(parent: HKEY, path: &str, access: u32) -> std::result::Result<Key, u32> {
    let wide = wide_z(path);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `parent` is a predefined key or an open key; `wide` is NUL-terminated; `key` is writable.
    let status = unsafe { RegOpenKeyExW(parent, wide.as_ptr(), 0, access, &mut key) };
    if status == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(status)
    }
}

/// The raw data of value `name` of an open key, without expansion.
fn query_value(key: &Key, name: &str) -> RegValue {
    let wide = wide_z(name);
    let mut size = 1024usize;
    loop {
        let mut buf = vec![0u8; size];
        let mut kind = 0u32;
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: the key is open with KEY_QUERY_VALUE; `wide` is NUL-terminated; `buf` is writable for
        // `len` bytes; `kind` and `len` are writable.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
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
                return RegValue::Data { kind, data: buf };
            }
            ERROR_FILE_NOT_FOUND => return RegValue::Missing,
            ERROR_MORE_DATA if needed > size && needed <= MAX_VALUE_BYTES => size = needed,
            other => return RegValue::Failed(other),
        }
    }
}

/// `FILETIME` as one 64-bit number.
fn filetime(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// Every subkey of `HKLM\<path>` with its last-write time and the values of [`VALUES`], sorted by name
/// (case-insensitive).
pub fn snapshot_of(path: &str) -> Result<Vec<ServiceKey>> {
    let root = open(
        HKEY_LOCAL_MACHINE,
        path,
        KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE,
    )
    .map_err(|c| Error::win32("RegOpenKeyExW", c))?;
    let mut out = Vec::new();
    for index in 0..MAX_KEYS {
        // Key names have at most 255 characters.
        let mut name = [0u16; 256];
        let mut len = 256u32;
        let mut written = FILETIME::default();
        // SAFETY: the root key is open with KEY_ENUMERATE_SUB_KEYS; `name` is writable for `len` units;
        // no class is requested; `written` is writable.
        let status = unsafe {
            RegEnumKeyExW(
                root.0,
                index,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut written,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            out.sort_by_key(|k: &ServiceKey| k.name.to_ascii_lowercase());
            return Ok(out);
        }
        if status != ERROR_SUCCESS {
            return Err(Error::win32("RegEnumKeyExW", status));
        }
        let units = name
            .get(..usize::try_from(len).unwrap_or(0))
            .unwrap_or_default();
        let name = String::from_utf16_lossy(units);
        let (values, open_error) = match open(root.0, &name, KEY_QUERY_VALUE) {
            Ok(key) => (VALUES.map(|v| query_value(&key, v)), None),
            Err(code) => (
                [
                    RegValue::Missing,
                    RegValue::Missing,
                    RegValue::Missing,
                    RegValue::Missing,
                ],
                Some(code),
            ),
        };
        out.push(ServiceKey {
            name,
            last_write: filetime(written),
            values,
            open_error,
        });
    }
    Err(Error::Malformed {
        api: "RegEnumKeyExW",
        what: "too many subkeys",
    })
}

/// The service keys of `HKLM\SYSTEM\CurrentControlSet\Services` (see [`snapshot_of`]).
pub fn snapshot() -> Result<Vec<ServiceKey>> {
    snapshot_of(SERVICES_KEY)
}

/// The differences between two snapshots, split like `scm::SnapshotDiff` (BC-2512): a vanished key other
/// than the pinned driver's is a foreign change, not a side effect.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegDiff {
    pub side_effects: Vec<String>,
    pub foreign_changes: Vec<String>,
}

/// The differences between two snapshots, one line per difference: a new key, a key that became readable or
/// unreadable, a changed value, or (when none of those) a changed last-write time; a vanished key is a side
/// effect for `pinned_driver` and a foreign change for any other key (BC-2512). Names compare
/// case-insensitively.
pub fn diff(before: &[ServiceKey], after: &[ServiceKey], pinned_driver: &str) -> RegDiff {
    let mut found = RegDiff::default();
    let out = &mut found.side_effects;
    for a in after {
        let Some(b) = before.iter().find(|b| b.name.eq_ignore_ascii_case(&a.name)) else {
            out.push(format!("new service key {}", a.name));
            continue;
        };
        let found = out.len();
        if b.open_error.is_some() != a.open_error.is_some() {
            out.push(format!(
                "service key {} became readable or unreadable",
                a.name
            ));
        }
        for ((value, bv), av) in VALUES.iter().zip(&b.values).zip(&a.values) {
            if bv != av {
                out.push(format!("service key {} changed its {value}", a.name));
            }
        }
        if out.len() == found && b.last_write != a.last_write {
            out.push(format!(
                "service key {} was written (last-write time)",
                a.name
            ));
        }
    }
    for b in before {
        if !after.iter().any(|a| a.name.eq_ignore_ascii_case(&b.name)) {
            let gone = format!("service key {} disappeared", b.name);
            if b.name.eq_ignore_ascii_case(pinned_driver) {
                out.push(gone);
            } else {
                found.foreign_changes.push(gone);
            }
        }
    }
    found
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_DWORD: u32 = 4;

    fn text(kind: u32, s: &str) -> RegValue {
        RegValue::Data {
            kind,
            data: s
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect(),
        }
    }

    fn dword(v: u32) -> RegValue {
        RegValue::Data {
            kind: REG_DWORD,
            data: v.to_le_bytes().to_vec(),
        }
    }

    fn key(name: &str) -> ServiceKey {
        ServiceKey {
            name: name.to_owned(),
            last_write: 100,
            values: [
                text(REG_EXPAND_SZ, &format!("\\SystemRoot\\{name}.sys")),
                dword(3),
                dword(1),
                RegValue::Missing,
            ],
            open_error: None,
        }
    }

    /// The real key, read non-elevated: drivers and services with their raw values.
    #[test]
    fn os_the_services_key_is_read_with_raw_values() {
        let keys = snapshot().unwrap();
        assert!(keys.len() > 100, "{}", keys.len());
        let event_log = keys
            .iter()
            .find(|k| k.name.eq_ignore_ascii_case("EventLog"))
            .unwrap();
        assert_eq!(event_log.open_error, None);
        let RegValue::Data { kind, data } = &event_log.values[0] else {
            panic!("{event_log:?}");
        };
        assert_eq!(*kind, REG_EXPAND_SZ);
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let image = String::from_utf16_lossy(&units).to_ascii_lowercase();
        // Raw data: %SystemRoot% is not expanded.
        assert!(image.starts_with("%systemroot%\\"), "{image}");
        assert!(event_log.values[1] == dword(2), "{event_log:?}");
        assert!(event_log.last_write > 0);
        assert!(
            keys.windows(2)
                .all(|w| w[0].name.to_ascii_lowercase() <= w[1].name.to_ascii_lowercase()),
            "sorted"
        );
        assert!(diff(&keys, &keys, "AnyDrv").side_effects.is_empty());
        assert!(snapshot_of("SYSTEM\\PerfyNoSuchKey-0f3a").is_err());
    }

    /// SG1S-F03: a key created, a value written or a key removed directly in the registry is a side
    /// effect, and so is a write that changed only the last-write time (another value or a subkey).
    #[test]
    fn registry_writes_to_service_keys_are_side_effects() {
        let before = vec![key("A"), key("B")];
        let mut after = before.clone();
        after.push(key("NewDrv"));
        after[0].values[0] = text(REG_SZ, "C:\\Users\\x\\evil.sys");
        after[1].values[1] = dword(2);
        assert_eq!(
            diff(&before, &after, "B").side_effects,
            [
                "service key A changed its ImagePath",
                "service key B changed its Start",
                "new service key NewDrv"
            ]
        );
        let mut after = before.clone();
        after[0].values[2] = dword(16);
        after[1].values[3] = text(REG_SZ, "LocalSystem");
        assert_eq!(
            diff(&before, &after, "B").side_effects,
            [
                "service key A changed its Type",
                "service key B changed its ObjectName"
            ]
        );
        // BC-2512: the pinned driver's vanished key is a side effect, a foreign key's a foreign change.
        assert_eq!(
            diff(&before, &before[..1], "b").side_effects,
            ["service key B disappeared"]
        );
        let foreign = diff(&before, &before[..1], "A");
        assert!(foreign.side_effects.is_empty(), "{foreign:?}");
        assert_eq!(foreign.foreign_changes, ["service key B disappeared"]);
        let mut after = before.clone();
        after[1] = ServiceKey {
            values: [
                RegValue::Missing,
                RegValue::Missing,
                RegValue::Missing,
                RegValue::Missing,
            ],
            open_error: Some(5),
            ..key("B")
        };
        assert_eq!(
            diff(&before, &after, "B").side_effects,
            [
                "service key B became readable or unreadable",
                "service key B changed its ImagePath",
                "service key B changed its Start",
                "service key B changed its Type"
            ]
        );
        let mut after = before.clone();
        after[0].last_write = 200;
        assert_eq!(
            diff(&before, &after, "B").side_effects,
            ["service key A was written (last-write time)"]
        );
        // A changed value is reported once, without a second line for the last-write time.
        after[0].values[1] = dword(4);
        assert_eq!(
            diff(&before, &after, "B").side_effects,
            ["service key A changed its Start"]
        );
        let mut after = before.clone();
        after[0].name = "a".to_owned();
        let same = diff(&before, &after, "B");
        assert!(same.side_effects.is_empty() && same.foreign_changes.is_empty());
    }

    /// DEC-165, SVC-F01: a registry `Type` change between two Win32-only types (a per-user service instance,
    /// 0xE0 to 0xF0) stays a side effect, also with an unchanged last-write time; only the SCM's reported type
    /// is exempted.
    #[test]
    fn a_win32_only_type_value_change_is_a_side_effect() {
        let mut user = key("P9RdrService_b2af4");
        user.values[2] = dword(0xE0);
        let before = vec![user];
        let mut after = before.clone();
        after[0].values[2] = dword(0xF0);
        let d = diff(&before, &after, "PinnedDrv");
        assert_eq!(
            (d.side_effects, d.foreign_changes),
            (
                vec!["service key P9RdrService_b2af4 changed its Type".to_owned()],
                Vec::new()
            )
        );
    }
}
