//! Test scratch folders under the temporary folder, removed when dropped (BC-3079): a test that left its folder
//! behind added one folder per gate run. A folder whose file stays open fails the test with its path instead.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A scratch folder at a path of its own; whatever was left there by an earlier run is removed first. The folder is
/// not created (some tests check what creates it).
pub struct Scratch(PathBuf);

impl Scratch {
    /// `perfy-<prefix>-<name>-<pid>` under the temporary folder.
    pub fn at(prefix: &str, name: &str) -> Scratch {
        let path =
            std::env::temp_dir().join(format!("perfy-{prefix}-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Scratch(path)
    }
}

impl std::ops::Deref for Scratch {
    type Target = PathBuf;

    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    /// Waits up to 5 s for the folder's files to be closed; a folder still held fails the test, unless it is
    /// already failing.
    fn drop(&mut self) {
        let start = Instant::now();
        loop {
            match std::fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(e) if start.elapsed() >= Duration::from_secs(5) => {
                    if !std::thread::panicking() {
                        panic!(
                            "the scratch folder {} was not removed: {e}; drop what keeps a file open in it first",
                            self.0.display()
                        );
                    }
                    return;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_folder_and_its_files_are_removed_on_drop() {
        let dir = Scratch::at("scratch", "dropped");
        std::fs::create_dir_all(dir.join("sub")).expect("create");
        std::fs::write(dir.join("sub").join("f.txt"), b"x").expect("write");
        let kept = dir.to_path_buf();
        drop(dir);
        assert!(!kept.exists());
    }

    #[test]
    fn a_folder_never_created_is_dropped_quietly() {
        let dir = Scratch::at("scratch", "never-created");
        let kept = dir.to_path_buf();
        drop(dir);
        assert!(!kept.exists());
    }
}
