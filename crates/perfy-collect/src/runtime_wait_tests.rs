//! The waits of the collector runtime on a clock that runs by itself (item 255, docs/design/sensors.md §14): the
//! supervisor sleeps until a lane message, a wake-up or the first deadline of its own work, and a lane until its
//! next tick.
//!
//! The other runtime tests move a manual clock, with which the supervisor looks every `poll`. These run in real
//! time. Except for the two that count wake-ups, each gives the supervisor an `idle_wait` of a minute and, where
//! no hang is judged, limits of a minute: what a test waits for then comes from the wake-up or the deadline it
//! names, within [`SOON`], and never from a look the supervisor made for another reason.

use super::*;
use crate::fault::{Fault, FaultControl, FaultProvider};
use crate::schedule::{StdClock, SystemTicker};

/// No wait of these tests is meant to last this long.
const NEVER: Duration = Duration::from_secs(60);
/// Well below [`NEVER`], far above what a loaded test machine needs.
const SOON: Duration = Duration::from_secs(20);

struct Real {
    ticker: Arc<SystemTicker>,
    clock: Arc<StdClock>,
    frames: Receiver<GroupFrame>,
    handle: RuntimeHandle<ChannelSink>,
    logs: Arc<Mutex<Vec<String>>>,
}

fn start_real(providers: Vec<Box<dyn Provider>>, config: RuntimeConfig) -> Real {
    let mut registrar = MemRegistrar::default();
    let registration = register(providers, &mut registrar).expect("register");
    let (tx, frames) = mpsc::channel();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let sink = ChannelSink {
        frames: tx,
        logs: Arc::clone(&logs),
        trace: Vec::new(),
        registrar,
        refuse_registration: false,
    };
    let clock = Arc::new(StdClock::new());
    let ticker = Arc::new(SystemTicker::new(Arc::clone(&clock) as Arc<dyn Clock>));
    let handle = start(
        registration,
        Arc::clone(&clock) as Arc<dyn Clock>,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        sink,
        config,
    )
    .expect("start");
    Real {
        ticker,
        clock,
        frames,
        handle,
        logs,
    }
}

/// The supervisor sleeps for a minute unless something wakes it, and judges no call within a minute.
fn asleep_for_a_minute() -> RuntimeConfig {
    RuntimeConfig {
        idle_wait: NEVER,
        fast_hard_limit_us: 60_000_000,
        event_hard_limit_us: 60_000_000,
        ..RuntimeConfig::default()
    }
}

/// A provider whose next tick is up to an hour away: it sends the supervisor nothing during a test.
fn hourly(source: &'static str) -> Box<dyn Provider> {
    Box::new(Script {
        cadence: Cadence {
            period_us: 3_600 * S,
            lane: Lane::Slow,
        },
        ..ticking(source, 1)
    })
}

fn hanging_fast(source: &str) -> (Box<dyn Provider>, FaultControl) {
    let (f, control) = FaultProvider::new(source, Cadence::FAST_1S, 1, Fault::Hang);
    (Box::new(f), control)
}

