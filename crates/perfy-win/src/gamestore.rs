//! Read-only view of the per-user game list of Windows, `HKCU\System\GameConfigStore\Children` (X3D-PLACEMENT),
//! read by the agent in the user's session.
//!
//! Each subkey of `Children` is one application that Windows (Game Bar, Game DVR) treats as a game; Game Bar's
//! "Remember this is a game" adds one. The layout is undocumented, so the read is best effort: the value
//! `MatchedExeFullPath` (`REG_SZ`) names the executable *(unverified beyond this machine: on 2026-10-13, 87
//! children, 27 with a `MatchedExeFullPath`; the others, Store titles among them, cannot be matched by name)*.
//! Only the file name of the path is kept, so no folder (and no user-profile path) leaves this module. Entries
//! without a path are counted ([`Children::pathless`]): a packaged game can be listed by one of them, so an image
//! that no path names is "not listed" only for a process that is clearly not packaged ([`packaged`]).
//!
//! Bounds: at most [`MAX_CHILDREN`] subkeys are read (the result says when more exist), subkey names of at most
//! 255 characters, a path of at most [`MAX_PATH_BYTES`]; a subkey that breaks a bound or does not read is skipped
//! and counted. Keys are opened with `KEY_ENUMERATE_SUB_KEYS` and `KEY_QUERY_VALUE` only, and a registry link as
//! itself (`REG_OPTION_OPEN_LINK`): the read never follows a link out of the list. Nothing is written.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::Packaging::Appx::GetPackageFullName;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, REG_OPTION_OPEN_LINK, REG_SZ,
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

/// The key under `HKEY_CURRENT_USER`.
pub const CHILDREN_KEY: &str = r"System\GameConfigStore\Children";
/// Most subkeys read.
pub const MAX_CHILDREN: u32 = 4096;
/// Longest `MatchedExeFullPath` read, bytes (4096 UTF-16 units).
pub const MAX_PATH_BYTES: usize = 8192;
/// The value that names the executable.
const PATH_VALUE: &str = "MatchedExeFullPath";

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;

/// The list as read: the executable file names of the entries that have one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Children {
    /// File names (`game.exe`), in subkey order; entries without a readable path are not listed.
    pub exes: Vec<String>,
    /// Subkeys read, with or without a path.
    pub read: u32,
    /// Subkeys read without a usable `MatchedExeFullPath` (Store titles among them): they may list a packaged game
    /// that no file name matches.
    pub pathless: u32,
    /// More than the bound of subkeys exist: the list is incomplete.
    pub truncated: bool,
    /// Subkeys skipped: too long a name, too long a path, or a key or value that would not read.
    pub skipped: u32,
    /// The key's subkey count and last-write time before the walk (`None` when they did not read).
    pub stamp: Option<Stamp>,
    /// The subkey count changed during the walk (or could not be read): entries may be missed (L4).
    pub changed: bool,
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful RegOpenKeyExW and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Opens the NUL-terminated `path` under `parent` with `access`; the Win32 error code on failure. A symbolic link
/// (`REG_LINK`) opens as itself (`REG_OPTION_OPEN_LINK`, L2): the read never follows a link out of the game list.
fn open(parent: HKEY, path: &[u16], access: u32) -> std::result::Result<Key, u32> {
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `parent` is a predefined key or an open key; `path` is NUL-terminated (callers append the NUL) and
    // outlives the call; `key` is writable.
    let status = unsafe {
        RegOpenKeyExW(
            parent,
            path.as_ptr(),
            REG_OPTION_OPEN_LINK,
            access,
            &mut key,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(status)
    }
}

/// The subkey count and last-write time of a key, as `RegQueryInfoKeyW` reports them: a walk that sees another
/// count after it ended raced a change (L4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub subkeys: u32,
    /// Last-write time, 100 ns since 1601.
    pub written: u64,
}

