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
        wake: None,
        generation: None,
        configure: None,
        panics: 0,
        up_since: None,
        build_at: None,
        failure: None,
        leaks: 0,
        due: None,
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

/// BC-3049 (item 309): a panic message or a build error of 300 bytes made a status detail over the wire's 256
/// bytes, which cannot be encoded: the link dropped the status whole and the collector kept the one before the
/// panic. The cause is cut to 128 bytes and the detail keeps its restart count and wait.
#[test]
fn a_long_panic_message_or_build_error_still_makes_a_status_that_encodes() {
    let (tx, rx) = mpsc::channel();
    let mut thread = bare_thread();
    thread.spec.status = Some(AgentMessage::GpuStatus);
    thread.spec.make = Box::new(|| Err("e".repeat(300)));
    thread.out = tx;
    thread.command(Command::Connected(5));
    thread.panicked("poll", &"p".repeat(300));
    thread.build();
    let mut details = Vec::new();
    while let Ok((_, sent)) = rx.try_recv() {
        for m in sent {
            assert!(m.to_payload().is_ok(), "{m:?}");
            if let AgentMessage::GpuStatus(SourceStatus::Unavailable { detail, .. }) = m {
                details.push(detail);
            }
        }
    }
    assert_eq!(details.len(), 2, "{details:?}");
    assert!(
        details[0].ends_with("; restart 1 of 5 in 1 s"),
        "{}",
        details[0]
    );
    assert!(
        details[1].ends_with("; tried again in 600 s"),
        "{}",
        details[1]
    );
    assert!(
        details
            .iter()
            .all(|d| d.len() <= perfy_wire::model::MAX_DETAIL)
    );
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

const HOUR: Duration = Duration::from_secs(3600);
const S: fn(u64) -> Duration = Duration::from_secs;

/// A faulty source blocked in its first `poll()`, and the start of that call (its beat). The test's looks are
/// times after that start, on a clock the test moves (item 549): no real sleep.
fn in_poll() -> (Runner, Arc<Mutex<Mode>>, Instant) {
    let log = logger();
    let mode = Arc::new(Mutex::new(Mode::Hang));
    let builds = Arc::new(AtomicU32::new(0));
    let faulty = Runner::start(faulty_spec(&mode, &builds), &log).expect("faulty");
    faulty.connected(1);
    let end = Instant::now() + WAIT;
    let since = loop {
        if let Some(("poll", since)) = *faulty.beat.lock().unwrap_or_else(PoisonError::into_inner) {
            break since;
        }
        assert!(Instant::now() < end, "the source never entered poll()");
        std::thread::sleep(Duration::from_millis(5));
    };
    (faulty, mode, since)
}

/// The first of `looks` (times after `since`) at which `runner` reports a hang of [`HANG_LIMIT`].
fn first_report(runner: &mut Runner, since: Instant, looks: &[Duration]) -> Option<Duration> {
    looks
        .iter()
        .copied()
        .find(|at| runner.hang(since + *at, HANG_LIMIT, Some(1)).is_some())
}

/// Looks every second from `from` to `to`, both included.
fn every_second(from: Duration, to: Duration) -> Vec<Duration> {
    let mut looks = Vec::new();
    let mut at = from;
    while at <= to {
        looks.push(at);
        at += S(1);
    }
    looks
}

/// Item 549 (BC-2680): a `poll()` frozen across an 8-hour sleep, 2 s before it and 20 s after it, is not reported
/// hung: the sleep counts one step. Before, the first look after the wake measured 8 hours on `Instant`.
#[test]
fn a_call_frozen_across_a_sleep_is_not_reported_hung() {
    let (mut faulty, mode, since) = in_poll();
    let mut looks = every_second(S(1), S(2));
    looks.extend(every_second(8 * HOUR + S(2), 8 * HOUR + S(22)));
    let reported = first_report(&mut faulty, since, &looks);
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    assert_eq!(reported, None);
}

/// Item 549: a call that hangs while the PC is awake is still reported at the first look past the limit.
#[test]
fn a_call_that_hangs_while_awake_is_reported_past_the_limit() {
    let (mut faulty, mode, since) = in_poll();
    let reported = first_report(&mut faulty, since, &every_second(S(1), S(40)));
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    assert_eq!(reported, Some(S(31)));
}

/// Item 549: a sleep counts [`AWAKE_STEP_MAX`] (6 s) toward the limit, no more and no less: 1 s before it, then 24 s
/// after it make 31 s.
#[test]
fn a_sleep_counts_one_step_toward_the_limit() {
    let (mut faulty, mode, since) = in_poll();
    let mut looks = vec![S(1)];
    looks.extend(every_second(8 * HOUR + S(1), 8 * HOUR + S(40)));
    let reported = first_report(&mut faulty, since, &looks);
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    assert_eq!(reported, Some(8 * HOUR + S(25)));
}

/// Item 549: the connection thread's next look comes when the awake count would pass the limit, and no later than
/// [`AWAKE_STEP_MAX`] after the last look, which counts at most that much: 7 s counted after a sleep leave 23 s
/// (next look in 6 s); 28 s counted leave 2 s and 1 ms.
#[test]
fn the_next_look_for_a_hang_follows_the_awake_count() {
    let (mut faulty, mode, since) = in_poll();
    let _ = first_report(&mut faulty, since, &[S(1), 8 * HOUR + S(1)]);
    let after_sleep = faulty.hang_check_at(since + 8 * HOUR + S(1), HANG_LIMIT);
    let _ = first_report(
        &mut faulty,
        since,
        &every_second(8 * HOUR + S(2), 8 * HOUR + S(22)),
    );
    let near_limit = faulty.hang_check_at(since + 8 * HOUR + S(22), HANG_LIMIT);
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    assert_eq!(
        (after_sleep, near_limit),
        (
            Some(since + 8 * HOUR + S(7)),
            Some(since + 8 * HOUR + S(24) + Duration::from_millis(1))
        )
    );
}

/// Item 549 (BC-2680): while the agent is not connected, the reconnection loop looks at the sources at least every
/// heartbeat (`link::wait_between`), so a call that hangs then counts its awake time and is reported at 31 s, as while
/// connected; the next connection is told at its first look (R28b-F02). A look at 1 s while connected, the
/// connection lost, looks every 5 s while disconnected, a new connection at 40 s.
#[test]
fn a_call_that_hangs_while_disconnected_is_reported_and_told_to_the_next_connection() {
    let (mut faulty, mode, since) = in_poll();
    let _ = faulty.hang(since + S(1), HANG_LIMIT, Some(1));
    let reported = (6..=36)
        .step_by(5)
        .map(S)
        .find(|at| faulty.hang(since + *at, HANG_LIMIT, None).is_some());
    let told = faulty.hang(since + S(40), HANG_LIMIT, Some(2));
    *mode.lock().unwrap_or_else(PoisonError::into_inner) = Mode::Healthy;
    let told_hung = matches!(
        told,
        Some((
            _,
            Some(AgentMessage::GpuStatus(SourceStatus::Unavailable {
                reason: ReasonCode::Hung,
                ..
            }))
        ))
    );
    assert_eq!((reported, told_hung), (Some(S(31)), true));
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

/// What a [`Periodic`] source saw: every poll (each one a wake-up of its thread), the reads (the polls at or
/// after the due time) and whether it was dropped.
#[derive(Default)]
struct Polls {
    calls: u32,
    reads: Vec<Instant>,
    dropped: bool,
}

/// A source due every `period` after its last read; `Configure::gpu_interval_ms` changes the period, counted from
/// the last read.
struct Periodic {
    period: Duration,
    next: Option<Instant>,
    polls: Arc<Mutex<Polls>>,
}

impl Periodic {
    fn spec(period: Duration, polls: &Arc<Mutex<Polls>>) -> Spec {
        let polls = Arc::clone(polls);
        Spec {
            name: "periodic",
            make: Box::new(move || {
                Ok(Box::new(Periodic {
                    period,
                    next: None,
                    polls: Arc::clone(&polls),
                }) as Box<dyn Source>)
            }),
            status: None,
        }
    }
}

impl Source for Periodic {
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        let mut polls = self.polls.lock().unwrap_or_else(PoisonError::into_inner);
        polls.calls += 1;
        if self.next.is_none_or(|n| now >= n) {
            polls.reads.push(now);
            self.next = now.checked_add(self.period);
            out.push(AgentMessage::InputIdle {
                idle_ms: u32::try_from(polls.reads.len()).unwrap_or(u32::MAX),
            });
        }
    }
    fn configure(&mut self, settings: &Configure) {
        self.period = Duration::from_millis(u64::from(settings.gpu_interval_ms));
        let last = self
            .polls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reads
            .last()
            .copied();
        if let Some(last) = last {
            self.next = last.checked_add(self.period);
        }
    }
    fn next_due(&self, now: Instant) -> Option<Instant> {
        Some(self.next.unwrap_or(now))
    }
}

impl Drop for Periodic {
    fn drop(&mut self) {
        self.polls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .dropped = true;
    }
}

/// Waits until `done` holds for what `polls` saw; panics after [`WAIT`].
fn until_polls(polls: &Arc<Mutex<Polls>>, done: impl Fn(&Polls) -> bool) {
    let end = Instant::now() + WAIT;
    while !done(&polls.lock().unwrap_or_else(PoisonError::into_inner)) {
        assert!(Instant::now() < end, "condition not met within {WAIT:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Item 255 (BC-2975): a source due every 300 ms is polled at its due times only: one wake-up per read, none
/// early, instead of a wake-up every 100 ms.
#[test]
fn a_source_sleeps_until_its_due_time() {
    let log = logger();
    let polls = Arc::new(Mutex::new(Polls::default()));
    let period = Duration::from_millis(300);
    let window = Duration::from_millis(1500);
    let runner = Runner::start(Periodic::spec(period, &polls), &log).expect("periodic");
    runner.connected(1);
    until_polls(&polls, |p| !p.reads.is_empty());
    std::thread::sleep(window);
    drop(runner);
    let polls = polls.lock().unwrap_or_else(PoisonError::into_inner);
    let gaps: Vec<Duration> = polls
        .reads
        .windows(2)
        .map(|w| w[1].saturating_duration_since(w[0]))
        .collect();
    println!(
        "a source due every {period:?}: {} wake-ups and {} reads in about {window:?} (a 100 ms poll: {})",
        polls.calls,
        polls.reads.len(),
        window.as_millis() / POLL.as_millis()
    );
    assert!(
        polls.calls == u32::try_from(polls.reads.len()).unwrap_or(0)
            && polls.reads.len() >= 2
            && polls.calls <= 7
            && gaps.iter().all(|g| *g >= period),
        "wake-ups {}, reads {}, gaps {gaps:?}",
        polls.calls,
        polls.reads.len()
    );
}

/// Item 255: the end of the connection thread (the runner dropped) ends a source thread that sleeps until a due
/// time an hour away at once, not at that time.
#[test]
fn a_stop_wakes_a_waiting_source_at_once() {
    let log = logger();
    let polls = Arc::new(Mutex::new(Polls::default()));
    let runner =
        Runner::start(Periodic::spec(Duration::from_secs(3600), &polls), &log).expect("periodic");
    runner.connected(1);
    until_polls(&polls, |p| !p.reads.is_empty());
    let asked = Instant::now();
    drop(runner);
    until_polls(&polls, |p| p.dropped);
    println!("stopped after {:?}", asked.elapsed());
}

/// Item 255: a stop that comes before the thread waits is not lost: a thread whose runner is dropped before it
/// waits ends (its source specification is released), and so does one whose channel is closed before its wait.
#[test]
fn a_stop_before_the_wait_is_not_lost() {
    let log = logger();
    let token = Arc::new(());
    let held = Arc::clone(&token);
    let runner = Runner::start(
        Spec {
            name: "early",
            make: Box::new(move || {
                let _ = &held;
                Ok(Box::new(Counter(0)) as Box<dyn Source>)
            }),
            status: None,
        },
        &log,
    )
    .expect("early");
    drop(runner);
    let end = Instant::now() + WAIT;
    while Arc::strong_count(&token) > 1 {
        assert!(Instant::now() < end, "the thread did not end");
        std::thread::sleep(Duration::from_millis(10));
    }
    let (tx, rx) = mpsc::channel();
    drop(tx);
    let (done_tx, done) = mpsc::channel();
    std::thread::spawn(move || {
        let polls = Arc::new(Mutex::new(Polls::default()));
        let mut thread = bare_thread();
        thread.source = Some(Box::new(Periodic {
            period: Duration::from_secs(3600),
            next: Instant::now().checked_add(Duration::from_secs(3600)),
            polls,
        }));
        thread.generation = Some(1);
        thread.due = Instant::now().checked_add(Duration::from_secs(3600));
        thread.run(&rx);
        let _ = done_tx.send(());
    });
    assert_eq!(
        done.recv_timeout(WAIT),
        Ok(()),
        "a closed channel ends the wait"
    );
}

/// Item 255: a wake-up before the due time (spurious, or the clock read again after MAX_WAIT) polls nothing and
/// keeps the due time; at the due time the source is read.
#[test]
fn a_wake_up_before_the_due_time_changes_nothing() {
    let (tx, rx) = mpsc::channel();
    let polls = Arc::new(Mutex::new(Polls::default()));
    let mut thread = bare_thread();
    thread.out = tx;
    thread.source = Some(Box::new(Periodic {
        period: Duration::from_secs(3600),
        next: None,
        polls: Arc::clone(&polls),
    }));
    thread.generation = Some(1);
    let t = Instant::now();
    assert!(thread.turn(true, t), "a command polls at once");
    let due = thread.due;
    assert!(thread.turn(false, t + MAX_WAIT));
    let early = (
        polls.lock().unwrap_or_else(PoisonError::into_inner).calls,
        thread.due,
        rx.try_iter().count(),
    );
    assert!(thread.turn(false, t + Duration::from_secs(3600)));
    let read = polls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .reads
        .len();
    assert_eq!(
        (early, read),
        ((1, due, 1), 2),
        "one poll for the command, none for the early wake-up, one read at the due time"
    );
}

/// Item 255: a source that says it is due at once again is not polled in a loop: its next timed poll is POLL
/// later, as before item 255.
#[test]
fn a_source_due_at_once_again_waits_the_shortest_period() {
    /// A source that is always due (a garbage due time).
    struct AlwaysDue;
    impl Source for AlwaysDue {
        fn poll(&mut self, _now: Instant, _out: &mut Vec<AgentMessage>) {}
        fn next_due(&self, now: Instant) -> Option<Instant> {
            now.checked_sub(Duration::from_secs(1))
        }
    }
    let mut thread = bare_thread();
    thread.source = Some(Box::new(AlwaysDue));
    thread.generation = Some(1);
    let t = Instant::now();
    assert!(thread.turn(true, t));
    assert_eq!(thread.due, Some(t + POLL));
}

/// Item 255: a changed interval takes effect at once: the settings wake a source that sleeps until a due time an
/// hour away, and it is read at the new period from then on.
#[test]
fn a_changed_interval_takes_effect_without_waiting_for_the_old_one() {
    let log = logger();
    let polls = Arc::new(Mutex::new(Polls::default()));
    let runner =
        Runner::start(Periodic::spec(Duration::from_secs(3600), &polls), &log).expect("periodic");
    runner.connected(1);
    until_polls(&polls, |p| p.reads.len() == 1);
    runner.configure(&Configure {
        gpu: true,
        gpu_interval_ms: 200,
    });
    until_polls(&polls, |p| p.reads.len() >= 3);
}

/// A panic of the connection thread ends the worker with a failure, which the supervisor restarts.
#[test]
fn a_failed_connection_thread_ends_the_worker_with_a_restartable_code() {
    assert_eq!(
        crate::worker::code(crate::link::Ending::Failed),
        crate::exit::FAILED
    );
}
