//! The frame-timing provider (source `presentmon`, entity `sys`, fast lane): once per second it takes the
//! frames the supervisor collected and writes their reduction (metrics.md, `frame.*`).
//!
//! - No target: nothing is written (the classifier sees no frame data, never zero load).
//! - A target and a running child: the reduced values of the second, `frame.pid` (the target's process ID, which
//!   the classifier joins with the process rows of the same second), the child's CPU use and the rows rejected
//!   in the second; a second without frames writes `frame.fps` = 0 and nothing else of the frames.
//! - A target but no child (refused, not installed, backing off): `Absent` with the supervisor's reason, so the
//!   source shows Unavailable with that reason while the provider keeps being called.

use super::reduce::reduce;
use super::supervisor::{FrameTiming, Note, Report, Target};
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx};
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_win::selfproc;
use std::sync::Arc;

pub const SOURCE: &str = "presentmon";

/// The series, in `describe()` order.
pub const SERIES: [&str; 14] = [
    "frame.time.p50",
    "frame.time.p99",
    "frame.fps",
    "frame.cpu.busy",
    "frame.cpu.wait",
    "frame.gpu.busy",
    "frame.latency.display",
    "frame.latency.input",
    "frame.dropped",
    "frame.present_mode",
    "frame.sync_interval",
    "frame.pid",
    "frame.capture.cpu",
    "frame.capture.rejected",
];

/// Index of a series in [`SERIES`].
fn at(metric: &str) -> usize {
    SERIES
        .iter()
        .position(|m| *m == metric)
        .unwrap_or(usize::MAX)
}

/// The provider over a running [`FrameTiming`].
pub struct FrameProvider {
    timing: Arc<FrameTiming>,
    /// The first reading (TSC calibration) and the previous one (CPU use per second).
    first_cpu: Option<CpuReading>,
    last_cpu: Option<CpuReading>,
    /// Rejected rows (dropped, foreign, overflow, unconfirmed) at the previous sample.
    last_rejected: u64,
    /// The `frame.fps` values above 0 written for the current target, until the summary (SG4 C4).
    written: Option<(Target, Vec<f64>)>,
}

/// Seconds of `frame.fps` above 0 after which the summary of a capture is logged once (SG4 C4: the staged
/// upgrade step reads it as the evidence of stored frame rates).
pub const SUMMARY_SECONDS: usize = 60;

/// The log line summarising the `frame.fps` values written for `target`.
pub fn summary(target: &Target, fps: &[f64]) -> String {
    let mut sorted = fps.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
    let min = sorted.first().copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    format!(
        "frame.fps written for PID {} of session {}: {} s above 0, median {median:.2}, min {min:.2}, max {max:.2}",
        target.pid,
        target.session,
        fps.len()
    )
}

impl FrameProvider {
    pub fn new(timing: Arc<FrameTiming>) -> FrameProvider {
        FrameProvider {
            timing,
            first_cpu: None,
            last_cpu: None,
            last_rejected: 0,
            written: None,
        }
    }

    /// Counts a `frame.fps` value written for `target`; logs the summary once [`SUMMARY_SECONDS`] are reached.
    fn wrote_fps(&mut self, target: Target, fps: f64) {
        if self.written.as_ref().is_none_or(|(t, _)| *t != target) {
            self.written = Some((target, Vec::new()));
        }
        if let Some((t, values)) = &mut self.written
            && fps > 0.0
            && values.len() < SUMMARY_SECONDS
        {
            values.push(fps);
            if values.len() == SUMMARY_SECONDS {
                self.timing.note(Note::Info(summary(t, values)));
            }
        }
    }
}

/// The children's CPU cycles with the time-stamp counter and QPC read at the same moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuReading {
    pub cycles: u64,
    pub tsc: u64,
    pub qpc: u64,
}

/// CPU use between `prev` and `now`, in logical processors: the cycles over the TSC frequency (calibrated
/// against QPC from `first`) over the QPC time. `None` before a calibration interval exists or when QPC did not
/// advance. Cycles, not the job's user and kernel times: those are charged in whole 15.625 ms clock ticks, so
/// a child that uses about 3 ms per second read 0 for seconds and then 1.56 %, above the 1.5 % budget (BC-87).
pub fn cpu_use(
    first: &CpuReading,
    prev: &CpuReading,
    now: &CpuReading,
    qpc_frequency: u64,
) -> Option<f64> {
    let calibration_qpc = now.qpc.checked_sub(first.qpc).filter(|&d| d > 0)?;
    let calibration_tsc = now.tsc.checked_sub(first.tsc).filter(|&d| d > 0)?;
    let tsc_hz = calibration_tsc as f64 * qpc_frequency as f64 / calibration_qpc as f64;
    let wall_qpc = now.qpc.checked_sub(prev.qpc).filter(|&d| d > 0)?;
    let wall_s = wall_qpc as f64 / qpc_frequency as f64;
    let cycles = now.cycles.saturating_sub(prev.cycles);
    Some(cycles as f64 / tsc_hz / wall_s)
}

