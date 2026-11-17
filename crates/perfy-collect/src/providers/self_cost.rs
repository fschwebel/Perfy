//! Self-cost provider (docs/design/sensors.md sections 1 and 14): the collector's own CPU time, working set,
//! private bytes, handle and thread counts, every second on the fast lane, on entity `sys` with source
//! `collector` (the agent, the broker and the helpers will report theirs with their own source names).
//!
//! CPU time per tick = the increase of `QueryProcessCycleTime` divided by the time-stamp-counter frequency,
//! which is calibrated against QPC over the awake time since the provider started or last resumed (more accurate
//! with every tick; [`crate::tsc`]): the design's method for the V5 budget, since `GetProcessTimes` advances by
//! whole timer ticks (15.6 ms) and cannot show a few milliseconds per second. The first tick after start or
//! resume has no previous reading and is invalid with RESET (BC-02); a decrease is a reset (BC-05); a tick whose
//! interval spans a sleep without a Resume event is invalid with RESET and starts the calibration again (QPC
//! counts the sleep, the TSC does not: LE-01, BC-2680).
//!
//! The thread count comes from the collector's own row of the process provider's snapshot of the same tick
//! ([`note_own_threads`], item 259, P-F16), so that the one system-wide snapshot per second serves both; without a
//! row noted for this tick (no process provider, a failed snapshot, another lane, a process provider that runs
//! after this one) a thread-list snapshot of this process is taken as before. The other values come from
//! per-process calls that cost a few microseconds each.
//!
//! `self.relabel.busy` (N3R-F09): the busy time of the background relabel after a classifier upgrade, part of the
//! CPU time, so that the own-cost card and doctor can say what raised it. The relabel adds the wall time of each of
//! its steps to [`note_relabel_busy`] (a process-wide counter, as the process's own cycle counter is); 0 when it
//! does not run.
//!
//! The relabel's progress (RELABEL-PROGRESS, DEC-170): `self.relabel.done` and `self.relabel.pending`, the stored
//! seconds of the label group it need not do and has still to do, and `self.relabel.pause`, why it does not progress
//! ([`RelabelPause`]), as the relabel worker last published them ([`note_relabel`]; nothing is written before it
//! has listed the store, so a process without a relabel worker writes none of them); `self.relabel.time_left`, the
//! pending seconds over the pace of the last [`PACE_WINDOW`] running seconds ([`RelabelPace`]), written once it is
//! known.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::disk::Out;
use super::net::counter_delta;
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use crate::tsc::{Stamp, TscClock};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::metrics;
pub use perfy_model::relabel::RelabelPause;
use perfy_win::selfproc;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Source of the collector's self-cost series.
pub const SOURCE: &str = "collector";

/// Series, in this order: the six of [`derive`], then the four of [`SelfCost::relabel`].
pub const METRICS: [&str; 10] = [
    "self.cpu.time",
    "self.mem.working_set",
    "self.mem.private",
    "self.handles",
    "self.threads",
    "self.relabel.busy",
    "self.relabel.done",
    "self.relabel.pending",
    "self.relabel.pause",
    "self.relabel.time_left",
];

/// The index of the first relabel progress series in [`METRICS`].
const PROGRESS_AT: usize = 6;

/// The running seconds whose progress gives the pace of `self.relabel.time_left` (15 min).
pub const PACE_WINDOW: usize = 900;
/// The running seconds the pace needs before a time left is given (5 min) [P].
pub const PACE_MIN: usize = 300;
/// The longest time left given, s (the series' plausible range); a longer one is not known.
const TIME_LEFT_MAX: f64 = 1e10;

/// The relabel's progress as its worker last published it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelabelNote {
    /// Stored seconds of the label group it need not do.
    pub done: u64,
    /// Stored seconds it has still to do.
    pub pending: u64,
    /// Of the seconds taken off `pending`, those of the current block that its plan has replayed but that are not
    /// settled yet: given back if the block stays pending (N125-SR-01).
    pub in_block: u64,
    pub pause: RelabelPause,
}

/// The latest [`RelabelNote`] (`None`: the relabel has not listed the store, does not run in this process, or its
/// thread has ended).
static RELABEL_NOTE: Mutex<Option<RelabelNote>> = Mutex::new(None);

/// Publishes the relabel's progress (`relabel_worker`, whenever its state changes).
pub fn note_relabel(note: RelabelNote) {
    if let Ok(mut n) = RELABEL_NOTE.lock() {
        *n = Some(note);
    }
}

