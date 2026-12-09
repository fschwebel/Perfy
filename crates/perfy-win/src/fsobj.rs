//! Folders and files opened without following reparse points, with their security descriptors (M3b.4,
//! architecture.md §4, threat model TM-40 to TM-42), and creation with an explicit descriptor.
//!
//! [`open_dir`] and [`open_file`] open with `FILE_FLAG_OPEN_REPARSE_POINT` (and `FILE_FLAG_BACKUP_SEMANTICS`
//! for folders), without sharing delete, so the object cannot be renamed or removed while held; they refuse a
//! reparse point (junction, symbolic link, mount point), a final path that does not name the requested one (a
//! reparse point or drive mapping on the way; an 8.3 short name or another case of the same path passes,
//! BC-2918) and, for files, a second link. [`Object::descriptor`] reads the owner, the DACL and the
//! control word through the same handle, so what is checked is what is used.
//!
//! [`create_dir`] and [`create_file`] create an object with its descriptor at creation (no inheritance window);
//! they serve tests that build verified trees and the installer's custom action (M3b). Nothing here changes
//! the descriptor of an existing object.
//!
//! For the installer's quarantine (architecture.md §4, threat model §9.3): [`inspect`] reads what is at a
//! path without following a reparse point and without refusing anything (the caller classifies it), and
//! [`rename_no_follow`] renames the object itself (a junction is renamed, never its target) through a handle
//! opened with `DELETE` only, which the parent's delete-child right grants whatever the object's own DACL
//! says; the content is never opened. [`move_plain_file`] renames a plain file (checked as [`open_file`] does)
//! through the handle it checked, never replacing an existing name.
//!
//! [`hold_plain_file`] checks a file as [`open_file`] does and holds it, without delete sharing, while another
//! component opens it by name (the store files under SQLite, TM-41, BC-910).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::Error;
use crate::sddl::SecurityDescriptor;
use crate::secdesc::{self, AclProblem, Descriptor};
use crate::vendor::{
    Refusal, ancestors, file_info, final_names, final_path, io_error, open_folder,
};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_RENAME_INFO,
    FILE_RENAME_INFO_0, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileRenameInfo,
    READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle,
};

/// `ERROR_FILE_NOT_FOUND` and `ERROR_PATH_NOT_FOUND`.
const NOT_FOUND: [u32; 2] = [2, 3];

/// A folder or file held open (see the module documentation).
#[derive(Debug)]
pub struct Object {
    file: File,
    path: String,
}

/// A descriptor as read: owner and DACL, and whether the DACL is protected (`D:P`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadDescriptor {
    pub descriptor: Descriptor,
    pub protected: bool,
}

impl Object {
    /// The path the object was opened with (equal to its final path, ASCII case aside).
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The owner, DACL and protection of the object, read through its handle.
    pub fn descriptor(&self) -> Result<ReadDescriptor, Refusal> {
        let bytes = secdesc::read(self.file.as_handle()).map_err(Refusal::Os)?;
        let malformed = || Refusal::UnsafeAcl {
            path: self.path.clone(),
            problem: AclProblem::Malformed,
        };
        let descriptor = secdesc::parse(&bytes).ok_or_else(malformed)?;
        let control = secdesc::control(&bytes).ok_or_else(malformed)?;
        Ok(ReadDescriptor {
            descriptor,
            protected: control & secdesc::SE_DACL_PROTECTED != 0,
        })
    }

    /// Reads the whole file through the held handle; more than `max` bytes is an error (`Ok(None)`).
    pub fn read_limited(&mut self, max: usize) -> std::io::Result<Option<Vec<u8>>> {
        let mut bytes = Vec::new();
        let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
        (&mut self.file).take(limit).read_to_end(&mut bytes)?;
        Ok((bytes.len() <= max).then_some(bytes))
    }
}

