//! The fault battery of the collector runtime (docs/dev/testing.md, "Fault battery"; AGENTS.md §15): one
//! [`FaultProvider`] next to a healthy provider; for each fault, the healthy provider writes a value on every
//! tick, the faulty source shows the expected status and reason, and the runtime restarts it where designed.

use super::*;
use crate::fault::{Fault, FaultControl, FaultProvider};
use perfy_model::frame::{Sample, SampleFlags};

/// Runs a healthy `a` (series 1) and the faulty `f` (series 2 and 3) on the fast lane with `fault` set from
/// the start, for `ticks` seconds; returns every frame and the stopped runtime.
fn battery(fault: Fault, ticks: i64) -> (Vec<GroupFrame>, Stopped<ChannelSink>, FaultControl) {
    battery_config(fault, ticks, RuntimeConfig::default())
}

fn battery_config(
    fault: Fault,
    ticks: i64,
    config: RuntimeConfig,
) -> (Vec<GroupFrame>, Stopped<ChannelSink>, FaultControl) {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, fault);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, config, false);
    let mut frames = Vec::new();
    h.advance(1, 600_000);
    frames.push(h.frame());
    for _ in 1..ticks {
        h.advance(1, S);
        frames.push(h.frame());
    }
    (frames, h.stop(), control)
}

/// The status of provider `index` once the supervisor has published it: it publishes the statuses after handing
/// the frames to the sink, so a test that just received a frame waits for the status that is not `Ok` (the
/// clock does not move meanwhile, so nothing else changes it). The wait ends at that status, within [`WAIT`] like
/// the harness's other waits (BC-2910).
fn published_status(h: &Harness, index: usize) -> SourceStatus {
    let start = Instant::now();
    loop {
        let status = h
            .handle
            .statuses()
            .get(index)
            .map_or(SourceStatus::Ok, |s| s.status.clone());
        if !status.is_ok() || start.elapsed() > WAIT {
            return status;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The healthy provider's value in every frame, one frame per second from 1 s.
fn healthy_every_tick(frames: &[GroupFrame]) -> bool {
    frames.iter().zip(1..).all(|(f, second)| {
        f.tick == at(second * S)
            && f.samples.first()
                == Some(&(
                    SeriesId(1),
                    Sample {
                        value: Some(second as f64),
                        flags: SampleFlags::NONE,
                    },
                ))
    })
}

/// The samples of the faulty provider's first series, frame by frame.
fn faulty(frames: &[GroupFrame]) -> Vec<Option<Sample>> {
    frames
        .iter()
        .map(|f| {
            f.samples
                .iter()
                .find(|(id, _)| *id == SeriesId(2))
                .map(|(_, s)| *s)
        })
        .collect()
}

#[test]
fn a_provider_that_panics_once_is_restarted_after_the_backoff_and_samples_again() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Panic);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let config = RuntimeConfig {
        restart_backoff_us: 2 * S,
        ..RuntimeConfig::default()
    };
    let h = Harness::start_boxed(providers, ticker, config, false);
    h.advance(1, 600_000);
    let first = h.frame();
    control.set(Fault::None);
    h.advance(1, S);
    let waiting = h.frame();
    let status = published_status(&h, 1);
    h.advance(1, S);
    let restarted = h.frame();
    let stopped = h.stop();
    assert_eq!(
        (
            faulty(&[first, waiting]),
            status,
            faulty(&[restarted]),
            control.calls(),
            stopped.statuses[1].status.clone(),
        ),
        (
            vec![
                Some(Sample {
                    value: None,
                    flags: SampleFlags::SOURCE_ERROR
                });
                2
            ],
            SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: "panicked in sample: injected fault: sample; restart 1 of 5 in 2000 ms"
                    .into()
            },
            vec![Some(Sample {
                value: Some((T0 / S + 3) as f64),
                flags: SampleFlags::NONE
            })],
            2,
            SourceStatus::Ok,
        ),
        "SOURCE_ERROR while waiting (not called), then values again after the 2 s backoff"
    );
}

#[test]
fn a_provider_that_keeps_panicking_is_restarted_with_a_doubling_backoff_then_slowly() {
    let (frames, stopped, control) = battery(Fault::Panic, 40);
    assert!(healthy_every_tick(&frames), "a wrote every tick");
    // Calls at 1 s, then after 1, 2, 4, 8 and 16 s: 2, 4, 8, 16 and 32 s; after the sixth panic the next call
    // waits `panic_forget_us` (10 min, BC-682).
    assert_eq!(
        (control.calls(), stopped.statuses[1].status.clone()),
        (
            6,
            SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: "panicked in sample: injected fault: sample; 5 restarts used up, tried again in 600 s"
                    .into()
            }
        )
    );
}

#[test]
fn a_panic_long_after_the_previous_one_starts_the_restart_count_again() {
    let config = RuntimeConfig {
        max_provider_restarts: 1,
        panic_forget_us: 5 * S,
        ..RuntimeConfig::default()
    };
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Panic);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, config, false);
    h.advance(1, 600_000);
    h.frame();
    control.set(Fault::None);
    for _ in 0..7 {
        h.advance(1, S);
        h.frame();
    }
    // 7 s after the first panic: this one counts as the first again, so the provider is restarted.
    control.set(Fault::Panic);
    h.advance(1, S);
    h.frame();
    let stopped = h.stop();
    assert_eq!(
        stopped.statuses[1].status,
        SourceStatus::Unavailable {
            reason: ReasonCode::Panicked,
            detail: "panicked in sample: injected fault: sample; restart 1 of 1 in 1000 ms".into()
        }
    );
}

#[test]
fn a_panic_in_on_event_restarts_the_provider_and_the_others_keep_sampling() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::PanicInEvent);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    let mut frames = Vec::new();
    h.advance(1, 600_000);
    frames.push(h.frame());
    h.handle.broadcast(RuntimeEvent::DeviceChange);
    h.advance(1, S);
    frames.push(h.frame());
    control.set(Fault::None);
    h.advance(1, S);
    frames.push(h.frame());
    let stopped = h.stop();
    assert!(healthy_every_tick(&frames));
    assert_eq!(
        (
            faulty(&frames)[1],
            faulty(&frames)[2],
            stopped.statuses[1].status.clone()
        ),
        (
            Some(Sample {
                value: None,
                flags: SampleFlags::SOURCE_ERROR
            }),
            Some(Sample {
                value: Some((T0 / S + 3) as f64),
                flags: SampleFlags::NONE
            }),
            SourceStatus::Ok
        ),
        "the tick after the panic reports SOURCE_ERROR; after the 1 s backoff the provider samples again"
    );
}

#[test]
fn a_panic_in_describe_restarts_the_provider_and_the_others_keep_sampling() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::None);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    let mut frames = Vec::new();
    h.advance(1, 600_000);
    frames.push(h.frame());
    control.set(Fault::PanicInDescribe);
    h.advance(1, S);
    frames.push(h.frame());
    let status = published_status(&h, 1);
    control.set(Fault::None);
    h.advance(1, S);
    frames.push(h.frame());
    let stopped = h.stop();
    assert!(healthy_every_tick(&frames));
    assert_eq!(
        (
            status,
            faulty(&frames)[2],
            stopped.statuses[1].status.clone()
        ),
        (
            SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail: "panicked in describe: injected fault: describe; restart 1 of 5 in 1000 ms"
                    .into()
            },
            Some(Sample {
                value: Some((T0 / S + 3) as f64),
                flags: SampleFlags::NONE
            }),
            SourceStatus::Ok
        )
    );
}

#[test]
fn a_hung_sample_is_abandoned_and_the_others_keep_sampling() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Hang);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    assert!(control.wait_hanging(WAIT), "the call hangs");
    h.ticker.advance_micros(2_100_000);
    h.wait_for_log("fast lane abandoned", 1);
    let first = h.frame();
    h.ticker.advance_micros(S);
    h.advance(1, 900_000);
    let after = h.frame();
    control.release();
    let stopped = h.stop();
    assert_eq!(
        (
            ids(&first),
            (after.tick, ids(&after)),
            stopped.statuses[1].status.clone()
        ),
        (
            vec![1],
            (at(5 * S), vec![1]),
            SourceStatus::Unavailable {
                reason: ReasonCode::Hung,
                detail: "sample() did not return within 2000 ms".into()
            }
        )
    );
}

