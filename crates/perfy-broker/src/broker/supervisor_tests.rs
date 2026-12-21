//! Supervisor tests: the real loop, real helper processes (this test binary running the ignored test
//! [`fake_helper`] in a job, with the helper mitigation set and the two pipes), and a scripted [`Machine`].

use super::*;
use crate::broker::settings::MemoryStore;
use perfy_wire::broker::{COMMAND_LEN, RmField, RmSample};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Test timings: short waits so that restarts and timeouts happen within seconds.
const FAST: Timings = Timings {
    init_timeout: Duration::from_secs(20),
    heartbeat: Duration::from_millis(1500),
    stop_wait: Duration::from_secs(5),
    recheck: Duration::from_millis(100),
    config_retry: Duration::from_millis(300),
    backoff_base: Duration::from_millis(50),
    backoff_max: Duration::from_millis(200),
    crash_loop_after: 3,
    crash_loop_retry: Duration::from_millis(400),
    stable_run: Duration::from_secs(60),
    settle_interval: Duration::from_millis(50),
    settle_cap: Duration::from_secs(2),
    // DEC-259: two equal snapshots end the first start's phase too, as before; the quiet tests set their own.
    first_quiet: Duration::ZERO,
    // RS-3: an hour, so that only the idle tests idle.
    idle_after: Duration::from_secs(3600),
    listener_check: Duration::from_millis(50),
    // Item 304: one sample makes a field reported, so that a test's fake helper teaches it at once.
    evidence: Evidence {
        records: 1,
        span: Duration::ZERO,
    },
};

#[derive(Default)]
struct Script {
    sdk_dir: Option<Result<Option<String>, String>>,
    preflight: Option<Result<(), String>>,
    /// Snapshots handed out in order; then empty ones.
    snapshots: Vec<Snapshot>,
    snapshots_taken: u32,
    preflights: u32,
    events: Vec<String>,
    infos: Vec<String>,
    store: MemoryStore,
    /// The next writes of the disabled state that fail (OFF-EDGE: a mark the broker cannot write).
    failing_writes: u32,
    /// The writes of the disabled state tried.
    writes: u32,
    /// How far the clock of the waits between runs and of the settle phases is ahead of `Instant` (a sleep of the PC,
    /// integration follow-up review SR-02), and how often that clock was read.
    skew: Duration,
    clock_reads: u32,
    /// A sleep of the PC still to come: at the read of that number (`clock_reads`), the clock moves forward by the
    /// duration (review SR-02-R1: a sleep placed between two given reads, not at a moment of the test thread).
    sleep_at: Option<(u32, Duration)>,
    /// How far each snapshot moves that clock forward: a snapshot that slow (review SR-R2-01).
    slow_snapshots: Duration,
    /// A sleep of the PC during a snapshot: during that snapshot (`snapshots_taken`), the clock moves forward by the
    /// duration (review SR-R2-02).
    snapshot_sleep: Option<(u32, Duration)>,
    /// A supervisor held during a snapshot: that snapshot (`snapshots_taken`) returns after the duration of real time,
    /// without the script's lock (review SR-R2-03).
    snapshot_hold: Option<(u32, Duration)>,
}

impl Script {
    /// Puts a sleep of `by` at the `n`-th read of the clock from now.
    fn sleep_at_read(&mut self, n: u32, by: Duration) {
        self.sleep_at = Some((self.clock_reads + n, by));
    }

    /// Puts a sleep of `by` during the `n`-th snapshot from now.
    fn sleep_during_snapshot(&mut self, n: u32, by: Duration) {
        self.snapshot_sleep = Some((self.snapshots_taken + n, by));
    }

    /// Holds the supervisor for `d` of real time in the `n`-th snapshot from now.
    fn hold_during_snapshot(&mut self, n: u32, d: Duration) {
        self.snapshot_hold = Some((self.snapshots_taken + n, d));
    }
}

/// Item 499: the switch read from `config.toml` (`None`: `auto`) and how often it was read; apart from the script,
/// whose lock the tests of a held supervisor hold at its event writes, while the run reads the switch every recheck.
#[derive(Default)]
struct Switch {
    mode: Option<Result<VendorMode, String>>,
    reads: u32,
}

#[derive(Clone, Default)]
struct FakeMachine(Arc<Mutex<Script>>, Arc<Mutex<Switch>>);

impl FakeMachine {
    fn lock(&self) -> MutexGuard<'_, Script> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn switch(&self) -> MutexGuard<'_, Switch> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Item 499: what the next reads of the switch give.
    fn set_switch(&self, mode: Result<VendorMode, String>) {
        self.switch().mode = Some(mode);
    }
}

/// The store lives in the script; the trait hands out `&mut dyn DisabledStore`, so the fake keeps a store of
/// its own that mirrors the script's after each call.
struct Machined {
    shared: FakeMachine,
    store: SharedStore,
}

struct SharedStore(FakeMachine);

impl DisabledStore for SharedStore {
    fn disabled(&mut self) -> Result<Option<String>, String> {
        self.0.lock().store.disabled()
    }
    fn disable(&mut self, why: &str) -> Result<(), String> {
        let mut s = self.0.lock();
        s.writes += 1;
        if s.failing_writes > 0 {
            s.failing_writes -= 1;
            return Err("Access is denied. (os error 5)".to_owned());
        }
        s.store.disable(why)
    }
}

impl Machine for Machined {
    fn sdk_dir(&mut self) -> Result<Option<String>, String> {
        self.shared
            .lock()
            .sdk_dir
            .clone()
            .unwrap_or(Ok(Some(r"C:\PerfyFakeSdk\bin".to_owned())))
    }
    fn preflight(&mut self) -> Result<(), String> {
        let mut s = self.shared.lock();
        s.preflights += 1;
        s.preflight.clone().unwrap_or(Ok(()))
    }
    fn switch(&mut self) -> Result<VendorMode, String> {
        let mut s = self.shared.switch();
        s.reads += 1;
        s.mode.clone().unwrap_or(Ok(VendorMode::Auto))
    }
    fn snapshot(&mut self) -> Snapshot {
        let (snapshot, hold) = {
            let mut s = self.shared.lock();
            s.snapshots_taken += 1;
            let slow = s.slow_snapshots;
            s.skew += slow;
            if let Some((at, by)) = s.snapshot_sleep
                && s.snapshots_taken >= at
            {
                s.skew += by;
                s.snapshot_sleep = None;
            }
            let hold = match s.snapshot_hold {
                Some((at, d)) if s.snapshots_taken >= at => {
                    s.snapshot_hold = None;
                    d
                }
                _ => Duration::ZERO,
            };
            let snapshot = if s.snapshots.is_empty() {
                Snapshot::empty()
            } else {
                s.snapshots.remove(0)
            };
            (snapshot, hold)
        };
        std::thread::sleep(hold);
        snapshot
    }
    fn store(&mut self) -> &mut dyn DisabledStore {
        &mut self.store
    }
    fn error_event(&mut self, text: &str) {
        self.shared.lock().events.push(text.to_owned());
    }
    fn info_event(&mut self, text: &str) {
        self.shared.lock().infos.push(text.to_owned());
    }
    fn chip_ids_event(&mut self, text: &str) {
        self.shared.lock().infos.push(format!("#4 {text}"));
    }
    fn bus_held_event(&mut self, text: &str) {
        self.shared.lock().infos.push(format!("#5 {text}"));
    }
    fn now(&self) -> Instant {
        let mut s = self.shared.lock();
        s.clock_reads += 1;
        if let Some((at, by)) = s.sleep_at
            && s.clock_reads >= at
        {
            s.skew += by;
            s.sleep_at = None;
        }
        Instant::now() + s.skew
    }
}

/// Waits up to 30 s for `f`.
fn wait_until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn self_exe() -> String {
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    exe.strip_prefix("\\\\?\\").unwrap_or(exe).to_owned()
}

/// The fake helper in mode `mode` (see [`fake_helper`]), with the production mitigation set and job shape.
fn launch(mode: &str) -> Launch {
    launch_counted(mode, None)
}

/// [`launch`], with the file in which the fake helper counts its starts (`PERFY_T_COUNTER`).
fn launch_counted(mode: &str, counter: Option<&str>) -> Launch {
    let root = std::env::var("SystemRoot").unwrap();
    let mut env = vec![
        ("SystemRoot".to_owned(), root.clone()),
        ("PATH".to_owned(), format!("{root}\\System32;{root}")),
        ("PERFY_T_HELPER".to_owned(), mode.to_owned()),
    ];
    if let Some(path) = counter {
        env.push(("PERFY_T_COUNTER".to_owned(), path.to_owned()));
    }
    Launch {
        exe: self_exe(),
        // The SDK folder and the arguments after it (`--reported <bits>`, item 304) that the supervisor appends follow
        // `--`, so libtest takes them as more (non-matching) test filters, not as options.
        args: [
            "--exact",
            "broker::supervisor::tests::fake_helper",
            "--ignored",
            "--",
        ]
        .map(str::to_owned)
        .to_vec(),
        cwd: format!("{root}\\System32"),
        env,
        policy: perfy_win::helper::mitigation_policy(perfy_win::helper::Optional::default()),
        cpu_percent: 50,
        pipe_sddl: {
            let me = perfy_win::token::process_user_sid().unwrap();
            format!("O:{me}D:P(A;;FA;;;{me})")
        },
        fallback_exe: None,
    }
}

fn start(mode: &str, machine: &FakeMachine) -> (Supervisor, Arc<Hub>) {
    start_with(mode, machine, FAST)
}

fn start_with(mode: &str, machine: &FakeMachine, timings: Timings) -> (Supervisor, Arc<Hub>) {
    let hub = Arc::new(Hub::default());
    let m = Machined {
        shared: machine.clone(),
        store: SharedStore(machine.clone()),
    };
    let s = Supervisor::start(Box::new(m), launch(mode), Arc::clone(&hub), timings, true).unwrap();
    (s, hub)
}

/// A snapshot holding one running driver service `name` (a new service against [`Snapshot::empty`]).
fn with_driver(name: &str) -> Snapshot {
    let added = perfy_win::scm::ServiceEntry {
        name: name.to_owned(),
        kind: 1,
        state: perfy_win::scm::RUNNING,
        config: Ok(("\\??\\C:\\x.sys".to_owned(), 3)),
    };
    Snapshot {
        services: Ok(vec![added]),
        ..Snapshot::empty()
    }
}

/// The snapshots of a first start whose services are stable at once (the two settle snapshots of DEC-103, the
/// second the reference), then an after snapshot with the new running driver service `name`.
fn side_effect_snapshots(name: &str) -> Vec<Snapshot> {
    vec![Snapshot::empty(), Snapshot::empty(), with_driver(name)]
}

/// The snapshots of a resume whose services are stable at once (the two settle snapshots, the second the
/// reference), then an after snapshot with the new driver service `name`.
fn resume_side_effect_snapshots(name: &str) -> Vec<Snapshot> {
    vec![Snapshot::empty(), Snapshot::empty(), with_driver(name)]
}

/// SG3B-F01: the source is disabled after the side effect `name`, no helper starts again, the state is
/// persisted and one event is written.
fn assert_disabled_once(machine: &FakeMachine, hub: &Hub, name: &str) {
    let status = wait_for(
        hub,
        "disabled",
        is(State::Disabled, Some(ReasonCode::UnexpectedSideEffect)),
    );
    assert!(status.detail.contains(name), "{status:?}");
    std::thread::sleep(FAST.recheck * 3);
    let m = machine.lock();
    assert_eq!(m.preflights, 1, "never started again");
    assert!(m.store.0.as_deref().unwrap_or_default().contains(name));
    assert_eq!(m.events.len(), 1, "{:?}", m.events);
}

