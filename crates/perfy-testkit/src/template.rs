//! Fixtures built once per build of a test executable and copied by each test that uses them (item 510).
//!
//! Nextest runs every test in a process of its own, so a fixture that several tests share (a sealed store, a
//! replayed week) cannot stay in memory from one test to the next. [`copy_into`] keeps it on disk: the first test
//! that asks for a template builds it while it holds an exclusive lock on the template's lock file, a test that
//! asks meanwhile waits for the lock, and each test copies the finished files into its own directory, so the tests
//! stay independent and can run in parallel. The tests of a template are put in a test group of one thread in
//! `.config/nextest.toml`, so that they wait for the build outside the test threads. A group's override lists its
//! tests by name, so [`copy_into`] fails at once, under nextest, a test that runs outside the groups its template
//! names (BC-3450): a new or renamed test would otherwise wait for the build in a test thread without an error.
//!
//! The templates live beside the test executable, in a folder named after the executable's size and modification
//! time: a rebuilt executable never reads the templates of an earlier build, and the folders of earlier builds are
//! removed when the folder of the new one is created. A build runs in a directory of its own under the system
//! temporary folder, and its files are then copied beside the executable: the path of the build folder grows with
//! the checkout's, and SQLite cannot open a file whose path has 260 characters or more (BC-3335).
//!
//! A build that does not finish (it panics, or its test is stopped, for example at nextest's time limit) is not
//! tried again in the same run of the tests: each other test of the run that asks for the template fails at once and
//! names that earlier attempt, instead of building it in turn, each until its own time limit (BC-91). The next run
//! builds it again.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::TestDir;

/// The folder, inside a build's folder, of the lock files (one per template, named as the template). A lock file
/// holds the run of the attempt to build its template while that attempt has not finished.
const LOCKS: &str = ".locks";
/// The folder, inside a build's folder, where a template's files are copied before it is renamed to its name.
const PARTIAL: &str = ".partial";

/// Copies the files of the template `name` into `dest`, an existing folder; if no test of this build of the test
/// executable made the template yet, `build` makes it first, in an empty folder it receives (under the system
/// temporary folder).
///
/// `name` names one fixture, every parameter of `build` included: lower-case letters, digits, `-`, `_` and `.`,
/// starting with a letter or a digit and not ending with `.`, and not a Windows device name (`con`, `nul`,
/// `com1`...), so that Windows keeps every name in a folder of its own. `build` closes every file it opened in its
/// folder before it returns (a database connection included), so that its files are copied whole; a file still
/// open fails the test. A `build` that panics leaves no template, and the other tests of the run that ask for it
/// fail at once.
///
/// `groups` names the nextest test groups (`.config/nextest.toml`) in which the tests that copy the template run:
/// its own group, and the group of another template that a test copies beside it (a test runs in one group). Under
/// nextest a test that runs in none of them fails at once, before the template is built or copied.
pub fn copy_into(name: &str, groups: &[&str], dest: &Path, build: impl FnOnce(&Path)) {
    in_groups(name, groups, std::env::var(GROUP_VARIABLE).ok().as_deref());
    let exe = std::env::current_exe().expect("test executable path");
    let (root, stamp) = location(&exe);
    copy_from(&root, &stamp, name, dest, build);
}

/// The variable in which nextest gives a test the name of its test group (`@global` for a test in none).
const GROUP_VARIABLE: &str = "NEXTEST_TEST_GROUP";

/// Fails a test that copies the template `name` while it runs in the test group `running` (`None`: not under
/// nextest, which is not checked) when `running` is none of `groups`.
fn in_groups(name: &str, groups: &[&str], running: Option<&str>) {
    if let Some(running) = running {
        assert!(
            groups.contains(&running),
            "a test that copies the template {name} runs in one of its nextest test groups {groups:?}, not in \
             {running}: add the test to that group's override in .config/nextest.toml"
        );
    }
}

