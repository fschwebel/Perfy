//! Debouncing of the PresentMon target (M8): the classifier's rule (`perfy_analyze::workload::presentmon_target`,
//! analytics.md §4) names a candidate every second; the capture follows it only once it held for
//! [`START_AFTER`] seconds in a row, and stops [`STOP_AFTER`] seconds after the last second that named it. An
//! Alt+Tab to the desktop and back therefore keeps the child, and a one-second foreground flicker never starts
//! one. A candidate that differs from the current target takes over after its own [`START_AFTER`] seconds. The
//! collector's sink names a running target again while it stays the foreground whatever the rule says (the hold,
//! 2026-10-09), so "named" here means "named by the rule, or held".

use super::supervisor::Target;

/// Seconds a new candidate must hold before the capture starts or switches to it.
pub const START_AFTER: u32 = 2;
/// Seconds without the current target before the capture stops.
pub const STOP_AFTER: u32 = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Targeting {
    candidate: Option<Target>,
    held: u32,
    current: Option<Target>,
    missing: u32,
}

impl Targeting {
    pub fn new() -> Targeting {
        Targeting::default()
    }

    /// One second's candidate; returns the target to capture now.
    pub fn observe(&mut self, candidate: Option<Target>) -> Option<Target> {
        if candidate.is_some() && candidate == self.current {
            self.missing = 0;
            self.candidate = None;
            self.held = 0;
            return self.current;
        }
        if candidate.is_some() && candidate == self.candidate {
            self.held = self.held.saturating_add(1);
        } else {
            self.candidate = candidate;
            self.held = u32::from(candidate.is_some());
        }
        if self.candidate.is_some() && self.held >= START_AFTER {
            self.current = self.candidate.take();
            self.held = 0;
            self.missing = 0;
        } else if self.current.is_some() {
            self.missing = self.missing.saturating_add(1);
            if self.missing >= STOP_AFTER {
                self.current = None;
                self.missing = 0;
            }
        }
        self.current
    }

    pub fn current(&self) -> Option<Target> {
        self.current
    }

    /// Drops `target` at once, as the current target and as a candidate (SG4-F02: its (PID, CreateTime) left
    /// the process snapshot, so it never comes back). Returns whether it was the current target.
    pub fn forget(&mut self, target: Target) -> bool {
        if self.candidate == Some(target) {
            self.candidate = None;
            self.held = 0;
        }
        if self.current == Some(target) {
            self.current = None;
            self.missing = 0;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Target = Target {
        pid: 10,
        create_time: 1,
        session: 1,
    };
    const B: Target = Target {
        pid: 20,
        create_time: 2,
        session: 1,
    };

    fn run(seq: &[Option<Target>]) -> Vec<Option<Target>> {
        let mut t = Targeting::new();
        seq.iter().map(|c| t.observe(*c)).collect()
    }

    #[test]
    fn a_candidate_starts_after_two_seconds() {
        assert_eq!(run(&[Some(A), Some(A), Some(A)]), [None, Some(A), Some(A)]);
    }

    #[test]
    fn a_one_second_flicker_never_starts_a_capture() {
        assert_eq!(
            run(&[Some(A), None, Some(A), None]),
            [None, None, None, None]
        );
    }

    #[test]
    fn the_capture_survives_a_short_absence_and_stops_after_five_seconds() {
        let mut seq = vec![Some(A), Some(A)];
        seq.extend([None; 4]);
        seq.push(Some(A));
        seq.extend([None; 5]);
        let out = run(&seq);
        assert_eq!(out[1..7], [Some(A); 6]);
        assert_eq!(out[7..11], [Some(A); 4]);
        assert_eq!(out[11], None);
    }

    #[test]
    fn another_candidate_takes_over_after_its_own_two_seconds() {
        assert_eq!(
            run(&[Some(A), Some(A), Some(B), Some(B), Some(B)]),
            [None, Some(A), Some(A), Some(B), Some(B)]
        );
    }

    #[test]
    fn a_reused_pid_is_another_target() {
        let a2 = Target {
            pid: A.pid,
            create_time: 9,
            session: 1,
        };
        assert_eq!(
            run(&[Some(A), Some(A), Some(a2), Some(a2)]),
            [None, Some(A), Some(A), Some(a2)]
        );
    }

    #[test]
    fn a_forgotten_target_stops_at_once_and_needs_its_full_debounce_again() {
        let mut t = Targeting::new();
        t.observe(Some(A));
        assert_eq!(t.observe(Some(A)), Some(A));
        assert!(t.forget(A));
        assert_eq!(t.current(), None);
        assert_eq!(t.observe(None), None, "no five-second tail");
        assert!(!t.forget(B), "B was never the target");
    }
}
