//! The agent's part of the fault battery (docs/dev/testing.md, "Fault battery"): a source that panics, hangs or
//! cannot be built is contained on its own thread, and the other sources keep reporting.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const WAIT: Duration = Duration::from_secs(10);

/// Sends `InputIdle { idle_ms: n }` with a growing `n` on every poll.
struct Counter(u32);

impl Source for Counter {
    fn poll(&mut self, _now: Instant, out: &mut Vec<AgentMessage>) {
        self.0 += 1;
        out.push(AgentMessage::InputIdle { idle_ms: self.0 });
    }
    fn connected(&mut self) {
        self.0 = 0;
    }
}

/// What a faulty source does on `poll`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Healthy,
    Panic,
    Hang,
}

/// A source whose mode the test switches; counts its builds.
struct Faulty {
    mode: Arc<Mutex<Mode>>,
}

impl Source for Faulty {
    #[allow(clippy::panic)]
    fn poll(&mut self, _now: Instant, out: &mut Vec<AgentMessage>) {
        loop {
            match *self.mode.lock().unwrap_or_else(PoisonError::into_inner) {
                Mode::Healthy => break,
                Mode::Panic => panic!("injected fault: poll"),
                Mode::Hang => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        out.push(AgentMessage::GpuStatus(SourceStatus::Ok));
    }
}

fn logger() -> Arc<Logger> {
    crate::logging::logger(None)
}

fn counter_spec() -> Spec {
    Spec {
        name: "counter",
        make: Box::new(|| Ok(Box::new(Counter(0)) as Box<dyn Source>)),
        status: None,
    }
}

fn faulty_spec(mode: &Arc<Mutex<Mode>>, builds: &Arc<AtomicU32>) -> Spec {
    let (mode, builds) = (Arc::clone(mode), Arc::clone(builds));
    Spec {
        name: "faulty",
        make: Box::new(move || {
            builds.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Faulty {
                mode: Arc::clone(&mode),
            }) as Box<dyn Source>)
        }),
        status: Some(AgentMessage::GpuStatus),
    }
}

/// Collects the messages of `runner` for `generation` until `done` holds; panics after [`WAIT`].
fn collect_until(
    runner: &Runner,
    generation: u64,
    done: impl Fn(&[AgentMessage]) -> bool,
) -> Vec<AgentMessage> {
    let end = Instant::now() + WAIT;
    let mut all = Vec::new();
    while !done(&all) {
        assert!(Instant::now() < end, "condition not met: {all:?}");
        runner.drain(generation, &mut all);
        std::thread::sleep(Duration::from_millis(10));
    }
    all
}

fn idle_count(messages: &[AgentMessage]) -> usize {
    messages
        .iter()
        .filter(|m| matches!(m, AgentMessage::InputIdle { .. }))
        .count()
}

#[test]
fn a_panicking_source_is_reported_rebuilt_after_a_backoff_and_the_others_keep_reporting() {
    let log = logger();
    let mode = Arc::new(Mutex::new(Mode::Panic));
    let builds = Arc::new(AtomicU32::new(0));
    let counter = Runner::start(counter_spec(), &log).expect("counter");
    let faulty = Runner::start(faulty_spec(&mode, &builds), &log).expect("faulty");
    counter.connected(1);
    faulty.connected(1);
    let reported = collect_until(&faulty, 1, |m| !m.is_empty());
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    let counted = collect_until(&counter, 1, |m| idle_count(m) >= 5);
    // Rebuilt after the 1 s backoff, it reports Ok again.
    let recovered = collect_until(&faulty, 1, |m| {
        m.contains(&AgentMessage::GpuStatus(SourceStatus::Ok))
    });
    assert_eq!(
        (
            reported.first().cloned(),
            idle_count(&counted) >= 5,
            recovered.last().cloned(),
            builds.load(Ordering::SeqCst)
        ),
        (
            Some(AgentMessage::GpuStatus(SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: "panicked in poll: injected fault: poll; restart 1 of 5 in 1 s".into()
            })),
            true,
            Some(AgentMessage::GpuStatus(SourceStatus::Ok)),
            2
        )
    );
}

