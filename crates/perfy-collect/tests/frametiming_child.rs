//! The frame-timing supervisor with a fake PresentMon (M8): the child runs in its job with the production
//! mitigation words and environment, its output reaches the provider, the limits hold, and every way of
//! stopping it leaves no process behind. Non-elevated, no ETW session: `perfy-fake-presentmon` (this package's
//! test binary) writes PresentMon's format (2.5.1 and 2.6.0). The production launcher's file checks are tested in
//! `frametiming::child` (missing file, user-writable folder) and with the pinned executable in the `hw_` tests
//! of `presentmon_hw.rs`; this file replaces only the launcher's verification step, through
//! `child::spawn_unverified_for_tests`, which starts the child as the production `child::spawn` does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_collect::frametiming::check::{self, CheckError, Seen, SnapshotCheck, TargetCheck};
use perfy_collect::frametiming::child::{self, Child, LaunchError, Launcher};
use perfy_collect::frametiming::provider::{FrameProvider, SERIES};
use perfy_collect::frametiming::supervisor::{FrameTiming, Limits, Note, Report, Target};
use perfy_collect::provider::{FrameWriter, Provider, TickCtx};
use perfy_model::status::ReasonCode;
use perfy_model::time::{QpcInstant, Timestamp};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FAKE: &str = env!("CARGO_BIN_EXE_perfy-fake-presentmon");

fn session() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    format!("perfy-test-{}-{nanos:x}", std::process::id())
}

fn own_sddl() -> String {
    let me = perfy_win::token::process_user_sid().expect("user SID");
    format!("O:{me}D:P(A;;FA;;;{me})")
}

fn system32() -> String {
    format!(
        "{}\\System32",
        perfy_win::oscheck::system_root().expect("Windows folder")
    )
}

/// The production launcher's start, with the fake executable and a behaviour mode.
struct FakeLauncher {
    mode: &'static str,
    session: String,
}

impl FakeLauncher {
    fn boxed(mode: &'static str) -> Box<dyn Launcher> {
        Box::new(FakeLauncher {
            mode,
            session: session(),
        })
    }
}

fn start_fake(mode: &str, pid: u32, session: &str) -> Result<Child, perfy_win::Error> {
    let mut args = child::arguments(pid, session);
    args.extend(["--fake".to_owned(), mode.to_owned()]);
    child::spawn_unverified_for_tests(
        FAKE,
        &args,
        &system32(),
        &child::environment()?,
        child::mitigation_policy(),
        &own_sddl(),
    )
}

impl Launcher for FakeLauncher {
    fn session(&self) -> &str {
        &self.session
    }

    fn launch(&mut self, pid: u32) -> Result<Child, LaunchError> {
        start_fake(self.mode, pid, &self.session).map_err(LaunchError::Spawn)
    }
}

fn fast() -> Limits {
    Limits {
        max_bytes_per_second: 64 << 10,
        flood_seconds: 2,
        backoff_min: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        crash_loop: 3,
        crash_loop_retry: Duration::from_millis(400),
        poll: Duration::from_millis(20),
        stop_wait: Duration::from_secs(2),
    }
}

const GAME: Target = Target {
    pid: 4242,
    create_time: 1,
    session: 1,
};

/// A process table standing in for the snapshot: (CreateTime, session, image) per PID. A PID it does not hold
/// passes (these tests name processes that do not run); one it holds goes through the production rule.
#[derive(Clone, Default)]
struct Table(Arc<Mutex<HashMap<u32, Entry>>>);