/// Withdraws the relabel's progress (its thread ended, however it ended: N125-SR-02): the series are no longer
/// written.
pub fn clear_relabel() {
    if let Ok(mut n) = RELABEL_NOTE.lock() {
        *n = None;
    }
}

/// The latest published progress.
pub fn relabel_note() -> Option<RelabelNote> {
    RELABEL_NOTE.lock().ok().and_then(|n| *n)
}

/// The pace of the relabel over its last [`PACE_WINDOW`] running seconds: the pending seconds done per running
/// second (a tick with no pause and something left). The progress of a tick is the fall of the settled pending
/// seconds (pending plus the unsettled replayed ones) plus the change of the unsettled ones: a block's replay counts
/// as it goes, and when the block stays pending (not ready, an error, a refused commit) the replay given back cancels
/// that much of the latest progress (N125-SR-01). An increase of the settled seconds (a new listing) is no progress,
/// not a negative one; a fall while paused or waiting (a block deleted by retention meanwhile) is not counted.
#[derive(Debug, Default)]
pub struct RelabelPace {
    /// The settled pending seconds and the unsettled replayed ones at the previous tick.
    prev: Option<(u64, u64)>,
    /// The progress of each running second, oldest first.
    steps: VecDeque<u64>,
    sum: u128,
}

impl RelabelPace {
    /// One tick: `pending` and `in_block` as in [`RelabelNote`]. Returns the time left in seconds of running time, 0
    /// when nothing is left, `None` when not known (fewer than [`PACE_MIN`] running seconds, no progress in them, or
    /// beyond [`TIME_LEFT_MAX`]).
    pub fn observe(&mut self, pending: u64, in_block: u64, pause: RelabelPause) -> Option<f64> {
        if pending == 0 {
            // Done: the next pass starts its pace afresh.
            self.steps.clear();
            self.sum = 0;
            self.prev = Some((0, 0));
            return Some(0.0);
        }
        let settled = pending.saturating_add(in_block);
        let progress = match self.prev {
            None => 0,
            Some((prev_settled, prev_in)) => {
                let gain = u128::from(prev_settled.saturating_sub(settled))
                    .saturating_add(u128::from(in_block));
                let base = u128::from(prev_in);
                if gain >= base {
                    u64::try_from(gain.saturating_sub(base)).unwrap_or(u64::MAX)
                } else {
                    self.cancel(base.saturating_sub(gain));
                    0
                }
            }
        };
        self.prev = Some((settled, in_block));
        if pause == RelabelPause::None {
            self.steps.push_back(progress);
            self.sum = self.sum.saturating_add(u128::from(progress));
            if self.steps.len() > PACE_WINDOW
                && let Some(old) = self.steps.pop_front()
            {
                self.sum = self.sum.saturating_sub(u128::from(old));
            }
        }
        if self.steps.len() < PACE_MIN || self.sum == 0 {
            return None;
        }
        let rate = self.sum as f64 / self.steps.len() as f64;
        let left = (pending as f64 / rate).round();
        (left.is_finite() && left <= TIME_LEFT_MAX).then_some(left)
    }

    /// Takes `amount` back from the latest progress, newest first (a replay given back).
    fn cancel(&mut self, mut amount: u128) {
        for step in self.steps.iter_mut().rev() {
            if amount == 0 {
                break;
            }
            let take = u64::try_from(amount).unwrap_or(u64::MAX).min(*step);
            *step = step.saturating_sub(take);
            amount = amount.saturating_sub(u128::from(take));
            self.sum = self.sum.saturating_sub(u128::from(take));
        }
    }

    /// After a sleep of the PC: the next tick has no previous reading.
    fn restart(&mut self) {
        self.prev = None;
    }
}

/// The series of a counter (`counter_bits` 64): a decrease is a reset.
const COUNTERS: [&str; 2] = ["self.cpu.time", "self.relabel.busy"];

/// Microseconds of busy time of the relabel since the process started (wraps at 2^64, read as a 64-bit counter).
static RELABEL_BUSY_US: AtomicU64 = AtomicU64::new(0);

/// Adds a step of the relabel's busy time (`relabel_worker::Pacer`).
pub fn note_relabel_busy(busy: Duration) {
    let us = u64::try_from(busy.as_micros()).unwrap_or(u64::MAX);
    RELABEL_BUSY_US.fetch_add(us, Ordering::Relaxed);
}

