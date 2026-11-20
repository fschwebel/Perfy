//! Item 362 TARGET-CAP: the gate keeps the build folder of its target directory under a size limit.
//!
//! Cargo never removes outputs it no longer uses: a change of the toolchain, of a dependency or of a feature set
//! gives the affected units new file names, and the old files stay. Measured on 2026-11-20, the checkout's
//! `target\x86_64-pc-windows-msvc\debug` held 350 GB after five weeks (1 922 test-binary PDBs of 132 GB, 135 GB of
//! incremental state, up to 62 copies of one test binary), while one gate's build needs a small part of that. When
//! the folder is above [`LIMIT_BYTES`] at the start of a gate, the gate empties it, under its locks so that no
//! other gate builds in it, and builds from scratch.
//!
//! `cargo xtask` is `cargo run`, so the running `xtask.exe` lives in that folder. xtask's own outputs (every entry
//! named `xtask`, `xtask-*` or `xtask.*`, at any depth) are kept: Cargo then finds xtask up to date and never
//! rewrites the running image. A file that cannot be removed (open in another program) is left and counted.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The size above which the gate empties the build folder. `cargo xtask check --full` from an empty folder left
/// 15.8 GB and took 7 minutes (2026-11-20, 32 logical processors); the limit leaves room for about five such
/// generations (dependency, feature and toolchain changes) before the next emptying costs one gate from scratch.
pub const LIMIT_BYTES: u64 = 80 * GB;

const GB: u64 = 1_000_000_000;

/// The folder Cargo builds the gate's units in: the dev profile of the only target (`.cargo/config.toml`).
pub fn profile_dir(target_dir: &Path) -> PathBuf {
    target_dir.join(crate::inventory::TARGET).join("debug")
}

/// The bytes of every file under `dir`, links not followed; what cannot be read counts as nothing.
pub fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let bytes = if kind.is_dir() {
            size_of(&entry.path())
        } else if kind.is_file() {
            entry.metadata().map_or(0, |m| m.len())
        } else {
            0
        };
        total = total.saturating_add(bytes);
    }
    total
}

/// What an emptying removed and what it had to leave.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Emptied {
    pub removed_bytes: u64,
    /// Files and folders that could not be removed.
    pub left: usize,
}

/// xtask's own outputs, kept so that the running `xtask.exe` is never rebuilt under the gate.
fn kept(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name == "xtask" || name.starts_with("xtask-") || name.starts_with("xtask.")
}

/// Removes everything under `dir` except xtask's outputs; `dir` itself stays. Links are removed, never followed.
pub fn empty(dir: &Path) -> Emptied {
    let mut done = Emptied::default();
    empty_into(dir, &mut done);
    done
}

fn empty_into(dir: &Path, done: &mut Emptied) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        done.left += 1;
        return;
    };
    for entry in entries.flatten() {
        if kept(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            done.left += 1;
            continue;
        };
        if kind.is_dir() {
            empty_into(&path, done);
            // A folder that still holds a kept or a locked entry stays; its contents were counted.
            if std::fs::remove_dir(&path).is_err() && is_empty(&path) {
                done.left += 1;
            }
        } else if kind.is_symlink() {
            // A link to a folder is removed as a folder on Windows; to a file, as a file.
            if std::fs::remove_file(&path).is_err() && std::fs::remove_dir(&path).is_err() {
                done.left += 1;
            }
        } else {
            let bytes = entry.metadata().map_or(0, |m| m.len());
            if remove_file(&path) {
                done.removed_bytes = done.removed_bytes.saturating_add(bytes);
            } else {
                done.left += 1;
            }
        }
    }
}

fn is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut e| e.next().is_none())
}

/// Removes a file, clearing its read-only attribute when that is what refused it.
fn remove_file(path: &Path) -> bool {
    if std::fs::remove_file(path).is_ok() {
        return true;
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let mut permissions = meta.permissions();
    if !permissions.readonly() {
        return false;
    }
    #[allow(clippy::permissions_set_readonly_false)]
    // Windows only: clears FILE_ATTRIBUTE_READONLY.
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).is_ok() && std::fs::remove_file(path).is_ok()
}

/// The gate's check: empties the build folder of `target_dir` when it holds more than `limit` bytes, and says so
/// on `out`. Returns what was removed, or `None` when the folder was within the limit.
pub fn keep_bounded(target_dir: &Path, limit: u64, out: &mut dyn Write) -> Option<Emptied> {
    let dir = profile_dir(target_dir);
    let size = size_of(&dir);
    if size <= limit {
        return None;
    }
    let _ = writeln!(
        out,
        "check: the build folder {} holds {:.1} GB, above the {:.0} GB limit (item 362): emptying it; this gate \
         builds from scratch",
        dir.display(),
        gb(size),
        gb(limit)
    );
    let done = empty(&dir);
    let _ = writeln!(
        out,
        "check: {:.1} GB removed{}",
        gb(done.removed_bytes),
        if done.left == 0 {
            String::new()
        } else {
            format!(", {} entries in use left", done.left)
        }
    );
    Some(done)
}