#[test]
fn a_hang_in_describe_is_seen_by_the_watchdog() {
    /// Blocks in `describe()` while `hang` is set, after setting `entered`.
    struct HangsInDescribe {
        hang: Arc<std::sync::atomic::AtomicBool>,
        entered: Arc<std::sync::atomic::AtomicBool>,
    }
    impl Provider for HangsInDescribe {
        fn source(&self) -> &str {
            "f"
        }
        fn describe(&self) -> Vec<SeriesDesc> {
            while self.hang.load(Ordering::SeqCst) {
                self.entered.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(2));
            }
            crate::fault::gauge("f", "fault.m0").into_iter().collect()
        }
        fn cadence(&self) -> Cadence {
            Cadence::FAST_1S
        }
        fn sample(&mut self, _: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
            out.put(0, 1.0);
            Ok(())
        }
    }
    let hang = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f = HangsInDescribe {
        hang: Arc::clone(&hang),
        entered: Arc::clone(&entered),
    };
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    h.frame();
    hang.store(true, Ordering::SeqCst);
    h.handle.broadcast(RuntimeEvent::DeviceChange);
    h.advance(1, S);
    let start = Instant::now();
    while !entered.load(Ordering::SeqCst) {
        assert!(start.elapsed() < WAIT, "describe() was not called");
        std::thread::sleep(Duration::from_millis(2));
    }
    h.ticker.advance_micros(10_100_000);
    h.wait_for_log("fast lane abandoned", 1);
    hang.store(false, Ordering::SeqCst);
    let stopped = h.stop();
    assert_eq!(
        stopped.statuses[1].status,
        SourceStatus::Unavailable {
            reason: ReasonCode::Hung,
            detail: "describe() did not return within 10000 ms".into()
        }
    );
}

#[test]
fn garbage_values_become_invalid_samples_or_are_dropped_and_the_others_keep_sampling() {
    let (frames, stopped, _) = battery(Fault::Garbage, 8);
    assert!(healthy_every_tick(&frames));
    let all_kept_finite = frames.iter().all(|f| {
        f.samples
            .iter()
            .filter(|(id, _)| id.0 > 1)
            .all(|(_, s)| s.value.is_none_or(f64::is_finite))
    });
    let non_finite_flagged = faulty(&frames)
        .iter()
        .flatten()
        .filter(|s| s.value.is_none())
        .all(|s| s.flags.contains(SampleFlags::IMPLAUSIBLE));
    assert_eq!(
        (
            all_kept_finite,
            non_finite_flagged,
            stopped.statuses[1].status.is_ok(),
            stopped.statuses[1].invalid_entries,
        ),
        (true, true, true, 16),
        "two out-of-range indexes per tick are counted; duplicates are dropped"
    );
}

#[test]
fn each_error_reason_gives_its_status_and_the_others_keep_sampling() {
    for &reason in ReasonCode::all() {
        let detail = String::from("injected");
        let cases = [
            (
                ProviderError::Transient(detail.clone()),
                SourceStatus::Degraded {
                    reason: ReasonCode::Transient,
                    detail: detail.clone(),
                },
                3,
            ),
            (
                ProviderError::Absent {
                    reason,
                    detail: detail.clone(),
                },
                SourceStatus::Unavailable {
                    reason,
                    detail: detail.clone(),
                },
                3,
            ),
            (
                ProviderError::Unavailable {
                    reason,
                    detail: detail.clone(),
                },
                SourceStatus::Unavailable {
                    reason,
                    detail: detail.clone(),
                },
                1,
            ),
        ];
        for (error, status, calls) in cases {
            let (frames, stopped, control) = battery(Fault::Error(error.clone()), 3);
            assert!(healthy_every_tick(&frames), "{error:?}");
            assert_eq!(
                (stopped.statuses[1].status.clone(), control.calls()),
                (status, calls),
                "{error:?}"
            );
        }
    }
}

#[test]
fn a_flapping_provider_follows_its_state_and_the_others_keep_sampling() {
    let (frames, stopped, control) = battery(Fault::Flap, 9);
    assert!(healthy_every_tick(&frames));
    let values: Vec<bool> = faulty(&frames)
        .iter()
        .map(|s| s.is_some_and(|s| s.value.is_some()))
        .collect();
    assert_eq!(
        (values, control.calls(), stopped.statuses[1].status.reason()),
        (
            vec![false, false, true, false, false, true, false, false, true],
            9,
            None
        ),
        "a value every third call; the last call returned values (status Ok)"
    );
}

#[test]
fn description_churn_reuses_the_series_ids_and_the_others_keep_sampling() {
    let (frames, stopped, _) = battery(Fault::Churn, 6);
    assert!(healthy_every_tick(&frames));
    let ids: std::collections::BTreeSet<u32> = frames
        .iter()
        .flat_map(|f| f.samples.iter().map(|(id, _)| id.0))
        .filter(|id| *id > 1)
        .collect();
    assert_eq!(
        (
            ids.len(),
            stopped.stats.redescribed,
            stopped.statuses[1].status.clone()
        ),
        (4, 6, SourceStatus::Ok),
        "two sets of two series: switching back reuses the ids"
    );
}

/// A sink that panics on every frame of one tick (for example the classifier's mapper in the host's sink).
#[test]
fn a_sink_that_panics_is_contained_and_the_sampling_goes_on() {
    struct Panicky(ChannelSink, i64);
    impl FrameSink for Panicky {
        #[allow(clippy::panic)]
        fn frame(&mut self, frame: GroupFrame) -> Result<(), SinkError> {
            self.1 += 1;
            if self.1 == 2 {
                panic!("sink bug");
            }
            self.0.frame(frame)
        }
        fn log(&mut self, line: &str) {
            self.0.log(line);
        }
    }
    let mut registrar = crate::register::tests::MemRegistrar::default();
    let registration = register(vec![Box::new(ticking("a", 1))], &mut registrar).expect("register");
    let (tx, rx) = mpsc::channel();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let sink = Panicky(
        ChannelSink {
            frames: tx,
            logs: Arc::clone(&logs),
            trace: Vec::new(),
            registrar,
            refuse_registration: false,
        },
        0,
    );
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let handle = start(
        registration,
        clock,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        sink,
        RuntimeConfig::default(),
    )
    .expect("start");
    let mut ticks = Vec::new();
    assert!(ticker.wait_for_idle(1, WAIT));
    ticker.advance_micros(600_000);
    for _ in 0..3 {
        assert!(ticker.wait_for_idle(1, WAIT));
        ticker.advance_micros(S);
    }
    for _ in 0..3 {
        ticks.push(rx.recv_timeout(WAIT).expect("a frame").tick);
    }
    let stopped = handle.stop().expect("stop");
    assert_eq!(
        (ticks, stopped.stats.sink_panics, stopped.stats.sink_errors),
        (vec![at(S), at(3 * S), at(4 * S)], 1, 1),
        "the frame of 2 s is lost, the others are delivered"
    );
    assert!(
        lock(&logs)
            .iter()
            .any(|l| l.contains("the frame sink panicked in frame: sink bug")),
        "{:?}",
        lock(&logs)
    );
}