/// One reading of the counters (`None`: that query failed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reading {
    pub cycles: Option<u64>,
    /// Time-stamp counter and QPC at the reading.
    pub tsc: u64,
    pub qpc: u64,
    pub working_set: Option<u64>,
    pub private_bytes: Option<u64>,
    pub handles: Option<u32>,
    pub threads: Option<u32>,
    /// The relabel's busy-time counter, µs.
    pub relabel_us: u64,
}

/// The six series from the current reading, the previous one (`None` after start or resume) and the TSC
/// frequency (`None` before the first full interval and at a tick that spans a sleep).
pub fn derive(now: &Reading, prev: Option<&Reading>, hz: Option<f64>) -> [Out; 6] {
    let cpu = match (prev.and_then(|p| p.cycles), now.cycles, hz) {
        (_, None, _) => Out::Invalid(SampleFlags::SOURCE_ERROR),
        (None, Some(_), _) | (_, _, None) => Out::Invalid(SampleFlags::RESET),
        (Some(p), Some(c), Some(hz)) => match counter_delta(p, c, 64) {
            Some(d) => Out::Value(d as f64 / hz, SampleFlags::NONE),
            None => Out::Invalid(SampleFlags::RESET),
        },
    };
    let gauge = |v: Option<u64>| match v {
        Some(v) => Out::Value(v as f64, SampleFlags::NONE),
        None => Out::Invalid(SampleFlags::SOURCE_ERROR),
    };
    let relabel = match prev.map(|p| counter_delta(p.relabel_us, now.relabel_us, 64)) {
        None | Some(None) => Out::Invalid(SampleFlags::RESET),
        Some(Some(us)) => Out::Value(us as f64 / 1e6, SampleFlags::NONE),
    };
    [
        cpu,
        gauge(now.working_set),
        gauge(now.private_bytes),
        gauge(now.handles.map(u64::from)),
        gauge(now.threads.map(u64::from)),
        relabel,
    ]
}

/// The thread count of the collector's own row in the process provider's snapshot, with the tick it was taken
/// at (item 259, P-F16).
static OWN_THREADS: Mutex<Option<(TickCtx, u32)>> = Mutex::new(None);

/// Notes the thread count of this process's row in the process provider's snapshot of tick `ctx`.
pub(crate) fn note_own_threads(ctx: &TickCtx, threads: u32) {
    if let Ok(mut n) = OWN_THREADS.lock() {
        *n = Some((*ctx, threads));
    }
}

/// The thread count noted for this very tick (same grid time and same lane start), `None` otherwise: no process
/// provider, a failed or malformed snapshot, another lane, or a process provider that runs after this one.
fn own_threads(ctx: &TickCtx) -> Option<u32> {
    let noted = *OWN_THREADS.lock().ok()?;
    noted.filter(|(at, _)| at == ctx).map(|(_, n)| n)
}

/// One reading; `threads`: the thread count of the process snapshot of this tick, else a thread-list snapshot of
/// this process is taken (the same count: the threads of the process at the tick).
fn read(threads: Option<u32>) -> Reading {
    let p = selfproc::current();
    // QPC and the TSC next to each other (the calibration pair), then the cycle counter.
    let stamp = Stamp::now();
    let cycles = selfproc::cycle_time(p).ok();
    let memory = selfproc::memory(p).ok();
    Reading {
        cycles,
        tsc: stamp.tsc,
        qpc: stamp.qpc,
        working_set: memory.map(|m| m.working_set),
        private_bytes: memory.map(|m| m.private_bytes),
        handles: selfproc::handle_count(p).ok(),
        threads: threads.or_else(|| selfproc::thread_count().ok()),
        relabel_us: RELABEL_BUSY_US.load(Ordering::Relaxed),
    }
}

/// The collector's own resource use.
pub struct SelfCost {
    /// The TSC frequency over the awake time since the start or the last resume.
    clock: TscClock,
    prev: Option<Reading>,
    pace: RelabelPace,
}

impl SelfCost {
    fn new() -> SelfCost {
        SelfCost {
            clock: TscClock::new(),
            prev: None,
            pace: RelabelPace::default(),
        }
    }

