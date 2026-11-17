//! The settle time of the collector's D3DKMT calls (item 261, candidate S-F01 of the performance and stability
//! audit of 2026-11-15; docs/design/sensors.md section 5.3).
//!
//! The collector calls dxgkrnl once per GPU and second (the temperature of `ADAPTERPERFDATA`) and enumerates the
//! adapters again after a device change, an unknown LUID or a failed read. While a display driver is reset,
//! replaced or hung these calls fail or block, and they were repeated every second, with a new enumeration every
//! 30 s, into a driver that was recovering. A [`Settle`] stops them for a while instead:
//!
//! - A call that fails, or that takes longer than its limit, starts a settle time. Until it ends the calls it
//!   covers are not made: the series read through them are source errors, and an enumeration that was due is
//!   made after it.
//! - The settle time is [`BASE`] after the first such call and doubles with each further one, up to [`CAP`];
//!   [`QUIET`] healthy calls in a row start it over at [`BASE`].
//! - A healthy source is never paused: nothing happens until a call fails or is slow, and the period of the reads
//!   (1 s) is unchanged.
//!
//! Two scopes (DEC-216: no healthy source is read less often):
//!
//! - [`Gate::global`] covers every D3DKMT call of the providers: the temperature provider's reads and
//!   enumerations, the PDH GPU provider's enumerations and the process provider's adapter filter. A slow call of
//!   any kind and a failed enumeration start its settle time, since dxgkrnl or a driver that holds a call, or an
//!   enumeration that fails, concerns every adapter. The enumerations made at the construction of the providers
//!   and the inventory snapshot's GPU part go through it too: during a settle time they are postponed to its end,
//!   never dropped, and one that fails or is slow starts it.
//! - The temperature provider keeps one [`Settle`] per GPU for the reads that fail quickly: such a failure stops
//!   the reads of that GPU only ([`Gate::call_timed`]), so a GPU whose read keeps failing does not stop the reads
//!   of another one whose driver answers.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The first settle time. A driver reset that Windows detects takes a few seconds to recover (the detection
/// alone waits 2 s by default); 10 s leaves the first calls after it to a driver that is up again. The agent's
/// vendor sources retried after 5 s, which fell inside the recovery of the event recorded for S-F01.
pub const BASE: Duration = Duration::from_secs(10);
/// The longest settle time: one attempt per minute while the calls keep failing.
pub const CAP: Duration = Duration::from_secs(60);
/// Healthy calls in a row after which the next settle time is [`BASE`] again: a minute of temperature reads.
pub const QUIET: u32 = 60;
/// A temperature read (`ADAPTERPERFDATA`) slower than this is not healthy. The read takes about 0.03 ms (0.03
/// ms of CPU per sample, measurement M5 of the audit); 100 ms is more than 3 000 times that, so a loaded PC or
/// a preempted thread does not reach it, and it is reached while dxgkrnl or the driver holds the call.
pub const SLOW_READ: Duration = Duration::from_millis(100);
/// An enumeration of the adapters slower than this is not healthy: the time after which the runtime judges a
/// call of the fast lane as hung.
pub const SLOW_INVENTORY: Duration = Duration::from_secs(2);

/// The settle time after calls that failed or were slow.
#[derive(Debug, Clone)]
pub struct Settle {
    base: Duration,
    cap: Duration,
    quiet: u32,
    /// Unhealthy calls since the last quiet run: the next settle time is `base` doubled this many times.
    strikes: u32,
    /// No call before this time.
    until: Option<Instant>,
    /// Healthy calls in a row.
    healthy: u32,
}

impl Default for Settle {
    /// [`BASE`], [`CAP`] and [`QUIET`].
    fn default() -> Settle {
        Settle::new(BASE, CAP, QUIET)
    }
}

impl Settle {
    pub const fn new(base: Duration, cap: Duration, quiet: u32) -> Settle {
        Settle {
            base,
            cap,
            quiet,
            strikes: 0,
            until: None,
            healthy: 0,
        }
    }

