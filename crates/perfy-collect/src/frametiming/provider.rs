//! The frame-timing provider (source `presentmon`, entity `sys`, fast lane): once per second it takes the
//! frames the supervisor collected and writes their reduction (metrics.md, `frame.*`).
//!
//! - No target: no reading is written (the classifier sees no frame data, never zero load); only
//!   `frame.capture.rejected` when rows were dropped in that second (item 461), which neither the classifier nor
//!   the window takes for a capture.
//! - A target and a running child: the reduced values of the second, `frame.pid` (the target's process ID, which
//!   the classifier joins with the process rows of the same second), the child's CPU use and the rows rejected
//!   in the second. A second without frames writes nothing else of the frames, and `frame.fps` = 0 only once
//!   the capture is known to present nothing (FPS-GAP, BC-2733): PresentMon's redirected output arrives in
//!   bursts (0 to about 2 s of frames per second at a steady rate), so the first empty tick after a tick with
//!   frames, and the first [`START_HOLD_TICKS`] empty ticks after a child start, write no value (STALE).
//! - A target but no child (refused, not installed, backing off): `Absent` with the supervisor's reason, so the
//!   source shows Unavailable with that reason while the provider keeps being called.

use super::reduce::reduce;
use super::supervisor::{FrameTiming, Note, Report, Target};
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use crate::tsc::{Stamp, TscClock};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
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
    /// The capture child's CPU use per second.
    cpu: CaptureCpu,
    /// Rejected rows (dropped, foreign, overflow, unconfirmed) at the previous sample.
    last_rejected: u64,
    /// The `frame.fps` values above 0 written for the current target, until the summary (SG4 C4).
    written: Option<(Target, Vec<f64>)>,
    /// The empty ticks of the running child (FPS-GAP).
    empty: EmptyTicks,
}

/// Empty ticks after a tick with frames that write no `frame.fps` value: a tick between two bursts of
/// PresentMon's output reads no row although the target presented (FPS-GAP, BC-2733). The next empty tick
/// writes 0.
pub const HOLD_TICKS: u32 = 1;

/// Empty ticks after a child start, before its first row, that write no `frame.fps` value: PresentMon starts its
/// ETW session in about 2 s. A child that writes no row by then writes 0.
pub const START_HOLD_TICKS: u32 = 3;

/// The child the empty ticks are counted for, whether it delivered a row, and the empty ticks in a row.
#[derive(Debug, Default)]
struct EmptyTicks {
    /// The target and the supervisor's start count of the running child: a new value is a new child.
    child: Option<(Target, u64)>,
    framed: bool,
    run: u32,
}