/// Waits up to 30 s for the hub's rmsdk status to satisfy `f`; returns it.
fn wait_for(hub: &Hub, what: &str, f: impl Fn(&Status) -> bool) -> Status {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(s) = hub.current(Source::Rmsdk)
            && f(&s)
        {
            return s;
        }
        assert!(
            Instant::now() < end,
            "{what}: last status {:?}",
            hub.current(Source::Rmsdk)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn is(state: State, reason: Option<ReasonCode>) -> impl Fn(&Status) -> bool {
    move |s| s.state == state && s.reason == reason
}

/// B1: the bucket admits a burst of BURST samples, then RATE a second, and never stores more than BURST.
#[test]
fn the_sample_bucket_admits_a_burst_then_its_rate() {
    let t0 = Instant::now();
    let mut b = SampleBucket::new(t0);
    let burst = (0..100).filter(|_| b.take(t0)).count() as u64;
    assert_eq!(
        (burst, b.dropped()),
        (SampleBucket::BURST, 100 - SampleBucket::BURST)
    );
    let t1 = t0 + Duration::from_secs(1);
    let second = (0..100).filter(|_| b.take(t1)).count() as u64;
    assert_eq!(second, SampleBucket::RATE, "one second of refill");
    let t2 = t1 + Duration::from_secs(3600);
    let after_an_hour = (0..100).filter(|_| b.take(t2)).count() as u64;
    assert_eq!(
        after_an_hour,
        SampleBucket::BURST,
        "the refill stops at the burst"
    );
    // Frequent calls lose no refill: 1 000 calls 1 ms apart give one second of refill.
    let mut b = SampleBucket::new(t0);
    while b.take(t0) {}
    let admitted = (1..=1000u64)
        .filter(|ms| b.take(t0 + Duration::from_millis(*ms)))
        .count() as u64;
    assert_eq!(admitted, SampleBucket::RATE);
    assert!(SampleBucket::BURST * 2 < crate::broker::hub::SUBSCRIBER_QUEUE as u64);
}

/// B1: a helper that floods well-formed samples keeps the hub's subscriber (the collector's connection): the
/// excess is dropped at the supervisor, one error event says so, and the samples after the flood still arrive.
/// Item 217 (security review L3): a helper whose copy does not start (here, a path that does not exist; on a PC,
/// for example, an application-control path rule) starts from the fallback, this executable, and runs.
#[test]
fn a_helper_whose_copy_does_not_start_runs_from_the_fallback() {
    let machine = FakeMachine::default();
    let hub = Arc::new(Hub::default());
    let m = Machined {
        shared: machine.clone(),
        store: SharedStore(machine.clone()),
    };
    let dir = std::env::temp_dir().join(format!("perfy-no-copy-{}", std::process::id()));
    let missing = dir.join("perfy-broker-0000000000000000.exe");
    let launch = launch("ok").with_image(Some(missing.to_str().unwrap().to_owned()));
    assert_eq!(launch.fallback_exe.as_deref(), Some(self_exe().as_str()));
    let s = Supervisor::start(Box::new(m), launch, Arc::clone(&hub), FAST, true).unwrap();
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
}

#[test]
fn a_flooding_helper_cannot_drop_the_collector_subscription() {
    let machine = FakeMachine::default();
    let (s, hub) = start("flood", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    // The helper floods 1 s after its Running, then sends one sample every 500 ms; nothing is read meanwhile.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(hub.subscribers(), 1, "the subscription survived the flood");
    let queued = rx.try_iter().count() as u64;
    assert!(
        (1..=crate::broker::hub::SUBSCRIBER_QUEUE as u64).contains(&queued),
        "{queued}"
    );
    let after = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(after, crate::broker::hub::Item::Sample(..)),
        "{after:?}"
    );
    s.stop();
    let m = machine.lock();
    let floods: Vec<&String> = m
        .events
        .iter()
        .filter(|e| e.starts_with("rmsdk: the helper sent samples faster than 24 a second"))
        .collect();
    assert_eq!(floods.len(), 1, "{:?}", m.events);
}

/// The number of dropped samples a run ended with ("stopped: N samples over 24 a second dropped in this run").
fn dropped_at_the_end(detail: &str) -> Option<u64> {
    detail
        .strip_prefix("stopped: ")?
        .strip_suffix(" samples over 24 a second dropped in this run")?
        .parse()
        .ok()
}

/// Whether a run ended as a flood: more drops than the allowance, which refills 4 a second while the flood's
/// records arrive (one more than [`MAX_DROPPED`] when they all arrive at once; more when a loaded machine spreads
/// them out, FLAKY-LOAD, BC-2502).
fn ended_as_a_flood(st: &Status) -> bool {
    st.state == State::Unavailable
        && dropped_at_the_end(&st.detail).is_some_and(|n| n > MAX_DROPPED)
}

/// T5-F02: a helper that keeps flooding past [`MAX_DROPPED`] dropped samples is ended as malformed (it would
/// otherwise keep the broker's reader and supervisor threads busy for as long as it runs); the subscription stays.
#[test]
fn a_helper_that_keeps_flooding_is_ended() {
    let machine = FakeMachine::default();
    let timings = Timings {
        backoff_base: Duration::from_secs(30),
        backoff_max: Duration::from_secs(30),
        ..FAST
    };
    let (s, hub) = start_with("flood-long", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    let ended = wait_for(&hub, "ended", ended_as_a_flood);
    assert_eq!(hub.subscribers(), 1, "the subscription survived the flood");
    assert_eq!(
        rx.try_iter().last(),
        Some(crate::broker::hub::Item::Status(Source::Rmsdk, ended))
    );
    s.stop();
}

/// N1r2b-I01: samples that arrive while the services settle after a resume take from the flood limit too
/// (they are discarded), so a helper that floods then is ended instead of keeping the broker's threads busy.
#[test]
fn a_helper_that_floods_while_the_services_settle_is_ended() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_interval: Duration::from_secs(3),
        backoff_base: Duration::from_secs(30),
        backoff_max: Duration::from_secs(30),
        ..FAST
    };
    let (s, hub) = start_with("flood-long", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    // The helper floods 1 s after its Running, within the settle phase of at least 6 s.
    s.resume();
    let ended = wait_for(&hub, "ended", |st| st.state == State::Unavailable);
    assert!(ended_as_a_flood(&ended), "{ended:?}");
    s.stop();
}

/// T5-F02: the queue between a helper's record reader and its supervisor is bounded, so a supervisor that stalls
/// (a snapshot, an event-log write) blocks the reader and the helper's pipe instead of growing the broker.
#[test]
fn the_record_queue_is_bounded() {
    let (tx, _rx) = events();
    let queued = (0..RECORD_QUEUE * 2)
        .take_while(|_| tx.try_send(Event::Control(Control::Resume)).is_ok())
        .count();
    assert_eq!(queued, RECORD_QUEUE);
}

/// T5-F01: a helper that floods status changes (each one differs from the last, so the hub would publish every
/// one) keeps the collector's subscription: the run ends as malformed once the status bucket is empty, and the
/// current status says so instead of a stale one.
#[test]
fn a_status_flooding_helper_cannot_drop_the_collector_subscription() {
    let machine = FakeMachine::default();
    // A long backoff: one flooding run within the test window.
    let timings = Timings {
        backoff_base: Duration::from_secs(30),
        backoff_max: Duration::from_secs(30),
        ..FAST
    };
    let (s, hub) = start_with("flood-status", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    // The helper floods 1 s after its Running; nothing is read meanwhile.
    let ended = wait_for(&hub, "ended", |st| {
        st.state == State::Unavailable && st.detail.contains("statuses faster than 4 a second")
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(hub.subscribers(), 1, "the subscription survived the flood");
    let queued: Vec<crate::broker::hub::Item> = rx.try_iter().collect();
    assert_eq!(
        queued.last(),
        Some(&crate::broker::hub::Item::Status(Source::Rmsdk, ended)),
        "the last status published is the current one"
    );
    s.stop();
    let m = machine.lock();
    let floods = m
        .events
        .iter()
        .filter(|e| e.starts_with("rmsdk: the helper sent statuses faster than 4 a second"))
        .count();
    assert_eq!(floods, 1, "{:?}", m.events);
}

/// N1r2b-L01: runs the `paced-statuses` helper (6 status changes 500 ms apart, samples every 100 ms) and holds
/// the supervisor for 3.3 s right after its `Running` (the fake machine's lock: the supervisor waits in its next
/// event write, as it would in a slow snapshot or event-log write); returns whether the run survived: still
/// `Running` after the stall, no restart, no error event.
fn run_survives_a_held_supervisor(timings: Timings) -> Result<(), String> {
    let machine = FakeMachine::default();
    let (s, hub) = start_with("paced-statuses", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    {
        let _held = machine.lock();
        std::thread::sleep(Duration::from_millis(3300));
    }
    // The queued records are processed, then the helper's last status change: Running after its third
    // Unavailable, waited for on the subscription rather than slept for (BC-2891). A run that ended starts the
    // helper again, whose statuses end the wait as well; the start count below shows it.
    let end = Instant::now() + Duration::from_secs(30);
    let mut contended = 0u32;
    loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(crate::broker::hub::Item::Status(Source::Rmsdk, st)) => {
                if st.reason == Some(ReasonCode::Contended) {
                    contended += 1;
                } else if st.state == State::Running && contended >= 3 {
                    break;
                }
            }
            Ok(_) => {}
            Err(e) => {
                s.stop();
                return Err(format!(
                    "{e:?} before the last Running ({contended} Unavailable seen)"
                ));
            }
        }
    }
    let current = hub.current(Source::Rmsdk);
    s.stop();
    let m = machine.lock();
    if current.as_ref().map(|c| c.state) != Some(State::Running)
        || m.preflights != 1
        || !m.events.is_empty()
    {
        return Err(format!(
            "status {current:?}, starts {}, events {:?}",
            m.preflights, m.events
        ));
    }
    Ok(())
}

/// N1r2b-L01: the status bucket is charged at each record's arrival, so statuses that queued while the
/// supervisor was held (2 a second, within the limit of 4) do not end the run when they are processed at once.
#[test]
fn statuses_queued_behind_a_held_supervisor_are_charged_at_their_arrival() {
    let timings = Timings {
        heartbeat: Duration::from_secs(10),
        ..FAST
    };
    assert_eq!(run_survives_a_held_supervisor(timings), Ok(()));
}

/// N1r2b-L01 (same class): the heartbeat is judged by when records arrived, so a supervisor held past the
/// heartbeat with records queued does not end a helper that kept sending.
#[test]
fn a_supervisor_held_past_the_heartbeat_does_not_end_a_helper_that_kept_sending() {
    assert_eq!(run_survives_a_held_supervisor(FAST), Ok(()));
}

/// T5-F01: the two flood limits together stay below the subscriber queue that both sources share, with the
/// supervisor's own statuses of a run (starting, the end) on top.
#[test]
fn the_flood_limits_fit_the_subscriber_queue() {
    let per_source = SampleBucket::BURST + StatusBucket::BURST + 2;
    assert!(per_source * 2 < crate::broker::hub::SUBSCRIBER_QUEUE as u64);
    let t0 = Instant::now();
    let mut b = StatusBucket::new(t0);
    let burst = (0..100).filter(|_| b.take(t0)).count() as u64;
    assert_eq!(burst, StatusBucket::BURST);
    let second = (0..100)
        .filter(|_| b.take(t0 + Duration::from_secs(1)))
        .count() as u64;
    assert_eq!(second, StatusBucket::RATE);
}

/// A supervisor's loop state on `machine`, without its thread (for the tests that call its steps directly).
fn test_run(machine: &FakeMachine) -> Run {
    let (sender, events) = events();
    Run {
        source: Source::Rmsdk,
        machine: Box::new(Machined {
            shared: machine.clone(),
            store: SharedStore(machine.clone()),
        }),
        launch: launch("ok"),
        hub: Arc::new(Hub::default()),
        timings: FAST,
        events,
        sender,
        spawn_reader,
        generation: 0,
        noted: None,
        noted_text: String::new(),
        budget: Budget::new(),
        relay_budget: Budget::new(),
        chip_budget: Budget::new(),
        chip_line: String::new(),
        held_budget: Budget::new(),
        held_line: String::new(),
        settle: None,
        listening: Listening::new(Instant::now(), Audience::default()),
        refused: None,
        learner: Learner::new(FAST.evidence, Reported::NONE, Reported::NONE),
        origin: Instant::now(),
        published: false,
        switch: None,
        switch_error: String::new(),
    }
}

/// Review of items 472 and 473, R-4: the guards of `Run::bus_held`, called directly (the wire refuses a `Running`
/// status with a reason, so a helper cannot send one): a held-bus line is one only from the PawnIO source, without a
/// reason and with code 0; any other status of that shape is not taken (the loop relays it as a plain `Running`) and
/// writes no event.
#[test]
fn a_held_bus_line_is_taken_only_from_pawnio_without_a_reason_or_code() {
    let line = "ISA bus held: simulated module error";
    let machine = FakeMachine::default();
    let mut rmsdk = test_run(&machine);
    assert!(!rmsdk.bus_held(&Status::new(State::Running, None, 0, line)));
    let mut pawnio = test_run(&machine);
    pawnio.source = Source::Pawnio;
    let with_reason = Status {
        state: State::Running,
        reason: Some(ReasonCode::Transient),
        code: 0,
        detail: line.to_owned(),
    };
    assert!(!pawnio.bus_held(&with_reason));
    assert!(!pawnio.bus_held(&Status::new(State::Running, None, 7, line)));
    assert!(
        machine.lock().infos.is_empty(),
        "{:?}",
        machine.lock().infos
    );
    assert!(pawnio.bus_held(&Status::new(State::Running, None, 0, line)));
    assert_eq!(
        machine.lock().infos,
        [
            "#5 pawnio: the ISA bus (Super I/O) is held after 5 failed cycles in a row, until the next start or \
             resume: simulated module error"
        ]
    );
}

/// N1r2b-L02: drops spread over a long run (one a second for an hour, the noise of supervisor stalls) never end
/// it; only a sustained flood does.
#[test]
fn drops_spread_over_a_long_run_do_not_end_it() {
    let machine = FakeMachine::default();
    let mut run = test_run(&machine);
    let t0 = Instant::now();
    let mut samples = SampleBucket::new(t0);
    let mut drops = DropAllowance::new(t0);
    for s in 0..3600u64 {
        let at = t0 + Duration::from_secs(s);
        // A burst one more than the refill of a second: one drop a second.
        for _ in 0..=SampleBucket::BURST {
            assert!(
                run.admit(&mut samples, &mut drops, at).is_ok(),
                "ended at second {s} after {} drops",
                samples.dropped()
            );
        }
    }
    assert_eq!(samples.dropped(), 3600);
}

/// N1r2b-L02: a flood of more than the allowance at once ends the run with the total count.
#[test]
fn a_sustained_flood_ends_the_run() {
    let machine = FakeMachine::default();
    let mut run = test_run(&machine);
    let t0 = Instant::now();
    let mut samples = SampleBucket::new(t0);
    let mut drops = DropAllowance::new(t0);
    let ended = (0..1000)
        .map(|_| run.admit(&mut samples, &mut drops, t0))
        .find_map(Result::err);
    assert_eq!(
        ended.as_deref(),
        Some("stopped: 241 samples over 24 a second dropped in this run")
    );
}

/// N1r2b-L03: the first-drop event of each run takes from the event budget, so a helper that floods once per
/// run writes at most [`Budget::PER_HOUR`] of them an hour (the Application log keeps the evidence events).
#[test]
fn sample_flood_events_are_limited_by_the_event_budget() {
    let machine = FakeMachine::default();
    let mut run = test_run(&machine);
    let t0 = Instant::now();
    for _ in 0..40 {
        // A new run each time: a full bucket, emptied, then one drop.
        let mut samples = SampleBucket::new(t0);
        let mut drops = DropAllowance::new(t0);
        for _ in 0..=SampleBucket::BURST {
            run.admit(&mut samples, &mut drops, t0).unwrap();
        }
    }
    assert_eq!(machine.lock().events.len() as u32, Budget::PER_HOUR);
}

/// N1r2b-L03: the status-flood event of each run takes from the same event budget.
#[test]
fn status_flood_events_are_limited_by_the_event_budget() {
    let machine = FakeMachine::default();
    let mut run = test_run(&machine);
    for _ in 0..40 {
        run.status_flood();
    }
    assert_eq!(machine.lock().events.len() as u32, Budget::PER_HOUR);
}

/// Item 292 follow-up review I-4: the helper's status changes take a budget of their own. A status that changes every
/// second (a record of zeros among readings) uses up its [`Budget::PER_HOUR`] events; the supervisor's own events
/// after it (the evidence of a verified start, a crash loop, a hang) are still written. Before the fix the two shared
/// one budget, and the alternation left those out for the rest of the hour.
#[test]
fn a_flapping_helper_status_leaves_the_supervisor_its_own_budget() {
    let machine = FakeMachine::default();
    let mut run = test_run(&machine);
    for _ in 0..Budget::PER_HOUR {
        run.relay(
            State::Unavailable,
            Some(ReasonCode::Transient),
            0,
            crate::broker::rmsdk_helper::UNFILLED,
        );
        run.relay(State::Running, None, 0, "");
    }
    let crash = "the helper exited with code 0xc0000005";
    let hang = "the helper sent nothing in time (after Running) and was stopped";
    let evidence = "rmsdk: Running after a passed side-effect check (fake)";
    run.note(State::Running, None, Note::Always, evidence);
    run.publish_as(
        State::Unavailable,
        Some(ReasonCode::CrashLoop),
        5,
        crash,
        Note::NewText,
    );
    run.publish_as(
        State::Unavailable,
        Some(ReasonCode::Hung),
        1,
        hang,
        Note::NewText,
    );
    let infos = machine.lock().infos.clone();
    let budget = Budget::PER_HOUR as usize;
    assert_eq!(infos.len(), budget + 3, "{infos:?}");
    assert_eq!(
        infos[budget..],
        [
            evidence.to_owned(),
            format!("rmsdk: Unavailable (CrashLoop): {crash}"),
            format!("rmsdk: Unavailable (Hung): {hang}"),
        ],
        "{infos:?}"
    );
}

#[test]
fn backoff_doubles_up_to_its_maximum() {
    let t = Timings::PRODUCTION;
    let delays: Vec<u64> = (1..=8).map(|n| t.backoff(n).as_secs()).collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60]);
    assert_eq!(t.backoff(u32::MAX), t.backoff_max);
    assert_eq!(t.backoff(0), t.backoff_base);
}

/// A healthy helper: Running after the side-effect check, then its samples reach the subscribers; a stop
/// ends the helper with `Stop`.
#[test]
fn a_healthy_helper_runs_and_its_samples_are_published() {
    let machine = FakeMachine::default();
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    let item = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let crate::broker::hub::Item::Sample(_, sample) = item else {
        panic!("{item:?}");
    };
    assert_eq!(sample.get(RmField::Temperature), Some(55.5));
    s.stop();
    let m = machine.lock();
    assert_eq!(
        (m.preflights, m.snapshots_taken),
        (1, 3),
        "two to settle before Init (DEC-103), one after"
    );
    assert!(m.events.is_empty());
    // SG3B-F05: the settle phase of the first start, then the verified Running with the helper's evidence.
    assert_eq!(m.infos.len(), 2, "{:?}", m.infos);
    assert!(
        m.infos[0].starts_with("rmsdk: the services settled ")
            && m.infos[0].ends_with(
                " s after the broker started (2 snapshots; two consecutive snapshots were equal)"
            ),
        "{:?}",
        m.infos
    );
    assert_eq!(
        m.infos[1],
        "rmsdk: Running after a passed side-effect check (fake)"
    );
}

/// BC-2512 (next step 86): a foreign driver service that disappears between the settled reference and
/// `Running` (an RGB lighting utility's transient service) is named in the passed-check event and
/// never disables the source; the pinned driver of the snapshots is `Drv`.
#[test]
fn a_foreign_service_that_disappears_does_not_disable_the_source() {
    let machine = FakeMachine::default();
    let pinned = |mut s: Snapshot| {
        s.driver_name = "Drv".to_owned();
        s
    };
    machine.lock().snapshots = vec![
        pinned(with_driver("VendorFake")),
        pinned(with_driver("VendorFake")),
        pinned(Snapshot::empty()),
    ];
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert_eq!(m.store.0, None, "not disabled");
    assert!(m.events.is_empty(), "{:?}", m.events);
    assert!(
        m.infos
            .iter()
            .any(|t| t.contains("foreign changes ignored: service VendorFake disappeared")),
        "{:?}",
        m.infos
    );
}

/// DEC-165, BC-2731: Windows' per-user service instance `P9RdrService_<luid>` that reports 0xF0 where it had
/// reported 0xE0 between the settled reference and `Running` (seen live on 0.1.760, which disabled PawnIO) is
/// named in the passed-check event and never disables the source.
#[test]
fn a_user_service_type_change_does_not_disable_the_source() {
    let machine = FakeMachine::default();
    let user_service = |kind: u32| Snapshot {
        services: Ok(vec![perfy_win::scm::ServiceEntry {
            name: "P9RdrService_b2af4".to_owned(),
            kind,
            state: 1,
            config: Ok((
                "C:\\WINDOWS\\system32\\svchost.exe -k P9RdrService".to_owned(),
                3,
            )),
        }]),
        ..Snapshot::empty()
    };
    machine.lock().snapshots = vec![user_service(0xE0), user_service(0xE0), user_service(0xF0)];
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert_eq!(m.store.0, None, "not disabled");
    assert!(m.events.is_empty(), "{:?}", m.events);
    assert!(
        m.infos.iter().any(|t| t.contains(
            "foreign changes ignored: service P9RdrService_b2af4 changed type (0xE0 to 0xF0, no driver bit)"
        )),
        "{:?}",
        m.infos
    );
}

/// SG3b-07: a crashing helper is restarted with backoff, and repeated crashes give `CrashLoop`.
#[test]
fn a_crashing_helper_is_restarted_until_crash_loop() {
    let machine = FakeMachine::default();
    let (s, hub) = start("crash", &machine);
    let status = wait_for(
        &hub,
        "crash loop",
        is(State::Unavailable, Some(ReasonCode::CrashLoop)),
    );
    assert!(status.code >= FAST.crash_loop_after, "{status:?}");
    // Still retried (#150): a later start comes (every crash_loop_retry; waited for, not slept for, BC-2891).
    let preflights = machine.lock().preflights;
    let end = Instant::now() + Duration::from_secs(30);
    while machine.lock().preflights == preflights {
        assert!(Instant::now() < end, "no start after the crash loop");
        std::thread::sleep(Duration::from_millis(10));
    }
    s.stop();
}

/// #150: in a crash loop the next start waits `crash_loop_retry`, not the longest backoff, so a helper that fails
/// at every start is not restarted every minute for hours.
#[test]
fn a_crash_loop_waits_its_own_retry_before_the_next_start() {
    let machine = FakeMachine::default();
    let timings = Timings {
        crash_loop_retry: Duration::from_secs(60),
        ..FAST
    };
    let (s, hub) = start_with("crash", &machine, timings);
    wait_for(
        &hub,
        "crash loop",
        is(State::Unavailable, Some(ReasonCode::CrashLoop)),
    );
    let preflights = machine.lock().preflights;
    std::thread::sleep(FAST.backoff_max * 6);
    assert_eq!(
        machine.lock().preflights,
        preflights,
        "no start within the longest backoff"
    );
    // Review L2: a stop does not wait for the end of the long wait.
    let stopping = Instant::now();
    s.stop();
    assert!(
        stopping.elapsed() < Duration::from_secs(10),
        "the stop took {:?}",
        stopping.elapsed()
    );
}

/// #150 review L1: a system resume shortens the crash loop's wait to the longest backoff, so a driver repaired by
/// the restart or an update is tried again soon after the wake (not at once: the services settle first).
#[test]
fn a_resume_brings_the_next_start_of_a_crash_loop_forward() {
    let machine = FakeMachine::default();
    let timings = Timings {
        crash_loop_retry: Duration::from_secs(60),
        ..FAST
    };
    let (s, hub) = start_with("crash", &machine, timings);
    wait_for(
        &hub,
        "crash loop",
        is(State::Unavailable, Some(ReasonCode::CrashLoop)),
    );
    let preflights = machine.lock().preflights;
    s.resume();
    let deadline = Instant::now() + Duration::from_secs(20);
    while machine.lock().preflights == preflights && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        machine.lock().preflights > preflights,
        "a start after the resume"
    );
    s.stop();
}

/// SG3b-07: a simulated side effect (a new service between the settled reference and the snapshot after Init)
/// kills the helper, persists the disabled state, writes an error event and publishes Disabled; no further helper
/// starts.
#[test]
fn a_side_effect_disables_the_sdk() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        let added = perfy_win::scm::ServiceEntry {
            name: "EvilDrv".to_owned(),
            kind: 1,
            state: perfy_win::scm::RUNNING,
            config: Ok(("\\??\\C:\\x.sys".to_owned(), 3)),
        };
        m.snapshots = vec![
            Snapshot::empty(),
            Snapshot::empty(),
            Snapshot {
                services: Ok(vec![added]),
                ..Snapshot::empty()
            },
        ];
    }
    let (s, hub) = start("ok", &machine);
    let status = wait_for(
        &hub,
        "disabled",
        is(State::Disabled, Some(ReasonCode::UnexpectedSideEffect)),
    );
    assert!(status.detail.contains("new service EvilDrv"), "{status:?}");
    std::thread::sleep(FAST.recheck * 3);
    s.stop();
    let m = machine.lock();
    assert_eq!(m.preflights, 1, "never started again");
    assert!(m.store.0.as_deref().unwrap().contains("EvilDrv"));
    assert_eq!(m.events.len(), 1, "{:?}", m.events);
    assert!(m.events[0].contains("RmsdkDisabled"));
}

/// A disabled state recorded earlier holds: no helper starts until it is cleared.
#[test]
fn a_disabled_sdk_stays_disabled_until_the_state_is_cleared() {
    let machine = FakeMachine::default();
    machine.lock().store = MemoryStore(Some("UnexpectedSideEffect: earlier".to_owned()));
    let (s, hub) = start("ok", &machine);
    wait_for(
        &hub,
        "disabled",
        is(State::Disabled, Some(ReasonCode::UnexpectedSideEffect)),
    );
    std::thread::sleep(FAST.recheck * 3);
    assert_eq!(machine.lock().preflights, 0);
    machine.lock().store = MemoryStore(None);
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
}

/// The gates: no SDK folder, an untrusted setting, the driver pre-flight; none starts a helper.
#[test]
fn gates_hold_the_helper_back() {
    for (dir, preflight, reason) in [
        (Ok(None), Ok(()), ReasonCode::NotPresent),
        (
            Err("not admin-only".to_owned()),
            Ok(()),
            ReasonCode::UnsafeDirectoryAcl,
        ),
        (
            Ok(Some(r"C:\X\bin".to_owned())),
            Err("the driver service is not running".to_owned()),
            ReasonCode::DriverNotRunning,
        ),
    ] {
        let machine = FakeMachine::default();
        {
            let mut m = machine.lock();
            m.sdk_dir = Some(dir);
            m.preflight = Some(preflight);
        }
        let (s, hub) = start("ok", &machine);
        wait_for(&hub, "gate", is(State::Unavailable, Some(reason)));
        std::thread::sleep(FAST.recheck * 3);
        assert_eq!(machine.lock().snapshots_taken, 0, "{reason:?}: no helper");
        s.stop();
        // SG3B-F05: the gate is one state event, however often it is checked again.
        let infos = machine.lock().infos.clone();
        assert_eq!(infos.len(), 1, "{infos:?}");
        assert!(
            infos[0].starts_with(&format!("rmsdk: Unavailable ({reason:?})")),
            "{infos:?}"
        );
    }
}

/// Item 499: the detail of a source turned off in `config.toml`.
const RMSDK_OFF: &str = "[vendors] rmsdk = \"off\" in config.toml";

/// Item 499: `[vendors] rmsdk = "off"` holds the source `Disabled{DisabledByConfig}`: no folder, pre-flight or
/// snapshot is read and no helper starts, the switch is read again every recheck, the hold is one state event and no
/// safety stop; turned back to `auto`, the source starts.
#[test]
fn a_source_turned_off_in_the_configuration_starts_no_helper_until_turned_back_on() {
    let machine = FakeMachine::default();
    machine.set_switch(Ok(VendorMode::Off));
    let (s, hub) = start("ok", &machine);
    let st = wait_for(
        &hub,
        "turned off",
        is(State::Disabled, Some(ReasonCode::DisabledByConfig)),
    );
    assert_eq!(st.detail, RMSDK_OFF);
    std::thread::sleep(FAST.recheck * 4);
    {
        let reads = machine.switch().reads;
        assert!(reads >= 3, "read again: {reads}");
        let m = machine.lock();
        assert_eq!((m.preflights, m.snapshots_taken), (0, 0), "no helper");
        assert!(m.store.0.is_none() && m.events.is_empty(), "{:?}", m.events);
        assert_eq!(
            m.infos,
            [format!("rmsdk: Disabled (DisabledByConfig): {RMSDK_OFF}")]
        );
    }
    machine.set_switch(Ok(VendorMode::Auto));
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
}

/// Item 499: a running helper is stopped as at an idle stop (`Stop`, orderly) within a recheck of the switch turning
/// `off`, the source is `Disabled{DisabledByConfig}`, and no helper starts again while it stays off.
#[test]
fn turning_the_switch_off_stops_a_running_helper() {
    let machine = FakeMachine::default();
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    machine.set_switch(Ok(VendorMode::Off));
    let st = wait_for(&hub, "turned off", |st| st.state != State::Running);
    assert_eq!(
        (st.state, st.reason, st.detail.as_str()),
        (
            State::Disabled,
            Some(ReasonCode::DisabledByConfig),
            RMSDK_OFF
        )
    );
    std::thread::sleep(FAST.recheck * 4);
    s.stop();
    let m = machine.lock();
    assert_eq!(m.preflights, 1, "not started again");
    assert!(m.store.0.is_none() && m.events.is_empty(), "{:?}", m.events);
}

