//! Memory provider (docs/design/sensors.md section 4.1): one persistent PDH query on `\Memory` and
//! `\Paging File(*)\% Usage` (English names, binary doubles) and the physical total from `GlobalMemoryStatusEx`.
//! Every series is on the entity `mem`.
//!
//! Memory compression (working set of the `Memory Compression` process) is not read here: it needs the NtQSI
//! class-5 snapshot, which took 8-11 ms per call on this machine (measured, 406 processes), so it waits for the
//! snapshot shared by the process metrics.
//!
//! Levels (bytes, lifetime, pagefile usage) are valid from the first sample; the `/sec` counters are rates, so
//! their first sample after construction or resume is invalid with RESET (bug class BC-02), never zero.
//!
//! The page-file counter is optional (item 465): a PC without a page file may have no `Paging File` object (the
//! counter cannot be added) or no instance of it. `mem.pagefile.usage` is described once a page file was read
//! (normally at the baseline collection; a page file first read later is described from the next tick on), and
//! left out until then; every other series samples either way.

use super::{Slots, desc, res, unavailable};
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesKind};
use perfy_model::units::Unit;
use perfy_win::{memory, pdh};

/// Source name of every series of this provider.
pub const SOURCE: &str = "pdh-mem";

/// `\Memory` counters in reading order (`M_*` are their positions); `true` marks a rate counter.
const COUNTERS: [(&str, bool); 13] = [
    ("\\Memory\\Available Bytes", false),
    ("\\Memory\\Committed Bytes", false),
    ("\\Memory\\Commit Limit", false),
    ("\\Memory\\Standby Cache Reserve Bytes", false),
    ("\\Memory\\Standby Cache Normal Priority Bytes", false),
    ("\\Memory\\Standby Cache Core Bytes", false),
    ("\\Memory\\Modified Page List Bytes", false),
    ("\\Memory\\Free & Zero Page List Bytes", false),
    (
        "\\Memory\\Long-Term Average Standby Cache Lifetime (s)",
        false,
    ),
    ("\\Memory\\Page Faults/sec", true),
    ("\\Memory\\Pages Input/sec", true),
    ("\\Memory\\Pages Output/sec", true),
    ("\\Memory\\Transition Pages RePurposed/sec", true),
];
const M_AVAILABLE: usize = 0;
const M_COMMITTED: usize = 1;
const M_COMMIT_LIMIT: usize = 2;
const M_STANDBY_RESERVE: usize = 3;
const M_STANDBY_NORMAL: usize = 4;
const M_STANDBY_CORE: usize = 5;
const M_MODIFIED: usize = 6;
const M_FREE_ZERO: usize = 7;
const M_STANDBY_LIFETIME: usize = 8;
const M_PAGE_FAULTS: usize = 9;
const M_PAGES_INPUT: usize = 10;
const M_PAGES_OUTPUT: usize = 11;
const M_REPURPOSED: usize = 12;

/// Optional: see the module documentation.
const PAGEFILE_COUNTER: &str = "\\Paging File(*)\\% Usage";

/// Series in `describe()` order (`S_*` are their positions). The page file's comes last, so that the description
/// without it keeps every other position.
const SERIES: [(&str, Unit, SeriesKind, f64); 14] = [
    ("mem.total", Unit::Byte, SeriesKind::Gauge, res::MEMORY_B),
    (
        "mem.available",
        Unit::Byte,
        SeriesKind::Gauge,
        res::MEMORY_B,
    ),
    ("mem.used", Unit::Byte, SeriesKind::Gauge, res::MEMORY_B),
    ("mem.commit", Unit::Byte, SeriesKind::Gauge, res::MEMORY_B),
    (
        "mem.commit.limit",
        Unit::Byte,
        SeriesKind::Gauge,
        res::MEMORY_B,
    ),
    ("mem.standby", Unit::Byte, SeriesKind::Gauge, res::MEMORY_B),
    ("mem.modified", Unit::Byte, SeriesKind::Gauge, res::MEMORY_B),
    ("mem.free", Unit::Byte, SeriesKind::Gauge, res::MEMORY_B),
    (
        "mem.standby.lifetime",
        Unit::Second,
        SeriesKind::Gauge,
        res::SECOND,
    ),
    (
        "mem.page_faults",
        Unit::PerSecond,
        SeriesKind::Gauge,
        res::RATE,
    ),
    (
        "mem.pages_input",
        Unit::PerSecond,
        SeriesKind::Gauge,
        res::RATE,
    ),
    (
        "mem.pages_output",
        Unit::PerSecond,
        SeriesKind::Gauge,
        res::RATE,
    ),
    (
        "mem.repurposed",
        Unit::PerSecond,
        SeriesKind::Gauge,
        res::RATE,
    ),
    (
        "mem.pagefile.usage",
        Unit::Ratio,
        SeriesKind::Gauge,
        res::RATIO,
    ),
];
const S_TOTAL: usize = 0;
const S_AVAILABLE: usize = 1;
const S_USED: usize = 2;
const S_COMMIT: usize = 3;
const S_COMMIT_LIMIT: usize = 4;
const S_STANDBY: usize = 5;
const S_MODIFIED: usize = 6;
const S_FREE: usize = 7;
const S_STANDBY_LIFETIME: usize = 8;
/// Rate series and the counter each one comes from.
const RATES: [(usize, usize); 4] = [
    (9, M_PAGE_FAULTS),
    (10, M_PAGES_INPUT),
    (11, M_PAGES_OUTPUT),
    (12, M_REPURPOSED),
];
/// The page file's series: the last one.
const S_PAGEFILE: usize = 13;
const _: () = assert!(S_PAGEFILE + 1 == SERIES.len());