    /// The four relabel progress series of `note` (`None`: not written).
    fn relabel(&mut self, note: Option<RelabelNote>) -> [Option<Out>; 4] {
        let Some(n) = note else {
            return [None; 4];
        };
        let value = |v: f64| Some(Out::Value(v, SampleFlags::NONE));
        let left = self.pace.observe(n.pending, n.in_block, n.pause);
        [
            value(n.done as f64),
            value(n.pending as f64),
            value(f64::from(n.pause.code())),
            left.and_then(value),
        ]
    }

    /// The six series of the reading `now`, which becomes the previous reading.
    fn step(&mut self, now: Reading, qpc_frequency: u64) -> [Out; 6] {
        let stamp = Stamp {
            tsc: now.tsc,
            qpc: now.qpc,
        };
        let hz = self.clock.observe(stamp, qpc_frequency);
        let out = derive(&now, self.prev.as_ref(), hz);
        self.prev = Some(now);
        out
    }
}

impl Provider for SelfCost {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        METRICS
            .iter()
            .filter_map(|m| {
                let mut d = metrics::desc(m, EntityKey::system(), SOURCE).ok()?;
                if COUNTERS.contains(m) {
                    d.counter_bits = Some(64);
                }
                Some(d)
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let now = read(own_threads(ctx));
        for (i, o) in self.step(now, ctx.qpc_frequency).into_iter().enumerate() {
            match o {
                Out::Value(v, f) => out.put_flagged(i, v, f),
                Out::Invalid(f) => out.invalid(i, f),
            }
        }
        for (i, o) in (PROGRESS_AT..).zip(self.relabel(relabel_note())) {
            if let Some(Out::Value(v, f)) = o {
                out.put_flagged(i, v, f);
            }
        }
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if matches!(event, RuntimeEvent::Resume) {
            self.prev = None;
            self.clock.restart();
            self.pace.restart();
        }
    }
}

/// `crate::provider::Factory` for the self-cost provider: `Unavailable` when the cycle counter cannot be read.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    selfproc::cycle_time(selfproc::current())
        .map_err(|e| super::unavailable("QueryProcessCycleTime", &e))?;
    Ok(Box::new(SelfCost::new()))
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_model::identity::SeriesKind;
    use perfy_model::time::{QpcInstant, Timestamp};
    use perfy_model::units::Unit;
    use std::time::Duration;

    fn reading(cycles: u64, tsc: u64, qpc: u64) -> Reading {
        Reading {
            cycles: Some(cycles),
            tsc,
            qpc,
            working_set: Some(50 << 20),
            private_bytes: Some(30 << 20),
            handles: Some(200),
            threads: Some(12),
            relabel_us: 0,
        }
    }

    /// N3R-F09: the relabel's busy time per tick is the increase of its counter, in seconds; no previous reading
    /// and a decrease are RESET.
    #[test]
    fn the_relabel_busy_time_is_the_increase_of_its_counter() {
        let prev = Reading {
            relabel_us: 1_000,
            ..reading(0, 0, 0)
        };
        let now = Reading {
            relabel_us: 46_000,
            ..reading(0, 0, 0)
        };
        assert_eq!(
            [
                derive(&now, Some(&prev), None)[5],
                derive(&now, None, None)[5],
                derive(&prev, Some(&now), None)[5]
            ],
            [
                Out::Value(0.045, SampleFlags::NONE),
                Out::Invalid(SampleFlags::RESET),
                Out::Invalid(SampleFlags::RESET)
            ]
        );
    }

    /// TSC at 4.3 GHz, QPC at 10 MHz: 43 million cycles in a tick are 10 ms of CPU.
    #[test]
    fn cpu_time_is_cycles_over_the_calibrated_tsc_frequency() {
        let mut p = SelfCost::new();
        p.step(reading(0, 0, 0), 10_000_000);
        p.step(
            reading(1_000_000_000, 4_300_000_000, 10_000_000),
            10_000_000,
        );
        let out = p.step(
            reading(1_043_000_000, 8_600_000_000, 20_000_000),
            10_000_000,
        );
        let Out::Value(cpu, SampleFlags::NONE) = out[0] else {
            panic!("{:?}", out[0]);
        };
        assert!((cpu - 0.010).abs() < 1e-12, "{cpu}");
        assert_eq!(out[1], Out::Value((50 << 20) as f64, SampleFlags::NONE));
        assert_eq!(out[4], Out::Value(12.0, SampleFlags::NONE));
    }

