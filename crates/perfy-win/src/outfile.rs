//! Result files created safely by code that may run as SYSTEM or a service account (SG1-F05).
//!
//! [`create_new`] creates a file that must not exist yet: an existing file, a planted hard link, a
//! junction or any other reparse point under the name makes it fail (`CREATE_NEW`, and
//! `FILE_FLAG_OPEN_REPARSE_POINT` so that the last component is never followed). The final path of the
//! new handle (`GetFinalPathNameByHandleW`, normalized, DOS volume name) must name the requested path, so a
//! junction, mount point, symbolic link, `subst` drive or provider-mapped drive on the way is refused too;
//! the file created behind it is then deleted through the handle, and the error says so, or says that the
//! empty file may remain when the deletion did not take effect. Nothing is ever truncated or overwritten.
//!
//! "Names the requested path" (BC-2918, `vendor::final_names`, shared with `fsobj`): the final path equals
//! the requested path or its long form, both compared case-insensitively as the file system does
//! (`CompareStringOrdinal`). The long form (`GetLongPathNameW`, queried once the file exists) only expands
//! 8.3 short names such as `ADMINI~1`, which `GetTempPath` returns for some accounts; it resolves no reparse
//! point and no drive mapping, so a redirect still differs from the final path.
//! The folder that receives the file is expected to be admin-only (created by the staged step with a
//! protected descriptor); this module does not make a user-writable folder safe for other writers.
//!
//! [`open_append`] opens a log file for appending (the service's log folder, M3b.6, TM-41): created if
//! missing, never truncated, refused when the name is a reparse point or has a second link, or when the final
//! path does not name the requested path (a reparse point or drive mapping on the way; a log file it may have
//! created there is not deleted). Other processes may read the file while it is open.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_until_nul;
use crate::error::Error;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::GENERIC_WRITE;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FileDispositionInfo, GetFileAttributesW,
    GetFileInformationByHandle, GetFinalPathNameByHandleW, INVALID_FILE_ATTRIBUTES, SYNCHRONIZE,
    SetFileInformationByHandle, VOLUME_NAME_DOS,
};

/// Longest path accepted, in UTF-16 units.
const MAX_PATH_UNITS: usize = 4096;

/// Why a result file was not created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutFileError {
    /// The path is not a plain absolute drive path (`X:\folder\file`).
    InvalidPath(&'static str),
    /// Something already exists under the name (file, hard link, folder, junction): nothing was written.
    AlreadyExists,
    /// A log file to append to is a reparse point or has another hard link: it is not opened ([`open_append`]).
    Linked,
    /// The file is not where it was asked for (a drive mapping, junction or mount point on the way).
    /// `left` is `None` when the file created there was deleted again, otherwise why it may remain at
    /// `actual`.
    Redirected {
        requested: String,
        actual: String,
        left: Option<String>,
    },
    /// An OS call failed.
    Os(Error),
}

impl fmt::Display for OutFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(why) => write!(f, "invalid output path: {why}"),
            Self::AlreadyExists => f.write_str("the output file already exists"),
            // Item 447: an existing log file is expected; "already exists" named the wrong cause.
            Self::Linked => {
                f.write_str("the log file is a link or a reparse point: it is not opened")
            }
            Self::Redirected {
                requested,
                actual,
                left,
            } => {
                write!(
                    f,
                    "the output file would be written to {actual} instead of {requested} (a drive \
                     mapping, junction or mount point on the way): choose a folder on a local disk"
                )?;
                match left {
                    None => f.write_str("; the file created there was removed"),
                    Some(why) => write!(f, "; the empty file may remain at {actual} ({why})"),
                }
            }
            Self::Os(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for OutFileError {}

fn os(api: &'static str, e: &std::io::Error) -> OutFileError {
    OutFileError::Os(Error::win32(
        api,
        e.raw_os_error()
            .and_then(|c| u32::try_from(c).ok())
            .unwrap_or(0),
    ))
}

/// Plain absolute drive path: `X:\` then non-empty components without `.`/`..`, trailing dot or space,
/// or characters that Win32 reinterprets.
fn check_path(path: &str) -> Result<(), OutFileError> {
    if crate::netpath::check(path).is_err() {
        return Err(OutFileError::InvalidPath(
            "not a local drive path (network, device or relative path)",
        ));
    }
    let b = path.as_bytes();
    let (Some(drive), Some(b':'), Some(b'\\')) = (b.first(), b.get(1), b.get(2)) else {
        return Err(OutFileError::InvalidPath("not an absolute X:\\ path"));
    };
    if !drive.is_ascii_alphabetic() {
        return Err(OutFileError::InvalidPath("not an absolute X:\\ path"));
    }
    if path.encode_utf16().count() >= MAX_PATH_UNITS {
        return Err(OutFileError::InvalidPath("too long"));
    }
    let rest = path.get(3..).unwrap_or("");
    if rest.is_empty() {
        return Err(OutFileError::InvalidPath("no file name"));
    }
    for part in rest.split('\\') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(OutFileError::InvalidPath("empty or relative component"));
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err(OutFileError::InvalidPath(
                "component ends with a dot or space",
            ));
        }
        if part
            .chars()
            .any(|c| c < ' ' || matches!(c, '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return Err(OutFileError::InvalidPath("forbidden character"));
        }
    }
    Ok(())
}

