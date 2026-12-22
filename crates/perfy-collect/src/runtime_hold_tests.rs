//! The user's hold of the collector runtime (#88 "stop recording", docs/design/sensors.md §14): while held no
//! provider is called and no frame reaches the sink, without a timeout; the Release gives every provider a
//! `Resume`, so its deltas restart; a hold and the system's sleep combine in any order (`Gate`). The faults
//! around a hold (a hung or panicking provider) are in the fault battery, `runtime_fault_tests.rs`.

use super::*;
use crate::provider::RuntimeEvent::{Hold, Release, Resume, Suspend};

/// The ticks (whole seconds after T0) of the frames in the sink's trace.
fn frame_ticks(stopped: &Stopped<ChannelSink>) -> Vec<i64> {
    stopped
        .sink
        .trace
        .iter()
        .filter_map(|t| t.strip_prefix("frame "))
        .filter_map(|t| t.strip_suffix(".0"))
        .filter_map(|t| t.parse().ok())
        .collect()
}

/// A provider writing the tick's second (as [`ticking`]) that counts its `sample()` calls.
fn counted(source: &'static str) -> (Script, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let p = script(
        source,
        1,
        Box::new(move |ctx, out| {
            counter.fetch_add(1, Ordering::SeqCst);
            out.put(0, (ctx.tick.micros() - T0) as f64 / S as f64);
            Ok(())
        }),
    );
    (p, calls)
}

/// Runs `seconds` ticks of 1 s, one at a time, with one lane, and returns once the lane has handled the last
/// one: an event sent next is read at the following tick (the `ManualTicker` lanes read the event log when
/// they wake for a tick).
fn run_seconds(h: &Harness, seconds: i64) {
    for _ in 0..seconds {
        h.advance(1, S);
    }
    assert!(h.ticker.wait_for_idle(1, WAIT), "the lane handled its tick");
}

#[test]
fn while_held_no_provider_is_called_and_no_frame_reaches_the_sink() {
    let (a, calls) = counted("a");
    let a_events = Arc::clone(&a.events);
    let h = Harness::start(vec![a]);
    h.advance(1, 600_000);
    assert_eq!(h.frame().tick, at(S));
    let events = h.handle.events();
    assert!(events.send_and_wait(Hold, WAIT), "acknowledged");
    let held_flag = h.handle.is_held();
    run_seconds(&h, 10);
    // A configuration change waits for the Release; a second Hold changes nothing; an hour passes.
    assert!(events.send_and_wait(RuntimeEvent::ConfigChanged, WAIT));
    assert!(events.send_and_wait(Hold, WAIT));
    h.advance(1, 3_590 * S);
    assert!(h.ticker.wait_for_idle(1, WAIT), "the lane saw the hour");
    let while_held = (
        calls.load(Ordering::SeqCst),
        lock(&a_events).clone(),
        h.frames.try_recv().is_ok(),
    );
    assert!(events.send_and_wait(Release, WAIT));
    assert!(events.send_and_wait(Release, WAIT), "a second Release");
    h.advance(1, S);
    assert_eq!(h.frame().tick, at(3_602 * S));
    let released_flag = h.handle.is_held();
    let stopped = h.stop();
    let s = stopped.stats;
    assert_eq!(
        (
            held_flag,
            while_held,
            released_flag,
            stopped.sink.trace,
            lock(&a_events).clone(),
            (s.holds, s.releases, s.held, s.skipped_ticks, s.held_frames)
        ),
        (
            true,
            (1, vec![], false),
            false,
            vec![
                "frame 1.0".to_owned(),
                "held 1.0".to_owned(),
                "flush".to_owned(),
                "released 3601.0 since 1.0".to_owned(),
                "frame 3602.0".to_owned(),
            ],
            vec![Resume, RuntimeEvent::ConfigChanged],
            (1, 1, false, 0, 0)
        ),
        "nothing called or recorded while held; after the Release: Resume, then the deferred change"
    );
}