/// CreateTime, session and image name of one process.
type Entry = (i64, u32, &'static str);

impl Table {
    fn set(&self, pid: u32, create_time: i64, session: u32, image: &'static str) {
        self.0
            .lock()
            .expect("table")
            .insert(pid, (create_time, session, image));
    }
}

impl TargetCheck for Table {
    fn check(&mut self, target: &Target) -> Result<(), CheckError> {
        let table = self.0.lock().expect("table");
        match table.get(&target.pid) {
            None => Ok(()),
            Some(&(create_time, session, image)) => check::check_seen(
                target,
                Some(Seen {
                    create_time,
                    session,
                    image,
                }),
            ),
        }
    }
}

fn any() -> Box<dyn TargetCheck> {
    Box::new(Table::default())
}

/// Polls `f` on the reports until it holds (true) or `timeout` passes (false); returns the last report too.
fn wait_for(
    t: &FrameTiming,
    timeout: Duration,
    mut f: impl FnMut(&Report) -> bool,
) -> (bool, Report) {
    let end = Instant::now() + timeout;
    let mut rows = Vec::new();
    loop {
        let mut r = t.take();
        rows.append(&mut r.rows);
        let mut seen = r.clone();
        seen.rows = rows.clone();
        if f(&seen) {
            return (true, seen);
        }
        if Instant::now() > end {
            return (false, seen);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn alive(pid: u32) -> bool {
    perfy_win::nt::processes()
        .expect("process snapshot")
        .iter()
        .any(|p| p.info.pid == u64::from(pid))
}

fn gone_within(pid: u32, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    while alive(pid) {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[test]
fn frames_of_the_target_are_collected_and_the_stop_kills_the_child() {
    let t = FrameTiming::start(FakeLauncher::boxed("frames"), any(), fast()).expect("start");
    assert!(!t.take().running, "no child before a target");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| r.rows.len() >= 30);
    assert!(ok, "{r:?}");
    assert!(r.rows.iter().all(|row| row.pid == GAME.pid));
    assert_eq!(r.target, Some(GAME));
    let pid = r.child_pid.expect("child pid");
    assert!(alive(pid));
    assert_eq!(r.totals.parsed.dropped(), 0);
    // SG4 C4: the start logs the child's job limits as the kernel holds them.
    let notes = t.take_notes();
    let started = format!("PresentMon child PID {pid} started for PID 4242 of session 1: ");
    assert!(
        notes.iter().any(|n| matches!(n, Note::Info(text) if text.starts_with(&started)
            && text.contains("job limits flags 0x2508, 1 active process(es), 268435456 B per process, CPU rate control 0x5, rate 100"))),
        "{notes:?}"
    );
    // Read while the child runs: its CPU cycles and the job's peak committed memory. Cycles count from the
    // first instruction; the job's CPU times (whole 15.625 ms ticks) stayed 0 for up to 8.8 s under load (BC-87).
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| {
        r.totals.peak_memory > 0 && r.totals.cpu_cycles > 0
    });
    assert!(ok, "{:?}", r.totals);
    t.stop();
    assert!(
        gone_within(pid, Duration::from_secs(5)),
        "child {pid} survived the stop"
    );
}

#[test]
fn a_target_change_restarts_the_child_and_none_stops_it() {
    let t = FrameTiming::start(FakeLauncher::boxed("frames"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, first) = wait_for(&t, Duration::from_secs(10), |r| r.child_pid.is_some());
    assert!(ok);
    let first = first.child_pid.expect("first child");
    let other = Target {
        pid: 777,
        create_time: 2,
        session: 1,
    };
    t.set_target(Some(other));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| {
        r.target == Some(other) && r.rows.iter().any(|x| x.pid == 777)
    });
    assert!(ok, "{r:?}");
    assert!(gone_within(first, Duration::from_secs(5)));
    let second = r.child_pid.expect("second child");
    assert_ne!(second, first);
    // A new instance of the same PID (another CreateTime) is another process: the child restarts.
    t.set_target(Some(Target {
        pid: 777,
        create_time: 3,
        session: 1,
    }));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| {
        r.child_pid.is_some_and(|p| p != second)
    });
    assert!(ok, "{r:?}");
    let third = r.child_pid.expect("third child");
    t.set_target(None);
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| !r.running);
    assert!(ok, "{r:?}");
    assert!(gone_within(third, Duration::from_secs(5)));
    assert_eq!(r.totals.starts, 3);
}

/// The notes of `t` whose text contains `what`.
fn notes_with(t: &FrameTiming, what: &str) -> Vec<Note> {
    t.take_notes()
        .into_iter()
        .filter(|n| matches!(n, Note::Info(text) | Note::Problem(text) if text.contains(what)))
        .collect()
}

/// BC-295: a child stopped because its target is no longer named, or changed, is noted with the host's reason,
/// and the next start for the same target repeats why the previous child stopped (the 2026-10-09 upgrade logged
/// two starts for one target and nothing in between).
#[test]
fn every_stop_of_a_child_is_noted_with_its_reason() {
    let t = FrameTiming::start(FakeLauncher::boxed("frames"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| r.child_pid.is_some());
    assert!(ok, "{r:?}");
    let first = r.child_pid.expect("first child");
    t.set_target_because(None, "the rule did not name it for 5 s");
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| !r.running);
    assert!(ok, "{r:?}");
    let stopped = format!("PresentMon child PID {first} for PID 4242 of session 1 stopped after ");
    let notes = notes_with(&t, &stopped);
    assert!(
        matches!(notes.as_slice(), [Note::Info(text)]
            if text.ends_with(" s: no target is named: the rule did not name it for 5 s")),
        "{notes:?}"
    );
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| {
        r.child_pid.is_some_and(|p| p != first)
    });
    assert!(ok, "{r:?}");
    let second = r.child_pid.expect("second child");
    let notes = notes_with(
        &t,
        &format!("PresentMon child PID {second} started for PID 4242"),
    );
    assert!(
        matches!(notes.as_slice(), [Note::Info(text)] if text.ends_with(&format!(
            "; restarted for the same target: child PID {first} stopped: no target is named: the rule did not \
             name it for 5 s"
        ))),
        "{notes:?}"
    );
    t.set_target(Some(Target {
        pid: 777,
        create_time: 2,
        session: 1,
    }));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| {
        r.target.is_some_and(|x| x.pid == 777)
    });
    assert!(ok, "{r:?}");
    let notes = notes_with(&t, &format!("PresentMon child PID {second} for PID 4242"));
    assert!(
        matches!(notes.as_slice(), [Note::Info(text)] if text.ends_with(" s: the target changed to PID 777")),
        "{notes:?}"
    );
}

