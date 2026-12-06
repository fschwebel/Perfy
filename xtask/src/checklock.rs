//! The exclusive lock of `cargo xtask check` (BC-2916): one gate at a time per target directory, and (item 234)
//! one gate at a time on this PC: a second gate waits for the first ([`acquire_machine`]), so that two gates never
//! share the processors and fail each other's timing-sensitive tests.
//!
//! Two gates in one checkout share one `target` folder: they rebuild the same binaries and run the same test
//! executables, so each one makes the other fail (DLL initialisation errors 0xc0000142 in test processes) and
//! the red gate says nothing about the code. A gate whose shell was killed can keep running as an orphan and
//! collide with the next one.
//!
//! The lock is `xtask-check.lock` in the target directory, opened with share mode 0 and kept open until the
//! process ends; the operating system releases it when the process dies, so there is no stale lock to clean up.
//! The holder's process id and UTC start time go to the separate `xtask-check.owner` file (a refused run reads
//! it to say who holds the lock; the lock file itself cannot be read while it is held).
//!
//! R477-F1: `check --tree` also holds `xtask-tree.lock` in the checkout's git folder ([`acquire_tree`]) from before
//! it refills the gate worktree `<checkout>-gate` until it has written its record, so a second `--tree` of the same
//! checkout is refused at once instead of refilling the worktree under the running gate.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// `ERROR_SHARING_VIOLATION`: another handle holds the file with a share mode that excludes ours.
const ERROR_SHARING_VIOLATION: i32 = 32;

const LOCK_FILE: &str = "xtask-check.lock";
const OWNER_FILE: &str = "xtask-check.owner";

/// The lock and owner files of `check --tree` (R477-F1), in the checkout's git folder.
const TREE_LOCK_FILE: &str = "xtask-tree.lock";
const TREE_OWNER_FILE: &str = "xtask-tree.owner";

/// The lock and owner file names of [`acquire`] and [`acquire_machine`].
const CHECK_FILES: (&str, &str) = (LOCK_FILE, OWNER_FILE);

/// The target directory cargo builds into: `CARGO_TARGET_DIR` when set and not empty (relative to the current
/// folder, as cargo reads it), else `target` in the checkout. `build.target-dir` in a Cargo configuration file
/// is not read: this repository sets none (`envpins` checks the configuration files).
pub fn target_dir(repo: &Path) -> PathBuf {
    target_dir_from(std::env::var_os("CARGO_TARGET_DIR"), repo)
}

fn target_dir_from(variable: Option<std::ffi::OsString>, repo: &Path) -> PathBuf {
    match variable.filter(|v| !v.is_empty()) {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            std::path::absolute(&dir).unwrap_or(dir)
        }
        None => repo.join("target"),
    }
}

/// A held gate lock. Dropping it (or ending the process) releases it.
#[derive(Debug)]
pub struct CheckLock {
    _lock: File,
    owner: PathBuf,
}

impl Drop for CheckLock {
    fn drop(&mut self) {
        // Before the handle closes, so that a gate that takes the lock next never has its owner file removed.
        let _ = std::fs::remove_file(&self.owner);
    }
}

fn now_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    crate::perfycsv::utc_text(secs)
}

/// What the owner file says: `(pid, started)`, either part `None` when absent or unreadable.
fn parse_owner(text: &str) -> (Option<u32>, Option<String>) {
    let mut pid = None;
    let mut started = None;
    for line in text.lines() {
        match line.split_once('=') {
            Some(("pid", v)) => pid = v.trim().parse().ok(),
            Some(("started", v)) if !v.trim().is_empty() => started = Some(v.trim().to_owned()),
            _ => {}
        }
    }
    (pid, started)
}

fn refusal(owner_text: Option<&str>) -> String {
    let who = holder(owner_text);
    format!("another cargo xtask check is running in this checkout ({who}); wait for it or stop it")
}

/// Why a lock was not taken.
enum NotTaken {
    /// Another process holds it; the owner file's text, if readable.
    Held(Option<String>),
    Failed(String),
}