fn rejected(r: &Report) -> u64 {
    r.totals
        .parsed
        .dropped()
        .saturating_add(r.totals.foreign)
        .saturating_add(r.totals.overflow)
        .saturating_add(r.totals.unconfirmed)
}

impl Provider for FrameProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        SERIES
            .iter()
            .filter_map(|m| perfy_model::metrics::desc(m, EntityKey::system(), SOURCE).ok())
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let r = self.timing.take();
        let rejected_now = rejected(&r);
        let rejected_delta = rejected_now.saturating_sub(self.last_rejected);
        self.last_rejected = rejected_now;
        // TSC and QPC are read together, now: the tick's scheduled QPC may be earlier than this call.
        let now = CpuReading {
            cycles: r.totals.cpu_cycles,
            tsc: selfproc::tsc(),
            qpc: perfy_win::clock::qpc_now(),
        };
        let first = *self.first_cpu.get_or_insert(now);
        let cpu_use = self
            .last_cpu
            .and_then(|prev| cpu_use(&first, &prev, &now, ctx.qpc_frequency));
        self.last_cpu = Some(now);
        let Some(target) = r.target else {
            if self.timing.target().is_some()
                && let Some((reason, detail)) = r.problem
            {
                return Err(ProviderError::Absent {
                    reason,
                    detail: perfy_model::sanitize::text(&detail, perfy_model::sanitize::MAX_DETAIL),
                });
            }
            return Ok(());
        };
        let ms = |v: f64| v / 1000.0;
        out.put(at("frame.pid"), f64::from(target.pid));
        if let Some(c) = cpu_use {
            out.put(at("frame.capture.cpu"), c);
        }
        out.put(at("frame.capture.rejected"), rejected_delta as f64);
        match reduce(&r.rows) {
            None => out.put(at("frame.fps"), 0.0),
            Some(s) => {
                out.put(at("frame.time.p50"), ms(s.frame_ms_p50));
                out.put(at("frame.time.p99"), ms(s.frame_ms_p99));
                if let Some(fps) = s.fps {
                    out.put(at("frame.fps"), fps);
                    self.wrote_fps(target, fps);
                }
                out.put(at("frame.cpu.busy"), ms(s.cpu_busy_ms_p50));
                out.put(at("frame.cpu.wait"), ms(s.cpu_wait_ms_p50));
                if let Some(g) = s.gpu_busy_ms_p50 {
                    out.put(at("frame.gpu.busy"), ms(g));
                }
                if let Some(l) = s.display_latency_ms_p50 {
                    out.put(at("frame.latency.display"), ms(l));
                }
                if let Some(l) = s.input_latency_ms_p50 {
                    out.put(at("frame.latency.input"), ms(l));
                }
                out.put(at("frame.dropped"), f64::from(s.dropped));
                out.put(at("frame.present_mode"), f64::from(s.present_mode.code()));
                out.put(at("frame.sync_interval"), f64::from(s.sync_interval));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    const QPC_HZ: u64 = 10_000_000;
    /// A 4 GHz time-stamp counter.
    const TSC_HZ: u64 = 4_000_000_000;

    fn reading(seconds: f64, cycles: u64) -> CpuReading {
        CpuReading {
            cycles,
            tsc: (seconds * TSC_HZ as f64) as u64,
            qpc: (seconds * QPC_HZ as f64) as u64,
        }
    }

    #[test]
    fn a_child_using_three_ms_per_second_reads_three_thousandths_every_second() {
        let first = reading(0.0, 0);
        // 3 ms of a 4 GHz core per second: 12 million cycles.
        let mut prev = reading(1.0, 12_000_000);
        for s in 2..10u64 {
            let now = reading(s as f64, s * 12_000_000);
            let c = cpu_use(&first, &prev, &now, QPC_HZ).unwrap();
            assert!((c - 0.003).abs() < 1e-9, "second {s}: {c}");
            prev = now;
        }
    }

    #[test]
    fn no_value_without_a_calibration_interval_or_elapsed_time() {
        let first = reading(1.0, 0);
        assert_eq!(cpu_use(&first, &first, &first, QPC_HZ), None);
        let later = reading(2.0, 5);
        assert_eq!(cpu_use(&first, &later, &later, QPC_HZ), None);
    }

    #[test]
    fn cycles_that_go_back_read_as_no_use() {
        let first = reading(0.0, 0);
        let prev = reading(1.0, 1_000_000);
        let now = reading(2.0, 10);
        assert_eq!(cpu_use(&first, &prev, &now, QPC_HZ), Some(0.0));
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    /// SG4 C4: the summary line the staged upgrade step reads (median of the written values, image-free).
    #[test]
    fn the_summary_names_the_target_and_the_written_rates() {
        let t = Target {
            pid: 4242,
            create_time: 1,
            session: 1,
        };
        let line = summary(&t, &[59.9, 60.0, 60.1, 30.0]);
        assert_eq!(
            line,
            "frame.fps written for PID 4242 of session 1: 4 s above 0, median 60.00, min 30.00, max 60.10"
        );
    }
}