/// The handle's final path must name `path` (`vendor::final_names`, BC-2918): an 8.3 short name or another
/// case of the same path passes, a reparse point or drive mapping on the way does not.
fn check_final_path(file: &File, path: &str) -> Result<(), Refusal> {
    let actual = final_path(file)?;
    if final_names(&actual, path) {
        Ok(())
    } else {
        Err(Refusal::PathMismatch { actual })
    }
}

/// Opens the folder `path` (a plain absolute drive path) for its descriptor: no reparse point, final path
/// equal to `path`; the handle denies renaming and deletion while held.
pub fn open_dir(path: &str) -> Result<Object, Refusal> {
    ancestors(path)?;
    let file = open_folder(path)?;
    let (attributes, _) = file_info(&file)?;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Refusal::ReparsePoint {
            path: path.to_owned(),
        });
    }
    check_final_path(&file, path)?;
    Ok(Object {
        file,
        path: path.to_owned(),
    })
}

/// Refuses, on the handle, a reparse point, a folder, a second link and a final path other than `path`.
fn check_plain(file: &File, path: &str) -> Result<(), Refusal> {
    let (attributes, links) = file_info(file)?;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Refusal::ReparsePoint {
            path: path.to_owned(),
        });
    }
    if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(Refusal::NotAFile);
    }
    if links != 1 {
        return Err(Refusal::HardLinks { links });
    }
    check_final_path(file, path)
}

/// The `CreateFileW` errors that show a file is at the path: `ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION` and
/// `ERROR_LOCK_VIOLATION`; any other open error says nothing of whether a file is there (BC-2840).
pub const OPEN_ERRORS_OF_A_FILE_THERE: [u32; 3] = [5, 32, 33];

/// Opens the file `path` for reading (no writer or deleter while held): `Ok(None)` when it does not exist;
/// refused when it is a reparse point, a folder, has more than one link, or resolves elsewhere.
pub fn open_file(path: &str) -> Result<Option<Object>, Refusal> {
    ancestors(path)?;
    let file = match OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        // Backup semantics only let a folder open, so that it is refused as one.
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
    {
        Ok(f) => f,
        Err(e) => {
            let os = io_error("CreateFileW", &e);
            if os.code().is_some_and(|(_, c)| NOT_FOUND.contains(&c)) {
                return Ok(None);
            }
            return Err(Refusal::Os(os));
        }
    };
    check_plain(&file, path)?;
    Ok(Some(Object {
        file,
        path: path.to_owned(),
    }))
}

/// Reads the file `path` when only `trusted` may change it (TM-42): opened by [`open_file`], owned by one of
/// `trusted` with no other trustee holding a write right ([`secdesc::writable_only_by`]), at most `max` bytes, all
/// through the checked handle, so that the checked file is the one read. `Ok(None)` when it does not exist; an error
/// names the path. The service's `config.toml`, which the collector and the broker read (item 499).
pub fn read_trusted(path: &str, trusted: &[&str], max: usize) -> Result<Option<Vec<u8>>, String> {
    let Some(mut file) = open_file(path).map_err(|e| format!("{path}: refused: {e}"))? else {
        return Ok(None);
    };
    let got = file
        .descriptor()
        .map_err(|e| format!("{path}: refused: {e}"))?;
    secdesc::writable_only_by(&got.descriptor, trusted, false)
        .map_err(|e| format!("{path}: not admin-only ({e}); the file is ignored"))?;
    file.read_limited(max)
        .map_err(|e| format!("{path}: cannot be read: {e}"))?
        .ok_or_else(|| format!("{path}: larger than {} KiB", max / 1024))
        .map(Some)
}