impl EmptyTicks {
    /// Counts a tick of the child `child` (its target and start count) with or without frames; for a tick
    /// without frames, whether its `frame.fps` is held (no value) rather than 0.
    fn tick(&mut self, child: (Target, u64), frames: bool) -> bool {
        if self.child != Some(child) {
            *self = EmptyTicks {
                child: Some(child),
                ..EmptyTicks::default()
            };
        }
        if frames {
            self.framed = true;
            self.run = 0;
            return false;
        }
        self.run = self.run.saturating_add(1);
        let hold = if self.framed {
            HOLD_TICKS
        } else {
            START_HOLD_TICKS
        };
        self.run <= hold
    }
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
            cpu: CaptureCpu::default(),
            last_rejected: 0,
            written: None,
            empty: EmptyTicks::default(),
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

/// CPU use between `prev` and `now`, in logical processors: the cycles over the TSC frequency `tsc_hz` over the
/// QPC time. `None` when QPC did not advance or the result is not finite. Cycles, not the job's user and kernel
/// times: those are charged in whole 15.625 ms clock ticks, so a child that uses about 3 ms per second read 0
/// for seconds and then 1.56 %, above the 1.5 % budget (BC-87).
pub fn cpu_use(
    tsc_hz: f64,
    prev: &CpuReading,
    now: &CpuReading,
    qpc_frequency: u64,
) -> Option<f64> {
    let wall_qpc = now.qpc.checked_sub(prev.qpc).filter(|&d| d > 0)?;
    let wall_s = wall_qpc as f64 / qpc_frequency as f64;
    let cycles = now.cycles.saturating_sub(prev.cycles);
    let used = cycles as f64 / tsc_hz / wall_s;
    (used.is_finite() && used >= 0.0).then_some(used)
}

/// The capture child's CPU use per second (`frame.capture.cpu`): its cycles over the TSC frequency, calibrated
/// over the awake time since the start or the last resume ([`crate::tsc`]; the calibration from the provider's
/// first reading read 0.098-0.219 logical processors after a 12-day sleep, 66 to 142 times the use: LE-01,
/// BC-2680), over the QPC time since the previous reading.
#[derive(Debug, Default)]
pub struct CaptureCpu {
    clock: TscClock,
    last: Option<CpuReading>,
}

impl CaptureCpu {
    /// Takes the reading `now`: the CPU use since the previous reading, or `None` after a start or resume and at a
    /// reading whose interval spans a sleep.
    pub fn update(&mut self, now: CpuReading, qpc_frequency: u64) -> Option<f64> {
        let stamp = Stamp {
            tsc: now.tsc,
            qpc: now.qpc,
        };
        let hz = self.clock.observe(stamp, qpc_frequency);
        let used = self
            .last
            .zip(hz)
            .and_then(|(prev, hz)| cpu_use(hz, &prev, &now, qpc_frequency));
        self.last = Some(now);
        used
    }

