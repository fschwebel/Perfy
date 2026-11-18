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
//! not stepped, so the classifier sees a gap there, as online. Left apart: a drop in the last seconds of a run
//! before a stop reads as a crash's tail.

use perfy_analyze::pipeline::LOOKAHEAD;
use perfy_analyze::signals::SecondInput;
use perfy_model::time::Timestamp;

const SECOND_US: i64 = 1_000_000;

/// A second to step, and whether it is look-ahead only (its label is not recorded).
pub(crate) struct Fed {
    pub input: SecondInput,
    pub look_ahead: bool,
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
                self.end(out);
            } else if labelled {
                // A labelled second follows: the unlabelled ones were dropped, a gap for the classifier.
                self.held.clear();
                self.in_tail = false;
            } else {
                if self.held.len() < LOOKAHEAD {
                    self.held.push(input);
                }
                return;
            }
        }
        if labelled {
            out.push(Fed {
                input,
                look_ahead: false,
            });
        } else if consecutive && prev_labelled {
            self.in_tail = true;
            self.held.push(input);
        }
    }

    /// The end of the stored data (or of the run): the held seconds are a crash's tail, stepped as look-ahead.
    pub(crate) fn end(&mut self, out: &mut Vec<Fed>) {
        out.extend(self.held.drain(..).map(|input| Fed {
            input,
            look_ahead: true,
        }));
        self.in_tail = false;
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
}
