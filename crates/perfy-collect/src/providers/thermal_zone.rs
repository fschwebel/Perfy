//! `pdh-tz` source (item 241; docs/design/sensors.md section 19): the ACPI thermal zones Windows reports, every 5 s
//! on a slow lane of its own.
//!
//! Each tick collects `\Thermal Zone Information(*)\High Precision Temperature` (tenths of a kelvin; English counter
//! path, binary doubles) and writes one `board.temp.zone` series per zone, on the entity
//! `chip/acpitz:<instance name>` (the zone's ACPI path in lower case, for example `chip/acpitz:\_tz.thm0`).
//!
//! Which sensor a zone reads is the firmware's choice, and nothing names it: a zone can follow the CPU closely (a
//! tester's Intel laptop, 2026-11-13: 81.1 then 55.1 degrees C 10 s apart), read the board, or report a constant. The
//! series is therefore never a CPU temperature; the window shows it only while no CPU temperature is read (DEC-202).
//!
//! Values (DEC-125): a reading of 0 K or below is a zone without a temperature, left absent without a flag; an item
//! PDH marks invalid is a source error; every other value is written as read, so the catalogue's range flags the
//! implausible ones. A name met twice keeps its first item; at most [`MAX_ZONES`] zones are read.
//!
//! Series and failures (AGENTS.md section 15): a PC without a zone (most desktops) describes none and reports the
//! source absent (`NotPresent`) at every tick, as `battery` does; a change of the zone set is described again before
//! the next tick (`description_changed`), and the tick that sees it writes nothing. A failed collection is
//! `Transient`. The factory fails only when the counter cannot be added (`Unavailable`).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::{desc, unavailable};
use crate::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesKind};
use perfy_model::status::ReasonCode;
use perfy_model::units::Unit;
use perfy_win::pdh;

/// Source name of the thermal-zone series.
pub const SOURCE: &str = "pdh-tz";
/// The one metric of this source.
pub const METRIC: &str = "board.temp.zone";
/// The sampling period: 5 s, on a slow lane of its own (`perfy_model::metrics::SLOW_SOURCES`).
pub const PERIOD_US: i64 = 5_000_000;
/// Most zones read (a laptop has one to a few).
pub const MAX_ZONES: usize = 32;
/// Resolution of the series: 0.1 degrees C, the counter's own step.
const RESOLUTION: f64 = 0.1;
/// The counter: tenths of a kelvin per zone.
const COUNTER: &str = "\\Thermal Zone Information(*)\\High Precision Temperature";
/// The prefix of a zone's chip name.
pub const CHIP_PREFIX: &str = "acpitz:";

/// The OS read of [`ThermalZoneProvider`]: PDH on Windows ([`PdhZones`]), or a script in tests.
pub trait ZoneOs: Send {
    /// One collection of [`COUNTER`]: every instance with its value and status.
    fn read(&mut self) -> Result<Vec<pdh::Sample>, perfy_win::Error>;
}

/// `PDH_NO_DATA` (pdhmsg.h): the collection found no instance of the counter, the answer on a PC without a zone
/// (measured on the development PC, 2026-11-13).
const PDH_NO_DATA: u32 = 0x8000_07D5;

/// Whether `e` is [`PDH_NO_DATA`]: no zone, not a failure.
fn is_no_data(e: &perfy_win::Error) -> bool {
    e.code() == Some((perfy_win::CodeKind::Pdh, PDH_NO_DATA))
}

/// [`ZoneOs`] on this PC's PDH.
pub struct PdhZones {
    query: pdh::Query,
    counter: pdh::CounterId,
}

impl PdhZones {
    pub fn open() -> Result<PdhZones, ProviderError> {
        let mut query = pdh::Query::open().map_err(|e| unavailable("PdhOpenQueryW", &e))?;
        let counter = query
            .add_english(COUNTER)
            .map_err(|e| unavailable("Thermal Zone Information counter", &e))?;
        Ok(PdhZones { query, counter })
    }
}

