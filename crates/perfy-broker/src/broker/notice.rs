//! The broker's events (SG3B-F05, decision Q4 option B): errors, and Information events that the staged
//! `msi-upgrade` step reads as review evidence through `Get-PerfyBrokerEvent`. Perfy never reads its own state
//! back from the Application log (AR8); the events are evidence only.
//!
//! | id | level | text |
//! |---|---|---|
//! | [`id::STATE`] | Information | `rmsdk: Running after a passed side-effect check (<helper evidence>)`, or `rmsdk: <state> (<reason>): <detail>` when the source's state or reason changes, and at the end of a helper run when that text differs from the last state event |
//! | [`id::CLIENT`] | Information | `broker: client admitted (protocol <n>, build <id>)` |
//! | [`id::CHIP_IDS`] | Information | `pawnio: Super I/O chip IDs 0x2E=<v> 0x4E=<v>`, when a Super I/O detection (a helper start, a `Resume`, a detection after a refused image or an abandoned bus mutex; sent after the start's `Running`, or before the `Unavailable` (`NotSupported`) of a start with nothing to read, R476-A1) reads other words than the last line this broker run wrote (a repeat adds no fact), within a budget of its own of 30 an hour that is silent when used up, so that the text stays the exact line: `<v>` is `0x` and four upper-case hex digits, `none` when no chip answered (0xFFFF or 0x0000), or `-` for a slot not probed; its own id, so that the newest id 1 event of a source stays its state, which the staged checks read |
//! | [`id::BUS_HELD`] | Information | `pawnio: the <bus> is held after <n> failed cycles in a row, until the next start or resume: <error>`, with `<bus>` one of `ISA bus (Super I/O)`, `PCI bus (CPU temperatures)`, `SMBus (DIMM temperatures)`, `<n>` the helper's `MAX_FAILED_CYCLES` and `<error>` the error of the bus's last failed cycle as the helper sent it (item 473, R452-F3), when the helper names a held bus in a line that differs from the last one written since the helper last started or was told to `Resume` (those end its holds, so the same hold after one is written again; review of items 472 and 473, R-1), within a budget of its own of 30 an hour that is silent when used up; its own id, so that the newest id 1 event of a source stays its state and the newest id 4 event the chip IDs line |
//! | [`id::ERROR`] | Error | a side effect, a disabled state that cannot be persisted, a refused start, a helper run ended or limited by a flood |
//!
//! State events are limited to [`Budget::PER_HOUR`] per one-hour window (a window opens at its first event, so at
//! most twice that in any hour across a window's end), so a flapping helper cannot fill the
//! log; the next event after a suppression says how many were left out. The flood errors of a helper run (its
//! first dropped sample, a status flood) share that budget (N1r2b-L03): a helper can end a run that way about once a
//! minute. The statuses a helper sends during a run take a second budget of the same size (item 292 follow-up review
//! I-4): one that changes every second (records of zeros among readings, a contended bus) uses up only its own, and
//! the supervisor's events (the evidence of a verified start, the end of each run with `CrashLoop` or `Hung`, the
//! gates) keep theirs. Side-effect and persist errors are never budgeted.

use perfy_win::eventlog::{EventSource, Kind};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Event ids (the source's message file is .NET's `EventLogMessages.dll`, which formats every id as its first insertion string; the text is that one string).
pub mod id {
    /// The Ryzen Master source's state: `Running` with the helper's evidence, or a changed state or reason.
    pub const STATE: u32 = 1;
    /// A collector connection passed the identity and `Hello` checks.
    pub const CLIENT: u32 = 2;
    /// Errors.
    pub const ERROR: u32 = 3;
    /// The chip IDs the PawnIO helper's Super I/O detection read (a hardware fact, not a state).
    pub const CHIP_IDS: u32 = 4;
    /// A bus the PawnIO helper holds after its failed cycles, and why (item 473; not a state: the source stays
    /// Running while the other buses read).
    pub const BUS_HELD: u32 = 5;
}

type Sink = dyn Fn(Kind, u32, &str) + Send + Sync;

/// Where the broker's events go.
#[derive(Clone)]
pub struct Notices(Arc<Sink>);

impl Notices {
    /// Standard error, and the event source when there is one (the service).
    pub fn log(source: Option<EventSource>) -> Notices {
        Notices(Arc::new(move |kind, id, text| {
            eprintln!("perfy-broker: {text}");
            if let Some(s) = &source {
                let _ = s.report(kind, id, text);
            }
        }))
    }

    /// Nothing (the server's own tests).
    #[cfg(test)]
    pub fn none() -> Notices {
        Notices(Arc::new(|_, _, _| {}))
    }

    /// Any sink (tests that read the events).
    #[cfg(test)]
    pub fn from_fn(f: impl Fn(Kind, u32, &str) + Send + Sync + 'static) -> Notices {
        Notices(Arc::new(f))
    }

    pub fn info(&self, id: u32, text: &str) {
        (self.0)(Kind::Information, id, text);
    }

    pub fn error(&self, text: &str) {
        (self.0)(Kind::Error, id::ERROR, text);
    }
}

/// The budget of the state events per one-hour window, opened at the window's first event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budget {
    window_start: Option<Instant>,
    used: u32,
    suppressed: u32,
}

impl Default for Budget {
    fn default() -> Self {
        Budget::new()
    }
}

impl Budget {
    /// State events per hour.
    pub const PER_HOUR: u32 = 30;
    const WINDOW: Duration = Duration::from_secs(3600);

    pub const fn new() -> Budget {
        Budget {
            window_start: None,
            used: 0,
            suppressed: 0,
        }
    }

    /// Whether an event may be written at `now`; `Some(n)`: yes, after `n` suppressed ones.
    pub fn take(&mut self, now: Instant) -> Option<u32> {
        if self
            .window_start
            .is_none_or(|s| now.saturating_duration_since(s) >= Self::WINDOW)
        {
            self.window_start = Some(now);
            self.used = 0;
        }
        if self.used >= Self::PER_HOUR {
            self.suppressed = self.suppressed.saturating_add(1);
            return None;
        }
        self.used += 1;
        Some(std::mem::take(&mut self.suppressed))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn the_budget_allows_thirty_events_per_hour_and_counts_the_rest() {
        let t0 = Instant::now();
        let mut b = Budget::new();
        for _ in 0..Budget::PER_HOUR {
            assert_eq!(b.take(t0), Some(0));
        }
        assert_eq!(b.take(t0 + Duration::from_secs(10)), None);
        assert_eq!(b.take(t0 + Duration::from_secs(20)), None);
        assert_eq!(
            b.take(t0 + Duration::from_secs(3600)),
            Some(2),
            "a new hour, two left out"
        );
        assert_eq!(b.take(t0 + Duration::from_secs(3601)), Some(0));
    }

    #[test]
    fn notices_reach_their_sink_with_level_and_id() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        let n = Notices::from_fn(move |k, id, t| s.lock().unwrap().push((k, id, t.to_owned())));
        n.info(id::CLIENT, "a");
        n.error("b");
        assert_eq!(
            *seen.lock().unwrap(),
            [
                (Kind::Information, id::CLIENT, "a".to_owned()),
                (Kind::Error, id::ERROR, "b".to_owned())
            ]
        );
    }
}
