//! Tick scheduling of a lane (docs/design/sensors.md sections 14 and 15).
//!
//! Ticks are whole multiples of the lane period in UTC. A lane waits for the next tick with a [`Ticker`],
//! then runs the latest tick at or before the current time: ticks missed while the lane was busy, suspended
//! or late are skipped and counted, never replayed. A backward wall-clock step past the last tick re-aligns the
//! schedule to the new time (the assembler then drops frames until UTC passes the last stored tick).
//!
//! [`SystemTicker`] waits on the monotonic clock, so a wall-clock step during a wait does not stretch it, and it
//! sleeps until the tick is due: a lane with nothing due does not wake up (item 255; it woke every 100 ms
//! before). [`ManualTicker`] lets tests move a [`ManualClock`] and wake the lanes deterministically. [`QpcClock`]
//! is the production clock (raw QPC and precise UTC from perfy-win); [`StdClock`] is a standard-library clock
//! whose monotonic readings are not raw QPC values.

use perfy_model::time::{
    Clock, ManualClock, Observation, QpcInstant, StepDetector, TickGrid, Timestamp,
    qpc_micros_between,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The production clock: raw QPC readings (comparable with QPC stamps from other processes) and UTC from
/// `GetSystemTimePreciseAsFileTime`. The frequency is read once.
#[derive(Debug, Clone, Copy)]
pub struct QpcClock {
    frequency: u64,
}

impl QpcClock {
    pub fn new() -> QpcClock {
        QpcClock {
            frequency: perfy_win::clock::qpc_frequency(),
        }
    }
}

impl Default for QpcClock {
    fn default() -> QpcClock {
        QpcClock::new()
    }
}

impl Clock for QpcClock {
    fn now_utc(&self) -> Timestamp {
        Timestamp::from_micros(perfy_win::clock::utc_now_micros())
    }

    fn now_qpc(&self) -> QpcInstant {
        QpcInstant(perfy_win::clock::qpc_now())
    }

    fn qpc_frequency(&self) -> u64 {
        self.frequency
    }
}

/// A clock from the standard library: UTC from `SystemTime`, the monotonic reading from `Instant` (QPC on
/// Windows) as 100 ns ticks since the clock was created. These readings are not raw QPC values, so they must
/// not be compared with QPC stamps from other processes (perfy-win provides that clock).
#[derive(Debug)]
pub struct StdClock {
    base: Instant,
}

impl StdClock {
    /// Ticks per second of [`Clock::now_qpc`].
    pub const FREQUENCY: u64 = 10_000_000;

    pub fn new() -> StdClock {
        StdClock {
            base: Instant::now(),
        }
    }
}

impl Default for StdClock {
    fn default() -> StdClock {
        StdClock::new()
    }
}

impl Clock for StdClock {
    fn now_utc(&self) -> Timestamp {
        let us = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_micros()).unwrap_or(i64::MAX),
            Err(e) => i64::try_from(e.duration().as_micros()).map_or(i64::MIN, |us| -us),
        };
        Timestamp::from_micros(us)
    }

    fn now_qpc(&self) -> QpcInstant {
        QpcInstant(u64::try_from(self.base.elapsed().as_nanos() / 100).unwrap_or(u64::MAX))
    }

    fn qpc_frequency(&self) -> u64 {
        StdClock::FREQUENCY
    }
}

/// What a lane does after waking up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wake {
    /// The tick to run now, or `None` if the current time holds no new tick.
    pub tick: Option<Timestamp>,
    /// Ticks skipped between the previous tick and this one.
    pub skipped: u64,
    /// A wall-clock step detected since the previous wake-up, in microseconds.
    pub step_us: Option<i64>,
}

/// The tick schedule of one lane.
#[derive(Debug, Clone)]
pub struct Schedule {
    grid: TickGrid,
    last: Option<Timestamp>,
    detector: StepDetector,
    frequency: u64,
}

impl Schedule {
    pub fn new(grid: TickGrid, qpc_frequency: u64) -> Schedule {
        Schedule {
            grid,
            last: None,
            detector: StepDetector::new(qpc_frequency, StepDetector::DEFAULT_THRESHOLD_US),
            frequency: qpc_frequency,
        }
    }