    /// The provider fed one reading per second at 10 ms of CPU per second, `awake` seconds of awake time, the
    /// last of them `slept` seconds after the first in QPC time; returns the CPU time of each tick (None: RESET).
    struct Ticks {
        p: SelfCost,
        awake: u64,
        slept: u64,
    }

    impl Ticks {
        const QPC_HZ: u64 = 10_000_000;
        const TSC_HZ: u64 = 4_300_000_000;

        fn new() -> Ticks {
            Ticks {
                p: SelfCost::new(),
                awake: 0,
                slept: 0,
            }
        }

        fn tick(&mut self) -> Option<f64> {
            let now = reading(
                self.awake * Self::TSC_HZ / 100,
                self.awake * Self::TSC_HZ,
                (self.awake + self.slept) * Self::QPC_HZ,
            );
            self.awake += 1;
            match self.p.step(now, Self::QPC_HZ)[0] {
                Out::Value(v, SampleFlags::NONE) => Some(v),
                Out::Invalid(SampleFlags::RESET) => None,
                other => panic!("{other:?}"),
            }
        }

        /// The machine sleeps: QPC counts the time, the TSC and the process's cycles do not.
        fn sleep(&mut self, seconds: u64) {
            self.slept += seconds;
        }
    }

    fn ten_ms(v: Option<f64>) -> bool {
        v.is_some_and(|v| (v - 0.010).abs() < 1e-9)
    }

    /// Regression (LE-01, BC-2680): after a 12-day sleep with a Resume event, every tick after the first reads the
    /// 10 ms of CPU it used, not 142 times more (the old calibration kept its anchor from before the sleep).
    #[test]
    fn a_sleep_with_a_resume_event_keeps_the_cpu_time_per_tick() {
        let mut t = Ticks::new();
        for _ in 0..7_200 {
            t.tick();
        }
        assert!(ten_ms(t.tick()));
        t.sleep(12 * 86_400);
        t.p.on_event(&RuntimeEvent::Resume);
        assert_eq!(
            t.tick(),
            None,
            "the first tick after the resume has no previous reading"
        );
        for s in 0..600 {
            let v = t.tick();
            assert!(ten_ms(v), "tick {s} after the resume: {v:?}");
        }
    }

    /// Regression (LE-01, BC-2680): a sleep without a Resume event: the tick whose interval spans it is RESET and
    /// the calibration starts again, so the next ticks read 10 ms.
    #[test]
    fn a_sleep_without_a_resume_event_keeps_the_cpu_time_per_tick() {
        let mut t = Ticks::new();
        for _ in 0..7_200 {
            t.tick();
        }
        t.sleep(12 * 86_400);
        assert_eq!(t.tick(), None, "the tick that spans the sleep");
        for s in 0..600 {
            let v = t.tick();
            assert!(ten_ms(v), "tick {s} after the wake: {v:?}");
        }
    }

    /// Regression (BC-02, BC-05): no previous reading or no calibration gives RESET, a decrease gives RESET, a
    /// failed read gives SOURCE_ERROR.
    #[test]
    fn first_reading_decrease_and_failures_are_flagged() {
        let now = reading(100, 10, 10);
        assert_eq!(
            derive(&now, None, Some(1e9))[0],
            Out::Invalid(SampleFlags::RESET)
        );
        assert_eq!(
            derive(&now, Some(&reading(50, 5, 5)), None)[0],
            Out::Invalid(SampleFlags::RESET)
        );
        assert_eq!(
            derive(&now, Some(&reading(500, 5, 5)), Some(1e9))[0],
            Out::Invalid(SampleFlags::RESET)
        );
        let failed = Reading {
            cycles: None,
            threads: None,
            ..now
        };
        let out = derive(&failed, Some(&now), Some(1e9));
        assert_eq!(out[0], Out::Invalid(SampleFlags::SOURCE_ERROR));
        assert_eq!(out[4], Out::Invalid(SampleFlags::SOURCE_ERROR));
        let mut clock = TscClock::new();
        let stamp = Stamp { tsc: 10, qpc: 10 };
        clock.observe(stamp, 10_000_000);
        assert_eq!(
            clock.observe(stamp, 10_000_000),
            None,
            "QPC did not advance"
        );
    }

    #[test]
    fn every_series_is_in_the_catalogue() {
        let p = factory().unwrap();
        assert_eq!(p.describe().len(), METRICS.len());
    }

