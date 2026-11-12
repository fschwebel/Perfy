//! The helpers' image (item 217, DEC-197, BC-2937): the broker starts its helpers from a copy of its own image in
//! `<install folder>\helpers`, not from `perfy-broker.exe` itself.
//!
//! Why: a helper is a process in session 0 that is not a service. When Windows Installer replaces or removes
//! `perfy-broker.exe` while a helper runs from it, Restart Manager reports the helper as a critical process that
//! it cannot shut down (session mismatch, permission denied), and the installer shows "a reboot will be required"
//! instead of the dialog that closes Perfy's window and agent (MSI-T19, 2026-11-11). The copy is no file of the
//! package, so Restart Manager is never asked about it; the broker service itself is a service, which the
//! installer stops (StopServices), and its job ends the helpers with it.
//!
//! The copy is named after its content ([`file_name`]), checked like the broker's own image (one name, no reparse
//! point, the file and every ancestor folder admin-only: [`HeldFile::check_acl`]) and compared byte for byte with
//! the image, then held for the broker's life: while held, no process can write, rename or delete it. The broker
//! creates the folder when it is missing (as SYSTEM, inside the admin-only install folder, whose permissions it
//! inherits; the package authors no folder: no CreateFolder table, SG2-28); a folder that is a link or not
//! admin-only fails the copy's checks (final path, ancestors). At start the broker removes the other copies (an
//! older version's, a temporary file of an interrupted copy); at stop, once its helpers have ended, it removes its
//! own and then the folder when it is empty ([`release`]), so that the uninstall finds the install folder as it
//! installed it. Any failure falls back to starting the helpers from `perfy-broker.exe`, as before 217 (failure
//! isolation: the sensors keep working; only the installer's dialog is affected), and is reported as an event.

use perfy_win::vendor::HeldFile;
use std::io::Write as _;

/// The folder of the copies, under the install folder.
pub const FOLDER_NAME: &str = "helpers";
/// Every copy's name is `perfy-broker-<16 hex digits>.exe`.
const PREFIX: &str = "perfy-broker-";
const SUFFIX: &str = ".exe";
/// The temporary file of a copy being written: `perfy-broker-<process id>.tmp`.
const TEMP_SUFFIX: &str = ".tmp";

/// The production folder: `C:\Program Files\Perfy\helpers`.
pub fn folder() -> String {
    format!(r"{}\{FOLDER_NAME}", super::host::INSTALL_DIR)
}

/// A verified copy, held open: no process can write, rename or delete it while this value lives (nor the checked
/// folder: its handle is kept too).
#[derive(Debug)]
pub struct HelperImage {
    held: HeldFile,
    _folder: Option<std::fs::File>,
}

impl HelperImage {
    /// The copy's absolute path, the helpers' executable.
    pub fn path(&self) -> &str {
        self.held.path()
    }
}

/// The checks of the folder, before anything is written or removed in it, and of a held copy beyond its content.
#[derive(Debug, Clone, Copy)]
pub struct Checks {
    /// The folder on its own; the handle it returns is kept with the copy.
    pub folder: fn(&str) -> Result<Option<std::fs::File>, String>,
    /// The held copy.
    pub file: fn(&mut HeldFile) -> Result<(), String>,
}

/// The production checks: the folder is no link and admin-only (security review of 217, L1: checked before the
/// broker deletes or writes anything in it), and the copy and every ancestor folder are admin-only.
pub const ADMIN_ONLY: Checks = Checks {
    folder: admin_only_folder,
    file: admin_only,
};

/// The copy and every ancestor folder are admin-only (the folder handles are kept).
pub fn admin_only(held: &mut HeldFile) -> Result<(), String> {
    held.check_acl().map_err(|e| e.to_string())
}

/// The folder's final path, no reparse point, admin-only; its handle is returned to be kept.
pub fn admin_only_folder(folder: &str) -> Result<Option<std::fs::File>, String> {
    let handle = perfy_win::vendor::open_folder(folder).map_err(|e| e.to_string())?;
    perfy_win::vendor::check_folder(&handle, folder).map_err(|e| e.to_string())?;
    Ok(Some(handle))
}