/// Takes the exclusive gate lock of `dir` (created when missing), or fails at once, without waiting, with a
/// message naming the holder.
pub fn acquire(dir: &Path) -> Result<CheckLock, String> {
    match try_acquire(dir, CHECK_FILES) {
        Ok(lock) => Ok(lock),
        Err(NotTaken::Held(owner)) => Err(refusal(owner.as_deref())),
        Err(NotTaken::Failed(e)) => Err(e),
    }
}

/// R477-F1: takes the `check --tree` lock of a checkout in `git_dir` (the checkout's git folder), or fails at once,
/// without waiting, with a message naming the holder.
pub fn acquire_tree(git_dir: &Path) -> Result<CheckLock, String> {
    match try_acquire(git_dir, (TREE_LOCK_FILE, TREE_OWNER_FILE)) {
        Ok(lock) => Ok(lock),
        Err(NotTaken::Held(owner)) => Err(format!(
            "another cargo xtask check --tree of this checkout is running ({}); wait for it or stop it",
            holder(owner.as_deref())
        )),
        Err(NotTaken::Failed(e)) => Err(e),
    }
}

/// The folder of the PC-wide gate lock (item 234): `%LOCALAPPDATA%\Perfy-dev\gate`, outside every checkout.
pub fn machine_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("Perfy-dev").join("gate"))
}

/// Takes the PC-wide gate lock in `dir`, waiting while another gate holds it (polled every `poll`); `waiting` is
/// called once, with the holder's description, when the gate has to wait.
pub fn acquire_machine(
    dir: &Path,
    poll: std::time::Duration,
    mut waiting: impl FnMut(&str),
) -> Result<CheckLock, String> {
    let mut told = false;
    loop {
        match try_acquire(dir, CHECK_FILES) {
            Ok(lock) => return Ok(lock),
            Err(NotTaken::Held(owner)) => {
                if !told {
                    waiting(&holder(owner.as_deref()));
                    told = true;
                }
                std::thread::sleep(poll);
            }
            Err(NotTaken::Failed(e)) => return Err(e),
        }
    }
}

/// The holder named from its owner file.
fn holder(owner_text: Option<&str>) -> String {
    match owner_text.map(parse_owner) {
        Some((Some(pid), Some(started))) => format!("pid {pid}, started {started}"),
        Some((Some(pid), None)) => format!("pid {pid}"),
        _ => "holder not identified".to_owned(),
    }
}