#[allow(clippy::cast_precision_loss)] // A display value with one decimal.
fn gb(bytes: u64) -> f64 {
    bytes as f64 / GB as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("perfy-xtask-cap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("the scratch folder");
        dir
    }

    fn file(path: &Path, bytes: usize) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("the parent folder");
        }
        std::fs::write(path, vec![0u8; bytes]).expect("the file");
    }

    /// A build folder in the layout of Cargo 1.100, with xtask's outputs beside two other packages'.
    fn build_folder(target: &Path) -> PathBuf {
        let debug = profile_dir(target);
        file(&debug.join("xtask.exe"), 7);
        file(&debug.join("xtask.pdb"), 5);
        file(&debug.join("perfy.exe"), 100);
        file(&debug.join("build/xtask/0123/out/xtask-0123.exe"), 7);
        file(&debug.join("build/perfy/4567/out/perfy-4567.pdb"), 1_000);
        file(&debug.join("build/perfy/89ab/out/perfy-89ab.pdb"), 1_000);
        file(&debug.join(".fingerprint/xtask-0123/bin-xtask"), 3);
        file(&debug.join(".fingerprint/perfy-4567/lib-perfy"), 3);
        file(&debug.join("deps/libegui-cdef.rlib"), 500);
        file(
            &debug.join("incremental/xtask-0123/s-1/query-cache.bin"),
            11,
        );
        file(
            &debug.join("incremental/perfy-4567/s-1/query-cache.bin"),
            400,
        );
        debug
    }

    #[test]
    fn the_size_counts_every_file_at_any_depth() {
        let target = scratch("size");
        let debug = build_folder(&target);
        assert_eq!(
            size_of(&debug),
            7 + 5 + 100 + 7 + 2_000 + 6 + 500 + 11 + 400
        );
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn a_missing_folder_has_no_size() {
        let target = scratch("missing");
        assert_eq!(size_of(&profile_dir(&target)), 0);
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn emptying_keeps_only_xtask_s_outputs() {
        let target = scratch("empty");
        let debug = build_folder(&target);
        let done = empty(&debug);
        assert_eq!(
            done,
            Emptied {
                removed_bytes: 100 + 2_000 + 3 + 500 + 400,
                left: 0
            }
        );
        let mut rest = Vec::new();
        collect(&debug, &debug, &mut rest);
        rest.sort();
        assert_eq!(
            rest,
            [
                ".fingerprint/xtask-0123/bin-xtask",
                "build/xtask/0123/out/xtask-0123.exe",
                "incremental/xtask-0123/s-1/query-cache.bin",
                "xtask.exe",
                "xtask.pdb",
            ]
        );
        let _ = std::fs::remove_dir_all(&target);
    }

    fn collect(root: &Path, dir: &Path, into: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("the folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(root, &path, into);
            } else {
                let relative = path.strip_prefix(root).expect("under the root");
                into.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }

    #[test]
    fn a_folder_within_the_limit_is_left_alone() {
        let target = scratch("within");
        let debug = build_folder(&target);
        let before = size_of(&debug);
        let mut out = Vec::new();
        assert_eq!(keep_bounded(&target, before, &mut out), None);
        assert_eq!(size_of(&debug), before);
        assert!(out.is_empty());
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn a_folder_above_the_limit_is_emptied_and_the_gate_says_so() {
        let target = scratch("above");
        let debug = build_folder(&target);
        let mut out = Vec::new();
        let done = keep_bounded(&target, size_of(&debug) - 1, &mut out).expect("emptied");
        assert_eq!(done.left, 0);
        assert_eq!(size_of(&debug), 7 + 5 + 7 + 3 + 11);
        let text = String::from_utf8(out).expect("UTF-8");
        assert!(
            text.contains("(item 362): emptying it; this gate builds from scratch"),
            "{text}"
        );
        assert!(text.contains("check: 0.0 GB removed\n"), "{text}");
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn a_read_only_file_is_removed() {
        let target = scratch("readonly");
        let debug = profile_dir(&target);
        let path = debug.join("deps/old.rlib");
        file(&path, 9);
        let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).expect("read-only");
        assert_eq!(
            empty(&debug),
            Emptied {
                removed_bytes: 9,
                left: 0
            }
        );
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&target);
    }

    /// A file another program holds open without delete sharing (the running image, an open PDB) stays; the
    /// other files go.
    #[test]
    fn a_file_in_use_is_left_and_counted() {
        use std::os::windows::fs::OpenOptionsExt;
        let target = scratch("inuse");
        let debug = profile_dir(&target);
        let held = debug.join("deps/held.pdb");
        file(&held, 4);
        file(&debug.join("deps/free.pdb"), 6);
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&held)
            .expect("an exclusive handle");
        let done = empty(&debug);
        drop(handle);
        assert_eq!(
            done,
            Emptied {
                removed_bytes: 6,
                left: 1
            }
        );
        assert!(held.exists());
        let _ = std::fs::remove_dir_all(&target);
    }
}