/// Item 499, SG3B-F01: turned off while the helper is still in its start window (no `Running` yet), the stop compares
/// the services as every other end of the window: a side effect disables the source as a safety stop.
#[test]
fn turning_the_switch_off_in_the_start_window_takes_the_side_effect_check() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("OffDrv");
    // The init timeout is past the wait of `wait_for`: only the switch ends the window in time.
    let timings = Timings {
        init_timeout: Duration::from_secs(60),
        stop_wait: Duration::from_millis(200),
        ..FAST
    };
    let (s, hub) = start_with("silent", &machine, timings);
    // The spawn, not the settle phase before it, whose end reads the switch too (R499-2).
    wait_for(&hub, "spawned", |st| st.detail == "fake");
    machine.set_switch(Ok(VendorMode::Off));
    // The recorded stop stays in view: its gate comes before the switch's.
    assert_disabled_once(&machine, &hub, "OffDrv");
    s.stop();
}

/// Item 499: a recorded safety stop stays in view while the switch is `off` (its gate comes first, so that the window
/// shows the stop and its remedy); with the stop cleared, the switch holds the source.
#[test]
fn a_recorded_safety_stop_shows_before_the_switch() {
    let machine = FakeMachine::default();
    machine.lock().store = MemoryStore(Some("UnexpectedSideEffect: earlier".to_owned()));
    machine.set_switch(Ok(VendorMode::Off));
    let (s, hub) = start("ok", &machine);
    wait_for(
        &hub,
        "the stop",
        is(State::Disabled, Some(ReasonCode::UnexpectedSideEffect)),
    );
    machine.lock().store = MemoryStore(None);
    wait_for(
        &hub,
        "turned off",
        is(State::Disabled, Some(ReasonCode::DisabledByConfig)),
    );
    s.stop();
    assert_eq!(machine.lock().preflights, 0);
}

/// Item 499 (review R499-1, R499-4): no helper starts before a read of `config.toml` succeeded in the broker process
/// (`Unavailable{Transient}` with the error); after one, a refused or rejected read keeps the switch read last: an
/// `off` stays off with the error in its detail, an `auto` keeps the helper running. Each new error is one error
/// event, not one per read.
#[test]
fn a_rejected_configuration_keeps_the_last_switch_read() {
    const REJECTED: &str =
        r#"C:\ProgramData\Perfy\config.toml: line 3, column 1: `rmsdk` must be "auto" or "off""#;
    let machine = FakeMachine::default();
    machine.set_switch(Err(REJECTED.to_owned()));
    let (s, hub) = start("ok", &machine);
    let st = wait_for(
        &hub,
        "not read",
        is(State::Unavailable, Some(ReasonCode::Transient)),
    );
    // The detail drops the path and is cut at the wire's DETAIL_LEN; the event has the error in full.
    let full = "config.toml not read yet: line 3, column 1: `rmsdk` must be \"auto\" or \"off\"";
    assert!(
        st.detail.len() > 50 && full.starts_with(&st.detail),
        "{}",
        st.detail
    );
    std::thread::sleep(FAST.recheck * 4);
    {
        let m = machine.lock();
        assert_eq!((m.preflights, m.snapshots_taken), (0, 0), "no helper");
        assert_eq!(
            m.events,
            [format!(
                "rmsdk: config.toml is not read, so no helper starts until it is: {REJECTED}"
            )]
        );
    }
    machine.set_switch(Ok(VendorMode::Off));
    wait_for(&hub, "turned off", |st| {
        st.reason == Some(ReasonCode::DisabledByConfig) && st.detail == RMSDK_OFF
    });
    machine.set_switch(Err(REJECTED.to_owned()));
    let st = wait_for(&hub, "the error shown", |st| st.detail != RMSDK_OFF);
    assert_eq!(
        (st.state, st.reason),
        (State::Disabled, Some(ReasonCode::DisabledByConfig)),
        "still off"
    );
    assert!(
        st.detail
            .starts_with("rmsdk = \"off\" kept; config.toml: line 3, column 1: "),
        "{}",
        st.detail
    );
    machine.set_switch(Ok(VendorMode::Auto));
    wait_for(&hub, "running", is(State::Running, None));
    machine.set_switch(Err(REJECTED.to_owned()));
    std::thread::sleep(FAST.recheck * 4);
    assert_eq!(
        hub.current(Source::Rmsdk),
        Some(Status::new(State::Running, None, 0, "")),
        "still running"
    );
    s.stop();
    let m = machine.lock();
    assert_eq!(m.preflights, 1, "started once");
    assert_eq!(m.events.len(), 3, "{:?}", m.events);
    for (event, kept) in m.events[1..].iter().zip(["off", "auto"]) {
        assert_eq!(
            *event,
            format!("rmsdk: config.toml is ignored and the switch stays \"{kept}\": {REJECTED}")
        );
    }
}

/// Item 499 (review R499-2): the switch is read again once the services settled, right before the spawn, so an `off`
/// written during the first start's settle phase (10 to 30 s in production) starts no helper; the start that comes
/// once it is `auto` again settles again.
#[test]
fn an_off_written_while_the_first_start_settles_starts_no_helper() {
    let machine = FakeMachine::default();
    let timings = Timings {
        first_quiet: Duration::from_millis(600),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    let (first, rx) = hub.subscribe();
    wait_for(&hub, "settling", |st| {
        st.detail.starts_with("waiting for the services to settle")
    });
    machine.set_switch(Ok(VendorMode::Off));
    wait_for(
        &hub,
        "turned off",
        is(State::Disabled, Some(ReasonCode::DisabledByConfig)),
    );
    let seen = statuses(&rx, first);
    assert!(
        !seen.iter().any(|st| st.detail == "starting the helper"),
        "{seen:?}"
    );
    machine.set_switch(Ok(VendorMode::Auto));
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    let settles = m.infos.iter().filter(|i| i.contains("settled")).count();
    assert_eq!(settles, 2, "{:?}", m.infos);
}

/// A helper that sends nothing is stopped at the init timeout; one that sends a malformed record or a
/// sample before Running is stopped at once; each is a crash.
#[test]
fn misbehaving_helpers_are_stopped() {
    for mode in ["garbage", "sample-first", "bad-seq"] {
        let machine = FakeMachine::default();
        let (s, hub) = start(mode, &machine);
        let st = wait_for(&hub, mode, |s| s.state == State::Unavailable && s.code >= 1);
        assert!(
            !matches!(st.reason, Some(r) if is_configuration(r)),
            "{mode}: {st:?}"
        );
        s.stop();
    }
}

/// The fault battery (docs/dev/testing.md, "Fault battery"): a helper that says Starting and then nothing is
/// stopped at the initialisation timeout and reported Hung; `misbehaving_helpers_are_stopped` covers garbage, a
/// sample before Running and a wrong sequence.
#[test]
fn a_helper_silent_before_running_is_hung_at_the_init_timeout() {
    let machine = FakeMachine::default();
    let timings = Timings {
        init_timeout: Duration::from_millis(800),
        ..FAST
    };
    let (s, hub) = start_with("silent", &machine, timings);
    let st = wait_for(&hub, "hung", is(State::Unavailable, Some(ReasonCode::Hung)));
    s.stop();
    assert!(st.detail.contains("before Running"), "{st:?}");
}

/// A record reader spawn that fails (a thread spawn cannot be made to fail for real).
fn no_reader(_: String, _: Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>> {
    Err(std::io::Error::other("no thread (test)"))
}

/// The supervisor of the fake helper in mode `mode` whose record readers never start, with an init timeout longer
/// than [`wait_for`]'s wait: a run left to that timeout fails the test.
fn start_without_reader(mode: &str, machine: &FakeMachine) -> (Supervisor, Arc<Hub>) {
    let hub = Arc::new(Hub::default());
    let m = Machined {
        shared: machine.clone(),
        store: SharedStore(machine.clone()),
    };
    let timings = Timings {
        init_timeout: Duration::from_secs(60),
        ..FAST
    };
    let s = Supervisor::start_inner(
        Box::new(m),
        launch(mode),
        Arc::clone(&hub),
        timings,
        true,
        no_reader,
    )
    .unwrap();
    (s, hub)
}

/// Regression (BC-2917): a helper whose record reader cannot start fails its run at once with a detail that says
/// so; before, the spawn error was ignored and the helper ran unread until the init timeout, then was reported
/// Hung.
#[test]
fn a_helper_whose_record_reader_cannot_start_fails_at_once() {
    let machine = FakeMachine::default();
    let (s, hub) = start_without_reader("ok", &machine);
    let st = wait_for(&hub, "reader failed", |s| {
        s.state == State::Unavailable && s.detail.contains("record reader did not start")
    });
    s.stop();
    assert!(st.detail.contains("no thread (test)"), "{st:?}");
}

/// Regression (BC-2917, SG3B-F01): the run of a helper whose record reader cannot start is still compared with
/// its reference snapshot: a side effect disables the source.
#[test]
fn a_helper_whose_record_reader_cannot_start_is_checked_for_side_effects() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("PerfyRdr");
    let (s, hub) = start_without_reader("ok", &machine);
    assert_disabled_once(&machine, &hub, "PerfyRdr");
    s.stop();
}

/// CR-R11-F01 (BC-245): the real rmsdk sampling loop (`rmsdk_helper::run` in a helper process, with the real
/// `PciMutex` on a test name) while this test holds the PCI mutex for 5 s, with the production heartbeat (3 s).
/// Before the fix the helper sent nothing while it skipped samples: the supervisor killed it as hung and
/// restarted it towards a crash loop. Now the source is `Contended` during the hold, with the skipped count in
/// the state event, and `Running` again after it, with no hung kill and no restart.
#[test]
fn os_a_pci_mutex_held_for_5_s_is_contended_not_hung() {
    let me = perfy_win::token::process_user_sid().unwrap();
    let name = format!(
        r"Local\perfy-test-{}-{}-pci5s",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let (mutex, created) =
        perfy_win::busmutex::BusMutex::create(&name, &format!("D:(A;;0x1F0001;;;{me})")).unwrap();
    assert!(created);
    let perfy_win::busmutex::Wait::Acquired(held) = mutex.wait(Duration::ZERO).unwrap() else {
        panic!("the new test mutex is free");
    };
    let machine = FakeMachine::default();
    let timings = Timings {
        heartbeat: Timings::PRODUCTION.heartbeat,
        ..FAST
    };
    let (s, hub) = start_with(&format!("pci-held:{name}"), &machine, timings);
    let st = wait_for(
        &hub,
        "contended",
        is(State::Unavailable, Some(ReasonCode::Contended)),
    );
    assert!(st.detail.contains(" skipped, "), "{st:?}");
    std::thread::sleep(Duration::from_secs(5));
    let during = hub.current(Source::Rmsdk).unwrap();
    assert_eq!(
        (during.state, during.reason),
        (State::Unavailable, Some(ReasonCode::Contended)),
        "{during:?}"
    );
    drop(held);
    wait_for(&hub, "running after the hold", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert!(m.events.is_empty(), "{:?}", m.events);
    assert!(
        !m.infos
            .iter()
            .any(|i| i.contains("Hung") || i.contains("CrashLoop") || i.contains("Transient")),
        "{:?}",
        m.infos
    );
    assert!(
        m.infos
            .iter()
            .any(|i| i.starts_with("rmsdk: Unavailable (Contended): ") && i.contains(" skipped, ")),
        "{:?}",
        m.infos
    );
    assert_eq!(m.preflights, 1, "one helper start, no restart");
}

#[test]
fn a_silent_helper_is_stopped_at_the_heartbeat() {
    let machine = FakeMachine::default();
    let (s, hub) = start("silent-after-running", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    let st = wait_for(&hub, "hung", is(State::Unavailable, Some(ReasonCode::Hung)));
    assert!(st.detail.contains("after Running"), "{st:?}");
    s.stop();
}

/// A configuration failure reported by the helper (an allow-list refusal) is retried after the
/// configuration delay and is never a crash loop.
#[test]
fn configuration_failures_are_not_crashes() {
    let machine = FakeMachine::default();
    let (s, hub) = start("config", &machine);
    wait_for(
        &hub,
        "hash",
        is(State::Unavailable, Some(ReasonCode::HashNotAllowListed)),
    );
    std::thread::sleep(FAST.config_retry * 4);
    let st = hub.current(Source::Rmsdk).unwrap();
    assert_ne!(st.reason, Some(ReasonCode::CrashLoop), "{st:?}");
    assert!(machine.lock().preflights >= 2, "retried");
    s.stop();
}

/// Review L2 of item 292: a helper that crashes after a status of its own (here `NotSupported`, a configuration
/// reason) is a crash: the status names its exit code, and the helper is restarted with backoff and counted toward
/// `CrashLoop`, not retried as a configuration failure. Before the fix the last status explained any end: the
/// status stayed "NotSupported: fake", the exit code was lost and the next start waited `config_retry`. Follow-up
/// review I-1: the detail keeps the configuration reason through `CrashLoop` (before, the exit code alone).
#[test]
fn a_crash_after_a_status_is_a_crash_with_its_exit_code() {
    let machine = FakeMachine::default();
    // A configuration retry longer than the test: only a crash is restarted within it.
    let timings = Timings {
        config_retry: Duration::from_secs(600),
        ..FAST
    };
    let (s, hub) = start_with("exit-after-status:3221225477", &machine, timings);
    let st = wait_for(
        &hub,
        "crash loop",
        is(State::Unavailable, Some(ReasonCode::CrashLoop)),
    );
    assert_eq!(
        st.detail, "NotSupported, then exited with code 0xc0000005",
        "{st:?}"
    );
    assert!(st.code >= FAST.crash_loop_after, "{st:?}");
    s.stop();
}

/// Follow-up review I-1 of item 292: an end the helper did not explain (an exit with a code not its own, or nothing
/// sent in time) names the configuration reason before it, and every configuration reason with any code fits the
/// wire's detail; after any other reason, or none, the detail is the end alone, as before.
#[test]
fn an_unexplained_end_keeps_the_configuration_reason_before_it() {
    let mut configuration = 0;
    for reason in ReasonCode::all().iter().copied() {
        let ends = [0, 9, 0xc000_0005, u32::MAX]
            .map(Unexplained::Exit)
            .into_iter()
            .chain(["before", "after"].map(Unexplained::Silent));
        for how in ends {
            let detail = unexplained_detail(Some(reason), how);
            assert!(
                detail.len() <= perfy_wire::broker::DETAIL_LEN,
                "{reason:?}: {detail}"
            );
            let expected = match (is_configuration(reason), how) {
                (true, Unexplained::Exit(code)) => {
                    format!("{reason:?}, then exited with code {code:#x}")
                }
                (true, Unexplained::Silent(_)) => {
                    format!("{reason:?}, then did not exit and was stopped")
                }
                (false, how) => unexplained_detail(None, how),
            };
            assert_eq!(detail, expected);
        }
        configuration += usize::from(is_configuration(reason));
    }
    assert_eq!(configuration, 7, "the configuration reasons");
    assert_eq!(
        unexplained_detail(None, Unexplained::Exit(0xc000_0409)),
        "the helper exited with code 0xc0000409"
    );
    assert_eq!(
        unexplained_detail(None, Unexplained::Silent("after")),
        "the helper sent nothing in time (after Running) and was stopped"
    );
}

/// Follow-up review I-1 of item 292: a helper that reports a configuration reason and then does not exit (a vendor DLL
/// that hangs as it unloads) is stopped at its deadline and reported `Hung` with that reason. Before the fix the detail
/// said only that it sent nothing in time.
#[test]
fn a_helper_silent_after_a_configuration_reason_is_hung_with_that_reason() {
    let machine = FakeMachine::default();
    let timings = Timings {
        init_timeout: Duration::from_millis(800),
        ..FAST
    };
    let (s, hub) = start_with("config-then-silent", &machine, timings);
    let st = wait_for(&hub, "hung", is(State::Unavailable, Some(ReasonCode::Hung)));
    s.stop();
    assert_eq!(
        st.detail, "NotSupported, then did not exit and was stopped",
        "{st:?}"
    );
}

/// Review L2 of item 292: the helper's own end after a status keeps that status: `FAILED` (6) after a configuration
/// reason is a configuration failure, retried after `config_retry` and never a crash loop, as the end of a fake
/// helper with 0 (`OK`) is in `configuration_failures_are_not_crashes`.
#[test]
fn the_helpers_own_exit_after_a_status_keeps_that_status() {
    let machine = FakeMachine::default();
    let (s, hub) = start("exit-after-status:6", &machine);
    wait_for(
        &hub,
        "not supported",
        is(State::Unavailable, Some(ReasonCode::NotSupported)),
    );
    std::thread::sleep(FAST.config_retry * 4);
    let st = hub.current(Source::Rmsdk).unwrap();
    assert_ne!(st.reason, Some(ReasonCode::CrashLoop), "{st:?}");
    assert!(!st.detail.contains("exited with code"), "{st:?}");
    assert!(machine.lock().preflights >= 2, "retried");
    s.stop();
    // Item 292 follow-up review L-1: the retries repeat the first run's state event, so they write none.
    let m = machine.lock();
    let not_supported = m
        .infos
        .iter()
        .filter(|t| t.as_str() == "rmsdk: Unavailable (NotSupported): fake")
        .count();
    assert_eq!(not_supported, 1, "{:?}", m.infos);
}

/// Review L2 of item 292: only `OK` and `FAILED` let the helper's last status explain its end; the codes the helper
/// gives before it loads vendor code (`USAGE`, `BUILT_WITHOUT_FEATURE`, also the CRT's `abort` code 3), a panic in
/// the main thread (101), an exception, a fail-fast and an unread exit are crashes.
#[test]
fn only_the_helpers_own_exit_codes_let_its_status_explain_the_end() {
    use crate::broker::rmsdk_helper::exit;
    for (code, own) in [
        (u32::from(exit::OK), true),
        (u32::from(exit::FAILED), true),
        (u32::from(exit::USAGE), false),
        (u32::from(exit::BUILT_WITHOUT_FEATURE), false),
        (1, false),
        (101, false),
        (0xc000_0005, false),
        (0xc000_0409, false),
        (u32::MAX, false),
    ] {
        assert_eq!(ends_itself(code), own, "{code:#x}");
    }
}

/// The state events of one run of the fake helper in `mode`, once the hub's status satisfies `ended` (the restart
/// waits longer than the test).
fn state_events_of_one_run(mode: &str, ended: impl Fn(&Status) -> bool) -> Vec<String> {
    let machine = FakeMachine::default();
    let timings = Timings {
        backoff_base: Duration::from_secs(30),
        backoff_max: Duration::from_secs(30),
        ..FAST
    };
    let (s, hub) = start_with(mode, &machine, timings);
    wait_for(&hub, "the end of the run", ended);
    // The stop joins the supervisor thread: every event of the run is written.
    s.stop();
    machine.lock().infos.clone()
}

/// The state events of a verified start and of a skipped record of zeros (item 292), after the settle phase.
const VERIFIED_THEN_ZEROS: [&str; 2] = [
    "rmsdk: Running after a passed side-effect check (fake)",
    "rmsdk: Unavailable (Transient): GetCPUParameters: not readings (every reading 0)",
];

/// Item 292 follow-up review L-1: a crash during a run of records of zeros writes one state event with its exit code.
/// The helper's "every reading 0" status and the crash are both `Unavailable{Transient}`; before the fix the crash's
/// event was left out as a repeat of the noted state and reason, and the log went on with the restart's evidence.
#[test]
fn a_crash_after_a_record_of_zeros_writes_its_exit_code() {
    let events = state_events_of_one_run("zeros-then-exit:3221225477", |s| {
        s.detail == "the helper exited with code 0xc0000005"
    });
    assert!(
        events[0].starts_with("rmsdk: the services settled "),
        "{events:?}"
    );
    assert_eq!(
        events[1..],
        [
            VERIFIED_THEN_ZEROS[0],
            VERIFIED_THEN_ZEROS[1],
            "rmsdk: Unavailable (Transient): the helper exited with code 0xc0000005"
        ],
        "{events:?}"
    );
}

/// Item 292 follow-up review L-1: the helper's own end after a failed read whose status was left out (its state and
/// reason were those of the records of zeros before it) is written at the end, with that read's detail. Before the
/// fix no event said why the helper ended.
#[test]
fn an_end_the_helper_explains_after_a_status_left_out_is_written() {
    let events = state_events_of_one_run("zeros-then-exit:6:GetCPUParameters: Sdk(-1)", |s| {
        s.detail == "GetCPUParameters: Sdk(-1)" && s.code == 1
    });
    assert_eq!(
        events[1..],
        [
            VERIFIED_THEN_ZEROS[0],
            VERIFIED_THEN_ZEROS[1],
            "rmsdk: Unavailable (Transient): GetCPUParameters: Sdk(-1)"
        ],
        "{events:?}"
    );
}

/// Item 292 follow-up review L-1: an end that repeats the last state event (the helper's own end after its "every
/// reading 0" status) is not written again.
#[test]
fn an_end_that_repeats_the_last_state_event_is_not_written_again() {
    let events = state_events_of_one_run("zeros-then-exit:6", |s| {
        s.detail == crate::broker::rmsdk_helper::UNFILLED && s.code == 1
    });
    assert_eq!(events[1..], VERIFIED_THEN_ZEROS, "{events:?}");
}

/// Resume (DEC-91): the services settle, the helper re-initialises on command, the snapshots are taken again
/// around it, and a change after the settled reference (during the re-initialisation) is still a side effect.
#[test]
fn a_change_after_the_settled_reference_is_a_side_effect() {
    let machine = FakeMachine::default();
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    assert_eq!(machine.lock().snapshots_taken, 3);
    machine.lock().snapshots = resume_side_effect_snapshots("LateDrv");
    s.resume();
    let st = wait_for(
        &hub,
        "disabled after resume",
        is(State::Disabled, Some(ReasonCode::UnexpectedSideEffect)),
    );
    assert!(st.detail.contains("LateDrv"), "{st:?}");
    assert_eq!(
        machine.lock().snapshots_taken,
        6,
        "three at the first start, two to settle, one after"
    );
    s.stop();
}

/// DEC-91: services that are stable at once settle after two snapshots; the helper re-initialises and runs
/// again; the settle phase is logged with its time and without the cap.
#[test]
fn a_resume_with_stable_services_settles_after_two_snapshots() {
    let machine = FakeMachine::default();
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    s.resume();
    wait_for(&hub, "settling", |st| st.detail.contains("settle"));
    wait_for(&hub, "running again", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert_eq!(
        m.snapshots_taken, 6,
        "three at the first start, two to settle, one after"
    );
    assert!(m.events.is_empty(), "{:?}", m.events);
    let settled: Vec<&String> = m
        .infos
        .iter()
        .filter(|i| i.contains("settled") && i.contains("after a resume"))
        .collect();
    assert_eq!(settled.len(), 1, "{:?}", m.infos);
    assert!(
        settled[0].contains("(2 snapshots; two consecutive snapshots were equal)"),
        "{settled:?}"
    );
}

/// DEC-91: a change between settle snapshots (a driver that Plug and Play starts after the wake) is logged and
/// is not a side effect; the snapshot after it is the reference.
#[test]
fn changes_while_the_services_settle_are_logged_not_side_effects() {
    let machine = FakeMachine::default();
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    machine.lock().snapshots = vec![
        Snapshot::empty(),
        with_driver("PnpDrv"),
        with_driver("PnpDrv"),
        with_driver("PnpDrv"),
    ];
    s.resume();
    wait_for(&hub, "settling", |st| st.detail.contains("settle"));
    wait_for(&hub, "running again", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert!(m.store.0.is_none(), "not disabled: {:?}", m.store.0);
    assert!(m.events.is_empty(), "{:?}", m.events);
    let settled = m
        .infos
        .iter()
        .find(|i| i.contains("settled") && i.contains("after a resume"))
        .unwrap();
    assert!(settled.contains("(3 snapshots;"), "{settled}");
    assert!(
        settled.contains("changes while settling (not side effects): new service PnpDrv"),
        "{settled}"
    );
}

/// DEC-91: services that keep changing end the settle phase at its cap; the last snapshot is the reference and
/// the record says the cap was reached.
#[test]
fn the_settle_phase_ends_at_its_cap() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_cap: Duration::ZERO,
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    machine.lock().snapshots = vec![
        Snapshot::empty(),
        with_driver("BusyDrv"),
        with_driver("BusyDrv"),
    ];
    s.resume();
    wait_for(&hub, "settling", |st| st.detail.contains("settle"));
    wait_for(&hub, "running again", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert!(m.store.0.is_none(), "not disabled: {:?}", m.store.0);
    let settled = m
        .infos
        .iter()
        .find(|i| i.contains("settled") && i.contains("after a resume"))
        .unwrap();
    assert!(
        settled.contains(
            "(2 snapshots; the cap was reached before two consecutive snapshots were equal)"
        ),
        "{settled}"
    );
    assert!(settled.contains("BusyDrv"), "{settled}");
}

/// DEC-91: while the services settle the SDK is not re-initialised, so the helper's samples are not forwarded;
/// they are again once it re-initialised.
#[test]
fn samples_are_held_back_while_the_services_settle() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_interval: Duration::from_millis(1500),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    s.resume();
    wait_for(&hub, "settling", |st| st.detail.contains("settle"));
    let (_, rx) = hub.subscribe();
    let is_sample =
        |item: &crate::broker::hub::Item| matches!(item, crate::broker::hub::Item::Sample(..));
    let held_until = Instant::now() + Duration::from_millis(700);
    while let Some(left) = held_until.checked_duration_since(Instant::now()) {
        if let Ok(item) = rx.recv_timeout(left) {
            assert!(
                !is_sample(&item),
                "a sample was forwarded while settling: {item:?}"
            );
        }
    }
    wait_for(&hub, "running again", is(State::Running, None));
    let forwarded_until = Instant::now() + Duration::from_secs(10);
    loop {
        let left = forwarded_until.saturating_duration_since(Instant::now());
        if is_sample(
            &rx.recv_timeout(left)
                .expect("a sample after the re-initialisation"),
        ) {
            break;
        }
    }
    s.stop();
}

/// The settle log line of the first start (DEC-103), if any; fails on more than one.
fn first_start_settled(machine: &FakeMachine) -> Option<String> {
    let m = machine.lock();
    let lines: Vec<&String> = m
        .infos
        .iter()
        .filter(|i| i.contains("settled") && i.contains("after the broker started"))
        .collect();
    assert!(lines.len() <= 1, "{:?}", m.infos);
    lines.first().map(|s| (*s).clone())
}

/// The settle time in seconds that a settle log line states.
fn settle_seconds(line: &str) -> f64 {
    let rest = line.split("settled ").nth(1).unwrap();
    rest.split(' ').next().unwrap().parse().unwrap()
}

/// DEC-103: at the first start the services settle before the reference snapshot; services that are stable at
/// once take two snapshots one interval apart (no wait beyond that interval), the second is the reference, and
/// the phase is one Information event. The status says why the start waits.
#[test]
fn the_first_start_settles_after_two_snapshots_when_the_services_are_stable() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_interval: Duration::from_millis(400),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    let st = wait_for(&hub, "settling at the first start", |st| {
        st.detail.contains("settle")
    });
    assert_eq!((st.state, st.reason), (State::Starting, None), "{st:?}");
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    assert_eq!(
        machine.lock().snapshots_taken,
        3,
        "two to settle, one after"
    );
    let line = first_start_settled(&machine).expect("a settle event");
    assert!(
        line.contains("(2 snapshots; two consecutive snapshots were equal)"),
        "{line}"
    );
    let took = settle_seconds(&line);
    assert!((0.4..0.8).contains(&took), "one interval: {line}");
}

/// DEC-103: changes while the services settle at the first start (a driver that Plug and Play starts during
/// the boot) are logged, not side effects; the snapshot after them is the reference and the helper runs.
#[test]
fn changes_while_the_services_settle_at_the_first_start_are_not_side_effects() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = vec![
        Snapshot::empty(),
        with_driver("BootDrv"),
        with_driver("BootDrv"),
        with_driver("BootDrv"),
    ];
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    let line = first_start_settled(&machine).expect("a settle event");
    let m = machine.lock();
    assert!(m.store.0.is_none(), "not disabled: {:?}", m.store.0);
    assert!(m.events.is_empty(), "{:?}", m.events);
    assert!(line.contains("(3 snapshots;"), "{line}");
    assert!(
        line.contains("changes while settling (not side effects): new service BootDrv"),
        "{line}"
    );
}

/// DEC-103: services that keep changing at the first start end the settle phase at its cap; the last snapshot is
/// the reference and the event says the cap was reached.
#[test]
fn the_first_start_settle_phase_ends_at_its_cap() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = vec![
        Snapshot::empty(),
        with_driver("BusyBootDrv"),
        with_driver("BusyBootDrv"),
    ];
    let timings = Timings {
        settle_cap: Duration::ZERO,
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    let line = first_start_settled(&machine).expect("a settle event");
    assert!(machine.lock().store.0.is_none(), "not disabled");
    assert!(
        line.contains(
            "(2 snapshots; the cap was reached before two consecutive snapshots were equal)"
        ),
        "{line}"
    );
    assert!(line.contains("BusyBootDrv"), "{line}");
}

/// DEC-103: a change after the settled reference of the first start (during the helper's `Init`) is a side
/// effect: the SDK is disabled.
#[test]
fn a_change_after_the_first_start_reference_is_a_side_effect() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = vec![Snapshot::empty(), Snapshot::empty(), with_driver("InitDrv")];
    let (s, hub) = start("ok", &machine);
    assert_disabled_once(&machine, &hub, "InitDrv");
    s.stop();
    assert_eq!(
        machine.lock().snapshots_taken,
        3,
        "two to settle, one after"
    );
}

/// DEC-259, item 446: the same machine as [`a_change_after_the_first_start_reference_is_a_side_effect`] (a driver
/// installed right after two equal snapshots, gone again soon after), with the production rule of a quiet period:
/// the driver comes while the services settle, so it is logged and is no side effect; the helper runs.
#[test]
fn a_driver_installed_just_after_two_equal_snapshots_at_the_first_start_is_not_a_side_effect() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = vec![
        Snapshot::empty(),
        Snapshot::empty(),
        with_driver("TransientDrv"),
    ];
    let timings = Timings {
        first_quiet: Duration::from_millis(300),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    let line = first_start_settled(&machine).expect("a settle event");
    let m = machine.lock();
    assert!(m.store.0.is_none(), "not disabled: {:?}", m.store.0);
    assert!(m.events.is_empty(), "{:?}", m.events);
    assert!(
        line.contains("the services were unchanged for 0.3 s)")
            && line.contains("changes while settling (not side effects): new service TransientDrv"),
        "{line}"
    );
}

/// DEC-259: the first start waits until the services were unchanged for its quiet period; a resume afterwards still
/// settles on two equal snapshots (the data gap after a wake stays short).
#[test]
fn the_first_start_waits_for_its_quiet_period_and_a_resume_does_not() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_interval: Duration::from_millis(100),
        first_quiet: Duration::from_millis(400),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    let line = first_start_settled(&machine).expect("a settle event");
    assert!(
        line.contains("the services were unchanged for 0.4 s)"),
        "{line}"
    );
    let took = settle_seconds(&line);
    assert!((0.4..1.5).contains(&took), "the quiet period: {line}");
    s.resume();
    wait_for(&hub, "settling", |st| st.detail.contains("settle"));
    wait_for(&hub, "running again", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    let resumed: Vec<&String> = m
        .infos
        .iter()
        .filter(|i| i.contains("settled") && i.contains("after a resume"))
        .collect();
    assert_eq!(resumed.len(), 1, "{:?}", m.infos);
    assert!(
        resumed[0].contains("(2 snapshots; two consecutive snapshots were equal)"),
        "{resumed:?}"
    );
}

/// DEC-259 (review R446-1): a late snapshot that starts the first start's phase again (a sleep of the PC, as in
/// [`a_sleep_during_the_settle_phase_before_a_start_starts_it_again`]) keeps the phase's quiet period.
#[test]
fn a_late_snapshot_in_the_first_starts_phase_keeps_its_quiet_period() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        m.snapshots = vec![Snapshot::empty(), with_driver("Waking")];
        // The phase reads the clock for its start, then for the wait of its second snapshot.
        m.sleep_at_read(2, Duration::from_secs(5));
    }
    let timings = Timings {
        first_quiet: Duration::from_millis(300),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    let line = settle_line(&machine, "the broker started");
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    assert!(
        line.contains(
            "the services were unchanged for 0.3 s; started again once after a late snapshot)"
        ),
        "{line}"
    );
}

/// DEC-259 (review R446-1): a resume while the services settle at the first start starts the phase again with the
/// same quiet period; the start stays the broker's first, not one after a resume.
#[test]
fn a_resume_while_settling_at_the_first_start_keeps_its_quiet_period() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_cap: Duration::from_secs(10),
        first_quiet: Duration::from_millis(1500),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    // The phase lasts at least the quiet period from here, so the resume comes while it runs.
    wait_for(&hub, "settling", |st| st.detail.contains("settle"));
    s.resume();
    let line = settle_line(&machine, "the broker started");
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    assert!(
        line.contains("the services were unchanged for 1.5 s)"),
        "{line}"
    );
    assert!(
        !settled_after_a_resume(&machine),
        "{:?}",
        machine.lock().infos
    );
}

