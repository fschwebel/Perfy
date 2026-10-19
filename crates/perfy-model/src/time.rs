//! Time base.
//!
//! Stored timestamps are microseconds since the Unix epoch in UTC, taken at the *scheduled* tick. Rates
//! and intervals come from the monotonic performance counter (QPC) or a source's own clock, never from
//! wall-clock differences. Wall-clock steps (manual changes, resynchronization) are detected by comparing
//! UTC and QPC progress. Time is always an injected input ([`Clock`]); tests use [`ManualClock`].

use std::sync::Mutex;

/// Microseconds since 1970-01-01T00:00:00Z.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_micros(us: i64) -> Timestamp {
        Timestamp(us)
    }

    pub const fn from_secs(secs: i64) -> Timestamp {
        Timestamp(secs.saturating_mul(1_000_000))
    }

    pub const fn micros(self) -> i64 {
        self.0
    }

    pub fn checked_add_micros(self, us: i64) -> Option<Timestamp> {
        self.0.checked_add(us).map(Timestamp)
    }

    /// Signed difference `self - earlier` in microseconds (saturating).
    pub fn micros_since(self, earlier: Timestamp) -> i64 {
        self.0.saturating_sub(earlier.0)
    }
}

/// A reading of the monotonic performance counter (ticks at [`Clock::qpc_frequency`] per second).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QpcInstant(pub u64);

/// Microseconds between two QPC readings (`later` before `earlier` yields a negative value).
/// Uses 128-bit arithmetic, so any tick values and frequencies are handled without overflow.
pub fn qpc_micros_between(earlier: QpcInstant, later: QpcInstant, frequency: u64) -> i64 {
    if frequency == 0 {
        return 0;
    }
    let (sign, delta) = if later.0 >= earlier.0 {
        (1i128, later.0 - earlier.0)
    } else {
        (-1i128, earlier.0 - later.0)
    };
    let us = i128::from(delta) * 1_000_000 / i128::from(frequency) * sign;
    us.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// Source of the current time. Production uses the system clock (perfy-win); tests use [`ManualClock`].
pub trait Clock: Send + Sync {
    fn now_utc(&self) -> Timestamp;
    fn now_qpc(&self) -> QpcInstant;
    /// QPC ticks per second (constant for the life of the system).
    fn qpc_frequency(&self) -> u64;
}

/// A clock that only moves when told to.
#[derive(Debug)]
pub struct ManualClock {
    state: Mutex<(Timestamp, QpcInstant)>,
    frequency: u64,
}

impl ManualClock {
    /// QPC frequency of 10 MHz, as on current Windows systems.
    pub const FREQUENCY: u64 = 10_000_000;

    pub fn new(utc: Timestamp) -> ManualClock {
        ManualClock {
            state: Mutex::new((utc, QpcInstant(1_000_000_000))),
            frequency: Self::FREQUENCY,
        }
    }

    fn update(&self, utc_us: i64, qpc_us: i64) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.0 = Timestamp(s.0.0.saturating_add(utc_us));
        let ticks = i128::from(qpc_us) * i128::from(self.frequency) / 1_000_000;
        let new = i128::from(s.1.0) + ticks;
        s.1 = QpcInstant(new.clamp(0, i128::from(u64::MAX)) as u64);
    }

    /// Normal passage of time: wall clock and QPC both advance.
    pub fn advance_micros(&self, us: i64) {
        self.update(us, us.max(0));
    }

    /// A wall-clock step (manual change or resynchronization): only UTC moves.
    pub fn step_utc_micros(&self, us: i64) {
        self.update(us, 0);
    }
}

impl Clock for ManualClock {
    fn now_utc(&self) -> Timestamp {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).0
    }

    fn now_qpc(&self) -> QpcInstant {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).1
    }

    fn qpc_frequency(&self) -> u64 {
        self.frequency
    }
}

/// Scheduled ticks: whole multiples of `period` microseconds since the epoch (UTC-aligned).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickGrid {
    period_us: i64,
}