/// BC-295: a child that ends by itself, or floods its output, is noted as a problem, and the restart names it.
#[test]
fn a_failed_child_is_noted_as_a_problem_and_its_restart_names_it() {
    let t = FrameTiming::start(FakeLauncher::boxed("exit"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(20), |r| r.totals.starts >= 2);
    assert!(ok, "{r:?}");
    // The end is seen as the exit code, or as the closed output when the reader sees it first.
    let notes = t.take_notes();
    assert!(
        notes.iter().any(|n| matches!(n, Note::Problem(text)
            if text.starts_with("PresentMon child PID ") && text.contains(" s: PresentMon ended ("))),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|n| matches!(n, Note::Info(text)
            if text.contains(" started for PID 4242 ") && text.contains(" stopped: PresentMon ended ("))),
        "{notes:?}"
    );
    let t = FrameTiming::start(FakeLauncher::boxed("flood"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(20), |r| r.totals.floods >= 1);
    assert!(ok, "{r:?}");
    let notes = notes_with(&t, "PresentMon output flood (over 65536 B/s for 2 s)");
    assert!(
        matches!(notes.first(), Some(Note::Problem(text)) if text.contains(" stopped after ")),
        "{notes:?}"
    );
}

/// SG4-F02, before the start: the target's PID now belongs to the System process (session 0) on this machine's
/// real process snapshot (the production check), so no child starts and the target is gone for good.
#[test]
fn a_reused_pid_of_session_0_is_never_launched() {
    let t = FrameTiming::start(
        FakeLauncher::boxed("frames"),
        Box::new(SnapshotCheck::new().expect("reader")),
        fast(),
    )
    .expect("start");
    let system_ct = perfy_win::nt::processes()
        .expect("snapshot")
        .iter()
        .find(|p| p.info.pid == 4)
        .map(|p| p.info.create_time)
        .expect("System");
    let stale = Target {
        pid: 4,
        create_time: system_ct + 1,
        session: 1,
    };
    t.set_target(Some(stale));
    // Up to 20 s for the supervisor thread's check, not a fixed 800 ms window (BC-2891).
    let (gone, r) = wait_for(&t, Duration::from_secs(20), |r| r.totals.targets_gone > 0);
    assert!(gone, "{r:?}");
    assert_eq!(r.totals.starts, 0, "{r:?}");
    assert_eq!(r.totals.targets_gone, 1, "{r:?}");
    assert_eq!(t.gone(), Some(stale));
    assert_eq!(t.target(), None, "a gone target is no longer desired");
    t.set_target(Some(stale));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(t.take().totals.starts, 0, "naming it again starts nothing");
}

/// SG4-F02, before the start: the target's PID belongs to a process of another session, or of session 0.
#[test]
fn a_target_whose_pid_is_in_another_session_or_session_0_is_never_launched() {
    for (session, image) in [(2u32, "Game.exe"), (0, "svchost.exe")] {
        let table = Table::default();
        table.set(GAME.pid, GAME.create_time + 1, session, image);
        let t = FrameTiming::start(FakeLauncher::boxed("frames"), Box::new(table), fast())
            .expect("start");
        t.set_target(Some(GAME));
        let (gone, r) = wait_for(&t, Duration::from_secs(5), |r| r.totals.targets_gone > 0);
        assert!(gone, "session {session}: {r:?}");
        assert_eq!(r.totals.starts, 0, "session {session}: {r:?}");
    }
}

/// SG4-F02, while running: the target exits and its PID is reused (by a session 0 service, or by a process of
/// another session); the next take finds it gone, drops the rows it could not confirm, stops the child, and
/// naming the old target again starts nothing. The take after the change must find rows read before its check:
/// the test waits for the output reader's signal of rows pending (item 600, BC-87), not a fixed time.
#[test]
fn a_reused_pid_while_running_stops_the_child_and_drops_its_rows() {
    for (session, image) in [(0u32, "svchost.exe"), (2, "Game.exe")] {
        let table = Table::default();
        table.set(GAME.pid, GAME.create_time, GAME.session, "Game.exe");
        let (signal, pending) = std::sync::mpsc::channel::<()>();
        let t = FrameTiming::start_with_rows_hook(
            FakeLauncher::boxed("frames"),
            Box::new(table.clone()),
            fast(),
            Box::new(move || {
                let _ = signal.send(());
            }),
        )
        .expect("start");
        t.set_target(Some(GAME));
        let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| r.rows.len() >= 10);
        assert!(ok, "session {session}: {r:?}");
        let child = r.child_pid.expect("child");
        table.set(GAME.pid, GAME.create_time + 1, session, image);
        // A signal sent before the drain may be of rows the last take handed over; the reader signals with the
        // state locked, so one received after it is of rows still pending, read before the next take's check.
        while pending.try_recv().is_ok() {}
        assert!(
            pending.recv_timeout(Duration::from_secs(30)).is_ok(),
            "session {session}: no row read after the change"
        );
        let r = t.take();
        assert!(
            r.rows.is_empty(),
            "session {session}: unconfirmed rows handed over"
        );
        assert!(r.totals.unconfirmed > 0, "session {session}: {r:?}");
        assert_eq!(r.totals.targets_gone, 1, "session {session}: {r:?}");
        let (stopped, r) = wait_for(&t, Duration::from_secs(5), |r| !r.running);
        assert!(stopped, "session {session}: {r:?}");
        assert!(gone_within(child, Duration::from_secs(5)));
        // BC-295: the stop names the check.
        let notes = notes_with(&t, &format!("PresentMon child PID {child} for PID 4242"));
        assert!(
            matches!(notes.as_slice(), [Note::Info(text)]
                if text.ends_with(" s: no target is named: the target check found it gone")),
            "session {session}: {notes:?}"
        );
        t.set_target(Some(GAME));
        std::thread::sleep(Duration::from_millis(300));
        let r = t.take();
        assert_eq!(
            r.totals.starts, 1,
            "session {session}: restarted on a gone target"
        );
        assert!(r.rows.is_empty(), "session {session}: {r:?}");
    }
}

