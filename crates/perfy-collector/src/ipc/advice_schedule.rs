//! When the kept Advice result is evaluated (item 254, advisor.md §12.5a): on request and when its inputs changed,
//! with a fallback while a client keeps asking, instead of every 10 minutes without condition.
//!
//! [`Kept`] is the schedule of the kept result as a state machine on the times it is given: no thread, no clock of
//! its own, so its tests run a simulated day in microseconds. [`super::advice_bg`] drives it from the worker's
//! control thread ([`Kept::poll`], [`Kept::start`], [`Kept::ended`]), from the `Advice` requests without a time
//! ([`Kept::request`]) and from the triggers ([`Kept::changed`]).
//!
//! Rules:
//!
//! - Nothing is evaluated while no client asks: a change only marks the result out of date, and no timer is left.
//!   A client counts as present for [`Schedule::attention`] after its last request (the window asks every 2
//!   minutes while it is drawn).
//! - While a client is present, a change of the configuration (inventory, settings, a relabel pass) is evaluated
//!   [`Schedule::settle`] after it and [`Schedule::min_gap`] after the previous evaluation at the earliest; a change
//!   of the stored telemetry (a session or an episode ended, the daily job) [`Schedule::telemetry_gap`] after the
//!   previous evaluation at the earliest, so that a machine whose episodes end every minute is evaluated as often
//!   as before item 254 and never more; without a change, the result is evaluated again [`Schedule::every`] after
//!   it was computed.
//! - A request is answered with the kept result. One exception keeps what a reader could rely on before (a result
//!   at most ten minutes old that holds every configuration change): the first request after a pause that finds
//!   the result out of date and either older than [`Schedule::telemetry_gap`] or behind a configuration change is
//!   told that the advice is being prepared, as before the first result, until the evaluation it started ended.
//! - A failed evaluation keeps the result and is tried again [`Schedule::retry`] later, doubled at each further
//!   failure up to [`Schedule::every`], and only while a client asks.

use super::advice_bg::Schedule;
use std::time::{Duration, Instant};

/// Why the fallback evaluation runs.
pub const FALLBACK: &str = "the result is an hour old";
/// Why the first evaluation runs.
pub const FIRST_REQUEST: &str = "first request";
/// Why an evaluation runs again after a failed one.
pub const RETRY: &str = "retry after a failed evaluation";

/// What changed, which sets how soon it is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The machine's or the service's configuration: an inventory snapshot with other facts, `config.toml`, a
    /// relabel pass.
    Configuration,
    /// The stored telemetry: a session or an episode ended, the daily job ran.
    Telemetry,
}

/// The answer to an `Advice` request without a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// The kept result.
    Kept,
    /// "The advice is being prepared": no result yet, or the first request after a pause found it out of date.
    Preparing,
}

/// What the worker does next for the kept result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    /// Evaluate now, for this reason ([`Kept::start`] takes it).
    Run(&'static str),
    /// Nothing before this time.
    At(Instant),
    /// Nothing until a request or a change.
    Idle,
}

