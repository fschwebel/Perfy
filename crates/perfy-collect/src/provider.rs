//! The provider interface (docs/design/sensors.md section 14): every source of samples implements
//! [`Provider`]. The runtime registers the series a provider describes, calls `sample()` once per tick of the
//! provider's cadence on its lane, and turns what the provider wrote into group frames for the writer.
//!
//! Providers know their series only by a local index (position in `describe()`); the runtime maps those to
//! store series ids. A provider never sees the store, the clock source or other providers.

use perfy_model::frame::SampleFlags;
use perfy_model::identity::SeriesDesc;
use perfy_model::process::ProcessTick;
use perfy_model::status::ReasonCode;
use perfy_model::time::{QpcInstant, Timestamp};
use std::fmt;

/// Which runtime thread runs a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    /// The 1 Hz fast lane: cheap queries (PDH, NtQuerySystemInformation, IP Helper). Soft budget 20 ms.
    Fast,
    /// A lane of its own (storage health, inventory; EMI at 1 s). Soft budget: the period, at most 30 s.
    Slow,
}

/// How often and where a provider samples. Ticks are aligned to whole multiples of the period in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cadence {
    /// Period in microseconds (1 s for the fast lane).
    pub period_us: i64,
    pub lane: Lane,
}

impl Cadence {
    pub const FAST_1S: Cadence = Cadence {
        period_us: 1_000_000,
        lane: Lane::Fast,
    };
}

/// What a provider knows about the current tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickCtx {
    /// The scheduled tick (UTC, on the provider's grid).
    pub tick: Timestamp,
    /// The monotonic time when the lane started this tick.
    pub qpc: QpcInstant,
    /// QPC ticks per second.
    pub qpc_frequency: u64,
}

/// Where a provider writes the values of one tick, by local series index, and the non-series records of the
/// tick (the process rows; sensors.md §4.2), which the runtime carries next to the frame of the same tick.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct FrameWriter {
    entries: Vec<(usize, Option<f64>, SampleFlags)>,
    processes: Option<ProcessTick>,
    /// The reason the source works in part this tick ([`FrameWriter::degraded`]).
    degraded: Option<(ReasonCode, String)>,
}

impl FrameWriter {
    pub fn new() -> FrameWriter {
        FrameWriter::default()
    }

    /// A value in SI units for series `index` (its position in `describe()`).
    pub fn put(&mut self, index: usize, value: f64) {
        self.entries.push((index, Some(value), SampleFlags::NONE));
    }

    /// A value with flags (for example ESTIMATED or CLAMPED).
    pub fn put_flagged(&mut self, index: usize, value: f64, flags: SampleFlags) {
        self.entries.push((index, Some(value), flags));
    }

    /// No value for this tick, with the reason as flags (for example SOURCE_ERROR or RESET).
    pub fn invalid(&mut self, index: usize, flags: SampleFlags) {
        self.entries.push((index, None, flags));
    }

    /// The written entries; the runtime validates indexes and drops duplicates (the first one wins).
    pub fn entries(&self) -> &[(usize, Option<f64>, SampleFlags)] {
        &self.entries
    }

    /// The per-process rows of this tick (at most `perfy_model::process::MAX_ROWS`; the runtime folds rows
    /// beyond into the "other" bucket and counts them). A second call replaces the first.
    pub fn put_processes(&mut self, tick: ProcessTick) {
        self.processes = Some(tick);
    }

    /// The process rows written this tick, if any.
    pub fn processes(&self) -> Option<&ProcessTick> {
        self.processes.as_ref()
    }

    /// Takes the process rows written this tick.
    pub fn take_processes(&mut self) -> Option<ProcessTick> {
        self.processes.take()
    }

    /// The source works in part this tick: its values are written, and its status is Degraded with this reason and
    /// detail instead of Ok (security review of item 309, M2: the agent's GPU source that sends values without its
    /// ADLX timestamp check, or no values of a GPU whose sample is frozen). A second call replaces the first.
    pub fn degraded(&mut self, reason: ReasonCode, detail: String) {
        self.degraded = Some((reason, detail));
    }