/// The templates' folder of the test executable `exe`, and the stamp of its build (its size and modification
/// time, in hexadecimal). A modification time that cannot be read fails the test: the size alone does not tell two
/// builds apart.
pub fn location(exe: &Path) -> (PathBuf, String) {
    let meta = fs::metadata(exe).expect("test executable metadata");
    let modified = meta
        .modified()
        .expect("test executable modification time")
        .duration_since(UNIX_EPOCH)
        .expect("test executable modified after 1970")
        .as_nanos();
    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("tests");
    (
        exe.with_file_name(format!("{stem}.templates")),
        format!("{:x}-{modified:x}", meta.len()),
    )
}

/// [`copy_into`] with the templates' folder `root` and the build's `stamp` given.
pub fn copy_from(root: &Path, stamp: &str, name: &str, dest: &Path, build: impl FnOnce(&Path)) {
    Templates {
        root: root.to_path_buf(),
        stamp: stamp.to_owned(),
        run: run(),
        scratch: std::env::temp_dir(),
    }
    .copy(name, dest, build);
}

/// The run of the tests that this process belongs to. Under nextest, which runs each test in a process of its own:
/// the run's id with the attempt (a retried test may build again) and the stress iteration. Otherwise this process
/// (`cargo test` runs the tests of a binary in one process), with the time of the first call, since a process id
/// can be given again to a later process.
fn run() -> String {
    match std::env::var("NEXTEST_RUN_ID") {
        Ok(id) => format!(
            "nextest-{id}-attempt-{}-stress-{}",
            std::env::var("NEXTEST_ATTEMPT").unwrap_or_default(),
            std::env::var("NEXTEST_STRESS_CURRENT").unwrap_or_default()
        ),
        Err(_) => {
            static PROCESS: OnceLock<String> = OnceLock::new();
            PROCESS
                .get_or_init(|| {
                    let nanos = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_nanos());
                    format!("process-{}-{nanos}", std::process::id())
                })
                .clone()
        }
    }
}

/// The templates of one build of a test executable, as one run of its tests asks for them.
struct Templates {
    /// The templates' folder of the test executable ([`location`]).
    root: PathBuf,
    /// The stamp of the build ([`location`]): the name of its folder in `root`.
    stamp: String,
    /// The run of the tests that asks ([`run`]).
    run: String,
    /// The folder under which a build runs, in a directory of its own.
    scratch: PathBuf,
}

impl Templates {
    fn copy(&self, name: &str, dest: &Path, build: impl FnOnce(&Path)) {
        assert!(
            plain(name) && plain(&self.stamp),
            "template {name:?} of build {:?} is not a plain name: lower-case letters, digits, '-', '_' and '.' \
             only, starting with a letter or a digit, not ending with '.', and not a Windows device name (con, prn, \
             aux, nul, com0 to com9, lpt0 to lpt9)",
            self.stamp
        );
        let folder = self.root.join(&self.stamp);
        fs::create_dir_all(&self.root).expect("templates folder");
        match fs::create_dir(&folder) {
            Ok(()) => remove_earlier_builds(&self.root, &self.stamp),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => panic!("templates folder {}: {e}", folder.display()),
        }
        fs::create_dir_all(folder.join(LOCKS)).expect("templates lock folder");
        let template = {
            let mut lock = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(folder.join(LOCKS).join(name))
                .expect("template lock file");
            lock.lock().expect("lock the template");
            // The lock is released when the file is closed: at the end of this block, by the unwinding of a panic,
            // or by Windows when the process is stopped.
            self.made(&folder, &mut lock, name, build)
        };
        copy_dir(&template, dest);
    }

    /// The folder of the template `name` in the build's `folder`, made by `build` if it does not exist. Called with
    /// the template's lock held; `lock` holds the run of an attempt from its start to its end.
    fn made(
        &self,
        folder: &Path,
        lock: &mut File,
        name: &str,
        build: impl FnOnce(&Path),
    ) -> PathBuf {
        let done = folder.join(name);
        if done.is_dir() {
            return done;
        }
        let mut attempt = Vec::new();
        lock.read_to_end(&mut attempt)
            .expect("read the template's lock file");
        assert!(
            attempt != self.run.as_bytes(),
            "template {name}: a test of this run started to build it and did not finish (its build panicked, or \
             the test was stopped, for example at its time limit); the output of that test gives the cause, and \
             the next run builds the template again"
        );
        record(lock, &self.run);
        let partial = folder.join(PARTIAL).join(name);
        // What an attempt of an earlier run left.
        crate::tempdir::remove_test_dir(&partial);
        let scratch = TestDir::new_in(&self.scratch, &format!("template-{name}"));
        build(scratch.path());
        fs::create_dir_all(&partial).expect("template folder");
        copy_dir(scratch.path(), &partial);
        // Waits for the build's files to be closed: a file still open fails the test before the template is made.
        drop(scratch);
        if let Err(e) = rename_within(&partial, &done, crate::tempdir::REMOVE_WITHIN) {
            panic!("template {name}: {e}");
        }
        record(lock, "");
        done
    }
}