/// Holds the plain file `path` for the time another opener uses it by name (TM-41, next step 31): opened
/// without following a reparse point and checked on the handle as [`open_file`] does, for reading (an open
/// for attributes only would not take part in the sharing checks, measured: the name could still be renamed),
/// sharing read and write but not delete: another opener that shares read (SQLite, a running host) keeps
/// reading and writing it, and while the handle is held the name cannot be renamed, deleted or replaced by a
/// link. `Ok(None)` when it does not exist; with `create`, an absent file is created empty
/// first (never through a link: an existing link is opened itself and refused).
pub fn hold_plain_file(path: &str, create: bool) -> Result<Option<Object>, Refusal> {
    ancestors(path)?;
    let mut options = OpenOptions::new();
    // `write` only selects a creating disposition (OPEN_ALWAYS); the access is the explicit mode.
    options
        .access_mode(FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        // Backup semantics only let a folder open, so that it is refused as one.
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    if create {
        options.write(true).create(true);
    }
    let file = match options.open(path) {
        Ok(f) => f,
        Err(e) => {
            let os = io_error("CreateFileW", &e);
            if !create && os.code().is_some_and(|(_, c)| NOT_FOUND.contains(&c)) {
                return Ok(None);
            }
            return Err(Refusal::Os(os));
        }
    };
    check_plain(&file, path)?;
    Ok(Some(Object {
        file,
        path: path.to_owned(),
    }))
}

/// Whether `e` is `ERROR_SHARING_VIOLATION`: another program holds the file open without sharing what was asked.
pub fn is_sharing_violation(e: &Refusal) -> bool {
    matches!(e, Refusal::Os(os) if os.code().is_some_and(|(_, c)| c == SHARING_VIOLATION))
}

/// `ERROR_SHARING_VIOLATION`.
const SHARING_VIOLATION: u32 = 32;

/// Refuses a path that may reach the network or is not a drive path, before any call on it (BC-74).
fn local(path: &str, api: &'static str) -> crate::Result<()> {
    crate::netpath::check(path).map_err(|_| Error::Malformed {
        api,
        what: "not a local drive path (network, device or relative path)",
    })
}

/// Creates the folder `path` with the descriptor `sd` (fails if anything exists under the name).
pub fn create_dir(path: &str, sd: &mut SecurityDescriptor) -> crate::Result<()> {
    local(path, "CreateDirectoryW")?;
    let wide = wide_z(path);
    let sa = sd.attributes();
    // SAFETY: `wide` is NUL-terminated; `sa` points at the descriptor owned by `sd`, borrowed mutably for the
    // call; both outlive it.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), &sa) };
    if ok == 0 {
        return Err(Error::last("CreateDirectoryW"));
    }
    Ok(())
}

/// Creates the file `path` (which must not exist) with the descriptor `sd` and writes `bytes` to it.
pub fn create_file(path: &str, sd: &mut SecurityDescriptor, bytes: &[u8]) -> crate::Result<()> {
    local(path, "CreateFileW")?;
    let wide = wide_z(path);
    let sa = sd.attributes();
    // SAFETY: `wide` is NUL-terminated; `sa` points at the descriptor owned by `sd`; no template handle.
    // CREATE_NEW with FILE_FLAG_OPEN_REPARSE_POINT never opens an existing object or follows a link.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            &sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(Error::last("CreateFileW"));
    }
    // SAFETY: `raw` is a file handle just created and owned by nobody else.
    let mut file = File::from(unsafe { OwnedHandle::from_raw_handle(raw) });
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| io_error("WriteFile", &e))
}

/// What [`inspect`] found at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspected {
    /// `FILE_ATTRIBUTE_*` of the object itself (a reparse point is not followed).
    pub attributes: u32,
    /// Its link count.
    pub links: u32,
    /// Its final path (for a reparse point: the path of the reparse point itself).
    pub final_path: String,
    /// Owner, DACL and protection.
    pub descriptor: ReadDescriptor,
}

impl Inspected {
    pub fn is_reparse_point(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }
}