#[test]
fn a_hung_source_is_reported_once_and_the_others_keep_reporting() {
    let log = logger();
    let mode = Arc::new(Mutex::new(Mode::Hang));
    let builds = Arc::new(AtomicU32::new(0));
    let counter = Runner::start(counter_spec(), &log).expect("counter");
    let mut faulty = Runner::start(faulty_spec(&mode, &builds), &log).expect("faulty");
    counter.connected(1);
    faulty.connected(1);
    let limit = Duration::from_millis(200);
    let end = Instant::now() + WAIT;
    let hang = loop {
        if let Some(h) = faulty.hang(Instant::now(), limit, Some(1)) {
            break h;
        }
        assert!(Instant::now() < end, "no hang seen");
        std::thread::sleep(Duration::from_millis(10));
    };
    let again = faulty.hang(Instant::now(), limit, Some(1));
    let counted = collect_until(&counter, 1, |m| idle_count(m) >= 5);
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    let end = Instant::now() + WAIT;
    let returned = loop {
        if let Some(r) = faulty.hang(Instant::now(), limit, Some(1)) {
            break r;
        }
        assert!(Instant::now() < end, "the hung call did not return");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        (hang, again, idle_count(&counted) >= 5, returned.0),
        (
            (
                "source faulty: poll() did not return within 200 ms".to_owned(),
                Some(AgentMessage::GpuStatus(SourceStatus::Unavailable {
                    reason: ReasonCode::Hung,
                    detail: "poll() did not return within 200 ms".into()
                }))
            ),
            None,
            true,
            "source faulty: the hung poll() returned".to_owned()
        ),
        "reported once; the counter kept reporting during the hang"
    );
}

fn bare_thread() -> SourceThread {
    SourceThread {
        spec: Spec {
            name: "faulty",
            make: Box::new(|| Err("unused".to_owned())),
            status: None,
        },
        source: None,
        log: logger(),
        beat: Arc::default(),
        out: mpsc::channel().0,
        generation: None,
        configure: None,
        panics: 0,
        up_since: None,
        build_at: None,
        failure: None,
        leaks: 0,
    }
}

/// R28b-F02: a source that is down after a panic reports it again to a new connection (the collector would
/// otherwise see a silent source after a reconnect); once rebuilt it reports for itself.
#[test]
fn a_source_down_after_a_panic_reports_it_to_a_new_connection() {
    let (tx, rx) = mpsc::channel();
    let mut thread = bare_thread();
    thread.spec.status = Some(AgentMessage::GpuStatus);
    thread.out = tx;
    // The panic happens while no collector is connected: nothing can be sent then.
    thread.panicked("poll", &"injected");
    assert!(rx.try_recv().is_err());
    thread.command(Command::Connected(2));
    let (generation, sent) = rx.try_recv().unwrap();
    assert_eq!(
        (generation, sent),
        (
            2,
            vec![AgentMessage::GpuStatus(SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: "panicked in poll: injected; restart 1 of 5 in 1 s".into()
            })]
        )
    );
    // A source without a status message has nothing to report.
    let (tx, rx) = mpsc::channel();
    let mut quiet = bare_thread();
    quiet.out = tx;
    quiet.panicked("poll", &"injected");
    quiet.command(Command::Connected(3));
    assert!(rx.try_recv().is_err());
}

