//! Adopting a child when a reader thread cannot be started (BC-2917): the child is stopped, not left running with
//! its output unread. A thread spawn cannot be made to fail for real, so the supervisor takes the spawner as a
//! field ([`ReaderSpawn`]) and the test gives one that fails for the error reader; the child is a real process
//! (`ping.exe`, a System32 tool) in a real job with real pipes, started as `child::spawn_unverified_for_tests`
//! starts the fake PresentMon.

use super::*;
use crate::frametiming::check::{CheckError, TargetCheck};
use crate::frametiming::child;

struct Pass;

impl TargetCheck for Pass {
    fn check(&mut self, _: &Target) -> Result<(), CheckError> {
        Ok(())
    }
}

/// A launcher that is never asked to launch: `adopt` is given the child, and `stop_child` names the session.
struct NoLaunch;

impl Launcher for NoLaunch {
    fn session(&self) -> &str {
        "perfy-test-adopt-0"
    }
    fn launch(&mut self, _: u32) -> Result<Child, LaunchError> {
        Err(LaunchError::NotInstalled)
    }
}

const TARGET: Target = Target {
    pid: 4242,
    create_time: 1,
    session: 1,
};

fn start_ping() -> Child {
    let me = perfy_win::token::process_user_sid().expect("user SID");
    let sddl = format!("O:{me}D:P(A;;FA;;;{me})");
    let system32 = format!(
        "{}\\System32",
        perfy_win::oscheck::system_root().expect("Windows folder")
    );
    let args = ["-n", "300", "127.0.0.1"].map(str::to_owned);
    child::spawn_unverified_for_tests(
        &format!("{system32}\\PING.EXE"),
        &args,
        &system32,
        &child::environment().expect("environment"),
        child::mitigation_policy(),
        &sddl,
    )
    .expect("ping starts")
}

fn supervisor(spawn_reader: ReaderSpawn) -> (Supervisor, Arc<Shared>) {
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner::default()),
        wake: Condvar::new(),
        window_bytes: AtomicU64::new(0),
        check: Mutex::new(Box::new(Pass)),
        rows_hook: None,
    });
    let mut s = Supervisor::new(Arc::clone(&shared), Box::new(NoLaunch), Limits::default());
    s.spawn_reader = spawn_reader;
    (s, shared)
}

/// Whether a process with this ID is running as `PING.EXE` (the image name is in the output only then, whatever
/// the language of the message otherwise).
fn ping_runs(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist.exe")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .expect("tasklist runs");
    String::from_utf8_lossy(&out.stdout)
        .to_ascii_uppercase()
        .contains("PING.EXE")
}

/// The output reader starts, the error reader does not.
fn only_the_output_reader_starts(
    name: &str,
    f: Box<dyn FnOnce() + Send>,
) -> Option<JoinHandle<()>> {
    (name == "presentmon-out")
        .then(|| spawn_reader(name, f))
        .flatten()
}

#[test]
fn a_child_whose_reader_cannot_start_is_stopped_and_not_adopted() {
    let child = start_ping();
    let pid = child.process.pid;
    assert!(ping_runs(pid), "the child runs before it is adopted");
    let (mut s, shared) = supervisor(only_the_output_reader_starts);
    s.adopt(TARGET, child);
    assert!(s.running.is_none(), "the child is not adopted");
    assert!(!ping_runs(pid), "the child was stopped with its job");
    let g = lock(&shared);
    assert_eq!((g.running, g.child_pid), (None, None));
    assert_eq!(
        g.problem.as_ref().map(|(reason, _)| *reason),
        Some(ReasonCode::Transient),
        "the start failed like any other: {:?}",
        g.problem
    );
}

#[test]
fn a_child_whose_readers_start_is_adopted_and_runs() {
    let child = start_ping();
    let pid = child.process.pid;
    let (mut s, shared) = supervisor(spawn_reader);
    s.adopt(TARGET, child);
    assert!(s.running.is_some(), "the child is adopted");
    assert!(ping_runs(pid));
    assert_eq!(lock(&shared).child_pid, Some(pid));
    s.stop_child(Stop::Info("the test ends".to_owned()));
    assert!(!ping_runs(pid), "the stop ends the child");
}