/// R28-F03: `on_event()` (a device change re-enumerating slow disks) gets the event limit, not the fast lane's
/// 2 s: a 3 s call is not a hang, and the other providers resume after it.
#[test]
fn a_slow_on_event_under_the_event_limit_is_not_a_hang() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::None);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    h.frame();
    control.set(Fault::HangInEvent);
    h.handle.broadcast(RuntimeEvent::DeviceChange);
    h.advance(1, S);
    assert!(control.wait_hanging(WAIT), "on_event() was called");
    h.ticker.advance_micros(3_100_000);
    // The supervisor checks every 20 ms; give it time to (wrongly) give the call up.
    std::thread::sleep(Duration::from_millis(300));
    let abandoned_early = lock(&h.logs).iter().any(|l| l.contains("abandoned"));
    control.set(Fault::None);
    h.advance(1, S);
    // FLAKY-LOAD (BC-2506): the frames of 2 s to 5 s are past their grace once the call returns, so each closes with
    // the reports that reached the supervisor before its next look (scheduling decides); the frame of 6 s, the first
    // tick after the call, is the one that shows both providers back.
    let after = loop {
        let f = h.frame();
        if f.tick >= at(6 * S) {
            break f;
        }
    };
    let stopped = h.stop();
    assert_eq!(
        (
            abandoned_early,
            stopped.stats.abandoned_threads,
            stopped.statuses[1].status.clone(),
            after.tick,
            ids(&after)
        ),
        (false, 0, SourceStatus::Ok, at(6 * S), vec![1, 2, 3])
    );
}

/// R28-F03: a provider marked Hung comes back once its call returns: its old thread exits (counted as
/// recovered, so it no longer counts towards the host's exit) and it samples again after the restart backoff.
#[test]
fn a_hung_provider_comes_back_once_its_call_returns() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Hang);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    assert!(control.wait_hanging(WAIT), "the call hangs");
    h.ticker.advance_micros(2_100_000);
    h.wait_for_log("fast lane abandoned", 1);
    control.set(Fault::None);
    h.wait_for_log("its hung call returned; restart in 1000 ms", 1);
    let mut back = None;
    for _ in 0..30 {
        h.ticker.advance_micros(S);
        if let Ok(frame) = h.frames.recv_timeout(Duration::from_secs(2)) {
            let value = frame
                .samples
                .iter()
                .find(|(id, _)| *id == SeriesId(2))
                .and_then(|(_, s)| s.value);
            if value.is_some() {
                back = Some(frame.tick);
                break;
            }
        }
    }
    let stopped = h.stop();
    assert_eq!(
        (
            back.is_some(),
            stopped.stats.abandoned_threads,
            stopped.stats.recovered_threads,
            stopped.stats.stuck_threads(),
            stopped.statuses[1].status.clone()
        ),
        (true, 1, 1, 0, SourceStatus::Ok)
    );
}

/// Steps the wall clock by `us` while both fast lanes wait (the healthy provider's, restarted without the hung one,
/// and the revived provider's own), wakes them and waits for the frame after the step.
fn step_both_lanes(h: &Harness, us: i64) {
    assert!(h.ticker.wait_for_idle(2, WAIT), "lanes not idle");
    h.ticker.clock().step_utc_micros(us);
    let after = h.ticker.clock().now_utc();
    h.ticker.advance_micros(0);
    while h.frame().tick.micros() + S <= after.micros() {}
}

/// Item 464: a wall-clock step is reported once while a revived provider samples on a fast lane of its own next to
/// the fast lane (both lanes detect it), and a second step of the same size within the hour is reported too.
#[test]
fn a_clock_step_seen_by_a_revived_lane_is_reported_once_and_a_second_one_too() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Hang);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    assert!(control.wait_hanging(WAIT), "the call hangs");
    h.ticker.advance_micros(2_100_000);
    h.wait_for_log("fast lane abandoned", 1);
    control.set(Fault::None);
    h.wait_for_log("its hung call returned; restart in 1000 ms", 1);
    let mut back = false;
    for _ in 0..30 {
        h.ticker.advance_micros(S);
        if let Ok(frame) = h.frames.recv_timeout(Duration::from_secs(2))
            && frame
                .samples
                .iter()
                .any(|(id, s)| *id == SeriesId(2) && s.value.is_some())
        {
            back = true;
            break;
        }
    }
    assert!(back, "the revived provider samples again");
    // The loop above advances the clock without waiting for the lanes, so a lane can read the wall clock before an
    // advance and QPC after it, and measure its next step 1 s off (61 s, in 2 of 10 runs). One reading of both lanes
    // on a still clock gives each a consistent pair before the step.
    assert!(h.ticker.wait_for_idle(2, WAIT), "lanes not idle");
    h.ticker.advance_micros(S);
    h.frame();
    step_both_lanes(&h, 60 * S);
    // Both lanes sample once more, so that each has seen the first step before the second.
    assert!(h.ticker.wait_for_idle(2, WAIT), "lanes not idle");
    h.ticker.advance_micros(S);
    h.frame();
    step_both_lanes(&h, 60 * S);
    let stopped = h.stop();
    let sizes: Vec<String> = steps(&stopped)
        .iter()
        .filter_map(|s| s.rsplit(' ').next().map(str::to_owned))
        .collect();
    assert_eq!(sizes, ["60000000", "60000000"], "{:?}", stopped.sink.trace);
    assert_eq!(stopped.stats.time_steps, 2);
}

/// R28-F05: a sink that panics on every frame is given up after `max_sink_panics` panics in a row: no frame is
/// offered to it any more (each is counted as a sink error), and the runtime says so for the host.
#[test]
fn a_sink_that_always_panics_is_given_up_after_the_threshold() {
    struct AlwaysPanics(Arc<std::sync::atomic::AtomicUsize>, Arc<Mutex<Vec<String>>>);
    impl FrameSink for AlwaysPanics {
        #[allow(clippy::panic)]
        fn frame(&mut self, _: GroupFrame) -> Result<(), SinkError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("sink bug");
        }
        fn log(&mut self, line: &str) {
            lock(&self.1).push(line.to_owned());
        }
    }
    let mut registrar = crate::register::tests::MemRegistrar::default();
    let registration = register(vec![Box::new(ticking("a", 1))], &mut registrar).expect("register");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let logs = Arc::new(Mutex::new(Vec::new()));
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let config = RuntimeConfig {
        max_sink_panics: 3,
        ..RuntimeConfig::default()
    };
    let handle = start(
        registration,
        clock,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        AlwaysPanics(Arc::clone(&calls), Arc::clone(&logs)),
        config,
    )
    .expect("start");
    assert!(ticker.wait_for_idle(1, WAIT));
    ticker.advance_micros(600_000);
    for _ in 0..5 {
        assert!(ticker.wait_for_idle(1, WAIT));
        ticker.advance_micros(S);
    }
    let start_wait = Instant::now();
    while !handle.sink_given_up() {
        assert!(start_wait.elapsed() < WAIT, "not given up");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(ticker.wait_for_idle(1, WAIT));
    ticker.advance_micros(S);
    let stopped = handle.stop().expect("stop");
    assert_eq!(
        (
            calls.load(Ordering::SeqCst),
            stopped.stats.sink_panics,
            stopped.stats.sink_given_up,
            stopped.stats.sink_errors >= 4,
        ),
        (3, 3, true, true),
        "three panics, then no frame offered"
    );
    assert!(
        lock(&logs)
            .iter()
            .any(|l| l.contains("panicked 3 times in a row")),
        "{:?}",
        lock(&logs)
    );
}

/// BC-682: a provider that keeps panicking uses up its restarts (1 s doubling), then is not given up but called
/// again once per `panic_forget_us`: here every 20 s after the sixth panic at 32 s, so at 52 s and 72 s.
#[test]
fn a_provider_that_keeps_panicking_is_tried_again_once_per_quiet_window_after_the_restarts() {
    let config = RuntimeConfig {
        panic_forget_us: 20 * S,
        ..RuntimeConfig::default()
    };
    let (frames, stopped, control) = battery_config(Fault::Panic, 80, config);
    assert!(healthy_every_tick(&frames), "a wrote every tick");
    assert_eq!(
        (control.calls(), stopped.statuses[1].status.clone()),
        (
            8,
            SourceStatus::Unavailable {
                reason: ReasonCode::Panicked,
                detail:
                    "panicked in sample: injected fault: sample; 5 restarts used up, tried again in 20 s"
                        .into()
            }
        )
    );
}