impl TickGrid {
    pub fn new(period_us: i64) -> Option<TickGrid> {
        (period_us > 0).then_some(TickGrid { period_us })
    }

    pub fn period_micros(self) -> i64 {
        self.period_us
    }

    /// The latest tick at or before `t`, or `None` if that tick is not representable (only possible
    /// within one period of the oldest representable time).
    pub fn at_or_before(self, t: Timestamp) -> Option<Timestamp> {
        t.0.checked_sub(t.0.rem_euclid(self.period_us))
            .map(Timestamp)
    }

    /// The first tick strictly after `t`, or `None` if that tick is not representable.
    pub fn after(self, t: Timestamp) -> Option<Timestamp> {
        self.at_or_before(t)?
            .0
            .checked_add(self.period_us)
            .map(Timestamp)
    }

    pub fn is_on_grid(self, t: Timestamp) -> bool {
        t.0.rem_euclid(self.period_us) == 0
    }
}

/// Result of feeding one (UTC, QPC) observation to a [`StepDetector`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    First,
    Normal,
    /// The wall clock moved by `delta_micros` more than the monotonic clock did.
    Step {
        delta_micros: i64,
    },
}

/// Detects wall-clock steps: |ΔUTC − ΔQPC| above a threshold between consecutive observations.
#[derive(Debug, Clone)]
pub struct StepDetector {
    last: Option<(Timestamp, QpcInstant)>,
    frequency: u64,
    threshold_us: i64,
}

impl StepDetector {
    /// Default threshold: one second.
    pub const DEFAULT_THRESHOLD_US: i64 = 1_000_000;

    pub fn new(frequency: u64, threshold_us: i64) -> StepDetector {
        StepDetector {
            last: None,
            frequency,
            threshold_us,
        }
    }

    pub fn observe(&mut self, utc: Timestamp, qpc: QpcInstant) -> Observation {
        let result = match self.last {
            None => Observation::First,
            Some((last_utc, last_qpc)) => {
                let d_utc = utc.micros_since(last_utc);
                let d_qpc = qpc_micros_between(last_qpc, qpc, self.frequency);
                let skew = d_utc.saturating_sub(d_qpc);
                if skew.unsigned_abs() > self.threshold_us.unsigned_abs() {
                    Observation::Step { delta_micros: skew }
                } else {
                    Observation::Normal
                }
            }
        };
        self.last = Some((utc, qpc));
        result
    }
}

