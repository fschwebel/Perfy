//! Which stored seconds a replay of the classifier steps (the relabel and Explain's recompute; analytics.md §11.3):
//! the seconds the online classifier labelled, and the look-ahead it had read past the last of them.
//!
//! A stored second without a stored label never reached the online classifier (its queue was full, a gap for it), or
//! reached it and was waiting for its look-ahead when the collector ended without its stop (a crash: the classifier
//! settles a second's label with the [`LOOKAHEAD`] seconds after it, DEC-224). The store records neither the drops
//! nor the crash, so the run of the seconds tells them apart: unlabelled seconds right after a labelled one that end
//! their run of consecutive seconds (no labelled second follows before a gap or the end of the data) are a crash's
//! tail, and the first [`LOOKAHEAD`] of them are stepped as look-ahead only (their own labels are not recorded, as
//! the online classifier wrote none); unlabelled seconds that a labelled one follows in the run were dropped and are
//! not stepped, so the classifier sees a gap there, as online. An unlabelled run longer than [`RUN_END_SECONDS`]
//! is stepped as a tail whatever follows, but not as a crash ([`Fed::crash`]): the ticks went on, so the collector
//! did not stop there and the relabel reads no stop after it (item 626's review). Left apart: a drop in the last
//! seconds of a run, at any gap after it, reads as a crash's tail, and the relabel reads a stop at that gap unless a
//! row, stored or held open by the online classifier, is across it (item 626 and its second review,
//! `relabel::Restarts`). A second the idle gate cannot judge (LV-03) has no label online either: the callers take it
//! as labelled, so the classifier decides between a short stall and the end of the run, as online.

use perfy_analyze::pipeline::LOOKAHEAD;
use perfy_analyze::signals::SecondInput;
use perfy_model::time::Timestamp;

const SECOND_US: i64 = 1_000_000;
/// An unlabelled run longer than this after a labelled second is stepped as a tail whatever follows (its first
/// [`LOOKAHEAD`] seconds as look-ahead), but is a crash's tail only when it ends its run of consecutive ticks
/// ([`Fed::crash`]): one cut by this length inside a run of ticks was dropped by the online queue while the collector
/// went on (item 626's review). The span is the relabel's silence, after which the next second ends every open
/// session and episode (the session and the episode merge gaps, + 1 s; analytics.md §8 d, §11.2), and the span
/// Explain reads past its look-ahead.
pub(crate) const RUN_END_SECONDS: i64 = perfy_analyze::session::MERGE_GAP_SECONDS
    + perfy_analyze::pipeline::EPISODE_MERGE_GAP_SECONDS
    + 1;

/// A second to step, and whether it is look-ahead only (its label is not recorded).
pub(crate) struct Fed {
    pub input: SecondInput,
    pub look_ahead: bool,
    /// For a look-ahead second: its tail ended at a gap of the ticks or at the end of the data, where the collector
    /// may have stopped (a crash). `false` for a tail cut by its length ([`RUN_END_SECONDS`]) inside a run of
    /// consecutive ticks: the collector went on there, and its online queue dropped the seconds (item 626's review).
    pub crash: bool,
}

/// The rule of the module over the stored seconds, in tick order.
#[derive(Default)]
pub(crate) struct LabelFeed {
    /// The previous stored second and whether it had a stored label.
    prev: Option<(Timestamp, bool)>,
    /// The unlabelled seconds of the current run after a labelled one, at most [`LOOKAHEAD`] of them.
    held: Vec<SecondInput>,
    /// Whether the current run of consecutive seconds is in its unlabelled part after a labelled second.
    in_tail: bool,
    /// The unlabelled seconds of that part so far.
    run: i64,
}

impl LabelFeed {
    pub(crate) fn new() -> LabelFeed {
        LabelFeed::default()
    }

    /// Takes the next stored second (`labelled`: it has a stored label); appends the seconds to step now to `out`.
    pub(crate) fn take(&mut self, input: SecondInput, labelled: bool, out: &mut Vec<Fed>) {
        let consecutive = self
            .prev
            .is_some_and(|(t, _)| input.t.micros_since(t) == SECOND_US);
        let prev_labelled = self.prev.is_some_and(|(_, l)| l);
        self.prev = Some((input.t, labelled));
        if self.in_tail {
            if !consecutive {
                // The run ended without a labelled second: a crash's tail.
                self.emit(out, true);
            } else if labelled {
                // A labelled second follows: the unlabelled ones were dropped, a gap for the classifier.
                self.held.clear();
                self.in_tail = false;
            } else {
                if self.held.len() < LOOKAHEAD {
                    self.held.push(input);
                }
                self.run = self.run.saturating_add(1);
                if self.run > RUN_END_SECONDS {
                    // The ticks went on: the online queue dropped these seconds, the collector did not stop.
                    self.emit(out, false);
                }
                return;
            }
        }
        if labelled {
            out.push(Fed {
                input,
                look_ahead: false,
                crash: false,
            });
        } else if consecutive && prev_labelled {
            self.in_tail = true;
            self.run = 1;
            self.held.push(input);
        }
    }