/// Reads the object at `path` (a plain absolute drive path) without following a reparse point: `Ok(None)`
/// when nothing exists there. It refuses nothing itself; an object that cannot be opened for `READ_CONTROL`
/// is an error, which the installer treats as untrusted.
pub fn inspect(path: &str) -> Result<Option<Inspected>, Refusal> {
    ancestors(path)?;
    let file = match OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
    {
        Ok(f) => f,
        Err(e) => {
            let os = io_error("CreateFileW", &e);
            if os.code().is_some_and(|(_, c)| NOT_FOUND.contains(&c)) {
                return Ok(None);
            }
            return Err(Refusal::Os(os));
        }
    };
    let (attributes, links) = file_info(&file)?;
    let final_path = final_path(&file)?;
    let object = Object {
        file,
        path: path.to_owned(),
    };
    let descriptor = object.descriptor()?;
    Ok(Some(Inspected {
        attributes,
        links,
        final_path,
        descriptor,
    }))
}

/// Renames the object at `from` to `to` (same volume; `to` must not exist) without following a reparse
/// point and without opening its content.
pub fn rename_no_follow(from: &str, to: &str) -> crate::Result<()> {
    if ancestors(from).is_err() || ancestors(to).is_err() {
        return Err(Error::Malformed {
            api: "SetFileInformationByHandle",
            what: "not an absolute drive path",
        });
    }
    let file = OpenOptions::new()
        .access_mode(DELETE | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(from)
        .map_err(|e| io_error("CreateFileW", &e))?;
    rename_handle(&file, to)
}

/// What [`move_plain_file`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Moved,
    /// Something exists under the new name: nothing was changed.
    TargetExists,
}

/// `ERROR_FILE_EXISTS` and `ERROR_ALREADY_EXISTS`.
const EXISTS: [u32; 2] = [80, 183];

/// Renames the plain file `from` to `to` (same volume) through one handle opened without following a reparse
/// point: refused, before anything changes, when `from` is a reparse point, a folder, has more than one link or
/// resolves elsewhere, checked on the handle that renames it (TM-41). An existing `to` is never replaced
/// (`Ok(Move::TargetExists)`), even one created after the caller looked. The handle denies writers and deleters
/// until the rename.
pub fn move_plain_file(from: &str, to: &str) -> Result<Move, Refusal> {
    ancestors(from)?;
    ancestors(to)?;
    let file = OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ)
        // Backup semantics only let a folder open, so that it is refused as one.
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(from)
        .map_err(|e| Refusal::Os(io_error("CreateFileW", &e)))?;
    check_plain(&file, from)?;
    match rename_handle(&file, to) {
        Ok(()) => Ok(Move::Moved),
        Err(e) if e.code().is_some_and(|(_, c)| EXISTS.contains(&c)) => Ok(Move::TargetExists),
        Err(e) => Err(Refusal::Os(e)),
    }
}

