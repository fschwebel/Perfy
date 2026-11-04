//! The time-stamp counter's frequency, calibrated against QPC over awake time only (LE-01, BC-2680).
//!
//! CPU cycle counts (`QueryProcessCycleTime`, the frame-capture child's cycles) are in TSC ticks: their increase
//! over the TSC frequency is CPU time. The frequency is calibrated against QPC: the TSC ticks from an anchor
//! reading to the current one over the QPC seconds between them, which gets more accurate with every reading.
//! QPC counts a sleep and the TSC does not (measured on this machine: after a 12-day sleep the collector's own CPU
//! time read 66 to 142 times too high, live audit LE-01), so the anchor must never lie before a sleep. The
//! calibration starts again:
//! - after a resume ([`TscClock::restart`], from the provider's `RuntimeEvent::Resume`);
//! - at a reading whose interval since the previous reading disagrees with the calibrated rate by more than
//!   [`MAX_DISAGREEMENT_S`] (a sleep the provider was not told about, or a calibration made across one), or whose
//!   TSC or QPC went back (a counter reset by the firmware at a resume).
//!
//! The frequency is never 0, negative, infinite or NaN; a QPC frequency of 0 gives no frequency.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

/// One reading of the time-stamp counter and QPC, taken one right after the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub tsc: u64,
    pub qpc: u64,
}

impl Stamp {
    /// Reads QPC and then the TSC, with nothing between them.
    pub fn now() -> Stamp {
        let qpc = perfy_win::clock::qpc_now();
        let tsc = perfy_win::selfproc::tsc();
        Stamp { tsc, qpc }
    }
}

/// Seconds by which the QPC time and the TSC time (at the calibrated rate) of one interval may differ before the
/// calibration starts again [P]. A sleep lasts seconds; the two reads of a stamp are microseconds apart, and a read
/// preempted between them shifts one interval by milliseconds.
pub const MAX_DISAGREEMENT_S: f64 = 1.0;

/// TSC ticks per second over `from` to `to`: `None` when either counter did not advance, or when the result is not
/// a finite positive number (a QPC frequency of 0).
fn rate(from: Stamp, to: Stamp, qpc_frequency: u64) -> Option<f64> {
    let dq = to.qpc.checked_sub(from.qpc).filter(|&d| d > 0)?;
    let dt = to.tsc.checked_sub(from.tsc).filter(|&d| d > 0)?;
    let hz = dt as f64 * qpc_frequency as f64 / dq as f64;
    (hz.is_finite() && hz > 0.0).then_some(hz)
}

/// The TSC frequency, calibrated over the awake time since the last restart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TscClock {
    /// The first reading since the last restart.
    anchor: Option<Stamp>,
    /// The previous reading.
    last: Option<Stamp>,
}

impl TscClock {
    pub const fn new() -> TscClock {
        TscClock {
            anchor: None,
            last: None,
        }
    }

    /// Starts the calibration again at the next reading (after a resume: the time slept is not in the TSC).
    pub fn restart(&mut self) {
        *self = TscClock::new();
    }

    /// Takes the reading `now` and returns the TSC frequency from the anchor to it. `None` at the first reading
    /// after a start or restart, while no counter advanced, and at a reading whose interval since the previous one
    /// spans a sleep or a counter reset: the calibration then starts again at `now`, so the interval is never part
    /// of it.
    pub fn observe(&mut self, now: Stamp, qpc_frequency: u64) -> Option<f64> {
        let (Some(anchor), Some(last)) = (self.anchor, self.last) else {
            self.anchor = Some(now);
            self.last = Some(now);
            return None;
        };
        self.last = Some(now);
        if !agrees(anchor, last, now, qpc_frequency) {
            self.anchor = Some(now);
            return None;
        }
        rate(anchor, now, qpc_frequency)
    }
}