/// T5-F03: a rebuild after a panic that returns `Err` (a transient vendor error at init) is tried again after
/// FORGET instead of never, and the status a new connection receives carries the build error, not the stale
/// "tried again" panic report.
#[test]
fn a_failed_rebuild_after_a_panic_is_retried_and_reported() {
    let (tx, rx) = mpsc::channel();
    let mut thread = bare_thread();
    thread.spec.status = Some(AgentMessage::GpuStatus);
    thread.spec.make = Box::new(|| Err("init failed".to_owned()));
    thread.out = tx;
    thread.panicked("poll", &"injected");
    let before = Instant::now();
    thread.build();
    let wait = thread
        .build_at
        .map(|at| at.saturating_duration_since(before).as_secs());
    thread.command(Command::Connected(4));
    assert_eq!(
        (wait, rx.try_recv().ok()),
        (
            Some(FORGET.as_secs()),
            Some((
                4,
                vec![AgentMessage::GpuStatus(SourceStatus::Unavailable {
                    reason: ReasonCode::Panicked,
                    detail: "rebuilt after a panic, not started: init failed; tried again in 600 s"
                        .into()
                })]
            ))
        )
    );
}

/// T5-F03: a source whose first build returns `Err` cannot run here: it is not retried and has no status of its
/// own to replay.
#[test]
fn a_source_whose_first_build_fails_is_not_retried() {
    let (tx, rx) = mpsc::channel();
    let mut thread = bare_thread();
    thread.spec.status = Some(AgentMessage::GpuStatus);
    thread.out = tx;
    thread.build();
    thread.command(Command::Connected(1));
    assert_eq!((thread.build_at, rx.try_recv().ok()), (None, None));
}

/// A source whose drop panics: what it holds leaks.
struct PanicsOnDrop;

impl Source for PanicsOnDrop {
    fn poll(&mut self, _now: Instant, _out: &mut Vec<AgentMessage>) {}
}

impl Drop for PanicsOnDrop {
    #[allow(clippy::panic)]
    fn drop(&mut self) {
        panic!("injected fault: drop");
    }
}

/// T5-F04: each panic whose drop panics too leaks the source's resources; after MAX_LEAKS of them the source is
/// not built again (a slow retry would leak without bound over a soak), and the status says so. A source whose
/// drops succeed keeps its slow retries (BC-682).
#[test]
fn a_source_that_leaks_on_each_panic_is_not_rebuilt_without_bound() {
    let (tx, rx) = mpsc::channel();
    let mut thread = bare_thread();
    thread.spec.status = Some(AgentMessage::GpuStatus);
    thread.out = tx;
    thread.generation = Some(1);
    let mut planned = Vec::new();
    for _ in 0..MAX_LEAKS {
        thread.source = Some(Box::new(PanicsOnDrop));
        thread.panicked("poll", &"injected");
        planned.push(thread.build_at.is_some());
    }
    let last = rx.try_iter().last();
    let mut expected = vec![true; usize::try_from(MAX_LEAKS - 1).unwrap()];
    expected.push(false);
    assert_eq!(planned, expected);
    assert_eq!(
        last,
        Some((
            1,
            vec![AgentMessage::GpuStatus(SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: format!(
                    "panicked in poll: injected; its drop panicked {MAX_LEAKS} times (resources \
                     leaked): not built again until the agent restarts"
                )
            })]
        ))
    );
}

/// R28b-F02: a source still in a hung call is reported hung again to each new connection, once.
#[test]
fn a_source_still_hung_is_reported_to_a_new_connection() {
    let log = logger();
    let mode = Arc::new(Mutex::new(Mode::Hang));
    let builds = Arc::new(AtomicU32::new(0));
    let mut faulty = Runner::start(faulty_spec(&mode, &builds), &log).expect("faulty");
    faulty.connected(1);
    let limit = Duration::from_millis(200);
    let end = Instant::now() + WAIT;
    while faulty.hang(Instant::now(), limit, Some(1)).is_none() {
        assert!(Instant::now() < end, "no hang seen");
        std::thread::sleep(Duration::from_millis(10));
    }
    let hung = Some(AgentMessage::GpuStatus(SourceStatus::Unavailable {
        reason: ReasonCode::Hung,
        detail: "poll() did not return within 200 ms".into(),
    }));
    let second = faulty.hang(Instant::now(), limit, Some(2));
    let again = faulty.hang(Instant::now(), limit, Some(2));
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    assert_eq!(
        (second, again),
        (
            Some((
                "source faulty: poll() is still in its call; reported to the new connection"
                    .to_owned(),
                hung
            )),
            None
        )
    );
}