    /// After a resume: the next tick is the first one at or after `utc` (a tick already in progress is
    /// skipped), the ticks missed in sleep are not counted, and step detection starts over (the sleep is not
    /// a wall-clock step).
    pub fn realign(&mut self, utc: Timestamp) {
        self.last = utc
            .checked_add_micros(-1)
            .and_then(|t| self.grid.at_or_before(t));
        self.restart_detection();
    }

    /// While suspended: no tick runs; the next target is the first tick after `utc`.
    pub fn skip_until(&mut self, utc: Timestamp) {
        self.last = self.grid.at_or_before(utc);
        self.restart_detection();
    }

    fn restart_detection(&mut self) {
        self.detector = StepDetector::new(self.frequency, StepDetector::DEFAULT_THRESHOLD_US);
    }

    /// Continues after `last` (a lane restarted by the watchdog keeps its predecessor's timeline).
    pub fn resume_after(mut self, last: Option<Timestamp>) -> Schedule {
        self.last = last;
        self
    }

    pub fn last(&self) -> Option<Timestamp> {
        self.last
    }

    /// The tick to wait for: the first tick at or after `now` that is after the last tick run.
    pub fn target(&self, now: Timestamp) -> Option<Timestamp> {
        let ceil = if self.grid.is_on_grid(now) {
            now
        } else {
            self.grid.after(now)?
        };
        match self.last {
            Some(last) if ceil <= last => self.grid.after(last),
            _ => Some(ceil),
        }
    }

    /// Called when the wait for [`Schedule::target`] ends: picks the tick to run.
    pub fn on_wake(&mut self, utc: Timestamp, qpc: QpcInstant) -> Wake {
        let step_us = match self.detector.observe(utc, qpc) {
            Observation::Step { delta_micros } => Some(delta_micros),
            Observation::First | Observation::Normal => None,
        };
        if step_us.is_some_and(|d| d < 0) && self.last.is_some_and(|l| utc <= l) {
            self.last = None;
        }
        let tick = self
            .grid
            .at_or_before(utc)
            .filter(|t| self.last.is_none_or(|l| *t > l));
        let skipped = match (tick, self.last) {
            (Some(t), Some(l)) => {
                let periods = t.micros_since(l) / self.grid.period_micros();
                u64::try_from(periods.saturating_sub(1)).unwrap_or(0)
            }
            _ => 0,
        };
        if tick.is_some() {
            self.last = tick;
        }
        Wake {
            tick,
            skipped,
            step_us,
        }
    }
}