/// True when the interval from `last` to `now` fits the rate calibrated from `anchor` to `last`: neither counter
/// went back, and (once a rate exists) the interval's QPC seconds and TSC seconds differ by at most
/// [`MAX_DISAGREEMENT_S`]. Without a rate (the first interval after a restart) only the direction is checked.
fn agrees(anchor: Stamp, last: Stamp, now: Stamp, qpc_frequency: u64) -> bool {
    let (Some(dq), Some(dt)) = (now.qpc.checked_sub(last.qpc), now.tsc.checked_sub(last.tsc))
    else {
        return false;
    };
    let Some(hz) = rate(anchor, last, qpc_frequency) else {
        return true;
    };
    // `rate` gave a finite positive rate, so the QPC frequency is above 0 and both divisions are finite.
    let qpc_s = dq as f64 / qpc_frequency as f64;
    let tsc_s = dt as f64 / hz;
    (qpc_s - tsc_s).abs() <= MAX_DISAGREEMENT_S
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    const QPC_HZ: u64 = 10_000_000;
    const TSC_HZ: f64 = 4.3e9;

    /// The stamp `awake_s` seconds of awake time and `slept_s` seconds of sleep after the start: QPC counts both,
    /// the TSC only the awake time.
    fn stamp(awake_s: f64, slept_s: f64) -> Stamp {
        Stamp {
            tsc: (awake_s * TSC_HZ) as u64,
            qpc: ((awake_s + slept_s) * QPC_HZ as f64) as u64,
        }
    }

    fn close(hz: Option<f64>) -> bool {
        hz.is_some_and(|hz| (hz - TSC_HZ).abs() < 1.0)
    }

    #[test]
    fn the_frequency_is_calibrated_from_the_first_reading() {
        let mut c = TscClock::new();
        assert_eq!(c.observe(stamp(0.0, 0.0), QPC_HZ), None, "no interval yet");
        for s in 1..100 {
            assert!(
                close(c.observe(stamp(f64::from(s), 0.0), QPC_HZ)),
                "second {s}"
            );
        }
    }

    /// LE-01: a 12-day sleep without a restart: the interval that spans it gives no frequency and the calibration
    /// starts again after it, so the next frequencies are right (the old anchor gave 4.3 GHz / 142).
    #[test]
    fn a_sleep_the_clock_was_not_told_about_restarts_the_calibration() {
        let mut c = TscClock::new();
        let slept = 12.0 * 86_400.0;
        for s in 0..7_200 {
            c.observe(stamp(f64::from(s), 0.0), QPC_HZ);
        }
        assert_eq!(
            c.observe(stamp(7_200.0, slept), QPC_HZ),
            None,
            "spans the sleep"
        );
        for s in 7_201..7_300 {
            let hz = c.observe(stamp(f64::from(s), slept), QPC_HZ);
            assert!(close(hz), "second {s} after the wake: {hz:?}");
        }
    }

    /// A calibration made across a sleep (the sleep fell into the first interval): the next interval disagrees
    /// with it and the calibration starts again, so only that one frequency was wrong.
    #[test]
    fn a_calibration_made_across_a_sleep_is_dropped_at_the_next_interval() {
        let mut c = TscClock::new();
        c.observe(stamp(0.0, 0.0), QPC_HZ);
        let wrong = c.observe(stamp(1.0, 600.0), QPC_HZ).unwrap();
        assert!(wrong < TSC_HZ / 500.0, "{wrong}");
        assert_eq!(c.observe(stamp(2.0, 600.0), QPC_HZ), None, "disagrees");
        assert!(close(c.observe(stamp(3.0, 600.0), QPC_HZ)));
    }

    #[test]
    fn a_restart_takes_the_next_reading_as_the_anchor() {
        let mut c = TscClock::new();
        for s in 0..10 {
            c.observe(stamp(f64::from(s), 0.0), QPC_HZ);
        }
        c.restart();
        assert_eq!(c.observe(stamp(10.0, 3_600.0), QPC_HZ), None);
        assert!(close(c.observe(stamp(11.0, 3_600.0), QPC_HZ)));
    }

    /// A TSC reset at a resume (the counter went back) or a QPC that went back: no frequency, then a new
    /// calibration from that reading.
    #[test]
    fn a_counter_that_goes_back_restarts_the_calibration() {
        let mut c = TscClock::new();
        for s in 0..10 {
            c.observe(stamp(f64::from(s), 0.0), QPC_HZ);
        }
        let reset = Stamp {
            tsc: 1_000,
            qpc: stamp(10.0, 60.0).qpc,
        };
        assert_eq!(c.observe(reset, QPC_HZ), None);
        let after = Stamp {
            tsc: 1_000 + TSC_HZ as u64,
            qpc: reset.qpc + QPC_HZ,
        };
        assert!(close(c.observe(after, QPC_HZ)));
        let back = Stamp {
            tsc: after.tsc + 1,
            qpc: 5,
        };
        assert_eq!(c.observe(back, QPC_HZ), None);
    }

    /// A long interval that both counters agree on (a late tick) keeps the calibration.
    #[test]
    fn a_long_awake_interval_keeps_the_calibration() {
        let mut c = TscClock::new();
        c.observe(stamp(0.0, 0.0), QPC_HZ);
        c.observe(stamp(1.0, 0.0), QPC_HZ);
        assert!(close(c.observe(stamp(301.0, 0.0), QPC_HZ)));
    }

    /// Garbage (AGENTS.md §15): any sequence of readings and frequencies, extreme values included, gives either no
    /// frequency or a finite positive one, and never panics.
    #[test]
    fn any_readings_give_no_frequency_or_a_finite_positive_one() {
        perfy_testkit::check("tsc-clock-garbage", 20_000, |rng, _| {
            let mut c = TscClock::new();
            let edgy = |rng: &mut perfy_testkit::Rng| match rng.below(5) {
                0 => 0,
                1 => u64::MAX,
                2 => rng.below(1_000),
                _ => rng.next_u64(),
            };
            for _ in 0..rng.below(20) {
                let now = Stamp {
                    tsc: edgy(rng),
                    qpc: edgy(rng),
                };
                let f = edgy(rng);
                if rng.chance(0.1) {
                    c.restart();
                }
                if let Some(hz) = c.observe(now, f)
                    && !(hz.is_finite() && hz > 0.0)
                {
                    return Err(format!("{hz} from {now:?} at {f}"));
                }
            }
            Ok(())
        });
    }

    #[test]
    fn a_zero_qpc_frequency_gives_no_frequency() {
        let mut c = TscClock::new();
        for s in 0..5 {
            assert_eq!(c.observe(stamp(f64::from(s), 0.0), 0), None);
        }
    }

    /// The two reads of a stamp are adjacent and both counters advance.
    #[test]
    fn os_stamps_advance_together() {
        let a = Stamp::now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = Stamp::now();
        assert!(b.qpc > a.qpc && b.tsc > a.tsc, "{a:?} {b:?}");
    }
}