    /// RELABEL-PROGRESS (DEC-170): the progress series are gauges in seconds and a state code on `sys`.
    #[test]
    fn the_relabel_progress_series_are_catalogued_as_gauges_and_a_state() {
        let kinds: Vec<(&str, Unit, SeriesKind)> = METRICS[PROGRESS_AT..]
            .iter()
            .map(|m| {
                let row = metrics::spec(m, SOURCE).unwrap();
                (*m, row.unit, row.kind)
            })
            .collect();
        assert_eq!(
            kinds,
            [
                ("self.relabel.done", Unit::Second, SeriesKind::Gauge),
                ("self.relabel.pending", Unit::Second, SeriesKind::Gauge),
                ("self.relabel.pause", Unit::Count, SeriesKind::State),
                ("self.relabel.time_left", Unit::Second, SeriesKind::Gauge),
            ]
        );
    }

    fn note(done: u64, pending: u64, pause: RelabelPause) -> Option<RelabelNote> {
        Some(RelabelNote {
            done,
            pending,
            in_block: 0,
            pause,
        })
    }

    /// The four progress series per tick: nothing before the worker has listed the store; the done and pending
    /// seconds and the pause code as published; the time left once [`PACE_MIN`] running seconds made progress, 0
    /// when nothing is left.
    #[test]
    fn the_relabel_progress_series_follow_the_worker_each_tick() {
        let mut p = SelfCost::new();
        let v = |x: f64| Some(Out::Value(x, SampleFlags::NONE));
        let before = p.relabel(None);
        let first = p.relabel(note(1_000, 9_000, RelabelPause::Game));
        // 10 s of pending data done per running second.
        let mut last = [None; 4];
        for s in 1..=PACE_MIN as u64 {
            last = p.relabel(note(1_000 + 10 * s, 9_000 - 10 * s, RelabelPause::None));
        }
        let done = p.relabel(note(10_000, 0, RelabelPause::None));
        assert_eq!(
            [before, first, last, done],
            [
                [None; 4],
                [v(1_000.0), v(9_000.0), v(1.0), None],
                [v(4_000.0), v(6_000.0), v(0.0), v(600.0)],
                [v(10_000.0), v(0.0), v(0.0), v(0.0)],
            ]
        );
    }

    /// The pace counts running seconds only: a pause neither lowers nor raises it, a decrease while paused is not
    /// progress, an increase (a new listing) is none, and seconds without progress lower it. The window keeps the
    /// last [`PACE_WINDOW`] running seconds.
    #[test]
    fn the_pace_counts_the_progress_of_the_last_running_seconds() {
        let mut pace = RelabelPace::default();
        let mut pending = 100_000u64;
        let tick = |pace: &mut RelabelPace, by: u64, pause: RelabelPause, pending: &mut u64| {
            *pending -= by;
            pace.observe(*pending, 0, pause)
        };
        // The first listing, while waiting: no running second yet.
        assert_eq!(pace.observe(pending, 0, RelabelPause::Waiting), None);
        for _ in 0..299 {
            assert_eq!(tick(&mut pace, 2, RelabelPause::None, &mut pending), None);
        }
        // A paused hour in which a block was deleted: no running second, no progress.
        for _ in 0..3600 {
            assert_eq!(
                tick(&mut pace, 0, RelabelPause::Battery, &mut pending),
                None
            );
        }
        tick(&mut pace, 5_000, RelabelPause::Waiting, &mut pending);
        let at_min = tick(&mut pace, 2, RelabelPause::None, &mut pending);
        // A new listing finds more: no progress, the pace stays 2 s per second over 301 running seconds.
        pending += 1_000;
        let after_increase = pace.observe(pending, 0, RelabelPause::None);
        // 900 running seconds without progress: the window holds none.
        let mut stalled = Some(0.0);
        for _ in 0..PACE_WINDOW {
            stalled = tick(&mut pace, 0, RelabelPause::None, &mut pending);
        }
        assert_eq!(
            [at_min, after_increase, stalled],
            [
                Some(((100_000 - 600 - 5_000) / 2) as f64),
                Some(((100_000f64 - 600.0 - 5_000.0 + 1_000.0) / (600.0 / 301.0)).round()),
                None
            ]
        );
    }