    /// Whether a settle time runs at `now`: no call is made then.
    pub fn settling(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now < until)
    }

    /// The settle time that the next unhealthy call starts.
    pub fn next_wait(&self) -> Duration {
        let factor = 1u32.checked_shl(self.strikes).unwrap_or(u32::MAX);
        self.base.saturating_mul(factor).min(self.cap)
    }

    /// The time left of the settle time that runs at `now` (`None`: none runs).
    pub fn left(&self, now: Instant) -> Option<Duration> {
        self.until
            .filter(|until| now < *until)
            .map(|until| until.saturating_duration_since(now))
    }

    /// Records a call that ended at `now`. An unhealthy one (it failed or was slow) starts a settle time, longer
    /// than the one before; [`Settle::next_wait`] goes back to the base after a quiet run of healthy calls.
    pub fn observe(&mut self, now: Instant, healthy: bool) {
        if healthy {
            self.healthy = self.healthy.saturating_add(1);
            if self.healthy >= self.quiet {
                self.strikes = 0;
            }
            return;
        }
        self.healthy = 0;
        self.until = now.checked_add(self.next_wait());
        self.strikes = self.strikes.saturating_add(1).min(31);
    }

    /// Ends the settle time that runs (tests: no wait for it).
    #[cfg(test)]
    pub fn end(&mut self) {
        self.until = None;
    }
}

/// A [`Settle`] shared by the callers of one driver stack.
#[derive(Debug)]
pub struct Gate {
    settle: Mutex<Settle>,
}

static GLOBAL: Gate = Gate::new(BASE, CAP, QUIET);

impl Gate {
    pub const fn new(base: Duration, cap: Duration, quiet: u32) -> Gate {
        Gate {
            settle: Mutex::new(Settle::new(base, cap, quiet)),
        }
    }