#[test]
fn rows_of_another_process_are_dropped_and_counted() {
    let t = FrameTiming::start(FakeLauncher::boxed("foreign"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| r.totals.foreign >= 20);
    assert!(ok, "{r:?}");
    assert!(r.rows.is_empty());
}

/// The hold of a running target: a target that presents nothing (a loading screen) and exits stops its child at
/// the next take, not only once rows arrive; the stop names the check.
#[test]
fn a_gone_target_without_frames_stops_its_child_at_the_next_take() {
    let table = Table::default();
    table.set(GAME.pid, GAME.create_time, GAME.session, "Game.exe");
    let t = FrameTiming::start(
        FakeLauncher::boxed("silent"),
        Box::new(table.clone()),
        fast(),
    )
    .expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| r.running);
    assert!(ok, "{r:?}");
    let child = r.child_pid.expect("child");
    let r = t.take();
    assert_eq!((r.running, r.totals.targets_gone), (true, 0), "{r:?}");
    // The game exits; a process of session 0 gets its PID.
    table.set(GAME.pid, GAME.create_time + 1, 0, "svchost.exe");
    let r = t.take();
    assert_eq!(r.totals.targets_gone, 1, "found at this take: {r:?}");
    let (stopped, r) = wait_for(&t, Duration::from_secs(5), |r| !r.running);
    assert!(stopped, "{r:?}");
    assert!(gone_within(child, Duration::from_secs(5)));
    let notes = notes_with(&t, &format!("PresentMon child PID {child} for PID 4242"));
    assert!(
        matches!(notes.as_slice(), [Note::Info(text)]
            if text.ends_with(" s: no target is named: the target check found it gone")),
        "{notes:?}"
    );
}

