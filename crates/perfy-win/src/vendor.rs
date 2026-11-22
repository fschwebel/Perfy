//! Verified loading of vendor DLLs (`docs/security/threat-model.md` section 9.4,
//! `docs/design/security-architecture.md` section 3).
//!
//! [`load`] runs the steps in order and refuses at the first failure:
//!
//! 1. Open the absolute allow-listed path with `GENERIC_READ`, sharing read only (no writer, no
//!    deleter while the handle is held) and `FILE_FLAG_OPEN_REPARSE_POINT`.
//! 2. The final path of the handle equals the requested path (no junction or symbolic link on the
//!    way), the file is no reparse point and has exactly one link. Exception, only on request
//!    ([`Links::DriverStore`], AMD display-driver files in System32): every other name of the file lies
//!    under `System32\DriverStore\FileRepository`, and step 3 checks that name's folders as well.
//! 3. The file and every ancestor folder up to the volume root, each through its own handle, are
//!    admin-only ([`crate::secdesc::admin_only`]); the folder handles deny deletion (and so renaming)
//!    until the load is done.
//! 4. The SHA-256 of the bytes read through the held handle is the allow-listed one, AND the numeric
//!    file version of the same bytes is the allow-listed one.
//! 5. `WinVerifyTrust` on the handle, offline ([`crate::trust`]), and the leaf signer name equals the
//!    allow-listed one.
//! 6. While every handle is held: `LoadLibraryExW(path, LOAD_LIBRARY_SEARCH_SYSTEM32)`. The imports of
//!    the vendor DLL resolve from System32 or from a module already loaded under the same name, never
//!    from the vendor folder (SG1-F04): an unverified DLL added to that folder is never loaded. The step
//!    first turns the process's loader dialogs off ([`crate::errormode::turn_off_dialogs`], item 414; Perfy's
//!    binaries did so first in `main()`, a test process has not), so a dependency the loader cannot map fails
//!    the load (`Refusal::Load`) instead of stopping the thread on a dialog.
//! 7. `GetModuleFileNameW` of the loaded module equals the verified path.
//!
//! [`load_all`] is the sequence for a set of vendor DLLs: the VC runtime from System32 first
//! ([`preload_vc_runtime`], `VendorRuntimeMissing` otherwise), then every file through steps 1 to 7,
//! dependencies first (`Device.dll` before `Platform.dll`, whose import of `Device.dll` is satisfied by
//! the module already loaded), then the process-wide module audit ([`audit_modules`]): every module
//! must lie directly in System32 (no subfolder: standard users can write in some of them, SG1A-F04),
//! under WinSxS, directly in the install folder, or be one of the verified vendor files. The caller
//! repeats the audit after the vendor code initialised and after its last call, since vendor code can
//! load modules itself. The allow-list entries belong to the helper that calls this module.
//!
//! Only a [`VerifiedFile`] (steps 1 to 5 passed: what the `verify*` functions return) can be loaded
//! (R26b-F01). Loading it records the file in a process-wide list of loaded verified files, with the folders
//! of its other names when it was verified under [`Links::DriverStore`] (folders under
//! `System32\DriverStore\FileRepository`, checked admin-only in step 3); the entry leaves the list when its
//! [`VendorModule`] drops. Every [`audit_modules`] call of the process accepts the files in that list and the
//! modules lying directly in those driver-store folders, besides the files its caller names (R26-F01, R26-F02):
//! the module audit is process-wide, so the agent's AMD and NVIDIA sources must not refuse each other's
//! verified files. Driver-store folders are recorded only in a process that may use the signer path (a
//! non-elevated user process; R26b-F03). In a broker helper (SYSTEM) the list equals the files the helper names
//! itself and holds no driver-store folder.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{wide_until_nul, wide_z};
use crate::error::Error;
use crate::pe::{FileVersion, file_version};
use crate::secdesc::{self, AclProblem};
use crate::sha256::{Sha256, hex};
use crate::trust::{self, SignatureKind, TrustFailure};
use std::ffi::{CStr, c_void};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::ptr::NonNull;
use windows_sys::Win32::Foundation::{
    ERROR_HANDLE_EOF, ERROR_MORE_DATA, FreeLibrary, GetLastError, HMODULE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FindClose, FindFirstFileNameW,
    FindNextFileNameW, GetFileInformationByHandle, GetFinalPathNameByHandleW, GetLongPathNameW,
    READ_CONTROL, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
use windows_sys::Win32::System::SystemInformation::{
    GetSystemDirectoryW, GetSystemWindowsDirectoryW,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `LoadLibraryExW` flags for a verified vendor DLL: its imports resolve from System32 (or from a
/// module already loaded under the imported name), never from the vendor folder (SG1-F04).
pub const VENDOR_LOAD_FLAGS: u32 = LOAD_LIBRARY_SEARCH_SYSTEM32;

/// Largest vendor file accepted (bytes); the Ryzen Master SDK DLLs are below 1 MiB.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Longest path accepted, in UTF-16 units.
const MAX_PATH_UNITS: usize = 4096;

/// The allow-list entry of one vendor file, pinned at a security gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected<'a> {
    pub sha256: [u8; 32],
    pub version: FileVersion,
    pub signature: SignatureKind,
    /// Leaf signer certificate CN, for example `Advanced Micro Devices`.
    pub signer: &'a str,
}

/// What the allow-list says about a file's version resource (step 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionRule {
    /// The numeric file version of the `VS_FIXEDFILEINFO` equals this one.
    Exact(FileVersion),
    /// The file has no version resource (PresentMon 2.5.1, M8.1): the SHA-256 alone binds the release, and a
    /// file that carries one is refused like a wrong version.
    Absent,
}

/// The allow-list entry of one vendor file with an explicit [`VersionRule`] (the bundled PresentMon); the
/// [`Expected`] of a DLL is the `VersionRule::Exact` case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin<'a> {
    pub sha256: [u8; 32],
    pub version: VersionRule,
    pub signature: SignatureKind,
    /// Leaf signer certificate CN, for example `Intel Corporation`.
    pub signer: &'a str,
}

impl<'a> From<&Expected<'a>> for Pin<'a> {
    fn from(e: &Expected<'a>) -> Self {
        Pin {
            sha256: e.sha256,
            version: VersionRule::Exact(e.version),
            signature: e.signature,
            signer: e.signer,
        }
    }
}

/// Which names (hard links) a vendor file may have besides the requested path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Links {
    /// Exactly one name: every vendor file outside System32 (SDK folder, PawnIO, PresentMon).
    Single,
    /// AMD display-driver files in System32 (`amdadlx64.dll`, `atiadlxx.dll`): the driver package
    /// installs them as hard links to its copy in the driver store. Every other name must lie below
    /// `<System32>\DriverStore\FileRepository`, and [`HeldFile::check_acl`] checks the folders of each
    /// such name like the requested path's own (admin-only, no reparse point, held against renames).
    /// Proposed at M0b.6 for the decision of gate SG3a (PROGRESS M0b.3 open point).
    DriverStore,
}

/// Most names accepted for one file under [`Links::DriverStore`] (the System32 name plus one driver
/// store copy, measured on this machine; a few more for driver packages kept side by side).
pub const MAX_LINKS: u32 = 4;

/// Status class of a refusal, matching the stable reason codes of the sensors design (section 16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalClass {
    /// Path, reparse point, hard link, ownership or ACL problem: `UnsafeDirectoryAcl`.
    UnsafeDirectoryAcl,
    HashNotAllowListed,
    VersionNotAllowListed,
    SignatureInvalid,
    /// The VC runtime is not in System32: `VendorRuntimeMissing`.
    RuntimeMissing,
    /// The file could not be opened, read or loaded (the raw code says why).
    Os,
}

/// Why a vendor file was not loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The requested path is not an absolute, plain `X:\...` path.
    InvalidPath(&'static str),
    /// The path may reach the network (UNC, network drive) or is not a drive path: never opened (BC-74).
    NotLocal(crate::netpath::NotLocal),
    /// Opening, reading or querying the file or a folder failed.
    Os(Error),
    /// The handle's final path differs from the requested one.
    PathMismatch {
        actual: String,
    },
    /// The file or an ancestor folder is a reparse point.
    ReparsePoint {
        path: String,
    },
    /// The requested path is a directory.
    NotAFile,
    /// The file has more than one name.
    HardLinks {
        links: u32,
    },
    /// Under [`Links::DriverStore`]: another name of the file lies outside the driver store, or the
    /// names found differ in number from the link count.
    ForeignLink {
        path: String,
    },
    /// The file or an ancestor folder is not admin-only.
    UnsafeAcl {
        path: String,
        problem: AclProblem,
    },
    /// The file is larger than [`MAX_FILE_BYTES`].
    TooLarge {
        bytes: u64,
    },
    HashMismatch {
        actual: [u8; 32],
    },
    VersionMismatch {
        actual: Option<FileVersion>,
    },
    Signature(TrustFailure),
    SignerMismatch {
        actual: String,
    },
    /// `LoadLibraryExW` failed.
    Load(Error),
    /// The loaded module's file name differs from the verified path.
    ModulePathMismatch {
        actual: String,
    },
    /// A VC runtime DLL the vendor code imports is not in System32, or a module of that name is
    /// already loaded from somewhere else (`VendorRuntimeMissing`).
    RuntimeMissing {
        name: &'static str,
    },
    /// After loading, the process holds a module outside System32, WinSxS, the install folder and the
    /// verified vendor files.
    ForeignModule {
        path: String,
    },
    /// The signer window ended: a new review is due ([`SignerWindow::ends_unix_s`]).
    WindowEnded {
        ends_unix_s: i64,
    },
    /// The signer path was asked for in a SYSTEM, service or elevated process ([`signer_path_allowed`]).
    SignerPathNotAllowed,
}

impl Refusal {
    pub fn class(&self) -> RefusalClass {
        match self {
            Self::InvalidPath(_)
            | Self::NotLocal(_)
            | Self::PathMismatch { .. }
            | Self::ReparsePoint { .. }
            | Self::NotAFile
            | Self::HardLinks { .. }
            | Self::ForeignLink { .. }
            | Self::UnsafeAcl { .. }
            | Self::ModulePathMismatch { .. }
            | Self::ForeignModule { .. } => RefusalClass::UnsafeDirectoryAcl,
            Self::RuntimeMissing { .. } => RefusalClass::RuntimeMissing,
            Self::HashMismatch { .. } => RefusalClass::HashNotAllowListed,
            Self::VersionMismatch { .. } | Self::WindowEnded { .. } => {
                RefusalClass::VersionNotAllowListed
            }
            Self::SignerPathNotAllowed => RefusalClass::HashNotAllowListed,
            Self::Signature(_) | Self::SignerMismatch { .. } => RefusalClass::SignatureInvalid,
            Self::Os(_) | Self::TooLarge { .. } | Self::Load(_) => RefusalClass::Os,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(why) => write!(f, "invalid path: {why}"),
            Self::NotLocal(why) => write!(f, "{why}"),
            Self::Os(e) => write!(f, "{e}"),
            Self::PathMismatch { actual } => write!(f, "the path resolves to {actual}"),
            Self::ReparsePoint { path } => write!(f, "{path} is a reparse point"),
            Self::NotAFile => write!(f, "the path is a directory"),
            Self::HardLinks { links } => write!(f, "the file has {links} links"),
            Self::ForeignLink { path } => {
                write!(f, "the file has a name outside the driver store: {path}")
            }
            Self::UnsafeAcl { path, problem } => write!(f, "{path}: {problem}"),
            Self::TooLarge { bytes } => write!(f, "the file has {bytes} bytes"),
            Self::HashMismatch { actual } => {
                write!(f, "SHA-256 {} is not allow-listed", hex(actual))
            }
            Self::VersionMismatch { actual: Some(v) } => {
                write!(f, "version {v} is not allow-listed")
            }
            Self::VersionMismatch { actual: None } => write!(f, "no version resource"),
            Self::Signature(t) => write!(f, "signature: {t}"),
            Self::SignerMismatch { actual } => write!(f, "signer {actual:?} is not allow-listed"),
            Self::Load(e) => write!(f, "{e}"),
            Self::ModulePathMismatch { actual } => write!(f, "the module was loaded from {actual}"),
            Self::RuntimeMissing { name } => {
                write!(
                    f,
                    "{name} does not resolve to System32 (VendorRuntimeMissing)"
                )
            }
            Self::ForeignModule { path } => write!(f, "foreign module in the process: {path}"),
            Self::WindowEnded { ends_unix_s } => write!(
                f,
                "the signer and version window ended at Unix second {ends_unix_s}: a review is due"
            ),
            Self::SignerPathNotAllowed => write!(
                f,
                "acceptance by signer and version is for a non-elevated user process only: this process needs a hash pin"
            ),
        }
    }
}

impl std::error::Error for Refusal {}

type Verdict<T> = std::result::Result<T, Refusal>;