/// What one tick read; `None` where a reading failed or had an invalid status.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Readings {
    /// `\Memory` counters by `M_*` position.
    pub counters: [Option<f64>; 13],
    /// `\Paging File(_Total)\% Usage`, in percent.
    pub pagefile_percent: Option<f64>,
    /// `GlobalMemoryStatusEx` physical total in bytes.
    pub total: Option<f64>,
}

/// The value of a single-instance counter array (the instance named `_Total` for wildcard arrays). An item PDH
/// marks invalid is a failed read (`None`); a valid item that is not finite is nonsense, kept for the runtime's
/// plausibility check (DEC-125, BC-551).
pub(crate) fn single_value(samples: &[pdh::Sample]) -> Option<f64> {
    let s = if samples.len() == 1 {
        samples.first()
    } else {
        samples.iter().find(|s| s.instance == "_Total")
    }?;
    s.is_valid().then_some(s.value)
}

/// Fills the slots of one tick. `primed` is false on the first sample after construction or resume: rate series
/// are then invalid with RESET whatever PDH returned. Unset slots are written as SOURCE_ERROR.
pub(crate) fn derive(r: &Readings, primed: bool, slots: &mut Slots) {
    let c = |m: usize| r.counters.get(m).copied().flatten();
    let standby = || Some(c(M_STANDBY_RESERVE)? + c(M_STANDBY_NORMAL)? + c(M_STANDBY_CORE)?);
    let levels = [
        (S_TOTAL, r.total),
        (S_AVAILABLE, c(M_AVAILABLE)),
        (
            S_USED,
            // As computed: a negative result is nonsense, flagged IMPLAUSIBLE by the runtime (DEC-125).
            r.total.zip(c(M_AVAILABLE)).map(|(t, a)| t - a),
        ),
        (S_COMMIT, c(M_COMMITTED)),
        (S_COMMIT_LIMIT, c(M_COMMIT_LIMIT)),
        (S_STANDBY, standby()),
        (S_MODIFIED, c(M_MODIFIED)),
        (S_FREE, c(M_FREE_ZERO)),
        (S_STANDBY_LIFETIME, c(M_STANDBY_LIFETIME)),
        (S_PAGEFILE, r.pagefile_percent.map(|p| p / 100.0)),
    ];
    for (s, v) in levels {
        if let Some(v) = v {
            slots.put(s, v);
        }
    }
    for (s, m) in RATES {
        if !primed {
            slots.invalid(s, SampleFlags::RESET);
        } else if let Some(v) = c(m) {
            slots.put(s, v);
        }
    }
}

/// The series of this provider, in `SERIES` order.
pub(crate) fn describe_series() -> Result<Vec<SeriesDesc>, ProviderError> {
    SERIES
        .iter()
        .map(|&(metric, unit, kind, lsb)| {
            desc(metric, EntityKey::memory(), SOURCE, unit, kind, lsb)
        })
        .collect()
}

