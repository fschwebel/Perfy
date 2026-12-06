//! The leftovers of the broker's helper image (R475-F8): the broker starts its helpers from a copy of its own image
//! in `C:\Program Files\Perfy\helpers` (item 217, `broker::helper_image`), and removes the copy and then the empty
//! folder when it stops, retrying for two seconds. A copy whose image is still mapped after that, or a temporary file
//! of an interrupted copy, stays; the package cannot remove it (no RemoveFile or CreateFolder table, SG2-28), so the
//! install folder outlived the uninstall.
//!
//! The uninstall's custom actions, which run after the services stopped (`PerfyUnconfigure`, and `PerfyBrokerOff`
//! when the broker is removed), call [`remove_leftovers`]: the folder is checked first as the broker checks it
//! (`broker::helper_image::admin_only_folder`: final path, no reparse point, admin-only) and nothing in it is touched
//! otherwise; then only plain files named as the broker names them (`perfy-broker-<...>.exe` and
//! `perfy-broker-<...>.tmp`) are removed, retried for two seconds, and the folder when it is empty
//! (`RemoveDirectoryW` never removes a folder with something in it). What stays is named in the log. Never fails:
//! a leftover is no reason to keep Perfy installed, and the broker removes it at its next start.

use std::path::{Path, PathBuf};

/// The folder's name under the install folder (`broker::helper_image::FOLDER_NAME`).
pub const FOLDER_NAME: &str = "helpers";
/// Every name the broker gives in it starts with this (`broker::helper_image::PREFIX`)...
const PREFIX: &str = "perfy-broker-";
/// ...and ends with one of these: the copy and the temporary file of a copy being written.
const SUFFIXES: [&str; 2] = [".exe", ".tmp"];
/// The removal of a file still in use is retried for this long (the broker's own retry at stop).
const RETRY: std::time::Duration = std::time::Duration::from_secs(2);
const RETRY_STEP: std::time::Duration = std::time::Duration::from_millis(100);

/// The check of the folder before anything in it is touched; the handle it returns is held until the files are
/// removed, then released before the folder itself is removed.
pub type FolderCheck = fn(&str) -> Result<Option<std::fs::File>, String>;

/// The production folder: `C:\Program Files\Perfy\helpers`.
pub fn production_folder() -> PathBuf {
    Path::new(super::plan::INSTALL_DIR).join(FOLDER_NAME)
}

/// The production check: the folder's final path, no reparse point, admin-only (`perfy_win::vendor`, the checks of
/// `broker::helper_image::admin_only_folder`).
pub fn admin_only_folder(folder: &str) -> Result<Option<std::fs::File>, String> {
    let handle = perfy_win::vendor::open_folder(folder).map_err(|e| e.to_string())?;
    perfy_win::vendor::check_folder(&handle, folder).map_err(|e| e.to_string())?;
    Ok(Some(handle))
}

/// Whether `name` is one the broker gives a file in the folder (ASCII case ignored, as Windows does).
pub fn is_broker_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.len() > PREFIX.len()
        && lower.starts_with(PREFIX)
        && SUFFIXES
            .iter()
            .any(|s| lower.len() > PREFIX.len() + s.len() && lower.ends_with(s))
}