/// Checks that `path` is a plain absolute drive path (`X:\a\b.dll`) and returns its ancestor folders,
/// nearest first, ending with the volume root (`X:\`).
pub fn ancestors(path: &str) -> Verdict<Vec<String>> {
    let bytes = path.as_bytes();
    let (Some(drive), Some(b':'), Some(b'\\')) = (bytes.first(), bytes.get(1), bytes.get(2)) else {
        return Err(Refusal::InvalidPath("not an absolute X:\\ path"));
    };
    if !drive.is_ascii_alphabetic() {
        return Err(Refusal::InvalidPath("not an absolute X:\\ path"));
    }
    if path.encode_utf16().count() >= MAX_PATH_UNITS {
        return Err(Refusal::InvalidPath("too long"));
    }
    let rest = path.get(3..).unwrap_or("");
    if rest.is_empty() {
        return Err(Refusal::InvalidPath("no file name"));
    }
    for part in rest.split('\\') {
        if part.is_empty() {
            return Err(Refusal::InvalidPath("empty component"));
        }
        if part == "." || part == ".." {
            return Err(Refusal::InvalidPath("relative component"));
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err(Refusal::InvalidPath("component ends with a dot or space"));
        }
        if part
            .chars()
            .any(|c| c < ' ' || matches!(c, '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return Err(Refusal::InvalidPath("forbidden character"));
        }
    }
    let mut out = Vec::new();
    let mut cur = path;
    while let Some(i) = cur.rfind('\\') {
        let parent = if i == 2 { cur.get(..3) } else { cur.get(..i) };
        let Some(parent) = parent else { break };
        out.push(parent.to_owned());
        if i == 2 {
            break;
        }
        cur = parent;
    }
    // Last, on a syntactically plain path: a network drive is never opened (BC-74).
    crate::netpath::check(path).map_err(Refusal::NotLocal)?;
    Ok(out)
}

/// Every name of the file at `path` (`FindFirstFileNameW`), as full `X:\...` paths on the volume of
/// `path`. At most [`MAX_LINKS`] + 1 names are read; the caller's count check refuses more.
fn file_names(path: &str) -> Verdict<Vec<String>> {
    let drive = path
        .get(..2)
        .ok_or(Refusal::InvalidPath("not an absolute X:\\ path"))?;
    let path_z = wide_z(path);
    let mut buf = vec![0u16; MAX_PATH_UNITS];
    let mut len = u32::try_from(buf.len()).unwrap_or(0);
    // SAFETY: `path_z` is NUL-terminated and outlives the call; `len` holds the capacity of `buf` in
    // UTF-16 units and `buf` is writable for that many; flags 0 is the only defined value.
    let find = unsafe { FindFirstFileNameW(path_z.as_ptr(), 0, &mut len, buf.as_mut_ptr()) };
    if find == INVALID_HANDLE_VALUE {
        return Err(Refusal::Os(Error::last("FindFirstFileNameW")));
    }
    let max = usize::try_from(MAX_LINKS).unwrap_or(usize::MAX);
    let mut names = Vec::new();
    let result = loop {
        let n = usize::try_from(len).unwrap_or(usize::MAX).min(buf.len());
        let name = wide_until_nul(buf.get(..n).unwrap_or(&[]));
        names.push(format!("{drive}{name}"));
        if names.len() > max {
            break Ok(());
        }
        len = u32::try_from(buf.len()).unwrap_or(0);
        // SAFETY: `find` is the live search handle from FindFirstFileNameW; `buf` is writable for `len`
        // UTF-16 units.
        let ok = unsafe { FindNextFileNameW(find, &mut len, buf.as_mut_ptr()) };
        if ok == 0 {
            // SAFETY: no arguments; reads the calling thread's last-error value.
            let code = unsafe { GetLastError() };
            break if code == ERROR_HANDLE_EOF {
                Ok(())
            } else if code == ERROR_MORE_DATA {
                Err(Refusal::Os(Error::TooLarge {
                    api: "FindNextFileNameW",
                    needed: usize::try_from(len).unwrap_or(usize::MAX),
                }))
            } else {
                Err(Refusal::Os(Error::win32("FindNextFileNameW", code)))
            };
        }
    };
    // SAFETY: `find` came from FindFirstFileNameW and is closed exactly once.
    unsafe { FindClose(find) };
    result.map(|()| names)
}

/// Under [`Links::DriverStore`]: the names of the file other than `path`, each a plain path under
/// `store` (`<System32>\DriverStore\FileRepository`, ASCII case-insensitive); the names must include
/// `path` and number exactly `links`.
fn driver_store_names(
    path: &str,
    names: &[String],
    links: u32,
    store: &str,
) -> Verdict<Vec<String>> {
    if usize::try_from(links).ok() != Some(names.len()) || !names.iter().any(|n| same_path(n, path))
    {
        return Err(Refusal::ForeignLink {
            path: format!("{} names found for {links} links", names.len()),
        });
    }
    let mut others = Vec::new();
    for name in names.iter().filter(|n| !same_path(n, path)) {
        if !is_under(name, store) {
            return Err(Refusal::ForeignLink { path: name.clone() });
        }
        ancestors(name)?;
        others.push(name.clone());
    }
    Ok(others)
}

/// Paths compared as Windows does by default for ASCII (case-insensitive); other characters must match
/// exactly, which can only fail closed.
fn same_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The normalized DOS path of an open handle, without its `\\?\` prefix.
pub(crate) fn final_path(file: &File) -> Verdict<String> {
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
    if n == 0 {
        return Err(Refusal::Os(Error::last("GetFinalPathNameByHandleW")));
    }
    if n >= buf.len() {
        return Err(Refusal::Os(Error::TooLarge {
            api: "GetFinalPathNameByHandleW",
            needed: n,
        }));
    }
    let text = wide_until_nul(buf.get(..n).unwrap_or(&[]));
    Ok(match text.strip_prefix("\\\\?\\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_owned(),
        _ => text,
    })
}

/// True when `actual`, the [`final_path`] of a handle opened on `requested`, names `requested` itself
/// (BC-2918): the same spelling or the long form of `requested` ([`long_path`]: 8.3 short names expanded,
/// no reparse point or drive mapping resolved, so a redirect still differs), compared case-insensitively as
/// the file system does (`CompareStringOrdinal`, every character, not only ASCII).
pub(crate) fn final_names(actual: &str, requested: &str) -> bool {
    ordinal_same(actual, requested)
        || long_path(requested).is_some_and(|long| ordinal_same(actual, &long))
}

fn ordinal_same(a: &str, b: &str) -> bool {
    let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    let (Ok(la), Ok(lb)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return false;
    };
    // SAFETY: both pointers are valid for the given lengths in UTF-16 units and outlive the call.
    let r = unsafe { CompareStringOrdinal(a.as_ptr(), la, b.as_ptr(), lb, 1) };
    r == CSTR_EQUAL
}

/// The long form of the existing path `path`: its 8.3 short names expanded (`GetLongPathNameW`), nothing
/// else resolved (reparse points and drive letters stay as written). `None` when the call fails.
pub(crate) fn long_path(path: &str) -> Option<String> {
    let wide = wide_z(path);
    let mut buf = vec![0u16; MAX_PATH_UNITS];
    let len = u32::try_from(buf.len()).ok()?;
    // SAFETY: `wide` is NUL-terminated and `buf` is writable for `len` UTF-16 units; both outlive the
    // call.
    let n = unsafe { GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), len) };
    let n = usize::try_from(n).ok()?;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(wide_until_nul(buf.get(..n)?))
}

/// Tests: the 8.3 short name of the existing path `path` (`GetShortPathNameW`), equal to `path` when the
/// volume has none for it; `None` when the call fails.
#[cfg(test)]
pub(crate) fn short_path(path: &str) -> Option<String> {
    let wide = wide_z(path);
    let mut buf = vec![0u16; MAX_PATH_UNITS];
    let len = u32::try_from(buf.len()).ok()?;
    // SAFETY: `wide` is NUL-terminated and `buf` is writable for `len` UTF-16 units; both outlive the
    // call.
    let n = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(
            wide.as_ptr(),
            buf.as_mut_ptr(),
            len,
        )
    };
    let n = usize::try_from(n).ok()?;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(wide_until_nul(buf.get(..n)?))
}

/// Attributes and link count of an open handle.
pub(crate) fn file_info(file: &File) -> Verdict<(u32, u32)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `info` is a valid out structure; the handle is live for the call.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(Refusal::Os(Error::last("GetFileInformationByHandle")));
    }
    Ok((info.dwFileAttributes, info.nNumberOfLinks))
}

/// Checks one handle (file or folder): final path, no reparse point, admin-only descriptor (with the one
/// standard entry its place may carry, [`secdesc::FolderPlace`]).
fn check_object(file: &File, expected_path: &str, place: secdesc::FolderPlace) -> Verdict<u32> {
    let actual = final_path(file)?;
    if !same_path(&actual, expected_path) {
        return Err(Refusal::PathMismatch { actual });
    }
    let (attributes, links) = file_info(file)?;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Refusal::ReparsePoint {
            path: expected_path.to_owned(),
        });
    }
    let sd = secdesc::read(file.as_handle()).map_err(Refusal::Os)?;
    let parsed = secdesc::parse(&sd).ok_or(Refusal::UnsafeAcl {
        path: expected_path.to_owned(),
        problem: AclProblem::Malformed,
    })?;
    secdesc::admin_only_at(&parsed, place).map_err(|problem| Refusal::UnsafeAcl {
        path: expected_path.to_owned(),
        problem,
    })?;
    Ok(links)
}

/// Opens a folder for the ancestor check: read-control only, without following a reparse point, and
/// without sharing delete, so that it cannot be renamed or removed while held.
pub fn open_folder(path: &str) -> Verdict<File> {
    crate::netpath::check(path).map_err(Refusal::NotLocal)?;
    let folder = OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| Refusal::Os(io_error("CreateFileW", &e)))?;
    let (attributes, _) = file_info(&folder)?;
    if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(Refusal::InvalidPath("an ancestor is not a folder"));
    }
    Ok(folder)
}

/// Checks a folder on its own (final path, reparse point, admin-only); used for the ancestors. A volume root and
/// `%ProgramData%` itself may carry their one standard entry ([`folder_place`]).
pub fn check_folder(folder: &File, path: &str) -> Verdict<()> {
    check_object(folder, path, folder_place(path)).map(|_| ())
}

/// The place of an ancestor folder: a volume root (`X:\`), `%ProgramData%` itself (the default location on the
/// Windows volume, `<drive>:\ProgramData`, compared without case; a relocated `%ProgramData%` gets no exception,
/// and the environment is never read), or any other folder.
pub fn folder_place(path: &str) -> secdesc::FolderPlace {
    if path.len() == 3 {
        return secdesc::FolderPlace::VolumeRoot;
    }
    let program_data = os_folder(false)
        .ok()
        .and_then(|windows| windows.get(..3).map(|drive| format!("{drive}ProgramData")));
    match program_data {
        Some(p) if same_path(path, &p) => secdesc::FolderPlace::ProgramData,
        _ => secdesc::FolderPlace::Plain,
    }
}

pub(crate) fn io_error(api: &'static str, e: &std::io::Error) -> Error {
    Error::win32(
        api,
        e.raw_os_error()
            .and_then(|c| u32::try_from(c).ok())
            .unwrap_or(0),
    )
}

/// A vendor file opened for verification. While it lives, no process can open the file for writing or
/// deletion, and (after [`HeldFile::check_acl`]) no ancestor folder can be renamed or deleted.
#[derive(Debug)]
pub struct HeldFile {
    file: File,
    path: String,
    path_z: Vec<u16>,
    /// The file's other names ([`Links::DriverStore`] only), checked in [`HeldFile::check_acl`].
    other_names: Vec<String>,
    folders: Vec<File>,
}

impl HeldFile {
    /// Steps 1 and 2: opens `path` (absolute, as on the allow-list) and checks the final path, reparse
    /// point and link count (exactly one name).
    pub fn open(path: &str) -> Verdict<Self> {
        Self::open_with(path, Links::Single)
    }

    /// Steps 1 and 2 with the given link rule.
    pub fn open_with(path: &str, rule: Links) -> Verdict<Self> {
        ancestors(path)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| Refusal::Os(io_error("CreateFileW", &e)))?;
        let actual = final_path(&file)?;
        if !same_path(&actual, path) {
            return Err(Refusal::PathMismatch { actual });
        }
        let (attributes, links) = file_info(&file)?;
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Refusal::ReparsePoint {
                path: path.to_owned(),
            });
        }
        if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(Refusal::NotAFile);
        }
        let other_names = match rule {
            Links::Single if links == 1 => Vec::new(),
            Links::DriverStore if (1..=MAX_LINKS).contains(&links) => {
                // The held handle shares neither write nor delete: while it is open, the file's bytes cannot
                // change through any name and the requested name cannot be renamed or deleted. Other names CAN
                // still be added, renamed or deleted (measured on NTFS, build 26200; SG3A-F05), so this list is
                // the names at enumeration time: a name added later is not checked, but it cannot change what
                // is loaded; one added before the open makes the count differ, which is refused (fail closed).
                let names = file_names(path)?;
                let store = format!("{}\\DriverStore\\FileRepository", os_folder(true)?);
                driver_store_names(path, &names, links, &store)?
            }
            _ => return Err(Refusal::HardLinks { links }),
        };
        Ok(Self {
            file,
            path: path.to_owned(),
            path_z: wide_z(path),
            other_names,
            folders: Vec::new(),
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Step 3: the file and every ancestor folder are admin-only; the folder handles are kept. Under
    /// [`Links::DriverStore`], the ancestor folders of every other name of the file too.
    pub fn check_acl(&mut self) -> Verdict<()> {
        check_object(&self.file, &self.path, secdesc::FolderPlace::Plain)?;
        let mut folders = ancestors(&self.path)?;
        for name in &self.other_names {
            for folder in ancestors(name)? {
                if !folders.iter().any(|f| same_path(f, &folder)) {
                    folders.push(folder);
                }
            }
        }
        for folder_path in folders {
            let folder = open_folder(&folder_path)?;
            check_folder(&folder, &folder_path)?;
            self.folders.push(folder);
        }
        Ok(())
    }

    /// The file's other names accepted under [`Links::DriverStore`] (empty under [`Links::Single`]).
    pub fn other_names(&self) -> &[String] {
        &self.other_names
    }

    /// Reads the whole file through the held handle (at most [`MAX_FILE_BYTES`]).
    pub fn read_all(&mut self) -> Verdict<Vec<u8>> {
        let len = self
            .file
            .metadata()
            .map_err(|e| Refusal::Os(io_error("GetFileInformationByHandle", &e)))?
            .len();
        if len > MAX_FILE_BYTES {
            return Err(Refusal::TooLarge { bytes: len });
        }
        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|e| Refusal::Os(io_error("SetFilePointerEx", &e)))?;
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        (&self.file)
            .take(MAX_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| Refusal::Os(io_error("ReadFile", &e)))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(Refusal::TooLarge {
                bytes: bytes.len() as u64,
            });
        }
        Ok(bytes)
    }

    /// Step 5: the signature verifies offline and the leaf signer is `signer`.
    pub fn check_signature(&self, kind: SignatureKind, signer: &str) -> Verdict<()> {
        let actual =
            trust::verify(&self.path_z, self.file.as_handle(), kind).map_err(Refusal::Signature)?;
        if actual != signer {
            return Err(Refusal::SignerMismatch { actual });
        }
        Ok(())
    }

    /// Step 6 for an executable (security-architecture.md section 3): runs `start` with the verified path
    /// while the file and folder handles are still held, so that the file cannot be replaced, renamed or
    /// written between the checks and the process creation (`CreateProcessW` with `lpApplicationName` =
    /// this path). The handles are closed when `start` returns. Private (R26c-F01): only a [`VerifiedFile`]
    /// can be started, through [`VerifiedFile::while_held`].
    fn while_held<R>(self, start: impl FnOnce(&str) -> R) -> R {
        start(&self.path)
    }

    /// Steps 6 and 7 for a file that passed steps 1 to 5 ([`VerifiedFile::load`], the only caller).
    fn load_verified(self) -> Verdict<VendorModule> {
        // Item 414: no vendor load can stop the thread on a loader dialog, whatever process loads it (Perfy's
        // binaries turned the dialogs off first in `main()`; a test process has not).
        crate::errormode::turn_off_dialogs();
        // SAFETY: `path_z` is a NUL-terminated absolute path that outlives the call; the reserved file
        // handle is null; the flag restricts dependency resolution to System32 (and modules already
        // loaded under the imported name), never the DLL's own folder (SG1-F04). Loading runs the
        // DLL's initialisation code: that is the point of the preceding checks.
        let module = unsafe {
            LoadLibraryExW(
                self.path_z.as_ptr(),
                std::ptr::null_mut(),
                VENDOR_LOAD_FLAGS,
            )
        };
        let Some(module) = NonNull::new(module) else {
            return Err(Refusal::Load(Error::last("LoadLibraryExW")));
        };
        let mut loaded = VendorModule {
            module,
            path: self.path.clone(),
            registered: false,
        };
        let actual = loaded.file_name()?;
        if !same_path(&actual, &self.path) {
            return Err(Refusal::ModulePathMismatch { actual });
        }
        let allowed = self.other_names.is_empty()
            || crate::process::token_dump().is_ok_and(|t| signer_path_allowed(&t.user, t.elevated));
        loaded.register(store_folders(&self.other_names, allowed));
        Ok(loaded)
    }
}

/// A vendor file that passed steps 1 to 5: what [`verify`], [`verify_with`], [`verify_pinned`], [`verify_window`]
/// and [`verify_range`] return. Only such a file can be loaded, and so recorded in the process-wide list of loaded
/// verified files that every module audit accepts (R26b-F01): a [`HeldFile`] that skipped steps 3 to 5 has no
/// `load`.
///
/// Each `compile_fail` snippet below compiles once its restriction is lifted (checked for `while_held`); rustdoc
/// checks the error codes only on a nightly toolchain, so on the pinned stable one they document the reason.
///
/// ```compile_fail,E0599
/// // An opened but unverified file cannot be loaded (no method `load`).
/// let held = perfy_win::vendor::HeldFile::open(r"C:\Windows\System32\version.dll").unwrap();
/// let _module = held.load();
/// ```
///
/// ```compile_fail,E0603
/// // Nor wrapped into a verified file outside this module (the constructor is private, R26c-F02).
/// let held = perfy_win::vendor::HeldFile::open(r"C:\Windows\System32\version.dll").unwrap();
/// let _verified = perfy_win::vendor::VerifiedFile(held);
/// ```
///
/// ```compile_fail,E0624
/// // Nor started without steps 3 to 5 (`HeldFile::while_held` is private, R26c-F01).
/// let held = perfy_win::vendor::HeldFile::open(r"C:\Windows\System32\cmd.exe").unwrap();
/// held.while_held(|path| path.len());
/// ```
///
/// ```no_run
/// // A verified one can.
/// # fn f(expected: &perfy_win::vendor::Expected<'_>) -> Result<(), perfy_win::vendor::Refusal> {
/// let module = perfy_win::vendor::verify(r"C:\Vendor\vendor.dll", expected)?.load()?;
/// # drop(module);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct VerifiedFile(HeldFile);

impl VerifiedFile {
    /// The verified path.
    pub fn path(&self) -> &str {
        self.0.path()
    }

    /// The file's other names accepted under [`Links::DriverStore`] (empty under [`Links::Single`]).
    pub fn other_names(&self) -> &[String] {
        self.0.other_names()
    }

    /// Step 6 for an executable: [`HeldFile::while_held`] of the verified file.
    pub fn while_held<R>(self, start: impl FnOnce(&str) -> R) -> R {
        self.0.while_held(start)
    }

    /// Steps 6 and 7: loads the file by its full path while every handle is held, then checks the module's file
    /// name, and records the file (with the driver-store folders of its other names) in the process-wide list that
    /// every module audit accepts while the returned module lives. The handles are closed when this returns.
    pub fn load(self) -> Verdict<VendorModule> {
        self.0.load_verified()
    }
}

/// Step 4: the hash and the numeric file version of `bytes` are the allow-listed ones.
pub fn check_contents(bytes: &[u8], expected: &Expected<'_>) -> Verdict<()> {
    check_pinned_contents(bytes, &Pin::from(expected))
}

/// Step 4 under a [`Pin`]: the hash is the pinned one, and the version resource follows the pin's
/// [`VersionRule`] (an exact numeric file version, or none at all).
pub fn check_pinned_contents(bytes: &[u8], pin: &Pin<'_>) -> Verdict<()> {
    let mut h = Sha256::new();
    h.update(bytes);
    let actual = h.finish();
    if actual != pin.sha256 {
        return Err(Refusal::HashMismatch { actual });
    }
    let version = file_version(bytes);
    let allowed = match pin.version {
        VersionRule::Exact(v) => version == Some(v),
        VersionRule::Absent => version.is_none(),
    };
    if !allowed {
        return Err(Refusal::VersionMismatch { actual: version });
    }
    Ok(())
}

/// Verifies `path` against `expected` without loading it (steps 1 to 5 of the module documentation)
/// and returns the held file: the pin check of `rm_probe --check-pins` (SG1A-F02) and the first part of
/// [`load`].
pub fn verify(path: &str, expected: &Expected<'_>) -> Verdict<VerifiedFile> {
    verify_with(path, expected, Links::Single)
}

/// [`verify`] with the given link rule ([`Links::DriverStore`] for the AMD display-driver files).
pub fn verify_with(path: &str, expected: &Expected<'_>, rule: Links) -> Verdict<VerifiedFile> {
    let mut held = HeldFile::open_with(path, rule)?;
    held.check_acl()?;
    let bytes = held.read_all()?;
    check_contents(&bytes, expected)?;
    held.check_signature(expected.signature, expected.signer)?;
    Ok(VerifiedFile(held))
}

/// Steps 1 to 5 under a [`Pin`] (single link): the check before a vendor executable is started
/// ([`VerifiedFile::while_held`]).
pub fn verify_pinned(path: &str, pin: &Pin<'_>) -> Verdict<VerifiedFile> {
    let mut held = HeldFile::open(path)?;
    held.check_acl()?;
    let bytes = held.read_all()?;
    check_pinned_contents(&bytes, pin)?;
    held.check_signature(pin.signature, pin.signer)?;
    Ok(VerifiedFile(held))
}

/// Verifies `path` against `expected` and loads it (steps 1 to 7 of the module documentation).
pub fn load(path: &str, expected: &Expected<'_>) -> Verdict<VendorModule> {
    verify(path, expected)?.load()
}

/// The acceptance of a driver-shipped runtime by its signer and a version window instead of a hash pin
/// (SG3a decision D1, option B): for the AMD display-driver runtimes that the reader's agent loads, which every
/// driver update replaces. Hash pins stay mandatory for every vendor file of a SYSTEM or service process
/// ([`verify`], [`load_all`]): [`verify_window`] refuses those processes ([`signer_path_allowed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignerWindow<'a> {
    pub signature: SignatureKind,
    /// Leaf signer certificate CN.
    pub signer: &'a str,
    /// FileVersion major and minor of the audited branch: another branch needs a review.
    pub branch: [u16; 2],
    /// The oldest audited build: an older one is refused (no downgrade to a build with a known defect).
    pub min: FileVersion,
    /// UTC Unix seconds after which the window accepts nothing (at most 12 months after the audit).
    pub ends_unix_s: i64,
    /// SHA-256 of the audited builds: markers only; another hash in the window is accepted as unaudited.
    pub audited: &'a [[u8; 32]],
}