/// The waits after `n` panics in a row (no quiet run in between), in seconds.
fn waits(thread: &mut SourceThread, n: u32) -> Vec<Option<u64>> {
    (0..n)
        .map(|_| {
            let before = Instant::now();
            thread.panicked("poll", &"injected");
            thread
                .build_at
                .map(|at| at.saturating_duration_since(before).as_secs())
        })
        .collect()
}

/// R28b-F01: a source that keeps panicking uses up its restarts (1 s doubling), then is tried again once per
/// FORGET instead of never: a transient cause recovers without a restart of the agent.
#[test]
fn a_source_that_keeps_panicking_is_tried_again_once_per_quiet_window_after_the_restarts() {
    let mut thread = bare_thread();
    let forget = Some(FORGET.as_secs());
    assert_eq!(
        waits(&mut thread, MAX_RESTARTS + 2),
        [Some(1), Some(2), Some(4), Some(8), Some(16), forget, forget],
        "1 s doubling, then one attempt per FORGET"
    );
}

/// R28b-F01: only a run of FORGET since the last build starts the count again; the attempt after the restarts
/// were used up that panics at once waits FORGET again.
#[test]
fn only_a_quiet_run_since_the_last_build_resets_the_restarts() {
    let mut thread = bare_thread();
    let _ = waits(&mut thread, MAX_RESTARTS + 1);
    let built = Instant::now();
    thread.up_since = Some(built);
    thread.panicked_at("poll", &"injected", built);
    assert_eq!(
        thread
            .build_at
            .map(|at| at.saturating_duration_since(built).as_secs()),
        Some(FORGET.as_secs()),
        "built, then a panic at once"
    );
    thread.up_since = Some(built);
    let later = built + FORGET + Duration::from_secs(1);
    thread.panicked_at("poll", &"injected", later);
    assert_eq!(
        thread
            .build_at
            .map(|at| at.saturating_duration_since(later).as_secs()),
        Some(1),
        "a quiet run of FORGET: the count starts again"
    );
}

#[test]
fn messages_of_an_earlier_connection_are_dropped() {
    let log = logger();
    let counter = Runner::start(counter_spec(), &log).expect("counter");
    counter.connected(1);
    // Messages of connection 1 queue up, undrained.
    std::thread::sleep(Duration::from_millis(400));
    counter.connected(2);
    let fresh = collect_until(&counter, 2, |m| idle_count(m) >= 1);
    assert_eq!(
        fresh.first().cloned(),
        Some(AgentMessage::InputIdle { idle_ms: 1 }),
        "the source was connected again (counts from 1) and the messages of connection 1 are gone"
    );
}

#[test]
fn a_source_that_cannot_be_built_is_left_out_and_the_others_keep_reporting() {
    let log = logger();
    let flag = Arc::new(AtomicBool::new(false));
    let built = Arc::clone(&flag);
    let absent = Runner::start(
        Spec {
            name: "absent",
            make: Box::new(move || {
                built.store(true, Ordering::SeqCst);
                Err("no such device".to_owned())
            }),
            status: Some(AgentMessage::CoolerStatus),
        },
        &log,
    )
    .expect("absent");
    let counter = Runner::start(counter_spec(), &log).expect("counter");
    absent.connected(1);
    counter.connected(1);
    let counted = collect_until(&counter, 1, |m| idle_count(m) >= 3);
    let mut none = Vec::new();
    absent.drain(1, &mut none);
    assert_eq!(
        (flag.load(Ordering::SeqCst), none, idle_count(&counted) >= 3),
        (true, Vec::new(), true)
    );
}

/// A panic of the connection thread ends the worker with a failure, which the supervisor restarts.
#[test]
fn a_failed_connection_thread_ends_the_worker_with_a_restartable_code() {
    assert_eq!(
        crate::worker::code(crate::link::Ending::Failed),
        crate::exit::FAILED
    );
}