    /// Takes the reason written by [`FrameWriter::degraded`] this tick, if any.
    pub fn take_degraded(&mut self) -> Option<(ReasonCode, String)> {
        self.degraded.take()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.processes = None;
        self.degraded = None;
    }
}

/// Lifecycle events forwarded to every provider, and the runtime's hold commands (`Hold`, `Release`), which
/// no provider receives (the state machine is described on `runtime::Gate` and in docs/design/sensors.md §14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeEvent {
    Suspend,
    /// After resume: deltas restart (RESET), sessions to vendor code are reopened. Also delivered before the
    /// first tick after a `Release` and after a panic restart.
    Resume,
    /// The wall clock stepped by this many microseconds.
    TimeStep {
        delta_us: i64,
    },
    DeviceChange,
    ConfigChanged,
    /// The user stopped recording (#88): no provider is called and no frame reaches the sink until `Release`,
    /// without a timeout. Never delivered to a provider.
    Hold,
    /// The user started recording again: the providers get `Resume` before their next tick, once the system is
    /// not suspended either. Never delivered to a provider.
    Release,
}

/// Why a provider cannot run or could not sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// The source cannot work here (missing device, missing rights, missing vendor runtime); the runtime marks
    /// it Unavailable with this reason and stops calling it until its lane starts again (at the runtime's start,
    /// or when the watchdog restarts the lane after a hung call): a device or configuration change does not call
    /// it again (N4-COL-09).
    Unavailable { reason: ReasonCode, detail: String },
    /// This tick failed; the next one is tried normally. The runtime writes SOURCE_ERROR samples.
    Transient(String),
    /// The component behind the provider is not there now (a service that is stopped or not installed, such
    /// as the broker: `BrokerNotRunning`); this tick has no values. The runtime writes SOURCE_ERROR samples and
    /// reports the source Unavailable with this reason, and keeps calling the provider, which recovers by
    /// itself once the component is back (M4b).
    Absent { reason: ReasonCode, detail: String },
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProviderError::Unavailable { reason, detail } => {
                write!(f, "unavailable ({reason:?}): {detail}")
            }
            ProviderError::Transient(detail) => write!(f, "transient error: {detail}"),
            ProviderError::Absent { reason, detail } => write!(f, "absent ({reason:?}): {detail}"),
        }
    }
}

impl std::error::Error for ProviderError {}

/// A source of samples.
pub trait Provider: Send {
    /// Short source name, used in series keys (`SourceName` rules: lower case, at most 32 characters).
    fn source(&self) -> &str;

    /// The series this provider writes, in a fixed order; their positions are the local indexes. Called once
    /// after construction and again after `DeviceChange` or `ConfigChanged`.
    fn describe(&self) -> Vec<SeriesDesc>;

    fn cadence(&self) -> Cadence;

    /// Samples one tick. Must return within the lane budget and must not block on I/O without a timeout.
    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError>;

    /// Lifecycle notification; the default ignores it.
    fn on_event(&mut self, _event: &RuntimeEvent) {}

    /// True when the provider's series changed by themselves since its last `describe()` (for example a client
    /// that declared new ones, M4a): the lane then calls `describe()` again before the next `sample()`, as after
    /// `DeviceChange`. Checked once per tick; the default is false.
    fn description_changed(&mut self) -> bool {
        false
    }

    /// The status of a provider that knows before its first sample that it cannot run ([`Unstarted`]): registration
    /// gives the source this status instead of `Ok` and does not schedule it, so its first published status is the
    /// known one (item 647, BC-3901). `None`, the default, for a provider that runs: its status is `Ok` until its
    /// first sample says otherwise.
    fn known_status(&self) -> Option<(ReasonCode, String)> {
        None
    }
}

/// Builds a provider, or says why it cannot run on this machine.
pub type Factory = fn() -> Result<Box<dyn Provider>, ProviderError>;

