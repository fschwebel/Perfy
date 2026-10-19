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

const PAGEFILE_COUNTER: &str = "\\Paging File(*)\\% Usage";

/// Series in `describe()` order (`S_*` are their positions).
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
        "mem.pagefile.usage",
        Unit::Ratio,
        SeriesKind::Gauge,
        res::RATIO,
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
const S_PAGEFILE: usize = 9;
/// Rate series and the counter each one comes from.
const RATES: [(usize, usize); 4] = [
    (10, M_PAGE_FAULTS),
    (11, M_PAGES_INPUT),
    (12, M_PAGES_OUTPUT),
    (13, M_REPURPOSED),
];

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

pub struct MemoryProvider {
    query: pdh::Query,
    counters: Vec<pdh::CounterId>,
    pagefile: pdh::CounterId,
    series: Vec<SeriesDesc>,
    /// A collection since construction or resume exists, so the next rate values are valid.
    primed: bool,
}

impl MemoryProvider {
    pub fn new() -> Result<MemoryProvider, ProviderError> {
        let mut query = pdh::Query::open().map_err(|e| unavailable("PdhOpenQueryW", &e))?;
        let counters = COUNTERS
            .iter()
            .map(|(path, _)| query.add_english(path))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| unavailable("Memory counters", &e))?;
        let pagefile = query
            .add_english(PAGEFILE_COUNTER)
            .map_err(|e| unavailable("Paging File counter", &e))?;
        // Baseline collection (BC-02); the first sample() is still invalid for rates.
        query
            .collect()
            .map_err(|e| unavailable("PdhCollectQueryData", &e))?;
        Ok(MemoryProvider {
            query,
            counters,
            pagefile,
            series: describe_series()?,
            primed: false,
        })
    }

    fn read(&self) -> Readings {
        let read = |c: &pdh::CounterId| {
            self.query
                .read_array(*c)
                .ok()
                .and_then(|s| single_value(&s))
        };
        Readings {
            counters: std::array::from_fn(|m| self.counters.get(m).and_then(read)),
            pagefile_percent: read(&self.pagefile),
            total: memory::memory_status()
                .ok()
                .map(|m| m.total_physical as f64),
        }
    }
}

impl Provider for MemoryProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.series.clone()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.query
            .collect()
            .map_err(|e| ProviderError::Transient(e.to_string()))?;
        let readings = self.read();
        let mut slots = Slots::new(self.series.len());
        derive(&readings, self.primed, &mut slots);
        self.primed = true;
        slots.write(out, SampleFlags::SOURCE_ERROR);
        Ok(())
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