/// Waits (real time) until `done` says so; false after [`SOON`].
fn soon(done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > SOON {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Lets the supervisor go to sleep: it has nothing to do after its start.
fn let_the_supervisor_sleep() {
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
fn a_lifecycle_event_wakes_the_sleeping_supervisor() {
    let r = start_real(vec![hourly("h")], asleep_for_a_minute());
    let_the_supervisor_sleep();
    let acknowledged = r.handle.events().send_and_wait(RuntimeEvent::Suspend, SOON);
    assert!(
        acknowledged,
        "handled before the supervisor's own next look"
    );
    r.handle.stop().expect("stop");
}

#[test]
fn every_event_sent_in_a_burst_is_handled() {
    // An event queued while the supervisor handles the one before it is not left for its next look.
    let r = start_real(vec![hourly("h")], asleep_for_a_minute());
    let events = r.handle.events();
    for _ in 0..20 {
        events.send(RuntimeEvent::Hold);
        events.send(RuntimeEvent::Release);
    }
    assert!(
        events.send_and_wait(RuntimeEvent::Hold, SOON),
        "all handled"
    );
    let stats = r.handle.stats();
    assert_eq!((stats.holds, stats.releases), (21, 20));
    r.handle.stop().expect("stop");
}

#[test]
fn the_stop_wakes_the_sleeping_supervisor() {
    let r = start_real(vec![hourly("h")], asleep_for_a_minute());
    let_the_supervisor_sleep();
    let started = Instant::now();
    r.handle.stop().expect("stop");
    assert!(started.elapsed() < SOON, "{:?}", started.elapsed());
}

#[test]
fn a_frame_that_misses_a_report_closes_one_period_after_its_tick() {
    // `a` reports its tick, `f` hangs in the same tick: the lane sends nothing more, and no call is judged
    // within a minute. Only the frame's own deadline can close it.
    let (f, control) = hanging_fast("f");
    let r = start_real(vec![Box::new(ticking("a", 1)), f], asleep_for_a_minute());
    assert!(control.wait_hanging(SOON), "f hangs in its first tick");
    let frame = r.frames.recv_timeout(SOON).expect("the frame of that tick");
    let late_us = r.clock.now_utc().micros_since(frame.tick);
    assert!(
        late_us >= S,
        "not before one period after its tick: {late_us}"
    );
    assert_eq!(ids(&frame), [1], "with the value of a");
    control.release();
    r.handle.stop().expect("stop");
}

#[test]
fn a_hung_call_is_judged_when_its_limit_ends() {
    let (f, control) = hanging_fast("f");
    let config = RuntimeConfig {
        idle_wait: NEVER,
        fast_hard_limit_us: 300_000,
        ..RuntimeConfig::default()
    };
    let r = start_real(vec![f], config);
    assert!(control.wait_hanging(SOON), "f hangs in its first tick");
    let hung = soon(|| {
        r.handle.statuses().first().and_then(|s| s.status.reason()) == Some(ReasonCode::Hung)
    });
    assert!(hung, "{:?}", r.handle.statuses().first().map(|s| &s.status));
    control.release();
    r.handle.stop().expect("stop");
}

#[test]
fn an_abandoned_fast_lane_is_restarted_when_its_backoff_ends() {
    // After the hang the fast lane has no thread, so nothing but the restart's own deadline wakes the
    // supervisor.
    let (f, control) = hanging_fast("f");
    let config = RuntimeConfig {
        idle_wait: NEVER,
        fast_hard_limit_us: 300_000,
        restart_backoff_us: 300_000,
        ..RuntimeConfig::default()
    };
    let r = start_real(vec![Box::new(ticking("a", 1)), f], config);
    assert!(control.wait_hanging(SOON), "f hangs in its first tick");
    let restarted = soon(|| {
        lock(&r.logs)
            .iter()
            .any(|l| l.contains("fast lane restarted without the hung provider"))
    });
    assert!(restarted, "{:?}", lock(&r.logs));
    control.release();
    r.handle.stop().expect("stop");
}

#[test]
fn a_resume_that_never_comes_is_assumed_after_the_awake_time() {
    let config = RuntimeConfig {
        suspend_timeout_us: 400_000,
        ..asleep_for_a_minute()
    };
    let r = start_real(vec![hourly("h")], config);
    assert!(r.handle.events().send_and_wait(RuntimeEvent::Suspend, SOON));
    assert!(
        soon(|| r.handle.stats().assumed_resumes == 1),
        "{:?}",
        r.handle.stats()
    );
    r.handle.stop().expect("stop");
}

/// Runs a provider of 1 s on the fast lane and one of 5 s on a lane of its own, with the limits of a service,
/// until the first has sampled `ticks` times; returns the supervisor's wake-ups and the lanes' sleeps.
fn wake_ups_of_a_quiet_runtime(ticks: usize) -> (u64, u64) {
    let (a, calls) = {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let a = script(
            "a",
            1,
            Box::new(move |_, out| {
                counter.fetch_add(1, Ordering::SeqCst);
                out.put(0, 1.0);
                Ok(())
            }),
        );
        (a, calls)
    };
    let slow = Script {
        cadence: Cadence {
            period_us: 5 * S,
            lane: Lane::Slow,
        },
        ..ticking("s", 1)
    };
    let r = start_real(vec![Box::new(a), Box::new(slow)], RuntimeConfig::default());
    assert!(soon(|| calls.load(Ordering::SeqCst) >= ticks), "a samples");
    let counts = (r.handle.stats().supervisor_wakeups, r.ticker.sleeps());
    r.handle.stop().expect("stop");
    counts
}

#[test]
fn the_supervisor_of_a_quiet_runtime_wakes_for_its_reports() {
    // Three ticks of 1 s (2 to 3 s): three reports of the fast provider, at most one of the 5 s provider, and
    // at most two looks made after an `idle_wait` of 2 s. A supervisor that looked every 20 ms woke more than
    // 100 times in that time.
    let (supervisor, _) = wake_ups_of_a_quiet_runtime(3);
    assert!(supervisor <= 12, "{supervisor} wake-ups");
}

#[test]
fn the_lanes_of_a_quiet_runtime_sleep_once_per_tick() {
    // Three ticks of 1 s: one sleep per tick of the fast lane, one or two of the 5 s lane. Lanes that woke
    // every 100 ms slept more than 40 times in that time.
    let (_, lanes) = wake_ups_of_a_quiet_runtime(3);
    assert!(lanes <= 10, "{lanes} sleeps");
}

#[test]
fn the_watchdog_looks_again_just_after_a_call_reaches_its_limit() {
    let frequency = 10_000_000;
    let at_us = |us: u64| QpcInstant(us * 10);
    // A call that started at 1 s with a limit of 2 s, looked at 1.5 s later.
    let left = watch_left_us(
        Some((at_us(1_000_000), 2_000_000)),
        9_000_000,
        at_us(2_500_000),
        frequency,
    );
    assert_eq!(left, 500_001);
    let then = at_us(2_500_000 + 500_001);
    assert!(
        qpc_micros_between(at_us(1_000_000), then, frequency) > 2_000_000,
        "a hang at that look"
    );
}

#[test]
fn a_lane_in_no_call_is_looked_at_again_one_limit_later() {
    assert_eq!(
        watch_left_us(None, 2_000_000, QpcInstant(77), 10_000_000),
        2_000_000
    );
}

#[test]
fn a_call_past_its_limit_is_looked_at_at_once() {
    let frequency = 10_000_000;
    let left = watch_left_us(
        Some((QpcInstant(0), 2_000_000)),
        2_000_000,
        QpcInstant(90_000_000),
        frequency,
    );
    assert!(left <= 0, "{left}");
}

// --- Device changes are handed over once per burst (S-F08) ---------------------------------------------------

/// One provider at 1 s whose events are recorded, on a manual clock, with the settle times of a service.
fn coalescing() -> (Harness, Arc<Mutex<Vec<RuntimeEvent>>>) {
    let a = ticking("a", 1);
    let events = Arc::clone(&a.events);
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_exact(
        vec![Box::new(a)],
        ticker,
        RuntimeConfig::default(),
        false,
        RuntimeOptions::default(),
    );
    h.advance(1, 600_000);
    h.frame();
    (h, events)
}

/// Lets `seconds` ticks of 1 s pass, one at a time.
fn seconds(h: &Harness, seconds: i64) {
    for _ in 0..seconds {
        h.advance(1, S);
        h.frame();
    }
    assert!(h.ticker.wait_for_idle(1, WAIT), "the lane handled its tick");
}

fn device_changes(events: &Mutex<Vec<RuntimeEvent>>) -> usize {
    lock(events)
        .iter()
        .filter(|e| **e == RuntimeEvent::DeviceChange)
        .count()
}

#[test]
fn a_burst_of_device_changes_reaches_the_providers_as_one_event() {
    let (h, events) = coalescing();
    for _ in 0..5 {
        h.handle.broadcast(RuntimeEvent::DeviceChange);
    }
    // Settled 2 s after the last one; the lane reads it at its next tick.
    seconds(&h, 4);
    assert_eq!(device_changes(&events), 1);
    h.stop();
}

#[test]
fn a_device_change_is_not_handed_over_before_the_settle_time() {
    let (h, events) = coalescing();
    h.handle.broadcast(RuntimeEvent::DeviceChange);
    seconds(&h, 1);
    assert_eq!(device_changes(&events), 0, "1 s after it: not yet");
    seconds(&h, 3);
    assert_eq!(device_changes(&events), 1, "handed over after 2 s");
    h.stop();
}

#[test]
fn device_changes_that_keep_coming_are_handed_over_after_the_longest_wait() {
    let (h, events) = coalescing();
    // One every second for 12 s: the burst never settles for 2 s, and is handed over 10 s after its first.
    for _ in 0..12 {
        h.handle.broadcast(RuntimeEvent::DeviceChange);
        seconds(&h, 1);
    }
    assert_eq!(device_changes(&events), 1);
    h.stop();
}

#[test]
fn a_settle_time_of_zero_queues_every_device_change_at_once() {
    let a = ticking("a", 1);
    let events = Arc::clone(&a.events);
    let h = Harness::start(vec![a]);
    h.advance(1, 600_000);
    h.frame();
    h.handle.broadcast(RuntimeEvent::DeviceChange);
    h.handle.broadcast(RuntimeEvent::DeviceChange);
    seconds(&h, 1);
    assert_eq!(device_changes(&events), 2);
    h.stop();
}

#[test]
fn a_burst_is_due_after_its_settle_time_or_its_longest_wait() {
    let frequency = 10_000_000;
    let at_us = |us: u64| QpcInstant(us * 10);
    let settle = (2_000_000, 10_000_000);
    let burst = DeviceBurst {
        first: at_us(1_000_000),
        last: at_us(4_000_000),
    };
    assert_eq!(
        burst.left_us(at_us(5_000_000), frequency, settle),
        1_000_000
    );
    assert_eq!(burst.left_us(at_us(6_000_000), frequency, settle), 0);
    let long = DeviceBurst {
        first: at_us(1_000_000),
        last: at_us(10_500_000),
    };
    assert_eq!(
        long.left_us(at_us(10_600_000), frequency, settle),
        400_000,
        "10 s after its first, not 2 s after its last"
    );
}

#[test]
fn a_settled_burst_wakes_the_sleeping_supervisor_of_a_real_clock() {
    // A minute of idle wait and of limits: only the burst's own deadline hands the event over.
    let config = RuntimeConfig {
        device_settle_us: 300_000,
        ..asleep_for_a_minute()
    };
    let r = start_real(vec![hourly("h")], config);
    let_the_supervisor_sleep();
    let events = r.handle.events();
    events.send(RuntimeEvent::DeviceChange);
    let handed_over = soon(|| lock(&events.log.events).contains(&RuntimeEvent::DeviceChange));
    assert!(handed_over, "queued 300 ms after the notification");
    r.handle.stop().expect("stop");
}
