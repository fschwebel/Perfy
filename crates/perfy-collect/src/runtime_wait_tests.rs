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
