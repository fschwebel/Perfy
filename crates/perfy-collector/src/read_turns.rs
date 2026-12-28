//! Turns between the collector's background read phases (RELABEL, after N3R-F08; analytics.md §11.3): the Advice
//! evaluation (ADVICE-BG), the `Explain` requests (item 572) and the relabel's steps never read the store at the same
//! time, so their memory peaks do not add up.
//!
//! - The Advice evaluation and Explain have priority over the relabel. Once one asks for its turn
//!   ([`ReadTurns::advice`], [`ReadTurns::explain`]), the relabel ends its step at its next pacing point, where no
//!   read view is open (N3R-F02), and starts no step until no evaluation runs or waits (but the step given the next
//!   turn, below). The Advice evaluation waits
//!   for that step, at most [`ADVICE_WAIT`] (a step reads at most one 30 min slice), then reads anyway: a relabel
//!   thread that hangs does not stop Advice.
//! - Explains and Advice evaluations can follow each other without a pause (two callers may each ask again as soon as
//!   they have their answer, and the worker evaluates the times a reader asks back to back, item 612), so that one
//!   always runs or waits; an evaluation or an Explain that ends while the relabel waits gives the relabel the next turn:
//!   those that wait then wait for one relabel step, which ends at its next pacing point since they wait (an Advice
//!   evaluation still at most [`ADVICE_WAIT`]). The relabel thus waits at most for the turn that is held when it
//!   asks, never for a stream of them.
//! - The Advice evaluation and the Explains take turns among themselves (item 572): one reads at a time, so the
//!   machine facts of an Explain's range (up to 54 MB at the caps of `MachineFacts::from_items`, analytics.md §12)
//!   are held once, and beside an evaluation's own peak only when an Explain still reads at the end of the
//!   evaluation's wait (below): the Advice evaluation waits for the Explains at most [`ADVICE_WAIT`], then reads
//!   anyway, as for a relabel step. An
//!   Explain waits for its turn until its request's deadline (the query timeout) and does not read once it has
//!   passed: its caller has had the timeout's answer. So does the Advice evaluated on the query pool
//!   ([`ReadTurns::advice_by`], item 602): it waits at most [`ADVICE_WAIT`] and never past its request's deadline.
//! - The Advice evaluations (the worker's and the query pool's) and the Explains that wait take the turn in the order
//!   they asked for it (item 612): each gets a ticket as it asks, and one takes the turn only once every evaluation or
//!   Explain that asked before it has taken its turn or stopped waiting, whichever thread the scheduler wakes first
//!   (after the relabel's step when the relabel has the next turn).
//!   - An evaluation asked while an Explain reads takes the turn before the Explains asked after it (item 603).
//!     Before item 603, Explains asked back to back (two callers, or one caller while the processors are saturated,
//!     which favours the above-normal query threads over the worker's below-normal one) took the turn in succession
//!     ahead of the woken evaluation, and when they did so for its whole [`ADVICE_WAIT`] it read beside one.
//!   - An Explain waits for the evaluations asked before it, not for those asked after it: an evaluation asked again
//!     at once waits for the Explains asked meanwhile. From item 603 to item 612 every waiting evaluation went first,
//!     so a reader that kept the worker's four timed slots busy (distinct past times, each asked again once
//!     answered), or callers asking the query pool's Advice again at once, had evaluations follow each other at every
//!     hand-off, and the other readers' Explains waited until their deadline (`Timeout`).
//!   - An evaluation thus waits for the Explains asked before it. Each of them takes its turn before its request's
//!     deadline (the 5 s query timeout, counted from a request received before the evaluation asked) or not at all,
//!     so the evaluation reads beside one only when an Explain reads for longer than [`ADVICE_WAIT`] less that
//!     timeout (5 s); before item 612 it took one Explain reading for longer than [`ADVICE_WAIT`].
//!   - The queue holds one ticket per thread that waits (the worker's and the query pool's `ipc::pool::THREADS`); a
//!     ticket leaves it when its thread takes the turn, on time or late, or gives up.
//! - The relabel takes its turn ([`ReadTurns::take_relabel`]) before every read phase: the listing of the pending
//!   blocks, the read of a block before its plan and each step of the plan. It gives it back while it sleeps for its
//!   budget, pauses, waits for a commit (the writer thread's work) or idles.
//! - The decoded blocks a relabel plan keeps from one slice to the next (`relabel::KEPT_BLOCKS`, at most 32 MiB) are
//!   left with the turns while the relabel gives its turn back ([`ReadTurns::park`]); an evaluation or an Explain that
//!   takes its turn frees them before it reads (item 563), and the relabel decodes them again at its next read. When
//!   the evaluation asked during a step, the relabel frees them itself as it ends that step, before the evaluation
//!   reads. Either way their bytes count for the Advice evaluation ([`AdviceTurn::freed`]). Without an evaluation
//!   meanwhile, the relabel takes them back ([`ReadTurns::unpark`]).