    /// Regression (N125-SR-01): a block whose replay is given back (not ready, an error, a refused commit) takes its
    /// replay back from the pace, so the estimate is not optimistic; a block that settles done counts its ticks once,
    /// its replay included.
    #[test]
    fn a_replay_given_back_takes_its_progress_back_from_the_pace() {
        let mut pace = RelabelPace::default();
        let run = RelabelPause::None;
        assert_eq!(pace.observe(10_000, 0, RelabelPause::Waiting), None);
        let mut during = None;
        for s in 1..=PACE_MIN as u64 {
            during = pace.observe(10_000 - 2 * s, 2 * s, run);
        }
        // The block stays pending: its 600 replayed ticks come back.
        let reverted = pace.observe(10_000, 0, run);
        // The next replay of a 1 000-tick block, then its settle as done.
        for s in 1..PACE_MIN as u64 {
            pace.observe(10_000 - 2 * s, 2 * s, run);
        }
        let settled = pace.observe(9_000, 0, run);
        assert_eq!(
            [during, reverted, settled],
            [
                Some(4_700.0),
                None,
                Some((9_000.0 / (1_000.0 / 601.0_f64)).round())
            ]
        );
    }

    /// Absurd counts: a pace far below the pending seconds gives no time left beyond the plausible range, and
    /// counts near `u64::MAX` neither overflow nor panic.
    #[test]
    fn absurd_counts_give_no_time_left_and_never_panic() {
        let mut slow = RelabelPace::default();
        let mut fast = RelabelPace::default();
        let mut slow_left = Some(0.0);
        let mut fast_left = Some(0.0);
        for s in 0..=PACE_MIN as u64 {
            slow_left = slow.observe(u64::MAX - s, 0, RelabelPause::None);
            fast_left = fast.observe(u64::MAX - s * (u64::MAX / 1_000), 0, RelabelPause::None);
        }
        let mut p = SelfCost::new();
        let out = p.relabel(note(u64::MAX, u64::MAX, RelabelPause::Waiting));
        assert_eq!(
            (slow_left, fast_left.is_some(), out[3]),
            (None, true, None),
            "{fast_left:?}"
        );
    }

    /// The worker's note reaches the series through the process-wide state.
    #[test]
    fn os_a_published_note_is_written_by_the_next_sample() {
        let mut p = factory().unwrap();
        let ctx = TickCtx {
            tick: Timestamp::from_secs(0),
            qpc: QpcInstant(0),
            qpc_frequency: perfy_win::clock::qpc_frequency(),
        };
        note_relabel(RelabelNote {
            done: 7,
            pending: 3,
            in_block: 0,
            pause: RelabelPause::Vr,
        });
        let mut out = FrameWriter::new();
        p.sample(&ctx, &mut out).unwrap();
        let progress: Vec<(usize, Option<f64>)> = out
            .entries()
            .iter()
            .filter(|(i, _, _)| *i >= PROGRESS_AT)
            .map(|(i, v, _)| (*i, *v))
            .collect();
        assert_eq!(
            progress,
            [(6, Some(7.0)), (7, Some(3.0)), (8, Some(2.0))],
            "no time left yet"
        );
    }

    /// Valid anywhere: two samples 200 ms apart; the second gives a CPU time between 0 and the interval,
    /// plausible memory, handle and thread counts, and the relabel's busy time noted between them.
    #[test]
    fn os_self_cost_samples_the_current_process() {
        let mut p = factory().unwrap();
        let ctx = TickCtx {
            tick: Timestamp::from_secs(0),
            qpc: QpcInstant(0),
            qpc_frequency: perfy_win::clock::qpc_frequency(),
        };
        let mut out = FrameWriter::new();
        p.sample(&ctx, &mut out).unwrap();
        assert_eq!(out.entries()[0], (0, None, SampleFlags::RESET));
        std::thread::sleep(Duration::from_millis(200));
        note_relabel_busy(Duration::from_millis(30));
        out.clear();
        p.sample(&ctx, &mut out).unwrap();
        let v = |i: usize| out.entries()[i].1.unwrap();
        assert!((0.0..0.5).contains(&v(0)), "{}", v(0));
        assert!(v(1) > 1e6 && v(2) > 1e6);
        assert!(v(3) > 0.0 && v(4) >= 1.0);
        assert!(v(5) >= 0.030, "{}", v(5));
    }

    fn ctx_at(qpc: u64) -> TickCtx {
        TickCtx {
            tick: Timestamp::from_secs(1),
            qpc: QpcInstant(qpc),
            qpc_frequency: perfy_win::clock::qpc_frequency(),
        }
    }