/// Blocks a lane until its next tick.
pub trait Ticker: Send + Sync {
    /// Waits until the clock reaches `deadline` (UTC); returns `false` as soon as `stop` is set. May return
    /// `true` early after [`Ticker::wake`]: the lane then re-checks its events and its schedule.
    fn wait_until(&self, deadline: Timestamp, stop: &AtomicBool) -> bool;
    /// Wakes every waiter so that it re-checks `stop` and the lifecycle events. A stop request is followed by a
    /// `wake()`: a waiter is not expected to notice the flag by itself.
    fn wake(&self);
    /// Whether the clock of this ticker runs by itself, as real time does: a thread may then sleep until a time
    /// of that clock without re-reading it meanwhile. `false` (the default): the clock is moved from outside
    /// (tests, a replay at full speed), so a thread that waits for a time of it re-reads it at short intervals.
    fn real_time(&self) -> bool {
        false
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Production ticker: converts the remaining UTC time to a monotonic deadline and sleeps on a condition
/// variable until it is due (item 255: one sleep per tick, where a lane woke every 100 ms before).
/// [`Ticker::wake`] ends every wait early (`true`, or `false` when stopping), so that a lane re-reads UTC
/// after a resume or a lifecycle event; a sleep is never longer than [`SystemTicker::RECHECK`].
pub struct SystemTicker {
    clock: Arc<dyn Clock>,
    /// Incremented by every `wake()`.
    lock: Mutex<u64>,
    cv: Condvar,
    recheck: Duration,
    /// Sleeps started by the waiters since the ticker was created.
    sleeps: AtomicU64,
}

impl SystemTicker {
    /// The longest single sleep of a waiter. A stop, a lifecycle event and a resume wake the waiters
    /// ([`Ticker::wake`]); this bound covers time that passes without such a wake while the sleep does not
    /// count it: a timed wait on Windows 8 and later leaves out the time the system spends in a low-power
    /// state (documented for `WaitForSingleObject`), and the monotonic clock counts it. A waiter then runs at
    /// most this long after its tick was due, instead of one whole remaining wait later (up to the period of
    /// a slow lane). A lane with a period up to this bound sleeps once per tick.
    pub const RECHECK: Duration = Duration::from_secs(5);

    pub fn new(clock: Arc<dyn Clock>) -> SystemTicker {
        SystemTicker::with_recheck(clock, SystemTicker::RECHECK)
    }

    /// A ticker whose waiters re-read the clock at least every `recheck` (at least 1 ms).
    pub fn with_recheck(clock: Arc<dyn Clock>, recheck: Duration) -> SystemTicker {
        SystemTicker {
            clock,
            lock: Mutex::new(0),
            cv: Condvar::new(),
            recheck: recheck.max(Duration::from_millis(1)),
            sleeps: AtomicU64::new(0),
        }
    }

    /// Sleeps started by the waiters so far: with nothing to wake them, one per tick waited for (and one per
    /// [`SystemTicker::RECHECK`] of a longer wait).
    pub fn sleeps(&self) -> u64 {
        self.sleeps.load(Ordering::Relaxed)
    }
}

impl Ticker for SystemTicker {
    fn wait_until(&self, deadline: Timestamp, stop: &AtomicBool) -> bool {
        let remaining = deadline.micros_since(self.clock.now_utc());
        let start = self.clock.now_qpc();
        let frequency = self.clock.qpc_frequency();
        let recheck_us = i64::try_from(self.recheck.as_micros()).unwrap_or(i64::MAX);
        let mut guard = lock(&self.lock);
        let generation = *guard;
        loop {
            // Both are read under the lock that `wake()` takes, so a stop or a wake that comes after this
            // check finds the waiter asleep and wakes it: no stop is missed between the check and the sleep.
            if stop.load(Ordering::SeqCst) {
                return false;
            }
            if *guard != generation {
                return true;
            }
            let left = remaining.saturating_sub(qpc_micros_between(
                start,
                self.clock.now_qpc(),
                frequency,
            ));
            if left <= 0 {
                return true;
            }
            let chunk = Duration::from_micros(left.clamp(1, recheck_us.max(1)).unsigned_abs());
            self.sleeps.fetch_add(1, Ordering::Relaxed);
            guard = self
                .cv
                .wait_timeout(guard, chunk)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    fn wake(&self) {
        let mut guard = lock(&self.lock);
        *guard = guard.wrapping_add(1);
        self.cv.notify_all();
    }

    fn real_time(&self) -> bool {
        true
    }
}

/// Test and replay ticker: time moves only through [`ManualTicker::advance_micros`]. [`Ticker::wake`] only
/// makes waiters re-check `stop`: lanes see new events when the clock reaches their deadline.
pub struct ManualTicker {
    clock: Arc<ManualClock>,
    /// Deadlines of the lanes blocked in `wait_until`.
    waiting: Mutex<Vec<Timestamp>>,
    cv: Condvar,
}

impl ManualTicker {
    pub fn new(clock: Arc<ManualClock>) -> ManualTicker {
        ManualTicker {
            clock,
            waiting: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        }
    }

    pub fn clock(&self) -> &Arc<ManualClock> {
        &self.clock
    }

    /// Advances the clock (UTC and QPC) and wakes the lanes.
    pub fn advance_micros(&self, us: i64) {
        let _guard = lock(&self.waiting);
        self.clock.advance_micros(us);
        self.cv.notify_all();
    }

    /// Blocks until at least `lanes` lanes wait for a tick still in the future (they finished their
    /// current tick), or `timeout` passes; returns whether they did.
    pub fn wait_for_idle(&self, lanes: usize, timeout: Duration) -> bool {
        let guard = lock(&self.waiting);
        let idle = |w: &mut Vec<Timestamp>| {
            let now = self.clock.now_utc();
            w.iter().filter(|d| **d > now).count() >= lanes
        };
        let (mut guard, _) = self
            .cv
            .wait_timeout_while(guard, timeout, |w| !idle(w))
            .unwrap_or_else(|p| p.into_inner());
        idle(&mut guard)
    }
}

impl Ticker for ManualTicker {
    fn wait_until(&self, deadline: Timestamp, stop: &AtomicBool) -> bool {
        let mut waiting = lock(&self.waiting);
        let mut counted = false;
        let result = loop {
            if stop.load(Ordering::SeqCst) {
                break false;
            }
            if self.clock.now_utc() >= deadline {
                break true;
            }
            if !counted {
                waiting.push(deadline);
                counted = true;
                self.cv.notify_all();
            }
            waiting = self
                .cv
                .wait_timeout(waiting, Duration::from_millis(50))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        };
        if counted && let Some(i) = waiting.iter().position(|d| *d == deadline) {
            waiting.swap_remove(i);
        }
        result
    }

    fn wake(&self) {
        let _guard = lock(&self.waiting);
        self.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000;
    const T0: i64 = 1_790_157_600 * S;

    fn at(us: i64) -> Timestamp {
        Timestamp::from_micros(T0 + us)
    }

    fn schedule() -> (Schedule, ManualClock) {
        let clock = ManualClock::new(at(400_000));
        let grid = TickGrid::new(S).expect("period");
        (Schedule::new(grid, clock.qpc_frequency()), clock)
    }

    fn wake(s: &mut Schedule, c: &ManualClock) -> Wake {
        s.on_wake(c.now_utc(), c.now_qpc())
    }

    #[test]
    fn the_first_tick_is_the_next_whole_second() {
        let (mut s, c) = schedule();
        assert_eq!(s.target(c.now_utc()), Some(at(S)));
        c.advance_micros(600_000);
        let w = wake(&mut s, &c);
        assert_eq!((w.tick, w.skipped, w.step_us), (Some(at(S)), 0, None));
        assert_eq!(
            s.target(c.now_utc()),
            Some(at(2 * S)),
            "never the same tick twice"
        );
    }

    #[test]
    fn a_late_wake_up_runs_the_latest_tick_and_skips_the_missed_ones() {
        let (mut s, c) = schedule();
        c.advance_micros(600_000);
        wake(&mut s, &c);
        c.advance_micros(3_250_000); // busy or suspended past three ticks
        let w = wake(&mut s, &c);
        assert_eq!((w.tick, w.skipped), (Some(at(4 * S)), 2));
        assert_eq!(s.target(c.now_utc()), Some(at(5 * S)));
    }

    #[test]
    fn an_early_wake_up_runs_nothing() {
        let (mut s, c) = schedule();
        c.advance_micros(600_000);
        wake(&mut s, &c);
        c.advance_micros(500_000);
        assert_eq!(wake(&mut s, &c).tick, None);
    }

    #[test]
    fn a_backward_step_past_the_last_tick_realigns_and_a_forward_step_leaves_a_gap() {
        let (mut s, c) = schedule();
        c.advance_micros(600_000);
        wake(&mut s, &c);
        c.advance_micros(S);
        c.step_utc_micros(-3_600 * S);
        let w = wake(&mut s, &c);
        assert_eq!(w.step_us, Some(-3_600 * S));
        assert_eq!(w.tick, Some(at(2 * S - 3_600 * S)));
        c.advance_micros(S);
        c.step_utc_micros(7_200 * S);
        let w = wake(&mut s, &c);
        assert_eq!(w.step_us, Some(7_200 * S));
        assert_eq!(w.tick, Some(at(3 * S + 3_600 * S)));
        assert_eq!(w.skipped, 7_200);
    }

    #[test]
    fn after_a_resume_the_next_tick_is_the_next_whole_second_and_the_sleep_is_neither_skipped_nor_a_step()
     {
        let (mut s, c) = schedule();
        c.advance_micros(600_000);
        wake(&mut s, &c);
        // Eight hours of sleep during which the monotonic clock did not advance.
        c.step_utc_micros(8 * 3_600 * S + 250_000);
        s.realign(c.now_utc());
        assert_eq!(s.target(c.now_utc()), Some(at(8 * 3_600 * S + 2 * S)));
        c.advance_micros(750_000);
        let w = wake(&mut s, &c);
        assert_eq!(
            (w.tick, w.skipped, w.step_us),
            (Some(at(8 * 3_600 * S + 2 * S)), 0, None)
        );
    }

    #[test]
    fn a_resume_exactly_on_a_tick_runs_that_tick() {
        let (mut s, c) = schedule();
        c.advance_micros(600_000);
        wake(&mut s, &c);
        c.advance_micros(2 * S);
        s.realign(c.now_utc());
        assert_eq!(wake(&mut s, &c).tick, Some(at(3 * S)));
    }

    #[test]
    fn while_suspended_the_target_moves_past_the_current_time() {
        let (mut s, c) = schedule();
        c.advance_micros(1_600_000);
        s.skip_until(c.now_utc());
        assert_eq!(s.target(c.now_utc()), Some(at(3 * S)));
        c.advance_micros(1_000_000);
        s.skip_until(c.now_utc());
        assert_eq!(
            s.target(c.now_utc()),
            Some(at(4 * S)),
            "a deadline reached while suspended is not waited for again"
        );
    }

    #[test]
    fn a_resumed_schedule_continues_after_its_predecessor() {
        let (s, c) = schedule();
        let s = s.resume_after(Some(at(S)));
        assert_eq!(s.last(), Some(at(S)));
        c.advance_micros(600_000);
        assert_eq!(s.target(c.now_utc()), Some(at(2 * S)));
    }

    #[test]
    fn the_manual_ticker_releases_a_waiter_when_time_reaches_the_deadline() {
        let clock = Arc::new(ManualClock::new(at(400_000)));
        let ticker = Arc::new(ManualTicker::new(Arc::clone(&clock)));
        let stop = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (t, s) = (Arc::clone(&ticker), Arc::clone(&stop));
            std::thread::spawn(move || t.wait_until(at(S), &s))
        };
        assert!(ticker.wait_for_idle(1, Duration::from_secs(10)));
        ticker.advance_micros(600_000);
        assert!(waiter.join().expect("join"));
        let waiter = {
            let (t, s) = (Arc::clone(&ticker), Arc::clone(&stop));
            std::thread::spawn(move || t.wait_until(at(2 * S), &s))
        };
        assert!(ticker.wait_for_idle(1, Duration::from_secs(10)));
        stop.store(true, Ordering::SeqCst);
        ticker.wake();
        assert!(!waiter.join().expect("join"), "stop ends the wait");
    }

    #[test]
    fn the_system_ticker_with_the_std_clock_waits_until_the_deadline() {
        let clock = Arc::new(StdClock::new());
        let ticker = SystemTicker::new(Arc::clone(&clock) as Arc<dyn Clock>);
        let deadline = clock.now_utc().checked_add_micros(30_000).expect("time");
        let start = Instant::now();
        assert!(ticker.wait_until(deadline, &AtomicBool::new(false)));
        assert!(start.elapsed() >= Duration::from_millis(29));
        assert!(clock.now_utc() >= deadline.checked_add_micros(-1_000).expect("time"));
    }

    #[test]
    fn os_the_qpc_clock_is_monotonic_and_agrees_with_the_std_clock() {
        let qpc = QpcClock::new();
        let std = StdClock::new();
        assert_eq!(qpc.qpc_frequency(), QpcClock::new().qpc_frequency());
        let (q0, u0) = (qpc.now_qpc(), qpc.now_utc());
        let s0 = std.now_utc();
        std::thread::sleep(Duration::from_millis(10));
        let (q1, u1) = (qpc.now_qpc(), qpc.now_utc());
        assert!(q1 > q0);
        let dq = qpc_micros_between(q0, q1, qpc.qpc_frequency());
        assert!((9_000..1_000_000).contains(&dq), "{dq}");
        assert!(
            (u1.micros_since(u0) - dq).abs() < 5_000,
            "UTC and QPC progress agree"
        );
        assert!(
            u0.micros_since(s0).abs() < 5_000,
            "same wall clock as SystemTime"
        );
    }

    #[test]
    fn a_wake_ends_a_system_ticker_wait_early_without_stopping_it() {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(at(0)));
        let ticker = Arc::new(SystemTicker::new(Arc::clone(&clock)));
        let stop = Arc::new(AtomicBool::new(false));
        let (started_tx, started) = std::sync::mpsc::channel();
        let waiter = {
            let (t, s) = (Arc::clone(&ticker), Arc::clone(&stop));
            std::thread::spawn(move || {
                let _ = started_tx.send(());
                t.wait_until(at(S), &s)
            })
        };
        started.recv().expect("started");
        // The waiter may not be waiting yet: wake until it returns.
        while !waiter.is_finished() {
            ticker.wake();
            std::thread::yield_now();
        }
        assert!(waiter.join().expect("join"), "a wake is not a stop");
    }

    #[test]
    fn the_system_ticker_sleeps_once_until_a_deadline_that_nothing_moves() {
        let clock = Arc::new(StdClock::new());
        let ticker = SystemTicker::new(Arc::clone(&clock) as Arc<dyn Clock>);
        let deadline = clock.now_utc().checked_add_micros(350_000).expect("time");
        assert!(ticker.wait_until(deadline, &AtomicBool::new(false)));
        // One sleep for the whole wait (a wait in steps of 100 ms took four); a second one covers a sleep that
        // the system ends early.
        assert!(ticker.sleeps() <= 2, "{} sleeps", ticker.sleeps());
    }

    /// Blocks until the waiters of `ticker` have started `sleeps` sleeps.
    fn asleep(ticker: &SystemTicker, sleeps: u64) {
        let start = Instant::now();
        while ticker.sleeps() < sleeps {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the waiter sleeps"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_stop_followed_by_a_wake_ends_a_long_system_ticker_wait() {
        // A re-check a minute away: only the wake can end the wait in time.
        let clock: Arc<dyn Clock> = Arc::new(StdClock::new());
        let ticker = Arc::new(SystemTicker::with_recheck(
            Arc::clone(&clock),
            Duration::from_secs(60),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let deadline = clock.now_utc().checked_add_micros(3_600 * S).expect("time");
        let waiter = {
            let (t, s) = (Arc::clone(&ticker), Arc::clone(&stop));
            std::thread::spawn(move || t.wait_until(deadline, &s))
        };
        asleep(&ticker, 1);
        let stopped = Instant::now();
        stop.store(true, Ordering::SeqCst);
        ticker.wake();
        assert!(!waiter.join().expect("join"), "the stop ends the wait");
        assert!(
            stopped.elapsed() < Duration::from_secs(20),
            "{:?}",
            stopped.elapsed()
        );
    }

    #[test]
    fn a_stop_raised_before_the_wait_ends_it_without_a_wake() {
        let clock: Arc<dyn Clock> = Arc::new(StdClock::new());
        let ticker = SystemTicker::with_recheck(Arc::clone(&clock), Duration::from_secs(60));
        let deadline = clock.now_utc().checked_add_micros(3_600 * S).expect("time");
        assert!(!ticker.wait_until(deadline, &AtomicBool::new(true)));
        assert_eq!(ticker.sleeps(), 0, "no sleep after a stop");
    }

    #[test]
    fn a_system_ticker_wait_reads_the_clock_again_within_its_bound() {
        // A clock that jumps past the deadline with no wake (time the sleep did not count): the waiter sees it
        // at its next re-check.
        let manual = Arc::new(ManualClock::new(at(0)));
        let clock: Arc<dyn Clock> = Arc::clone(&manual) as Arc<dyn Clock>;
        let ticker = Arc::new(SystemTicker::with_recheck(clock, Duration::from_millis(50)));
        let stop = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (t, s) = (Arc::clone(&ticker), Arc::clone(&stop));
            std::thread::spawn(move || t.wait_until(at(S), &s))
        };
        asleep(&ticker, 2);
        assert!(!waiter.is_finished(), "the clock has not moved");
        manual.advance_micros(S);
        assert!(waiter.join().expect("join"), "due after the re-check");
    }

    #[test]
    fn only_the_system_ticker_says_its_clock_runs_by_itself() {
        let manual = Arc::new(ManualClock::new(at(0)));
        assert!(!ManualTicker::new(Arc::clone(&manual)).real_time());
        assert!(SystemTicker::new(Arc::new(StdClock::new())).real_time());
    }

    #[test]
    fn the_system_ticker_waits_on_the_monotonic_clock() {
        // A manual clock that never moves: the remaining time never elapses, so only stop ends the wait,
        // and a deadline already passed returns at once.
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(at(0)));
        let ticker = Arc::new(SystemTicker::new(Arc::clone(&clock)));
        let stop = Arc::new(AtomicBool::new(false));
        assert!(ticker.wait_until(at(0), &stop));
        let waiter = {
            let (t, s) = (Arc::clone(&ticker), Arc::clone(&stop));
            std::thread::spawn(move || t.wait_until(at(S), &s))
        };
        stop.store(true, Ordering::SeqCst);
        ticker.wake();
        assert!(!waiter.join().expect("join"));
    }
}