    /// The gate of the collector's D3DKMT calls.
    pub fn global() -> &'static Gate {
        &GLOBAL
    }

    fn lock(&self) -> MutexGuard<'_, Settle> {
        self.settle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a settle time runs: no call is made now.
    pub fn settling(&self) -> bool {
        self.lock().settling(Instant::now())
    }

    /// The time left of the settle time that runs (`None`: none runs), for a caller that postpones its calls to
    /// its end (the inventory snapshot's GPU part).
    pub fn left(&self) -> Option<Duration> {
        self.lock().left(Instant::now())
    }

    /// Starts a settle time as an unhealthy call would (tests: a settle time without a scripted call).
    #[cfg(test)]
    pub fn start(&self) {
        self.lock().observe(Instant::now(), false);
    }

    /// Runs `call` unless a settle time runs (`None` then, without calling). A call that fails or takes longer
    /// than `slow` starts a settle time. The gate is not held during the call, so a call that hangs or panics
    /// leaves it usable.
    pub fn call<T>(
        &self,
        slow: Duration,
        call: impl FnOnce() -> Result<T, perfy_win::Error>,
    ) -> Option<Result<T, perfy_win::Error>> {
        self.run(slow, true, call)
    }

    /// [`Gate::call`] for a call whose failure concerns one adapter (a temperature read): only a call that takes
    /// longer than `slow` starts the gate's settle time; the caller handles a failure.
    pub fn call_timed<T>(
        &self,
        slow: Duration,
        call: impl FnOnce() -> Result<T, perfy_win::Error>,
    ) -> Option<Result<T, perfy_win::Error>> {
        self.run(slow, false, call)
    }

    fn run<T>(
        &self,
        slow: Duration,
        failure_counts: bool,
        call: impl FnOnce() -> Result<T, perfy_win::Error>,
    ) -> Option<Result<T, perfy_win::Error>> {
        if self.settling() {
            return None;
        }
        let start = Instant::now();
        let result = call();
        let end = Instant::now();
        let failed = failure_counts && result.is_err();
        let healthy = !failed && end.saturating_duration_since(start) <= slow;
        self.lock().observe(end, healthy);
        Some(result)
    }

    /// Ends the settle time that runs (tests: no wait for it).
    #[cfg(test)]
    pub fn end(&self) {
        self.lock().end();
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn settle() -> Settle {
        Settle::default()
    }

    #[test]
    fn healthy_calls_never_start_a_settle_time() {
        let mut s = settle();
        let t0 = Instant::now();
        for k in 0..1_000 {
            s.observe(t0 + k * S, true);
        }
        assert!(!s.settling(t0 + 1_000 * S));
        assert_eq!(s.next_wait(), BASE);
    }

    #[test]
    fn an_unhealthy_call_stops_the_calls_for_the_base_time() {
        let mut s = settle();
        let t0 = Instant::now();
        s.observe(t0, false);
        assert!(s.settling(t0));
        assert!(s.settling(t0 + BASE - Duration::from_millis(1)));
        assert!(!s.settling(t0 + BASE), "over at the end of the base time");
    }

    #[test]
    fn each_further_unhealthy_call_doubles_the_settle_time_up_to_the_cap() {
        let mut s = settle();
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..6 {
            waits.push(s.next_wait());
            s.observe(now, false);
            now += s.next_wait();
        }
        let secs: Vec<u64> = waits.iter().map(Duration::as_secs).collect();
        assert_eq!(secs, [10, 20, 40, 60, 60, 60]);
    }

    #[test]
    fn a_quiet_run_of_healthy_calls_starts_the_settle_time_over() {
        let mut s = settle();
        let t0 = Instant::now();
        s.observe(t0, false);
        s.observe(t0 + 20 * S, false);
        assert_eq!(s.next_wait(), 40 * S);
        for k in 0..QUIET {
            s.observe(t0 + (100 + k) * S, true);
        }
        assert_eq!(s.next_wait(), BASE);
    }

    #[test]
    fn a_few_healthy_calls_between_two_unhealthy_ones_do_not_start_it_over() {
        let mut s = settle();
        let t0 = Instant::now();
        s.observe(t0, false);
        for k in 0..QUIET - 1 {
            s.observe(t0 + (20 + k) * S, true);
        }
        s.observe(t0 + 100 * S, false);
        assert!(s.settling(t0 + 100 * S + 19 * S), "20 s this time");
        assert!(!s.settling(t0 + 100 * S + 20 * S));
    }

    #[test]
    fn many_unhealthy_calls_never_overflow_the_settle_time() {
        let mut s = settle();
        let t0 = Instant::now();
        for k in 0..200u32 {
            s.observe(t0 + k * 60 * S, false);
        }
        assert_eq!(s.next_wait(), CAP);
    }

    fn failed() -> Result<u32, perfy_win::Error> {
        Err(perfy_win::Error::Timeout { api: "test" })
    }

    fn gate() -> Gate {
        Gate::new(BASE, CAP, QUIET)
    }

    #[test]
    fn a_gate_makes_no_call_while_its_settle_time_runs() {
        let gate = gate();
        assert!(matches!(gate.call(S, failed), Some(Err(_))));
        let mut called = false;
        let skipped = gate.call(S, || {
            called = true;
            Ok(1)
        });
        assert!(
            skipped.is_none() && !called,
            "no call within the settle time"
        );
        gate.end();
        assert_eq!(gate.call(S, || Ok(2)), Some(Ok(2)), "called again after it");
    }

    #[test]
    fn a_call_slower_than_its_limit_starts_a_settle_time_and_keeps_its_result() {
        let gate = gate();
        let slow = gate.call(Duration::from_millis(10), || {
            std::thread::sleep(Duration::from_millis(60));
            Ok(7)
        });
        assert_eq!(slow, Some(Ok(7)), "the value it read is used");
        assert!(gate.settling());
    }

    #[test]
    fn a_call_within_its_limit_starts_none() {
        let gate = gate();
        assert_eq!(gate.call(S, || Ok(7)), Some(Ok(7)));
        assert!(!gate.settling());
    }

    #[test]
    fn a_timed_call_that_fails_quickly_leaves_the_gate_open() {
        let gate = gate();
        assert!(matches!(gate.call_timed(S, failed), Some(Err(_))));
        assert!(!gate.settling(), "the caller handles the failure");
    }

    #[test]
    fn a_slow_timed_call_starts_the_gate_s_settle_time() {
        let gate = gate();
        let slow = gate.call_timed(Duration::from_millis(10), || {
            std::thread::sleep(Duration::from_millis(60));
            failed()
        });
        assert!(slow.is_some() && gate.settling());
    }

    #[test]
    fn a_call_that_panics_leaves_the_gate_usable() {
        let gate = gate();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[allow(clippy::panic)]
            gate.call(S, || -> Result<u32, perfy_win::Error> {
                panic!("injected fault")
            })
        }));
        assert!(panicked.is_err());
        assert_eq!(gate.call(S, || Ok(3)), Some(Ok(3)));
    }

    /// Fault battery, "hang": a call that does not return holds no lock of the gate, so the other callers (the
    /// providers of the other lanes) go on; once it returns, late, it starts a settle time.
    #[test]
    fn a_call_that_hangs_does_not_block_the_other_callers() {
        use std::sync::mpsc;
        let gate: &'static Gate = Box::leak(Box::new(gate()));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let hung = std::thread::spawn(move || {
            gate.call(Duration::from_millis(10), || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                std::thread::sleep(Duration::from_millis(20));
                Ok(1)
            })
        });
        entered_rx.recv().unwrap();
        assert_eq!(
            gate.call(S, || Ok(2)),
            Some(Ok(2)),
            "another caller is served meanwhile"
        );
        release_tx.send(()).unwrap();
        assert_eq!(hung.join().unwrap(), Some(Ok(1)));
        assert!(gate.settling(), "the late return starts a settle time");
    }
}