/// Removes the broker's leftovers in `folder`, then the folder when it is empty; logs what stays. See the module.
pub fn remove_leftovers(folder: &Path, check: FolderCheck, log: &dyn Fn(&str)) {
    let Some(text) = folder.to_str() else {
        log(&format!("kept {}: not a Unicode path", folder.display()));
        return;
    };
    match std::fs::symlink_metadata(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            log(&format!("kept {text}: {e}"));
            return;
        }
        Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
            log(&format!("kept {text}: not a plain folder"));
            return;
        }
        Ok(_) => {}
    }
    let held = match check(text) {
        Ok(handle) => handle,
        Err(e) => {
            log(&format!("kept {text} and its contents: {e}"));
            return;
        }
    };
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) => {
            log(&format!("kept {text}: {e}"));
            return;
        }
    };
    let mut pending = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
        if is_broker_name(&name) && plain {
            pending.push(path);
        } else {
            log(&format!(
                "kept {}: not a copy of the broker's image",
                path.display()
            ));
        }
    }
    let deadline = std::time::Instant::now() + RETRY;
    loop {
        let mut failed = Vec::new();
        for path in pending {
            match std::fs::remove_file(&path) {
                Ok(()) => log(&format!("removed {}", path.display())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => failed.push((path, e)),
            }
        }
        if failed.is_empty() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            for (path, e) in failed {
                log(&format!("kept {}: {e}", path.display()));
            }
            break;
        }
        std::thread::sleep(RETRY_STEP);
        pending = failed.into_iter().map(|(path, _)| path).collect();
    }
    drop(held);
    match std::fs::remove_dir(folder) {
        Ok(()) => log(&format!("removed {text}")),
        Err(e) => log(&format!("kept {text}: {e}")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A scratch folder, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Scratch {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "perfy-setup-helpers-{label}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn any(_: &str) -> Result<Option<std::fs::File>, String> {
        Ok(None)
    }

    fn refused(_: &str) -> Result<Option<std::fs::File>, String> {
        Err("not admin-only".to_owned())
    }

    fn run(folder: &Path, check: FolderCheck) -> Vec<String> {
        let lines = RefCell::new(Vec::new());
        remove_leftovers(folder, check, &|t| lines.borrow_mut().push(t.to_owned()));
        lines.into_inner()
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn only_the_brokers_names_are_its_files() {
        for name in [
            "perfy-broker-0123456789abcdef.exe",
            "PERFY-BROKER-0123456789ABCDEF.EXE",
            "perfy-broker-4242.tmp",
        ] {
            assert!(is_broker_name(name), "{name}");
        }
        for name in [
            "perfy-broker.exe",
            "perfy-broker-.exe",
            "perfy-broker-.tmp",
            "perfy-broker-1.dll",
            "perfy-agent-1.exe",
            "x-perfy-broker-1.exe",
        ] {
            assert!(!is_broker_name(name), "{name}");
        }
    }

    /// The broker's files go; anything else stays and is named, and so does the folder that still holds it.
    #[test]
    fn only_plain_files_of_the_brokers_names_are_removed() {
        let s = Scratch::new("mixed");
        let folder = s.0.join(FOLDER_NAME);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("perfy-broker-0123456789abcdef.exe"), b"MZ").unwrap();
        std::fs::write(folder.join("PERFY-BROKER-77.TMP"), b"MZ").unwrap();
        std::fs::write(folder.join("notes.txt"), b"n").unwrap();
        std::fs::create_dir(folder.join("perfy-broker-1.exe")).unwrap();
        let lines = run(&folder, any);
        assert_eq!(
            names_in(&folder),
            ["notes.txt", "perfy-broker-1.exe"],
            "{lines:?}"
        );
        let folder_text = folder.to_str().unwrap();
        for kept in ["notes.txt", "perfy-broker-1.exe"] {
            assert!(
                lines
                    .iter()
                    .any(|l| l.starts_with("kept ") && l.contains(kept)),
                "{lines:?}"
            );
        }
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with(&format!("kept {folder_text}: "))),
            "{lines:?}"
        );
    }

    #[test]
    fn an_empty_folder_is_removed_and_a_missing_one_is_no_event() {
        let s = Scratch::new("empty");
        let folder = s.0.join(FOLDER_NAME);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("perfy-broker-0123456789abcdef.exe"), b"MZ").unwrap();
        run(&folder, any);
        assert!(!folder.exists());
        assert!(run(&folder, any).is_empty());
    }

    /// A folder that fails its check is left with everything in it, and named.
    #[test]
    fn a_folder_that_fails_its_check_is_left_untouched() {
        let s = Scratch::new("refused");
        let folder = s.0.join(FOLDER_NAME);
        std::fs::create_dir(&folder).unwrap();
        let copy = folder.join("perfy-broker-0123456789abcdef.exe");
        std::fs::write(&copy, b"MZ").unwrap();
        let lines = run(&folder, refused);
        assert!(copy.exists());
        assert!(
            lines.iter().any(|l| l.contains("not admin-only")),
            "{lines:?}"
        );
    }

    /// A junction in place of the folder is not entered: its target keeps its files.
    #[test]
    fn a_junction_in_place_of_the_folder_is_not_followed() {
        let s = Scratch::new("junction");
        let target = s.0.join("target");
        std::fs::create_dir(&target).unwrap();
        let copy = target.join("perfy-broker-0123456789abcdef.exe");
        std::fs::write(&copy, b"MZ").unwrap();
        let folder = s.0.join(FOLDER_NAME);
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&folder)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
        let lines = run(&folder, any);
        assert!(copy.exists());
        assert!(
            lines.iter().any(|l| l.contains("not a plain folder")),
            "{lines:?}"
        );
    }

    /// A copy still in use (opened without delete sharing) stays after the retry and is named; the folder stays.
    #[test]
    fn a_copy_in_use_is_kept_and_named() {
        use std::os::windows::fs::OpenOptionsExt;
        let s = Scratch::new("in-use");
        let folder = s.0.join(FOLDER_NAME);
        std::fs::create_dir(&folder).unwrap();
        let copy = folder.join("perfy-broker-0123456789abcdef.exe");
        std::fs::write(&copy, b"MZ").unwrap();
        // FILE_SHARE_READ only: no delete sharing.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&copy)
            .unwrap();
        let lines = run(&folder, any);
        drop(held);
        assert!(copy.exists());
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("kept ") && l.contains("perfy-broker-0123456789abcdef.exe")),
            "{lines:?}"
        );
        assert!(folder.exists());
    }

    /// The names and the folder are the broker's (`broker::helper_image`), and the check is the one it applies.
    #[test]
    fn the_names_and_the_check_are_the_brokers() {
        let broker = include_str!("../broker/helper_image.rs");
        for line in [
            "pub const FOLDER_NAME: &str = \"helpers\";",
            "const PREFIX: &str = \"perfy-broker-\";",
            "const SUFFIX: &str = \".exe\";",
            "const TEMP_SUFFIX: &str = \".tmp\";",
            "let handle = perfy_win::vendor::open_folder(folder).map_err(|e| e.to_string())?;",
            "perfy_win::vendor::check_folder(&handle, folder).map_err(|e| e.to_string())?;",
            "format!(r\"{}\\{FOLDER_NAME}\", super::host::INSTALL_DIR)",
        ] {
            assert!(
                broker.contains(line),
                "broker::helper_image no longer has {line}"
            );
        }
        assert_eq!(FOLDER_NAME, "helpers");
        assert_eq!((PREFIX, SUFFIXES), ("perfy-broker-", [".exe", ".tmp"]));
        let host = include_str!("../broker/host.rs");
        let install = super::super::plan::INSTALL_DIR.trim_end_matches('\\');
        assert!(host.contains(&format!("pub const INSTALL_DIR: &str = r\"{install}\";")));
        assert_eq!(
            production_folder(),
            PathBuf::from(r"C:\Program Files\Perfy\helpers")
        );
    }
}
