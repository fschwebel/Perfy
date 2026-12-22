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
//! - The decoded blocks a relabel plan keeps from one slice to the next (`relabel::KEPT_BLOCKS`, at most 32 MiB) are
//!   left with the turns while the relabel gives its turn back ([`ReadTurns::park`]); an evaluation that takes its
//!   turn frees them before it reads (item 563), and the relabel decodes them again at its next read. When the
//!   evaluation asked during a step, the relabel frees them itself as it ends that step, before the evaluation
//!   reads. Either way their bytes count for the evaluation ([`AdviceTurn::freed`]). Without an evaluation
//!   meanwhile, the relabel takes them back ([`ReadTurns::unpark`]).

use perfy_store::kept_blocks::DecodedBlocks;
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
    /// The relabel plan's kept blocks, left here while the relabel gives its turn back ([`ReadTurns::park`]).
    parked: Option<DecodedBlocks>,
    /// The bytes of kept blocks [`ReadTurns::park`] freed at once because an evaluation ran or waited: the first
    /// evaluation that ends its wait counts them in [`AdviceTurn::freed`]; reset when no evaluation runs or waits.
    freed: usize,
}

/// An Advice evaluation's turn, held until it is dropped.
#[derive(Debug)]
pub struct AdviceTurn<'a> {
    turns: &'a ReadTurns,
    /// How long the evaluation waited for the relabel's step.
    pub waited: Duration,
    /// The step did not end within the wait: the evaluation reads anyway.
    pub late: bool,
    /// The bytes of the relabel plan's kept blocks freed for the evaluation before it reads (item 563): those it
    /// freed when it took its turn, and those the relabel freed as it ended its step for the waiting evaluation.
    pub freed: usize,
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
        let parked = s.parked.take();
        let freed_at_park = std::mem::take(&mut s.freed);
        drop(s);
        // Freed before the evaluation reads (item 563).
        let freed = parked
            .as_ref()
            .map_or(0, DecodedBlocks::bytes)
            .saturating_add(freed_at_park);
        drop(parked);
        AdviceTurn {
            turns: self,
            waited: asked.elapsed(),
            late,
            freed,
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

    /// Leaves the relabel plan's kept blocks with the turns before the relabel gives its turn back: an evaluation that
    /// takes its turn frees them first (item 563); while one runs or waits already, they are freed here, and their
    /// bytes count for the evaluation that waits ([`AdviceTurn::freed`]).
    pub fn park(&self, kept: Option<DecodedBlocks>) {
        let mut s = self.lock();
        let freed = if s.advice > 0 {
            let bytes = kept.as_ref().map_or(0, DecodedBlocks::bytes);
            s.freed = s.freed.saturating_add(bytes);
            kept
        } else {
            std::mem::replace(&mut s.parked, kept)
        };
        drop(s);
        drop(freed);
    }

    /// Takes back the kept blocks [`ReadTurns::park`] left: `None` when an evaluation freed them meanwhile.
    pub fn unpark(&self) -> Option<DecodedBlocks> {
        self.lock().parked.take()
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
        if s.advice == 0 {
            // Freed for an evaluation that read without waiting (late): no later one counts them.
            s.freed = 0;
        }
        drop(s);
        self.turns.changed.notify_all();
    }
}

#[cfg(test)]
#[path = "read_turns_tests.rs"]
mod tests;