/// Renames the object held by `file` (opened with `DELETE`) to `to`; an existing `to` fails the rename.
fn rename_handle(file: &File, to: &str) -> crate::Result<()> {
    let name: Vec<u16> = to.encode_utf16().collect();
    let name_bytes = name.len().saturating_mul(2);
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    // The structure is followed by the name (overwriting its one-unit array) and a NUL.
    let size = offset
        .saturating_add(name_bytes)
        .saturating_add(2)
        .max(std::mem::size_of::<FILE_RENAME_INFO>());
    let mut buf = crate::bytes::AlignedBuf::zeroed(size);
    let info = FILE_RENAME_INFO {
        // ReplaceIfExists = FALSE: an existing target fails the rename.
        Anonymous: FILE_RENAME_INFO_0 { Flags: 0 },
        RootDirectory: std::ptr::null_mut(),
        FileNameLength: u32::try_from(name_bytes).map_err(|_| Error::TooLarge {
            api: "SetFileInformationByHandle",
            needed: name_bytes,
        })?,
        FileName: [0],
    };
    let base = buf.as_mut_ptr().cast::<u8>();
    // SAFETY: the buffer is 8-byte aligned and at least max(size_of FILE_RENAME_INFO, offset + name + 2)
    // bytes long, which covers the structure and the name written from `offset` on.
    unsafe {
        base.cast::<FILE_RENAME_INFO>().write(info);
    }
    // SAFETY: as above; source and destination do not overlap (the name is a separate vector).
    unsafe {
        std::ptr::copy_nonoverlapping(
            name.as_ptr().cast::<u8>(),
            base.wrapping_add(offset),
            name_bytes,
        );
    }
    let len = u32::try_from(size).unwrap_or(u32::MAX);
    // SAFETY: the caller opened the handle with DELETE; it is live for the call; the buffer holds a FILE_RENAME_INFO of `len` bytes.
    let ok = unsafe {
        SetFileInformationByHandle(
            std::os::windows::io::AsRawHandle::as_raw_handle(file),
            FileRenameInfo,
            base.cast_const().cast(),
            len,
        )
    };
    if ok == 0 {
        return Err(Error::last("SetFileInformationByHandle(FileRenameInfo)"));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::token::process_user_sid;
    use perfy_testkit::TestDir;
    use std::path::Path;

    fn text(p: &Path) -> &str {
        p.to_str().unwrap()
    }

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

    /// A folder and a file created with a protected descriptor read back with the same owner, ACEs and
    /// protection.
    #[test]
    fn created_descriptors_read_back_exactly() {
        let dir = TestDir::new("fsobj-create");
        let user = process_user_sid().unwrap();
        let sddl = format!(
            "O:{user}D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;{user})(A;;0x001200A9;;;S-1-5-32-545)"
        );
        let folder = dir.join("root");
        create_dir(
            text(&folder),
            &mut SecurityDescriptor::from_sddl(&sddl).unwrap(),
        )
        .unwrap();
        let expected =
            secdesc::parse(SecurityDescriptor::from_sddl(&sddl).unwrap().bytes()).unwrap();
        let got = open_dir(text(&folder)).unwrap().descriptor().unwrap();
        assert!(got.protected);
        assert_eq!(got.descriptor, expected);
        let file = folder.join("config.toml");
        let fsddl = format!("O:{user}D:P(A;;FA;;;S-1-5-18)(A;;FA;;;{user})");
        create_file(
            text(&file),
            &mut SecurityDescriptor::from_sddl(&fsddl).unwrap(),
            b"x = 1\n",
        )
        .unwrap();
        let mut held = open_file(text(&file)).unwrap().unwrap();
        let got = held.descriptor().unwrap();
        assert!(got.protected);
        assert_eq!(
            got.descriptor,
            secdesc::parse(SecurityDescriptor::from_sddl(&fsddl).unwrap().bytes()).unwrap()
        );
        assert_eq!(held.read_limited(64).unwrap().unwrap(), b"x = 1\n");
        assert!(
            create_dir(
                text(&folder),
                &mut SecurityDescriptor::from_sddl(&sddl).unwrap()
            )
            .is_err(),
            "an existing folder is not reused"
        );
    }

    /// A default (inherited) DACL reads back unprotected.
    #[test]
    fn an_inherited_dacl_is_not_protected() {
        let dir = TestDir::new("fsobj-inherited");
        let folder = dir.join("plain");
        std::fs::create_dir(&folder).unwrap();
        assert!(
            !open_dir(text(&folder))
                .unwrap()
                .descriptor()
                .unwrap()
                .protected
        );
    }

    #[test]
    fn junctions_hard_links_and_missing_files_are_told_apart() {
        let dir = TestDir::new("fsobj-links");
        let target = dir.join("target");
        std::fs::create_dir(&target).unwrap();
        let link = dir.join("link");
        junction(&link, &target);
        assert!(matches!(
            open_dir(text(&link)),
            Err(Refusal::ReparsePoint { .. })
        ));
        std::fs::create_dir(target.join("sub")).unwrap();
        let through = link.join("sub");
        assert!(matches!(
            open_dir(text(&through)),
            Err(Refusal::PathMismatch { .. })
        ));
        let file = target.join("a.toml");
        std::fs::write(&file, "a").unwrap();
        assert!(matches!(
            open_file(text(&link.join("a.toml"))),
            Err(Refusal::PathMismatch { .. })
        ));
        let second = dir.join("b.toml");
        std::fs::hard_link(&file, &second).unwrap();
        assert!(matches!(
            open_file(text(&second)),
            Err(Refusal::HardLinks { links: 2 })
        ));
        assert!(open_file(text(&dir.join("absent.toml"))).unwrap().is_none());
        assert!(matches!(open_file(text(&target)), Err(Refusal::NotAFile)));
    }

    /// BC-2918: a store folder given through an 8.3 short name (`--data-dir C:\Users\ADMINI~1\...`) is the
    /// same folder: `open_dir` and `hold_plain_file` accept it. Without short names on the volume, the
    /// long path is checked and that is reported.
    #[test]
    fn a_short_name_on_the_way_is_accepted_or_its_absence_reported() {
        let dir = TestDir::new("fsobj-short");
        let long = dir.join("a long store folder");
        std::fs::create_dir(&long).unwrap();
        std::fs::write(long.join("perfy.db"), b"x").unwrap();
        let short = crate::vendor::short_path(text(&long)).unwrap();
        if short.eq_ignore_ascii_case(text(&long)) {
            eprintln!(
                "8.3 short names are unavailable on this volume: only the long path was checked"
            );
        } else {
            assert!(short.contains('~'), "{short}");
        }
        assert!(open_dir(&short).is_ok());
        assert!(
            hold_plain_file(&format!(r"{short}\perfy.db"), false)
                .unwrap()
                .is_some()
        );
    }

    /// BC-2918: the short-name expansion resolves no junction: a junction on the way, written with its short
    /// name, is still refused.
    #[test]
    fn a_junction_reached_through_its_short_name_is_still_refused() {
        let dir = TestDir::new("fsobj-short-junction");
        let target = dir.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("perfy.db"), b"x").unwrap();
        std::fs::create_dir(target.join("sub")).unwrap();
        let link = dir.join("a long junction name");
        junction(&link, &target);
        let short = crate::vendor::short_path(text(&link)).unwrap();
        if short.eq_ignore_ascii_case(text(&link)) {
            eprintln!(
                "8.3 short names are unavailable on this volume: the junction's long name is used"
            );
        }
        assert!(matches!(
            open_dir(&format!(r"{short}\sub")),
            Err(Refusal::PathMismatch { .. })
        ));
        assert!(matches!(
            hold_plain_file(&format!(r"{short}\perfy.db"), false),
            Err(Refusal::PathMismatch { .. })
        ));
    }

    #[test]
    fn inspect_reports_junctions_without_following_them() {
        let dir = TestDir::new("fsobj-inspect");
        assert!(inspect(text(&dir.join("absent"))).unwrap().is_none());
        let target = dir.join("target");
        std::fs::create_dir(&target).unwrap();
        let link = dir.join("link");
        junction(&link, &target);
        let seen = inspect(text(&link)).unwrap().unwrap();
        assert!(seen.is_reparse_point() && seen.is_dir(), "{seen:?}");
        assert!(
            seen.final_path.eq_ignore_ascii_case(text(&link)),
            "{seen:?}"
        );
        let plain = inspect(text(&target)).unwrap().unwrap();
        assert!(!plain.is_reparse_point() && plain.is_dir() && !plain.descriptor.protected);
    }

    /// Renaming a junction moves the junction only: the target folder and its file stay where they were.
    #[test]
    fn rename_moves_a_junction_and_not_its_target() {
        let dir = TestDir::new("fsobj-rename");
        let target = dir.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"k").unwrap();
        let link = dir.join("Perfy");
        junction(&link, &target);
        let moved = dir.join("Perfy.quarantine-x");
        rename_no_follow(text(&link), text(&moved)).unwrap();
        assert!(inspect(text(&link)).unwrap().is_none());
        assert!(inspect(text(&moved)).unwrap().unwrap().is_reparse_point());
        assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"k");
        // An existing target name is never replaced.
        std::fs::create_dir(&link).unwrap();
        assert!(rename_no_follow(text(&link), text(&moved)).is_err());
        assert!(rename_no_follow("relative", text(&moved)).is_err());
    }

    /// TM-41, review L1 and L2 of d548748a: a plain file moves; an existing target (as one created after the
    /// caller's check) is never replaced; a second link is refused before anything changes.
    #[test]
    fn a_plain_file_moves_without_replacing_and_a_hard_link_never_moves() {
        let dir = TestDir::new("fsobj-move");
        let from = dir.join("a.db");
        let to = dir.join("b.db");
        std::fs::write(&from, b"a").unwrap();
        std::fs::write(&to, b"late").unwrap();
        assert_eq!(
            move_plain_file(text(&from), text(&to)).unwrap(),
            Move::TargetExists
        );
        assert_eq!(std::fs::read(&from).unwrap(), b"a");
        assert_eq!(std::fs::read(&to).unwrap(), b"late");
        std::fs::remove_file(&to).unwrap();
        assert_eq!(
            move_plain_file(text(&from), text(&to)).unwrap(),
            Move::Moved
        );
        assert_eq!(std::fs::read(&to).unwrap(), b"a");
        assert!(!from.exists());
        let elsewhere = TestDir::new("fsobj-move-target");
        let target = elsewhere.join("admin-only.bin");
        std::fs::write(&target, b"keep").unwrap();
        let link = dir.join("c.db-wal");
        std::fs::hard_link(&target, &link).unwrap();
        assert!(matches!(
            move_plain_file(text(&link), text(&dir.join("d.db-wal"))),
            Err(Refusal::HardLinks { links: 2 })
        ));
        assert!(link.exists() && !dir.join("d.db-wal").exists());
        assert!(matches!(
            move_plain_file(text(&elsewhere.path().join("x")), text(&to)),
            Err(Refusal::Os(_))
        ));
    }

    /// Next step 31 (TM-41): a held file stays readable and writable by an opener that shares read and write
    /// (as SQLite does), but its name can be neither renamed nor deleted until the hold ends; a link is refused,
    /// with or without `create`.
    #[test]
    fn a_held_file_keeps_its_name_and_stays_usable() {
        let dir = TestDir::new("fsobj-hold");
        let file = dir.join("s.db-wal");
        assert!(hold_plain_file(text(&file), false).unwrap().is_none());
        let held = hold_plain_file(text(&file), true).unwrap().unwrap();
        assert!(file.exists(), "create makes the absent file");
        let mut other = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&file)
            .unwrap();
        other.write_all(b"wal").unwrap();
        drop(other);
        assert!(std::fs::rename(&file, dir.join("moved")).is_err());
        assert!(std::fs::remove_file(&file).is_err());
        let refused = move_plain_file(text(&file), text(&dir.join("moved"))).unwrap_err();
        assert!(is_sharing_violation(&refused), "{refused:?}");
        drop(held);
        std::fs::rename(&file, dir.join("moved")).unwrap();
        let elsewhere = TestDir::new("fsobj-hold-target");
        let target = elsewhere.join("admin-only.bin");
        std::fs::write(&target, b"keep").unwrap();
        let link = dir.join("s.db-shm");
        std::fs::hard_link(&target, &link).unwrap();
        for create in [false, true] {
            assert!(matches!(
                hold_plain_file(text(&link), create),
                Err(Refusal::HardLinks { links: 2 })
            ));
        }
        let junction_at = dir.join("j");
        junction(&junction_at, elsewhere.path());
        assert!(matches!(
            hold_plain_file(text(&junction_at), true),
            Err(Refusal::ReparsePoint { .. })
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    }

    #[test]
    fn an_oversized_file_reads_as_none() {
        let dir = TestDir::new("fsobj-size");
        let file = dir.join("big");
        std::fs::write(&file, vec![b'a'; 100]).unwrap();
        let mut held = open_file(text(&file)).unwrap().unwrap();
        assert_eq!(held.read_limited(99).unwrap(), None);
    }
}