use perfy_store::kept_blocks::DecodedBlocks;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The longest an Advice evaluation waits for the relabel's step, or for an Explain, to end.
pub const ADVICE_WAIT: Duration = Duration::from_secs(10);
/// How often a waiting relabel looks at its stop flag.
const POLL: Duration = Duration::from_millis(100);

/// The turns, shared by the Advice worker, the `Explain` requests and the relabel worker of one process.
#[derive(Debug, Default)]
pub struct ReadTurns {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct State {
    /// Advice evaluations and Explains that run or wait for their turn: the relabel starts no step meanwhile, but the
    /// one given the next turn (`relabel_next`).
    evaluations: u32,
    /// Advice evaluations and Explains that hold their turn (read). More than one only when an Advice evaluation read
    /// anyway after its wait ([`AdviceTurn::late`], [`AdviceTurn::late_explain`]).
    reading: u32,
    /// The Explains among `reading`: what a waiting Advice evaluation waits for, besides a relabel step.
    explaining: u32,
    /// The tickets of the Advice evaluations and Explains that wait for their turn, in the order they asked (item 612):
    /// only the first may take the turn (but an evaluation that reads anyway after its wait). One per waiting thread:
    /// the worker's and the query pool's `ipc::pool::THREADS`.
    queue: Vec<u64>,
    /// The next ticket. Tickets only tell the waiters apart (their order is `queue`'s), so wrapping is harmless.
    next_ticket: u64,
    /// A relabel step holds its turn.
    relabel: bool,
    /// The relabel waits for its turn ([`ReadTurns::take_relabel`]).
    relabel_waits: bool,
    /// An evaluation or an Explain ended while the relabel waited: the relabel has the next turn, before those that
    /// wait.
    relabel_next: bool,
    /// The relabel plan's kept blocks, left here while the relabel gives its turn back ([`ReadTurns::park`]).
    parked: Option<DecodedBlocks>,
    /// The bytes of kept blocks [`ReadTurns::park`] freed at once because an evaluation ran or waited: the first
    /// evaluation that ends its wait counts them in [`AdviceTurn::freed`]; reset when no evaluation runs or waits.
    freed: usize,
}

impl State {
    /// Whether a relabel step or an evaluation reads now.
    fn busy(&self) -> bool {
        self.relabel || self.reading > 0
    }

    /// Whether an evaluation or an Explain waits: while a relabel step or an evaluation reads, and while the relabel
    /// has the next turn.
    fn turn_waits(&self) -> bool {
        self.busy() || self.relabel_next
    }

    /// Whether the evaluation or Explain holding `ticket` waits now: as [`State::turn_waits`], and while one that
    /// asked before it waits (item 612).
    fn waits(&self, ticket: u64) -> bool {
        self.turn_waits() || self.queue.first() != Some(&ticket)
    }

    /// Counts an evaluation or an Explain that asks for its turn and queues its ticket.
    fn arrive(&mut self) -> u64 {
        self.evaluations = self.evaluations.saturating_add(1);
        let ticket = self.next_ticket;
        self.next_ticket = ticket.wrapping_add(1);
        self.queue.push(ticket);
        ticket
    }