/// What a file accepted by a [`SignerWindow`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Build {
    /// Its hash is one of the audited markers; `version` is its numeric FileVersion (a window may keep the markers
    /// of several audited builds).
    Audited { version: FileVersion },
    /// Another build within the window (same branch, at least the minimum), whose hash is none of the audited
    /// markers: accepted (the signer is checked by `verify_window`), not audited yet.
    Unaudited {
        version: FileVersion,
        sha256: [u8; 32],
    },
}

/// The version window and markers check of `bytes` at UTC Unix second `now` (step 4 under a signer window).
pub fn check_window(bytes: &[u8], window: &SignerWindow<'_>, now: i64) -> Verdict<Build> {
    if now > window.ends_unix_s {
        return Err(Refusal::WindowEnded {
            ends_unix_s: window.ends_unix_s,
        });
    }
    let version = file_version(bytes);
    let Some(v) = version else {
        return Err(Refusal::VersionMismatch { actual: None });
    };
    let [major, minor, _, _] = v.0;
    if [major, minor] != window.branch || v < window.min {
        return Err(Refusal::VersionMismatch { actual: version });
    }
    let mut h = Sha256::new();
    h.update(bytes);
    let sha256 = h.finish();
    if window.audited.contains(&sha256) {
        Ok(Build::Audited { version: v })
    } else {
        Ok(Build::Unaudited { version: v, sha256 })
    }
}

/// Whether a process whose token user is `user_sid` and is `elevated` may accept a file by signer and version:
/// only a user account (`S-1-5-21-...`, `S-1-12-1-...`) without an elevated token, never SYSTEM, a service
/// account, LocalService or NetworkService (SG3a D1: hash pins stay mandatory for privileged vendor code).
pub fn signer_path_allowed(user_sid: &str, elevated: bool) -> bool {
    !elevated && (user_sid.starts_with("S-1-5-21-") || user_sid.starts_with("S-1-12-1-"))
}