/// DEC-259 (review R446-1): a start that settles after a resume (here one during a backoff wait, as in
/// [`a_resume_during_a_backoff_wait_makes_the_next_start_settle`]) keeps the resume rule, two equal snapshots,
/// whatever the first start's quiet period.
#[test]
fn a_start_after_a_resume_during_a_backoff_settles_without_the_quiet_period() {
    let machine = FakeMachine::default();
    let timings = Timings {
        backoff_base: Duration::from_secs(2),
        backoff_max: Duration::from_secs(2),
        crash_loop_after: 100,
        first_quiet: Duration::from_millis(300),
        ..FAST
    };
    let (s, hub) = start_with("crash", &machine, timings);
    wait_for(&hub, "the first crash", |st| {
        st.detail == "the helper exited with code 0x9"
    });
    s.resume();
    let line = settle_line(&machine, "a resume");
    s.stop();
    assert!(
        line.contains("(2 snapshots; two consecutive snapshots were equal)"),
        "{line}"
    );
    let first = settle_line(&machine, "the broker started");
    assert!(
        first.contains("the services were unchanged for 0.3 s)"),
        "{first}"
    );
}

/// DEC-103: only the first start settles; a restart after a crash takes its snapshot right before the spawn, so a
/// change between it and the one after the restart is a side effect (security-architecture.md §4).
#[test]
fn a_crash_restart_does_not_settle() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = vec![
        // The first start: two to settle, one after the crash.
        Snapshot::empty(),
        Snapshot::empty(),
        Snapshot::empty(),
        // The restart: before and after.
        Snapshot::empty(),
        with_driver("RestartDrv"),
    ];
    let (s, hub) = start("crash", &machine);
    let st = wait_for(
        &hub,
        "disabled",
        is(State::Disabled, Some(ReasonCode::UnexpectedSideEffect)),
    );
    assert!(st.detail.contains("RestartDrv"), "{st:?}");
    s.stop();
    let line = first_start_settled(&machine).expect("one settle event, at the first start");
    assert!(line.contains("(2 snapshots;"), "{line}");
    let m = machine.lock();
    assert_eq!(
        (m.preflights, m.snapshots_taken),
        (2, 5),
        "disabled at the first restart"
    );
}

/// DEC-103: a stop while the services settle at the first start ends the supervisor without starting the helper.
#[test]
fn a_stop_while_settling_at_the_first_start_starts_no_helper() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_interval: Duration::from_secs(20),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "settling", |st| st.detail.contains("settle"));
    let stopping = Instant::now();
    s.stop();
    assert!(stopping.elapsed() < Duration::from_secs(5));
    let m = machine.lock();
    assert_eq!(m.snapshots_taken, 1);
    assert!(m.store.0.is_none() && m.events.is_empty());
    assert!(
        hub.current(Source::Rmsdk)
            .unwrap()
            .detail
            .contains("settle")
    );
}

/// DEC-91, the settle rule: equal consecutive snapshots end the phase at once.
#[test]
fn a_settle_phase_with_stable_services_ends_at_the_second_snapshot() {
    let t0 = Instant::now();
    let step = Settle::new(t0, Snapshot::empty(), Duration::ZERO).observe(
        t0 + Duration::from_secs(1),
        Snapshot::empty(),
        Duration::from_secs(30),
    );
    let SettleStep::Done(done) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (done.took, done.snapshots, done.capped, done.changes.len()),
        (Duration::from_secs(1), 2, false, 0)
    );
}

/// DEC-91, the settle rule: a change keeps the phase going and is kept for the log; the snapshot after it,
/// equal to it, is the reference.
#[test]
fn a_settle_phase_waits_for_two_equal_snapshots_after_a_change() {
    let t0 = Instant::now();
    let cap = Duration::from_secs(30);
    let step = Settle::new(t0, Snapshot::empty(), Duration::ZERO).observe(
        t0 + Duration::from_secs(1),
        with_driver("PnpDrv"),
        cap,
    );
    let SettleStep::Wait(settle) = step else {
        panic!("{step:?}")
    };
    let step = settle.observe(t0 + Duration::from_secs(2), with_driver("PnpDrv"), cap);
    let SettleStep::Done(done) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (done.took, done.snapshots, done.capped),
        (Duration::from_secs(2), 3, false)
    );
    assert_eq!(done.changes, ["new service PnpDrv"]);
    assert!(side_effects(&with_driver("PnpDrv"), &done.reference).is_empty());
}

/// DEC-91, the settle rule: at the cap the last snapshot is the reference even though it still differs.
#[test]
fn a_settle_phase_ends_at_the_cap_with_the_last_snapshot() {
    let t0 = Instant::now();
    let cap = Duration::from_secs(30);
    let mut settle = Settle::new(t0, Snapshot::empty(), Duration::ZERO);
    for i in 1..30u64 {
        let snap = if i % 2 == 1 {
            with_driver("FlapDrv")
        } else {
            Snapshot::empty()
        };
        match settle.observe(t0 + Duration::from_secs(i), snap, cap) {
            SettleStep::Wait(next) => settle = next,
            SettleStep::Done(done) => panic!("ended before the cap at {i} s: {done:?}"),
        }
    }
    // At 29 s the service was there; at 30 s it is gone again.
    let step = settle.observe(t0 + Duration::from_secs(30), Snapshot::empty(), cap);
    let SettleStep::Done(done) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (done.took, done.snapshots, done.capped),
        (Duration::from_secs(30), 31, true)
    );
    assert!(side_effects(&Snapshot::empty(), &done.reference).is_empty());
    assert_eq!(
        done.changes.len(),
        2,
        "each change once: {:?}",
        done.changes
    );
    assert!(
        done.text("rmsdk", AFTER_RESUME)
            .contains("the cap was reached"),
        "{}",
        done.text("rmsdk", AFTER_RESUME)
    );
}

/// DEC-259: with a quiet period, equal snapshots end the phase only once the services have been unchanged that long.
#[test]
fn a_settle_phase_with_a_quiet_period_ends_once_the_services_were_unchanged_that_long() {
    let t0 = Instant::now();
    let (cap, quiet) = (Duration::from_secs(30), Duration::from_secs(10));
    let mut settle = Settle::new(t0, Snapshot::empty(), quiet);
    for i in 1..10u64 {
        match settle.observe(t0 + Duration::from_secs(i), Snapshot::empty(), cap) {
            SettleStep::Wait(next) => settle = next,
            SettleStep::Done(done) => panic!("ended before the quiet period at {i} s: {done:?}"),
        }
    }
    let step = settle.observe(t0 + Duration::from_secs(10), Snapshot::empty(), cap);
    let SettleStep::Done(done) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (done.took, done.snapshots, done.capped),
        (Duration::from_secs(10), 11, false)
    );
    assert!(
        done.text("pawnio", AFTER_BROKER_START)
            .contains("(11 snapshots; the services were unchanged for 10.0 s)"),
        "{}",
        done.text("pawnio", AFTER_BROKER_START)
    );
}

/// DEC-259, item 446: a driver installed after two equal snapshots (a vendor utility's transient driver at boot)
/// starts the quiet period again, and so does its removal; both are logged, and the phase ends a quiet period after
/// the last change.
#[test]
fn a_change_during_the_quiet_period_starts_it_again() {
    let t0 = Instant::now();
    let (cap, quiet) = (Duration::from_secs(30), Duration::from_secs(10));
    let at = |s: u64| t0 + Duration::from_secs(s);
    let mut settle = Settle::new(t0, Snapshot::empty(), quiet);
    for (s, snap) in [
        (1, Snapshot::empty()),
        (2, with_driver("TransientDrv")),
        (3, Snapshot::empty()),
    ] {
        match settle.observe(at(s), snap, cap) {
            SettleStep::Wait(next) => settle = next,
            SettleStep::Done(done) => panic!("ended at {s} s: {done:?}"),
        }
    }
    for s in 4..13u64 {
        match settle.observe(at(s), Snapshot::empty(), cap) {
            SettleStep::Wait(next) => settle = next,
            SettleStep::Done(done) => panic!("ended {} s after the last change: {done:?}", s - 3),
        }
    }
    let step = settle.observe(at(13), Snapshot::empty(), cap);
    let SettleStep::Done(done) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (done.took, done.capped, done.changes.len()),
        (Duration::from_secs(13), false, 2),
        "{:?}",
        done.changes
    );
    assert_eq!(done.changes[0], "new service TransientDrv");
}

