//! Paths that may reach the network, refused before any file-system call (BC-74).
//!
//! Perfy has no network access by design (AGENTS.md section 7). Opening, creating or even reading the
//! attributes of `\\server\share\x` makes the SMB redirector connect to the server, as the calling account
//! (the service account for the collector); so does a path on a mapped network drive or on a drive `subst`ed
//! to a share. Every path that comes from outside the code (the registry, the environment, the inventory,
//! the configuration, the command line, the user's profile) goes through [`check`] first; the low-level
//! helpers that open caller-supplied paths (`vendor`, `outfile`, `fsobj`) call it as well.
//!
//! [`classify`] is pure: it recognises UNC paths (`\\server\share`, `//server/share`, `\\?\UNC\...`,
//! `\\.\UNC\...`), DOS device paths other than a drive (`\\.\pipe\x`, `\\?\Volume{...}\`,
//! `\\?\GLOBALROOT\...`, `\??\...`, `\\.\C:` alone) and paths without a drive (relative, rooted `\x`,
//! drive-relative `C:x`), which resolve against the current directory and may therefore be anywhere. A
//! local-syntax drive path (`C:\x`, `\\?\C:\x`, `\\.\C:\x`) then needs one call, `GetDriveTypeW` on its root
//! `X:\`, which answers from the local mount and redirector tables: `DRIVE_REMOTE` is a network drive. No
//! other call is made on the path.

use std::fmt;
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

/// `DRIVE_REMOTE` (winbase.h).
pub const DRIVE_REMOTE: u32 = 4;

/// Why a path is not opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotLocal {
    /// A UNC path: a share on a server (the local machine included, `\\127.0.0.1\c$`).
    Unc,
    /// A drive letter that `GetDriveTypeW` reports as `DRIVE_REMOTE` (mapped network drive, `subst` to a
    /// share).
    RemoteDrive(char),
    /// A DOS device path other than a drive path.
    DevicePath,
    /// No drive: resolved against the current directory.
    Relative,
}

impl NotLocal {
    /// The inventory and advice text: `network path: not checked`, `device path: not checked` or
    /// `relative path: not checked`.
    pub fn text(&self) -> &'static str {
        match self {
            NotLocal::Unc | NotLocal::RemoteDrive(_) => "network path: not checked",
            NotLocal::DevicePath => "device path: not checked",
            NotLocal::Relative => "relative path: not checked",
        }
    }

    pub fn is_network(&self) -> bool {
        matches!(self, NotLocal::Unc | NotLocal::RemoteDrive(_))
    }
}

impl fmt::Display for NotLocal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotLocal::Unc => write!(f, "a UNC path (network share): never opened"),
            NotLocal::RemoteDrive(d) => write!(f, "drive {d}: is a network drive: never opened"),
            NotLocal::DevicePath => write!(f, "a device path, not a drive path: never opened"),
            NotLocal::Relative => write!(f, "not an absolute drive path: never opened"),
        }
    }
}

impl std::error::Error for NotLocal {}

fn sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// `X:` followed by a separator or the end: the drive letter (upper case).
fn drive_prefix(s: &str) -> Option<(char, &str)> {
    let mut chars = s.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    if chars.next() != Some(':') {
        return None;
    }
    Some((letter.to_ascii_uppercase(), chars.as_str()))
}

/// The drive letter of a local-syntax drive path, or why the path is not one. Pure: no system call.
pub fn classify(path: &str) -> Result<char, NotLocal> {
    // Item 447 (BC-3257): a blank before the path makes it relative (resolved against the current folder, which
    // may be on a network drive), and Windows drops one after it: either way the path opened is not the one
    // checked. Checked as given, not trimmed.
    if path.trim() != path {
        return Err(NotLocal::Relative);
    }
    let p = path;
    let mut chars = p.chars();
    let (a, b) = (chars.next(), chars.next());
    if a.is_some_and(sep) && b.is_some_and(sep) {
        // `\\?\`, `\\.\` (Win32 device and verbatim prefixes, either slash), else a UNC path.
        let rest = chars.as_str();
        let mut r = rest.chars();
        let marker = r.next();
        if matches!(marker, Some('?' | '.')) && r.next().is_some_and(sep) {
            let inner = r.as_str();
            // Item 447 (BC-3257): Windows removes `.` and `..` from a `\\.\` path before opening it, so
            // `\\.\C:\..\UNC\host\share` is the UNC path `\\.\UNC\host\share`; a verbatim `\\?\` path
            // with them is no plain drive path either.
            // Security review of item 447 (F3): a component that ends in a dot or a blank is refused too, as the
            // broker's plain_syntax does; a defence in depth (measured: Windows keeps `.. ` and `...` as names,
            // except as the last component, which it drops, staying on the drive).
            if inner
                .split(sep)
                .any(|c| c == "." || c == ".." || c.ends_with(['.', ' ']))
            {
                return Err(NotLocal::DevicePath);
            }
            if inner
                .get(..4)
                .is_some_and(|u| u.eq_ignore_ascii_case("UNC\\") || u.eq_ignore_ascii_case("UNC/"))
            {
                return Err(NotLocal::Unc);
            }
            return match drive_prefix(inner) {
                Some((d, tail)) if tail.starts_with(sep) => Ok(d),
                _ => Err(NotLocal::DevicePath),
            };
        }
        return Err(NotLocal::Unc);
    }
    if p.starts_with("\\??\\") || p.starts_with("/??/") {
        return Err(NotLocal::DevicePath);
    }
    match drive_prefix(p) {
        Some((d, tail)) if tail.starts_with(sep) => Ok(d),
        _ => Err(NotLocal::Relative),
    }
}