/// BC-682: once the cause is gone, the slow retry brings the provider back.
#[test]
fn a_provider_past_its_restarts_samples_again_once_the_fault_is_gone() {
    let config = RuntimeConfig {
        panic_forget_us: 20 * S,
        ..RuntimeConfig::default()
    };
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Panic);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, config, false);
    h.advance(1, 600_000);
    let mut frames = vec![h.frame()];
    for second in 2..=60 {
        if second == 40 {
            control.set(Fault::None);
        }
        h.advance(1, S);
        frames.push(h.frame());
    }
    let stopped = h.stop();
    // The sixth panic at 32 s uses up the restarts; the retry at 52 s finds the fault gone.
    assert_eq!(
        (
            faulty(&frames[53..])
                .iter()
                .all(|s| s.is_some_and(|s| s.value.is_some())),
            stopped.statuses[1].status.clone()
        ),
        (true, SourceStatus::Ok)
    );
}

/// BC-682: a sink given up after `max_sink_panics` panics in a row is offered one frame per `panic_forget_us`;
/// a frame it takes ends the give-up.
#[test]
fn a_given_up_sink_is_offered_a_frame_again_once_per_quiet_window() {
    struct PanicsThenWorks(Arc<std::sync::atomic::AtomicUsize>, Arc<Mutex<Vec<String>>>);
    impl FrameSink for PanicsThenWorks {
        #[allow(clippy::panic)]
        fn frame(&mut self, _: GroupFrame) -> Result<(), SinkError> {
            if self.0.fetch_add(1, Ordering::SeqCst) < 4 {
                panic!("sink bug");
            }
            Ok(())
        }
        fn log(&mut self, line: &str) {
            lock(&self.1).push(line.to_owned());
        }
    }
    let mut registrar = crate::register::tests::MemRegistrar::default();
    let registration = register(vec![Box::new(ticking("a", 1))], &mut registrar).expect("register");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let logs = Arc::new(Mutex::new(Vec::new()));
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let config = RuntimeConfig {
        max_sink_panics: 3,
        panic_forget_us: 5 * S,
        ..RuntimeConfig::default()
    };
    let handle = start(
        registration,
        clock,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        PanicsThenWorks(Arc::clone(&calls), Arc::clone(&logs)),
        config,
    )
    .expect("start");
    // Every frame handled is either offered (a call) or dropped while given up (a sink error that is no panic).
    let handled = |handle: &RuntimeHandle<PanicsThenWorks>| {
        let stats = handle.stats();
        (calls.load(Ordering::SeqCst) as u64)
            .saturating_add(stats.sink_errors)
            .saturating_sub(stats.sink_panics)
    };
    assert!(ticker.wait_for_idle(1, WAIT));
    ticker.advance_micros(600_000);
    // Frames of 1 s to 3 s panic (given up); 8 s is offered and panics (the fourth); 13 s is taken.
    for second in 1..=16 {
        let start_wait = Instant::now();
        while handled(&handle) < second {
            assert!(start_wait.elapsed() < WAIT, "frame {second} not handled");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(ticker.wait_for_idle(1, WAIT));
        ticker.advance_micros(S);
    }
    let start_wait = Instant::now();
    while handle.sink_given_up() || calls.load(Ordering::SeqCst) < 6 {
        assert!(
            start_wait.elapsed() < WAIT,
            "the sink was not taken back: {} calls, {:?}",
            calls.load(Ordering::SeqCst),
            lock(&logs)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let stopped = handle.stop().expect("stop");
    assert_eq!(
        (stopped.stats.sink_panics, stopped.stats.sink_given_up),
        (4, false),
        "{:?}",
        lock(&logs)
    );
    assert!(
        lock(&logs)
            .iter()
            .any(|l| l.contains("the frame sink takes frames again")),
        "{:?}",
        lock(&logs)
    );
}

/// BC-682: a hung provider whose call returns after its restarts are used up is restarted once per
/// `panic_forget_us` instead of never.
#[test]
fn a_hung_provider_past_its_restarts_is_tried_again_after_the_quiet_window() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Hang);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let config = RuntimeConfig {
        max_provider_restarts: 0,
        panic_forget_us: 4 * S,
        ..RuntimeConfig::default()
    };
    let h = Harness::start_boxed(providers, ticker, config, false);
    h.advance(1, 600_000);
    assert!(control.wait_hanging(WAIT), "the call hangs");
    h.ticker.advance_micros(2_100_000);
    h.wait_for_log("fast lane abandoned", 1);
    control.set(Fault::None);
    h.wait_for_log("its hung call returned; restart in 4000 ms", 1);
    h.stop();
}

/// SOAK-REVIEW-FIX L2 (BC-943): a provider that hangs past the watchdog and returns, revived again and again,
/// reuses the finished lane entry of its previous run: the supervisor's lane list stays bounded.
#[test]
fn a_provider_revived_many_times_keeps_the_lane_list_bounded() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Hang);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let config = RuntimeConfig {
        max_provider_restarts: 100,
        restart_backoff_max_us: S,
        ..RuntimeConfig::default()
    };
    let h = Harness::start_boxed(providers, ticker, config, false);
    h.advance(1, 600_000);
    const CYCLES: u32 = 6;
    let mut lanes = Vec::new();
    for cycle in 1..=CYCLES {
        // The clock moves only while a lane waits for it (BC-1003): a step of 2 s or more made while the healthy
        // provider's call is in progress, on a loaded machine, makes the watchdog judge it hung.
        let mut hanging = control.wait_hanging(Duration::from_millis(100));
        for _ in 0..40 {
            if hanging {
                break;
            }
            if h.ticker.wait_for_idle(1, Duration::from_millis(200)) {
                h.ticker.advance_micros(S / 2);
            }
            hanging = control.wait_hanging(Duration::from_millis(200));
        }
        assert!(hanging, "cycle {cycle}: the call hangs");
        if cycle > 1 {
            // The clock passed the restart of the healthy provider's lane while the hang was awaited.
            h.wait_for_log("fast lane restarted without the hung provider", 1);
            assert!(
                h.ticker.wait_for_idle(1, WAIT),
                "cycle {cycle}: the healthy lane is idle"
            );
        }
        h.ticker.advance_micros(2_100_000);
        let start = Instant::now();
        while h.handle.stats().abandoned_threads < cycle {
            assert!(start.elapsed() < WAIT, "cycle {cycle}: no watchdog");
            std::thread::sleep(Duration::from_millis(2));
        }
        control.set(Fault::None);
        // The revival's own line: the status-change line "f: unavailable: ... (its hung call returned; restart
        // 5 of 100 ...)" also contains the shorter text, and the status log is timing-dependent (BC-1003).
        h.wait_for_log("f: its hung call returned; restart in", cycle as usize);
        control.set(Fault::Hang);
        // The counters of the supervisor pass that revived it (published together).
        let start = Instant::now();
        let stats = loop {
            let stats = h.handle.stats();
            if stats.recovered_threads >= cycle {
                break stats;
            }
            assert!(start.elapsed() < WAIT, "cycle {cycle}: not published");
            std::thread::sleep(Duration::from_millis(2));
        };
        lanes.push(stats.lanes);
    }
    control.release();
    let stopped = h.stop();
    assert_eq!(
        (lanes, stopped.stats.recovered_threads),
        (vec![2; CYCLES as usize], CYCLES)
    );
}

/// BC-682: the fast lane abandoned after its restarts are used up is restarted once per `panic_forget_us`
/// (bounded by `max_abandoned_threads`), so the healthy provider samples again.
#[test]
fn the_fast_lane_past_its_restarts_is_restarted_after_the_quiet_window() {
    let (hung, entered, release) = hanging("h");
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let config = RuntimeConfig {
        max_fast_lane_restarts: 0,
        panic_forget_us: 3 * S,
        ..RuntimeConfig::default()
    };
    let h = Harness::start_config(vec![ticking("a", 1), hung], ticker, config);
    h.advance(1, 600_000);
    entered.recv_timeout(WAIT).expect("the hung call started");
    h.ticker.advance_micros(2_100_000);
    h.wait_for_log("fast lane abandoned; restart 1 in 3000 ms", 1);
    // Abandoned at 3.1 s; restarted at 6.1 s; the next tick is 7 s.
    h.ticker.advance_micros(3_000_000);
    h.advance(1, 900_000);
    let f = loop {
        let f = h.frame();
        if f.tick >= at(7 * S) {
            break f;
        }
    };
    release.send(()).expect("release");
    let stopped = h.stop();
    assert_eq!(
        (f.tick, ids(&f), stopped.statuses[0].status.clone()),
        (at(7 * S), vec![1], SourceStatus::Ok)
    );
}