    /// The end of the stored data: the held seconds are a crash's tail, stepped as look-ahead.
    pub(crate) fn end(&mut self, out: &mut Vec<Fed>) {
        self.emit(out, true);
    }

    /// Steps the held seconds as look-ahead, `crash` when their run of ticks ended with them.
    fn emit(&mut self, out: &mut Vec<Fed>, crash: bool) {
        out.extend(self.held.drain(..).map(|input| Fed {
            input,
            look_ahead: true,
            crash,
        }));
        self.in_tail = false;
        self.run = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn second(t: i64) -> SecondInput {
        SecondInput::empty(Timestamp::from_secs(t))
    }

    /// Feeds `(second, labelled)` and ends; returns the stepped seconds with `true` for look-ahead only.
    fn fed(seconds: &[(i64, bool)]) -> Vec<(i64, bool)> {
        let mut feed = LabelFeed::new();
        let mut out = Vec::new();
        for (t, labelled) in seconds {
            feed.take(second(*t), *labelled, &mut out);
        }
        feed.end(&mut out);
        out.iter()
            .map(|f| (f.input.t.micros() / SECOND_US, f.look_ahead))
            .collect()
    }

    #[test]
    fn a_crash_tail_is_stepped_as_look_ahead() {
        let got = fed(&[(1, true), (2, true), (3, false), (4, false), (5, false)]);
        assert_eq!(got, [(1, false), (2, false), (3, true), (4, true)]);
    }

    #[test]
    fn a_crash_tail_ends_at_a_gap() {
        let got = fed(&[(1, true), (2, false), (10, true), (11, true)]);
        assert_eq!(got, [(1, false), (2, true), (10, false), (11, false)]);
    }

    #[test]
    fn a_dropped_second_followed_by_a_labelled_one_is_a_gap() {
        let got = fed(&[(1, true), (2, false), (3, false), (4, true)]);
        assert_eq!(got, [(1, false), (4, false)]);
    }

    #[test]
    fn unlabelled_seconds_not_after_a_labelled_one_are_not_stepped() {
        let got = fed(&[(1, false), (2, false), (5, true)]);
        assert_eq!(got, [(5, false)]);
    }
    /// 322 (review L3, BC-3024): an unlabelled run longer than [`RUN_END_SECONDS`] after a labelled second is
    /// stepped as a tail whatever follows, for the relabel (whose silence ends the run there) and Explain alike.
    #[test]
    fn an_unlabelled_run_longer_than_the_run_end_is_stepped_as_a_tail() {
        let run = RUN_END_SECONDS + 1;
        let mut seconds = vec![(1, true)];
        seconds.extend((2..2 + run).map(|t| (t, false)));
        seconds.push((2 + run, true));
        let got = fed(&seconds);
        assert_eq!(got, [(1, false), (2, true), (3, true), (2 + run, false)]);
    }

    /// Item 626's review (BC-3730): the tail of a run that a gap of the ticks or the end of the data ends may be a
    /// crash's; a tail cut by its length inside a run of consecutive ticks is not (the collector went on).
    #[test]
    fn only_a_tail_that_ends_its_run_of_ticks_may_be_a_crash() {
        let crashes = |seconds: &[(i64, bool)]| {
            let mut feed = LabelFeed::new();
            let mut out = Vec::new();
            for (t, labelled) in seconds {
                feed.take(second(*t), *labelled, &mut out);
            }
            feed.end(&mut out);
            out.iter()
                .filter(|f| f.look_ahead)
                .map(|f| f.crash)
                .collect::<Vec<bool>>()
        };
        let run = RUN_END_SECONDS + 1;
        let mut long: Vec<(i64, bool)> = vec![(1, true)];
        long.extend((2..2 + run).map(|t| (t, false)));
        long.push((2 + run, true));
        assert_eq!(
            (
                crashes(&[(1, true), (2, false), (10, true)]),
                crashes(&[(1, true), (2, false), (3, false)]),
                crashes(&long),
            ),
            (vec![true], vec![true, true], vec![false, false]),
            "(a tail ended by a gap of the ticks, by the end of the data, by its length inside a run of ticks)"
        );
    }
}