/// The schedule of the kept result.
#[derive(Debug, Default)]
pub struct Kept {
    /// The next evaluation and why it runs.
    due: Option<(Instant, &'static str)>,
    /// The changes of the inputs since the start.
    changes: u64,
    /// The value of `changes` when the evaluation that gave the kept result started; `None`: no result.
    evaluated: Option<u64>,
    /// The first change the kept result does not hold, and whether a configuration change is among them.
    pending: Option<(&'static str, Change)>,
    /// When the evaluation that gave the kept result ended.
    fresh_at: Option<Instant>,
    /// When the last evaluation of the kept result ended, whatever its outcome.
    last_end: Option<Instant>,
    /// The evaluations that failed since the last one that gave a result.
    failures: u32,
    /// When a client last asked for the kept result.
    asked: Option<Instant>,
    /// A request after a pause found the result out of date: requests are told it is being prepared until the next
    /// evaluation ends.
    catching_up: bool,
    /// An evaluation of the kept result runs.
    running: bool,
}

impl Kept {
    /// Whether a client asked within [`Schedule::attention`].
    pub fn attended(&self, now: Instant, pace: &Schedule) -> bool {
        self.asked
            .is_some_and(|t| now.saturating_duration_since(t) < pace.attention)
    }

    /// Whether the kept result misses a change or is older than [`Schedule::every`] (also true without a result).
    pub fn out_of_date(&self, now: Instant, pace: &Schedule) -> bool {
        self.evaluated != Some(self.changes)
            || self
                .fresh_at
                .is_none_or(|t| now.saturating_duration_since(t) >= pace.every)
    }

    /// The changes counted so far: what an evaluation that starts now will hold ([`Kept::ended`],
    /// [`Kept::adopted`]).
    pub fn token(&self) -> u64 {
        self.changes
    }

    /// The wait after `failures` failed evaluations: [`Schedule::retry`], doubled at each further failure, at most
    /// [`Schedule::every`].
    pub fn backoff(failures: u32, pace: &Schedule) -> Duration {
        let doublings = failures.saturating_sub(1).min(16);
        pace.retry
            .saturating_mul(1_u32 << doublings)
            .min(pace.every.max(pace.retry))
    }

    /// The earliest start of the next evaluation after the last one: the back-off after a failure, else `gap`.
    fn floor(&self, gap: Duration, pace: &Schedule) -> Option<Instant> {
        let last = match (self.last_end, self.fresh_at) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }?;
        let wait = if self.failures > 0 {
            Kept::backoff(self.failures, pace).max(gap)
        } else {
            gap
        };
        Some(last.checked_add(wait).unwrap_or(last))
    }

    /// The gap after the previous evaluation that the pending changes wait for.
    fn gap(&self, pace: &Schedule) -> Duration {
        match self.pending {
            Some((_, Change::Telemetry)) => pace.telemetry_gap.max(pace.min_gap),
            _ => pace.min_gap,
        }
    }

    /// Brings the next evaluation forward to `at`, not before `gap` after the previous one; returns whether the
    /// next evaluation moved (the worker's wait is then woken).
    fn bring_forward(
        &mut self,
        at: Instant,
        gap: Duration,
        reason: &'static str,
        pace: &Schedule,
    ) -> bool {
        let at = self.floor(gap, pace).map_or(at, |floor| at.max(floor));
        if self.due.is_none_or(|(due, _)| at < due) {
            self.due = Some((at, reason));
            true
        } else {
            false
        }
    }

    /// Whether the next evaluation's time has passed while none runs. After a resume the worker can still be in a
    /// wait that does not count the time the PC slept, while `Instant` does (BC-3292): up to
    /// [`Schedule::facts_every`] with the service's facts watch, up to the due time without one. The host's resume
    /// wakes it (item 502, `Trigger::resumed`); before that wake-up, or after a resume the host did not report, a
    /// request or a change must wake it, although no time moved earlier (`Kept::bring_forward` compares with the
    /// past time). In the other cases the wake-up finds the worker busy or about to wake, and costs nothing.
    fn overdue(&self, now: Instant) -> bool {
        !self.running && self.due.is_some_and(|(at, _)| at <= now)
    }

    /// An `Advice` request without a time, at `now`: the answer, and whether the worker must be woken: the next
    /// evaluation moved, or its time has passed (`Kept::overdue`).
    pub fn request(&mut self, now: Instant, pace: &Schedule) -> (Asked, bool) {
        let attended = self.attended(now, pace);
        self.asked = Some(now);
        if self.evaluated.is_none() {
            let moved = !self.running && self.bring_forward(now, pace.min_gap, FIRST_REQUEST, pace);
            return (Asked::Preparing, moved || self.overdue(now));
        }
        if !self.out_of_date(now, pace) {
            return (Asked::Kept, false);
        }
        let configuration = matches!(self.pending, Some((_, Change::Configuration)));
        let old = self
            .fresh_at
            .is_none_or(|t| now.saturating_duration_since(t) >= pace.telemetry_gap);
        // While the back-off of a failed evaluation holds the next one (up to `Schedule::every`), the reader gets
        // the kept result instead of waiting that long for an evaluation that may fail again.
        let held = self.failures > 0 && self.floor(pace.min_gap, pace).is_some_and(|at| at > now);
        if !attended && (configuration || old) && !held {
            self.catching_up = true;
        }
        let moved = if self.running {
            false
        } else if self.catching_up {
            // A reader waits: only the minimum gap and the back-off hold the evaluation back.
            let reason = self.pending.map_or(FALLBACK, |(reason, _)| reason);
            self.bring_forward(now, pace.min_gap, reason, pace)
        } else {
            let reason = self.pending.map_or(FALLBACK, |(reason, _)| reason);
            self.bring_forward(now, self.gap(pace), reason, pace)
        };
        let asked = if self.catching_up {
            Asked::Preparing
        } else {
            Asked::Kept
        };
        (asked, moved || self.overdue(now))
    }

    /// A request for the advice as of now (the Refresh button) at `now`: a client is present.
    pub fn refresh_asked(&mut self, now: Instant) {
        self.asked = Some(now);
    }

    /// An input changed at `now`; returns whether the worker must be woken: the next evaluation moved, or its time
    /// has passed (`Kept::overdue`). Without a client nothing is scheduled: the change is evaluated when one asks.
    pub fn changed(
        &mut self,
        now: Instant,
        reason: &'static str,
        change: Change,
        pace: &Schedule,
    ) -> bool {
        self.changes = self.changes.wrapping_add(1);
        self.pending = Some(match (self.pending, change) {
            (Some((first, Change::Configuration)), _) => (first, Change::Configuration),
            (Some(_), Change::Configuration) | (None, Change::Configuration) => {
                (reason, Change::Configuration)
            }
            (Some((first, Change::Telemetry)), Change::Telemetry) => (first, Change::Telemetry),
            (None, Change::Telemetry) => (reason, Change::Telemetry),
        });
        if !self.attended(now, pace) {
            return false;
        }
        let at = now.checked_add(pace.settle).unwrap_or(now);
        let reason = self.pending.map_or(reason, |(first, _)| first);
        self.bring_forward(at, self.gap(pace), reason, pace) || self.overdue(now)
    }

    /// What the worker does next at `now`. An evaluation whose time came while no client asks is dropped (the next
    /// request starts it); one whose result is current meanwhile (an adopted evaluation as of now) moves to the
    /// fallback time.
    pub fn poll(&mut self, now: Instant, pace: &Schedule) -> Due {
        loop {
            let Some((at, reason)) = self.due else {
                return Due::Idle;
            };
            if now < at {
                return Due::At(at);
            }
            if !self.attended(now, pace) {
                self.due = None;
                return Due::Idle;
            }
            if self.evaluated.is_some() && !self.out_of_date(now, pace) {
                self.due = self
                    .fresh_at
                    .and_then(|t| t.checked_add(pace.every))
                    .map(|t| (t, FALLBACK));
                if self.due.is_some_and(|(t, _)| t <= now) {
                    // `every` is zero (a test): the result is current, nothing to run.
                    self.due = None;
                }
                continue;
            }
            return Due::Run(reason);
        }
    }

    /// The evaluation [`Kept::poll`] gave starts: returns what it will hold, for [`Kept::ended`].
    pub fn start(&mut self) -> u64 {
        self.due = None;
        self.running = true;
        self.changes
    }

    /// The evaluation started with `token` ended at `now`, with a result (`kept`) or without one. The next one is
    /// planned: the retry after a failure, the changes that arrived meanwhile after their gap, else the fallback.
    /// The worker gives the end in awake time (item 502, `advice_bg::AwakeCount::end`): after a sleep of the PC
    /// during the evaluation it is earlier than the end on the clock by the sleep, so the result's age, the gaps
    /// and the back-off count from about the result's time, not from the resume.
    pub fn ended(&mut self, now: Instant, token: u64, kept: bool, pace: &Schedule) {
        self.running = false;
        self.catching_up = false;
        self.last_end = Some(now);
        if kept {
            self.evaluated = Some(token);
            self.fresh_at = Some(now);
            self.failures = 0;
            if self.changes == token {
                self.pending = None;
            }
        } else {
            self.failures = self.failures.saturating_add(1);
        }
        self.due = None;
        let next = if self.failures > 0 {
            self.floor(Duration::ZERO, pace).map(|at| (at, RETRY))
        } else if let Some((reason, _)) = self.pending {
            self.floor(self.gap(pace), pace).map(|at| (at, reason))
        } else {
            now.checked_add(pace.every).map(|at| (at, FALLBACK))
        };
        self.due = next;
    }

    /// An evaluation as of now that started with `token` gave the kept result at `now` (LC-06): it counts as the
    /// kept result's evaluation. `now` is its end in awake time, as for [`Kept::ended`].
    pub fn adopted(&mut self, now: Instant, token: u64, pace: &Schedule) {
        self.evaluated = Some(token);
        self.fresh_at = Some(now);
        self.failures = 0;
        self.catching_up = false;
        if self.changes == token {
            self.pending = None;
            if !self.running {
                self.due = now.checked_add(pace.every).map(|at| (at, FALLBACK));
            }
        }
    }

    /// The whole minutes until a failed evaluation may run again at `now`, at least 1 (the refusal's text).
    pub fn retry_minutes(&self, now: Instant, pace: &Schedule) -> u64 {
        let left = self
            .floor(Duration::ZERO, pace)
            .map_or(Duration::ZERO, |at| at.saturating_duration_since(now));
        left.as_secs().div_ceil(60).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);
    const MIN: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(3600);

    fn pace() -> Schedule {
        Schedule::default()
    }

    /// The evaluations a simulated client and machine cause, as the worker's control thread would run them.
    struct Sim {
        kept: Kept,
        pace: Schedule,
        start: Instant,
        now: Instant,
        /// Each evaluation: the offset of its start and its reason.
        runs: Vec<(Duration, &'static str)>,
        /// How long an evaluation takes, and whether it gives a result.
        takes: Duration,
        fails: bool,
    }

    impl Sim {
        fn new() -> Sim {
            let start = Instant::now();
            Sim {
                kept: Kept::default(),
                pace: pace(),
                start,
                now: start,
                runs: Vec::new(),
                takes: 4 * S,
                fails: false,
            }
        }

        /// Runs every evaluation due up to `until` (an offset from the start), then stands at `until`.
        fn advance_to(&mut self, until: Duration) {
            let until = self.start + until;
            loop {
                match self.kept.poll(self.now, &self.pace) {
                    Due::Run(reason) => {
                        self.runs.push((self.now - self.start, reason));
                        let token = self.kept.start();
                        self.now += self.takes;
                        self.kept.ended(self.now, token, !self.fails, &self.pace);
                    }
                    Due::At(at) if at <= until => self.now = self.now.max(at),
                    Due::At(_) | Due::Idle => break,
                }
            }
            self.now = self.now.max(until);
        }

        fn request(&mut self) -> Asked {
            self.kept.request(self.now, &self.pace).0
        }

        fn change(&mut self, change: Change) {
            let reason = match change {
                Change::Configuration => "settings change",
                Change::Telemetry => "episode ended",
            };
            self.kept.changed(self.now, reason, change, &self.pace);
        }

        /// A client that asks every 2 minutes from `from` to `to` (offsets), as the window does.
        fn client(&mut self, from: Duration, to: Duration) {
            let mut t = from;
            while t <= to {
                self.advance_to(t);
                let _ = self.request();
                t += 2 * MIN;
            }
        }

        fn starts(&self) -> Vec<u64> {
            self.runs.iter().map(|(t, _)| t.as_secs()).collect()
        }
    }

    /// BC-3292: the PC slept 10 hours after a client left. The fallback evaluation planned an hour after the last one
    /// has passed, but the worker still waits (a timed wait does not count the sleep), so the first request after
    /// the resume must wake it. Before, the request moved nothing, being later than the past time: on 2026-12-20 the
    /// first `perfy report` after a 10-hour sleep waited 134 s for an evaluation of 4 s.
    #[test]
    fn a_request_after_a_sleep_wakes_the_worker_whose_time_passed() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 10 * MIN);
        assert!(
            matches!(sim.kept.poll(sim.now, &sim.pace), Due::At(_)),
            "the fallback is planned"
        );
        // The worker's wait does not end during the sleep, so nothing polls the schedule meanwhile.
        sim.now = sim.start + 10 * HOUR;
        assert!(
            !sim.kept
                .changed(sim.now, "episode ended", Change::Telemetry, &sim.pace),
            "without a client a change wakes nothing, even with the planned time passed"
        );
        assert_eq!(
            sim.kept.request(sim.now, &sim.pace),
            (Asked::Preparing, true),
            "the reader waits for the evaluation, and the worker is woken to run it"
        );
        sim.advance_to(10 * HOUR);
        assert_eq!(
            sim.runs.last().map(|(t, _)| *t),
            Some(10 * HOUR),
            "once woken, the worker's poll runs the evaluation at once: {:?}",
            sim.runs
        );
    }

