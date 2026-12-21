//! Fixtures built once per build of a test executable and copied by each test that uses them (item 510).
//!
//! Nextest runs every test in a process of its own, so a fixture that several tests share (a sealed store, a
//! replayed week) cannot stay in memory from one test to the next. [`copy_into`] keeps it on disk: the first test
//! that asks for a template builds it while it holds an exclusive lock on the template's lock file, a test that
//! asks meanwhile waits for the lock, and each test copies the finished files into its own directory, so the tests
//! stay independent and can run in parallel. The tests of one template are put in a test group of one thread in
//! `.config/nextest.toml`, so that they wait for the build outside the test threads.
//!
//! The templates live beside the test executable, in a folder named after the executable's size and modification
//! time: a rebuilt executable never reads the templates of an earlier build, and the folders of earlier builds are
//! removed when the folder of the new one is created.

use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The folder, inside a build's folder, of the lock files (one per template, named as the template).
const LOCKS: &str = ".locks";
/// The folder, inside a build's folder, where a template is made before it is renamed to its name.
const PARTIAL: &str = ".partial";

/// Copies the files of the template `name` into `dest`, an existing folder; if no test of this build of the test
/// executable made the template yet, `build` makes it first, in an empty folder it receives.
///
/// `name` (letters, digits, `-`, `_` and `.`, starting with a letter or a digit) names one fixture, every parameter
/// of `build` included. `build` closes every file it opened in its folder before it returns (a database
/// connection included), so that the folder can be renamed and copied whole. A `build` that panics leaves no
/// template: the next test that asks for it builds it again.
pub fn copy_into(name: &str, dest: &Path, build: impl FnOnce(&Path)) {
    let exe = std::env::current_exe().expect("test executable path");
    let (root, stamp) = location(&exe);
    copy_from(&root, &stamp, name, dest, build);
}

/// The templates' folder of the test executable `exe`, and the stamp of its build (its size and modification
/// time, in hexadecimal).
pub fn location(exe: &Path) -> (PathBuf, String) {
    let meta = fs::metadata(exe).expect("test executable metadata");
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("tests");
    (
        exe.with_file_name(format!("{stem}.templates")),
        format!("{:x}-{modified:x}", meta.len()),
    )
}

/// [`copy_into`] with the templates' folder `root` and the build's `stamp` given.
pub fn copy_from(root: &Path, stamp: &str, name: &str, dest: &Path, build: impl FnOnce(&Path)) {
    assert!(
        valid(name) && valid(stamp),
        "template {name:?} of build {stamp:?}: letters, digits, '-', '_' and '.' only, starting with a letter \
         or a digit"
    );
    let folder = root.join(stamp);
    fs::create_dir_all(root).expect("templates folder");
    match fs::create_dir(&folder) {
        Ok(()) => remove_earlier_builds(root, stamp),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => panic!("templates folder {}: {e}", folder.display()),
    }
    fs::create_dir_all(folder.join(LOCKS)).expect("templates lock folder");
    let template = {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(folder.join(LOCKS).join(name))
            .expect("template lock file");
        lock.lock().expect("lock the template");
        // The lock is released when the file is closed, at the end of this block or by the unwinding of a panic.
        made(&folder, name, build)
    };
    copy_dir(&template, dest);
}

fn valid(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The folder of the template `name` in the build's `folder`, made by `build` if it does not exist. Called with the
/// template's lock held.
fn made(folder: &Path, name: &str, build: impl FnOnce(&Path)) -> PathBuf {
    let done = folder.join(name);
    if !done.is_dir() {
        let partial = folder.join(PARTIAL).join(name);
        // What a build that panicked left.
        crate::tempdir::remove_test_dir(&partial);
        fs::create_dir_all(&partial).expect("template build folder");
        build(&partial);
        if let Err(e) = rename_within(&partial, &done, crate::tempdir::REMOVE_WITHIN) {
            panic!(
                "template {name}: {e}; the build must close every file it opened in {}",
                partial.display()
            );
        }
    }
    done
}

/// Renames `from` to `to`, retrying until `budget` has passed: a file of the folder that another process opened
/// for a moment (a scan of a new file) makes the rename fail until it is closed.
fn rename_within(from: &Path, to: &Path, budget: std::time::Duration) -> std::io::Result<()> {
    let start = std::time::Instant::now();
    let mut pause = std::time::Duration::from_millis(5);
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if start.elapsed() >= budget => return Err(e),
            Err(_) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(std::time::Duration::from_millis(100));
            }
        }
    }
}