/// Hold and Release around a Suspend and Resume, in every order: the lanes tick only while neither holds them,
/// and the providers get one `Resume` each time they start ticking again (never a `Suspend` while held).
#[test]
fn a_hold_and_a_sleep_combine_in_every_order() {
    type Case = ([RuntimeEvent; 4], [bool; 4], Vec<RuntimeEvent>);
    let cases: [Case; 6] = [
        (
            [Hold, Release, Suspend, Resume],
            [false, true, false, true],
            vec![Resume, Suspend, Resume],
        ),
        (
            [Hold, Suspend, Release, Resume],
            [false, false, false, true],
            vec![Resume],
        ),
        (
            [Hold, Suspend, Resume, Release],
            [false, false, false, true],
            vec![Resume],
        ),
        (
            [Suspend, Hold, Release, Resume],
            [false, false, false, true],
            vec![Suspend, Resume],
        ),
        (
            [Suspend, Hold, Resume, Release],
            [false, false, false, true],
            vec![Suspend, Resume],
        ),
        (
            [Suspend, Resume, Hold, Release],
            [false, true, false, true],
            vec![Suspend, Resume, Resume],
        ),
    ];
    let mut got = Vec::new();
    let mut want = Vec::new();
    for (order, running, delivered) in cases {
        let a = ticking("a", 1);
        let a_events = Arc::clone(&a.events);
        let h = Harness::start(vec![a]);
        h.advance(1, 600_000);
        assert!(h.ticker.wait_for_idle(1, WAIT));
        let events = h.handle.events();
        // Each event at a whole second, then 10 ticks: it takes effect at the next tick.
        for event in order {
            assert!(events.send_and_wait(event, WAIT));
            run_seconds(&h, 10);
        }
        let stopped = h.stop();
        got.push((order, frame_ticks(&stopped), lock(&a_events).clone()));
        let mut ticks = vec![1];
        for (k, on) in (0..).zip(running) {
            if on {
                ticks.extend(2 + 10 * k..12 + 10 * k);
            }
        }
        want.push((order, ticks, delivered));
    }
    assert_eq!(got, want);
}

/// The suspend timeout (an assumed Resume) does not end a hold: a hold has no timeout.
#[test]
fn a_hold_outlasts_the_assumed_resume_of_a_sleep() {
    let a = ticking("a", 1);
    let a_events = Arc::clone(&a.events);
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let config = RuntimeConfig {
        suspend_timeout_us: 5 * S,
        ..RuntimeConfig::default()
    };
    let h = Harness::start_config(vec![a], ticker, config);
    h.advance(1, 600_000);
    assert_eq!(h.frame().tick, at(S));
    let events = h.handle.events();
    assert!(events.send_and_wait(Suspend, WAIT));
    assert!(events.send_and_wait(Hold, WAIT));
    for _ in 0..20 {
        h.advance(1, S);
        // A handled event: the supervisor has counted this second of awake time.
        assert!(events.send_and_wait(RuntimeEvent::ConfigChanged, WAIT));
    }
    assert!(h.ticker.wait_for_idle(1, WAIT));
    let assumed = h.handle.stats().assumed_resumes;
    assert!(events.send_and_wait(Release, WAIT));
    h.advance(1, S);
    assert_eq!(h.frame().tick, at(22 * S));
    let stopped = h.stop();
    assert_eq!(
        (assumed, frame_ticks(&stopped), lock(&a_events).clone()),
        (1, vec![1, 22], vec![Resume, RuntimeEvent::ConfigChanged]),
        "the assumed Resume came while held; the lanes waited for the Release"
    );
}

#[test]
fn a_runtime_started_held_polls_no_provider_until_the_release() {
    let (a, calls) = counted("a");
    let a_events = Arc::clone(&a.events);
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_options(
        vec![Box::new(a)],
        ticker,
        RuntimeConfig::default(),
        false,
        RuntimeOptions { held: true },
    );
    let held_flag = h.handle.is_held();
    h.advance(1, 600_000);
    run_seconds(&h, 10);
    assert!(h.ticker.wait_for_idle(1, WAIT));
    let calls_held = calls.load(Ordering::SeqCst);
    assert!(h.handle.events().send_and_wait(Release, WAIT));
    h.advance(1, S);
    assert_eq!(h.frame().tick, at(12 * S));
    let stopped = h.stop();
    assert_eq!(
        (
            held_flag,
            calls_held,
            stopped.sink.trace,
            lock(&a_events).clone(),
            (stopped.stats.holds, stopped.stats.releases)
        ),
        (
            true,
            0,
            vec![
                "held 0.4".to_owned(),
                "released 11.0 since 0.4".to_owned(),
                "frame 12.0".to_owned()
            ],
            vec![Resume],
            (1, 1)
        )
    );
}