/// [`classify`], then `drive_type` (the `GetDriveTypeW` result for `X:\`) for a drive path.
pub fn check_with(path: &str, drive_type: impl Fn(char) -> u32) -> Result<(), NotLocal> {
    let d = classify(path)?;
    if drive_type(d) == DRIVE_REMOTE {
        return Err(NotLocal::RemoteDrive(d));
    }
    Ok(())
}

/// `GetDriveTypeW("X:\")`.
pub fn drive_type(letter: char) -> u32 {
    let root: Vec<u16> = format!("{letter}:\\")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `root` is a NUL-terminated UTF-16 string that outlives the call; the function only reads it.
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

/// Whether `path` may be opened: a local drive path. Makes at most one `GetDriveTypeW` call.
pub fn check(path: &str) -> Result<(), NotLocal> {
    check_with(path, drive_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(_: char) -> u32 {
        3 // DRIVE_FIXED
    }

    #[test]
    fn unc_forms_are_network_paths() {
        for p in [
            r"\\127.0.0.1\c$",
            r"\\127.0.0.1\c$\Windows",
            r"\\server\share\bin",
            "//server/share/bin",
            r"\\?\UNC\127.0.0.1\c$\x",
            r"\\.\UNC\server\share",
            r"\\?\unc\server\share",
            "//?/UNC/server/share",
            r"\\localhost\pipe\x",
            r"\\",
        ] {
            assert_eq!(classify(p), Err(NotLocal::Unc), "{p}");
        }
    }

    #[test]
    fn device_paths_other_than_drives_are_refused() {
        for p in [
            r"\\.\pipe\perfy",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x",
            r"\\?\GLOBALROOT\Device\Mup\server\share",
            r"\\.\PhysicalDrive0",
            r"\\.\C:",
            r"\??\C:\x",
            r"\??\UNC\server\share",
            // Item 447 (BC-3257): normalised to UNC paths and pipes before they are opened (the forms that end a
            // component in a blank or dots below are refused as a defence in depth).
            r"\\.\C:\..\UNC\server\share\bin",
            "//./C:/../pipe/x",
            r"\\?\C:\.\x",
            r"\\.\C:\.. \UNC\server\share",
            r"\\.\C:\...\UNC\server\share",
            // Mixed separators of the prefix, normalised as the others.
            r"\\?/C:\..\UNC\server\share",
            r"\/.\C:\..\UNC\server\share",
        ] {
            assert_eq!(classify(p), Err(NotLocal::DevicePath), "{p}");
        }
    }

    #[test]
    fn paths_without_a_drive_are_relative() {
        for p in [
            "bin",
            r".\bin",
            r"..\bin",
            r"\Windows",
            "C:bin",
            "",
            "1:\\x",
            // Item 447 (BC-3257): a blank before the path makes it relative; one after it is dropped by Windows.
            r" C:\tools",
            "C:\\tools ",
        ] {
            assert_eq!(classify(p), Err(NotLocal::Relative), "{p:?}");
        }
    }

    #[test]
    fn drive_paths_give_their_letter() {
        assert_eq!(classify(r"C:\Windows"), Ok('C'));
        assert_eq!(classify("d:/x"), Ok('D'));
        assert_eq!(classify(r"\\?\c:\x"), Ok('C'));
        assert_eq!(classify(r"\\.\Z:\x"), Ok('Z'));
        assert_eq!(classify(r"C:\"), Ok('C'));
    }

    #[test]
    fn a_remote_drive_type_refuses_the_path_and_others_pass() {
        assert_eq!(
            check_with(r"Z:\tools", |_| DRIVE_REMOTE),
            Err(NotLocal::RemoteDrive('Z'))
        );
        assert_eq!(check_with(r"C:\tools", local), Ok(()));
        // The drive type is asked only for drive paths.
        let asked = std::cell::Cell::new(false);
        let probe = |_| {
            asked.set(true);
            3
        };
        assert_eq!(check_with(r"\\127.0.0.1\c$", probe), Err(NotLocal::Unc));
        assert!(!asked.get());
    }

    #[test]
    fn texts_name_the_kind() {
        assert_eq!(NotLocal::Unc.text(), "network path: not checked");
        assert_eq!(
            NotLocal::RemoteDrive('Z').text(),
            "network path: not checked"
        );
        assert_eq!(NotLocal::DevicePath.text(), "device path: not checked");
        assert_eq!(NotLocal::Relative.text(), "relative path: not checked");
    }

    /// The system drive is local (one `GetDriveTypeW` call).
    #[test]
    fn os_the_system_drive_is_local() {
        let windows = crate::oscheck::system_root().expect("Windows folder");
        assert_eq!(check(&windows), Ok(()));
    }
}