/// Removes the templates of the builds of the test executable other than `stamp`, the current one (best effort: a
/// folder that cannot be removed now is removed when the next build's folder is created).
fn remove_earlier_builds(root: &Path, stamp: &str) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name() != stamp {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Copies every file and folder of `from` into `to`, which exists.
fn copy_dir(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).expect("template folder") {
        let entry = entry.expect("template entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("template entry type").is_dir() {
            fs::create_dir_all(&target).expect("copied folder");
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copied file");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestDir;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A build that writes `content` to `data\fixture.txt` and counts its calls in `builds`.
    fn writing<'a>(builds: &'a AtomicUsize, content: &'a str) -> impl FnOnce(&Path) + 'a {
        move |into: &Path| {
            builds.fetch_add(1, Ordering::SeqCst);
            fs::create_dir(into.join("data")).expect("folder");
            fs::write(into.join("data").join("fixture.txt"), content).expect("file");
        }
    }

    fn read(dest: &TestDir) -> String {
        fs::read_to_string(dest.join("data").join("fixture.txt")).expect("copied file")
    }

    #[test]
    fn a_template_is_built_once_and_copied_into_each_destination() {
        let root = TestDir::new("template-once");
        let builds = AtomicUsize::new(0);
        let (a, b) = (
            TestDir::new("template-once-a"),
            TestDir::new("template-once-b"),
        );
        copy_from(root.path(), "1-2", "store", a.path(), writing(&builds, "x"));
        copy_from(root.path(), "1-2", "store", b.path(), writing(&builds, "y"));
        assert_eq!(
            (builds.load(Ordering::SeqCst), read(&a), read(&b)),
            (1, "x".to_owned(), "x".to_owned())
        );
    }

    /// The lock serializes the tests that ask at the same time (here threads, under nextest processes): one builds,
    /// the others wait for it and copy its files.
    #[test]
    fn tests_that_ask_at_the_same_time_build_it_once() {
        let root = TestDir::new("template-race");
        let builds = AtomicUsize::new(0);
        let dests: Vec<TestDir> = (0..8).map(|_| TestDir::new("template-race-dest")).collect();
        std::thread::scope(|s| {
            for dest in &dests {
                let (root, builds) = (root.path(), &builds);
                s.spawn(move || {
                    copy_from(root, "1-2", "store", dest.path(), |into: &Path| {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        writing(builds, "x")(into);
                    });
                });
            }
        });
        let copies: Vec<String> = dests.iter().map(read).collect();
        assert_eq!(
            (builds.load(Ordering::SeqCst), copies),
            (1, vec!["x".to_owned(); 8])
        );
    }

    /// Each template has a lock of its own: a template asked for while another one is being built does not wait
    /// for that build.
    #[test]
    fn a_template_is_made_while_another_one_is_being_built() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let root = TestDir::new("template-two");
        let (a, b) = (
            TestDir::new("template-two-a"),
            TestDir::new("template-two-b"),
        );
        let (root, a, b) = (root.path(), a.path(), b.path());
        let (started, building) = channel();
        let (release, released) = channel::<()>();
        let (made, b_made) = channel();
        let made_meanwhile = std::thread::scope(|s| {
            s.spawn(move || {
                copy_from(root, "1-2", "a", a, move |_: &Path| {
                    started.send(()).expect("a is being built");
                    let _ = released.recv_timeout(Duration::from_secs(30));
                });
            });
            building.recv().expect("a is being built");
            s.spawn(move || {
                copy_from(root, "1-2", "b", b, |_: &Path| {});
                made.send(()).expect("b is made");
            });
            let meanwhile = b_made.recv_timeout(Duration::from_secs(10)).is_ok();
            release.send(()).expect("release a");
            meanwhile
        });
        assert!(
            made_meanwhile,
            "template b waited for the build of template a"
        );
    }

    #[test]
    fn a_build_that_panics_leaves_no_template_and_the_next_test_builds_it() {
        let root = TestDir::new("template-panic");
        let dest = TestDir::new("template-panic-dest");
        let failed = std::panic::catch_unwind(|| {
            copy_from(root.path(), "1-2", "store", dest.path(), |into: &Path| {
                fs::write(into.join("half.txt"), "half").expect("file");
                panic!("the build fails");
            });
        });
        let builds = AtomicUsize::new(0);
        copy_from(
            root.path(),
            "1-2",
            "store",
            dest.path(),
            writing(&builds, "x"),
        );
        assert_eq!(
            (
                failed.is_err(),
                builds.load(Ordering::SeqCst),
                dest.join("half.txt").exists()
            ),
            (true, 1, false)
        );
    }

    #[test]
    fn a_new_build_removes_the_templates_of_the_earlier_one() {
        let root = TestDir::new("template-stamp");
        let dest = TestDir::new("template-stamp-dest");
        let builds = AtomicUsize::new(0);
        copy_from(
            root.path(),
            "1-2",
            "store",
            dest.path(),
            writing(&builds, "old"),
        );
        copy_from(
            root.path(),
            "1-3",
            "store",
            dest.path(),
            writing(&builds, "new"),
        );
        assert_eq!(
            (
                builds.load(Ordering::SeqCst),
                read(&dest),
                root.join("1-2").exists(),
                root.join("1-3").join("store").is_dir()
            ),
            (2, "new".to_owned(), false, true)
        );
    }

    #[test]
    fn a_copy_changed_by_its_test_leaves_the_template_as_built() {
        let root = TestDir::new("template-copy");
        let builds = AtomicUsize::new(0);
        let a = TestDir::new("template-copy-a");
        copy_from(root.path(), "1-2", "store", a.path(), writing(&builds, "x"));
        fs::write(a.join("data").join("fixture.txt"), "changed").expect("change the copy");
        let b = TestDir::new("template-copy-b");
        copy_from(root.path(), "1-2", "store", b.path(), writing(&builds, "y"));
        assert_eq!(read(&b), "x");
    }

    #[test]
    fn the_stamp_changes_with_the_executable() {
        let dir = TestDir::new("template-location");
        let exe = dir.join("t-0123.exe");
        fs::write(&exe, b"one").expect("exe");
        let first = location(&exe);
        fs::write(&exe, b"build two").expect("exe");
        let second = location(&exe);
        assert_eq!(
            (first.0 == second.0, first.1 == second.1, first.0),
            (true, false, dir.join("t-0123.templates"))
        );
    }

    #[test]
    fn a_name_that_is_not_a_plain_file_name_is_refused() {
        let root = TestDir::new("template-name");
        let dest = TestDir::new("template-name-dest");
        let refused: Vec<bool> = ["../store", "a\\b", ".partial", "", "store"]
            .iter()
            .map(|name| {
                std::panic::catch_unwind(|| {
                    copy_from(root.path(), "1-2", name, dest.path(), |_: &Path| {});
                })
                .is_err()
            })
            .collect();
        assert_eq!(refused, [true, true, true, true, false]);
    }
}