/// The copy's file name for `image`: FNV-1a 64 of its bytes (a name, not a check: the content is compared byte for
/// byte).
pub fn file_name(image: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in image {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{PREFIX}{hash:016x}{SUFFIX}")
}

/// The production copy: reads `perfy-broker.exe` from the install folder through a held, admin-only handle and
/// prepares its copy in [`folder`].
pub fn production() -> Result<HelperImage, String> {
    let own = format!(r"{}\{}", super::host::INSTALL_DIR, super::host::IMAGE_NAME);
    let mut held = HeldFile::open(&own).map_err(|e| format!("{own}: {e}"))?;
    admin_only(&mut held).map_err(|e| format!("{own}: {e}"))?;
    let image = held.read_all().map_err(|e| format!("{own}: {e}"))?;
    prepare(&image, &folder(), ADMIN_ONLY)
}

/// Makes sure `folder` holds a verified copy of `image` and returns it held: the folder is created when missing and
/// checked before anything in it is touched; an existing copy of that name is kept when it passes the file check
/// and has the same bytes, replaced otherwise. The other copies are removed first. Fails when the folder cannot be
/// created or fails its check, or the copy cannot be written or verified (a written copy that fails is removed).
pub fn prepare(image: &[u8], folder: &str, checks: Checks) -> Result<HelperImage, String> {
    let check = checks.file;
    let name = file_name(image);
    let path = format!(r"{folder}\{name}");
    match std::fs::create_dir(folder) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("{folder} cannot be created: {e}")),
    }
    let folder_handle = (checks.folder)(folder).map_err(|e| format!("{folder}: {e}"))?;
    remove_stale(folder, &name);
    if let Ok(held) = verified(&path, image, check) {
        return Ok(HelperImage {
            held,
            _folder: folder_handle,
        });
    }
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{path} cannot be replaced: {e}")),
    }
    let temp = format!(r"{folder}\{PREFIX}{}{TEMP_SUFFIX}", std::process::id());
    if let Err(e) = write_new(&temp, image) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("{temp}: {e}"));
    }
    if let Err(e) = std::fs::rename(&temp, &path) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("{temp} cannot be renamed to {path}: {e}"));
    }
    match verified(&path, image, check) {
        Ok(held) => Ok(HelperImage {
            held,
            _folder: folder_handle,
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            Err(e)
        }
    }
}

/// Writes `bytes` to a file that must not exist yet, flushed to disk.
fn write_new(path: &str, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Opens `path` held, applies `check` and compares its bytes with `image`.
fn verified(
    path: &str,
    image: &[u8],
    check: fn(&mut HeldFile) -> Result<(), String>,
) -> Result<HeldFile, String> {
    let mut held = HeldFile::open(path).map_err(|e| format!("{path}: {e}"))?;
    check(&mut held).map_err(|e| format!("{path}: {e}"))?;
    let bytes = held.read_all().map_err(|e| format!("{path}: {e}"))?;
    if bytes != image {
        return Err(format!("{path} differs from the broker's image"));
    }
    Ok(held)
}

/// Removes the copies and temporary files of `folder` other than `keep`: plain files only (never a link or a
/// folder), named as this module names them. A file in use stays; its removal is retried at the next start.
pub fn remove_stale(folder: &str, keep: &str) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let ours = name.len() > PREFIX.len()
            && name
                .get(..PREFIX.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(PREFIX))
            && (has_suffix(name, SUFFIX) || has_suffix(name, TEMP_SUFFIX));
        if !ours || name.eq_ignore_ascii_case(keep) {
            continue;
        }
        let plain = std::fs::symlink_metadata(entry.path()).is_ok_and(|m| m.file_type().is_file());
        if plain {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn has_suffix(name: &str, suffix: &str) -> bool {
    name.len() >= suffix.len()
        && name
            .get(name.len().saturating_sub(suffix.len())..)
            .is_some_and(|s| s.eq_ignore_ascii_case(suffix))
}

/// Releases the copy and removes it, once the helpers have ended (their image may stay mapped for a moment after
/// their job closes, so the removal is retried for up to two seconds), then the folder when it is empty (never a
/// non-empty one: `RemoveDirectoryW`). Returns whether the copy is gone.
pub fn release(image: HelperImage) -> bool {
    let path = image.path().to_owned();
    drop(image);
    let mut gone = false;
    for _ in 0..20 {
        match std::fs::remove_file(&path) {
            Ok(()) => {
                gone = true;
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                gone = true;
                break;
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
    if gone && let Some((folder, _)) = path.rsplit_once('\\') {
        let _ = std::fs::remove_dir(folder);
    }
    gone
}

#[cfg(test)]
#[path = "helper_image_tests.rs"]
mod tests;
