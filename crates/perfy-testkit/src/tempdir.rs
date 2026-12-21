//! Unique temporary directories, removed when dropped.
//!
//! On Windows a directory cannot be removed while a file in it is open: a store, a writer thread that closes its
//! database after the test dropped its handle, or a loaded module keeps it. The removal is retried for
//! [`REMOVE_WITHIN`], which covers a thread that is still closing; a directory still held after that fails the test
//! (BC-3079), so a test that leaves its directory behind in the temporary folder is found at the gate instead of
//! adding one folder per run.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// How long a drop waits for the directory's files to be closed.
pub const REMOVE_WITHIN: Duration = Duration::from_secs(5);

/// A fresh directory under the system temporary folder, named from the process id, a per-process counter
/// and the current time, so that parallel tests and parallel test processes never share it.
#[derive(Debug)]
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    /// Creates the directory. `label` (letters, digits, `-`) makes failures easier to trace.
    pub fn new(label: &str) -> Self {
        Self::new_in(&std::env::temp_dir(), label)
    }

    /// [`TestDir::new`] in the existing folder `base` instead of the system temporary folder.
    pub(crate) fn new_in(base: &Path, label: &str) -> Self {
        let clean: String = label
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(32)
            .collect();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!(
            "perfy-test-{clean}-{}-{n}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&path).expect("create test directory");
        TestDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A path inside the directory.
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        remove_test_dir(&self.path);
    }
}

/// Removes a test's directory, waiting up to [`REMOVE_WITHIN`] for its files to be closed. A directory still held
/// then fails the test with its path, unless the test is already failing (a second panic would abort the process).
pub fn remove_test_dir(path: &Path) {
    if let Err(e) = remove_within(path, REMOVE_WITHIN)
        && !std::thread::panicking()
    {
        panic!("{e}");
    }
}

/// Removes `path` and everything in it, retrying until `budget` has passed; an absent path is removed already.
pub fn remove_within(path: &Path, budget: Duration) -> Result<(), String> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(5);
    loop {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if start.elapsed() >= budget => {
                return Err(format!(
                    "the test directory {} was not removed within {} ms: {e}; drop what keeps a file open in it \
                     (a store, a writer thread, a loaded module, a lock) before the directory",
                    path.display(),
                    budget.as_millis()
                ));
            }
            Err(_) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(100));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    /// Opens a new file as SQLite opens its database: shared for reading and writing, not for deletion (std's
    /// default shares deletion, and such a file would not keep the directory).
    fn hold(path: &Path) -> std::fs::File {
        const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ_WRITE)
            .open(path)
            .expect("create")
    }

    #[test]
    fn directories_are_unique_and_removed_on_drop() {
        let a = TestDir::new("unique");
        let b = TestDir::new("unique");
        assert_ne!(a.path(), b.path());
        std::fs::write(a.join("f.txt"), b"x").expect("write");
        let kept = a.path().to_path_buf();
        drop(a);
        assert!(!kept.exists());
    }

    /// BC-3079: a file another thread closes shortly after the drop (a writer thread that ends after its handle
    /// was dropped) does not leave the directory behind.
    #[test]
    fn a_directory_whose_file_is_closed_shortly_after_is_removed() {
        let dir = TestDir::new("closed-later");
        let file = hold(&dir.join("held.db"));
        let kept = dir.path().to_path_buf();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(file);
        });
        drop(dir);
        closer.join().expect("closer");
        assert!(!kept.exists());
    }

    /// BC-3079: a file still open when the wait ends is an error naming the directory, not a silent leftover.
    #[test]
    fn a_directory_still_held_after_the_wait_is_an_error_naming_it() {
        let path = std::env::temp_dir().join(format!(
            "perfy-test-held-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("create");
        let file = hold(&path.join("held.db"));
        let error = remove_within(&path, Duration::from_millis(50));
        drop(file);
        let cleaned = remove_within(&path, Duration::from_millis(50));
        let error = error.expect_err("an open file keeps the directory");
        assert!(
            error.starts_with(&format!(
                "the test directory {} was not removed within 50 ms: ",
                path.display()
            )),
            "{error}"
        );
        assert_eq!(cleaned, Ok(()));
    }

    #[test]
    fn an_absent_directory_counts_as_removed() {
        let path = std::env::temp_dir().join(format!("perfy-test-absent-{}", std::process::id()));
        assert_eq!(remove_within(&path, Duration::ZERO), Ok(()));
    }
}