#[test]
fn an_exiting_child_is_restarted_with_a_backoff_until_the_crash_loop() {
    let t = FrameTiming::start(FakeLauncher::boxed("exit"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(20), |r| {
        matches!(r.problem, Some((ReasonCode::CrashLoop, _)))
    });
    assert!(ok, "{r:?}");
    assert!(r.totals.starts >= 3, "{r:?}");
    assert!(r.totals.failures >= 3, "{r:?}");
    assert!(!r.rows.is_empty(), "the frames before each exit are kept");
    // A new target starts with a clean slate.
    t.set_target(Some(Target {
        pid: 5,
        create_time: 5,
        session: 1,
    }));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| {
        r.target.is_some_and(|x| x.pid == 5)
    });
    assert!(ok, "{r:?}");
}

/// #150: in a crash loop the next start of the same target waits `crash_loop_retry`, not the longest backoff.
#[test]
fn a_crash_loop_waits_its_own_retry_before_the_next_start() {
    let limits = Limits {
        crash_loop_retry: Duration::from_secs(60),
        ..fast()
    };
    let t = FrameTiming::start(FakeLauncher::boxed("exit"), any(), limits).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(20), |r| {
        matches!(r.problem, Some((ReasonCode::CrashLoop, _)))
    });
    assert!(ok, "{r:?}");
    let starts = r.totals.starts;
    let (_, later) = wait_for(&t, fast().backoff_max * 4, |_| false);
    assert_eq!(
        later.totals.starts, starts,
        "no start within the longest backoff"
    );
    // Review L2: a new target starts at once, whatever is left of the hold.
    t.set_target(Some(Target {
        pid: 5,
        create_time: 5,
        session: 1,
    }));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| r.totals.starts > starts);
    assert!(ok, "a start for the new target: {r:?}");
}

#[test]
fn an_output_flood_kills_the_child() {
    let t = FrameTiming::start(FakeLauncher::boxed("flood"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(20), |r| r.totals.floods >= 1);
    assert!(ok, "{r:?}");
    let (reason, detail) = r.problem.clone().expect("a problem");
    assert!(
        matches!(reason, ReasonCode::Transient | ReasonCode::CrashLoop),
        "{reason:?} {detail}"
    );
    assert!(r.totals.parsed.overlong > 0, "{r:?}");
    t.set_target(None);
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| !r.running);
    assert!(ok, "{r:?}");
}

#[test]
fn a_silent_child_is_killed_with_its_job() {
    let t = FrameTiming::start(FakeLauncher::boxed("silent"), any(), fast()).expect("start");
    t.set_target(Some(GAME));
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| r.child_pid.is_some());
    assert!(ok);
    let pid = r.child_pid.expect("child");
    std::thread::sleep(Duration::from_millis(300));
    assert!(t.take().running, "a silent child keeps running");
    drop(t);
    assert!(gone_within(pid, Duration::from_secs(5)));
}

#[test]
fn the_child_cannot_start_a_process_of_its_own() {
    let mut c = start_fake("child", 1, &session()).expect("start");
    let mut err = c.stderr.take().expect("stderr");
    let mut text = Vec::new();
    let mut buf = [0u8; 256];
    let end = Instant::now() + Duration::from_secs(10);
    while !String::from_utf8_lossy(&text).contains("child-") && Instant::now() < end {
        match err.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => text.extend_from_slice(&buf[..n]),
        }
    }
    assert!(
        String::from_utf8_lossy(&text).contains("child-refused"),
        "{}",
        String::from_utf8_lossy(&text)
    );
    c.job.terminate(1).expect("terminate");
}

#[test]
fn the_job_and_the_policy_are_the_production_ones() {
    let c = start_fake("silent", 1, &session()).expect("start");
    let usage = c.job.usage().expect("usage");
    assert_eq!(usage.processes, 1);
    assert_eq!(child::job_limits().cpu_percent, 1);
    // SG4-F16: the limits as the kernel holds them for the running child's job.
    let limits = c.job.limits().expect("limits");
    assert_eq!(
        limits,
        perfy_win::helper::JobLimitsRead {
            flags: perfy_win::helper::JOB_LIMIT_FLAGS,
            active_processes: 1,
            process_memory: 256 << 20,
            cpu_control: perfy_win::helper::JOB_CPU_CONTROL,
            cpu_rate: 100,
        }
    );
    c.job.terminate(1).expect("terminate");
    assert!(c.process.wait(5_000).expect("wait").is_some());
}