/// The [`Stamp`] of an open key (needs `KEY_QUERY_VALUE`); the Win32 error code on failure.
fn stamp_of(key: &Key) -> std::result::Result<Stamp, u32> {
    let mut subkeys = 0u32;
    let mut written = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: the key is open with KEY_QUERY_VALUE; only the subkey count and the time are requested, both
    // writable; every other pointer is null, which the API accepts.
    let status = unsafe {
        RegQueryInfoKeyW(
            key.0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            &mut subkeys,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut written,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    Ok(Stamp {
        subkeys,
        written: (u64::from(written.dwHighDateTime) << 32) | u64::from(written.dwLowDateTime),
    })
}

/// The registry type and the length of the raw data of value `name`, written to `buf` (at most its length, one
/// buffer for the whole walk, L1); `name` is NUL-terminated ([`wide_z`]). `Ok(None)` when absent, `Err(())` when
/// larger or failing.
fn value(key: &Key, name: &[u16], buf: &mut [u8]) -> std::result::Result<Option<(u32, usize)>, ()> {
    if name.last() != Some(&0) {
        return Err(());
    }
    let mut kind = 0u32;
    let mut len = u32::try_from(buf.len()).map_err(|_| ())?;
    let max = buf.len();
    // SAFETY: the key is open with KEY_QUERY_VALUE; `name` is NUL-terminated (checked); `buf` is writable for
    // `len` bytes; `kind` and `len` are writable; all outlive the call.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(Some((kind, usize::try_from(len).unwrap_or(0).min(max)))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        _ => Err(()),
    }
}

/// The file name of a path: the part after its last `\` or `/` (the whole text without one).
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The executable file name of a `MatchedExeFullPath` value (registry type and raw data): `None` for another type
/// than `REG_SZ`, data that is not UTF-16, or an empty name. The text ends at its first NUL.
pub fn exe_of(kind: u32, data: &[u8]) -> Option<String> {
    if kind != REG_SZ {
        return None;
    }
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&u| u != 0)
        .collect();
    let text = String::from_utf16(&units).ok()?;
    let name = file_name(text.trim()).trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Whether a process image path lies in a packaged-app folder (`\WindowsApps\`, case-insensitive).
pub fn in_windows_apps(path: &str) -> bool {
    path.to_ascii_lowercase().contains(r"\windowsapps\")
}

/// Whether process `pid` is a packaged app: `Some(true)` when its image lies under `\WindowsApps\` or it has a
/// package identity (`GetPackageFullName`), `Some(false)` only when both checks answer that it is not, `None`
/// when either check does not answer (the process exited, or access is denied). Only the answer leaves this
/// function, never the path.
pub fn packaged(pid: u32) -> Option<bool> {
    let path = crate::nt::process_image_name(u64::from(pid)).ok()?;
    if in_windows_apps(&path) {
        return Some(true);
    }
    // SAFETY: no pointer argument; a null result is checked.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a process handle this function owns from here on.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut len = 0u32;
    // SAFETY: `process` stays open for the call; a zero length with a null buffer asks for the size only, and
    // `len` is writable.
    let status =
        unsafe { GetPackageFullName(process.as_raw_handle(), &mut len, std::ptr::null_mut()) };
    match status {
        APPMODEL_ERROR_NO_PACKAGE => Some(false),
        ERROR_INSUFFICIENT_BUFFER | ERROR_SUCCESS => Some(true),
        _ => None,
    }
}

/// The [`Stamp`] of the calling thread's user's game list ([`CHILDREN_KEY`]); `Ok(None)` when the key does not exist.
/// Cheaper than [`children`]: one open and one query (L1).
pub fn stamp() -> Result<Option<Stamp>> {
    stamp_at(CHILDREN_KEY)
}

/// The [`Stamp`] of `HKEY_CURRENT_USER\<path>`; `Ok(None)` when the key does not exist.
fn stamp_at(path: &str) -> Result<Option<Stamp>> {
    match open(HKEY_CURRENT_USER, &wide_z(path), KEY_QUERY_VALUE) {
        Ok(k) => stamp_of(&k)
            .map(Some)
            .map_err(|code| Error::win32("RegQueryInfoKeyW", code)),
        Err(ERROR_FILE_NOT_FOUND) => Ok(None),
        Err(code) => Err(Error::win32("RegOpenKeyExW", code)),
    }
}

/// The game list of the calling thread's user ([`CHILDREN_KEY`], at most [`MAX_CHILDREN`] subkeys); `Ok(None)` when
/// the key does not exist.
pub fn children() -> Result<Option<Children>> {
    children_of(CHILDREN_KEY, MAX_CHILDREN)
}

/// The executables of the subkeys of `HKEY_CURRENT_USER\<path>`, at most `max` subkeys ([`children`]); `Ok(None)`
/// when the key does not exist.
pub fn children_of(path: &str, max: u32) -> Result<Option<Children>> {
    walk(path, max, &mut |_| {})
}

/// [`children_of`], calling `between` after each subkey index (tests change the key there).
fn walk(path: &str, max: u32, between: &mut dyn FnMut(u32)) -> Result<Option<Children>> {
    let root = match open(
        HKEY_CURRENT_USER,
        &wide_z(path),
        KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE,
    ) {
        Ok(k) => k,
        Err(ERROR_FILE_NOT_FOUND) => return Ok(None),
        Err(code) => return Err(Error::win32("RegOpenKeyExW", code)),
    };
    let before = stamp_of(&root).ok();
    let mut out = Children {
        stamp: before,
        ..Children::default()
    };
    let mut buf = vec![0u8; MAX_PATH_BYTES];
    entries(&root, max, &mut out, &mut buf, between)?;
    // L4: subkeys added or removed during the walk shift the indexes, so entries may be missed or read twice.
    let after = stamp_of(&root).ok();
    out.changed = before.is_none_or(|b| after.is_none_or(|a| a.subkeys != b.subkeys));
    Ok(Some(out))
}

/// Reads the subkeys of `root` into `out`, at most `max`.
fn entries(
    root: &Key,
    max: u32,
    out: &mut Children,
    buf: &mut [u8],
    between: &mut dyn FnMut(u32),
) -> Result<()> {
    let value_name = wide_z(PATH_VALUE);
    for index in 0..=max {
        // Key names have at most 255 characters; one more unit holds the NUL.
        let mut name = [0u16; 257];
        let mut len = 256u32;
        // SAFETY: the root key is open with KEY_ENUMERATE_SUB_KEYS; `name` is writable for `len` (256) units plus
        // the spare one; no class and no time are requested.
        let status = unsafe {
            RegEnumKeyExW(
                root.0,
                index,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        match status {
            ERROR_NO_MORE_ITEMS => return Ok(()),
            ERROR_SUCCESS if index == max => {
                out.truncated = true;
                return Ok(());
            }
            ERROR_SUCCESS => {}
            ERROR_MORE_DATA => {
                out.skipped = out.skipped.saturating_add(1);
                between(index);
                continue;
            }
            other => return Err(Error::win32("RegEnumKeyExW", other)),
        }
        // The subkey by its raw UTF-16 name, NUL-terminated (the enumeration wrote `len` units).
        let end = usize::try_from(len).unwrap_or(usize::MAX).min(256);
        if let Some(nul) = name.get_mut(end) {
            *nul = 0;
        }
        match open(root.0, &name, KEY_QUERY_VALUE)
            .map_err(|_| ())
            .and_then(|key| value(&key, &value_name, buf))
        {
            Ok(v) => {
                out.read = out.read.saturating_add(1);
                match v.and_then(|(kind, len)| exe_of(kind, buf.get(..len)?)) {
                    Some(exe) => out.exes.push(exe),
                    None => out.pathless = out.pathless.saturating_add(1),
                }
            }
            Err(()) => out.skipped = out.skipped.saturating_add(1),
        }
        between(index);
    }
    out.truncated = true;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    const REG_DWORD: u32 = 4;
    const REG_BINARY: u32 = 3;

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn only_the_file_name_of_the_path_is_kept() {
        assert_eq!(
            exe_of(REG_SZ, &utf16("D:\\Games\\Some Game\\Game.exe\0")),
            Some("Game.exe".to_owned())
        );
        assert_eq!(
            exe_of(REG_SZ, &utf16("C:/x/y.exe")),
            Some("y.exe".to_owned())
        );
        assert_eq!(
            exe_of(REG_SZ, &utf16("plain.exe")),
            Some("plain.exe".to_owned())
        );
        assert_eq!(file_name("a\\b\\"), "");
    }

    /// Garbage values: another type, a lone surrogate, an empty or folder-only path, an odd byte count, junk after
    /// the NUL.
    #[test]
    fn garbage_path_values_give_no_name() {
        assert_eq!(exe_of(REG_DWORD, &[1, 0, 0, 0]), None);
        assert_eq!(exe_of(REG_BINARY, &utf16("x.exe")), None);
        assert_eq!(
            exe_of(REG_SZ, &[0x00, 0xD8, 0x41, 0x00]),
            None,
            "lone surrogate"
        );
        assert_eq!(exe_of(REG_SZ, &utf16("")), None);
        assert_eq!(exe_of(REG_SZ, &utf16("C:\\Games\\")), None);
        assert_eq!(exe_of(REG_SZ, &utf16("   ")), None);
        assert_eq!(
            exe_of(REG_SZ, &[b'a', 0, b'.', 0, b'x', 0, 7]),
            Some("a.x".to_owned()),
            "odd byte dropped"
        );
        assert_eq!(
            exe_of(REG_SZ, &utf16("g.exe\0\u{FFFF}junk")),
            Some("g.exe".to_owned())
        );
    }

    /// This machine's profile (measured 2026-10-13: 87 children, 27 with a path), read whole.
    #[test]
    fn hw_this_profile_lists_games_by_executable() {
        let l = children().unwrap().expect("the game list of this profile");
        assert!(!l.truncated && !l.changed && l.skipped == 0, "{l:?}");
        assert!(
            l.read >= 50 && l.exes.len() >= 20,
            "{} read, {} exes",
            l.read,
            l.exes.len()
        );
    }

    /// The real per-user list reads (absent on a profile where Game Bar never ran), and a missing key is `None`.
    #[test]
    fn os_the_game_list_reads_or_is_absent() {
        let list = children().unwrap();
        if let Some(l) = list {
            assert!(l.exes.len() <= l.read as usize);
            assert!(l.exes.iter().all(|e| !e.contains(['\\', '/'])));
        }
        assert_eq!(
            children_of(r"Software\PerfyNoSuchKey-5c1e", MAX_CHILDREN).unwrap(),
            None
        );
    }

    /// A test key under `HKCU\Software`, its tree deleted on drop.
    pub(super) struct TestKey(pub String);

    impl TestKey {
        pub(super) fn new(label: &str) -> TestKey {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            TestKey(format!(
                "Software\\perfy-test-{label}-{}-{nanos}",
                std::process::id()
            ))
        }

        pub(super) fn child(&self, name: &str, path: Option<&str>) {
            use crate::regsetup::{Hive, create_key, set_string};
            let user = crate::token::process_user_sid().unwrap();
            let sddl = format!("D:P(A;CI;KA;;;{user})");
            let key = create_key(Hive::CurrentUser, &format!("{}\\{name}", self.0), &sddl).unwrap();
            if let Some(p) = path {
                set_string(&key, PATH_VALUE, p).unwrap();
            }
        }
    }

    /// L1: the key's stamp equals the one the walk read while nothing changes, and moves when a subkey is added.
    #[test]
    fn os_the_stamp_follows_added_subkeys() {
        let k = TestKey::new("gamestore-stamp");
        k.child("a", Some(r"D:\Games\a.exe"));
        let walked = children_of(&k.0, MAX_CHILDREN).unwrap().unwrap().stamp;
        assert!(walked.is_some());
        assert_eq!(stamp_at(&k.0).unwrap(), walked);
        k.child("b", None);
        let after = stamp_at(&k.0).unwrap().unwrap();
        assert_eq!(after.subkeys, 2);
        assert_ne!(Some(after), walked);
        assert_eq!(stamp_at(r"Software\PerfyNoSuchKey-5c1e").unwrap(), None);
    }

    /// L4 (BC-973): a subkey added while the walk runs marks the list as changed; a quiet walk is not changed and
    /// carries the key's subkey count.
    #[test]
    fn os_a_subkey_added_during_the_walk_marks_the_list_changed() {
        let k = TestKey::new("gamestore-race");
        k.child("a", Some(r"D:\Games\a.exe"));
        k.child("b", Some(r"D:\Games\b.exe"));
        let quiet = children_of(&k.0, MAX_CHILDREN).unwrap().unwrap();
        assert!(!quiet.changed, "{quiet:?}");
        assert_eq!(quiet.stamp.map(|s| s.subkeys), Some(2));
        let raced = walk(&k.0, MAX_CHILDREN, &mut |index| {
            if index == 0 {
                k.child("0", Some(r"D:\Games\new.exe"));
            }
        })
        .unwrap()
        .unwrap();
        assert!(raced.changed, "{raced:?}");
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = crate::regsetup::delete_tree(crate::regsetup::Hive::CurrentUser, &self.0);
        }
    }

    /// M1 (BC-971): a subkey without `MatchedExeFullPath` (a Store title) is read and counted as pathless; its
    /// sibling with a path names its executable.
    #[test]
    fn os_a_subkey_without_a_path_is_counted_as_pathless() {
        let k = TestKey::new("gamestore-pathless");
        k.child("a", Some(r"D:\Games\Some\game.exe"));
        k.child("b", None);
        let l = children_of(&k.0, MAX_CHILDREN)
            .unwrap()
            .expect("the test key");
        assert_eq!(
            (
                l.exes.as_slice(),
                l.read,
                l.pathless,
                l.skipped,
                l.truncated
            ),
            (["game.exe".to_owned()].as_slice(), 2, 1, 0, false)
        );
    }

    /// Creates `parent\name` as a volatile symbolic link to the registry path `target` (`\REGISTRY\USER\...`).
    fn link(parent: &str, name: &str, target: &str) {
        use windows_sys::Win32::System::Registry::{
            KEY_ALL_ACCESS, KEY_CREATE_LINK, REG_LINK, REG_OPTION_CREATE_LINK, REG_OPTION_VOLATILE,
            RegCreateKeyExW, RegSetValueExW,
        };
        let path = wide_z(&format!("{parent}\\{name}"));
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: HKCU is a predefined key; `path` is NUL-terminated; the out pointers are writable.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_CREATE_LINK | REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS | KEY_CREATE_LINK,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(status, ERROR_SUCCESS, "RegCreateKeyExW (link)");
        let key = Key(key);
        // The link target without a NUL, in bytes.
        let data: Vec<u8> = target.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let value = wide_z("SymbolicLinkValue");
        // SAFETY: the key is open with KEY_ALL_ACCESS; `value` is NUL-terminated; `data` is readable for its length.
        let status = unsafe {
            RegSetValueExW(
                key.0,
                value.as_ptr(),
                0,
                REG_LINK,
                data.as_ptr(),
                u32::try_from(data.len()).unwrap(),
            )
        };
        assert_eq!(status, ERROR_SUCCESS, "RegSetValueExW (SymbolicLinkValue)");
    }

    /// Deletes the link `parent\name` itself (`NtDeleteKey` on the link opened as itself); `RegDeleteTreeW` cannot
    /// remove a link whose target is gone.
    fn delete_link(parent: &str, name: &str) {
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn NtDeleteKey(key: HKEY) -> i32;
        }
        const DELETE: u32 = 0x0001_0000;
        let Ok(key) = open(
            HKEY_CURRENT_USER,
            &wide_z(&format!("{parent}\\{name}")),
            DELETE | KEY_QUERY_VALUE,
        ) else {
            return;
        };
        // SAFETY: `key` is open with DELETE access and stays open for the call.
        let status = unsafe { NtDeleteKey(key.0) };
        assert!(status >= 0, "NtDeleteKey {status:#x}");
    }

    /// Deletes the link `l` under its key on drop.
    struct LinkGuard(String);

    impl Drop for LinkGuard {
        fn drop(&mut self) {
            delete_link(&self.0, "l");
        }
    }

    /// L2 (BC-972): a child that is a registry link opens as itself, so the target's path is not read through it.
    #[test]
    fn os_a_link_child_is_not_followed() {
        let k = TestKey::new("gamestore-link");
        let target = TestKey::new("gamestore-link-target");
        target.child("t", Some(r"D:\Games\followed.exe"));
        k.child("a", Some(r"D:\Games\own.exe"));
        let user = crate::token::process_user_sid().unwrap();
        // Dropped before `k`: the link goes first, then the tree.
        let _link = LinkGuard(k.0.clone());
        link(&k.0, "l", &format!(r"\REGISTRY\USER\{user}\{}\t", target.0));
        let l = children_of(&k.0, MAX_CHILDREN)
            .unwrap()
            .expect("the test key");
        assert_eq!(l.exes, ["own.exe".to_owned()], "{l:?}");
        assert_eq!((l.read, l.pathless), (2, 1), "{l:?}");
    }

    #[test]
    fn a_windows_apps_path_is_packaged() {
        assert!(in_windows_apps(
            r"\Device\HarddiskVolume3\Program Files\WindowsApps\Game_1.0_x64__abc\game.exe"
        ));
        assert!(in_windows_apps(r"C:\Program Files\windowsapps\x\y.exe"));
        assert!(!in_windows_apps(
            r"D:\SteamLibrary\steamapps\common\g\g.exe"
        ));
        assert!(!in_windows_apps("WindowsApps.exe"));
    }

    /// The test process is not packaged; a process that does not exist gives no answer.
    #[test]
    fn os_an_unpackaged_process_is_not_packaged() {
        assert_eq!(packaged(std::process::id()), Some(false));
        assert_eq!(packaged(0xFFFF_FFF0), None);
    }

    /// A key with more subkeys than the bound gives an incomplete list (`Software` has dozens of subkeys in any
    /// profile, none with a game path).
    #[test]
    fn os_a_key_with_more_subkeys_than_the_bound_is_truncated() {
        let l = children_of("Software", 2).unwrap().expect("HKCU\\Software");
        assert!(l.truncated);
        assert!(l.read + l.skipped <= 2, "{l:?}");
        let all = children_of("Software", MAX_CHILDREN).unwrap().unwrap();
        assert!(!all.truncated, "{all:?}");
        assert!(all.read > 2);
    }
}