/// The normalized DOS path of an open handle, without its `\\?\` prefix.
fn final_path(file: &File) -> Result<String, OutFileError> {
    let mut buf = vec![0u16; MAX_PATH_UNITS];
    let len = u32::try_from(buf.len()).unwrap_or(0);
    // SAFETY: `buf` is writable for `len` UTF-16 units and outlives the call; the handle is live.
    let n = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buf.as_mut_ptr(),
            len,
            FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
        )
    };
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    if n == 0 || n >= buf.len() {
        return Err(OutFileError::Os(Error::last("GetFinalPathNameByHandleW")));
    }
    let text = wide_until_nul(buf.get(..n).unwrap_or(&[]));
    Ok(match text.strip_prefix("\\\\?\\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_owned(),
        _ => text,
    })
}

/// Deletes the file just created as `path` through its handle: `None` when it is gone, otherwise why it
/// may remain (the deletion was refused, or the file system kept the file after the handle closed).
fn remove_created(file: File, path: &str) -> Option<String> {
    let marked = delete_on_close(&file);
    drop(file);
    if let Err(e) = marked {
        return Some(format!("it could not be deleted: {e}"));
    }
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(format!("its removal could not be checked: {e}")),
        Ok(_) => Some("the file system kept it after the deletion".to_owned()),
    }
}

/// Marks an open file for deletion when its handle closes.
fn delete_on_close(file: &File) -> Result<(), OutFileError> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let size = u32::try_from(std::mem::size_of::<FILE_DISPOSITION_INFO>()).unwrap_or(0);
    // SAFETY: `info` is a valid FILE_DISPOSITION_INFO of `size` bytes that outlives the call; the handle
    // is live and was opened with DELETE access.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            size,
        )
    };
    if ok == 0 {
        return Err(OutFileError::Os(Error::last("SetFileInformationByHandle")));
    }
    Ok(())
}

/// Creates the file `path`, which must not exist (see the module documentation), and returns it opened
/// for writing with no sharing.
pub fn create_new(path: &str) -> Result<File, OutFileError> {
    check_path(path)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_WRITE | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| {
            // CREATE_NEW on an existing folder or junction fails with access denied, not "exists".
            if e.kind() == std::io::ErrorKind::AlreadyExists
                || std::fs::symlink_metadata(path).is_ok()
            {
                OutFileError::AlreadyExists
            } else {
                os("CreateFileW", &e)
            }
        })?;
    let actual = match final_path(&file) {
        Ok(actual) => actual,
        Err(e) => {
            // Where the file is cannot be told: it is not kept.
            let _ = remove_created(file, path);
            return Err(e);
        }
    };
    if !crate::vendor::final_names(&actual, path) {
        let left = remove_created(file, path);
        return Err(OutFileError::Redirected {
            requested: path.to_owned(),
            actual,
            left,
        });
    }
    Ok(file)
}

/// Writes `bytes` to the new file `path` (see [`create_new`]) and flushes it to disk.
pub fn write_new(path: &str, bytes: &[u8]) -> Result<(), OutFileError> {
    let mut file = create_new(path)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| os("WriteFile", &e))
}

/// Opens `path` for appending, creating it if missing (see the module documentation).
pub fn open_append(path: &str) -> Result<File, OutFileError> {
    check_path(path)?;
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .access_mode(FILE_APPEND_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| os("CreateFileW", &e))?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `info` is a valid out structure; the handle is live for the call.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(OutFileError::Os(Error::last("GetFileInformationByHandle")));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || info.nNumberOfLinks != 1 {
        return Err(OutFileError::Linked);
    }
    let actual = final_path(&file)?;
    if !crate::vendor::final_names(&actual, path) {
        return Err(OutFileError::Redirected {
            requested: path.to_owned(),
            actual,
            left: Some("a log file opened for appending is never deleted".to_owned()),
        });
    }
    Ok(file)
}