/// The PDH calls of this provider: [`pdh::Query`] on the machine; the tests answer as a PC without a page file
/// would.
pub trait Counters: Send {
    type Id: Copy + Send;
    /// `PdhAddEnglishCounterW`.
    fn add(&mut self, path: &str) -> perfy_win::Result<Self::Id>;
    /// `PdhCollectQueryData`.
    fn collect(&mut self) -> perfy_win::Result<()>;
    /// Every instance of `counter` from the last collection.
    fn read(&self, counter: Self::Id) -> perfy_win::Result<Vec<pdh::Sample>>;
}

impl Counters for pdh::Query {
    type Id = pdh::CounterId;

    fn add(&mut self, path: &str) -> perfy_win::Result<pdh::CounterId> {
        self.add_english(path)
    }

    fn collect(&mut self) -> perfy_win::Result<()> {
        pdh::Query::collect(self)
    }

    fn read(&self, counter: pdh::CounterId) -> perfy_win::Result<Vec<pdh::Sample>> {
        self.read_array(counter)
    }
}

pub struct MemoryProvider<Q: Counters = pdh::Query> {
    query: Q,
    counters: Vec<Q::Id>,
    /// The page-file counter, when it could be added (item 465).
    pagefile: Option<Q::Id>,
    /// Every series, in [`SERIES`] order; the page file's, the last, is described once a page file was read.
    series: Vec<SeriesDesc>,
    /// A page file was read since construction (a valid value of [`PAGEFILE_COUNTER`]).
    pagefile_seen: bool,
    /// The description changed since the lane last asked ([`Provider::description_changed`]).
    redescribed: bool,
    /// A collection since construction or resume exists, so the next rate values are valid.
    primed: bool,
}

impl MemoryProvider {
    pub fn new() -> Result<MemoryProvider, ProviderError> {
        let query = pdh::Query::open().map_err(|e| unavailable("PdhOpenQueryW", &e))?;
        MemoryProvider::with(query)
    }
}

impl<Q: Counters> MemoryProvider<Q> {
    /// The provider on `query`.
    pub(crate) fn with(mut query: Q) -> Result<MemoryProvider<Q>, ProviderError> {
        let counters = COUNTERS
            .iter()
            .map(|(path, _)| query.add(path))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| unavailable("Memory counters", &e))?;
        // Item 465: optional; a PC without a page file may have no `Paging File` object.
        let pagefile = query.add(PAGEFILE_COUNTER).ok();
        // Baseline collection (BC-02); the first sample() is still invalid for rates.
        query
            .collect()
            .map_err(|e| unavailable("PdhCollectQueryData", &e))?;
        let mut p = MemoryProvider {
            query,
            counters,
            pagefile,
            series: describe_series()?,
            pagefile_seen: false,
            redescribed: false,
            primed: false,
        };
        p.pagefile_seen = p.pagefile.and_then(|c| p.value(c)).is_some();
        Ok(p)
    }

    /// The series described now: every one, or every one but the page file's while no page file was read.
    fn described(&self) -> &[SeriesDesc] {
        let n = if self.pagefile_seen {
            self.series.len()
        } else {
            S_PAGEFILE
        };
        self.series.get(..n).unwrap_or(&self.series)
    }

    /// The value of `counter` from the last collection ([`single_value`]).
    fn value(&self, counter: Q::Id) -> Option<f64> {
        self.query.read(counter).ok().and_then(|s| single_value(&s))
    }

    fn read(&self) -> Readings {
        Readings {
            counters: std::array::from_fn(|m| self.counters.get(m).and_then(|c| self.value(*c))),
            pagefile_percent: self.pagefile.and_then(|c| self.value(c)),
            total: memory::memory_status()
                .ok()
                .map(|m| m.total_physical as f64),
        }
    }
}

impl<Q: Counters> Provider for MemoryProvider<Q> {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.described().to_vec()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.query
            .collect()
            .map_err(|e| ProviderError::Transient(e.to_string()))?;
        let readings = self.read();
        let mut slots = Slots::new(self.described().len());
        derive(&readings, self.primed, &mut slots);
        self.primed = true;
        slots.write(out, SampleFlags::SOURCE_ERROR);
        // A page file read for the first time (its read at the start failed): described from the next tick on, as
        // the lane asks before each sample; this tick's values follow the description the lane holds.
        if !self.pagefile_seen && readings.pagefile_percent.is_some() {
            self.pagefile_seen = true;
            self.redescribed = true;
        }
        Ok(())
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.redescribed)
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if matches!(event, RuntimeEvent::Resume) {
            self.primed = false;
        }
    }
}

/// `crate::provider::Factory` for the memory provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(MemoryProvider::new()?))
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