// --- #88: faults around a hold ("stop recording"; the hold itself: `runtime_hold_tests.rs`) -------------------

/// A call that hangs across a Hold is abandoned by the watchdog as usual; the fast lane's restart and the hung
/// provider's revival happen while held but call nothing (no restart storm), and both sample again from the
/// first tick after the Release.
#[test]
fn a_provider_hung_at_the_hold_is_abandoned_and_comes_back_after_the_release() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Hang);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    assert!(control.wait_hanging(WAIT), "the call hangs");
    let events = h.handle.events();
    assert!(events.send_and_wait(RuntimeEvent::Hold, WAIT));
    let first = h.frame();
    h.ticker.advance_micros(2_100_000);
    h.wait_for_log("fast lane abandoned", 1);
    control.set(Fault::None);
    h.wait_for_log("its hung call returned; restart in 1000 ms", 1);
    // A minute held (from 4 s): both restarts fall due, nothing is called.
    h.advance(1, 900_000);
    for _ in 0..60 {
        h.advance(1, S);
    }
    h.wait_for_log("fast lane restarted without the hung provider", 1);
    assert!(h.ticker.wait_for_idle(2, WAIT), "both lanes wait");
    let held = (
        control.calls(),
        h.frames.try_recv().is_ok(),
        h.handle.stats().fast_lane_restarts,
    );
    assert!(events.send_and_wait(RuntimeEvent::Release, WAIT));
    h.advance(2, S);
    let back = group_one(&h);
    let stopped = h.stop();
    assert_eq!(
        (
            ids(&first),
            held,
            a_in_every_frame(std::slice::from_ref(&back)),
            faulty(std::slice::from_ref(&back)),
            (
                stopped.stats.recovered_threads,
                stopped.stats.stuck_threads()
            ),
            stopped.statuses[1].status.clone()
        ),
        (
            vec![1],
            (1, false, 1),
            true,
            vec![Some(Sample {
                value: Some((T0 / S + 65) as f64),
                flags: SampleFlags::NONE
            })],
            (1, 0),
            SourceStatus::Ok
        ),
        "tick 1 flushed at the Hold without f; nothing called or recorded while held; both back at once"
    );
}

/// A provider waiting for its panic restart is not called while held, however long the hold; after the
/// Release it restarts (`Resume`, `describe()`) and samples on the first tick.
#[test]
fn a_panicked_provider_is_not_restarted_while_held_and_samples_after_the_release() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::Panic);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    let first = h.frame();
    let events = h.handle.events();
    assert!(events.send_and_wait(RuntimeEvent::Hold, WAIT));
    for _ in 0..6 {
        h.advance(1, 600 * S);
    }
    assert!(h.ticker.wait_for_idle(1, WAIT));
    let held = (control.calls(), h.frames.try_recv().is_ok());
    control.set(Fault::None);
    assert!(events.send_and_wait(RuntimeEvent::Release, WAIT));
    h.advance(1, S);
    let back = h.frame();
    let stopped = h.stop();
    assert_eq!(
        (
            faulty(std::slice::from_ref(&first)),
            held,
            faulty(std::slice::from_ref(&back)),
            a_in_every_frame(&[back]),
            control.calls(),
            stopped.statuses[1].status.clone()
        ),
        (
            vec![Some(Sample {
                value: None,
                flags: SampleFlags::SOURCE_ERROR
            })],
            (1, false),
            vec![Some(Sample {
                value: Some((T0 / S + 3_602) as f64),
                flags: SampleFlags::NONE
            })],
            true,
            2,
            SourceStatus::Ok
        )
    );
}

/// The `Resume` a Release delivers panics in one provider: it waits for its restart backoff, and the other
/// provider samples from the first tick after the Release.
#[test]
fn a_panic_in_the_resume_of_a_release_is_contained_and_the_others_keep_sampling() {
    let (f, control) = FaultProvider::new("f", Cadence::FAST_1S, 2, Fault::None);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(1, 600_000);
    let mut frames = vec![h.frame()];
    let events = h.handle.events();
    assert!(events.send_and_wait(RuntimeEvent::Hold, WAIT));
    control.set(Fault::PanicInEvent);
    h.advance(1, 10 * S);
    assert!(h.ticker.wait_for_idle(1, WAIT), "the lane saw the Hold");
    assert!(events.send_and_wait(RuntimeEvent::Release, WAIT));
    h.advance(1, S);
    frames.push(h.frame());
    control.set(Fault::None);
    h.advance(1, S);
    frames.push(h.frame());
    let stopped = h.stop();
    let ticks: Vec<Timestamp> = frames.iter().map(|f| f.tick).collect();
    assert_eq!(
        (
            ticks,
            a_in_every_frame(&frames),
            faulty(&frames),
            stopped.statuses[1].status.clone()
        ),
        (
            vec![at(S), at(12 * S), at(13 * S)],
            true,
            vec![
                Some(Sample {
                    value: Some((T0 / S + 1) as f64),
                    flags: SampleFlags::NONE
                }),
                Some(Sample {
                    value: None,
                    flags: SampleFlags::SOURCE_ERROR
                }),
                Some(Sample {
                    value: Some((T0 / S + 13) as f64),
                    flags: SampleFlags::NONE
                }),
            ],
            SourceStatus::Ok
        )
    );
}

// --- LAP-03, LAP-04: the `power` and `battery` sources wrapped in the battery (testing.md section 18.3) --------

/// The first group-1 frame the sink receives (the 1 s group of `a`; the battery's 5 s frames are skipped).
fn group_one(h: &Harness) -> GroupFrame {
    loop {
        let f = h.frame();
        if f.group == GroupId(1) {
            return f;
        }
    }
}

/// Every frame carries `a`'s value of its own second (series 1): the healthy source sampled at every tick and the
/// frames kept being written (the store's input).
fn a_in_every_frame(frames: &[GroupFrame]) -> bool {
    !frames.is_empty()
        && frames.iter().all(|f| {
            f.samples.first()
                == Some(&(
                    SeriesId(1),
                    Sample {
                        value: Some(((f.tick.micros() - T0) / S) as f64),
                        flags: SampleFlags::NONE,
                    },
                ))
        })
}

/// A power manager whose answers never change: mode 2 (balanced), Energy saver off.
struct SteadyMode;

impl crate::providers::power_mode::ModeOs for SteadyMode {
    fn start(&mut self) -> Result<(), perfy_win::Error> {
        Ok(())
    }

    fn latest(&self) -> Option<i32> {
        Some(2)
    }

    fn saver(&mut self) -> Result<u8, perfy_win::Error> {
        Ok(0)
    }
}

fn power_source() -> Box<dyn Provider> {
    Box::new(crate::providers::power_mode::PowerMode::with_os(Box::new(SteadyMode)).expect("power"))
}

/// Runs the healthy `a` (fast lane, series 1) next to `inner` wrapped with `fault`, one tick per second for
/// `seconds` seconds; returns the group-1 frames and the stopped runtime. After the first tick only the fast lane
/// is waited for: the slow lane of a source that is Unavailable has nothing left to schedule.
fn wrapped(
    inner: Box<dyn Provider>,
    fault: Fault,
    seconds: i64,
) -> (Vec<GroupFrame>, Stopped<ChannelSink>) {
    let (f, control) = FaultProvider::wrap(inner, fault);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    let mut frames = Vec::new();
    h.advance(2, 600_000);
    frames.push(group_one(&h));
    for _ in 1..seconds {
        h.advance(1, S);
        frames.push(group_one(&h));
    }
    control.release();
    (frames, h.stop())
}

/// The faults of the battery that a source can show at its `sample()`.
fn sample_faults() -> Vec<Fault> {
    vec![
        Fault::Panic,
        Fault::Garbage,
        Fault::Flap,
        Fault::Error(ProviderError::Transient("injected".into())),
        Fault::Error(ProviderError::Absent {
            reason: ReasonCode::NotPresent,
            detail: "injected".into(),
        }),
        Fault::Error(ProviderError::Unavailable {
            reason: ReasonCode::NotSupported,
            detail: "injected".into(),
        }),
    ]
}