    /// The `self.threads` value a sample with `ctx` writes.
    fn threads_written(p: &mut dyn Provider, ctx: &TickCtx) -> Option<f64> {
        let mut out = FrameWriter::new();
        p.sample(ctx, &mut out).unwrap();
        out.entries()
            .iter()
            .find(|(i, _, _)| *i == 4)
            .and_then(|(_, v, _)| *v)
    }

    /// Item 259 (P-F16): the thread count of this process's row in the system-wide snapshot is the count its own
    /// thread-list snapshot gives (read before and after it; retried while a thread starts or ends in between).
    #[test]
    fn os_the_snapshot_row_gives_the_thread_count_of_the_own_snapshot() {
        let mut reader = perfy_win::nt::ProcessReader::new().unwrap();
        let mut agreed = None;
        for _ in 0..20 {
            let before = selfproc::thread_count().unwrap();
            let snap = reader.snapshot().unwrap();
            let row = super::super::process::Tracker::new()
                .update(&snap, None, None, None)
                .unwrap()
                .own_threads;
            let after = selfproc::thread_count().unwrap();
            if before == after {
                agreed = Some((row, before));
                break;
            }
        }
        let (row, own) = agreed.expect("a stable thread count in 20 tries");
        assert_eq!(row, Some(own));
    }

    /// Item 259: the self-cost takes the thread count noted by the process provider for the same tick, and its
    /// own thread snapshot for any other tick (no process provider, another lane, a provider that runs after it).
    #[test]
    fn os_the_thread_count_noted_for_the_same_tick_is_used_and_no_other() {
        let mut p = factory().unwrap();
        let mut processes = super::super::process::factory().unwrap();
        let shared = ctx_at(1_000);
        let mut w = FrameWriter::new();
        processes.sample(&shared, &mut w).unwrap();
        let noted = own_threads(&shared);
        let same_tick = threads_written(p.as_mut(), &shared);
        note_own_threads(&ctx_at(2_000), 9_999);
        let noted_fake = threads_written(p.as_mut(), &ctx_at(2_000));
        let other_tick = threads_written(p.as_mut(), &ctx_at(3_000));
        assert_eq!(
            (
                same_tick,
                noted_fake,
                other_tick.is_some_and(|n| (1.0..9_999.0).contains(&n))
            ),
            (noted.map(f64::from), Some(9_999.0), true),
            "{noted:?} {other_tick:?}"
        );
    }

    /// Item 259 (P-F16): the cost of one reading with the thread count taken from the process snapshot's row (this
    /// build) against the thread-list snapshot of its own (before it), 400 readings each, interleaved; prints the
    /// medians. Slow tier; run with `--cargo-profile release`.
    #[test]
    fn slow_bench_self_cost_reading() {
        let ctx = ctx_at(4_000);
        let threads = selfproc::thread_count().unwrap();
        let (mut own, mut row) = (Vec::new(), Vec::new());
        for _ in 0..400 {
            let t = std::time::Instant::now();
            std::hint::black_box(read(None));
            own.push(t.elapsed().as_secs_f64() * 1e3);
            let t = std::time::Instant::now();
            note_own_threads(&ctx, threads);
            std::hint::black_box(read(own_threads(&ctx)));
            row.push(t.elapsed().as_secs_f64() * 1e3);
        }
        own.sort_by(f64::total_cmp);
        row.sort_by(f64::total_cmp);
        eprintln!(
            "self-cost reading: own thread snapshot median {:.4} ms (p90 {:.4}), snapshot row median {:.4} ms \
             (p90 {:.4})",
            own[200], own[360], row[200], row[360]
        );
    }

    /// This machine: one sample (five queries, the thread snapshot included) costs well under 1 ms; prints
    /// the median of 50 samples.
    #[test]
    fn hw_self_cost_sample_is_cheap() {
        let mut p = factory().unwrap();
        let ctx = TickCtx {
            tick: Timestamp::from_secs(0),
            qpc: QpcInstant(0),
            qpc_frequency: perfy_win::clock::qpc_frequency(),
        };
        let mut out = FrameWriter::new();
        let mut times: Vec<f64> = (0..50)
            .map(|_| {
                out.clear();
                let t = std::time::Instant::now();
                p.sample(&ctx, &mut out).unwrap();
                t.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let median = times[25];
        eprintln!(
            "self-cost sample: median {median:.3} ms, max {:.3} ms",
            times[49]
        );
        assert!(median < 1.0, "{median}");
    }
}