/// True when `path` names an existing reparse point (junction, symbolic link or another tag).
pub fn is_reparse_point(path: &str) -> bool {
    // A path that may reach the network is never queried (BC-74); it counts as unsafe.
    if crate::netpath::check(path).is_err() {
        return true;
    }
    let wide = crate::bytes::wide_z(path);
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;
    use std::path::Path;
    use std::path::PathBuf;

    fn junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }

    #[test]
    fn a_new_file_is_created_and_written() {
        let dir = TestDir::new("outfile-new");
        let path = dir.join("r.json");
        write_new(path.to_str().unwrap(), b"{}").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    }

    #[test]
    fn an_existing_file_is_neither_truncated_nor_reused() {
        let dir = TestDir::new("outfile-exists");
        let path = dir.join("r.json");
        std::fs::write(&path, b"keep").unwrap();
        assert_eq!(
            write_new(path.to_str().unwrap(), b"new"),
            Err(OutFileError::AlreadyExists)
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    }

    /// A hard link planted under the name would let a privileged writer overwrite its target.
    #[test]
    fn a_planted_hard_link_is_refused_and_its_target_untouched() {
        let dir = TestDir::new("outfile-hardlink");
        let target = dir.join("protected.txt");
        std::fs::write(&target, b"protected").unwrap();
        let link = dir.join("r.json");
        std::fs::hard_link(&target, &link).unwrap();
        assert_eq!(
            write_new(link.to_str().unwrap(), b"x"),
            Err(OutFileError::AlreadyExists)
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"protected");
    }

    #[test]
    fn a_junction_under_the_name_is_refused() {
        let dir = TestDir::new("outfile-junction-name");
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let name = dir.join("r.json");
        junction(&name, &elsewhere);
        assert!(is_reparse_point(name.to_str().unwrap()));
        assert_eq!(
            write_new(name.to_str().unwrap(), b"x"),
            Err(OutFileError::AlreadyExists)
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    /// A junction in a parent folder redirects the file: it is refused and the redirected file removed.
    #[test]
    fn a_junction_on_the_way_is_refused_and_the_redirected_file_removed() {
        let dir = TestDir::new("outfile-junction-parent");
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let link = dir.join("out");
        junction(&link, &elsewhere);
        let through = format!("{}\\r.json", link.to_str().unwrap());
        let err = write_new(&through, b"x").unwrap_err();
        assert!(
            matches!(&err, OutFileError::Redirected { requested, actual, left: None }
                if requested == &through && actual.ends_with("\\elsewhere\\r.json")),
            "{err}"
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    /// The refusal names both paths and what to do, and says whether the file created there was removed.
    #[test]
    fn a_redirect_refusal_names_both_paths_and_any_file_left_behind() {
        let removed = OutFileError::Redirected {
            requested: r"V:\perfy\r.json".to_owned(),
            actual: r"D:\perfy\r.json".to_owned(),
            left: None,
        }
        .to_string();
        assert_eq!(
            removed,
            r"the output file would be written to D:\perfy\r.json instead of V:\perfy\r.json (a drive mapping, junction or mount point on the way): choose a folder on a local disk; the file created there was removed"
        );
        let left = OutFileError::Redirected {
            requested: r"V:\perfy\r.json".to_owned(),
            actual: r"D:\perfy\r.json".to_owned(),
            left: Some("the file system kept it after the deletion".to_owned()),
        }
        .to_string();
        assert!(
            left.ends_with(r"; the empty file may remain at D:\perfy\r.json (the file system kept it after the deletion)"),
            "{left}"
        );
    }

    /// The 8.3 short name of `path`, or `path` itself when the volume has none for it.
    fn short_path(path: &Path) -> String {
        crate::vendor::short_path(path.to_str().unwrap()).expect("GetShortPathNameW")
    }

    /// A folder whose 8.3 short name differs from its long name: `None` (reported) when the volume
    /// generates no short names, in which case the expansion must return a long path unchanged.
    fn short_named_folder(dir: &TestDir) -> Option<(PathBuf, String)> {
        let long = dir.join("a long folder name");
        std::fs::create_dir(&long).unwrap();
        let short = short_path(&long);
        if short.eq_ignore_ascii_case(long.to_str().unwrap()) {
            let text = long.to_str().unwrap();
            assert_eq!(crate::vendor::long_path(text).as_deref(), Some(text));
            eprintln!(
                "8.3 short names are unavailable on this volume: only the expansion was checked"
            );
            return None;
        }
        Some((long, short))
    }

    /// BC-2918: `C:\Users\ADMINI~1\...` (what `GetTempPath` returns for some accounts) names the same folder;
    /// nothing is redirected, so the file is created there.
    #[test]
    fn a_short_name_on_the_way_is_accepted_or_its_absence_reported() {
        let dir = TestDir::new("outfile-short");
        let Some((long, short)) = short_named_folder(&dir) else {
            return;
        };
        assert!(short.contains('~'), "{short}");
        write_new(&format!(r"{short}\r.json"), b"{}").unwrap();
        assert_eq!(std::fs::read(long.join("r.json")).unwrap(), b"{}");
        open_append(&format!(r"{short}\a.log"))
            .unwrap()
            .write_all(b"one\n")
            .unwrap();
        assert_eq!(std::fs::read(long.join("a.log")).unwrap(), b"one\n");
    }

    /// BC-2918: the expansion of short names resolves no junction: a junction reached through its own short
    /// name is still refused, and no file is left behind.
    #[test]
    fn a_junction_reached_through_its_short_name_is_still_refused() {
        let dir = TestDir::new("outfile-short-junction");
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let link = dir.join("a long junction name");
        junction(&link, &elsewhere);
        let short = short_path(&link);
        if short.eq_ignore_ascii_case(link.to_str().unwrap()) {
            eprintln!(
                "8.3 short names are unavailable on this volume: the junction's long name is used"
            );
        }
        let through = format!(r"{short}\r.json");
        let err = write_new(&through, b"x").unwrap_err();
        assert!(
            matches!(&err, OutFileError::Redirected { actual, left: None, .. }
                if actual.ends_with(r"\elsewhere\r.json")),
            "{err}"
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(matches!(
            open_append(&format!(r"{short}\a.log")),
            Err(OutFileError::Redirected { .. })
        ));
    }

    /// BC-2918: a folder name written in another case than on disk names the same folder, for non-ASCII
    /// letters too (the file system compares with its upper-case table).
    #[test]
    fn a_folder_name_in_another_case_is_accepted() {
        let dir = TestDir::new("outfile-case");
        let folder = dir.join("Données");
        std::fs::create_dir(&folder).unwrap();
        let other = format!(r"{}\DONNÉES\r.json", dir.path().to_str().unwrap());
        write_new(&other, b"{}").unwrap();
        assert_eq!(std::fs::read(folder.join("r.json")).unwrap(), b"{}");
    }

    /// TM-41: a log file is created or appended to, never truncated; a hard link or a junction under the name
    /// and a junction on the way are refused, their targets untouched.
    #[test]
    fn appending_refuses_links_and_keeps_existing_lines() {
        let dir = TestDir::new("outfile-append");
        let log = dir.join("a.log");
        let p = log.to_str().unwrap();
        open_append(p).unwrap().write_all(b"one\n").unwrap();
        open_append(p).unwrap().write_all(b"two\n").unwrap();
        assert_eq!(std::fs::read(&log).unwrap(), b"one\ntwo\n");
        let held = open_append(p).unwrap();
        assert_eq!(
            std::fs::read(&log).unwrap(),
            b"one\ntwo\n",
            "readable while open"
        );
        drop(held);

        let target = dir.join("protected.txt");
        std::fs::write(&target, b"protected").unwrap();
        let linked = dir.join("b.log");
        std::fs::hard_link(&target, &linked).unwrap();
        assert_eq!(
            open_append(linked.to_str().unwrap()).unwrap_err(),
            OutFileError::Linked
        );
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let name = dir.join("c.log");
        junction(&name, &elsewhere);
        assert!(open_append(name.to_str().unwrap()).is_err());
        let link = dir.join("logs");
        junction(&link, &elsewhere);
        let through = format!(r"{}\d.log", link.to_str().unwrap());
        assert!(matches!(
            open_append(&through),
            Err(OutFileError::Redirected { .. })
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"protected");
    }

    #[test]
    fn only_plain_absolute_paths_are_accepted() {
        for bad in [
            "r.json",
            "\\\\server\\share\\r.json",
            "C:r.json",
            "C:\\a\\..\\r.json",
            "C:\\a\\r.json.",
            "C:\\a\\r.json:stream",
            "C:\\",
        ] {
            assert!(
                matches!(create_new(bad), Err(OutFileError::InvalidPath(_))),
                "{bad}"
            );
        }
    }
}