fn verify_window_held(
    path: &str,
    window: &SignerWindow<'_>,
    rule: Links,
    now: i64,
) -> Verdict<(VerifiedFile, Build)> {
    let mut held = HeldFile::open_with(path, rule)?;
    held.check_acl()?;
    let bytes = held.read_all()?;
    let build = check_window(&bytes, window, now)?;
    held.check_signature(window.signature, window.signer)?;
    Ok((VerifiedFile(held), build))
}

/// [`verify_with`] under a signer window instead of a hash pin, at UTC Unix second `now`: steps 1 to 3 and 5
/// unchanged (link rule, admin-only folders, held handle, signer), step 4 replaced by [`check_window`]. Refused
/// in a process that may not use the signer path ([`signer_path_allowed`]).
pub fn verify_window(
    path: &str,
    window: &SignerWindow<'_>,
    rule: Links,
    now: i64,
) -> Verdict<(VerifiedFile, Build)> {
    let token = crate::process::token_dump().map_err(Refusal::Os)?;
    if !signer_path_allowed(&token.user, token.elevated) {
        return Err(Refusal::SignerPathNotAllowed);
    }
    verify_window_held(path, window, rule, now)
}

/// Steps 1 to 4 of [`verify_window`], without the signature step and without keeping the file: what the
/// collector's `doctor` reports (the build and whether it is audited). It never checks the signer, so its result
/// says nothing about the signature (the agent's [`verify_window`] checks it before loading); nothing can be
/// loaded from the result (SG3AR-F05).
pub fn assess_window(
    path: &str,
    window: &SignerWindow<'_>,
    rule: Links,
    now: i64,
) -> Verdict<Build> {
    let mut held = HeldFile::open_with(path, rule)?;
    held.check_acl()?;
    let bytes = held.read_all()?;
    check_window(&bytes, window, now)
}

/// The acceptance of a driver-shipped runtime by its signer and a numeric file version range, with no hash at all
/// (C-D4, DEC-122): for the user-level vendor libraries the reader's agent loads (NVIDIA `nvml.dll`), which every
/// driver update replaces and whose builds Perfy cannot audit one by one. Steps 1 to 3 and 5 of the module
/// documentation are unchanged; step 4 checks the version against `[min, below)` and the end date. Like
/// [`SignerWindow`], refused in a SYSTEM, service or elevated process ([`signer_path_allowed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignerRange<'a> {
    pub signature: SignatureKind,
    /// Leaf signer certificate CN.
    pub signer: &'a str,
    /// The oldest build accepted (no downgrade below the reviewed driver generation).
    pub min: FileVersion,
    /// The first build no longer accepted: a new driver generation needs a review.
    pub below: FileVersion,
    /// UTC Unix seconds after which the range accepts nothing (at most 12 months after the review).
    pub ends_unix_s: i64,
}

/// The version range check of `bytes` at UTC Unix second `now` (step 4 under a signer range); returns the version.
pub fn check_range(bytes: &[u8], range: &SignerRange<'_>, now: i64) -> Verdict<FileVersion> {
    if now > range.ends_unix_s {
        return Err(Refusal::WindowEnded {
            ends_unix_s: range.ends_unix_s,
        });
    }
    let version = file_version(bytes);
    match version {
        Some(v) if v >= range.min && v < range.below => Ok(v),
        _ => Err(Refusal::VersionMismatch { actual: version }),
    }
}

/// [`verify_with`] under a signer range instead of a hash pin, at UTC Unix second `now`: steps 1 to 3 and 5
/// unchanged (link rule, admin-only folders, held handle, signer), step 4 replaced by [`check_range`]. Refused in a
/// process that may not use the signer path ([`signer_path_allowed`]).
pub fn verify_range(
    path: &str,
    range: &SignerRange<'_>,
    rule: Links,
    now: i64,
) -> Verdict<(VerifiedFile, FileVersion)> {
    let token = crate::process::token_dump().map_err(Refusal::Os)?;
    if !signer_path_allowed(&token.user, token.elevated) {
        return Err(Refusal::SignerPathNotAllowed);
    }
    let mut held = HeldFile::open_with(path, rule)?;
    held.check_acl()?;
    let bytes = held.read_all()?;
    let version = check_range(&bytes, range, now)?;
    held.check_signature(range.signature, range.signer)?;
    Ok((VerifiedFile(held), version))
}

/// Prefix of the file name of a first-party fake vendor DLL that [`load_test_dll`] accepts.
#[cfg(feature = "test-dll")]
pub const TEST_DLL_PREFIX: &str = "perfy_fake_";

/// TEST BUILDS ONLY (feature `test-dll`, enabled solely by dev-dependencies; `cargo xtask graph` fails if a shipped
/// binary's tree enables it): loads a first-party fake vendor DLL built from this workspace, by full path, WITHOUT
/// steps 1 to 5. The fakes live under the user-writable `target\` folder, which the ACL step refuses by design, and
/// carry no signature. Only an absolute local path whose file name starts with [`TEST_DLL_PREFIX`] is accepted;
/// steps 6 and 7 (load by full path with the System32 search flag, module path check) still apply.
#[cfg(feature = "test-dll")]
pub fn load_test_dll(path: &str) -> Verdict<VendorModule> {
    ancestors(path)?;
    let leaf = path.rsplit('\\').next().unwrap_or_default();
    if !leaf.to_ascii_lowercase().starts_with(TEST_DLL_PREFIX) {
        return Err(Refusal::InvalidPath("not a first-party fake vendor DLL"));
    }
    let path_z = wide_z(path);
    // Item 414: as step 6 of a verified file, no loader dialog.
    crate::errormode::turn_off_dialogs();
    // SAFETY: `path_z` is a NUL-terminated absolute path that outlives the call; the reserved file handle is null;
    // the flag restricts dependency resolution to System32. The file is a first-party test fake (std only).
    let module =
        unsafe { LoadLibraryExW(path_z.as_ptr(), std::ptr::null_mut(), VENDOR_LOAD_FLAGS) };
    let Some(module) = NonNull::new(module) else {
        return Err(Refusal::Load(Error::last("LoadLibraryExW")));
    };
    let mut loaded = VendorModule {
        module,
        path: path.to_owned(),
        registered: false,
    };
    let actual = loaded.file_name()?;
    if !same_path(&actual, path) {
        return Err(Refusal::ModulePathMismatch { actual });
    }
    loaded.register(Vec::new());
    Ok(loaded)
}

/// UTC Unix seconds now (for [`verify_window`]); a clock before 1970 gives 0.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The VC runtime DLLs vendor code imports (`Device.dll`: `MSVCP140.dll`, `VCRUNTIME140_1.dll`).
pub const VC_RUNTIME: [&str; 3] = ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"];

/// A folder from `GetSystemDirectoryW` or `GetWindowsDirectoryW`, without a trailing backslash.
fn os_folder(system: bool) -> Verdict<String> {
    let mut buf = vec![0u16; MAX_PATH_UNITS];
    let len = u32::try_from(buf.len()).unwrap_or(0);
    let n = if system {
        // SAFETY: `buf` is writable for `len` UTF-16 units and outlives the call.
        unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), len) }
    } else {
        // SAFETY: `buf` is writable for `len` UTF-16 units and outlives the call.
        unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), len) }
    };
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    if n == 0 || n >= buf.len() {
        return Err(Refusal::Os(Error::last("GetSystemDirectoryW")));
    }
    Ok(wide_until_nul(buf.get(..n).unwrap_or(&[]))
        .trim_end_matches('\\')
        .to_owned())
}

/// The System32 folder (`GetSystemDirectoryW`), without a trailing backslash: where the ADLX and ADL
/// runtimes are loaded from (never a configured folder).
pub fn system32() -> Verdict<String> {
    os_folder(true)
}

/// True when `path` lies directly in `folder`, not in a subfolder (ASCII case-insensitive).
fn is_directly_in(path: &str, folder: &str) -> bool {
    is_under(path, folder)
        && path
            .get(folder.len().saturating_add(1)..)
            .is_some_and(|leaf| !leaf.is_empty() && !leaf.contains('\\'))
}

/// True when `path` lies directly or deeper under `folder` (ASCII case-insensitive).
fn is_under(path: &str, folder: &str) -> bool {
    path.len() > folder.len()
        && path.is_char_boundary(folder.len())
        && path
            .get(..folder.len())
            .is_some_and(|p| same_path(p, folder))
        && path
            .get(folder.len()..)
            .is_some_and(|r| r.starts_with('\\'))
}

/// The full path of a loaded module, without a `\\?\` prefix.
fn module_path(module: HMODULE) -> Verdict<String> {
    let mut buf = vec![0u16; MAX_PATH_UNITS];
    let len = u32::try_from(buf.len()).unwrap_or(0);
    // SAFETY: `buf` is writable for `len` UTF-16 units; `module` is a module handle of this process
    // (from LoadLibraryExW or K32EnumProcessModules) that stays loaded for the call.
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), len) };
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    if n == 0 || n >= buf.len() {
        return Err(Refusal::Load(Error::last("GetModuleFileNameW")));
    }
    let text = wide_until_nul(buf.get(..n).unwrap_or(&[]));
    Ok(text
        .strip_prefix("\\\\?\\")
        .map_or(text.clone(), str::to_owned))
}

/// Loads each VC runtime DLL of `names` by name from System32 and checks that the module in the process
/// is System32's (a module of the same name loaded earlier from elsewhere would satisfy the vendor
/// DLL's imports instead): `RuntimeMissing` otherwise. The modules stay loaded for the process lifetime,
/// so that the vendor DLLs' imports of these names resolve to them.
pub fn preload_vc_runtime(names: &[&'static str]) -> Verdict<()> {
    let system32 = os_folder(true)?;
    for &name in names {
        let wide = wide_z(name);
        // SAFETY: `wide` is a NUL-terminated file name that outlives the call; the reserved handle is
        // null; the flag limits the search to System32 (a module of that name already loaded is
        // returned instead, which the path check below refuses unless it is System32's).
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(Refusal::RuntimeMissing { name });
        }
        let path = module_path(module)?;
        let expected = format!("{system32}\\{name}");
        if !same_path(&path, &expected) {
            return Err(Refusal::RuntimeMissing { name });
        }
    }
    Ok(())
}

/// The full paths of every module loaded in this process.
pub fn loaded_modules() -> Verdict<Vec<String>> {
    let mut handles: Vec<HMODULE> = vec![std::ptr::null_mut(); 1024];
    for _ in 0..4 {
        let bytes = u32::try_from(handles.len().saturating_mul(size_of::<HMODULE>())).unwrap_or(0);
        let mut needed = 0u32;
        // SAFETY: no arguments; returns the pseudo-handle of this process, which needs no closing.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: `handles` is writable for `bytes` bytes; `needed` is a valid out pointer; `process`
        // is the current process.
        let ok =
            unsafe { K32EnumProcessModules(process, handles.as_mut_ptr(), bytes, &mut needed) };
        if ok == 0 {
            return Err(Refusal::Os(Error::last("K32EnumProcessModules")));
        }
        let count = usize::try_from(needed)
            .unwrap_or(usize::MAX)
            .checked_div(size_of::<HMODULE>())
            .unwrap_or(usize::MAX);
        if count <= handles.len() {
            handles.truncate(count);
            return handles.iter().map(|&m| module_path(m)).collect();
        }
        if count > 65_536 {
            return Err(Refusal::Os(Error::TooLarge {
                api: "K32EnumProcessModules",
                needed: count,
            }));
        }
        handles = vec![std::ptr::null_mut(); count.saturating_add(64)];
    }
    Err(Refusal::Os(Error::TooLarge {
        api: "K32EnumProcessModules",
        needed: handles.len(),
    }))
}

/// The first of `modules` outside the allow-list: directly in `system32` (no subfolder), under
/// `winsxs`, directly in `install_dir`, one of the `verified` files (exact paths), or directly in one of the
/// `store_folders` (the driver-store folders of verified files, R26-F02).
fn first_foreign<'a>(
    modules: &'a [String],
    system32: &str,
    winsxs: &str,
    install_dir: &str,
    verified: &[&str],
    store_folders: &[&str],
) -> Option<&'a String> {
    let install = install_dir.trim_end_matches('\\');
    modules.iter().find(|path| {
        !(is_directly_in(path, system32)
            || is_under(path, winsxs)
            || (!install.is_empty() && is_directly_in(path, install))
            || verified.iter().any(|v| same_path(path, v))
            || store_folders.iter().any(|f| is_directly_in(path, f)))
    })
}

/// The driver-store folders a loaded file adds to the module audits: the folders of its other names, only in a
/// process that may use the signer path (`allowed`, [`signer_path_allowed`]: a non-elevated user process, the
/// agent). A SYSTEM, service or elevated process records none, so a future privileged caller of the driver-store
/// link rule cannot widen its audits without a decision of its own (R26b-F03).
fn store_folders(other_names: &[String], allowed: bool) -> Vec<String> {
    if !allowed {
        return Vec::new();
    }
    other_names
        .iter()
        .filter_map(|n| n.rsplit_once('\\').map(|(folder, _)| folder.to_owned()))
        .collect()
}

