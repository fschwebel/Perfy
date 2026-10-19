//! How long each part of one Advice evaluation took (ADVICE-BG): [`record`] runs an evaluation with a recorder on
//! the current thread, and the evaluation's entry points ([`crate::advice_cmd::evaluate`],
//! [`crate::workload_cmd::telemetry_read`]) call [`mark`] after each part. A mark outside [`record`] does nothing,
//! so the console host's `query advice` and the tests pay nothing for the hooks.
//!
//! A part's time is the wall time since the previous mark (or the start), so the parts add up to the total. The
//! recorder keeps at most [`MAX_PARTS`] parts; later marks are added to the last kept one.

use std::cell::RefCell;
use std::time::{Duration, Instant};

/// Most parts kept per evaluation.
pub const MAX_PARTS: usize = 32;

/// The parts of one evaluation, in the order they ran, and its total.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Timings {
    pub parts: Vec<(&'static str, Duration)>,
    pub total: Duration,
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
}

struct Recorder {
    start: Instant,
    last: Instant,
    parts: Vec<(&'static str, Duration)>,
}

thread_local! {
    static CURRENT: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

/// Ends the part that ran since the previous mark, under `name`. Outside [`record`]: nothing.
pub fn mark(name: &'static str) {
    CURRENT.with(|c| {
        if let Some(r) = c.borrow_mut().as_mut() {
            let now = Instant::now();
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
    struct Restore(Option<Recorder>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            CURRENT.with(|c| *c.borrow_mut() = previous);
        }
    }
    let start = Instant::now();
    let previous = CURRENT.with(|c| {
        c.borrow_mut().replace(Recorder {
            start,
            last: start,
            parts: Vec::new(),
        })
    });
    let restore = Restore(previous);
    let out = f();
    let now = Instant::now();
    let mine = CURRENT.with(|c| c.borrow_mut().take());
    drop(restore);
    let mut timings = Timings::default();
    if let Some(r) = mine {
        timings.parts = r.parts;
        let rest = now.saturating_duration_since(r.last);
        if rest >= Duration::from_millis(1) && timings.parts.len() < MAX_PARTS {
            timings.parts.push(("rest", rest));
        }
        timings.total = now.saturating_duration_since(r.start);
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
        };
        assert_eq!(t.line(), "4.21 s: memory (D4) 2.10 s");
    }
}