fn ctx(qpc: u64) -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(qpc),
        qpc_frequency: 10_000_000,
    }
}

fn value(w: &FrameWriter, metric: &str) -> Option<f64> {
    let i = SERIES.iter().position(|m| *m == metric)?;
    w.entries().iter().find(|e| e.0 == i).and_then(|e| e.1)
}

#[test]
fn the_provider_writes_the_reduced_second_and_nothing_without_a_target() {
    let t =
        Arc::new(FrameTiming::start(FakeLauncher::boxed("frames"), any(), fast()).expect("start"));
    let mut p = FrameProvider::new(Arc::clone(&t));
    assert_eq!(
        p.describe().len(),
        SERIES.len(),
        "every series is in the catalogue"
    );
    let mut w = FrameWriter::new();
    p.sample(&ctx(0), &mut w).expect("no target");
    assert!(w.entries().is_empty());
    t.set_target(Some(GAME));
    let end = Instant::now() + Duration::from_secs(10);
    let mut q = 0;
    loop {
        std::thread::sleep(Duration::from_millis(1100));
        q += 11_000_000;
        let mut w = FrameWriter::new();
        p.sample(&ctx(q), &mut w).expect("sample");
        if value(&w, "frame.time.p50").is_some() {
            assert_eq!(value(&w, "frame.pid"), Some(f64::from(GAME.pid)));
            let f = value(&w, "frame.time.p50").expect("F");
            assert!((f - 0.016667).abs() < 1e-6, "{f}");
            assert!((value(&w, "frame.fps").expect("fps") - 60.0).abs() < 0.1);
            assert_eq!(value(&w, "frame.cpu.busy"), Some(0.006));
            assert_eq!(value(&w, "frame.gpu.busy"), Some(0.009));
            assert_eq!(value(&w, "frame.present_mode"), Some(3.0));
            assert_eq!(value(&w, "frame.sync_interval"), Some(1.0));
            assert_eq!(value(&w, "frame.dropped"), Some(0.0));
            assert_eq!(value(&w, "frame.capture.rejected"), Some(0.0));
            // The fake uses a few ms per second: measured every second, never a tick-sampled 0 (BC-87).
            assert!(
                value(&w, "frame.capture.cpu").is_some_and(|c| c > 0.0 && c < 1.0),
                "{:?}",
                value(&w, "frame.capture.cpu")
            );
            break;
        }
        assert!(Instant::now() < end, "no frames reached the provider");
    }
    t.set_target(None);
}

#[test]
fn a_refused_launch_makes_the_source_absent_with_its_reason() {
    struct Refusing;
    impl Launcher for Refusing {
        fn session(&self) -> &str {
            "perfy-test-refusing"
        }
        fn launch(&mut self, _: u32) -> Result<Child, LaunchError> {
            Err(LaunchError::NotInstalled)
        }
    }
    let t = Arc::new(FrameTiming::start(Box::new(Refusing), any(), fast()).expect("start"));
    let mut p = FrameProvider::new(Arc::clone(&t));
    t.set_target(Some(GAME));
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let mut w = FrameWriter::new();
        match p.sample(&ctx(1), &mut w) {
            Err(perfy_collect::provider::ProviderError::Absent { reason, .. }) => {
                assert_eq!(reason, ReasonCode::NotPresent);
                break;
            }
            other => assert!(Instant::now() < end, "{other:?}"),
        }
    }
}

/// SG4-F06: a launcher whose session name is not Perfy's own (here AMD's) is refused at start, so the supervisor
/// never stops that session by name.
#[test]
fn a_launcher_with_a_foreign_session_name_is_refused() {
    struct Foreign;
    impl Launcher for Foreign {
        fn session(&self) -> &str {
            "RSXTraceSession"
        }
        fn launch(&mut self, _: u32) -> Result<Child, LaunchError> {
            Err(LaunchError::NotInstalled)
        }
    }
    let e = FrameTiming::start(Box::new(Foreign), any(), fast()).expect_err("refused");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
}