/// A verified vendor file loaded in this process ([`VerifiedFile::load`]): its path and the folders of its other
/// names, which lie under `System32\DriverStore\FileRepository` and were checked admin-only at verification
/// ([`Links::DriverStore`]; none for a single-name file).
#[derive(Clone, Debug, PartialEq, Eq)]
struct LoadedVendorFile {
    path: String,
    store_folders: Vec<String>,
}

/// Every verified vendor file loaded in this process, while its [`VendorModule`] lives (R26-F01): the module audit
/// is process-wide, so every caller's audit accepts the files any caller verified and loaded (the agent's AMD and
/// NVIDIA sources share one process).
static LOADED: std::sync::Mutex<Vec<LoadedVendorFile>> = std::sync::Mutex::new(Vec::new());

fn loaded_files() -> Vec<LoadedVendorFile> {
    LOADED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// The paths of the verified vendor files loaded in this process now (diagnostics and tests).
pub fn loaded_vendor_files() -> Vec<String> {
    loaded_files().into_iter().map(|f| f.path).collect()
}

/// Step 7, process-wide: every module loaded in this process lies directly in System32 (SG1A-F04: not
/// in a subfolder), under WinSxS, directly in `install_dir`, or is a verified vendor file: one of `verified`, or
/// any file this process verified and still holds loaded ([`VerifiedFile::load`], R26-F01); or it lies directly in the
/// driver-store folder of such a file (the folder of one of its other names, enumerated and checked admin-only at
/// verification; no other driver-store folder, R26-F02 option a). The first other module is refused. Returns the
/// module list on success, for the record.
pub fn audit_modules(install_dir: &str, verified: &[&str]) -> Verdict<Vec<String>> {
    let system32 = os_folder(true)?;
    let winsxs = format!("{}\\WinSxS", os_folder(false)?);
    let modules = loaded_modules()?;
    let loaded = loaded_files();
    let mut all: Vec<&str> = verified.to_vec();
    all.extend(loaded.iter().map(|f| f.path.as_str()));
    let folders: Vec<&str> = loaded
        .iter()
        .flat_map(|f| f.store_folders.iter().map(String::as_str))
        .collect();
    if let Some(path) = first_foreign(&modules, &system32, &winsxs, install_dir, &all, &folders) {
        return Err(Refusal::ForeignModule { path: path.clone() });
    }
    Ok(modules)
}

/// Whether a module of this path is loaded in this process (after a foreign-module refusal: whether unloading the
/// vendor code removed it, R26-F02).
pub fn is_module_loaded(path: &str) -> Verdict<bool> {
    Ok(loaded_modules()?.iter().any(|m| same_path(m, path)))
}

/// Loads a set of vendor DLLs, dependencies first: the VC runtime from System32, then each file
/// through [`load`], then the module audit. On any refusal the modules loaded so far are freed.
pub fn load_all(files: &[(&str, &Expected<'_>)], install_dir: &str) -> Verdict<Vec<VendorModule>> {
    preload_vc_runtime(&VC_RUNTIME)?;
    let mut modules = Vec::with_capacity(files.len());
    for (path, expected) in files {
        modules.push(load(path, expected)?);
    }
    let verified: Vec<&str> = files.iter().map(|(p, _)| *p).collect();
    let _ = audit_modules(install_dir, &verified)?;
    Ok(modules)
}

/// A verified, loaded vendor DLL; dropping it calls `FreeLibrary`, so keep it alive for as long as any
/// pointer obtained from it is used.
#[derive(Debug)]
pub struct VendorModule {
    module: NonNull<c_void>,
    path: String,
    /// Recorded in the process-wide list of loaded verified files (removed on drop).
    registered: bool,
}

impl VendorModule {
    /// Records the module in the process-wide list that every module audit accepts.
    fn register(&mut self, store_folders: Vec<String>) {
        LOADED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(LoadedVendorFile {
                path: self.path.clone(),
                store_folders,
            });
        self.registered = true;
    }

    fn handle(&self) -> HMODULE {
        self.module.as_ptr()
    }

    /// The verified path the module was loaded from.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// `GetModuleFileNameW` of the module, without a `\\?\` prefix.
    fn file_name(&self) -> Verdict<String> {
        module_path(self.handle())
    }

    /// The address of the export `name`, or `None` if the module has no such export. Calling it
    /// requires the caller to know its exact signature (vendor FFI, in `perfy-broker`,
    /// `perfy-gpu-amd` or `perfy-gpu-nvidia`).
    pub fn proc_address(&self, name: &CStr) -> Option<NonNull<c_void>> {
        // SAFETY: the module handle is live (owned by self) and `name` is a NUL-terminated string.
        let f = unsafe { GetProcAddress(self.handle(), name.as_ptr().cast()) };
        f.and_then(|f| NonNull::new(f as *mut c_void))
    }
}

impl Drop for VendorModule {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful LoadLibraryExW and is freed exactly once.
        unsafe { FreeLibrary(self.handle()) };
        if self.registered {
            let mut list = LOADED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(at) = list.iter().position(|f| same_path(&f.path, &self.path)) {
                list.remove(at);
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use crate::sha256::sha256;
    use perfy_testkit::TestDir;
    use std::path::{Path, PathBuf};

    const ERROR_SHARING_VIOLATION: i32 = 32;
    const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;
    const TRUST_E_BAD_DIGEST: u32 = 0x8009_6010;
    /// Leaf signer of the catalog that lists the System32 DLLs of Windows 11.
    const WINDOWS_SIGNER: &str = "Microsoft Windows";

    fn system32(name: &str) -> String {
        let root = std::env::var("SystemRoot").unwrap();
        format!("{root}\\System32\\{name}")
    }

    /// The allow-list entry a gate would pin for `path`, from independent reads of the file.
    fn expected_for(
        path: &str,
        signature: SignatureKind,
        signer: &'static str,
    ) -> Expected<'static> {
        let bytes = std::fs::read(path).unwrap();
        Expected {
            sha256: sha256(&bytes),
            version: file_version(&bytes).unwrap(),
            signature,
            signer,
        }
    }

    /// A test folder by its final (long, case-correct) path, as an allow-list would name it.
    fn plant_dir(label: &str) -> (TestDir, PathBuf) {
        let dir = TestDir::new(label);
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        let text = canonical.to_str().unwrap();
        let plain = PathBuf::from(text.strip_prefix("\\\\?\\").unwrap_or(text));
        (dir, plain)
    }

    fn plant(dir: &Path, name: &str, from: &str) -> String {
        let to = dir.join(name);
        std::fs::copy(from, &to).unwrap();
        to.to_str().unwrap().to_owned()
    }

    /// System32's VC runtime: embedded signature, a single link, admin-only folders, and present
    /// wherever these tests run (the test executable imports it from System32). Returns the path and
    /// its leaf signer as `WinVerifyTrust` reports it.
    fn vcruntime() -> (String, &'static str) {
        let path = system32("vcruntime140.dll");
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let signer =
            trust::verify(&wide_z(&path), file.as_handle(), SignatureKind::Embedded).unwrap();
        assert!(signer.starts_with("Microsoft"), "{signer}");
        (path, Box::leak(signer.into_boxed_str()))
    }

    /// A signer window around System32's VC runtime (embedded signature, single name, admin-only folders).
    fn vc_window(audited: &'static [[u8; 32]]) -> (String, SignerWindow<'static>, FileVersion) {
        let (path, signer) = vcruntime();
        let version = file_version(&std::fs::read(&path).unwrap()).unwrap();
        let [major, minor, _, _] = version.0;
        let window = SignerWindow {
            signature: SignatureKind::Embedded,
            signer,
            branch: [major, minor],
            min: version,
            ends_unix_s: unix_now() + 3600,
            audited,
        };
        (path, window, version)
    }

    /// SG3a D1 (option B): a file of the audited branch, at least the oldest audited build, signed by the expected
    /// signer, is accepted; its hash only says whether it is an audited build.
    #[test]
    fn a_signer_window_accepts_the_branch_and_marks_unaudited_builds() {
        let (path, window, version) = vc_window(&[]);
        let now = unix_now();
        let sha = sha256(&std::fs::read(&path).unwrap());
        assert_eq!(
            assess_window(&path, &window, Links::Single, now),
            Ok(Build::Unaudited {
                version,
                sha256: sha
            })
        );
        let audited: &'static [[u8; 32]] = Box::leak(Box::new([sha]));
        let marked = SignerWindow { audited, ..window };
        assert_eq!(
            assess_window(&path, &marked, Links::Single, now),
            Ok(Build::Audited { version })
        );
        let (held, build) = verify_window(&path, &marked, Links::Single, now).unwrap();
        assert!(verify_window(&path, &window, Links::Single, now).is_ok());
        assert_eq!(build, Build::Audited { version });
        assert_eq!(held.path(), path);
    }

    /// 209 ADLX-PIN: a window that keeps the markers of several audited builds marks a file audited by any of them,
    /// here the second (the previous build's place in `perfy_model::amd_runtime`), with the file's own version.
    #[test]
    fn a_signer_window_marks_a_file_audited_by_any_of_its_markers() {
        let (path, window, version) = vc_window(&[]);
        let now = unix_now();
        let sha = sha256(&std::fs::read(&path).unwrap());
        let mut other = sha;
        other[0] ^= 0xFF;
        let audited: &'static [[u8; 32]] = Box::leak(Box::new([other, sha]));
        let marked = SignerWindow { audited, ..window };
        assert_eq!(
            assess_window(&path, &marked, Links::Single, now),
            Ok(Build::Audited { version })
        );
        let only_other: &'static [[u8; 32]] = Box::leak(Box::new([other]));
        let unmarked = SignerWindow {
            audited: only_other,
            ..window
        };
        assert_eq!(
            assess_window(&path, &unmarked, Links::Single, now),
            Ok(Build::Unaudited {
                version,
                sha256: sha
            })
        );
    }

    /// The window refuses an older build, another branch, another signer and any file once it ended.
    #[test]
    fn a_signer_window_refuses_older_builds_other_branches_and_signers_and_ends() {
        let (path, window, version) = vc_window(&[]);
        let now = unix_now();
        let [a, b, c, d] = version.0;
        let newer_min = SignerWindow {
            min: FileVersion([a, b, c, d.saturating_add(1)]),
            ..window
        };
        assert_eq!(
            assess_window(&path, &newer_min, Links::Single, now),
            Err(Refusal::VersionMismatch {
                actual: Some(version)
            })
        );
        let other_branch = SignerWindow {
            branch: [a, b.wrapping_add(1)],
            min: FileVersion([a, b.wrapping_add(1), 0, 0]),
            ..window
        };
        assert!(matches!(
            assess_window(&path, &other_branch, Links::Single, now),
            Err(Refusal::VersionMismatch { .. })
        ));
        let other_signer = SignerWindow {
            signer: "Advanced Micro Devices",
            ..window
        };
        assert!(matches!(
            verify_window(&path, &other_signer, Links::Single, now),
            Err(Refusal::SignerMismatch { .. })
        ));
        assert!(
            assess_window(&path, &other_signer, Links::Single, now).is_ok(),
            "the assessment does not check the signature"
        );
        assert_eq!(
            assess_window(&path, &window, Links::Single, window.ends_unix_s + 1),
            Err(Refusal::WindowEnded {
                ends_unix_s: window.ends_unix_s
            })
        );
        assert_eq!(
            Refusal::WindowEnded { ends_unix_s: 0 }.class(),
            RefusalClass::VersionNotAllowListed
        );
    }

    /// A signer range around System32's VC runtime (embedded signature, single name, admin-only folders).
    fn vc_range() -> (String, SignerRange<'static>, FileVersion) {
        let (path, signer) = vcruntime();
        let version = file_version(&std::fs::read(&path).unwrap()).unwrap();
        let [a, ..] = version.0;
        let range = SignerRange {
            signature: SignatureKind::Embedded,
            signer,
            min: version,
            below: FileVersion([a.saturating_add(1), 0, 0, 0]),
            ends_unix_s: unix_now() + 3600,
        };
        (path, range, version)
    }

    /// C-D4: a file whose version lies in `[min, below)`, signed by the expected signer, in admin-only folders, is
    /// accepted without any hash; the result names its version.
    #[test]
    fn a_signer_range_accepts_a_signed_file_in_the_range() {
        let (path, range, version) = vc_range();
        let (held, v) = verify_range(&path, &range, Links::Single, unix_now()).unwrap();
        assert_eq!(v, version);
        assert_eq!(held.path(), path);
    }

    /// The range refuses a version below `min`, at or above `below`, another signer, and anything once it ended.
    #[test]
    fn a_signer_range_refuses_versions_outside_it_other_signers_and_ends() {
        let (path, range, version) = vc_range();
        let bytes = std::fs::read(&path).unwrap();
        let now = unix_now();
        let [a, b, c, d] = version.0;
        let above = SignerRange {
            min: FileVersion([a, b, c, d.saturating_add(1)]),
            ..range
        };
        assert_eq!(
            check_range(&bytes, &above, now),
            Err(Refusal::VersionMismatch {
                actual: Some(version)
            })
        );
        let at_below = SignerRange {
            min: FileVersion([0, 0, 0, 0]),
            below: version,
            ..range
        };
        assert_eq!(
            check_range(&bytes, &at_below, now),
            Err(Refusal::VersionMismatch {
                actual: Some(version)
            })
        );
        assert_eq!(
            check_range(&bytes, &range, range.ends_unix_s + 1),
            Err(Refusal::WindowEnded {
                ends_unix_s: range.ends_unix_s
            })
        );
        assert_eq!(
            check_range(b"MZ not a PE file", &range, now),
            Err(Refusal::VersionMismatch { actual: None })
        );
        let other_signer = SignerRange {
            signer: "NVIDIA Corporation",
            ..range
        };
        assert!(matches!(
            verify_range(&path, &other_signer, Links::Single, now),
            Err(Refusal::SignerMismatch { .. })
        ));
    }

    /// SG3a D1: the SYSTEM-side loaders (the broker's helpers as LocalSystem, the collector as
    /// `NT SERVICE\Perfy`) and any elevated process cannot accept a file by signer: only the reader's
    /// non-elevated agent can. Their loaders (`verify`, `load`, `load_all`) take a hash pin (`Expected`) only.
    #[test]
    fn the_signer_path_is_refused_to_system_service_and_elevated_processes() {
        for (sid, elevated) in [
            ("S-1-5-18", false),
            ("S-1-5-19", false),
            ("S-1-5-20", false),
            (
                "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
                false,
            ),
            ("S-1-5-21-1-2-3-1001", true),
            ("S-1-5-32-544", false),
        ] {
            assert!(!signer_path_allowed(sid, elevated), "{sid} {elevated}");
        }
        assert!(signer_path_allowed("S-1-5-21-1-2-3-1001", false));
        assert!(signer_path_allowed("S-1-12-1-1-2-3-4", false));
        assert_eq!(
            Refusal::SignerPathNotAllowed.class(),
            RefusalClass::HashNotAllowListed
        );
    }

    /// Scans the Rust sources of the crates `crates` for the names `names`; the number of files scanned.
    fn scan_sources(crates: &[&str], names: &[&str]) -> usize {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut stack: Vec<PathBuf> = crates.iter().map(|c| root.join(c).join("src")).collect();
        let mut files = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files += 1;
                    let text = std::fs::read_to_string(&path).unwrap();
                    for name in names {
                        assert!(!text.contains(name), "{} names {name}", path.display());
                    }
                }
            }
        }
        files
    }

    /// The broker's sources (the SYSTEM-side vendor loaders) never name the signer path.
    #[test]
    fn the_broker_never_uses_the_signer_path() {
        let files = scan_sources(
            &["perfy-broker"],
            &["verify_window", "assess_window", "SignerWindow"],
        );
        assert!(files > 10, "{files} broker sources scanned");
    }

    /// SG3AR-F07: the collector service's sources (the collector and the crates only it links for collection,
    /// storage and analytics) never name the signer loader; `doctor` uses `assess_window`, which loads nothing.
    #[test]
    fn the_collector_never_uses_the_signer_loader() {
        let files = scan_sources(
            &[
                "perfy-collector",
                "perfy-collect",
                "perfy-store",
                "perfy-analyze",
            ],
            &["verify_window"],
        );
        assert!(files > 50, "{files} collector sources scanned");
    }

    #[test]
    fn an_embedded_signed_system32_dll_loads() {
        let (path, signer) = vcruntime();
        let expected = expected_for(&path, SignatureKind::Embedded, signer);
        let module = load(&path, &expected).unwrap();
        assert!(module.proc_address(c"memcpy").is_some());
        assert!(module.proc_address(c"NoSuchExportInTheVcRuntime").is_none());
        assert_eq!(module.path(), path);
    }

    /// M8: the `Absent` version rule accepts a file without a version resource (this test binary has none)
    /// under its hash, and refuses a file that carries one even with the right hash; `Exact` still requires
    /// the version.
    #[test]
    fn the_absent_version_rule_requires_a_file_without_a_version_resource() {
        let exe = std::env::current_exe().unwrap();
        let unversioned = std::fs::read(&exe).unwrap();
        assert_eq!(
            file_version(&unversioned),
            None,
            "test binaries carry no version resource"
        );
        let pin = |bytes: &[u8], version| Pin {
            sha256: sha256(bytes),
            version,
            signature: SignatureKind::Embedded,
            signer: "Intel Corporation",
        };
        assert_eq!(
            check_pinned_contents(&unversioned, &pin(&unversioned, VersionRule::Absent)),
            Ok(())
        );
        let (path, _) = vcruntime();
        let versioned = std::fs::read(&path).unwrap();
        let actual = file_version(&versioned);
        assert!(actual.is_some());
        assert_eq!(
            check_pinned_contents(&versioned, &pin(&versioned, VersionRule::Absent)),
            Err(Refusal::VersionMismatch { actual })
        );
        assert_eq!(
            check_pinned_contents(
                &unversioned,
                &pin(&unversioned, VersionRule::Exact(FileVersion([1, 0, 0, 0])))
            ),
            Err(Refusal::VersionMismatch { actual: None })
        );
        // The hash comes first: one changed byte is a hash refusal whatever the version rule.
        let mut tampered = unversioned.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(matches!(
            check_pinned_contents(&tampered, &pin(&unversioned, VersionRule::Absent)),
            Err(Refusal::HashMismatch { .. })
        ));
    }

    /// M8: while `while_held` runs its closure the file can be neither written nor deleted nor renamed; after it
    /// returned the handles are closed.
    #[test]
    fn a_held_file_stays_locked_until_the_start_returned() {
        let (_guard, dir) = plant_dir("vendor-held-start");
        let exe = std::env::current_exe().unwrap();
        let copy = plant(&dir, "tool.exe", exe.to_str().unwrap());
        let held = HeldFile::open(&copy).unwrap();
        let inside = held.while_held(|path| {
            assert_eq!(path, copy);
            let write = OpenOptions::new().write(true).open(path);
            let renamed = std::fs::rename(path, dir.join("moved.exe"));
            (
                write.map_err(|e| e.raw_os_error()),
                renamed.map_err(|e| e.raw_os_error()),
            )
        });
        assert_eq!(inside.0.err(), Some(Some(ERROR_SHARING_VIOLATION)));
        assert!(inside.1.is_err());
        OpenOptions::new().write(true).open(&copy).unwrap();
    }

    /// Catalog verification through the handle of a catalog-only file (msimg32.dll has no certificate
    /// table), and no embedded signature on it. An unaltered copy in a user folder (one link, so it
    /// opens) verifies the same way: catalog membership depends on the bytes, not on the location,
    /// which is why the path and ACL steps come first.
    #[test]
    fn a_catalog_signature_verifies_through_the_handle() {
        let path = system32("msimg32.dll");
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let path_z = wide_z(&path);
        assert_eq!(
            trust::verify(&path_z, file.as_handle(), SignatureKind::Catalog),
            Ok(WINDOWS_SIGNER.to_owned())
        );
        assert_eq!(
            trust::verify(&path_z, file.as_handle(), SignatureKind::Embedded),
            Err(TrustFailure::Untrusted {
                status: TRUST_E_NOSIGNATURE
            })
        );

        let (_guard, dir) = plant_dir("vendor-kind");
        let copy = plant(&dir, "msimg32.dll", &path);
        let held = HeldFile::open(&copy).unwrap();
        assert_eq!(
            held.check_signature(SignatureKind::Catalog, WINDOWS_SIGNER),
            Ok(())
        );
        assert_eq!(
            held.check_signature(SignatureKind::Embedded, WINDOWS_SIGNER),
            Err(Refusal::Signature(TrustFailure::Untrusted {
                status: TRUST_E_NOSIGNATURE
            }))
        );
    }

    /// Windows component files in System32 are hard links into WinSxS, so the single-link rule refuses
    /// them. The same holds for the AMD driver's System32 copies of ADLX and ADL (second name in the
    /// DriverStore): they need the opt-in `Links::DriverStore` rule (tests below; decision at SG3a).
    #[test]
    fn a_windows_component_file_has_a_second_name_and_is_refused() {
        let refusal = HeldFile::open(&system32("version.dll")).unwrap_err();
        assert!(
            matches!(refusal, Refusal::HardLinks { links } if links >= 2),
            "{refusal}"
        );
    }

    #[test]
    fn a_wrong_hash_is_refused() {
        let (path, signer) = vcruntime();
        let mut expected = expected_for(&path, SignatureKind::Embedded, signer);
        let good = expected.sha256;
        expected.sha256[0] ^= 1;
        let refusal = load(&path, &expected).unwrap_err();
        assert_eq!(refusal, Refusal::HashMismatch { actual: good });
        assert_eq!(refusal.class(), RefusalClass::HashNotAllowListed);
    }

    #[test]
    fn a_wrong_version_is_refused() {
        let (path, signer) = vcruntime();
        let mut expected = expected_for(&path, SignatureKind::Embedded, signer);
        let good = expected.version;
        expected.version.0[3] = expected.version.0[3].wrapping_add(1);
        let refusal = load(&path, &expected).unwrap_err();
        assert_eq!(refusal, Refusal::VersionMismatch { actual: Some(good) });
        assert_eq!(refusal.class(), RefusalClass::VersionNotAllowListed);
    }

    #[test]
    fn a_wrong_signer_is_refused() {
        let (path, signer) = vcruntime();
        let expected = expected_for(&path, SignatureKind::Embedded, "Advanced Micro Devices");
        let refusal = load(&path, &expected).unwrap_err();
        assert_eq!(
            refusal,
            Refusal::SignerMismatch {
                actual: signer.into()
            }
        );
        assert_eq!(refusal.class(), RefusalClass::SignatureInvalid);
    }

    /// Copies whose bytes no longer match their signature, and a never-signed image, are refused by
    /// the signature step, and by the ACL step before it when loaded from a user folder.
    #[test]
    fn unsigned_and_altered_copies_are_refused() {
        let (_guard, dir) = plant_dir("vendor-unsigned");
        let altered = |name: &str, from: &str| {
            let to = plant(&dir, name, from);
            let mut bytes = std::fs::read(&to).unwrap();
            let mid = bytes.len() / 2;
            bytes[mid] ^= 0x55;
            std::fs::write(&to, bytes).unwrap();
            to
        };
        let embedded = altered("altered-embedded.dll", &system32("vcruntime140.dll"));
        let held = HeldFile::open(&embedded).unwrap();
        assert_eq!(
            held.check_signature(SignatureKind::Embedded, "Microsoft Corporation"),
            Err(Refusal::Signature(TrustFailure::Untrusted {
                status: TRUST_E_BAD_DIGEST
            }))
        );
        drop(held);

        let catalog = altered("altered-catalog.dll", &system32("version.dll"));
        let held = HeldFile::open(&catalog).unwrap();
        assert_eq!(
            held.check_signature(SignatureKind::Catalog, WINDOWS_SIGNER),
            Err(Refusal::Signature(TrustFailure::NotInCatalog))
        );
        drop(held);

        let never = plant(
            &dir,
            "never-signed.dll",
            std::env::current_exe().unwrap().to_str().unwrap(),
        );
        let held = HeldFile::open(&never).unwrap();
        assert_eq!(
            held.check_signature(SignatureKind::Embedded, WINDOWS_SIGNER),
            Err(Refusal::Signature(TrustFailure::Untrusted {
                status: TRUST_E_NOSIGNATURE
            }))
        );
        drop(held);

        let expected = Expected {
            sha256: sha256(&std::fs::read(&never).unwrap()),
            version: FileVersion([0; 4]),
            signature: SignatureKind::Embedded,
            signer: WINDOWS_SIGNER,
        };
        let refusal = load(&never, &expected).unwrap_err();
        assert_eq!(
            refusal.class(),
            RefusalClass::UnsafeDirectoryAcl,
            "{refusal}"
        );
    }

    /// A genuine, unaltered DLL copied to a user folder is refused: the file is owned by the user.
    #[test]
    fn a_user_writable_location_is_refused() {
        let (_guard, dir) = plant_dir("vendor-acl");
        let planted = plant(&dir, "version.dll", &system32("version.dll"));
        let expected = expected_for(&planted, SignatureKind::Catalog, WINDOWS_SIGNER);
        let refusal = load(&planted, &expected).unwrap_err();
        assert!(
            matches!(
                &refusal,
                Refusal::UnsafeAcl { path, problem: AclProblem::OwnerNotTrusted(_) } if *path == planted
            ),
            "{refusal}"
        );
        assert_eq!(refusal.class(), RefusalClass::UnsafeDirectoryAcl);
    }

    /// The ancestor check on its own: the user's test folder is refused, System32 and the volume root
    /// are accepted.
    #[test]
    fn ancestor_folders_are_checked_through_their_own_handles() {
        let (_guard, dir) = plant_dir("vendor-ancestor");
        let dir = dir.to_str().unwrap().to_owned();
        let folder = open_folder(&dir).unwrap();
        assert!(matches!(
            check_folder(&folder, &dir),
            Err(Refusal::UnsafeAcl { .. })
        ));
        let good = ancestors(&system32("version.dll")).unwrap();
        assert_eq!(good.len(), 3, "System32, Windows, the volume root");
        for path in good {
            let folder = open_folder(&path).unwrap();
            assert_eq!(check_folder(&folder, &path), Ok(()), "{path}");
        }
    }

    #[test]
    fn a_hard_link_is_refused() {
        let (_guard, dir) = plant_dir("vendor-link");
        let planted = plant(&dir, "a.dll", &system32("version.dll"));
        std::fs::hard_link(&planted, dir.join("b.dll")).unwrap();
        assert_eq!(
            HeldFile::open(&planted).unwrap_err(),
            Refusal::HardLinks { links: 2 }
        );
    }

    /// SG3A-F05: what the held handle guarantees, as measured. While it is held, no name can open the file for
    /// writing and the held name cannot be renamed; another name can still be added and that one renamed and
    /// deleted, so the other names are only those found at enumeration time.
    #[test]
    fn the_held_handle_blocks_writes_through_every_name_but_not_new_names() {
        let (_guard, dir) = plant_dir("vendor-held-names");
        let planted = plant(&dir, "a.dll", &system32("version.dll"));
        let held = HeldFile::open(&planted).unwrap();
        let second = dir.join("b.dll");
        std::fs::hard_link(&planted, &second).expect("a new name while the handle is held");
        for name in [Path::new(&planted), second.as_path()] {
            assert!(
                OpenOptions::new().write(true).open(name).is_err(),
                "{} opens for writing",
                name.display()
            );
        }
        assert!(
            std::fs::rename(&planted, dir.join("moved.dll")).is_err(),
            "the held name is renamed"
        );
        let third = dir.join("c.dll");
        std::fs::rename(&second, &third).expect("another name can be renamed");
        std::fs::remove_file(&third).expect("another name can be deleted");
        drop(held);
    }

    /// The driver-store rule does not accept a second name in a user folder: the other name must lie
    /// under the driver store.
    #[test]
    fn a_user_hard_link_is_refused_under_the_driver_store_rule() {
        let (_guard, dir) = plant_dir("vendor-link-store");
        let planted = plant(&dir, "a.dll", &system32("version.dll"));
        let second = dir.join("b.dll");
        std::fs::hard_link(&planted, &second).unwrap();
        let refusal = HeldFile::open_with(&planted, Links::DriverStore).unwrap_err();
        assert_eq!(
            refusal,
            Refusal::ForeignLink {
                path: second.to_str().unwrap().to_owned()
            }
        );
        assert_eq!(refusal.class(), RefusalClass::UnsafeDirectoryAcl);
    }

    /// A Windows component file's second name is in WinSxS, not in the driver store: refused too.
    #[test]
    fn a_windows_component_file_is_refused_under_the_driver_store_rule() {
        let refusal =
            HeldFile::open_with(&system32("version.dll"), Links::DriverStore).unwrap_err();
        assert!(
            matches!(&refusal, Refusal::ForeignLink { path } if path.to_ascii_lowercase().contains("winsxs")),
            "{refusal}"
        );
    }

    /// A file with a single name passes the driver-store rule with no other name to check.
    #[test]
    fn a_single_name_passes_the_driver_store_rule() {
        let (path, _) = vcruntime();
        let mut held = HeldFile::open_with(&path, Links::DriverStore).unwrap();
        assert!(held.other_names().is_empty());
        held.check_acl().unwrap();
    }

    #[test]
    fn driver_store_names_need_every_other_name_under_the_store() {
        let store = "C:\\Windows\\System32\\DriverStore\\FileRepository";
        let path = "C:\\Windows\\System32\\amdadlx64.dll";
        let copy =
            "C:\\Windows\\System32\\DriverStore\\FileRepository\\u1.inf_amd64_0\\B1\\amdadlx64.dll";
        let names = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            driver_store_names(path, &names(&[path, copy]), 2, store).unwrap(),
            [copy]
        );
        // The requested name is compared ASCII case-insensitively, as the file system does.
        assert_eq!(
            driver_store_names(&path.to_ascii_lowercase(), &names(&[path, copy]), 2, store)
                .unwrap(),
            [copy]
        );
        // A sibling folder whose name only starts like the store is not the store.
        let lookalike = "C:\\Windows\\System32\\DriverStore\\FileRepositoryX\\a.dll";
        assert_eq!(
            driver_store_names(path, &names(&[path, lookalike]), 2, store),
            Err(Refusal::ForeignLink {
                path: lookalike.to_owned()
            })
        );
        // The names must match the link count and include the requested path.
        assert!(matches!(
            driver_store_names(path, &names(&[path, copy]), 3, store),
            Err(Refusal::ForeignLink { .. })
        ));
        assert!(matches!(
            driver_store_names(path, &names(&[copy]), 1, store),
            Err(Refusal::ForeignLink { .. })
        ));
        // A relative component in the other name is refused by the plain-path check.
        let dotted = "C:\\Windows\\System32\\DriverStore\\FileRepository\\..\\a.dll";
        assert!(matches!(
            driver_store_names(path, &names(&[path, dotted]), 2, store),
            Err(Refusal::InvalidPath(_))
        ));
    }

    /// This machine (hw tier): the AMD driver's System32 ADLX and ADL files have their second name in
    /// the driver store; the rule accepts them and the folders of both names are admin-only.
    #[test]
    fn hw_amd_driver_files_pass_the_driver_store_rule() {
        for name in ["amdadlx64.dll", "atiadlxx.dll"] {
            let path = system32(name);
            assert_eq!(
                HeldFile::open(&path).unwrap_err(),
                Refusal::HardLinks { links: 2 },
                "{name}"
            );
            let mut held = HeldFile::open_with(&path, Links::DriverStore).unwrap();
            assert_eq!(held.other_names().len(), 1, "{name}");
            assert!(
                held.other_names()[0]
                    .to_ascii_lowercase()
                    .contains("\\driverstore\\filerepository\\"),
                "{name}"
            );
            held.check_acl().unwrap();
        }
    }

    /// A file carrying a reparse point is refused. A non-Microsoft reparse tag can be set by the file's
    /// owner without any privilege (unlike a symbolic link), so the test runs as a standard user.
    #[test]
    fn a_reparse_point_file_is_refused() {
        let (_guard, dir) = plant_dir("vendor-reparse");
        let planted = plant(&dir, "tagged.dll", &system32("version.dll"));
        set_test_reparse_tag(&planted);
        let refusal = HeldFile::open(&planted).unwrap_err();
        assert_eq!(refusal, Refusal::ReparsePoint { path: planted });
        assert_eq!(refusal.class(), RefusalClass::UnsafeDirectoryAcl);
    }

    /// A junction on the way to the file redirects it: the final path no longer matches.
    #[test]
    fn a_junction_in_the_path_is_refused() {
        let (_guard, dir) = plant_dir("vendor-junction");
        std::fs::create_dir(dir.join("real")).unwrap();
        plant(&dir.join("real"), "x.dll", &system32("version.dll"));
        let link = dir.join("link");
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(dir.join("real"))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
        let through = format!("{}\\x.dll", link.to_str().unwrap());
        let refusal = HeldFile::open(&through).unwrap_err();
        assert!(
            matches!(&refusal, Refusal::PathMismatch { actual } if actual.ends_with("\\real\\x.dll")),
            "{refusal}"
        );
        // The junction itself is also refused as an ancestor folder.
        let folder = open_folder(link.to_str().unwrap()).unwrap();
        assert!(matches!(
            check_folder(&folder, link.to_str().unwrap()),
            Err(Refusal::ReparsePoint { .. })
        ));
    }

    /// While the file is held, nobody can open it for writing, delete it or rename it; afterwards
    /// they can.
    #[test]
    fn the_held_handle_blocks_writers_and_deleters() {
        let (_guard, dir) = plant_dir("vendor-share");
        let planted = plant(&dir, "held.dll", &system32("version.dll"));
        let held = HeldFile::open(&planted).unwrap();
        let write = OpenOptions::new().write(true).open(&planted);
        assert_eq!(
            write.unwrap_err().raw_os_error(),
            Some(ERROR_SHARING_VIOLATION)
        );
        assert_eq!(
            std::fs::remove_file(&planted).unwrap_err().raw_os_error(),
            Some(ERROR_SHARING_VIOLATION)
        );
        assert_eq!(
            std::fs::rename(&planted, dir.join("moved.dll"))
                .unwrap_err()
                .raw_os_error(),
            Some(ERROR_SHARING_VIOLATION)
        );
        // Readers are still allowed (the loader opens the file for reading and execution).
        assert!(std::fs::read(&planted).is_ok());
        drop(held);
        assert!(OpenOptions::new().write(true).open(&planted).is_ok());
    }

    /// A file that already has a writer cannot be opened for verification at all.
    #[test]
    fn a_file_open_for_writing_cannot_be_held() {
        let (_guard, dir) = plant_dir("vendor-writer");
        let planted = plant(&dir, "busy.dll", &system32("version.dll"));
        let _writer = OpenOptions::new().write(true).open(&planted).unwrap();
        assert_eq!(
            HeldFile::open(&planted).unwrap_err(),
            Refusal::Os(Error::win32("CreateFileW", 32))
        );
    }

    #[test]
    fn only_plain_absolute_paths_are_accepted() {
        for bad in [
            "version.dll",
            "System32\\version.dll",
            "C:version.dll",
            "C:/Windows/System32/version.dll",
            "C:\\Windows\\..\\Windows\\System32\\version.dll",
            "C:\\Windows\\.\\System32\\version.dll",
            "C:\\Windows\\\\System32\\version.dll",
            "\\\\?\\C:\\Windows\\System32\\version.dll",
            "\\\\server\\share\\version.dll",
            "C:\\Windows\\System32\\version.dll:stream",
            "C:\\Windows\\System32\\version.dll.",
            "C:\\Windows\\System32\\version.dll ",
            "C:\\Windows\\System32\\vers*.dll",
            "C:\\",
            "1:\\a.dll",
        ] {
            assert!(
                matches!(ancestors(bad), Err(Refusal::InvalidPath(_))),
                "{bad:?} was accepted"
            );
            assert!(
                load(
                    bad,
                    &expected_for(
                        &system32("version.dll"),
                        SignatureKind::Catalog,
                        WINDOWS_SIGNER
                    )
                )
                .is_err()
            );
        }
        assert_eq!(
            ancestors("C:\\Program Files\\AMD\\bin\\Device.dll").unwrap(),
            [
                "C:\\Program Files\\AMD\\bin",
                "C:\\Program Files\\AMD",
                "C:\\Program Files",
                "C:\\"
            ]
        );
        assert_eq!(ancestors("D:\\a.dll").unwrap(), ["D:\\"]);
    }

    /// `LoadLibraryExW(path, flags)`: the module, or the Win32 error code.
    fn load_with(path: &str, flags: u32) -> Result<HMODULE, i32> {
        let wide = wide_z(path);
        // SAFETY: `wide` is a NUL-terminated path that outlives the call; the reserved handle is null.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
        if module.is_null() {
            Err(std::io::Error::last_os_error().raw_os_error().unwrap())
        } else {
            Ok(module)
        }
    }

    fn is_loaded(name: &str) -> bool {
        loaded_modules()
            .unwrap()
            .iter()
            .any(|p| p.rsplit('\\').next().unwrap().eq_ignore_ascii_case(name))
    }

    /// Regression (SG1-F04): a DLL planted next to a vendor DLL is never used for its imports. System32's
    /// `msvcp140_1.dll` imports `msvcp140.dll`; a copy of it is put in a test folder next to a planted
    /// `msvcp140.dll` that is not a PE image. The old flags reach the planted file (bad format, 193);
    /// the vendor flags resolve the import from System32.
    #[test]
    fn a_planted_dependency_next_to_a_vendor_dll_is_not_used() {
        const NAME: &str = "vendor::tests::a_planted_dependency_next_to_a_vendor_dll_is_not_used";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        // Item 414 (BC-3187): the old flags reach the planted file, which the loader reports as a Bad Image dialog
        // that waits for a click unless this process turned the dialogs off.
        crate::errormode::turn_off_dialogs();
        assert!(
            !is_loaded("msvcp140.dll"),
            "precondition: msvcp140.dll not loaded yet"
        );
        let (_guard, dir) = plant_dir("vendor-planted-dependency");
        let copy = plant(&dir, "msvcp140_1.dll", &system32("msvcp140_1.dll"));
        std::fs::write(dir.join("msvcp140.dll"), b"planted, not a PE image").unwrap();
        const OLD_FLAGS: u32 = 0x0000_0100 | LOAD_LIBRARY_SEARCH_SYSTEM32; // + LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
        assert_eq!(
            load_with(&copy, OLD_FLAGS).unwrap_err(),
            193,
            "the planted file is reached"
        );
        assert!(!is_loaded("msvcp140.dll"));
        let module = load_with(&copy, VENDOR_LOAD_FLAGS).expect("imports resolve from System32");
        let runtime = loaded_modules()
            .unwrap()
            .into_iter()
            .find(|p| {
                p.rsplit('\\')
                    .next()
                    .unwrap()
                    .eq_ignore_ascii_case("msvcp140.dll")
            })
            .unwrap();
        assert!(same_path(&runtime, &system32("msvcp140.dll")), "{runtime}");
        // SAFETY: `module` came from the successful LoadLibraryExW above and is freed once.
        unsafe { FreeLibrary(module) };
    }

    /// The test process (exe in its target folder, everything else from System32 or WinSxS) passes the
    /// audit with its own folder as install folder, and fails it with another one.
    #[test]
    fn the_module_audit_accepts_this_process_and_refuses_a_foreign_folder() {
        let exe = std::env::current_exe().unwrap();
        let install = exe.parent().unwrap().to_str().unwrap().to_owned();
        let install = install
            .strip_prefix("\\\\?\\")
            .unwrap_or(&install)
            .to_owned();
        assert!(audit_modules(&install, &[]).is_ok());
        let refusal = audit_modules(&system32("drivers"), &[]).unwrap_err();
        assert!(
            matches!(&refusal, Refusal::ForeignModule { path } if path.to_ascii_lowercase().ends_with(".exe")),
            "{refusal}"
        );
        assert_eq!(refusal.class(), RefusalClass::UnsafeDirectoryAcl);
    }

    /// Regression (SG1-F04): a DLL loaded from a user folder is found by the post-load module audit,
    /// unless it is one of the verified files.
    #[test]
    fn the_module_audit_finds_a_planted_dll() {
        let exe = std::env::current_exe().unwrap();
        let install = exe.parent().unwrap().to_str().unwrap().to_owned();
        let install = install
            .strip_prefix("\\\\?\\")
            .unwrap_or(&install)
            .to_owned();
        let (_guard, dir) = plant_dir("vendor-audit");
        let planted = plant(&dir, "perfy-audit-plant.dll", &system32("version.dll"));
        let module = load_with(&planted, VENDOR_LOAD_FLAGS).unwrap();
        let refusal = audit_modules(&install, &[]).unwrap_err();
        assert_eq!(
            refusal,
            Refusal::ForeignModule {
                path: planted.clone()
            }
        );
        assert!(audit_modules(&install, &[planted.as_str()]).is_ok());
        // A module of a runtime name loaded from elsewhere is not System32's runtime.
        assert_eq!(
            preload_vc_runtime(&["perfy-audit-plant.dll"]),
            Err(Refusal::RuntimeMissing {
                name: "perfy-audit-plant.dll"
            })
        );
        // SAFETY: `module` came from the successful LoadLibraryExW above and this frees that reference once.
        unsafe { FreeLibrary(module) };
        // SAFETY: `preload_vc_runtime` was handed the same loaded module by name and took a second reference, which
        // it keeps on a refusal; this frees it, so the planted file is unmapped and its test directory can be
        // removed (BC-3079).
        unsafe { FreeLibrary(module) };
        assert!(!is_loaded("perfy-audit-plant.dll"));
    }

    /// Item 414 (BC-3186): a verified load turns the process's loader dialogs off before it loads, so a vendor DLL
    /// or a dependency that cannot be mapped fails the load in any process, a test process too, instead of stopping
    /// the thread on a dialog that waits for a click.
    #[test]
    fn a_verified_load_turns_the_loader_dialogs_off_first() {
        const NAME: &str = "vendor::tests::a_verified_load_turns_the_loader_dialogs_off_first";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        crate::errormode::tests::set(0);
        let path = system32("vcruntime140_1.dll");
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let signer =
            trust::verify(&wide_z(&path), file.as_handle(), SignatureKind::Embedded).unwrap();
        drop(file);
        let signer: &'static str = Box::leak(signer.into_boxed_str());
        let expected = expected_for(&path, SignatureKind::Embedded, signer);
        let module = verify(&path, &expected).unwrap().load().unwrap();
        assert_eq!(crate::errormode::current(), crate::errormode::DIALOGS_OFF);
        drop(module);
    }

    /// `verify` runs every check on the held handle and loads nothing (SG1A-F02: the pin check of
    /// `rm_probe --check-pins` must not run vendor code).
    #[test]
    fn verify_checks_without_loading() {
        const NAME: &str = "vendor::tests::verify_checks_without_loading";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        let path = system32("vcruntime140_1.dll");
        assert!(
            !is_loaded("vcruntime140_1.dll"),
            "precondition: vcruntime140_1.dll not loaded yet"
        );
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let signer =
            trust::verify(&wide_z(&path), file.as_handle(), SignatureKind::Embedded).unwrap();
        drop(file);
        let signer: &'static str = Box::leak(signer.into_boxed_str());
        let expected = expected_for(&path, SignatureKind::Embedded, signer);
        let held = verify(&path, &expected).unwrap();
        assert_eq!(held.path(), path);
        assert!(!is_loaded("vcruntime140_1.dll"), "verify loaded the file");
        drop(held);
        let mut wrong = expected.clone();
        wrong.sha256[0] ^= 1;
        assert!(matches!(
            verify(&path, &wrong),
            Err(Refusal::HashMismatch { .. })
        ));
        assert!(!is_loaded("vcruntime140_1.dll"));
    }

    #[test]
    fn the_vc_runtime_must_come_from_system32() {
        assert_eq!(preload_vc_runtime(&["vcruntime140.dll"]), Ok(()));
        let refusal = preload_vc_runtime(&["perfy-no-such-runtime.dll"]).unwrap_err();
        assert_eq!(
            refusal,
            Refusal::RuntimeMissing {
                name: "perfy-no-such-runtime.dll"
            }
        );
        assert_eq!(refusal.class(), RefusalClass::RuntimeMissing);
    }

    /// Regression (SG1A-F04): a module in a System32 subfolder (some are writable by standard users) or
    /// in a subfolder of the install folder is foreign; System32 itself, WinSxS, the install folder
    /// itself and the exact verified files are not.
    #[test]
    fn modules_in_system32_subfolders_are_foreign() {
        let s32 = "C:\\Windows\\System32";
        let sxs = "C:\\Windows\\WinSxS";
        let install = "C:\\ProgramData\\PerfyAdmin-x\\bundle\\payload";
        let ok = [
            "C:\\Windows\\System32\\ntdll.dll".to_owned(),
            "c:\\windows\\system32\\KERNEL32.DLL".to_owned(),
            "C:\\Windows\\WinSxS\\amd64_x\\comctl32.dll".to_owned(),
            format!("{install}\\rm_probe.exe"),
            "C:\\SDK\\bin\\Device.dll".to_owned(),
        ];
        let verified = ["C:\\SDK\\bin\\Device.dll"];
        assert_eq!(first_foreign(&ok, s32, sxs, install, &verified, &[]), None);
        for planted in [
            "C:\\Windows\\System32\\spool\\drivers\\color\\planted.dll",
            "C:\\Windows\\System32\\Tasks\\planted.dll",
            "C:\\ProgramData\\PerfyAdmin-x\\bundle\\payload\\sub\\planted.dll",
            "C:\\SDK\\bin\\Planted.dll",
        ] {
            let mut list = ok.to_vec();
            list.push(planted.to_owned());
            assert_eq!(
                first_foreign(&list, s32, sxs, install, &verified, &[]).map(String::as_str),
                Some(planted)
            );
        }
        assert!(!is_directly_in(s32, s32));
        assert!(!is_directly_in("C:\\Windows\\System32\\", s32));
    }

    /// R26-F02 (option a): a module directly in the driver-store folder of a verified file is accepted; one in a
    /// subfolder of it, or in another driver-store folder, is still foreign.
    #[test]
    fn modules_in_the_driver_store_folder_of_a_verified_file_are_accepted() {
        let s32 = "C:\\Windows\\System32";
        let sxs = "C:\\Windows\\WinSxS";
        let store = "C:\\Windows\\System32\\DriverStore\\FileRepository\\nv_dispi.inf_amd64_0123";
        let ok = [format!("{store}\\nvdep64.dll")];
        assert_eq!(first_foreign(&ok, s32, sxs, "", &[], &[store]), None);
        assert_eq!(
            first_foreign(&ok, s32, sxs, "", &[], &[]),
            Some(&ok[0]),
            "without the folder rule"
        );
        for foreign in [
            format!("{store}\\sub\\nvdep64.dll"),
            "C:\\Windows\\System32\\DriverStore\\FileRepository\\other.inf_amd64_9\\x.dll"
                .to_owned(),
        ] {
            let list = [foreign.clone()];
            assert_eq!(
                first_foreign(&list, s32, sxs, "", &[], &[store]),
                Some(&foreign)
            );
        }
    }

    /// R26b-F03: driver-store folders are recorded only where the signer path is allowed.
    #[test]
    fn driver_store_folders_are_recorded_only_where_the_signer_path_is_allowed() {
        let names = [
            "C:\\Windows\\System32\\DriverStore\\FileRepository\\nv.inf_amd64_1\\nvml.dll"
                .to_owned(),
        ];
        assert_eq!(
            store_folders(&names, true),
            ["C:\\Windows\\System32\\DriverStore\\FileRepository\\nv.inf_amd64_1"]
        );
        assert!(store_folders(&names, false).is_empty());
    }

    /// R26-F01: a loaded verified file is in the process-wide list while its module lives, and leaves it on drop.
    /// The list is process-wide and `vcruntime140.dll` is a common file, so the test runs alone in its own process
    /// (`fresh`, R26b-F06): it holds under `cargo test` threads as under nextest.
    #[test]
    fn a_loaded_verified_file_is_listed_while_it_lives() {
        const NAME: &str = "vendor::tests::a_loaded_verified_file_is_listed_while_it_lives";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        let path = system32("vcruntime140.dll");
        let bytes = std::fs::read(&path).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let signer =
            trust::verify(&wide_z(&path), file.as_handle(), SignatureKind::Embedded).unwrap();
        drop(file);
        let signer: &'static str = Box::leak(signer.into_boxed_str());
        let expected = Expected {
            sha256: sha256(&bytes),
            version: file_version(&bytes).unwrap(),
            signature: SignatureKind::Embedded,
            signer,
        };
        let module = load(&path, &expected).unwrap();
        assert!(loaded_vendor_files().iter().any(|p| same_path(p, &path)));
        drop(module);
        assert!(!loaded_vendor_files().iter().any(|p| same_path(p, &path)));
    }

    #[test]
    fn is_under_needs_a_separator() {
        assert!(is_under(
            "C:\\Windows\\System32\\a.dll",
            "C:\\Windows\\System32"
        ));
        assert!(is_under(
            "c:\\windows\\system32\\x\\a.dll",
            "C:\\Windows\\System32"
        ));
        assert!(!is_under(
            "C:\\Windows\\System32evil\\a.dll",
            "C:\\Windows\\System32"
        ));
        assert!(!is_under("C:\\Windows\\System32", "C:\\Windows\\System32"));
    }

    #[test]
    fn a_directory_is_not_a_vendor_file() {
        let (_guard, dir) = plant_dir("vendor-dir");
        std::fs::create_dir(dir.join("sub.dll")).unwrap();
        // Without backup semantics the open itself fails; either way nothing is loaded.
        assert!(HeldFile::open(dir.join("sub.dll").to_str().unwrap()).is_err());
    }

    /// Sets a non-Microsoft reparse tag (`REPARSE_GUID_DATA_BUFFER`, no data) on a file the caller owns.
    fn set_test_reparse_tag(path: &str) {
        const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        let handle = std::os::windows::io::OwnedHandle::from(file);
        let mut input = Vec::new();
        input.extend_from_slice(&0x0000_1234u32.to_le_bytes()); // tag: bit 31 clear = third party
        input.extend_from_slice(&0u16.to_le_bytes()); // ReparseDataLength
        input.extend_from_slice(&0u16.to_le_bytes()); // Reserved
        input.extend_from_slice(&[0x5A; 16]); // ReparseGuid
        let mut out = crate::bytes::AlignedBuf::zeroed(0);
        crate::device::ioctl_for_test_fixture(&handle, FSCTL_SET_REPARSE_POINT, &input, &mut out)
            .unwrap();
    }
}