impl ZoneOs for PdhZones {
    fn read(&mut self) -> Result<Vec<pdh::Sample>, perfy_win::Error> {
        match self.query.collect() {
            Ok(()) => self.query.read_array(self.counter),
            Err(e) if is_no_data(&e) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}

/// One zone's reading of a tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Reading {
    /// Degrees Celsius, as read (not finite when PDH gave nonsense).
    Celsius(f64),
    /// The zone reports no temperature (0 K or below): absent without a flag.
    NoTemperature,
    /// PDH marked the item invalid: a source error.
    Failed,
}

/// The reading of one PDH item.
pub(crate) fn reading(s: &pdh::Sample) -> Reading {
    if !s.is_valid() {
        Reading::Failed
    } else if s.value.is_finite() && s.value <= 0.0 {
        Reading::NoTemperature
    } else {
        Reading::Celsius(s.value / 10.0 - 273.15)
    }
}

/// Most PDH items looked at per collection (bounds the work on a firmware with a huge zone list).
const MAX_ITEMS: usize = MAX_ZONES * 8;

/// The zones of one collection, by entity key in key order: the first item of each name, then the first
/// [`MAX_ZONES`] keys in key order, so the set kept does not depend on PDH's order; an instance name that cannot be
/// a key (empty, control characters, too long) is left out.
pub(crate) fn zones(samples: &[pdh::Sample]) -> Vec<(EntityKey, Reading)> {
    let mut out: Vec<(EntityKey, Reading)> = Vec::new();
    for s in samples.iter().take(MAX_ITEMS) {
        let name = s.instance.trim();
        if name.is_empty() || name == "_Total" {
            continue;
        }
        let Ok(key) = EntityKey::chip(&format!("{CHIP_PREFIX}{name}")) else {
            continue;
        };
        if out.iter().any(|(k, _)| *k == key) {
            continue;
        }
        out.push((key, reading(s)));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.truncate(MAX_ZONES);
    out
}

pub struct ThermalZoneProvider {
    os: Box<dyn ZoneOs>,
    /// The described zones, in local index order.
    described: Vec<EntityKey>,
    changed: bool,
}

impl ThermalZoneProvider {
    pub fn with_os(os: Box<dyn ZoneOs>) -> ThermalZoneProvider {
        ThermalZoneProvider {
            os,
            described: Vec::new(),
            changed: false,
        }
    }
}

impl Provider for ThermalZoneProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.described
            .iter()
            .filter_map(|e| {
                desc(
                    METRIC,
                    e.clone(),
                    SOURCE,
                    Unit::Celsius,
                    SeriesKind::Gauge,
                    RESOLUTION,
                )
                .ok()
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence {
            period_us: PERIOD_US,
            lane: Lane::Slow,
        }
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        // A refused read (the service account without the right to the counterset) does not pass by itself: the
        // source is Unavailable with its reason instead of a Transient error every 5 s.
        let samples = self.os.read().map_err(|e| {
            if e.is_access_denied() {
                unavailable("thermal zones", &e)
            } else {
                ProviderError::Transient(format!("thermal zones: {e}"))
            }
        })?;
        let found = zones(&samples);
        let keys: Vec<EntityKey> = found.iter().map(|(k, _)| k.clone()).collect();
        if keys != self.described {
            self.described = keys;
            self.changed = true;
            if self.described.is_empty() {
                return Err(no_zone());
            }
            return Ok(());
        }
        if found.is_empty() {
            return Err(no_zone());
        }
        for (i, (_, r)) in found.iter().enumerate() {
            match *r {
                Reading::Celsius(v) if v.is_finite() => out.put(i, v),
                Reading::Celsius(_) => out.invalid(i, SampleFlags::IMPLAUSIBLE),
                Reading::NoTemperature => out.invalid(i, SampleFlags::NONE),
                Reading::Failed => out.invalid(i, SampleFlags::SOURCE_ERROR),
            }
        }
        Ok(())
    }

    fn on_event(&mut self, _event: &RuntimeEvent) {}

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

fn no_zone() -> ProviderError {
    ProviderError::Absent {
        reason: ReasonCode::NotPresent,
        detail: "no ACPI thermal zone".to_owned(),
    }
}

/// Builds the `pdh-tz` provider on this PC's PDH; a PC without a zone gets the source's `NotPresent` status.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(ThermalZoneProvider::with_os(Box::new(
        PdhZones::open()?,
    ))))
}

#[cfg(test)]
#[path = "thermal_zone_tests.rs"]
mod tests;
