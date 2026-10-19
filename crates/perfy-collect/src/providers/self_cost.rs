//! Self-cost provider (docs/design/sensors.md sections 1 and 14): the collector's own CPU time, working set,
//! private bytes, handle and thread counts, every second on the fast lane, on entity `sys` with source
//! `collector` (the agent, the broker and the helpers will report theirs with their own source names).
//!
//! CPU time per tick = the increase of `QueryProcessCycleTime` divided by the time-stamp-counter frequency,
//! which is calibrated against QPC over the whole time since the provider started (more accurate with every
//! tick): the design's method for the V5 budget, since `GetProcessTimes` advances by whole timer ticks
//! (15.6 ms) and cannot show a few milliseconds per second. The first tick after start or resume has no
//! previous reading and is invalid with RESET (BC-02); a decrease is a reset (BC-05).
//!
//! `self.relabel.busy` (N3R-F09): the busy time of the background relabel after a classifier upgrade, part of the
//! CPU time, so that the own-cost card and doctor can say what raised it. The relabel adds the wall time of each of
//! its steps to [`note_relabel_busy`] (a process-wide counter, as the process's own cycle counter is); 0 when it
//! does not run.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::disk::Out;
use super::net::counter_delta;
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::metrics;
use perfy_win::selfproc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Source of the collector's self-cost series.
pub const SOURCE: &str = "collector";

/// Series, in this order.
pub const METRICS: [&str; 6] = [
    "self.cpu.time",
    "self.mem.working_set",
    "self.mem.private",
    "self.handles",
    "self.threads",
    "self.relabel.busy",
];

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

/// The TSC frequency from two readings: TSC ticks over QPC seconds; `None` when QPC did not advance.
pub fn tsc_hz(first: &Reading, now: &Reading, qpc_frequency: u64) -> Option<f64> {
    let dq = now.qpc.checked_sub(first.qpc).filter(|&d| d > 0)?;
    let dt = now.tsc.checked_sub(first.tsc).filter(|&d| d > 0)?;
    Some(dt as f64 * qpc_frequency as f64 / dq as f64)
}

/// The six series from the current reading, the previous one (`None` after start or resume) and the TSC
/// frequency (`None` before the first full interval).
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

fn read(qpc: u64) -> Reading {
    let p = selfproc::current();
    let memory = selfproc::memory(p).ok();
    Reading {
        cycles: selfproc::cycle_time(p).ok(),
        tsc: selfproc::tsc(),
        qpc,
        working_set: memory.map(|m| m.working_set),
        private_bytes: memory.map(|m| m.private_bytes),
        handles: selfproc::handle_count(p).ok(),
        threads: selfproc::thread_count().ok(),
        relabel_us: RELABEL_BUSY_US.load(Ordering::Relaxed),
    }
}

/// The collector's own resource use.
pub struct SelfCost {
    first: Option<Reading>,
    prev: Option<Reading>,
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
        let now = read(perfy_win::clock::qpc_now());
        let first = *self.first.get_or_insert(now);
        let hz = tsc_hz(&first, &now, ctx.qpc_frequency);
        for (i, o) in derive(&now, self.prev.as_ref(), hz).into_iter().enumerate() {
            match o {
                Out::Value(v, f) => out.put_flagged(i, v, f),
                Out::Invalid(f) => out.invalid(i, f),
            }
        }
        self.prev = Some(now);
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if matches!(event, RuntimeEvent::Resume) {
            self.prev = None;
        }
    }
}

/// `crate::provider::Factory` for the self-cost provider: `Unavailable` when the cycle counter cannot be read.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    selfproc::cycle_time(selfproc::current())
        .map_err(|e| super::unavailable("QueryProcessCycleTime", &e))?;
    Ok(Box::new(SelfCost {
        first: None,
        prev: None,
    }))
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_model::time::{QpcInstant, Timestamp};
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
        let first = reading(0, 0, 0);
        let prev = reading(1_000_000_000, 4_300_000_000, 10_000_000);
        let now = reading(1_043_000_000, 8_600_000_000, 20_000_000);
        let hz = tsc_hz(&first, &now, 10_000_000).unwrap();
        assert!((hz - 4.3e9).abs() < 1.0, "{hz}");
        let out = derive(&now, Some(&prev), Some(hz));
        let Out::Value(cpu, SampleFlags::NONE) = out[0] else {
            panic!("{:?}", out[0]);
        };
        assert!((cpu - 0.010).abs() < 1e-12, "{cpu}");
        assert_eq!(out[1], Out::Value((50 << 20) as f64, SampleFlags::NONE));
        assert_eq!(out[4], Out::Value(12.0, SampleFlags::NONE));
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
        assert_eq!(tsc_hz(&now, &now, 10_000_000), None, "QPC did not advance");
    }

    #[test]
    fn every_series_is_in_the_catalogue() {
        let p = factory().unwrap();
        assert_eq!(p.describe().len(), METRICS.len());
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