    /// After a resume: no previous reading, a new calibration.
    pub fn restart(&mut self) {
        self.last = None;
        self.clock.restart();
    }
}

fn rejected(r: &Report) -> u64 {
    r.totals
        .parsed
        .dropped()
        .saturating_add(r.totals.foreign)
        .saturating_add(r.totals.overflow)
        .saturating_add(r.totals.unconfirmed)
        .saturating_add(r.totals.after_stop)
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
        // TSC and QPC are read together, now: the tick's scheduled QPC may be earlier than this call.
        let stamp = Stamp::now();
        let now = CpuReading {
            cycles: r.totals.cpu_cycles,
            tsc: stamp.tsc,
            qpc: stamp.qpc,
        };
        let cpu_use = self.cpu.update(now, ctx.qpc_frequency);
        let Some(target) = r.target else {
            // The rows rejected meanwhile are written with the next second that is written.
            if self.timing.target().is_some()
                && let Some((reason, detail)) = r.problem
            {
                return Err(ProviderError::Absent {
                    reason,
                    detail: perfy_model::sanitize::text(&detail, perfy_model::sanitize::MAX_DETAIL),
                });
            }
            // Item 461: the rows of a capture that stopped are counted in the second they were dropped.
            if rejected_delta > 0 {
                out.put(at("frame.capture.rejected"), rejected_delta as f64);
            }
            self.last_rejected = rejected_now;
            return Ok(());
        };
        self.last_rejected = rejected_now;
        let ms = |v: f64| v / 1000.0;
        out.put(at("frame.pid"), f64::from(target.pid));
        if let Some(c) = cpu_use {
            out.put(at("frame.capture.cpu"), c);
        }
        out.put(at("frame.capture.rejected"), rejected_delta as f64);
        let held = self
            .empty
            .tick((target, r.totals.starts), !r.rows.is_empty());
        match reduce(&r.rows) {
            None if held => out.invalid(at("frame.fps"), SampleFlags::STALE),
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

    /// After a resume the capture CPU restarts its deltas and its TSC calibration (LE-01).
    fn on_event(&mut self, event: &RuntimeEvent) {
        if matches!(event, RuntimeEvent::Resume) {
            self.cpu.restart();
        }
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
        asleep(seconds, 0.0, cycles)
    }

    /// A reading `awake` seconds of awake time and `slept` seconds of sleep after the start: QPC counts both, the
    /// TSC only the awake time.
    fn asleep(awake: f64, slept: f64, cycles: u64) -> CpuReading {
        CpuReading {
            cycles,
            tsc: (awake * TSC_HZ as f64) as u64,
            qpc: ((awake + slept) * QPC_HZ as f64) as u64,
        }
    }

    fn three_ms(c: Option<f64>) -> bool {
        c.is_some_and(|c| (c - 0.003).abs() < 1e-9)
    }

    #[test]
    fn a_child_using_three_ms_per_second_reads_three_thousandths_every_second() {
        let mut cpu = CaptureCpu::default();
        assert_eq!(
            cpu.update(reading(0.0, 0), QPC_HZ),
            None,
            "no previous reading"
        );
        // 3 ms of a 4 GHz core per second: 12 million cycles.
        for s in 1..10u64 {
            let c = cpu.update(reading(s as f64, s * 12_000_000), QPC_HZ);
            assert!(three_ms(c), "second {s}: {c:?}");
        }
    }

    #[test]
    fn no_value_without_a_calibration_interval_or_elapsed_time() {
        let mut cpu = CaptureCpu::default();
        assert_eq!(cpu.update(reading(1.0, 0), QPC_HZ), None);
        assert_eq!(cpu.update(reading(1.0, 5), QPC_HZ), None, "no time elapsed");
        assert_eq!(cpu.update(reading(2.0, 5), 0), None, "no QPC frequency");
    }

    #[test]
    fn cycles_that_go_back_read_as_no_use() {
        let mut cpu = CaptureCpu::default();
        cpu.update(reading(0.0, 0), QPC_HZ);
        cpu.update(reading(1.0, 1_000_000), QPC_HZ);
        assert_eq!(cpu.update(reading(2.0, 10), QPC_HZ), Some(0.0));
    }

    /// Regression (LE-01, BC-2680): a child using 3 ms per second reads 0.003 after a 12-day sleep, with the
    /// provider's Resume event and without it (the old calibration from the first reading read 66 to 142 times
    /// more). The tick that spans the sleep, or the first one after the resume, has no value.
    #[test]
    fn the_capture_cpu_is_right_after_a_sleep_with_or_without_a_resume_event() {
        let slept = 12.0 * 86_400.0;
        for resume_event in [true, false] {
            let mut p = FrameProvider::new(Arc::new(FrameTiming::idle_for_tests()));
            for s in 0..7_200u64 {
                p.cpu.update(reading(s as f64, s * 12_000_000), QPC_HZ);
            }
            if resume_event {
                p.on_event(&RuntimeEvent::Resume);
            }
            let cycles = |s: u64| s * 12_000_000;
            assert_eq!(
                p.cpu.update(asleep(7_200.0, slept, cycles(7_200)), QPC_HZ),
                None,
                "resume event {resume_event}"
            );
            for s in 7_201..7_800u64 {
                let c = p.cpu.update(asleep(s as f64, slept, cycles(s)), QPC_HZ);
                assert!(
                    three_ms(c),
                    "resume event {resume_event}, second {s}: {c:?}"
                );
            }
        }
    }

    /// Garbage (AGENTS.md §15): any readings and QPC frequencies give no value or a finite value of at least 0.
    #[test]
    fn any_readings_give_no_value_or_a_finite_use() {
        perfy_testkit::check("capture-cpu-garbage", 20_000, |rng, _| {
            let mut cpu = CaptureCpu::default();
            let edgy = |rng: &mut perfy_testkit::Rng| match rng.below(4) {
                0 => 0,
                1 => u64::MAX,
                _ => rng.next_u64(),
            };
            for _ in 0..rng.below(12) {
                let now = CpuReading {
                    cycles: edgy(rng),
                    tsc: edgy(rng),
                    qpc: edgy(rng),
                };
                let f = edgy(rng);
                if rng.chance(0.1) {
                    cpu.restart();
                }
                if let Some(c) = cpu.update(now, f)
                    && !(c.is_finite() && c >= 0.0)
                {
                    return Err(format!("{c} from {now:?} at {f}"));
                }
            }
            Ok(())
        });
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