/// LAP-03: the `power` source (a slow lane of its own in group 1) that panics, writes garbage, flaps or fails
/// leaves the other source sampling at every tick, and its own status names the fault.
#[test]
fn a_faulty_power_source_leaves_the_other_sources_sampling() {
    for fault in sample_faults() {
        let (frames, stopped) = wrapped(power_source(), fault.clone(), 4);
        assert!(a_in_every_frame(&frames), "{fault:?}: {frames:?}");
        assert_eq!(stopped.statuses[1].source, "power", "{fault:?}");
    }
    let (frames, stopped) = wrapped(power_source(), Fault::None, 3);
    assert!(a_in_every_frame(&frames));
    assert_eq!(stopped.statuses[1].status, SourceStatus::Ok);
    assert!(
        frames.iter().all(|f| f
            .samples
            .iter()
            .any(|(id, s)| *id == SeriesId(2) && s.value == Some(2.0))),
        "the healthy power source writes its mode: {frames:?}"
    );
}

/// LAP-03: a `power` source that hangs (its registration stuck in the power service, at boot) is given up by its
/// lane's watchdog after 2 s; the other source writes every frame meanwhile and after.
#[test]
fn a_hung_power_source_is_given_up_and_the_other_sources_keep_sampling() {
    let (f, control) = FaultProvider::wrap(power_source(), Fault::Hang);
    let providers: Vec<Box<dyn Provider>> = vec![Box::new(ticking("a", 1)), Box::new(f)];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    h.advance(2, 600_000);
    assert!(control.wait_hanging(WAIT), "the call hangs");
    // N4-W2C-01 (BC-1003): the fast lane's call of `a` at 1 s may still be in progress when the power lane hangs; a
    // 2.1 s step under it would end that call 2.1 s after its tick (LATE). The step waits for the fast lane to wait
    // for its next tick; it is the only lane that can (the power lane is in its hung call).
    assert!(h.ticker.wait_for_idle(1, WAIT), "the fast lane is idle");
    h.ticker.advance_micros(2_100_000);
    let mut frames = vec![group_one(&h)];
    for _ in 0..3 {
        h.advance(1, S);
        frames.push(group_one(&h));
    }
    let status = published_status(&h, 1);
    control.release();
    h.stop();
    assert!(a_in_every_frame(&frames), "{frames:?}");
    assert_eq!(
        status,
        SourceStatus::Unavailable {
            reason: ReasonCode::Hung,
            detail: "sample() did not return within 2000 ms".into()
        }
    );
}

/// The two ends of a blocking static read: it says it started, then waits for the release.
type Block = (mpsc::Sender<()>, Arc<Mutex<mpsc::Receiver<()>>>);

/// A laptop's power manager and battery class whose answers never change (on battery at 80 %, one system battery);
/// with `block`, the static read waits on it (a stuck UPS or embedded-controller driver) after saying so.
struct SteadyBattery {
    block: Option<Block>,
}

impl crate::providers::battery::BatteryOs for SteadyBattery {
    fn status(&mut self) -> Result<perfy_win::power::SystemStatus, perfy_win::Error> {
        Ok(perfy_win::power::SystemStatus {
            ac_line: 0,
            battery_flag: 1,
            life_percent: 80,
            saver: 0,
        })
    }

    fn state(&mut self) -> Result<perfy_win::battery::BatteryState, perfy_win::Error> {
        Ok(perfy_win::battery::BatteryState {
            ac_on_line: false,
            present: true,
            charging: false,
            discharging: true,
            max_capacity: 50_000,
            remaining: 40_000,
            rate: 12_500,
            estimated_time: u32::MAX,
        })
    }

    #[allow(clippy::type_complexity)]
    fn statics(
        &mut self,
    ) -> Result<Vec<Result<Option<perfy_win::battery::Info>, perfy_win::Error>>, perfy_win::Error>
    {
        if let Some((entered, release)) = &self.block {
            let _ = entered.send(());
            let _ = lock(release).recv();
        }
        Ok(vec![Ok(Some(perfy_win::battery::Info {
            capabilities: 0x8000_0000,
            technology: 1,
            chemistry: *b"LION",
            designed: 56_000,
            full: 50_000,
            cycles: 312,
        }))])
    }
}

fn battery_source() -> Box<dyn Provider> {
    Box::new(crate::providers::battery::BatteryProvider::with_os(
        Box::new(SteadyBattery { block: None }),
    ))
}

/// LAP-04: the `battery` source (a slow lane of its own in the 5 s group) that panics, writes garbage, flaps or
/// fails leaves the other source's value in every 1 s frame.
#[test]
fn a_faulty_battery_source_leaves_the_other_sources_sampling() {
    for fault in sample_faults() {
        let (frames, stopped) = wrapped(battery_source(), fault.clone(), 7);
        assert!(a_in_every_frame(&frames), "{fault:?}: {frames:?}");
        assert_eq!(stopped.statuses[1].source, "battery", "{fault:?}");
    }
}

/// LAP-04, N4-WIN-09: a static battery read that blocks (the battery queries are synchronous, without a timeout)
/// hangs the battery's lane only: its watchdog gives the call up after 10 s, twice the 5 s period, with
/// `Unavailable{Hung}`; the other source writes its value every second meanwhile.
#[test]
fn a_battery_read_that_blocks_hangs_only_the_battery_source() {
    let (entered, started) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    let os = SteadyBattery {
        block: Some((entered, Arc::new(Mutex::new(blocked)))),
    };
    let providers: Vec<Box<dyn Provider>> = vec![
        Box::new(ticking("a", 1)),
        Box::new(crate::providers::battery::BatteryProvider::with_os(
            Box::new(os),
        )),
    ];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    let mut frames = Vec::new();
    h.advance(2, 600_000);
    frames.push(group_one(&h));
    for _ in 1..5 {
        h.advance(2, S);
        frames.push(group_one(&h));
    }
    started
        .recv_timeout(WAIT)
        .expect("the static read started at 5 s");
    for _ in 0..11 {
        h.advance(1, S);
        frames.push(group_one(&h));
    }
    let status = published_status(&h, 1);
    drop(release);
    h.stop();
    assert!(a_in_every_frame(&frames), "{frames:?}");
    assert_eq!(frames.len(), 16);
    assert_eq!(
        status,
        SourceStatus::Unavailable {
            reason: ReasonCode::Hung,
            detail: "sample() did not return within 10000 ms".into()
        }
    );
}

/// One ACPI thermal zone at 56.85 degrees C; the read blocks until released when `block` is set.
struct SteadyZones {
    block: Option<Block>,
}

impl crate::providers::thermal_zone::ZoneOs for SteadyZones {
    fn read(&mut self) -> Result<Vec<perfy_win::pdh::Sample>, perfy_win::Error> {
        if let Some((entered, release)) = &self.block {
            let _ = entered.send(());
            let _ = lock(release).recv();
        }
        Ok(vec![perfy_win::pdh::Sample {
            instance: "\\_TZ.THM0".to_owned(),
            value: 3300.0,
            status: 0,
        }])
    }
}

fn zone_source(block: Option<Block>) -> Box<dyn Provider> {
    Box::new(
        crate::providers::thermal_zone::ThermalZoneProvider::with_os(Box::new(SteadyZones {
            block,
        })),
    )
}

/// Item 241: the `pdh-tz` source (a slow lane of its own in the 5 s group) that panics, writes garbage, flaps or
/// fails leaves the other source's value in every 1 s frame.
#[test]
fn a_faulty_thermal_zone_source_leaves_the_other_sources_sampling() {
    for fault in sample_faults() {
        let (frames, stopped) = wrapped(zone_source(None), fault.clone(), 7);
        assert!(a_in_every_frame(&frames), "{fault:?}: {frames:?}");
        assert_eq!(stopped.statuses[1].source, "pdh-tz", "{fault:?}");
    }
}

