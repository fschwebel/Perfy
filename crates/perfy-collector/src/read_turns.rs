//! Turns between the collector's background read phases (RELABEL, after N3R-F08; analytics.md §11.3): the Advice
//! evaluation (ADVICE-BG) and the relabel's steps never read the store at the same time, so their memory peaks do
//! not add up.
//!
//! - The Advice evaluation has priority. Once it asks for its turn ([`ReadTurns::advice`]), the relabel ends its step
//!   at its next pacing point, where no read view is open (N3R-F02), and starts no step until the evaluation ends.
//!   The evaluation waits for that step, at most [`ADVICE_WAIT`] (a step reads at most one 30 min slice), then reads
//!   anyway: a relabel thread that hangs does not stop Advice.
//! - The relabel takes its turn ([`ReadTurns::take_relabel`]) before every read phase: the listing of the pending
//!   blocks, the read of a block before its plan and each step of the plan. It gives it back while it sleeps for its
//!   budget, pauses, waits for a commit (the writer thread's work) or idles.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The longest an Advice evaluation waits for the relabel's step to end.
pub const ADVICE_WAIT: Duration = Duration::from_secs(10);
/// How often a waiting relabel looks at its stop flag.
const POLL: Duration = Duration::from_millis(100);

/// The turns, shared by the Advice worker and the relabel worker of one process.
#[derive(Debug, Default)]
pub struct ReadTurns {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct State {
    /// Advice evaluations that run or wait for their turn.
    advice: u32,
    /// A relabel step holds its turn.
    relabel: bool,
}

/// An Advice evaluation's turn, held until it is dropped.
#[derive(Debug)]
pub struct AdviceTurn<'a> {
    turns: &'a ReadTurns,
    /// How long the evaluation waited for the relabel's step.
    pub waited: Duration,
    /// The step did not end within the wait: the evaluation reads anyway.
    pub late: bool,
}

impl ReadTurns {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An Advice evaluation's turn: from now on no relabel step starts; waits until the running one ends, at most
    /// `wait`.
    pub fn advice(&self, wait: Duration) -> AdviceTurn<'_> {
        let asked = Instant::now();
        let deadline = asked.checked_add(wait);
        let mut s = self.lock();
        s.advice = s.advice.saturating_add(1);
        while s.relabel {
            let Some(left) = deadline.and_then(|d| d.checked_duration_since(Instant::now())) else {
                break;
            };
            if left.is_zero() {
                break;
            }
            s = self
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let late = s.relabel;
        drop(s);
        AdviceTurn {
            turns: self,
            waited: asked.elapsed(),
            late,
        }
    }

    /// Whether an Advice evaluation runs or waits for its turn: the relabel ends its step at its next pacing point.
    pub fn advice_waits(&self) -> bool {
        self.lock().advice > 0
    }

    /// The relabel's turn: waits while an Advice evaluation runs or waits, then holds it until
    /// [`ReadTurns::release_relabel`]. False, without the turn, once `stop` is set.
    pub fn take_relabel(&self, stop: &AtomicBool) -> bool {
        let mut s = self.lock();
        loop {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            if s.advice == 0 {
                s.relabel = true;
                return true;
            }
            s = self
                .changed
                .wait_timeout(s, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Gives the relabel's turn back.
    pub fn release_relabel(&self) {
        let mut s = self.lock();
        if s.relabel {
            s.relabel = false;
            drop(s);
            self.changed.notify_all();
        }
    }
}

impl Drop for AdviceTurn<'_> {
    fn drop(&mut self) {
        let mut s = self.turns.lock();
        s.advice = s.advice.saturating_sub(1);
        drop(s);
        self.turns.changed.notify_all();
    }
}

#[cfg(test)]
#[path = "read_turns_tests.rs"]
mod tests;