/// DEC-259: services that change more often than the quiet period (here every 5 s) still end the phase at the cap;
/// the log line names the quiet period it waited for.
#[test]
fn a_settle_phase_with_a_quiet_period_still_ends_at_the_cap() {
    let t0 = Instant::now();
    let (cap, quiet) = (Duration::from_secs(30), Duration::from_secs(10));
    let at = |s: u64| {
        if (s / 5) % 2 == 1 {
            with_driver("EveryFiveSeconds")
        } else {
            Snapshot::empty()
        }
    };
    let mut settle = Settle::new(t0, at(0), quiet);
    for i in 1..30u64 {
        match settle.observe(t0 + Duration::from_secs(i), at(i), cap) {
            SettleStep::Wait(next) => settle = next,
            SettleStep::Done(done) => panic!("ended before the cap at {i} s: {done:?}"),
        }
    }
    let step = settle.observe(t0 + Duration::from_secs(30), at(30), cap);
    let SettleStep::Done(done) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (done.took, done.snapshots, done.capped),
        (Duration::from_secs(30), 31, true)
    );
    assert!(
        done.text("pawnio", AFTER_BROKER_START)
            .contains("the cap was reached before the services were unchanged for 10.0 s"),
        "{}",
        done.text("pawnio", AFTER_BROKER_START)
    );
}

/// SG3B-F01 (BC-31): a side effect followed by a failed initialisation (`Unavailable`, then the helper
/// exits) is compared after the helper ended and disables the source.
#[test]
fn a_side_effect_before_a_failed_initialisation_disables_the_sdk() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("InitFailDrv");
    let (s, hub) = start("unavailable-exit", &machine);
    assert_disabled_once(&machine, &hub, "InitFailDrv");
    s.stop();
}

/// SG3B-F01: a side effect followed by a crash inside the initialisation disables the source.
#[test]
fn a_side_effect_before_a_crash_disables_the_sdk() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("CrashDrv");
    let (s, hub) = start("crash", &machine);
    assert_disabled_once(&machine, &hub, "CrashDrv");
    s.stop();
}

/// SG3B-F01: a side effect followed by silence until the initialisation limit disables the source once the
/// hung helper is killed.
#[test]
fn a_side_effect_before_a_hang_disables_the_sdk() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("HangDrv");
    let timings = Timings {
        init_timeout: Duration::from_secs(2),
        ..FAST
    };
    let (s, hub) = start_with("silent", &machine, timings);
    assert_disabled_once(&machine, &hub, "HangDrv");
    s.stop();
}

/// SG3B-F01: a side effect followed by a malformed record before Running disables the source.
#[test]
fn a_side_effect_before_a_malformed_record_disables_the_sdk() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("GarbageDrv");
    let (s, hub) = start("garbage", &machine);
    assert_disabled_once(&machine, &hub, "GarbageDrv");
    s.stop();
}

/// SG3B-F01: a side effect during a re-initialisation after a resume that fails (`Unavailable`, then the
/// helper exits) disables the source.
#[test]
fn a_side_effect_before_a_failed_resume_disables_the_sdk() {
    let machine = FakeMachine::default();
    let (s, hub) = start("resume-fail", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    machine.lock().snapshots = resume_side_effect_snapshots("ResumeDrv");
    s.resume();
    assert_disabled_once(&machine, &hub, "ResumeDrv");
    assert_eq!(machine.lock().snapshots_taken, 6);
    s.stop();
}

/// SG3B-F01: a stop inside the initialisation window still compares the snapshots once the helper is gone,
/// and persists the disabled state.
#[test]
fn a_side_effect_before_a_stop_is_persisted() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("StopDrv");
    let timings = Timings {
        stop_wait: Duration::from_millis(300),
        ..FAST
    };
    let (s, hub) = start_with("silent", &machine, timings);
    // The helper's own Starting status (published since M9.17): the helper runs and has not reached Running.
    wait_for(&hub, "starting", |st| {
        st.state == State::Starting && st.detail == "fake"
    });
    s.stop();
    let m = machine.lock();
    assert_eq!(m.snapshots_taken, 3, "compared after the stop");
    assert!(m.store.0.as_deref().unwrap_or_default().contains("StopDrv"));
    assert_eq!(m.events.len(), 1, "{:?}", m.events);
}

/// OFF-EDGE (#120, BC-2862): a mark the broker cannot write holds the stop in memory with a detail that says it
/// is not written (the window's delete command would find nothing), and is written again at every recheck; once
/// written, the stop is the recorded one, with the usual event naming the value, and no helper starts again.
#[test]
fn a_mark_that_cannot_be_written_is_said_and_written_again_at_the_recheck() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        m.snapshots = side_effect_snapshots("EvilDrv");
        m.failing_writes = 3;
    }
    let (s, hub) = start("ok", &machine);
    let first = wait_for(&hub, "unwritten", |st| {
        st.state == State::Disabled && st.code == perfy_wire::broker::CODE_MARK_NOT_WRITTEN
    });
    assert_eq!(first.reason, Some(ReasonCode::UnexpectedSideEffect));
    // Item 497: the detail is the changes, without the stored text's head.
    assert!(first.detail.starts_with("new service EvilDrv"), "{first:?}");
    let written = wait_for(&hub, "written", |st| {
        st.state == State::Disabled && st.code == 0 && st.detail.contains("new service EvilDrv")
    });
    assert!(
        !written.detail.contains("UnexpectedSideEffect"),
        "{written:?}"
    );
    std::thread::sleep(FAST.recheck * 3);
    s.stop();
    let m = machine.lock();
    assert_eq!(m.writes, 4, "three failed writes, then one that held");
    assert!(m.store.0.as_deref().unwrap_or_default().contains("EvilDrv"));
    assert_eq!(m.preflights, 1, "never started again");
    assert_eq!(m.events.len(), 2, "{:?}", m.events);
    assert!(
        m.events[0].contains("could not be persisted")
            && m.events[0].contains("again at every recheck")
    );
    assert!(m.events[1].contains("RmsdkDisabled") && m.events[1].contains("EvilDrv"));
}

/// OFF-EDGE (#120, DEC-173): the held stop carries the named code [`perfy_wire::broker::CODE_MARK_NOT_WRITTEN`], so
/// the window can say the stop is not recorded without reading the detail; the stop once written, and the
/// recorded stop the next rechecks read back from the store, carry 0.
#[test]
fn an_unwritten_stop_carries_its_code_and_the_written_one_zero() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        m.snapshots = side_effect_snapshots("EvilDrv");
        m.failing_writes = 2;
    }
    let (s, hub) = start("ok", &machine);
    let first = wait_for(&hub, "unwritten", |st| st.state == State::Disabled);
    assert_eq!(
        (first.reason, first.code),
        (
            Some(ReasonCode::UnexpectedSideEffect),
            perfy_wire::broker::CODE_MARK_NOT_WRITTEN
        ),
        "{first:?}"
    );
    assert!(first.detail.starts_with("new service EvilDrv"), "{first:?}");
    let written = wait_for(&hub, "written", |st| {
        st.state == State::Disabled && st.code == 0
    });
    assert_eq!(
        (written.reason, written.code),
        (Some(ReasonCode::UnexpectedSideEffect), 0),
        "{written:?}"
    );
    std::thread::sleep(FAST.recheck * 3);
    let later = hub.current(Source::Rmsdk);
    s.stop();
    let later = later.expect("a status");
    assert_eq!((later.state, later.code), (State::Disabled, 0), "{later:?}");
    assert_eq!(
        machine.lock().writes,
        3,
        "two failed writes, then one that held"
    );
}

/// ADM-SR-01: the held stop ends with the broker process, so a stop request writes the mark once more; when that
/// write holds, the recorded event follows and the next broker finds the mark.
#[test]
fn a_stop_while_the_mark_is_unwritten_writes_it_once_more() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        m.snapshots = side_effect_snapshots("EvilDrv");
        m.failing_writes = u32::MAX;
    }
    // No retry before the stop: the recheck is longer than the test.
    let timings = Timings {
        recheck: Duration::from_secs(60),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "unwritten", |st| {
        st.state == State::Disabled && st.code == perfy_wire::broker::CODE_MARK_NOT_WRITTEN
    });
    machine.lock().failing_writes = 0;
    s.stop();
    let m = machine.lock();
    assert_eq!(m.writes, 2, "the first write, then one at the stop");
    assert!(m.store.0.as_deref().unwrap_or_default().contains("EvilDrv"));
    assert_eq!(m.events.len(), 2, "{:?}", m.events);
    assert!(
        m.events[1].contains("disabled until an administrator deletes"),
        "{:?}",
        m.events
    );
}

/// ADM-SR-01: a write that fails at the stop too says that the hold ends with this broker process.
#[test]
fn a_stop_whose_last_write_fails_says_the_hold_ends() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        m.snapshots = side_effect_snapshots("EvilDrv");
        m.failing_writes = u32::MAX;
    }
    let timings = Timings {
        recheck: Duration::from_secs(60),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    wait_for(&hub, "unwritten", |st| {
        st.state == State::Disabled && st.code == perfy_wire::broker::CODE_MARK_NOT_WRITTEN
    });
    s.stop();
    let m = machine.lock();
    assert_eq!(m.writes, 2, "the first write, then one at the stop");
    assert!(m.store.0.is_none());
    assert_eq!(m.events.len(), 2, "{:?}", m.events);
    assert!(
        m.events[1].contains("could not be persisted at the broker's stop")
            && m.events[1].contains("ends with this broker process"),
        "{:?}",
        m.events
    );
}

/// A failed initialisation without a side effect is compared too and stays a configuration failure.
#[test]
fn a_failed_initialisation_without_a_side_effect_is_retried() {
    let machine = FakeMachine::default();
    let (s, hub) = start("unavailable-exit", &machine);
    wait_for(
        &hub,
        "not supported",
        is(State::Unavailable, Some(ReasonCode::NotSupported)),
    );
    std::thread::sleep(FAST.config_retry * 3);
    s.stop();
    let m = machine.lock();
    assert!(m.preflights >= 2, "retried");
    assert!(m.snapshots_taken >= 4, "before and after each run");
    assert!(m.store.0.is_none() && m.events.is_empty());
}

/// Without feature `rmsdk` nothing starts and the status says why.
#[test]
fn without_the_feature_no_helper_starts() {
    let machine = FakeMachine::default();
    let hub = Arc::new(Hub::default());
    let m = Machined {
        shared: machine.clone(),
        store: SharedStore(machine.clone()),
    };
    let s = Supervisor::start(Box::new(m), launch("ok"), Arc::clone(&hub), FAST, false).unwrap();
    wait_for(
        &hub,
        "feature",
        is(State::Unavailable, Some(ReasonCode::BuiltWithoutFeature)),
    );
    s.stop();
    assert_eq!(machine.lock().preflights, 0);
}

/// The production launch: this executable, `--helper rmsdk --sdk-dir`, System32-only PATH, the enabled
/// mitigation set without dynamic-code prohibition or Win32k disable, a 25 % CPU cap, own-user pipes.
#[test]
fn the_production_launch_follows_the_mitigation_matrix() {
    let l = Launch::production().unwrap();
    assert_eq!(l.args, ["--helper", "rmsdk", "--sdk-dir"]);
    assert_eq!(l.cpu_percent, 25);
    let root = perfy_win::oscheck::system_root().unwrap();
    assert_eq!(
        l.env,
        [
            ("SystemRoot".to_owned(), root.clone()),
            ("PATH".to_owned(), format!("{root}\\System32;{root}"))
        ]
    );
    use perfy_win::helper::policy;
    assert_eq!(l.policy[0] & policy::PROHIBIT_DYNAMIC_CODE, 0);
    assert_eq!(l.policy[0] & policy::WIN32K_SYSTEM_CALL_DISABLE, 0);
    assert_ne!(l.policy[0] & policy::STRICT_HANDLE_CHECKS, 0);
    assert!(l.pipe_sddl.starts_with("O:S-1-") && l.pipe_sddl.contains("D:P(A;;FA;;;S-1-"));
    assert!(!l.cwd.is_empty() && l.exe.starts_with(&l.cwd));
}

/// M9.6: the PawnIO launch adds the modules folder and the two optional mitigations to the production launch.
#[test]
fn the_pawnio_launch_adds_the_modules_folder_and_the_two_optional_mitigations() {
    let l = Launch::pawnio().unwrap();
    assert_eq!(
        l.args,
        [
            "--helper".to_owned(),
            "pawnio".to_owned(),
            "--modules-dir".to_owned(),
            format!("{}\\pawnio", l.cwd),
            "--pawnio-dir".to_owned()
        ]
    );
    use perfy_win::helper::policy;
    assert_ne!(l.policy[0] & policy::PROHIBIT_DYNAMIC_CODE, 0);
    assert_ne!(l.policy[0] & policy::WIN32K_SYSTEM_CALL_DISABLE, 0);
    assert_eq!(l.policy[0] & policy::BLOCK_NON_MICROSOFT_BINARIES, 0);
    assert_eq!(l.env, Launch::production().unwrap().env);
}

// RS-3 (DEC-185): the helpers idle without a listener.

const MINUTE: Duration = Duration::from_secs(60);

fn audience(attached: usize, subscriptions: u64) -> Audience {
    Audience {
        attached,
        subscriptions,
    }
}

/// RS-3: the supervisor's start counts as a subscriber seen then; without one the helper is wanted for one
/// period, not after.
#[test]
fn without_a_subscriber_a_helper_is_wanted_one_period_after_the_start() {
    let t0 = Instant::now();
    let mut l = Listening::new(t0, audience(0, 7));
    assert!(l.observe(
        t0 + MINUTE - Duration::from_millis(1),
        audience(0, 7),
        MINUTE
    ));
    assert!(!l.observe(t0 + MINUTE, audience(0, 7), MINUTE));
}

/// RS-3: an attached subscriber keeps the helper wanted however long; after it left, one period more.
#[test]
fn an_attached_subscriber_keeps_the_helper_wanted_then_one_period_more() {
    let t0 = Instant::now();
    let mut l = Listening::new(t0, audience(0, 0));
    let left = t0 + 10 * MINUTE;
    assert!(l.observe(left, audience(1, 1), MINUTE));
    assert!(l.observe(
        left + MINUTE - Duration::from_millis(1),
        audience(0, 1),
        MINUTE
    ));
    assert!(!l.observe(left + MINUTE, audience(0, 1), MINUTE));
}

/// RS-3: a subscriber that came and left between two looks (the subscription count changed, none attached) is a
/// subscriber seen at the look: it wakes an idle helper and resets the period.
#[test]
fn a_subscriber_that_came_and_left_between_two_looks_resets_the_period() {
    let t0 = Instant::now();
    let mut l = Listening::new(t0, audience(0, 3));
    let look = t0 + 5 * MINUTE;
    assert!(!l.observe(look, audience(0, 3), MINUTE), "idle before");
    assert!(l.observe(look + Duration::from_secs(1), audience(0, 4), MINUTE));
    assert!(l.observe(look + MINUTE, audience(0, 4), MINUTE));
    assert!(!l.observe(
        look + MINUTE + Duration::from_secs(1),
        audience(0, 4),
        MINUTE
    ));
}

/// RS-3, no start and stop storm: a client that connects for a moment, again and again (every 1 to 90 s, the
/// looks once a second for two hours), never makes a run shorter than one period, so the helper starts at most
/// once per period.
#[test]
fn a_client_that_connects_and_leaves_repeatedly_never_makes_a_run_shorter_than_a_period() {
    let t0 = Instant::now();
    let mut l = Listening::new(t0, audience(0, 0));
    let mut subscriptions = 0u64;
    let mut next_visit = 1u64;
    let mut gap = 1u64;
    let mut wanted = true;
    let mut run_started = 0u64;
    let mut starts = 1u64;
    let mut shortest = u64::MAX;
    for s in 1..=7200u64 {
        if s == next_visit {
            subscriptions += 1;
            // 1, 2, 4, ... 64, then 90 s between visits, then from 1 again.
            gap = if gap >= 90 { 1 } else { (gap * 2).min(90) };
            next_visit = s + gap;
        }
        let now = t0 + Duration::from_secs(s);
        let w = l.observe(now, audience(0, subscriptions), MINUTE);
        if w && !wanted {
            starts += 1;
            run_started = s;
        }
        if !w && wanted {
            shortest = shortest.min(s - run_started);
        }
        wanted = w;
    }
    assert!(shortest >= MINUTE.as_secs(), "a run of {shortest} s");
    assert!(starts <= 7200 / MINUTE.as_secs() + 1, "{starts} starts");
    assert!(starts > 1, "the scenario idles at least once");
}

/// The test timings of the idle tests: idle one second after the last subscriber.
const IDLE_FAST: Timings = Timings {
    idle_after: Duration::from_secs(1),
    ..FAST
};

fn idle(st: &Status) -> bool {
    st.state == State::Unavailable
        && st.reason == Some(ReasonCode::Transient)
        && st.detail.starts_with(IDLE_PREFIX)
}

/// The rmsdk statuses of a subscription: its current ones, then those queued.
fn statuses(
    rx: &crate::broker::hub::Subscription,
    first: Vec<crate::broker::hub::Item>,
) -> Vec<Status> {
    first
        .into_iter()
        .chain(rx.try_iter())
        .filter_map(|i| match i {
            crate::broker::hub::Item::Status(Source::Rmsdk, s) => Some(s),
            _ => None,
        })
        .collect()
}

/// RS-3: with no subscriber for the period, the running helper is stopped and the source reported idle, with a
/// state event; it is not started again while nobody subscribes, and nothing is held against it.
#[test]
fn without_a_subscriber_the_helper_is_stopped_and_reported_idle() {
    let machine = FakeMachine::default();
    let (s, hub) = start_with("ok", &machine, IDLE_FAST);
    wait_for(&hub, "running", is(State::Running, None));
    let st = wait_for(&hub, "idle", |st| st.state != State::Running);
    assert!(idle(&st), "{st:?}");
    assert_eq!(st.detail, "idle: no collector for 1 s");
    std::thread::sleep(IDLE_FAST.listener_check * 10);
    assert!(idle(&hub.current(Source::Rmsdk).unwrap()));
    s.stop();
    let m = machine.lock();
    assert_eq!(m.preflights, 1, "not started again");
    assert!(m.events.is_empty() && m.store.0.is_none(), "{:?}", m.events);
    assert_eq!(
        m.infos.last().unwrap(),
        "rmsdk: Unavailable (Transient): idle: no collector for 1 s"
    );
}

/// RS-3: an attached subscriber keeps the helper running past the period; once it left, the helper idles one
/// period later.
#[test]
fn a_subscriber_keeps_the_helper_running() {
    let machine = FakeMachine::default();
    let (s, hub) = start_with("ok", &machine, IDLE_FAST);
    let (_, rx) = hub.subscribe();
    wait_for(&hub, "running", is(State::Running, None));
    let end = Instant::now() + IDLE_FAST.idle_after * 3;
    while Instant::now() < end {
        assert_eq!(
            hub.current(Source::Rmsdk),
            Some(Status::new(State::Running, None, 0, ""))
        );
        // A subscriber that keeps up (a full queue would drop it).
        while rx.try_recv().is_ok() {}
        std::thread::sleep(Duration::from_millis(20));
    }
    // The period runs from the supervisor's last look that saw a subscriber, which may come a look (one
    // `listener_check`, more under load) before the drop (BC-2953). A subscription made after `left` changes the
    // subscription count, so the first look after it counts as one seen: the period starts after `left`
    // whatever the looks' timing.
    let left = Instant::now();
    drop(hub.subscribe());
    drop(rx);
    wait_for(&hub, "idle", idle);
    assert!(
        left.elapsed() >= IDLE_FAST.idle_after,
        "{:?}",
        left.elapsed()
    );
    s.stop();
    assert_eq!(machine.lock().preflights, 1);
}

/// RS-3: a subscriber wakes an idle helper: it receives the idle status first, then the start as after a failure
/// (the gates, one snapshot before the spawn, one at Running; no settle phase), then the samples.
#[test]
fn a_subscriber_restarts_an_idle_helper() {
    let machine = FakeMachine::default();
    let (s, hub) = start_with("ok", &machine, IDLE_FAST);
    wait_for(&hub, "idle", idle);
    assert_eq!(machine.lock().snapshots_taken, 3, "the first start");
    let (first, rx) = hub.subscribe();
    let seen = statuses(&rx, first);
    assert!(idle(&seen[0]), "the current status first: {seen:?}");
    let sample = loop {
        if let crate::broker::hub::Item::Sample(_, sample) =
            rx.recv_timeout(Duration::from_secs(30)).unwrap()
        {
            break sample;
        }
    };
    assert_eq!(sample.get(RmField::Temperature), Some(55.5));
    s.stop();
    let m = machine.lock();
    assert_eq!((m.preflights, m.snapshots_taken), (2, 5));
    let settles = m.infos.iter().filter(|i| i.contains("settled")).count();
    assert_eq!(settles, 1, "the first start only: {:?}", m.infos);
}