/// Item 241: a zone read that blocks (an ACPI method that does not return) hangs the zone's lane only: its watchdog
/// gives the call up after 10 s, twice the 5 s period, with `Unavailable{Hung}`; the other source writes its value
/// every second meanwhile.
#[test]
fn a_thermal_zone_read_that_blocks_hangs_only_the_zone_source() {
    let (entered, started) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    let providers: Vec<Box<dyn Provider>> = vec![
        Box::new(ticking("a", 1)),
        zone_source(Some((entered, Arc::new(Mutex::new(blocked))))),
    ];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    let mut frames = Vec::new();
    h.advance(2, 600_000);
    frames.push(group_one(&h));
    for _ in 1..5 {
        h.advance(2, S);
        frames.push(group_one(&h));
    }
    started
        .recv_timeout(WAIT)
        .expect("the zone read started at 5 s");
    for _ in 0..11 {
        h.advance(1, S);
        frames.push(group_one(&h));
    }
    let status = published_status(&h, 1);
    drop(release);
    h.stop();
    assert!(a_in_every_frame(&frames), "{frames:?}");
    assert_eq!(frames.len(), 16);
    assert_eq!(
        status,
        SourceStatus::Unavailable {
            reason: ReasonCode::Hung,
            detail: "sample() did not return within 10000 ms".into()
        }
    );
}

/// A clone of the test's token that lingers `delay` when its lane thread drops it (a lane that takes a while to
/// end), so that a start which does not join its lanes is caught.
struct Held {
    _token: Arc<()>,
    delay: Duration,
}

impl Drop for Held {
    fn drop(&mut self) {
        std::thread::sleep(self.delay);
    }
}

/// A provider that holds `token` (a clone) for as long as it exists: `Arc::strong_count(&token) == 1` once no
/// lane thread and nothing else owns it any more.
fn holding(source: &'static str, lane: Lane, token: &Arc<()>) -> Box<dyn Provider> {
    holding_slowly(source, lane, token, Duration::ZERO)
}

fn holding_slowly(
    source: &'static str,
    lane: Lane,
    token: &Arc<()>,
    delay: Duration,
) -> Box<dyn Provider> {
    let held = Held {
        _token: Arc::clone(token),
        delay,
    };
    let mut p = ticking(source, 1);
    p.cadence = Cadence {
        period_us: if lane == Lane::Fast { S } else { 30 * S },
        lane,
    };
    let mut inner = std::mem::replace(&mut p.step, Box::new(|_, _| Ok(())));
    p.step = Box::new(move |ctx, out| {
        let _held = &held;
        inner(ctx, out)
    });
    Box::new(p)
}

/// Starts `providers` with the thread spawn of `fail_at` failing; returns the error (`None` when the start
/// succeeded) and the steps that were attempted.
fn start_failing(
    providers: Vec<Box<dyn Provider>>,
    fail_at: StartStep,
) -> (Option<std::io::Error>, Vec<StartStep>) {
    let mut registrar = MemRegistrar::default();
    let registration = register(providers, &mut registrar).expect("register");
    let (tx, _frames) = mpsc::channel();
    let sink = ChannelSink {
        frames: tx,
        logs: Arc::default(),
        trace: Vec::new(),
        registrar,
        refuse_registration: false,
    };
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let mut attempted = Vec::new();
    let result = start_inner(
        registration,
        clock as Arc<dyn Clock>,
        ticker as Arc<dyn Ticker>,
        sink,
        RuntimeConfig::default(),
        RuntimeOptions::default(),
        &mut |step| {
            attempted.push(step);
            if step == fail_at {
                Err(std::io::Error::other("no thread"))
            } else {
                Ok(())
            }
        },
    );
    (result.err(), attempted)
}

/// BC-2917: a start whose later step fails leaves nothing running. A lane thread owns its provider, so
/// `token` is released only when every lane thread has ended and been joined.
fn assert_nothing_left_running(token: Arc<()>) {
    assert_eq!(
        Arc::strong_count(&token),
        1,
        "a lane thread of the failed start is still running"
    );
}

#[test]
fn a_start_whose_slow_lane_fails_stops_the_fast_lane_already_started() {
    let token = Arc::new(());
    let providers = vec![
        holding("a", Lane::Fast, &token),
        holding("s", Lane::Slow, &token),
    ];
    let (error, attempted) = start_failing(providers, StartStep::Lane(1));
    assert_eq!(attempted, [StartStep::Lane(0), StartStep::Lane(1)]);
    assert_eq!(
        error.map(|e| e.to_string()),
        Some("no thread".to_owned()),
        "the spawn's error is reported"
    );
    assert_nothing_left_running(token);
}

#[test]
fn a_start_whose_last_slow_lane_fails_stops_every_lane_already_started() {
    let token = Arc::new(());
    let providers = vec![
        holding("a", Lane::Fast, &token),
        holding("s1", Lane::Slow, &token),
        holding("s2", Lane::Slow, &token),
    ];
    let (error, attempted) = start_failing(providers, StartStep::Lane(2));
    assert_eq!(
        attempted,
        [StartStep::Lane(0), StartStep::Lane(1), StartStep::Lane(2)]
    );
    assert!(error.is_some());
    assert_nothing_left_running(token);
}

#[test]
fn a_start_whose_supervisor_thread_fails_stops_and_joins_every_lane() {
    let token = Arc::new(());
    let delay = Duration::from_millis(150);
    let providers = vec![
        holding_slowly("a", Lane::Fast, &token, delay),
        holding_slowly("s", Lane::Slow, &token, delay),
    ];
    let (error, attempted) = start_failing(providers, StartStep::Supervisor);
    assert_eq!(
        attempted,
        [
            StartStep::Lane(0),
            StartStep::Lane(1),
            StartStep::Supervisor
        ]
    );
    assert!(error.is_some());
    assert_nothing_left_running(token);
}

#[test]
fn a_dropped_handle_stops_and_joins_the_lanes_and_the_supervisor() {
    let token = Arc::new(());
    let providers = vec![
        holding("a", Lane::Fast, &token),
        holding("s", Lane::Slow, &token),
    ];
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(clock));
    let h = Harness::start_boxed(providers, ticker, RuntimeConfig::default(), false);
    assert_eq!(Arc::strong_count(&token), 3, "both lanes own a provider");
    drop(h);
    assert_nothing_left_running(token);
}

/// A sink whose delivery never returns until `gate`'s sender is dropped (a store whose bounded channel is full
/// because the disk stalled).
struct StuckSink {
    gate: Receiver<()>,
    entered: Sender<()>,
}

impl FrameSink for StuckSink {
    fn frame(&mut self, _frame: GroupFrame) -> Result<(), SinkError> {
        let _ = self.entered.send(());
        let _ = self.gate.recv();
        Ok(())
    }
}

/// A handle dropped while its thread panics does not wait for the supervisor: the supervisor ends in the sink's
/// delivery, which a stalled store blocks for good, and a process that cannot unwind never exits for the service
/// manager to restart it. The drop runs on its own thread so that a hang fails the test instead of ending it.
#[test]
fn a_handle_dropped_during_a_panic_does_not_wait_for_a_stuck_sink() {
    let token = Arc::new(());
    let mut registrar = MemRegistrar::default();
    let registration =
        register(vec![holding("a", Lane::Fast, &token)], &mut registrar).expect("register");
    let (gate_tx, gate) = mpsc::channel::<()>();
    let (entered_tx, entered) = mpsc::channel();
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let handle = start_with(
        registration,
        clock as Arc<dyn Clock>,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        StuckSink {
            gate,
            entered: entered_tx,
        },
        RuntimeConfig::default(),
        RuntimeOptions::default(),
    )
    .expect("start");
    assert!(ticker.wait_for_idle(1, WAIT));
    ticker.advance_micros(600_000);
    ticker.advance_micros(S);
    entered
        .recv_timeout(WAIT)
        .expect("the sink is stuck in a frame");
    let (done_tx, done) = mpsc::channel();
    std::thread::spawn(move || {
        let unwound = catch_unwind(AssertUnwindSafe(move || {
            let _handle = handle;
            panic!("a panic with the runtime handle alive");
        }));
        let _ = done_tx.send(unwound.is_err());
    });
    let returned = done.recv_timeout(Duration::from_secs(5));
    drop(gate_tx);
    assert_eq!(returned, Ok(true), "the drop during the panic returned");
}