/// Replaces the content of the template's lock file with `run` (empty: no attempt under way).
fn record(lock: &mut File, run: &str) {
    lock.set_len(0).expect("clear the template's lock file");
    lock.seek(SeekFrom::Start(0))
        .expect("rewind the template's lock file");
    lock.write_all(run.as_bytes())
        .expect("write the template's lock file");
}

/// A name that Windows keeps apart from every other plain name in a folder: lower-case ASCII letters, digits, `-`,
/// `_` and `.`, starting with a letter or a digit and not ending with `.` (Windows compares names without case and
/// drops a final dot), whose part before the first `.` is not a device name (`con`, `prn`, `aux`, `nul`, `com0` to
/// `com9`, `lpt0` to `lpt9`), which Windows opens as the device.
fn plain(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && !name.ends_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
        && !matches!(stem, "con" | "prn" | "aux" | "nul")
        && !matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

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

    /// The templates of the build `1-2` in `base\templates`, as the run `run` asks for them, built under `base`.
    fn templates(base: &Path, run: &str) -> Templates {
        Templates {
            root: base.join("templates"),
            stamp: "1-2".to_owned(),
            run: run.to_owned(),
            scratch: base.to_path_buf(),
        }
    }

    /// A build that writes `half.txt`, then panics.
    fn panicking(into: &Path) {
        fs::write(into.join("half.txt"), "half").expect("file");
        panic!("the build fails");
    }

    /// The message of the panic of `f`, if it panics.
    fn panic_message(f: impl FnOnce()) -> Option<String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
            .err()
            .map(|p| {
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_default()
            })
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
                        std::thread::sleep(Duration::from_millis(50));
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

    /// Review 510-tests-1: the build runs under the system temporary folder whatever the length of the templates'
    /// folder (beside the test executable, in the build folder), so that SQLite can open the files it makes.
    #[test]
    fn the_build_runs_under_the_temporary_folder_whatever_the_templates_folder() {
        let base = TestDir::new("template-long");
        let root = base.path().join("t".repeat(200)).join("u".repeat(200));
        let dest = TestDir::new("template-long-dest");
        let mut built_in = PathBuf::new();
        copy_from(&root, "1-2", "store", dest.path(), |into: &Path| {
            built_in = into.to_path_buf();
        });
        assert_eq!(built_in.parent(), Some(std::env::temp_dir().as_path()));
    }

    #[test]
    fn a_build_that_panics_leaves_no_template() {
        let base = TestDir::new("template-panic");
        let dest = TestDir::new("template-panic-dest");
        let failed =
            panic_message(|| templates(base.path(), "run-1").copy("store", dest.path(), panicking));
        assert_eq!(
            (
                failed.as_deref(),
                base.join("templates").join("1-2").join("store").exists()
            ),
            (Some("the build fails"), false)
        );
    }

    /// Review 510-robustness-1: after a build that did not finish, the other tests of the run that ask for the
    /// template fail at once, naming the earlier attempt, instead of building it again in turn.
    #[test]
    fn the_other_tests_of_a_run_fail_at_once_after_a_build_that_did_not_finish() {
        let base = TestDir::new("template-run");
        let dest = TestDir::new("template-run-dest");
        let _ =
            panic_message(|| templates(base.path(), "run-1").copy("store", dest.path(), panicking));
        let builds = AtomicUsize::new(0);
        let failed = panic_message(|| {
            templates(base.path(), "run-1").copy("store", dest.path(), writing(&builds, "x"));
        });
        assert_eq!(
            (
                failed.is_some_and(
                    |m| m.contains("a test of this run started to build it and did not finish")
                ),
                builds.load(Ordering::SeqCst)
            ),
            (true, 0)
        );
    }

    /// A template that an earlier run did not finish is built by the next run, without the files of the attempt.
    #[test]
    fn a_later_run_builds_a_template_an_earlier_run_did_not_finish() {
        let base = TestDir::new("template-rerun");
        let dest = TestDir::new("template-rerun-dest");
        let _ =
            panic_message(|| templates(base.path(), "run-1").copy("store", dest.path(), panicking));
        let builds = AtomicUsize::new(0);
        templates(base.path(), "run-2").copy("store", dest.path(), writing(&builds, "x"));
        assert_eq!(
            (
                builds.load(Ordering::SeqCst),
                read(&dest),
                dest.join("half.txt").exists()
            ),
            (1, "x".to_owned(), false)
        );
    }

    /// Set by [`a_build_stopped_with_its_process_fails_the_rest_of_its_run_at_once`] for its child: the folder of
    /// the templates' test.
    const STOPPED_BASE: &str = "PERFY_TESTKIT_TEMPLATE_STOPPED_BASE";

    /// The child process of [`a_build_stopped_with_its_process_fails_the_rest_of_its_run_at_once`]: builds the
    /// template `store` of the run `run-stopped`, writes `started` and waits to be stopped. Without
    /// [`STOPPED_BASE`] it does nothing.
    #[test]
    fn stopped_build_child() {
        let Ok(base) = std::env::var(STOPPED_BASE) else {
            return; // Only the test below runs this, as its child.
        };
        let base = PathBuf::from(base);
        let dest = TestDir::new_in(&base, "dest");
        templates(&base, "run-stopped").copy("store", dest.path(), |into: &Path| {
            fs::write(into.join("half.txt"), "half").expect("file");
            fs::write(base.join("started"), "").expect("started");
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    /// Review 510-robustness-1: a build whose test is stopped (here its process is ended, as nextest ends a test at
    /// its time limit) makes the next test of its run fail at once instead of building the template again.
    #[test]
    fn a_build_stopped_with_its_process_fails_the_rest_of_its_run_at_once() {
        let base = TestDir::new("template-stopped");
        let mut child =
            std::process::Command::new(std::env::current_exe().expect("test executable"))
                .args(["template::tests::stopped_build_child", "--exact"])
                .env(STOPPED_BASE, base.path())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("start the child");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !base.join("started").exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let started = base.join("started").exists();
        let _ = child.kill();
        child.wait().expect("the child ended");
        let builds = AtomicUsize::new(0);
        let dest = TestDir::new("template-stopped-dest");
        let failed = panic_message(|| {
            templates(base.path(), "run-stopped").copy("store", dest.path(), writing(&builds, "x"));
        });
        assert_eq!(
            (
                started,
                failed.is_some_and(|m| m.contains("did not finish")),
                builds.load(Ordering::SeqCst)
            ),
            (true, true, 0)
        );
    }

    /// Set by [`only_a_test_outside_the_groups_of_its_template_is_stopped_before_the_build`] for its child: the
    /// folder of the test.
    const GROUP_BASE: &str = "PERFY_TESTKIT_TEMPLATE_GROUP_BASE";
    /// Set with [`GROUP_BASE`]: the template the child asks for, one per child, since the attempt of a build that
    /// panicked fails the next test of its run that asks for the same template.
    const GROUP_TEMPLATE: &str = "PERFY_TESTKIT_TEMPLATE_GROUP_NAME";

    /// The child process of [`only_a_test_outside_the_groups_of_its_template_is_stopped_before_the_build`]: asks
    /// with [`copy_into`] for a template of the groups `fixtures` and `fixtures-beside`, whose build writes `built`
    /// and panics, so that no template is left beside the test executable. Without [`GROUP_BASE`] it does nothing.
    #[test]
    fn group_check_child() {
        let (Ok(base), Ok(name)) = (std::env::var(GROUP_BASE), std::env::var(GROUP_TEMPLATE))
        else {
            return; // Only the test below runs this, as its child.
        };
        let base = PathBuf::from(base);
        let dest = TestDir::new_in(&base, "dest");
        copy_into(
            &name,
            &["fixtures", "fixtures-beside"],
            dest.path(),
            |_: &Path| {
                fs::write(base.join("built"), "").expect("built");
                panic!("the build ran");
            },
        );
    }

    /// Runs [`group_check_child`] for the template `name` in the test group `group` (`None`: not under nextest);
    /// returns whether the group check stopped it and whether it reached the build.
    fn ask_from_group(name: &str, group: Option<&str>) -> (bool, bool) {
        let base = TestDir::new("template-group");
        let mut child =
            std::process::Command::new(std::env::current_exe().expect("test executable"));
        child
            .args(["template::tests::group_check_child", "--exact"])
            .env(GROUP_BASE, base.path())
            .env(GROUP_TEMPLATE, name);
        match group {
            Some(group) => child.env(GROUP_VARIABLE, group),
            None => child.env_remove(GROUP_VARIABLE),
        };
        let out = child.output().expect("run the child");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (
            !out.status.success() && text.contains("add the test to that group's override"),
            base.join("built").exists(),
        )
    }

    /// Review 522-tests-2 (BC-3450): under nextest (`NEXTEST_TEST_GROUP`), a test that copies a template outside its
    /// groups fails at once, before the build; a test in any of them, and a test run without nextest, reach the
    /// build. Fails when the check is left out of `copy_into` or reads another variable.
    #[test]
    fn only_a_test_outside_the_groups_of_its_template_is_stopped_before_the_build() {
        let outside = ask_from_group("group-outside", Some("@global"));
        let beside = ask_from_group("group-beside", Some("fixtures-beside"));
        let without_nextest = ask_from_group("group-unset", None);
        assert_eq!(
            (outside, beside, without_nextest),
            ((true, false), (false, true), (false, true))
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

    /// Writes `content` to `exe` with the modification time `secs` after 1970, and returns the stamp of the build.
    fn stamp_of(exe: &Path, content: &[u8], secs: u64) -> String {
        fs::write(exe, content).expect("exe");
        OpenOptions::new()
            .write(true)
            .open(exe)
            .expect("exe")
            .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .expect("modification time");
        location(exe).1
    }

    #[test]
    fn the_templates_folder_is_named_after_the_executable_beside_it() {
        let dir = TestDir::new("template-location");
        let exe = dir.join("t-0123.exe");
        fs::write(&exe, b"one").expect("exe");
        assert_eq!(location(&exe).0, dir.join("t-0123.templates"));
    }

    /// Review 510-tests-2: a rebuilt executable often keeps its size; its modification time tells the builds apart.
    #[test]
    fn the_stamp_changes_with_the_modification_time_alone() {
        let dir = TestDir::new("template-mtime");
        let exe = dir.join("t-0123.exe");
        let first = stamp_of(&exe, b"one", 1_800_000_000);
        let second = stamp_of(&exe, b"one", 1_800_000_001);
        assert_ne!(first, second);
    }

    #[test]
    fn the_stamp_changes_with_the_size_alone() {
        let dir = TestDir::new("template-size");
        let exe = dir.join("t-0123.exe");
        let first = stamp_of(&exe, b"one", 1_800_000_000);
        let second = stamp_of(&exe, b"build two", 1_800_000_000);
        assert_ne!(first, second);
    }

    /// Review 510-robustness-3: Windows compares names without case, drops a final dot and opens a device name as
    /// the device, so such names are refused at once instead of sharing another template's folder.
    #[test]
    fn a_name_that_windows_does_not_keep_apart_is_refused() {
        let root = TestDir::new("template-name");
        let dest = TestDir::new("template-name-dest");
        let names = [
            "../store",
            "a\\b",
            ".partial",
            "",
            "Store",
            "fixture.",
            "nul",
            "com1",
            "lpt9.txt",
            "con.store",
            "store",
            "nul-store",
            "com10",
            "console",
        ];
        let refused: Vec<bool> = names
            .iter()
            .map(|name| {
                panic_message(|| copy_from(root.path(), "1-2", name, dest.path(), |_: &Path| {}))
                    .is_some_and(|m| m.contains("is not a plain name"))
            })
            .collect();
        assert_eq!(
            refused,
            [
                true, true, true, true, true, true, true, true, true, true, false, false, false,
                false
            ]
        );
    }
}