    /// Takes `ticket` out of the queue: its thread takes its turn or stops waiting.
    fn leave(&mut self, ticket: u64) {
        if let Some(at) = self.queue.iter().position(|&t| t == ticket) {
            self.queue.remove(at);
        }
    }
}

/// An Advice evaluation's turn, held until it is dropped.
#[derive(Debug)]
pub struct AdviceTurn<'a> {
    turns: &'a ReadTurns,
    /// How long the evaluation waited for the relabel's step or for an Explain.
    pub waited: Duration,
    /// The relabel's step did not end within the wait: the evaluation reads anyway.
    pub late: bool,
    /// An Explain held its turn while the evaluation waited (item 572).
    pub after_explain: bool,
    /// An Explain did not end within the wait: the evaluation reads anyway (item 572).
    pub late_explain: bool,
    /// The bytes of the relabel plan's kept blocks freed for the evaluation before it reads (item 563): those it
    /// freed when it took its turn, and those the relabel freed as it ended its step for the waiting evaluation.
    pub freed: usize,
    /// The ticket the evaluation took as it asked: the tests compare the order of the turns taken with the order of
    /// the requests (review 612-tests-1).
    #[cfg(test)]
    ticket: u64,
}

/// An `Explain`'s turn (item 572), held until it is dropped.
#[derive(Debug)]
pub struct ExplainTurn<'a> {
    turns: &'a ReadTurns,
    /// As [`AdviceTurn`]'s.
    #[cfg(test)]
    ticket: u64,
}