    /// BC-3292: before the first result, a failed evaluation plans its retry a minute later; after a sleep that
    /// time has passed, and the first request must wake the worker as well.
    #[test]
    fn a_request_after_a_sleep_wakes_the_worker_before_a_first_result() {
        let mut sim = Sim::new();
        sim.fails = true;
        let _ = sim.request();
        sim.advance_to(S);
        assert!(
            matches!(sim.kept.poll(sim.now, &sim.pace), Due::At(_)),
            "the retry is planned"
        );
        sim.now = sim.start + 10 * HOUR;
        assert_eq!(
            sim.kept.request(sim.now, &sim.pace),
            (Asked::Preparing, true)
        );
    }

    /// BC-3292: a sleep shorter than a client's attention: the fallback's time passed while the PC slept, the
    /// client asked 3 minutes before, and a change arrives before its next request: the change wakes the worker.
    #[test]
    fn a_change_after_a_short_sleep_wakes_the_worker_while_a_client_is_present() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 58 * MIN);
        sim.now = sim.start + 61 * MIN;
        assert!(
            sim.kept
                .changed(sim.now, "settings change", Change::Configuration, &sim.pace),
            "the change wakes the worker"
        );
    }

    /// BC-3292: a time still ahead wakes nothing: a request during the gap a telemetry change waits for.
    #[test]
    fn a_request_before_the_planned_time_wakes_nothing() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 2 * MIN);
        sim.now = sim.start + 2 * MIN + 10 * S;
        sim.change(Change::Telemetry);
        sim.now = sim.start + 3 * MIN;
        assert_eq!(
            sim.kept.request(sim.now, &sim.pace),
            (Asked::Kept, false),
            "the change waits for its gap, and the worker for that time"
        );
    }

    /// BC-3292: a time that passes while the evaluation runs wakes nothing: the worker is busy with that evaluation
    /// and plans the next one when it ends.
    #[test]
    fn a_time_passed_during_an_evaluation_wakes_nothing() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 10 * MIN);
        sim.now = sim.start + 2 * HOUR;
        let _ = sim.kept.request(sim.now, &sim.pace);
        assert!(matches!(sim.kept.poll(sim.now, &sim.pace), Due::Run(_)));
        let _token = sim.kept.start();
        sim.now += S;
        let _ = sim
            .kept
            .changed(sim.now, "episode ended", Change::Telemetry, &sim.pace);
        sim.now += MIN;
        assert_eq!(
            sim.kept.request(sim.now, &sim.pace),
            (Asked::Preparing, false),
            "the running evaluation holds the reader, and nothing wakes the busy worker"
        );
    }

    /// Item 254: without a client nothing is evaluated, whatever changes, and no timer is left to wake the worker.
    #[test]
    fn nothing_is_evaluated_without_a_client_over_a_day() {
        let mut sim = Sim::new();
        for minute in 0..(24 * 60) {
            sim.advance_to(minute * MIN);
            sim.change(if minute % 7 == 0 {
                Change::Configuration
            } else {
                Change::Telemetry
            });
        }
        sim.advance_to(24 * HOUR);
        assert_eq!(sim.runs, []);
        assert_eq!(sim.kept.poll(sim.now, &sim.pace), Due::Idle);
    }

    /// A burst of changes while a client asks is one evaluation, the settle time after the first of them.
    #[test]
    fn a_burst_of_changes_is_one_evaluation() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 20 * MIN);
        let before = sim.runs.len();
        for k in 0..20 {
            sim.advance_to(20 * MIN + 100 * k * Duration::from_millis(1));
            sim.change(Change::Configuration);
        }
        sim.client(22 * MIN, 50 * MIN);
        assert_eq!(
            sim.runs.get(before..),
            Some(&[(20 * MIN + 5 * S, "settings change")][..]),
            "{:?}",
            sim.runs
        );
    }

    /// While a client asks and nothing changes, the result is evaluated again one hour after it was computed, not
    /// every 10 minutes.
    #[test]
    fn the_fallback_runs_every_hour_while_a_client_asks() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 5 * HOUR);
        assert_eq!(
            sim.starts(),
            [0, 3604, 7208, 10_812, 14_416],
            "{:?}",
            sim.runs
        );
        assert!(
            sim.runs.iter().skip(1).all(|(_, why)| *why == FALLBACK),
            "{:?}",
            sim.runs
        );
    }

    /// Once the client is gone the fallback no longer runs, and its timer is dropped at its time.
    #[test]
    fn the_fallback_stops_when_the_client_is_gone() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 30 * MIN);
        sim.advance_to(12 * HOUR);
        assert_eq!(sim.starts(), [0], "{:?}", sim.runs);
        assert_eq!(sim.kept.poll(sim.now, &sim.pace), Due::Idle);
    }

    /// A change while no client asks is evaluated once, when a client asks: the first request is told the advice
    /// is being prepared (the result is hours old), the next ones too until the evaluation ended, and nothing runs
    /// twice.
    #[test]
    fn a_request_on_an_out_of_date_result_starts_exactly_one_evaluation() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, 10 * MIN);
        sim.advance_to(3 * HOUR);
        sim.change(Change::Telemetry);
        sim.advance_to(5 * HOUR);
        assert_eq!(sim.starts(), [0], "nothing without a client");
        assert_eq!(sim.request(), Asked::Preparing);
        assert_eq!(sim.request(), Asked::Preparing, "still being prepared");
        assert_eq!(sim.kept.poll(sim.now, &sim.pace), Due::Run("episode ended"));
        sim.advance_to(5 * HOUR + 10 * S);
        assert_eq!(sim.request(), Asked::Kept);
        for k in 1..20 {
            sim.advance_to(5 * HOUR + 10 * S + k * 3 * S);
            assert_eq!(sim.request(), Asked::Kept);
        }
        assert_eq!(sim.starts(), [0, 5 * 3600], "{:?}", sim.runs);
    }

    /// A request while the evaluation it waits for runs does not queue a second one.
    #[test]
    fn requests_during_an_evaluation_do_not_queue_another() {
        let mut sim = Sim::new();
        assert_eq!(sim.request(), Asked::Preparing);
        assert_eq!(sim.kept.poll(sim.now, &sim.pace), Due::Run(FIRST_REQUEST));
        let token = sim.kept.start();
        for k in 1..4 {
            let (asked, moved) = sim.kept.request(sim.now + k * S, &sim.pace);
            assert_eq!((asked, moved), (Asked::Preparing, false));
        }
        sim.now += 4 * S;
        sim.kept.ended(sim.now, token, true, &sim.pace);
        assert_eq!(sim.request(), Asked::Kept);
        assert_eq!(
            sim.kept.poll(sim.now, &sim.pace),
            Due::At(sim.now + HOUR),
            "only the fallback is left"
        );
    }

    /// A failed evaluation keeps the result and is tried again after 1, 2, 4 ... minutes, at most an hour apart,
    /// while a client asks; a success ends the back-off.
    #[test]
    fn a_failed_evaluation_is_retried_with_a_back_off() {
        let mut sim = Sim::new();
        sim.takes = Duration::ZERO;
        sim.client(Duration::ZERO, 10 * MIN);
        sim.fails = true;
        sim.advance_to(30 * MIN);
        sim.change(Change::Configuration);
        sim.client(30 * MIN, 30 * MIN + 6 * HOUR);
        assert_eq!(sim.request(), Asked::Kept, "the last result is kept");
        let failed: Vec<u64> = sim.starts().into_iter().skip(1).collect();
        let gaps: Vec<u64> = failed.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(
            gaps.get(..7),
            Some(&[60, 120, 240, 480, 960, 1920, 3600][..]),
            "{failed:?}"
        );
        assert!(gaps.iter().skip(7).all(|g| *g == 3600), "{gaps:?}");
        sim.fails = false;
        let before = sim.runs.len();
        sim.client(sim.now - sim.start, sim.now - sim.start + 3 * HOUR);
        let after: Vec<u64> = sim.starts().into_iter().skip(before).collect();
        assert_eq!(
            after.len(),
            3,
            "one retry, then the hourly fallback: {after:?}"
        );
        assert!(after.windows(2).all(|w| w[1] - w[0] == 3600), "{after:?}");
    }

    /// The retry of a failed evaluation needs a client as well.
    #[test]
    fn a_failed_evaluation_is_not_retried_without_a_client() {
        let mut sim = Sim::new();
        sim.fails = true;
        assert_eq!(sim.request(), Asked::Preparing);
        sim.advance_to(24 * HOUR);
        // Two retries within the five minutes the client counts as present, none after them.
        assert_eq!(sim.starts(), [0, 64, 188], "{:?}", sim.runs);
        assert_eq!(sim.kept.poll(sim.now, &sim.pace), Due::Idle);
    }

    /// The first request after a short pause is answered with the recent result although an episode ended since:
    /// a result under ten minutes old is what a reader got before item 254. The change is evaluated ten minutes
    /// after the previous evaluation.
    #[test]
    fn a_request_after_a_short_pause_gets_the_recent_result() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, Duration::ZERO);
        sim.advance_to(6 * MIN);
        sim.change(Change::Telemetry);
        sim.advance_to(7 * MIN);
        assert_eq!(sim.request(), Asked::Kept);
        sim.client(8 * MIN, 30 * MIN);
        assert_eq!(sim.runs.get(1), Some(&(10 * MIN + 4 * S, "episode ended")));
    }

    /// A configuration change made while no client asked is in the first answer: the request waits for its
    /// evaluation, however recent the kept result.
    #[test]
    fn a_configuration_change_during_a_pause_is_evaluated_before_the_answer() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, Duration::ZERO);
        sim.advance_to(6 * MIN);
        sim.change(Change::Configuration);
        sim.advance_to(7 * MIN);
        assert_eq!(sim.request(), Asked::Preparing);
        sim.advance_to(7 * MIN + 5 * S);
        assert_eq!(sim.request(), Asked::Kept);
        assert_eq!(sim.runs.get(1), Some(&(7 * MIN, "settings change")));
    }

    /// A client that comes back while the back-off of failed evaluations holds the next one gets the kept result
    /// (it was told "being prepared" until the retry, up to an hour later); once the back-off is over, the first
    /// request waits for its evaluation as after any pause.
    #[test]
    fn a_request_during_a_back_off_after_a_pause_gets_the_kept_result() {
        let mut sim = Sim::new();
        sim.takes = Duration::ZERO;
        sim.client(Duration::ZERO, 10 * MIN);
        sim.fails = true;
        sim.advance_to(30 * MIN);
        sim.change(Change::Configuration);
        // Seven failures up to minute 93; the next retry is an hour later.
        sim.client(30 * MIN, 2 * HOUR);
        sim.advance_to(130 * MIN);
        let during = sim.request();
        sim.advance_to(200 * MIN);
        let after = sim.request();
        assert_eq!(
            (during, after),
            (Asked::Kept, Asked::Preparing),
            "{:?}",
            sim.runs
        );
    }

    /// Episodes that end every 30 s while a client asks are evaluated every 10 minutes, as often as before item 254
    /// and not more.
    #[test]
    fn telemetry_changes_are_evaluated_at_most_every_ten_minutes() {
        let mut sim = Sim::new();
        let mut t = Duration::ZERO;
        while t <= 2 * HOUR {
            sim.advance_to(t);
            if t.as_secs().is_multiple_of(120) {
                let _ = sim.request();
            }
            sim.change(Change::Telemetry);
            t += 30 * S;
        }
        let starts = sim.starts();
        let gaps: Vec<u64> = starts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            gaps.iter().all(|g| *g >= 600) && (11..=12).contains(&starts.len()),
            "{starts:?}"
        );
    }

    /// A change that arrives while an evaluation runs is evaluated the minimum gap after that evaluation ended
    /// (ADVICE-PARTS, BC-1112), not at once.
    #[test]
    fn a_change_during_an_evaluation_waits_the_gap_after_it() {
        let mut sim = Sim::new();
        assert_eq!(sim.request(), Asked::Preparing);
        let token = sim.kept.start();
        sim.now += 2 * S;
        sim.change(Change::Configuration);
        sim.now += 2 * S;
        sim.kept.ended(sim.now, token, true, &sim.pace);
        assert_eq!(
            sim.kept.poll(sim.now, &sim.pace),
            Due::At(sim.now + MIN),
            "the minimum gap after the end"
        );
        assert!(sim.kept.out_of_date(sim.now, &sim.pace));
    }

    /// LC-06: an evaluation as of now that became the kept result counts as its evaluation: the change it holds
    /// is not evaluated again and the fallback counts from it.
    #[test]
    fn an_adopted_evaluation_as_of_now_counts_as_the_kept_one() {
        let mut sim = Sim::new();
        sim.client(Duration::ZERO, Duration::ZERO);
        sim.advance_to(20 * MIN);
        sim.kept.refresh_asked(sim.now);
        sim.change(Change::Configuration);
        let token = sim.kept.token();
        sim.now += 4 * S;
        sim.kept.adopted(sim.now, token, &sim.pace);
        assert!(!sim.kept.out_of_date(sim.now, &sim.pace));
        assert_eq!(sim.kept.poll(sim.now, &sim.pace), Due::At(sim.now + HOUR));
        assert_eq!(sim.request(), Asked::Kept);
    }

    /// The refusal names the minutes until the retry, at least one.
    #[test]
    fn the_retry_minutes_follow_the_back_off() {
        let mut sim = Sim::new();
        sim.fails = true;
        sim.takes = Duration::ZERO;
        assert_eq!(sim.request(), Asked::Preparing);
        sim.advance_to(S);
        assert_eq!(sim.kept.retry_minutes(sim.now, &sim.pace), 1);
        sim.client(2 * MIN, 8 * MIN);
        // Failed at 0, 1, 3 and 7 min (back-offs of 1, 2 and 4 min): the next waits 8 min, until minute 15.
        assert_eq!(sim.starts(), [0, 60, 180, 420], "{:?}", sim.runs);
        assert_eq!(sim.kept.retry_minutes(sim.now, &sim.pace), 7);
        assert_eq!(Kept::backoff(3, &sim.pace), 4 * MIN);
        assert_eq!(Kept::backoff(40, &sim.pace), HOUR);
    }
}