/// SG4-F05: the start stops the launcher's own session once, before any target, and reports the result as a
/// note for the host's log (here no session of that name runs). The hw test
/// `hw_presentmon_a_session_left_by_a_crash_is_reclaimed` covers a session left behind.
#[test]
fn the_start_stops_its_own_session_once_and_reports_it() {
    let t = FrameTiming::start(FakeLauncher::boxed("frames"), any(), fast()).expect("start");
    let notes = t.take_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        matches!(&notes[0], Note::Info(text) if text.contains("perfy-test-") && text.contains("no ETW session")),
        "{notes:?}"
    );
    assert!(t.take_notes().is_empty(), "taken once");
}

/// SG4-F07: a session stop that fails after a child is counted and reported as a problem note, never ignored.
/// The launcher here turns to a foreign session name after the start, which the stop refuses (SG4-F06).
#[test]
fn a_failed_session_stop_is_counted_and_reported() {
    struct Turning {
        calls: std::sync::atomic::AtomicU32,
        session: String,
    }
    impl Launcher for Turning {
        fn session(&self) -> &str {
            // The start checks the name and stops it once; afterwards the name is a foreign one.
            if self
                .calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                < 2
            {
                &self.session
            } else {
                "RSXTraceSession"
            }
        }
        fn launch(&mut self, pid: u32) -> Result<Child, LaunchError> {
            start_fake("frames", pid, &session()).map_err(LaunchError::Spawn)
        }
    }
    let t = FrameTiming::start(
        Box::new(Turning {
            calls: std::sync::atomic::AtomicU32::new(0),
            session: session(),
        }),
        any(),
        fast(),
    )
    .expect("start");
    let _ = t.take_notes();
    t.set_target(Some(GAME));
    let (ok, _) = wait_for(&t, Duration::from_secs(10), |r| r.running);
    assert!(ok);
    t.set_target(None);
    let (ok, r) = wait_for(&t, Duration::from_secs(10), |r| {
        r.totals.session_stop_failures == 1
    });
    assert!(ok, "{r:?}");
    let problems: Vec<Note> = t
        .take_notes()
        .into_iter()
        .filter(|n| matches!(n, Note::Problem(_)))
        .collect();
    assert!(
        matches!(problems.as_slice(), [Note::Problem(text)] if text.contains("could not be stopped")),
        "{problems:?}"
    );
    assert_eq!(t.totals().session_stop_failures, 1);
}

/// SG4-F17: after a permanent refusal of the executable (here: not installed), a new target does not clear the
/// hold, so alternating targets cannot re-run the file checks faster than the maximum backoff.
#[test]
fn a_new_target_does_not_clear_the_hold_after_a_refused_executable() {
    struct Counting(Arc<std::sync::atomic::AtomicU32>);
    impl Launcher for Counting {
        fn session(&self) -> &str {
            "perfy-test-counting"
        }
        fn launch(&mut self, _: u32) -> Result<Child, LaunchError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(LaunchError::NotInstalled)
        }
    }
    let launches = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let limits = Limits {
        backoff_max: Duration::from_secs(5),
        ..fast()
    };
    let t = FrameTiming::start(Box::new(Counting(Arc::clone(&launches))), any(), limits)
        .expect("start");
    t.set_target(Some(GAME));
    let end = Instant::now() + Duration::from_secs(5);
    while launches.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        assert!(Instant::now() < end, "no first launch");
        std::thread::sleep(Duration::from_millis(20));
    }
    for pid in [5000, 5001, 5002, 5003] {
        t.set_target(Some(Target {
            pid,
            create_time: 1,
            session: 1,
        }));
        std::thread::sleep(Duration::from_millis(150));
    }
    assert_eq!(
        launches.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "the refusal hold outlives target changes"
    );
}

/// The target as this machine's process snapshot shows this test process: a real (PID, CreateTime) in a user
/// session, so that the production check and the process provider's sightings confirm it.
fn this_process() -> Target {
    let own = perfy_win::nt::processes()
        .expect("snapshot")
        .into_iter()
        .find(|p| p.info.pid == u64::from(std::process::id()))
        .expect("this process");
    Target {
        pid: std::process::id(),
        create_time: own.info.create_time,
        session: own.info.session_id,
    }
}

