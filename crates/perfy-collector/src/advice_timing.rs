//! How long each part of one Advice evaluation took (ADVICE-BG): [`record`] runs an evaluation with a recorder on
//! the current thread, and the evaluation's entry points ([`crate::advice_cmd::evaluate`],
//! [`crate::workload_cmd::telemetry_read`]) call [`mark`] after each part. A mark outside [`record`] does nothing,
//! so the console host's `query advice` and the tests pay nothing for the hooks.
//!
//! A part's time is the time on the recorder's clock since the previous mark (or the start), so the parts add up to
//! the total. The recorder keeps at most [`MAX_PARTS`] parts; later marks are added to the last kept one. The clock
//! is `Instant`, which counts a sleep of the PC; the Advice worker records on its own clock and leaves out of the
//! times what its deadline does not count ([`Timings::leave_out`], item 502).

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Most parts kept per evaluation.
pub const MAX_PARTS: usize = 32;

/// A monotonic clock for [`record_on`]: the Advice worker's, `Instant::now` in the service (its tests move it
/// forward to stand for a sleep of the PC).
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The parts of one evaluation, in the order they ran, and its total.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Timings {
    pub parts: Vec<(&'static str, Duration)>,
    pub total: Duration,
    /// When the recording started on its clock, which places each part in time ([`Timings::leave_out`]); `None`
    /// when nothing was recorded.
    pub start: Option<Instant>,
}

impl Timings {
    /// "4.21 s: catalogue 0.01 s, memory (D4) 2.10 s, ..." (invariant format, two decimals).
    pub fn line(&self) -> String {
        let parts: Vec<String> = self
            .parts
            .iter()
            .map(|(name, d)| format!("{name} {:.2} s", d.as_secs_f64()))
            .collect();
        format!("{:.2} s: {}", self.total.as_secs_f64(), parts.join(", "))
    }

    /// Leaves `left` out of the part that overlaps the interval from `from` to `to` (on the recording's clock) the
    /// most, and out of the total, at most that overlap; returns the time left out. Item 502 (BC-2680): the Advice
    /// worker saw a step longer than it counts between two of its looks at the evaluation (a sleep of the PC, which
    /// the clock counts); the evaluation's thread, stopped as well, marked no part during the sleep, so the sleep
    /// lies within one part.
    pub fn leave_out(&mut self, from: Instant, to: Instant, left: Duration) -> Duration {
        let Some(mut begin) = self.start else {
            return Duration::ZERO;
        };
        let mut most: Option<(usize, Duration)> = None;
        for (i, (_, d)) in self.parts.iter().enumerate() {
            let end = begin.checked_add(*d).unwrap_or(begin);
            let overlap = end.min(to).saturating_duration_since(begin.max(from));
            if most.is_none_or(|(_, o)| overlap > o) {
                most = Some((i, overlap));
            }
            begin = end;
        }
        let Some((i, overlap)) = most else {
            return Duration::ZERO;
        };
        let cut = left.min(overlap);
        if let Some((_, d)) = self.parts.get_mut(i) {
            *d = d.saturating_sub(cut);
        }
        self.total = self.total.saturating_sub(cut);
        cut
    }
}

struct Recorder {
    /// `None`: `Instant::now`.
    clock: Option<Clock>,
    start: Instant,
    last: Instant,
    parts: Vec<(&'static str, Duration)>,
}

impl Recorder {
    fn now(&self) -> Instant {
        self.clock.as_ref().map_or_else(Instant::now, |c| c())
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

/// Ends the part that ran since the previous mark, under `name`. Outside [`record`]: nothing.
pub fn mark(name: &'static str) {
    CURRENT.with(|c| {
        if let Some(r) = c.borrow_mut().as_mut() {
            let now = r.now();
            let d = now.saturating_duration_since(r.last);
            r.last = now;
            if r.parts.len() < MAX_PARTS {
                r.parts.push((name, d));
            } else if let Some(last) = r.parts.last_mut() {
                last.1 = last.1.saturating_add(d);
            }
        }
    });
}

/// Runs `f` with a recorder on this thread and returns its result with the parts marked inside it. The time after
/// the last mark is the part "rest" (from 1 ms). A recorder already active (nested call) is kept and restored.
pub fn record<T>(f: impl FnOnce() -> T) -> (T, Timings) {
    record_with(None, f)
}

/// [`record`] on `clock` (the Advice worker's, item 502).
pub fn record_on<T>(clock: &Clock, f: impl FnOnce() -> T) -> (T, Timings) {
    record_with(Some(Arc::clone(clock)), f)
}

fn record_with<T>(clock: Option<Clock>, f: impl FnOnce() -> T) -> (T, Timings) {
    struct Restore(Option<Recorder>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            CURRENT.with(|c| *c.borrow_mut() = previous);
        }
    }
    let start = clock.as_ref().map_or_else(Instant::now, |c| c());
    let previous = CURRENT.with(|c| {
        c.borrow_mut().replace(Recorder {
            clock,
            start,
            last: start,
            parts: Vec::new(),
        })
    });
    let restore = Restore(previous);
    let out = f();
    let mine = CURRENT.with(|c| c.borrow_mut().take());
    drop(restore);
    let mut timings = Timings::default();
    if let Some(r) = mine {
        let now = r.now();
        let rest = now.saturating_duration_since(r.last);
        timings.parts = r.parts;
        if rest >= Duration::from_millis(1) && timings.parts.len() < MAX_PARTS {
            timings.parts.push(("rest", rest));
        }
        timings.total = now.saturating_duration_since(r.start);
        timings.start = Some(r.start);
    }
    (out, timings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_outside_a_recording_does_nothing() {
        mark("alone");
        let ((), t) = record(|| {});
        assert!(t.parts.iter().all(|(n, _)| *n != "alone"), "{t:?}");
    }

    #[test]
    fn parts_are_kept_in_order_and_add_up_to_the_total() {
        let ((), t) = record(|| {
            mark("first");
            std::thread::sleep(Duration::from_millis(5));
            mark("second");
        });
        let names: Vec<&str> = t.parts.iter().map(|(n, _)| *n).collect();
        assert_eq!(&names[..2], ["first", "second"]);
        let sum: Duration = t.parts.iter().map(|(_, d)| *d).sum();
        assert!(
            sum <= t.total && t.total >= Duration::from_millis(5),
            "{t:?}"
        );
    }

    #[test]
    fn parts_beyond_the_cap_are_added_to_the_last_kept_one() {
        let ((), t) = record(|| {
            for _ in 0..MAX_PARTS + 5 {
                mark("p");
            }
        });
        assert_eq!(t.parts.len(), MAX_PARTS);
    }

    #[test]
    fn the_line_names_each_part_with_two_decimals() {
        let t = Timings {
            parts: vec![("memory (D4)", Duration::from_millis(2100))],
            total: Duration::from_millis(4210),
            ..Timings::default()
        };
        assert_eq!(t.line(), "4.21 s: memory (D4) 2.10 s");
    }

    /// Item 502 (BC-2680): a step of 10 hours between two looks of the Advice worker, in the second of three parts,
    /// is left out of that part and of the total, all but the second the worker counts.
    #[test]
    fn a_step_left_out_comes_off_the_part_that_holds_it() {
        const S: Duration = Duration::from_secs(1);
        let start = Instant::now();
        let ten_hours = 36_000 * S;
        let mut t = Timings {
            parts: vec![("first", 2 * S), ("second", ten_hours + 3 * S), ("rest", S)],
            total: ten_hours + 6 * S,
            start: Some(start),
        };
        // The looks at 3 s and at 10 h 3.05 s: 10 h 0.05 s apart, of which the worker counts 1 s.
        let (from, to) = (start + 3 * S, start + ten_hours + 3 * S + S / 20);
        let left = to.saturating_duration_since(from).saturating_sub(S);
        let cut = t.leave_out(from, to, left);
        assert_eq!(
            (cut, t.parts.clone(), t.total),
            (
                left,
                vec![
                    ("first", 2 * S),
                    ("second", 3 * S + S - S / 20),
                    ("rest", S)
                ],
                6 * S + S - S / 20
            )
        );
    }
}
