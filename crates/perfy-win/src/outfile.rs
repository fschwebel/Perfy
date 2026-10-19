//! Result files created safely by code that may run as SYSTEM or a service account (SG1-F05).
//!
//! [`create_new`] creates a file that must not exist yet: an existing file, a planted hard link, a
//! junction or any other reparse point under the name makes it fail (`CREATE_NEW`, and
//! `FILE_FLAG_OPEN_REPARSE_POINT` so that the last component is never followed). The final path of the
//! new handle must equal the requested path, so a junction or mount point on the way is refused too; the
//! file created behind it is then deleted through the handle. Nothing is ever truncated or overwritten.
//! The folder that receives the file is expected to be admin-only (created by the staged step with a
//! protected descriptor); this module does not make a user-writable folder safe for other writers.
//!
//! [`open_append`] opens a log file for appending (the service's log folder, M3b.6, TM-41): created if
//! missing, never truncated, refused when the name is a reparse point or has a second link, or when the final
//! path differs (a reparse point on the way). Other processes may read the file while it is open.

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
    /// The new file is not where it was asked for (a junction or mount point on the way); it was
    /// deleted again.
    Redirected { actual: String },
    /// An OS call failed.
    Os(Error),
}

impl fmt::Display for OutFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(why) => write!(f, "invalid output path: {why}"),
            Self::AlreadyExists => f.write_str("the output file already exists"),
            Self::Redirected { actual } => {
                write!(f, "the output file was redirected to {actual} and removed")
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
    let actual = final_path(&file)?;
    if !actual.eq_ignore_ascii_case(path) {
        delete_on_close(&file)?;
        drop(file);
        return Err(OutFileError::Redirected { actual });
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
        return Err(OutFileError::AlreadyExists);
    }
    let actual = final_path(&file)?;
    if !actual.eq_ignore_ascii_case(path) {
        return Err(OutFileError::Redirected { actual });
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
            matches!(&err, OutFileError::Redirected { actual } if actual.ends_with("\\elsewhere\\r.json")),
            "{err}"
        );
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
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
            OutFileError::AlreadyExists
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