/// RS-3, DEC-91: a resume while idle makes the next start settle first (devices may still re-enumerate when a
/// collector connects soon after the wake).
#[test]
fn a_resume_while_idle_makes_the_next_start_settle() {
    let machine = FakeMachine::default();
    let (s, hub) = start_with("ok", &machine, IDLE_FAST);
    wait_for(&hub, "idle", idle);
    s.resume();
    // The supervisor takes the resume from its queue at once; the subscriber comes after it.
    std::thread::sleep(Duration::from_millis(500));
    let (_, _rx) = hub.subscribe();
    wait_for(&hub, "running again", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert_eq!(
        m.snapshots_taken, 6,
        "the first start, then two to settle, one after"
    );
    let line = m
        .infos
        .iter()
        .find(|i| i.contains("settled") && i.contains(" after a resume while idle "))
        .unwrap_or_else(|| panic!("{:?}", m.infos));
    assert!(line.starts_with("rmsdk: the services settled "), "{line}");
}

/// RS-3, SG3B-F01: an idle stop of a helper still in its start window (no Running yet) compares the services as
/// every other end of the window: a side effect disables the source, and a subscriber does not start it again.
#[test]
fn an_idle_stop_in_the_start_window_takes_the_side_effect_check() {
    let machine = FakeMachine::default();
    machine.lock().snapshots = side_effect_snapshots("IdleDrv");
    // The init timeout is past the wait of `wait_for`: only the idle stop ends the window in time.
    let timings = Timings {
        init_timeout: Duration::from_secs(60),
        stop_wait: Duration::from_millis(200),
        ..IDLE_FAST
    };
    let (s, hub) = start_with("silent", &machine, timings);
    wait_for(
        &hub,
        "disabled",
        is(State::Disabled, Some(ReasonCode::UnexpectedSideEffect)),
    );
    let (_, _rx) = hub.subscribe();
    assert_disabled_once(&machine, &hub, "IdleDrv");
    s.stop();
}

/// RS-3: a crash-looping helper idles at its next start without a subscriber (no start while idle), and keeps
/// its failure count: the first failure after a subscriber woke it is a crash loop again, not a fresh first
/// failure.
#[test]
fn a_crash_looping_helper_idles_and_keeps_its_failure_count() {
    let machine = FakeMachine::default();
    let timings = Timings {
        idle_after: Duration::from_secs(5),
        ..FAST
    };
    let (s, hub) = start_with("crash", &machine, timings);
    wait_for(
        &hub,
        "crash loop",
        is(State::Unavailable, Some(ReasonCode::CrashLoop)),
    );
    wait_for(&hub, "idle", idle);
    let preflights = machine.lock().preflights;
    std::thread::sleep(FAST.crash_loop_retry * 3);
    assert_eq!(machine.lock().preflights, preflights, "no start while idle");
    let (_, _rx) = hub.subscribe();
    let st = wait_for(&hub, "the next failure", |st| {
        st.state == State::Unavailable && !idle(st)
    });
    assert_eq!(st.reason, Some(ReasonCode::CrashLoop), "{st:?}");
    assert!(st.code > FAST.crash_loop_after, "{st:?}");
    s.stop();
}

/// RS-3: a subscriber that arrives while the idle stop is under way is not lost: the helper starts again at once,
/// without an idle status in between. The helper is in its start window, so the stop ends with the after
/// snapshot; the machine is held from before the stop was due, so the supervisor waits in that snapshot, and the
/// subscriber comes then.
#[test]
fn a_subscriber_arriving_while_the_helper_stops_starts_it_again() {
    let machine = FakeMachine::default();
    let timings = Timings {
        init_timeout: Duration::from_secs(60),
        stop_wait: Duration::from_millis(200),
        ..IDLE_FAST
    };
    let (s, hub) = start_with("silent", &machine, timings);
    wait_for(&hub, "in the start window", |st| st.detail == "fake");
    let (first, rx) = {
        let _held = machine.lock();
        std::thread::sleep(IDLE_FAST.idle_after + Duration::from_millis(1500));
        hub.subscribe()
    };
    wait_for(&hub, "started again", |st| {
        st.detail == "fake" && machine.lock().preflights == 2
    });
    let seen = statuses(&rx, first);
    assert!(!seen.iter().any(idle), "{seen:?}");
    s.stop();
    let m = machine.lock();
    assert!(m.events.is_empty() && m.store.0.is_none(), "{:?}", m.events);
}

/// Item 292 security review F2 (BC-2680): a sleep of the PC freezes the helper and the supervisor together, and at the
/// wake the helper's heartbeat deadline lies in the past while its next record is still to come. Here the helper
/// sends nothing for 2.8 s after a `Contended` status, while the supervisor is held 2.5 s (the fake machine's lock, at
/// the state event of that status), past the 1.5 s heartbeat: the helper is not taken for hung and runs on without a
/// restart. Before the fix the first look at the clock after the hold killed it as `Hung`, and it was started again.
#[test]
fn a_helper_silent_while_the_supervisor_was_held_past_the_heartbeat_is_not_hung() {
    let machine = FakeMachine::default();
    let (s, hub) = start("pause-after-status:2800", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    let held = machine.lock();
    let end = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    let next_status = |until: fn(&Status) -> bool, seen: &mut Vec<Status>| loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(crate::broker::hub::Item::Status(Source::Rmsdk, st)) => {
                let found = until(&st);
                seen.push(st);
                if found {
                    return;
                }
            }
            Ok(_) => {}
            Err(e) => panic!("{e:?}: {seen:?}"),
        }
    };
    // The supervisor publishes the status, then waits for the lock to write its state event.
    next_status(|st| st.reason == Some(ReasonCode::Contended), &mut seen);
    std::thread::sleep(Duration::from_millis(2500));
    drop(held);
    // The helper's Running after its silence.
    next_status(|st| st.state == State::Running, &mut seen);
    s.stop();
    assert!(
        seen.iter().all(|st| st.reason != Some(ReasonCode::Hung)),
        "{seen:?}"
    );
    assert_eq!(machine.lock().preflights, 1, "no restart: {seen:?}");
}

/// Integration follow-up review SR-03 and its review SR-03-R1 (BC-2680): with the production timings (a look a second,
/// a 3 s heartbeat) the deadline moves by the whole step, from a step of twice the look interval on: a freeze of 2.6 s,
/// under the heartbeat, moves it by 2.6 s (before SR-03, only a step longer than the heartbeat moved it); a step of up
/// to 2 s moves nothing; a sleep of 10 s moves it by 10 s (by 9 s under SR-03's first rule).
#[test]
fn the_deadline_moves_by_the_whole_of_a_long_step() {
    let normal = Timings::PRODUCTION.listener_check;
    let ms = Duration::from_millis;
    let d = Instant::now();
    assert_eq!(after_step(d, ms(900), normal), d);
    assert_eq!(after_step(d, ms(2000), normal), d);
    assert_eq!(after_step(d, ms(2600), normal), d + ms(2600));
    assert_eq!(after_step(d, ms(10_000), normal), d + ms(10_000));
}

/// Review SR-03-R1 (BC-2680): with the production heartbeat (3 s) and look interval (1 s), a freeze longer than the
/// heartbeat that begins just after the helper's last record leaves the helper its whole heartbeat of awake time after
/// the thaw. Here the supervisor is held 4 s (the fake machine's lock, at the state event of a `Contended` status)
/// and the helper's next record comes about 2.5 s after the release. Under SR-03's first rule (the deadline moved by
/// the step's excess over a normal one) the deadline fell about 2 s after the release and the helper was killed as
/// `Hung`, then started again.
#[test]
fn a_first_record_two_and_a_half_seconds_after_a_long_freeze_is_not_hung() {
    let machine = FakeMachine::default();
    let timings = Timings {
        heartbeat: Timings::PRODUCTION.heartbeat,
        listener_check: Timings::PRODUCTION.listener_check,
        ..FAST
    };
    let (s, hub) = start_with("pause-after-status:6500", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    let held = machine.lock();
    let end = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    let next_status = |until: fn(&Status) -> bool, seen: &mut Vec<Status>| loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(crate::broker::hub::Item::Status(Source::Rmsdk, st)) => {
                let found = until(&st);
                seen.push(st);
                if found {
                    return;
                }
            }
            Ok(_) => {}
            Err(e) => panic!("{e:?}: {seen:?}"),
        }
    };
    next_status(|st| st.reason == Some(ReasonCode::Contended), &mut seen);
    std::thread::sleep(Duration::from_millis(4000));
    drop(held);
    // The helper's Running after its silence, or the end of the run as hung.
    next_status(
        |st| st.state == State::Running || st.reason == Some(ReasonCode::Hung),
        &mut seen,
    );
    s.stop();
    assert!(
        seen.iter().all(|st| st.reason != Some(ReasonCode::Hung)),
        "{seen:?}"
    );
    assert_eq!(machine.lock().preflights, 1, "no restart: {seen:?}");
}

/// Integration follow-up review SR-03 (BC-2680): a freeze shorter than the heartbeat that begins after the helper's
/// last record can still leave its deadline in the past at the thaw. Here, with a 3 s heartbeat, the helper sends
/// nothing for 4 s after a `Contended` status; 0.8 s into that silence the supervisor is held 2.5 s (the fake machine's
/// lock, at the first snapshot of a resume's settle phase), past the deadline but less than the heartbeat. The step
/// moves the deadline (by the whole step since review SR-03-R1): the helper is not taken for hung, and it re-initialises
/// after the resume without a restart. Before, only a step longer than the heartbeat moved the deadline: `Hung`, then a restart.
#[test]
fn a_hold_under_the_heartbeat_past_the_helpers_deadline_is_not_hung() {
    let machine = FakeMachine::default();
    let timings = Timings {
        heartbeat: Duration::from_secs(3),
        ..FAST
    };
    let (s, hub) = start_with("pause-after-status:4000", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    let end = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    let next_status = |until: fn(&Status) -> bool, seen: &mut Vec<Status>| loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(crate::broker::hub::Item::Status(Source::Rmsdk, st)) => {
                let found = until(&st);
                seen.push(st);
                if found {
                    return;
                }
            }
            Ok(_) => {}
            Err(e) => panic!("{e:?}: {seen:?}"),
        }
    };
    next_status(|st| st.reason == Some(ReasonCode::Contended), &mut seen);
    std::thread::sleep(Duration::from_millis(800));
    let held = machine.lock();
    // The supervisor takes the resume and waits for the lock to take the first snapshot of its settle phase.
    s.resume();
    std::thread::sleep(Duration::from_millis(2500));
    drop(held);
    // The Running of the re-initialisation, or the end of the run as hung.
    next_status(
        |st| st.state == State::Running || st.reason == Some(ReasonCode::Hung),
        &mut seen,
    );
    s.stop();
    assert!(
        seen.iter().all(|st| st.reason != Some(ReasonCode::Hung)),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|st| st.detail == "re-initialising after a resume"),
        "{seen:?}"
    );
    assert_eq!(machine.lock().preflights, 1, "no restart: {seen:?}");
}

/// The time from the first status on `rx` that satisfies `from` to the status that ends the run as `Hung` (up to
/// 30 s), and the statuses seen.
fn silence_until_hung(
    rx: &std::sync::mpsc::Receiver<crate::broker::hub::Item>,
    from: fn(&Status) -> bool,
) -> (Duration, Vec<Status>) {
    let end = Instant::now() + Duration::from_secs(30);
    let mut since = None;
    let mut seen = Vec::new();
    loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(crate::broker::hub::Item::Status(Source::Rmsdk, st)) => {
                let at = Instant::now();
                if from(&st) {
                    since.get_or_insert(at);
                }
                let hung = st.reason == Some(ReasonCode::Hung);
                seen.push(st);
                if hung {
                    let since = since.unwrap_or_else(|| panic!("hung first: {seen:?}"));
                    return (at.saturating_duration_since(since), seen);
                }
            }
            Ok(_) => {}
            Err(e) => panic!("{e:?}: {seen:?}"),
        }
    }
}

/// Review SR-R2-03 (BC-2680): a deadline armed after work that held the supervisor is not moved by that work again.
/// Here the side-effect comparison at the helper's `Running` takes 4 s (the third snapshot; two settle the first
/// start), and the helper then sends nothing: it is judged hung one heartbeat (1.5 s) after its `Running` was
/// published. Before, the next step counted the 4 s of the comparison again and moved the deadline by them: the helper
/// was judged hung about 5.5 s after its `Running`.
#[test]
fn a_hold_before_the_heartbeat_deadline_is_armed_does_not_move_it() {
    let machine = FakeMachine::default();
    machine
        .lock()
        .hold_during_snapshot(3, Duration::from_secs(4));
    let (s, hub) = start("silent-after-running", &machine);
    let (_, rx) = hub.subscribe();
    let (silent, seen) = silence_until_hung(&rx, |st| st.state == State::Running);
    s.stop();
    // One heartbeat, with a margin of 2 s on each side of it.
    assert!(silent < Duration::from_millis(3500), "{silent:?}: {seen:?}");
}