/// A source whose factory or start failed (SIDE-01): it describes no series and answers every call with the
/// failure as `Unavailable`, so the source has a status with its reason, as a source that runs and fails does,
/// instead of being missing from the status list (the window then read it as "not known"). Registration gives it
/// that status at once ([`Provider::known_status`], item 647: its first published status was `Ok`, the registration
/// status of a provider not sampled yet) and the runtime never calls it: the factory is not retried before the
/// service restarts (N4-COL-09).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unstarted {
    source: String,
    reason: ReasonCode,
    detail: String,
}

impl Unstarted {
    /// The status of `source` after its factory gave `error`: an `Unavailable` or `Absent` error keeps its reason,
    /// a `Transient` one is `Transient`.
    pub fn new(source: &str, error: &ProviderError) -> Unstarted {
        let (reason, detail) = match error {
            ProviderError::Unavailable { reason, detail }
            | ProviderError::Absent { reason, detail } => (*reason, detail.clone()),
            ProviderError::Transient(detail) => (ReasonCode::Transient, detail.clone()),
        };
        Unstarted {
            source: source.to_owned(),
            reason,
            detail,
        }
    }
}

impl Provider for Unstarted {
    fn source(&self) -> &str {
        &self.source
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        Vec::new()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, _out: &mut FrameWriter) -> Result<(), ProviderError> {
        Err(ProviderError::Unavailable {
            reason: self.reason,
            detail: self.detail.clone(),
        })
    }

    fn known_status(&self) -> Option<(ReasonCode, String)> {
        Some((self.reason, self.detail.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SIDE-01: an unstarted source keeps its factory's reason (a transient one reads as Transient), describes no
    /// series and answers every sample with it.
    #[test]
    fn an_unstarted_source_reports_its_factory_error_at_every_sample() {
        let ctx = TickCtx {
            tick: Timestamp::from_secs(1),
            qpc: QpcInstant(0),
            qpc_frequency: 10_000_000,
        };
        let cases = [
            (
                ProviderError::Unavailable {
                    reason: ReasonCode::NotPresent,
                    detail: "no WLAN interface".into(),
                },
                ReasonCode::NotPresent,
            ),
            (
                ProviderError::Absent {
                    reason: ReasonCode::BrokerNotRunning,
                    detail: "the hardware sensors service is not installed".into(),
                },
                ReasonCode::BrokerNotRunning,
            ),
            (
                ProviderError::Transient("busy".into()),
                ReasonCode::Transient,
            ),
        ];
        for (error, reason) in cases {
            let mut p = Unstarted::new("wlan", &error);
            assert_eq!((p.source(), p.describe().len()), ("wlan", 0));
            let mut out = FrameWriter::new();
            for _ in 0..2 {
                match p.sample(&ctx, &mut out) {
                    Err(ProviderError::Unavailable { reason: r, .. }) => assert_eq!(r, reason),
                    other => panic!("{other:?}"),
                }
            }
            assert!(out.entries().is_empty());
        }
    }

    #[test]
    fn the_frame_writer_keeps_values_flags_and_order() {
        let mut w = FrameWriter::new();
        w.put(0, 1.5);
        w.put_flagged(2, 3.0, SampleFlags::ESTIMATED);
        w.invalid(1, SampleFlags::SOURCE_ERROR);
        assert_eq!(
            w.entries(),
            [
                (0, Some(1.5), SampleFlags::NONE),
                (2, Some(3.0), SampleFlags::ESTIMATED),
                (1, None, SampleFlags::SOURCE_ERROR),
            ]
        );
        w.clear();
        assert!(w.entries().is_empty());
    }

    #[test]
    fn the_frame_writer_carries_process_rows_until_cleared() {
        let mut w = FrameWriter::new();
        assert!(w.processes().is_none());
        let tick = ProcessTick {
            rows: Vec::new(),
            other: perfy_model::process::OtherBucket {
                processes: 3,
                ..Default::default()
            },
            foreground: None,
        };
        w.put_processes(tick.clone());
        assert_eq!(w.processes(), Some(&tick));
        w.clear();
        assert!(w.processes().is_none(), "clear forgets the rows");
        w.put_processes(tick.clone());
        assert_eq!(w.take_processes(), Some(tick));
        assert!(w.processes().is_none());
    }
}