impl ReadTurns {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits on `s` while a relabel step or an evaluation reads, the relabel has the next turn, or an evaluation or an
    /// Explain that asked before the holder of `ticket` waits, until `deadline`; returns the guard and whether an
    /// Explain held its turn meanwhile.
    fn wait_turn<'s>(
        &'s self,
        mut s: MutexGuard<'s, State>,
        deadline: Instant,
        ticket: u64,
    ) -> (MutexGuard<'s, State>, bool) {
        let mut after_explain = false;
        while s.waits(ticket) {
            after_explain |= s.explaining > 0;
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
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
        (s, after_explain)
    }

    /// Takes the turn held in `s` for the holder of `ticket` and frees the relabel plan's kept blocks parked meanwhile
    /// (item 563); returns the bytes freed, those [`ReadTurns::park`] freed while the evaluation waited included.
    fn take_turn(&self, mut s: MutexGuard<'_, State>, ticket: u64, explain: bool) -> usize {
        // No longer waiting: those asked after it now wait for its turn to end, as for any turn held (`reading`).
        s.leave(ticket);
        s.reading = s.reading.saturating_add(1);
        if explain {
            s.explaining = s.explaining.saturating_add(1);
        }
        let parked = s.parked.take();
        let freed_at_park = std::mem::take(&mut s.freed);
        drop(s);
        // Freed before the evaluation reads (item 563).
        let freed = parked
            .as_ref()
            .map_or(0, DecodedBlocks::bytes)
            .saturating_add(freed_at_park);
        drop(parked);
        freed
    }

    /// An Advice evaluation's turn: from now on no relabel step starts, but the one given the next turn; waits until
    /// the running step, a running Explain or the step given the next turn ends, and the evaluations and Explains asked
    /// before it have taken their turns or stopped waiting (item 612), at most `wait`.
    pub fn advice(&self, wait: Duration) -> AdviceTurn<'_> {
        let asked = Instant::now();
        let deadline = asked.checked_add(wait).unwrap_or(asked);
        let mut s = self.lock();
        let ticket = s.arrive();
        let (s, after_explain) = self.wait_turn(s, deadline, ticket);
        self.advice_turn(s, ticket, asked, after_explain)
    }

    /// [`ReadTurns::advice`] for a request with a deadline (item 602): the Advice evaluated on the query pool waits as
    /// long as `wait` allows but never past `deadline`. `None`, without the turn, whenever `deadline` has passed after
    /// the wait: its caller has had the request's timeout, so the evaluation neither reads nor runs.
    pub fn advice_by(&self, wait: Duration, deadline: Instant) -> Option<AdviceTurn<'_>> {
        let asked = Instant::now();
        let until = asked
            .checked_add(wait)
            .map_or(deadline, |w| w.min(deadline));
        let mut s = self.lock();
        let ticket = s.arrive();
        let (s, after_explain) = self.wait_turn(s, until, ticket);
        if Instant::now() >= deadline {
            self.give_up(s, ticket);
            return None;
        }
        Some(self.advice_turn(s, ticket, asked, after_explain))
    }

    /// Takes the Advice evaluation's turn held in `s` after its wait: late when a relabel step or an Explain still
    /// reads.
    fn advice_turn<'s>(
        &'s self,
        s: MutexGuard<'s, State>,
        ticket: u64,
        asked: Instant,
        after_explain: bool,
    ) -> AdviceTurn<'s> {
        let late = s.relabel;
        let late_explain = s.explaining > 0;
        let freed = self.take_turn(s, ticket, false);
        AdviceTurn {
            turns: self,
            waited: asked.elapsed(),
            late,
            after_explain,
            late_explain,
            freed,
            #[cfg(test)]
            ticket,
        }
    }

    /// An `Explain`'s turn (item 572): from now on no relabel step starts, but the one given the next turn; waits
    /// until the running relabel step, Advice evaluation or other Explain ends, and while an evaluation or an Explain
    /// asked before it waits for its turn (item 612). `None` when one still reads or one asked before it still waits,
    /// or the relabel still has the next turn, at `deadline`, and whenever `deadline` has passed: the Explain does not
    /// read, as its caller has had the request's timeout.
    pub fn explain(&self, deadline: Instant) -> Option<ExplainTurn<'_>> {
        let mut s = self.lock();
        let ticket = s.arrive();
        let (s, _) = self.wait_turn(s, deadline, ticket);
        if s.waits(ticket) || Instant::now() >= deadline {
            self.give_up(s, ticket);
            return None;
        }
        // The bytes freed count for the Advice evaluation's timing line only.
        self.take_turn(s, ticket, true);
        Some(ExplainTurn {
            turns: self,
            #[cfg(test)]
            ticket,
        })
    }

    /// Ends the wait of the Advice evaluation or the Explain holding `ticket` that does not take its turn, past its
    /// request's deadline.
    fn give_up(&self, mut s: MutexGuard<'_, State>, ticket: u64) {
        s.leave(ticket);
        s.evaluations = s.evaluations.saturating_sub(1);
        if s.evaluations == 0 {
            s.freed = 0;
        }
        drop(s);
        // A relabel that waits for its turn may take it now, and so may those asked after this one.
        self.changed.notify_all();
    }

    /// Whether an Advice evaluation or an Explain runs or waits for its turn: the relabel ends its step at its next
    /// pacing point.
    pub fn evaluation_waits(&self) -> bool {
        self.lock().evaluations > 0
    }

    /// The relabel's turn: waits while an Advice evaluation or an Explain runs or waits, then holds it until
    /// [`ReadTurns::release_relabel`]; an evaluation or an Explain that ends meanwhile gives it the next turn, before
    /// those that wait. False, without the turn, once `stop` is set.
    pub fn take_relabel(&self, stop: &AtomicBool) -> bool {
        let mut s = self.lock();
        loop {
            if stop.load(Ordering::Relaxed) {
                let next = std::mem::take(&mut s.relabel_next);
                s.relabel_waits = false;
                drop(s);
                if next {
                    // The evaluations and Explains that waited for the relabel's turn may read now.
                    self.changed.notify_all();
                }
                return false;
            }
            if s.evaluations == 0 || (s.relabel_next && s.reading == 0) {
                s.relabel = true;
                s.relabel_waits = false;
                s.relabel_next = false;
                return true;
            }
            s.relabel_waits = true;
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
        let freed = if s.evaluations > 0 {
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

    /// Ends the turn of an Advice evaluation or an Explain.
    fn end_turn(&self, explain: bool) {
        let mut s = self.lock();
        s.reading = s.reading.saturating_sub(1);
        if explain {
            s.explaining = s.explaining.saturating_sub(1);
        }
        if s.relabel_waits {
            s.relabel_next = true;
        }
        s.evaluations = s.evaluations.saturating_sub(1);
        if s.evaluations == 0 {
            // Freed for an evaluation that read without waiting (late): no later one counts them.
            s.freed = 0;
        }
        drop(s);
        self.changed.notify_all();
    }
}

impl Drop for AdviceTurn<'_> {
    fn drop(&mut self) {
        self.turns.end_turn(false);
    }
}

impl Drop for ExplainTurn<'_> {
    fn drop(&mut self) {
        self.turns.end_turn(true);
    }
}

#[cfg(test)]
#[path = "read_turns_tests.rs"]
mod tests;