/// Review SR-R2-03 (BC-2680): as above, for the deadline armed when a run's settle phase ends and the helper is told
/// to re-initialise. Here the phase's second snapshot takes 4 s, and the helper, which answers no command, sends
/// nothing after the `Resume`: it is judged hung one initialisation limit (2 s) after the re-initialisation was
/// published. Before, the 4 s of the snapshot moved that deadline too: hung about 6 s after it.
#[test]
fn a_hold_before_the_deadline_of_a_resume_is_armed_does_not_move_it() {
    let machine = FakeMachine::default();
    // The heartbeat is long enough that the helper's silence after its Running ends nothing before the resume.
    let timings = Timings {
        init_timeout: Duration::from_secs(2),
        heartbeat: Duration::from_secs(60),
        ..FAST
    };
    let (s, hub) = start_with("silent-after-running", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    let (_, rx) = hub.subscribe();
    machine
        .lock()
        .hold_during_snapshot(2, Duration::from_secs(4));
    s.resume();
    let (silent, seen) =
        silence_until_hung(&rx, |st| st.detail == "re-initialising after a resume");
    s.stop();
    // One initialisation limit, with a margin of 2 s on each side of it.
    assert!(silent < Duration::from_millis(4000), "{silent:?}: {seen:?}");
}

/// Whether the state events hold the end of the settle phase of a start after a resume.
fn settled_after_a_resume(machine: &FakeMachine) -> bool {
    machine
        .lock()
        .infos
        .iter()
        .any(|l| l.starts_with("rmsdk: the services settled ") && l.contains(" after a resume ("))
}

/// Waits up to 30 s for the end of a settle phase after a resume; returns the starts the supervisor had begun then.
fn wait_for_a_settle_after_a_resume(machine: &FakeMachine) -> u32 {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let preflights = machine.lock().preflights;
        if settled_after_a_resume(machine) {
            return preflights;
        }
        assert!(
            Instant::now() < end,
            "no settle phase after the resume: {:?}",
            machine.lock().infos
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Item 292 security review F1 (DEC-91, BC-2906): a resume during a backoff wait, when no helper runs to initialise
/// the SDK again, makes the next start settle first. Before the fix the wait dropped the resume, and the next start
/// took its snapshot right before the spawn, while devices may still re-enumerate after the wake.
#[test]
fn a_resume_during_a_backoff_wait_makes_the_next_start_settle() {
    let machine = FakeMachine::default();
    let timings = Timings {
        backoff_base: Duration::from_secs(2),
        backoff_max: Duration::from_secs(2),
        crash_loop_after: 100,
        ..FAST
    };
    let (s, hub) = start_with("crash", &machine, timings);
    wait_for(&hub, "the first crash", |st| {
        st.detail == "the helper exited with code 0x9"
    });
    assert!(!settled_after_a_resume(&machine));
    s.resume();
    let starts = wait_for_a_settle_after_a_resume(&machine);
    s.stop();
    assert_eq!(starts, 2, "the settle phase of the second start");
}

/// Item 292 security review F1 (DEC-91, BC-2906): a run that ends while the services settle after a resume, before
/// the helper was told to initialise the SDK again, leaves that resume to the next start, which settles first. Here
/// the services keep changing, so the settle phase lasts until its cap (5 s), and the helper crashes 1.5 s after its
/// `Running`. Before the fix the next start took its snapshot right before the spawn.
#[test]
fn a_run_that_ends_while_the_services_settle_makes_the_next_start_settle() {
    let machine = FakeMachine::default();
    let timings = Timings {
        settle_cap: Duration::from_secs(5),
        crash_loop_after: 100,
        ..FAST
    };
    let (s, hub) = start_with("crash-after:1500", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    machine.lock().snapshots = (0..400)
        .map(|i| {
            if i % 2 == 0 {
                Snapshot::empty()
            } else {
                with_driver("Flapping")
            }
        })
        .collect();
    s.resume();
    let starts = wait_for_a_settle_after_a_resume(&machine);
    s.stop();
    assert_eq!(
        starts, 2,
        "the settle phase of the second start, not the run's"
    );
}

/// Integration follow-up review SR-02 (BC-2906): a wait between runs that ends later than due by more than the
/// heartbeat spanned a sleep of the PC, which `Instant` counts, so the next start settles first, before the `Resume`
/// event comes. Here the clock of the waits moves 5 s forward during a backoff wait of 2 s, as a sleep moves it, and no
/// resume is sent. Before, the wait ended at the wake without a trace, the next start took its snapshot right before
/// the spawn, and a `Resume` that came then reached its start window, where it is dropped.
#[test]
fn a_backoff_wait_that_ends_a_heartbeat_late_makes_the_next_start_settle() {
    let machine = FakeMachine::default();
    let timings = Timings {
        backoff_base: Duration::from_secs(2),
        backoff_max: Duration::from_secs(2),
        crash_loop_after: 100,
        ..FAST
    };
    let (s, hub) = start_with("crash-after:500", &machine, timings);
    wait_for(&hub, "running", is(State::Running, None));
    // A run reads the clock only while it settles: the backoff wait's first read is its deadline, and the PC sleeps
    // before its second.
    machine.lock().sleep_at_read(2, Duration::from_secs(5));
    let starts = wait_for_a_settle_after_a_resume(&machine);
    s.stop();
    assert_eq!(starts, 2, "the settle phase of the second start");
}

/// Integration follow-up review SR-02 (RS-3, BC-2906): while idle, a look at the hub later than due by more than the
/// heartbeat spanned a sleep of the PC, so the start for a subscriber that comes at the wake settles first, before the
/// `Resume` event comes. Here the clock of the waits moves 5 s forward while idle, and no resume is sent.
#[test]
fn a_sleep_while_idle_makes_the_next_start_settle() {
    let machine = FakeMachine::default();
    let (s, hub) = start_with("ok", &machine, IDLE_FAST);
    wait_for(&hub, "idle", idle);
    // The idle wait reads the clock for its first look's due time, then at each look: the second read from now is
    // a look, whose due time was read before the sleep.
    machine.lock().sleep_at_read(2, Duration::from_secs(5));
    wait_until("the sleep", || machine.lock().sleep_at.is_none());
    let reads = machine.lock().clock_reads;
    // The first look after the sleep has been judged once the next one reads the clock.
    wait_until("a look after the sleep", || {
        machine.lock().clock_reads > reads
    });
    let (_, _rx) = hub.subscribe();
    wait_for(&hub, "running again", is(State::Running, None));
    s.stop();
    let m = machine.lock();
    assert!(
        m.infos
            .iter()
            .any(|i| i.starts_with("rmsdk: the services settled ")
                && i.contains(" after a resume while idle (")),
        "{:?}",
        m.infos
    );
}

/// The settle line of `after` in the state events, once written (up to 30 s).
fn settle_line(machine: &FakeMachine, after: &str) -> String {
    settle_line_within(machine, after, Duration::from_secs(30))
        .unwrap_or_else(|| panic!("no settle line after {after}: {:?}", machine.lock().infos))
}

/// The settle line of `after` in the state events, once written within `bound`.
fn settle_line_within(machine: &FakeMachine, after: &str, bound: Duration) -> Option<String> {
    let wanted = format!(" after {after} (");
    let end = Instant::now() + bound;
    loop {
        if let Some(line) = machine
            .lock()
            .infos
            .iter()
            .find(|l| l.starts_with("rmsdk: the services settled ") && l.contains(&wanted))
        {
            return Some(line.clone());
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether [`Supervisor::stop`] returned within `bound`; it runs on a thread of its own, left behind when it does not
/// return (a supervisor that takes no event, review SR-R2-01), so the test fails instead of waiting for ever.
fn stops_within(s: Supervisor, bound: Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        s.stop();
        let _ = tx.send(());
    });
    rx.recv_timeout(bound).is_ok()
}

/// The state events that say a settle phase used up its restarts (review SR-R2-01).
fn restarts_used_up(machine: &FakeMachine) -> usize {
    machine
        .lock()
        .infos
        .iter()
        .filter(|l| {
            l.starts_with("rmsdk: the settle phase started again 3 times after late snapshots; ")
        })
        .count()
}

/// Review SR-02-R1 (BC-2906): a sleep of the PC longer than the settle cap during the settle phase before the broker's
/// first start starts the phase again: the snapshot due before the sleep and taken after it, later than due by more
/// than the heartbeat, is not compared. Here the clock moves 5 s forward (the cap is 2 s) before the phase's second
/// snapshot. Before, that snapshot ended the phase at once, as capped, and became the reference of the start window
/// while devices re-enumerate after the wake.
#[test]
fn a_sleep_during_the_settle_phase_before_a_start_starts_it_again() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        // The phase's first snapshot, then a driver that re-enumerates at the wake, then stable services.
        m.snapshots = vec![Snapshot::empty(), with_driver("Waking")];
        // The phase reads the clock for its start, then for the wait of its second snapshot.
        m.sleep_at_read(2, Duration::from_secs(5));
    }
    let (s, hub) = start("ok", &machine);
    let line = settle_line(&machine, "the broker started");
    assert!(
        line.contains(" snapshots; two consecutive snapshots were equal"),
        "{line}"
    );
    // The reference is the settled state, so the start window finds no side effect.
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
}

/// Review SR-02-R1 (BC-2906): as above, for a run's settle phase after a resume: the clock moves 5 s forward between
/// the phase's start and its second snapshot, and the phase starts again instead of ending capped with the snapshot
/// taken at the wake as its reference.
#[test]
fn a_sleep_during_a_runs_settle_phase_starts_it_again() {
    let machine = FakeMachine::default();
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    {
        let mut m = machine.lock();
        m.snapshots = vec![Snapshot::empty(), with_driver("Waking")];
        // A run reads the clock only while it settles: the first read from now starts the phase, the second is the
        // look at its second snapshot.
        m.sleep_at_read(2, Duration::from_secs(5));
    }
    s.resume();
    let line = settle_line(&machine, "a resume");
    s.stop();
    assert!(
        line.contains(" snapshots; two consecutive snapshots were equal"),
        "{line}"
    );
    assert_eq!(machine.lock().preflights, 1, "no restart");
}

/// Review SR-R2-01 (BC-2906): when every snapshot completes later than due by more than the heartbeat (here each one
/// moves the clock 5 s forward; the heartbeat is 1.5 s), a settle phase starts again [`SETTLE_RESTARTS`] times, says
/// so once, then ends on two equal snapshots: the phase before the first start and a run's phase after a resume both
/// end, and the stop is taken. Before, each such snapshot started the phase again for ever: the source stayed
/// `Starting`, and a run's phase never took its events, so the stop did not return.
#[test]
fn settle_phases_whose_snapshots_all_complete_late_end_after_their_restarts() {
    let machine = FakeMachine::default();
    machine.lock().slow_snapshots = Duration::from_secs(5);
    let (s, hub) = start("ok", &machine);
    let first = settle_line(&machine, "the broker started");
    wait_for(&hub, "running", is(State::Running, None));
    s.resume();
    let resumed = settle_line_within(&machine, "a resume", Duration::from_secs(10));
    let stopped = stops_within(s, Duration::from_secs(10));
    let restarted = "(2 snapshots; two consecutive snapshots were equal; started again 3 times after late snapshots)";
    // Each phase ended after its restarts, and each said once that it used them up.
    assert_eq!(
        (
            first.contains(restarted),
            resumed.as_deref().is_some_and(|l| l.contains(restarted)),
            stopped,
            restarts_used_up(&machine)
        ),
        (true, true, true, 2),
        "{first}; {resumed:?}; {:?}",
        machine.lock().infos
    );
}

/// Review SR-R2-01 (BC-2906): a snapshot slower than the settle interval but not than the heartbeat (here 2 s on the
/// machine's clock; the interval is 50 ms, the heartbeat 3 s) does not start the phase again: the next snapshot is
/// due an interval after it completed, so the next step completes about 2 s after its due time. Due an interval after
/// the first snapshot began, as before, the next step would begin almost 2 s late and, with its own 2 s, complete about
/// 4 s after its due time, later than due by more than the heartbeat, which starts the phase again (review SR-R2-02's
/// rule). The margin is about 1 s on each side, for a test thread delayed under load.
#[test]
fn a_snapshot_slower_than_the_settle_interval_does_not_start_the_phase_again() {
    let machine = FakeMachine::default();
    machine.lock().slow_snapshots = Duration::from_secs(2);
    let timings = Timings {
        heartbeat: Duration::from_secs(3),
        ..FAST
    };
    let (s, hub) = start_with("ok", &machine, timings);
    let line = settle_line(&machine, "the broker started");
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
    assert!(
        line.contains("(2 snapshots; two consecutive snapshots were equal)"),
        "{line}"
    );
}

/// Review SR-R2-02 (BC-2906): a sleep of the PC that begins during a snapshot of the settle phase before a start
/// starts the phase again. Here the clock moves 5 s forward during the second snapshot, equal to the first, and a
/// driver re-enumerates at the wake. Before, only a step that began late was seen: that snapshot ended the phase as
/// stable and became the reference, and the start's comparison then found the driver of the wake (a false stop).
#[test]
fn a_sleep_during_a_snapshot_of_the_settle_phase_before_a_start_starts_it_again() {
    let machine = FakeMachine::default();
    {
        let mut m = machine.lock();
        m.snapshots = vec![Snapshot::empty(), Snapshot::empty(), with_driver("Waking")];
        m.sleep_during_snapshot(2, Duration::from_secs(5));
    }
    let (s, hub) = start("ok", &machine);
    let line = settle_line(&machine, "the broker started");
    assert!(
        line.contains(
            "(4 snapshots; two consecutive snapshots were equal; started again once after a late snapshot)"
        ),
        "{line}"
    );
    // The reference is the settled state, so the start window finds no side effect.
    wait_for(&hub, "running", is(State::Running, None));
    s.stop();
}

/// Review SR-R2-02 (BC-2906): as above, for a run's settle phase after a resume: the clock moves 5 s forward during
/// the phase's second snapshot, and the phase starts again instead of ending on it.
#[test]
fn a_sleep_during_a_snapshot_of_a_runs_settle_phase_starts_it_again() {
    let machine = FakeMachine::default();
    let (s, hub) = start("ok", &machine);
    wait_for(&hub, "running", is(State::Running, None));
    {
        let mut m = machine.lock();
        m.snapshots = vec![Snapshot::empty(), Snapshot::empty(), with_driver("Waking")];
        m.sleep_during_snapshot(2, Duration::from_secs(5));
    }
    s.resume();
    let line = settle_line(&machine, "a resume");
    s.stop();
    assert!(
        line.contains(
            "(4 snapshots; two consecutive snapshots were equal; started again once after a late snapshot)"
        ),
        "{line}"
    );
}

/// The supervisor of the fake helper in mode `refused-run:<code>` (its run's end at once, as the end of a run of 30
/// minutes: `stable_run` 0).
fn start_refused_runs(code: u32, machine: &FakeMachine) -> (Supervisor, Arc<Hub>) {
    let timings = Timings {
        stable_run: Duration::ZERO,
        ..FAST
    };
    start_with(&format!("refused-run:{code}"), machine, timings)
}

/// The detail of the refused record the fake helper sends before the end of its run of records out of range.
const REFUSED_SOC: &str = "GetCPUParameters: not readings (SoC voltage 0.4 V)";

/// Integration security review M1 (AGENTS.md section 15): two runs in a row that end on records refused for the same
/// field (the SoC voltage, code 11), each after its own start, hold the source `Unavailable{NotSupported}` with the
/// refused record's detail: no third start until a resume, whose start settles first and, ending on the same field,
/// holds the source again. Before the fix each end was a `Transient` failure restarted 1 s later, and the SDK was
/// initialised again every 30 minutes for as long as the broker ran.
#[test]
fn two_runs_that_end_on_the_same_refused_field_hold_the_source_not_supported() {
    let machine = FakeMachine::default();
    let (s, hub) = start_refused_runs(11, &machine);
    let st = wait_for(
        &hub,
        "not supported",
        is(State::Unavailable, Some(ReasonCode::NotSupported)),
    );
    assert_eq!(st.detail, hold_detail(REFUSED_SOC));
    std::thread::sleep(FAST.backoff_max * 5);
    assert_eq!(
        machine.lock().preflights,
        2,
        "no start after the second end"
    );
    assert!(!settled_after_a_resume(&machine));
    s.resume();
    // The start after the resume settles first, then its run ends on the same field: held again.
    assert_eq!(wait_for_a_settle_after_a_resume(&machine), 3);
    let st = wait_for(
        &hub,
        "not supported again",
        is(State::Unavailable, Some(ReasonCode::NotSupported)),
    );
    assert_eq!(st.detail, hold_detail(REFUSED_SOC));
    std::thread::sleep(FAST.backoff_max * 5);
    s.stop();
    assert_eq!(machine.lock().preflights, 3, "one start after the resume");
    let held = format!(
        "rmsdk: Unavailable (NotSupported): {}",
        hold_detail(REFUSED_SOC)
    );
    let infos = machine.lock().infos.clone();
    assert_eq!(infos.iter().filter(|t| **t == held).count(), 2, "{infos:?}");
}

/// Integration security review M1: runs that end on records of zeros (code 0, "every reading 0 for 1800 s") are
/// restarted as before, since a new `Init` may clear that state (item 292 follow-up review L-3): no hold.
#[test]
fn runs_that_end_on_records_of_zeros_are_restarted() {
    let machine = FakeMachine::default();
    let (s, hub) = start_refused_runs(0, &machine);
    let end = Instant::now() + Duration::from_secs(30);
    while machine.lock().preflights < 4 {
        assert!(Instant::now() < end, "{:?}", hub.current(Source::Rmsdk));
        std::thread::sleep(Duration::from_millis(10));
    }
    s.stop();
    let infos = machine.lock().infos.clone();
    assert!(
        infos.iter().all(|t| !t.contains("(NotSupported)")),
        "{infos:?}"
    );
}

/// Integration security review M1: only the helper's own end of a run of records out of range, with a field's code,
/// is a refused end; its detail is the refused record's (the status before the end), and two such ends in a row hold
/// the source only on the same field.
#[test]
fn a_refused_end_is_the_end_of_a_run_out_of_range_with_a_fields_code() {
    let end = crate::broker::rmsdk_helper::out_of_range_end();
    let last = (ReasonCode::Transient, end.clone());
    assert_eq!(
        refused_end(Some(&last), 11, Some(REFUSED_SOC)),
        Some(Refused {
            code: 11,
            detail: REFUSED_SOC.to_owned()
        })
    );
    assert_eq!(
        refused_end(Some(&last), 11, Some("GetCPUParameters: Sdk(-1)")),
        Some(Refused {
            code: 11,
            detail: end.clone()
        }),
        "not a refusal before the end: the end's detail"
    );
    let unfilled = (
        ReasonCode::Transient,
        crate::broker::rmsdk_helper::unfilled_end(),
    );
    for (last, code) in [
        (Some(&unfilled), 0),
        (Some(&last), 0),
        (Some(&last), 17),
        (None, 11),
    ] {
        assert_eq!(
            refused_end(last, code, Some(REFUSED_SOC)),
            None,
            "{last:?} {code}"
        );
    }
    let not_supported = (ReasonCode::NotSupported, end);
    assert_eq!(refused_end(Some(&not_supported), 11, None), None);
    let soc = Refused {
        code: 11,
        detail: REFUSED_SOC.to_owned(),
    };
    let ppt_limit = Refused {
        code: 3,
        detail: "GetCPUParameters: not readings (PPT limit 2.0e4 W too high)".to_owned(),
    };
    assert!(refused_again(Some(&soc), Some(&soc.clone())));
    assert!(!refused_again(Some(&soc), Some(&ppt_limit)));
    assert!(!refused_again(None, Some(&soc)));
    assert!(!refused_again(Some(&soc), None));
}

/// The supervisor of the fake helper in mode `script:11:<letters>` (the SoC voltage's field code), its starts counted
/// in a file of `dir`; each run that ends does so at once, as the end of a run of 30 minutes would (`stable_run` 0).
fn start_script(
    letters: &str,
    machine: &FakeMachine,
    dir: &perfy_testkit::TestDir,
) -> (Supervisor, Arc<Hub>) {
    let timings = Timings {
        stable_run: Duration::ZERO,
        ..FAST
    };
    let counter = dir.join("starts.txt");
    let hub = Arc::new(Hub::default());
    let m = Machined {
        shared: machine.clone(),
        store: SharedStore(machine.clone()),
    };
    let launch = launch_counted(
        &format!("script:11:{letters}"),
        Some(counter.to_str().unwrap()),
    );
    let s = Supervisor::start(Box::new(m), launch, Arc::clone(&hub), timings, true).unwrap();
    (s, hub)
}

/// The `reported=<bits> unlearned=<bits>` detail of each verified start of the fake helper in mode `script`, in order.
fn reported_at_each_start(machine: &FakeMachine) -> Vec<String> {
    machine
        .lock()
        .infos
        .iter()
        .filter_map(|t| {
            t.strip_prefix("rmsdk: Running after a passed side-effect check (")
                .and_then(|rest| rest.split(')').next())
                .map(str::to_owned)
        })
        .collect()
}

/// The bits of the six stored readings (positions 0, 1, 3, 5, 8 and 10 of the record), none un-learned.
const SIX_READINGS: &str = "reported=1323 unlearned=0";

/// Item 304 (DEC-220): the fields that the samples of the broker process reported are passed to each later helper
/// start (`--reported <bits>`), so that a helper started again after a run of skipped records refuses a reading of 0
/// in them from its first record. A hold forgets its field only (follow-up review L1): the start after it (here a
/// resume's) gets the five other readings (299: the six without the SoC voltage, 1024). Before the follow-up the hold
/// cleared the whole set, and that start began with nothing reported.
#[test]
fn a_restarted_helper_gets_the_fields_its_cpu_reported_and_a_hold_forgets_its_field_only() {
    let dir = perfy_testkit::TestDir::new("rmsdk-reported");
    let machine = FakeMachine::default();
    let (s, hub) = start_script("SR", &machine, &dir);
    wait_for(
        &hub,
        "held after two runs",
        is(State::Unavailable, Some(ReasonCode::NotSupported)),
    );
    s.resume();
    wait_until("a third verified start", || {
        reported_at_each_start(&machine).len() >= 3
    });
    s.stop();
    assert_eq!(
        reported_at_each_start(&machine),
        [
            "reported=0 unlearned=0",
            SIX_READINGS,
            "reported=299 unlearned=0"
        ]
    );
}

/// Item 304 follow-up review L3: the helper's Running status that un-learns a field (its code names the field, its
/// detail is `rmsdk_helper::unlearned_detail`) un-learns it for the broker process: the next start gets it among the
/// un-learned fields and not among the reported ones, and one state event says so. Before the follow-up nothing
/// un-learned a field.
#[test]
fn a_field_the_helper_un_learns_is_un_learned_for_the_broker_process() {
    let dir = perfy_testkit::TestDir::new("rmsdk-unlearned");
    let machine = FakeMachine::default();
    let (s, _hub) = start_script("U", &machine, &dir);
    wait_until("a second verified start", || {
        reported_at_each_start(&machine).len() >= 2
    });
    s.stop();
    assert_eq!(
        reported_at_each_start(&machine)[..2],
        ["reported=0 unlearned=0", "reported=299 unlearned=1024"]
    );
    let line = format!(
        "rmsdk: Running: {}",
        crate::broker::rmsdk_helper::unlearned_detail(perfy_model::rmsdk::Field::SocVoltage)
    );
    let infos = machine.lock().infos.clone();
    assert_eq!(infos.iter().filter(|t| **t == line).count(), 1, "{infos:?}");
}

/// Item 306 (DEC-222): a held source starts the helper again once a day on the supervisor's clock, besides a resume
/// and a broker start, and says so in the hold's status. Within the day no helper starts; a day later the start
/// settles first, as after a resume, and its run ending on the same field holds the source again; a day after that the
/// field is no longer refused (the fake helper's fourth start reads), and the source runs again. Before the fix the
/// hold lasted until a resume or the next broker start.
#[test]
fn a_held_source_starts_the_helper_once_a_day_and_runs_once_the_field_is_no_longer_refused() {
    let dir = perfy_testkit::TestDir::new("rmsdk-hold-daily");
    let machine = FakeMachine::default();
    let (s, hub) = start_script("SRR", &machine, &dir);
    let held = format!(
        "rmsdk: Unavailable (NotSupported): {}",
        hold_detail(REFUSED_SOC)
    );
    assert_eq!(
        hold_detail(REFUSED_SOC),
        "not readings (SoC voltage 0.4 V); retried in 24 h"
    );
    let holds = || machine.lock().infos.iter().filter(|t| **t == held).count();
    wait_until("held after two runs", || holds() == 1);
    std::thread::sleep(FAST.recheck * 5);
    assert_eq!(
        reported_at_each_start(&machine).len(),
        2,
        "no start within the day"
    );
    assert!(settle_line_within(&machine, AFTER_HOLD, Duration::ZERO).is_none());
    machine.lock().skew += HOLD_RETRY;
    wait_until("held again after the daily start", || holds() == 2);
    assert_eq!(reported_at_each_start(&machine).len(), 3, "one start a day");
    assert!(
        settle_line_within(&machine, AFTER_HOLD, Duration::from_secs(5)).is_some(),
        "the daily start settles first: {:?}",
        machine.lock().infos
    );
    machine.lock().skew += HOLD_RETRY;
    wait_until("a fourth start", || {
        reported_at_each_start(&machine).len() == 4
    });
    wait_for(&hub, "running", is(State::Running, None));
    std::thread::sleep(FAST.recheck * 5);
    s.stop();
    assert_eq!(holds(), 2, "the fourth run reads");
    assert_eq!(reported_at_each_start(&machine).len(), 4);
}

/// The `Running` status of the helper that un-learns `field`.
fn unlearn_status(field: perfy_model::rmsdk::Field) -> Status {
    Status::new(
        State::Running,
        None,
        crate::broker::rmsdk_helper::refusal_code(&perfy_model::rmsdk::Refusal::Zero(field)),
        &crate::broker::rmsdk_helper::unlearned_detail(field),
    )
}

/// Item 304 follow-up review N1: the state event of an un-learned field is that of a `Running` status, so that the
/// newest state event of a healthy broker still starts with "rmsdk: Running", which the staged checks require
/// (`Get-PerfyHelperRunningProblem`; MsiUpgrade.Tests.ps1 checks that the module takes the line). Follow-up review N2:
/// written once per field however often the helper sends it, never for a field that cannot be reported, and from the
/// budget of the helper's statuses: the supervisor's own budget is untouched. Before, every such status wrote
/// "rmsdk: SoC voltage of 0 dropped again: ..." from the supervisor's budget.
#[test]
fn an_un_learned_field_is_one_running_state_event_from_the_helpers_budget() {
    use perfy_model::rmsdk::Field;
    let machine = FakeMachine::default();
    let mut run = test_run(&machine);
    for _ in 0..50 {
        assert!(run.unlearned(&unlearn_status(Field::SocVoltage)));
    }
    assert!(!run.unlearned(&unlearn_status(Field::EdcLimit)), "a limit");
    let wrong = Status::new(State::Running, None, 1, "Tctl of 0 dropped");
    assert!(!run.unlearned(&wrong), "another detail");
    let lines: Vec<String> = machine.lock().infos.clone();
    let line = format!(
        "rmsdk: Running: {}",
        crate::broker::rmsdk_helper::unlearned_detail(Field::SocVoltage)
    );
    assert_eq!(lines, std::slice::from_ref(&line));
    assert!(line.starts_with("rmsdk: Running"));
    assert_eq!(
        run.budget,
        Budget::new(),
        "the supervisor's own budget untouched"
    );
    assert_eq!(
        run.learner.unlearned(),
        Reported::NONE.with(Field::SocVoltage)
    );
    let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
    assert!(
        module.contains("StartsWith($source + ': Running', [System.StringComparison]::Ordinal)"),
        "the staged checks take a newest state that starts with the source and Running"
    );
}

/// Item 304 re-review I-d: whatever a learner went through (records judged with its own sets, holds, un-learnings,
/// expiries, at any times), the arguments the supervisor passes to a helper start are ones the helper's argument check
/// takes, and give the helper the learner's sets.
#[test]
fn the_helper_arguments_always_pass_the_helpers_check() {
    use perfy_model::rmsdk::{FIELDS, Field};
    let machine = FakeMachine::default();
    let mut run = test_run(&machine);
    let ranges = FIELDS.map(Field::range);
    perfy_testkit::check("supervisor-helper-args", 2_000, |rng, _| {
        run.learner = Learner::new(
            Evidence {
                records: 1 + u32::try_from(rng.below(3)).unwrap(),
                span: Duration::from_secs(rng.below(5)),
            },
            Reported::NONE,
            Reported::NONE,
        );
        let mut at = Duration::ZERO;
        for _ in 0..rng.below(300) {
            at += Duration::from_secs(rng.below(4_000));
            let field = FIELDS[usize::try_from(rng.below(FIELDS.len() as u64)).unwrap()];
            match rng.below(8) {
                0 => run.learner.forget(field),
                1 => {
                    run.learner.unlearn(field, at);
                }
                2 => run.learner.expire(at),
                _ => {
                    let values = perfy_testkit::prop::values_in_ranges(rng, &ranges);
                    let verdict = perfy_model::rmsdk::judge(&values, run.learner.reported());
                    run.learner.observe(&values, &verdict, at);
                }
            }
        }
        let mut args: Vec<String> = ["rmsdk", "--sdk-dir", r"C:\SDK\bin"]
            .map(str::to_owned)
            .to_vec();
        args.extend(run.helper_args());
        let parsed =
            crate::broker::rmsdk_helper::parse_args(&args).map_err(|e| format!("{args:?}: {e}"))?;
        if (parsed.reported, parsed.unlearned) != (run.learner.reported(), run.learner.unlearned())
        {
            return Err(format!("{args:?} gave {parsed:?}"));
        }
        Ok(())
    });
}

/// Item 306 follow-up review I2: a run that published readings ends what the run before it refused, so that the hold
/// needs two runs in a row on the same field again: a refused run, a run that reads then ends on the field, and a third
/// refused run hold the source at the third end, not the second. Before, the refusal outlived the run that read.
#[test]
fn a_run_that_published_readings_ends_what_the_run_before_it_refused() {
    let dir = perfy_testkit::TestDir::new("rmsdk-refusal-cleared");
    let machine = FakeMachine::default();
    let (s, hub) = start_script("RSR", &machine, &dir);
    wait_for(
        &hub,
        "held",
        is(State::Unavailable, Some(ReasonCode::NotSupported)),
    );
    std::thread::sleep(FAST.backoff_max * 5);
    s.stop();
    assert_eq!(
        reported_at_each_start(&machine).len(),
        3,
        "held at the third end"
    );
}

/// Item 306 follow-up review L5: the status while the services settle before a start fits the wire's detail after
/// each thing it follows ("a day held not supported" made it 65 characters).
#[test]
fn every_settling_status_fits_the_wire_detail() {
    for after in [
        AFTER_RESUME,
        AFTER_BROKER_START,
        AFTER_IDLE_RESUME,
        AFTER_HOLD,
    ] {
        let detail = settling_detail(after);
        assert!(detail.len() <= DETAIL_LEN && detail.is_ascii(), "{detail}");
    }
}

/// Item 306: the hold's detail is the refused record's without `GetCPUParameters: ` and the daily start, within the
/// wire's 64 printable ASCII characters for every refusal the helper sends (the record's detail cut first), and the
/// staged steps know it (`Test-PerfyEvidenceUnfilled`: the module holds its start and its suffix).
#[test]
fn the_holds_detail_says_when_it_is_retried_within_the_wire_detail() {
    use perfy_model::rmsdk::{FIELDS, Refusal};
    assert_eq!(
        HOLD_SUFFIX,
        format!("; retried in {} h", HOLD_RETRY.as_secs() / 3600)
    );
    let mut records = vec![
        crate::broker::rmsdk_helper::out_of_range_end(),
        "x".repeat(DETAIL_LEN),
        "GetCPUParameters: \u{e9}".to_owned(),
    ];
    for field in FIELDS {
        for value in [-3.4e38, -9_999.9, 0.0, 2.34, 1.0e4, f64::MAX, f64::NAN] {
            for refusal in [
                Refusal::OutOfRange(field, value),
                Refusal::HighLimit(field, value),
                Refusal::NegativeLimit(field, value),
                Refusal::Zero(field),
            ] {
                records.push(crate::broker::rmsdk_helper::refusal_detail(&refusal));
            }
        }
    }
    for record in &records {
        let detail = hold_detail(record);
        assert!(
            detail.len() <= DETAIL_LEN
                && detail.ends_with(HOLD_SUFFIX)
                && detail.bytes().all(|b| (b' '..=b'~').contains(&b)),
            "{detail}"
        );
        if record.starts_with(crate::broker::rmsdk_helper::NOT_READINGS) && record.len() <= 64 {
            assert!(
                detail.starts_with(perfy_model::rmsdk::NOT_READINGS),
                "{detail}"
            );
        }
    }
    let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
    for line in [
        format!(
            "$script:PerfyHoldState = 'rmsdk: Unavailable (NotSupported): {}'",
            perfy_model::rmsdk::NOT_READINGS
        ),
        format!("$script:PerfyHoldSuffix = '{HOLD_SUFFIX}'"),
    ] {
        assert!(module.contains(&line), "{line}");
    }
}

/// Sends a record of the fake helper.
fn send(channel: &mut perfy_win::helper::ChildChannel, seq: &mut u64, body: Body) {
    let r = Record {
        source: Source::Rmsdk,
        seq: *seq,
        qpc: perfy_win::clock::qpc_now(),
        body,
    };
    *seq += 1;
    channel.send(&r.encode().unwrap()).unwrap();
}

fn status(state: State, reason: Option<ReasonCode>) -> Body {
    Body::Status(Status::new(state, reason, 0, "fake"))
}

/// Not a test on its own: the helper process of the supervisor tests. `PERFY_T_HELPER` selects what it does.
#[test]
#[ignore = "helper process of the supervisor tests"]
fn fake_helper() {
    let mode = std::env::var("PERFY_T_HELPER").unwrap();
    let mut channel = perfy_win::helper::ChildChannel::from_environment().unwrap();
    let mut seq = 0u64;
    let end = Instant::now() + Duration::from_secs(60);
    match mode.as_str() {
        "crash" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            std::process::exit(9);
        }
        "garbage" => {
            channel.send(&[0x55; RECORD_LEN]).unwrap();
        }
        "sample-first" => {
            let s = RmSample::from_raw(4, &[50.0; RmField::COUNT]);
            send(&mut channel, &mut seq, Body::Sample(s));
        }
        "bad-seq" => {
            seq = 5;
            send(&mut channel, &mut seq, status(State::Starting, None));
        }
        "config" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(
                &mut channel,
                &mut seq,
                status(State::Unavailable, Some(ReasonCode::HashNotAllowListed)),
            );
            return;
        }
        "silent-after-running" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
        }
        "silent" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
        }
        "config-then-silent" => {
            // Follow-up review I-1 of item 292: a configuration reason, then no exit (a vendor DLL that hangs as it
            // unloads).
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(
                &mut channel,
                &mut seq,
                status(State::Unavailable, Some(ReasonCode::NotSupported)),
            );
        }
        "flood" | "flood-long" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            let mut raw = [-1.0; RmField::COUNT];
            raw[0] = 55.5;
            std::thread::sleep(Duration::from_secs(1));
            // `flood`: fewer drops than the end of the run takes; `flood-long`: more.
            let n = if mode == "flood" { 200 } else { 2000 };
            for _ in 0..n {
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
            }
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                if !matches!(
                    channel.poll_command(&mut command).unwrap(),
                    perfy_win::helper::Poll::Empty
                ) {
                    return;
                }
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
                std::thread::sleep(Duration::from_millis(500));
            }
            return;
        }
        "flood-status" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            std::thread::sleep(Duration::from_secs(1));
            // Each status differs from the one before (state or detail), so the hub would publish every one.
            for i in 0..2000u32 {
                let body = if i % 2 == 0 {
                    Body::Status(Status::new(
                        State::Unavailable,
                        Some(ReasonCode::Transient),
                        i,
                        "flapping",
                    ))
                } else {
                    status(State::Running, None)
                };
                if channel
                    .send(
                        &Record {
                            source: Source::Rmsdk,
                            seq,
                            qpc: perfy_win::clock::qpc_now(),
                            body,
                        }
                        .encode()
                        .unwrap(),
                    )
                    .is_err()
                {
                    // Ended by the supervisor.
                    return;
                }
                seq += 1;
            }
        }
        "paced-statuses" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            let raw = [50.0; RmField::COUNT];
            let mut command = [0u8; COMMAND_LEN];
            let mut tick = 0u32;
            while Instant::now() < end {
                if !matches!(
                    channel.poll_command(&mut command).unwrap(),
                    perfy_win::helper::Poll::Empty
                ) {
                    return;
                }
                // Every 500 ms from 500 ms on, 6 times: Unavailable and Running in turn (a contended PCI
                // mutex and its recovery).
                if tick > 0 && tick.is_multiple_of(5) && tick <= 30 {
                    let body = if (tick / 5) % 2 == 1 {
                        Body::Status(Status::new(
                            State::Unavailable,
                            Some(ReasonCode::Contended),
                            0,
                            "contended",
                        ))
                    } else {
                        status(State::Running, None)
                    };
                    send(&mut channel, &mut seq, body);
                }
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
                tick += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            return;
        }
        "unavailable-exit" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(
                &mut channel,
                &mut seq,
                status(State::Unavailable, Some(ReasonCode::NotSupported)),
            );
            return;
        }
        other if other.starts_with("exit-after-status:") => {
            // Review L2 of item 292: a status of the helper's own, then an end with the given exit code.
            let code: u32 = other
                .trim_start_matches("exit-after-status:")
                .parse()
                .unwrap();
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(
                &mut channel,
                &mut seq,
                status(State::Unavailable, Some(ReasonCode::NotSupported)),
            );
            std::process::exit(i32::from_ne_bytes(code.to_ne_bytes()));
        }
        other if other.starts_with("zeros-then-exit:") => {
            // Item 292 follow-up review L-1: Running, the status of a skipped record of zeros, optionally one more
            // `Unavailable{Transient}` status with the given detail, then an end with the given exit code (four
            // statuses: the supervisor's status burst).
            let mut parts = other.splitn(3, ':').skip(1);
            let code: u32 = parts.next().unwrap().parse().unwrap();
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            let transient = |detail: &str| {
                Body::Status(Status::new(
                    State::Unavailable,
                    Some(ReasonCode::Transient),
                    0,
                    detail,
                ))
            };
            send(
                &mut channel,
                &mut seq,
                transient(crate::broker::rmsdk_helper::UNFILLED),
            );
            if let Some(detail) = parts.next() {
                send(&mut channel, &mut seq, transient(detail));
            }
            std::process::exit(i32::from_ne_bytes(code.to_ne_bytes()));
        }
        other if other.starts_with("pause-after-status:") => {
            // Item 292 security review F2: Running, samples every 50 ms for 1 s, a `Contended` status (a state event of
            // the supervisor), then nothing for the given milliseconds (the helper slept), then Running and samples
            // until stopped; a `Resume` is answered with Starting and Running (integration follow-up review SR-03).
            let pause: u64 = other
                .trim_start_matches("pause-after-status:")
                .parse()
                .unwrap();
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            let raw = [50.0; RmField::COUNT];
            let mut command = [0u8; COMMAND_LEN];
            let started = Instant::now();
            let mut paused = false;
            while Instant::now() < end {
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command => match Command::decode(&command).unwrap() {
                        Command::Stop => return,
                        Command::Resume => {
                            send(&mut channel, &mut seq, status(State::Starting, None));
                            send(&mut channel, &mut seq, status(State::Running, None));
                        }
                    },
                    perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                if !paused && started.elapsed() >= Duration::from_secs(1) {
                    paused = true;
                    send(
                        &mut channel,
                        &mut seq,
                        Body::Status(Status::new(
                            State::Unavailable,
                            Some(ReasonCode::Contended),
                            0,
                            "contended",
                        )),
                    );
                    std::thread::sleep(Duration::from_millis(pause));
                    send(&mut channel, &mut seq, status(State::Running, None));
                }
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            return;
        }
        other if other.starts_with("refused-run:") => {
            // Integration security review M1: Running, the status of a skipped record, then the end of a run of skipped
            // records with the given code and the helper's own exit FAILED: code 0, a run of records of zeros ("every
            // reading 0 for 1800 s"); any other code, a run of records out of range that ended on that field.
            let code: u32 = other.trim_start_matches("refused-run:").parse().unwrap();
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            let (record, end) = if code == 0 {
                (
                    crate::broker::rmsdk_helper::UNFILLED.to_owned(),
                    crate::broker::rmsdk_helper::unfilled_end(),
                )
            } else {
                (
                    REFUSED_SOC.to_owned(),
                    crate::broker::rmsdk_helper::out_of_range_end(),
                )
            };
            for (code, detail) in [(0, record), (code, end)] {
                send(
                    &mut channel,
                    &mut seq,
                    Body::Status(Status::new(
                        State::Unavailable,
                        Some(ReasonCode::Transient),
                        code,
                        &detail,
                    )),
                );
            }
            std::process::exit(i32::from(crate::broker::rmsdk_helper::exit::FAILED));
        }
        other if other.starts_with("crash-after:") => {
            // Item 292 security review F1: Running, samples every 50 ms for the given milliseconds, then an exit with a
            // code that is not the helper's own (a crash).
            let ms: u64 = other.trim_start_matches("crash-after:").parse().unwrap();
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            let raw = [50.0; RmField::COUNT];
            let crash_at = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < crash_at {
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            std::process::exit(9);
        }
        "ok" | "resume-fail" => {
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(&mut channel, &mut seq, status(State::Running, None));
            let mut raw = [-1.0; RmField::COUNT];
            raw[0] = 55.5;
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command => match Command::decode(&command).unwrap() {
                        Command::Stop => return,
                        Command::Resume => {
                            send(&mut channel, &mut seq, status(State::Starting, None));
                            if mode == "resume-fail" {
                                send(
                                    &mut channel,
                                    &mut seq,
                                    status(State::Unavailable, Some(ReasonCode::NotSupported)),
                                );
                                return;
                            }
                            send(&mut channel, &mut seq, status(State::Running, None));
                        }
                    },
                    perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            return;
        }
        other if other.starts_with("pci-held:") => {
            // The real sampling loop on a scripted SDK, with the real PCI mutex code on the test's name.
            struct Sdk;
            impl crate::broker::rmsdk_helper::Sdk for Sdk {
                fn init(&mut self) -> Result<(), crate::broker::rmsdk_helper::Failure> {
                    Ok(())
                }
                fn read(&mut self) -> Result<RmSample, crate::broker::rmsdk_helper::ReadError> {
                    // A record of readings: 50 in every field, the voltages at 1.2 V (50 V lies outside their range,
                    // which the record judgement refuses, item 301).
                    let mut raw = [50.0; RmField::COUNT];
                    for (slot, field) in raw.iter_mut().zip(RmField::ALL) {
                        if matches!(
                            field,
                            RmField::PeakCoreVoltage
                                | RmField::AvgCoreVoltage
                                | RmField::SocVoltage
                        ) {
                            *slot = 1.2;
                        }
                    }
                    Ok(RmSample::from_raw(4, &raw))
                }
                fn shutdown(&mut self) {}
                fn audit(&mut self) -> Result<(), crate::broker::rmsdk_helper::Failure> {
                    Ok(())
                }
            }
            let name = other.trim_start_matches("pci-held:");
            let mut pci = crate::broker::rmsdk_helper::PciMutex::injected(name);
            let mut channel = crate::broker::rmsdk_helper::PipeChannel(channel);
            crate::broker::rmsdk_helper::run(
                &mut Sdk,
                &mut channel,
                &crate::broker::rmsdk_helper::SystemClock,
                &mut pci,
                Reported::NONE,
                Reported::NONE,
            );
            return;
        }
        other if other.starts_with("script:") => {
            // Items 304 and 306: counts its start in the file `PERFY_T_COUNTER` and does what the letter of that start
            // says (`script:<code>:<letters>`, the first letter for the first start; past the letters, `O`). Every start
            // reports Running with the fields the supervisor passed (`reported=<bits> unlearned=<bits>`, the arguments
            // after `--reported` and `--unlearned`, or `none`); then
            // - `S`: one sample whose six stored readings are other than 0, then the end of a run of records refused for
            //   the SoC voltage, with the given code (the helper's own exit FAILED);
            // - `R`: the same end without the sample;
            // - `U`: one sample, the Running status that un-learns the SoC voltage (item 304 follow-up review L3), then
            //   an orderly failure (a Transient status, exit FAILED);
            // - `O`: samples until stopped, as mode `ok`.
            let mut parts = other.trim_start_matches("script:").split(':');
            let code: u32 = parts.next().unwrap().parse().unwrap();
            let letters: Vec<char> = parts.next().unwrap_or("").chars().collect();
            let counter = std::env::var("PERFY_T_COUNTER").unwrap();
            let start = std::fs::read_to_string(&counter)
                .ok()
                .and_then(|t| t.trim().parse::<usize>().ok())
                .unwrap_or(0)
                + 1;
            std::fs::write(&counter, start.to_string()).unwrap();
            let letter = letters.get(start - 1).copied().unwrap_or('O');
            let args: Vec<String> = std::env::args().collect();
            let after = |flag: &str| {
                args.iter()
                    .position(|a| a == flag)
                    .and_then(|at| args.get(at + 1))
                    .map_or("none".to_owned(), String::clone)
            };
            send(&mut channel, &mut seq, status(State::Starting, None));
            send(
                &mut channel,
                &mut seq,
                Body::Status(Status::new(
                    State::Running,
                    None,
                    0,
                    &format!(
                        "reported={} unlearned={}",
                        after(crate::broker::rmsdk_helper::REPORTED_FLAG),
                        after(crate::broker::rmsdk_helper::UNLEARNED_FLAG)
                    ),
                )),
            );
            let mut raw = [1.0; RmField::COUNT];
            raw[0] = 55.5;
            if matches!(letter, 'S' | 'U') {
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
                // The sample is published before what follows.
                std::thread::sleep(Duration::from_millis(200));
            }
            let transient = |code: u32, detail: &str| {
                Body::Status(Status::new(
                    State::Unavailable,
                    Some(ReasonCode::Transient),
                    code,
                    detail,
                ))
            };
            match letter {
                'S' | 'R' => {
                    send(&mut channel, &mut seq, transient(0, REFUSED_SOC));
                    send(
                        &mut channel,
                        &mut seq,
                        transient(code, &crate::broker::rmsdk_helper::out_of_range_end()),
                    );
                    std::process::exit(i32::from(crate::broker::rmsdk_helper::exit::FAILED));
                }
                'U' => {
                    let soc = perfy_model::rmsdk::Field::SocVoltage;
                    send(
                        &mut channel,
                        &mut seq,
                        Body::Status(Status::new(
                            State::Running,
                            None,
                            code,
                            &crate::broker::rmsdk_helper::unlearned_detail(soc),
                        )),
                    );
                    std::thread::sleep(Duration::from_millis(200));
                    send(&mut channel, &mut seq, transient(0, "fake"));
                    std::process::exit(i32::from(crate::broker::rmsdk_helper::exit::FAILED));
                }
                _ => {}
            }
            let mut command = [0u8; COMMAND_LEN];
            while Instant::now() < end {
                match channel.poll_command(&mut command).unwrap() {
                    perfy_win::helper::Poll::Command => match Command::decode(&command).unwrap() {
                        Command::Stop => return,
                        Command::Resume => {
                            send(&mut channel, &mut seq, status(State::Starting, None));
                            send(&mut channel, &mut seq, status(State::Running, None));
                        }
                    },
                    perfy_win::helper::Poll::Closed => return,
                    perfy_win::helper::Poll::Empty => {}
                }
                send(
                    &mut channel,
                    &mut seq,
                    Body::Sample(RmSample::from_raw(4, &raw)),
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            return;
        }
        other => panic!("unknown mode {other}"),
    }
    // The misbehaving modes then stay silent until they are stopped.
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Item 497 (W-02): a stop's status detail holds the changes only, without the stored text's head (also in a value
/// an earlier broker wrote), and a list that does not fit the wire's detail ends with "..." instead of a name cut
/// without a mark; a detail of another form is kept.
#[test]
fn a_stop_detail_is_the_changes_with_a_marked_cut() {
    let one = disabled_text(&["new service VendorSataModeReader".to_owned()]);
    assert!(
        one.starts_with("UnexpectedSideEffect: 1 side effect(s): "),
        "{one}"
    );
    assert_eq!(stop_detail(&one), "new service VendorSataModeReader");
    let many = disabled_text(&[
        "new service VendorSataModeReader".to_owned(),
        "new service key VendorSataModeReader".to_owned(),
    ]);
    let cut = stop_detail(&many);
    assert_eq!(cut.chars().count(), DETAIL_LEN, "{cut}");
    assert!(
        cut.starts_with("new service VendorSataModeReader; new service key")
            && cut.ends_with("..."),
        "{cut}"
    );
    assert_eq!(
        Status::new(
            State::Disabled,
            Some(ReasonCode::UnexpectedSideEffect),
            0,
            &cut
        )
        .detail,
        cut,
        "the wire keeps it whole"
    );
    for kept in [
        "not known: the stored stop cannot be read: access denied",
        "UnexpectedSideEffect: x side effect(s): y",
        "",
    ] {
        assert_eq!(stop_detail(kept), kept);
    }
}