/// Identifies one collection session: when the machine booted and when the collector started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId {
    pub boot: Timestamp,
    pub start: Timestamp,
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    const DAY_US: i64 = 86_400_000_000;

    #[test]
    fn grid_aligns_to_whole_periods_including_before_the_epoch() {
        let g = TickGrid::new(1_000_000).expect("positive period");
        assert_eq!(
            g.at_or_before(Timestamp(2_500_000)),
            Some(Timestamp(2_000_000))
        );
        assert_eq!(g.after(Timestamp(2_000_000)), Some(Timestamp(3_000_000)));
        assert_eq!(g.at_or_before(Timestamp(-1)), Some(Timestamp(-1_000_000)));
        assert!(g.is_on_grid(Timestamp(-3_000_000)));
        assert!(TickGrid::new(0).is_none());
    }

    /// Regression (SG0 review R-17): extreme timestamps used to overflow and panic, also in release
    /// builds (overflow checks are on).
    #[test]
    fn extreme_timestamps_give_none_instead_of_panicking() {
        let g = TickGrid::new(3).expect("positive period");
        assert_eq!(g.at_or_before(Timestamp(i64::MIN)), None);
        assert_eq!(g.after(Timestamp(i64::MIN)), None);
        assert_eq!(g.after(Timestamp(i64::MAX)), None);
        let max_tick = i64::MAX - i64::MAX.rem_euclid(3);
        assert_eq!(
            g.at_or_before(Timestamp(i64::MAX)),
            Some(Timestamp(max_tick))
        );
        let one = TickGrid::new(1).expect("positive period");
        assert_eq!(
            one.at_or_before(Timestamp(i64::MIN)),
            Some(Timestamp(i64::MIN))
        );
    }

    #[test]
    fn grid_properties_hold_for_random_times_and_periods() {
        check("tick-grid", 20_000, |rng, _| {
            let period = rng.range_i64(1, DAY_US);
            let g = TickGrid::new(period).ok_or("period")?;
            let t = if rng.chance(0.1) {
                Timestamp(rng.edgy_i64())
            } else {
                Timestamp(rng.range_i64(-100 * DAY_US, 100 * DAY_US))
            };
            match (g.at_or_before(t), g.after(t)) {
                (Some(floor), Some(next)) => {
                    if floor > t
                        || next <= t
                        || next.0 - floor.0 != period
                        || !g.is_on_grid(floor)
                        || !g.is_on_grid(next)
                    {
                        return Err(format!(
                            "period {period} t {t:?} floor {floor:?} next {next:?}"
                        ));
                    }
                }
                (Some(floor), None) => {
                    if floor > t || floor.0.checked_add(period).is_some() {
                        return Err(format!(
                            "period {period} t {t:?}: next tick is representable"
                        ));
                    }
                }
                (None, _) => {
                    if t.0.checked_sub(t.0.rem_euclid(period)).is_some() {
                        return Err(format!(
                            "period {period} t {t:?}: floor tick is representable"
                        ));
                    }
                }
            }
            Ok(())
        });
    }

    #[test]
    fn qpc_conversion_is_exact_and_overflow_free() {
        let f = 10_000_000;
        assert_eq!(
            qpc_micros_between(QpcInstant(0), QpcInstant(10_000_000), f),
            1_000_000
        );
        assert_eq!(qpc_micros_between(QpcInstant(10), QpcInstant(0), f), -1);
        assert_eq!(
            qpc_micros_between(QpcInstant(0), QpcInstant(u64::MAX), f),
            1_844_674_407_370_955_161
        );
        assert_eq!(qpc_micros_between(QpcInstant(0), QpcInstant(5), 0), 0);
    }

    #[test]
    fn steps_are_detected_both_ways_and_normal_time_is_not() {
        let clock = ManualClock::new(Timestamp::from_secs(1_790_000_000));
        let mut d = StepDetector::new(clock.qpc_frequency(), StepDetector::DEFAULT_THRESHOLD_US);
        assert_eq!(
            d.observe(clock.now_utc(), clock.now_qpc()),
            Observation::First
        );
        clock.advance_micros(1_000_000);
        assert_eq!(
            d.observe(clock.now_utc(), clock.now_qpc()),
            Observation::Normal
        );
        clock.step_utc_micros(3_600_000_000);
        assert_eq!(
            d.observe(clock.now_utc(), clock.now_qpc()),
            Observation::Step {
                delta_micros: 3_600_000_000
            }
        );
        clock.step_utc_micros(-7_200_000_000);
        assert_eq!(
            d.observe(clock.now_utc(), clock.now_qpc()),
            Observation::Step {
                delta_micros: -7_200_000_000
            }
        );
        clock.advance_micros(1_000_000);
        clock.step_utc_micros(900_000); // below the one-second threshold
        assert_eq!(
            d.observe(clock.now_utc(), clock.now_qpc()),
            Observation::Normal
        );
    }

    #[test]
    fn manual_clock_moves_only_when_told() {
        let clock = ManualClock::new(Timestamp::from_secs(10));
        let (u0, q0) = (clock.now_utc(), clock.now_qpc());
        assert_eq!((clock.now_utc(), clock.now_qpc()), (u0, q0));
        clock.advance_micros(250_000);
        assert_eq!(clock.now_utc().micros_since(u0), 250_000);
        assert_eq!(
            qpc_micros_between(q0, clock.now_qpc(), clock.qpc_frequency()),
            250_000
        );
    }
}