/// A Hold acknowledged while a provider is in its call stops the rest of that tick: the next provider of the
/// lane is not called, and the tick's frame (one provider short) is dropped, not recorded.
#[test]
fn a_hold_during_a_tick_stops_the_rest_of_the_tick() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release, release_rx) = mpsc::channel::<()>();
    let a = script(
        "a",
        1,
        Box::new(move |ctx, out| {
            if ctx.tick == at(S) {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            }
            out.put(0, 1.0);
            Ok(())
        }),
    );
    let (b, calls) = counted("b");
    let h = Harness::start(vec![a, b]);
    h.advance(1, 600_000);
    entered.recv_timeout(WAIT).expect("a is in its call");
    let events = h.handle.events();
    assert!(events.send_and_wait(Hold, WAIT));
    drop(release);
    assert!(h.ticker.wait_for_idle(1, WAIT), "the lane left tick 1");
    let b_calls_held = calls.load(Ordering::SeqCst);
    // One period after tick 1, its frame closes without b, while held.
    h.advance(1, S);
    let start = Instant::now();
    while h.handle.stats().held_frames == 0 {
        assert!(start.elapsed() < WAIT, "tick 1's frame was not closed");
        std::thread::sleep(Duration::from_millis(2));
    }
    // BC-3462: the supervisor closes that frame by the clock, whether or not the lane has woken for tick 2; a lane
    // that wakes after the Release reads the Hold and the Release together and samples tick 2.
    assert!(
        h.ticker.wait_for_idle(1, WAIT),
        "the lane read the Hold at 2 s"
    );
    assert!(events.send_and_wait(Release, WAIT));
    h.advance(1, S);
    let f = h.frame();
    let stopped = h.stop();
    assert_eq!(
        (
            b_calls_held,
            (f.tick, ids(&f)),
            stopped.stats.held_frames,
            calls.load(Ordering::SeqCst)
        ),
        (0, (at(3 * S), vec![1, 2]), 1, 1)
    );
}

/// A provider of one counter delta: the counter runs at 10 per second, and the first sample after `Resume`
/// writes nothing (RESET), as the native delta providers do.
struct Delta {
    last: Option<i64>,
}

impl Provider for Delta {
    fn source(&self) -> &str {
        "d"
    }
    fn describe(&self) -> Vec<SeriesDesc> {
        vec![desc("m.delta", "fake")]
    }
    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }
    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let counter = (ctx.tick.micros() - T0) / S * 10;
        if let Some(last) = self.last {
            out.put(0, (counter - last) as f64);
        }
        self.last = Some(counter);
        Ok(())
    }
    fn on_event(&mut self, event: &RuntimeEvent) {
        if *event == Resume {
            self.last = None;
        }
    }
}

/// After an hour held, the first delta is not the counter's increase over the hour (36 010): the provider got
/// `Resume` and restarts its delta.
#[test]
fn after_a_release_counter_deltas_restart_without_a_spike() {
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(
        vec![Box::new(Delta { last: None }), Box::new(ticking("b", 1))],
        ticker,
        RuntimeConfig::default(),
        false,
    );
    let delta = |f: GroupFrame| {
        f.samples
            .iter()
            .find(|(id, _)| *id == SeriesId(1))
            .and_then(|(_, s)| s.value)
    };
    let mut values = Vec::new();
    h.advance(1, 600_000);
    values.push(delta(h.frame()));
    h.advance(1, S);
    values.push(delta(h.frame()));
    let events = h.handle.events();
    assert!(events.send_and_wait(Hold, WAIT));
    h.advance(1, 3_600 * S);
    assert!(h.ticker.wait_for_idle(1, WAIT));
    assert!(events.send_and_wait(Release, WAIT));
    h.advance(1, S);
    values.push(delta(h.frame()));
    h.advance(1, S);
    values.push(delta(h.frame()));
    h.stop();
    assert_eq!(values, [None, Some(10.0), None, Some(10.0)]);
}

/// A slow provider's call in progress at the Hold returns while held: its frame (a tick of its own group that
/// had nothing pending at the Hold) is dropped, not recorded.
#[test]
fn a_frame_of_a_call_in_progress_at_the_hold_is_dropped() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release, release_rx) = mpsc::channel::<()>();
    let mut b = script(
        "b",
        1,
        Box::new(move |_, out| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            out.put(0, 1.0);
            Ok(())
        }),
    );
    b.cadence = Cadence {
        period_us: 10 * S,
        lane: Lane::Slow,
    };
    let h = Harness::start(vec![ticking("a", 1), b]);
    h.advance(2, 600_000);
    for _ in 0..8 {
        h.advance(2, S);
    }
    h.advance(2, S);
    entered
        .recv_timeout(WAIT)
        .expect("b is in its call of 10 s");
    assert_eq!(h.frame().tick, at(S));
    while h.frame().tick != at(10 * S) {}
    let events = h.handle.events();
    assert!(events.send_and_wait(Hold, WAIT));
    drop(release);
    let start = Instant::now();
    while h.handle.stats().held_frames == 0 {
        assert!(start.elapsed() < WAIT, "b's frame was not closed");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(events.send_and_wait(Release, WAIT));
    h.advance(2, S);
    assert_eq!(h.frame().tick, at(11 * S));
    let stopped = h.stop();
    let after_hold: Vec<String> = stopped
        .sink
        .trace
        .iter()
        .skip_while(|t| !t.starts_with("held"))
        .cloned()
        .collect();
    assert_eq!(
        (after_hold, stopped.stats.held_frames),
        (
            vec![
                "held 10.0".to_owned(),
                "flush".to_owned(),
                "released 10.0 since 10.0".to_owned(),
                "frame 11.0".to_owned()
            ],
            1
        )
    );
}