/// Takes the lock file `files.0` of `dir` and writes the owner file `files.1`.
fn try_acquire(dir: &Path, files: (&str, &str)) -> Result<CheckLock, NotTaken> {
    std::fs::create_dir_all(dir)
        .map_err(|e| NotTaken::Failed(format!("cannot create {}: {e}", dir.display())))?;
    let lock_path = dir.join(files.0);
    let owner = dir.join(files.1);
    let lock = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
            return Err(NotTaken::Held(std::fs::read_to_string(&owner).ok()));
        }
        Err(e) => {
            return Err(NotTaken::Failed(format!(
                "cannot open {}: {e}",
                lock_path.display()
            )));
        }
    };
    // Written after the lock is taken, replacing a dead holder's file. A failure here costs only the details
    // in a later refusal, never the gate.
    if let Ok(mut file) = File::create(&owner) {
        let _ = write!(file, "pid={}\nstarted={}\n", std::process::id(), now_utc());
    }
    Ok(CheckLock { _lock: lock, owner })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    /// A scratch folder, removed when dropped: declared first, it is dropped after the locks taken in it
    /// (BC-3079).
    fn scratch(name: &str) -> crate::scratch::Scratch {
        crate::scratch::Scratch::at("xtask-lock", name)
    }

    #[test]
    fn a_second_lock_on_the_same_directory_is_refused_with_the_holders_details() {
        let dir = scratch("refused");
        let _first = acquire(&dir).expect("the first lock");
        let error = acquire(&dir).expect_err("the second lock is refused");
        assert!(
            error.starts_with("another cargo xtask check is running in this checkout (pid "),
            "{error}"
        );
        assert!(
            error.contains(&format!("pid {},", std::process::id())),
            "{error}"
        );
        assert!(error.contains(", started 20"), "{error}");
        assert!(error.ends_with("); wait for it or stop it"), "{error}");
    }

    /// Item 234: the PC-wide lock waits for the holder (it says so once) and is taken when the holder lets go.
    #[test]
    fn the_machine_lock_waits_for_the_holder() {
        let dir = scratch("machine");
        let first = acquire(&dir).expect("the first lock");
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter_dir = dir.to_path_buf();
        let waiter = std::thread::spawn(move || {
            let mut told = Vec::new();
            let lock = acquire_machine(&waiter_dir, std::time::Duration::from_millis(20), |who| {
                told.push(who.to_owned());
                let _ = tx.send(());
            });
            (lock.is_ok(), told)
        });
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("the second gate says it waits");
        drop(first);
        let (taken, told) = waiter.join().expect("the waiter ends");
        assert!(taken);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with("pid "), "{told:?}");
    }

    /// R477-F1: a second `--tree` of a checkout is refused at once with the holder; the gate lock of the same
    /// folder is another lock.
    #[test]
    fn a_second_tree_lock_is_refused_and_the_gate_lock_is_another_one() {
        let dir = scratch("tree");
        let first = acquire_tree(&dir).expect("the first tree lock");
        let error = acquire_tree(&dir).expect_err("the second tree lock is refused");
        assert!(
            error.starts_with(&format!(
                "another cargo xtask check --tree of this checkout is running (pid {},",
                std::process::id()
            )),
            "{error}"
        );
        let gate = acquire(&dir);
        assert!(gate.is_ok(), "{gate:?}");
        drop((first, gate));
        assert!(acquire_tree(&dir).is_ok());
    }

    #[test]
    fn the_lock_is_free_again_once_the_first_is_dropped() {
        let dir = scratch("dropped");
        drop(acquire(&dir).expect("the first lock"));
        let second = acquire(&dir);
        assert!(second.is_ok(), "{second:?}");
        drop(second);
    }

    #[test]
    fn different_directories_do_not_block_each_other() {
        let (a, b) = (scratch("dir-a"), scratch("dir-b"));
        let first = acquire(&a).expect("the lock of the first directory");
        let second = acquire(&b);
        assert!(second.is_ok(), "{second:?}");
        drop((first, second));
    }

    #[test]
    fn a_lock_held_by_another_process_is_refused_and_freed_when_that_process_dies() {
        let dir = scratch("process");
        std::fs::create_dir_all(&dir).expect("create the folder");
        let lock_path = dir.join(LOCK_FILE);
        let script = "$f = [System.IO.File]::Open($env:PERFY_LOCK_PATH, 'OpenOrCreate', 'ReadWrite', 'None'); \
                      [Console]::Out.WriteLine('held'); Start-Sleep -Seconds 120";
        let mut child = crate::powershell::shell_command("pwsh.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("PERFY_LOCK_PATH", &lock_path)
            .stdout(Stdio::piped())
            .spawn()
            .expect("run pwsh.exe (the gate needs it too)");
        let mut line = String::new();
        let stdout = child.stdout.take().expect("child stdout");
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read the child's line");
        assert_eq!(line.trim(), "held", "the child holds the lock");
        let refused = acquire(&dir);
        child.kill().expect("kill the holder");
        child.wait().expect("wait for the holder");
        let after = acquire(&dir);
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.starts_with("another cargo xtask check is running")),
            "{refused:?}"
        );
        assert!(after.is_ok(), "{after:?}");
    }

    #[test]
    fn a_refusal_without_an_owner_file_still_says_what_is_wrong() {
        assert_eq!(
            refusal(None),
            "another cargo xtask check is running in this checkout (holder not identified); wait for it or stop it"
        );
        assert_eq!(
            refusal(Some("pid=41\nstarted=2026-11-08T01:02:03Z\n")),
            "another cargo xtask check is running in this checkout (pid 41, started 2026-11-08T01:02:03Z); wait for it or stop it"
        );
        assert!(refusal(Some("garbage")).contains("holder not identified"));
    }

    #[test]
    fn the_target_directory_is_cargos_variable_or_the_checkouts_target() {
        let repo = Path::new("C:\\repo");
        assert_eq!(target_dir_from(None, repo), repo.join("target"));
        assert_eq!(
            target_dir_from(Some(std::ffi::OsString::new()), repo),
            repo.join("target")
        );
        assert_eq!(
            target_dir_from(Some("D:\\build".into()), repo),
            PathBuf::from("D:\\build")
        );
    }
}