/// BC-2917: a failed start whose lane is stuck in a provider call past the stop timeout abandons it and says so in
/// the sink's log, naming the provider.
#[test]
fn a_failed_start_logs_a_lane_abandoned_in_a_call() {
    let (entered_tx, entered) = mpsc::channel();
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Mutex::new(release);
    let mut stuck = ticking("a", 1);
    stuck.step = Box::new(move |_, _| {
        let _ = entered_tx.send(());
        let _ = lock(&release).recv();
        Ok(())
    });
    let providers: Vec<Box<dyn Provider>> =
        vec![Box::new(stuck), holding("s", Lane::Slow, &Arc::new(()))];
    let mut registrar = MemRegistrar::default();
    let registration = register(providers, &mut registrar).expect("register");
    let (tx, _frames) = mpsc::channel();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let sink = ChannelSink {
        frames: tx,
        logs: Arc::clone(&logs),
        trace: Vec::new(),
        registrar,
        refuse_registration: false,
    };
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let config = RuntimeConfig {
        stop_timeout: Duration::from_millis(100),
        ..RuntimeConfig::default()
    };
    let lanes_ticker = Arc::clone(&ticker);
    let result = start_inner(
        registration,
        clock as Arc<dyn Clock>,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        sink,
        config,
        RuntimeOptions::default(),
        &mut |step| {
            if step != StartStep::Lane(1) {
                return Ok(());
            }
            // The fast lane is in its provider's call when the second lane fails to start.
            assert!(lanes_ticker.wait_for_idle(1, WAIT));
            lanes_ticker.advance_micros(600_000);
            entered
                .recv_timeout(WAIT)
                .expect("the fast lane is in a call");
            Err(std::io::Error::other("no thread"))
        },
    );
    drop(release_tx);
    assert!(result.is_err());
    assert!(
        lock(&logs)
            .iter()
            .any(|l| l == "start failed: a lane abandoned after 100 ms in a call to a"),
        "{:?}",
        lock(&logs)
    );
}

/// A sink that takes frames while its valve is open and holds the supervisor in `frame()` while it is closed (a
/// store whose queue is full because its disk stalls, and which works again later).
struct ValveSink {
    open: Arc<(Mutex<bool>, Condvar)>,
    /// The ticks of the frames taken, in seconds after T0.
    taken: Arc<Mutex<Vec<i64>>>,
}

impl FrameSink for ValveSink {
    fn frame(&mut self, frame: GroupFrame) -> Result<(), SinkError> {
        let (state, changed) = &*self.open;
        let mut open = lock(state);
        while !*open {
            open = changed.wait(open).unwrap_or_else(|p| p.into_inner());
        }
        drop(open);
        lock(&self.taken).push((frame.tick.micros() - T0) / S);
        Ok(())
    }
}

/// What [`stalled_sink`] measured.
struct Stall {
    /// `sample()` calls while the sink took no frame, over [`STALLED_TICKS`] ticks.
    calls_while_stalled: usize,
    /// The ticks of the frames the sink took, in seconds after T0.
    taken: Vec<i64>,
    stats: RuntimeStats,
}

/// Ticks that pass while the sink of [`stalled_sink`] takes no frame.
const STALLED_TICKS: i64 = 30;
/// The queue bound of [`stalled_sink`].
const SMALL_QUEUE: usize = 4;

/// BC-2944. One provider at 1 s and a queue of [`SMALL_QUEUE`] messages: the sink takes the frame of tick 1,
/// then no frame while [`STALLED_TICKS`] ticks pass, then frames again for one more tick.
fn stalled_sink() -> Stall {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let a = script(
        "a",
        1,
        Box::new(move |ctx, out| {
            counter.fetch_add(1, Ordering::SeqCst);
            out.put(0, (ctx.tick.micros() - T0) as f64 / S as f64);
            Ok(())
        }),
    );
    let mut registrar = MemRegistrar::default();
    let registration =
        register(vec![Box::new(a) as Box<dyn Provider>], &mut registrar).expect("register");
    let open = Arc::new((Mutex::new(true), Condvar::new()));
    let taken = Arc::new(Mutex::new(Vec::new()));
    let clock = Arc::new(ManualClock::new(at(400_000)));
    let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
    let config = RuntimeConfig {
        lane_queue: SMALL_QUEUE,
        ..RuntimeConfig::default()
    };
    let handle = start_with(
        registration,
        clock as Arc<dyn Clock>,
        Arc::clone(&ticker) as Arc<dyn Ticker>,
        ValveSink {
            open: Arc::clone(&open),
            taken: Arc::clone(&taken),
        },
        config,
        RuntimeOptions::default(),
    )
    .expect("start");
    // Waits until the sink has taken the frame of `tick` (seconds after T0).
    let took = |tick: i64| {
        let start = Instant::now();
        while !lock(&taken).contains(&tick) {
            assert!(
                start.elapsed() < WAIT,
                "no frame of {tick} s: {:?}",
                lock(&taken)
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let set_valve = |to: bool| {
        *lock(&open.0) = to;
        open.1.notify_all();
    };
    assert!(ticker.wait_for_idle(1, WAIT));
    ticker.advance_micros(600_000);
    took(1);
    set_valve(false);
    for _ in 0..STALLED_TICKS {
        // The lane is idle again after its tick, or it waits for room in the queue and never is.
        let _ = ticker.wait_for_idle(1, Duration::from_millis(100));
        ticker.advance_micros(S);
    }
    let _ = ticker.wait_for_idle(1, Duration::from_millis(100));
    let calls_while_stalled = calls.load(Ordering::SeqCst) - 1;
    set_valve(true);
    // The lane finishes the tick it was held in, then waits for the next one.
    assert!(ticker.wait_for_idle(1, WAIT), "the lane goes on");
    ticker.advance_micros(S);
    // BC-3463: the frame of that tick, named by its tick; a count of the frames read after this step can include it
    // already, and one more is then never taken.
    took(1 + STALLED_TICKS + 1);
    assert!(ticker.wait_for_idle(1, WAIT));
    let stopped = handle.stop().expect("stop");
    Stall {
        calls_while_stalled,
        taken: lock(&taken).clone(),
        stats: stopped.stats,
    }
}

/// BC-2944: while the sink takes no frame, the lane samples until the queue is full and then no more, however
/// long the stall lasts. The supervisor holds at most the report that woke it and a queue of [`SMALL_QUEUE`]
/// taken with it, the queue holds [`SMALL_QUEUE`] more, and the lane waits for room with one. The first part
/// is a bound of the supervisor itself (it takes at most a queue's worth of messages before it goes to the
/// sink), so the count does not depend on how fast the lane ticks while the supervisor takes messages: without
/// that bound it took 11 to 20 calls on a loaded PC (the supervisor kept taking the reports of a lane that
/// ticked as fast as the test moved the clock).
#[test]
fn a_sink_that_takes_no_frame_stops_the_sampling_at_the_queue_bound() {
    let stall = stalled_sink();
    assert!(
        stall.calls_while_stalled <= 2 * SMALL_QUEUE + 2,
        "{} calls over {STALLED_TICKS} ticks",
        stall.calls_while_stalled
    );
}

/// BC-2944: once the sink takes frames again, what was queued becomes frames, the next tick is sampled, and
/// the ticks in between are counted as skipped.
#[test]
fn after_a_stalled_sink_the_sampling_goes_on_and_the_missed_ticks_are_counted() {
    let stall = stalled_sink();
    let last = 1 + STALLED_TICKS + 1;
    assert_eq!(stall.taken.last(), Some(&last), "{:?}", stall.taken);
    let sampled = i64::try_from(stall.taken.len()).expect("few");
    assert_eq!(
        stall.stats.skipped_ticks,
        u64::try_from(last - sampled).expect("positive"),
        "every tick is a frame or a skipped tick: {:?}",
        stall.taken
    );
}