/// The staged upgrade of 2026-10-09 logged a second PresentMon child for an unchanged target 20 s after the
/// first. A target that stays present keeps one child for a minute on the production paths of a tick: the
/// production limits and check, the process provider's sample (which sights the target for the check, V5.17)
/// and then the frame provider's (the handover, V5.21), once per second, with the batched reads of V5.18.
#[test]
fn a_present_target_keeps_one_child_for_a_minute() {
    let me = this_process();
    if me.session == 0 {
        return; // A service session: never a frame target (the session rule).
    }
    let t = Arc::new(
        FrameTiming::start(
            FakeLauncher::boxed("frames"),
            Box::new(SnapshotCheck::new().expect("reader")),
            Limits::default(),
        )
        .expect("start"),
    );
    let mut processes =
        perfy_collect::providers::process::ProcessProvider::new().expect("process provider");
    let mut frames = FrameProvider::new(Arc::clone(&t));
    t.set_target(Some(me));
    let mut above_zero = 0;
    let start = Instant::now();
    for second in 1..=60u32 {
        let due = start + Duration::from_secs(u64::from(second));
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let tick = ctx(perfy_win::clock::qpc_now());
        processes
            .sample(&tick, &mut FrameWriter::new())
            .expect("process sample");
        let mut w = FrameWriter::new();
        frames.sample(&tick, &mut w).expect("frame sample");
        if value(&w, "frame.fps").is_some_and(|f| f > 0.0) {
            above_zero += 1;
        }
    }
    let r = t.take();
    let starts: Vec<Note> = t
        .take_notes()
        .into_iter()
        .filter(
            |n| matches!(n, Note::Info(text) | Note::Problem(text) if text.contains(" started")),
        )
        .collect();
    assert_eq!(r.totals.starts, 1, "{:?} {starts:?}", r.totals);
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(r.totals.failures, 0, "{:?}", r.totals);
    assert_eq!(r.totals.targets_gone, 0, "{:?}", r.totals);
    assert_eq!(r.totals.unconfirmed, 0, "{:?}", r.totals);
    assert!(r.running, "{r:?}");
    assert!(
        above_zero >= 55,
        "frame.fps above 0 in {above_zero} of 60 s"
    );
}

/// R2-F01: a gone target reaches the host's log as a note (the first one, then every tenth), with its PID and
/// session only; the service's status line, which also counts it, goes nowhere.
#[test]
fn a_gone_target_is_noted_for_the_log() {
    let table = Table::default();
    table.set(GAME.pid, GAME.create_time + 1, GAME.session, "Game.exe");
    let t =
        FrameTiming::start(FakeLauncher::boxed("frames"), Box::new(table), fast()).expect("start");
    t.set_target(Some(GAME));
    let (gone, r) = wait_for(&t, Duration::from_secs(5), |r| r.totals.targets_gone > 0);
    assert!(gone, "{r:?}");
    let want = format!(
        "frame target PID {} of session {} is gone",
        GAME.pid, GAME.session
    );
    let notes = t.take_notes();
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, Note::Info(text) if text.contains(&want))),
        "{notes:?}"
    );
}

/// AGENTS.md §15: a bug of the supervisor thread (here its launcher panics) is reported as a problem note and
/// makes the source absent with `Panicked`, instead of a capture that goes silent.
#[test]
fn a_supervisor_panic_is_reported_and_makes_the_source_absent() {
    struct Panicking;
    impl Launcher for Panicking {
        fn session(&self) -> &str {
            "perfy-test-panicking"
        }
        fn launch(&mut self, _: u32) -> Result<Child, LaunchError> {
            std::panic::panic_any("injected fault: launcher")
        }
    }
    let t = Arc::new(FrameTiming::start(Box::new(Panicking), any(), fast()).expect("start"));
    let mut p = FrameProvider::new(Arc::clone(&t));
    t.set_target(Some(GAME));
    let end = Instant::now() + Duration::from_secs(10);
    let reason = loop {
        std::thread::sleep(Duration::from_millis(50));
        let mut w = FrameWriter::new();
        match p.sample(&ctx(1), &mut w) {
            Err(perfy_collect::provider::ProviderError::Absent { reason, .. }) => break reason,
            other => assert!(Instant::now() < end, "{other:?}"),
        }
    };
    let notes = t.take_notes();
    assert_eq!(
        (
            reason,
            notes.iter().any(
                |n| matches!(n, Note::Problem(text) if text.contains("injected fault: launcher"))
            )
        ),
        (ReasonCode::Panicked, true),
        "{notes:?}"
    );
}
