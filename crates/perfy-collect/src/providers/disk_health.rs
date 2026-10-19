//! Disk health providers (docs/design/sensors.md section 6.2): the NVMe SMART / Health log (source `nvme`,
//! every 30 s) and the ATA Device Statistics log plus the SMART attributes of `IOCTL_STORAGE_PREDICT_FAILURE`
//! (source `ata`, every 10 min), each on a slow lane of its own.
//!
//! Every query goes through a zero-access handle on `\\.\PhysicalDriveN` and the read-only control codes of
//! `perfy_win::device::ControlCode` (`IOCTL_STORAGE_QUERY_PROPERTY` with a protocol-specific log-page query,
//! `IOCTL_STORAGE_PREDICT_FAILURE`); none needs a privilege (measured at M0b.2). Disks are keyed
//! `disk/<model>/<serial>` exactly as by the PDH disk provider ([`super::disk::entity_of`]); disk numbers are
//! resolved again at every sample, so a renumbering keeps the series (BC-04).
//!
//! Semantics:
//! - Lifetime counts the drive keeps (media errors, unsafe shutdowns, reallocated, pending and uncorrectable
//!   sectors, UDMA CRC errors) are gauges: the stored value is the drive's count, so an increase between two
//!   samples is visible and the first sample is valid (advice D6 alerts on an increase of the CRC count).
//! - Bytes written and thermal-throttle time are deltas per tick of the drive's cumulative counters: the first
//!   sample after start, resume or a failed read is invalid with RESET (BC-02), a decrease is a counter reset
//!   (RESET, BC-05).
//! - A SATA disk that `GetDevicePowerState` reports spun down is not queried (the queries are device commands);
//!   its series are invalid without a flag for that tick.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::disk::{Out, entity_of};
use super::net::counter_delta;
use crate::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::metrics;
use perfy_model::status::ReasonCode;
use perfy_win::storage::{self, AtaStatistics, NvmeHealth, PredictFailure};

/// Source of the NVMe health log series.
pub const NVME_SOURCE: &str = "nvme";
/// Source of the ATA statistics and SMART series.
pub const ATA_SOURCE: &str = "ata";

/// Disk numbers probed (`\\.\PhysicalDrive0` to `31`; the M0b probe found two here).
const MAX_DISKS: u32 = 32;

/// `STORAGE_BUS_TYPE` values (winioctl.h).
const BUS_ATA: u32 = 3;
const BUS_SATA: u32 = 11;
const BUS_NVME: u32 = 17;

/// NVMe data unit: 1,000 sectors of 512 bytes (NVMe base specification, SMART / Health log).
const NVME_DATA_UNIT: f64 = 512_000.0;
/// Kelvin to degrees Celsius for the NVMe composite temperature: a whole kelvin value that the drive derives from
/// a whole degree Celsius, so the NVMe convention (nvme-cli, smartctl; unverified) subtracts 273. With 273.15 the live value
/// read 47.85 °C while the store, at the 1 °C resolution, kept 48 °C (LUI-23, BC-315).
const KELVIN: f64 = 273.0;

/// SMART attribute ids (ATA/ATAPI vendor convention, as smartctl names them).
const SMART_REALLOCATED: u8 = 5;
const SMART_TEMPERATURE: u8 = 194;
const SMART_PENDING: u8 = 197;
const SMART_UNCORRECTABLE: u8 = 198;
const SMART_CRC_ERRORS: u8 = 199;

/// The protocol of a disk's health data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Nvme,
    Ata,
}

/// NVMe series, in this order (local index = disk * len + position).
pub const NVME_METRICS: [&str; 8] = [
    "disk.temp",
    "disk.wear",
    "disk.spare",
    "disk.critical_warning",
    "disk.media_errors",
    "disk.unsafe_shutdowns",
    "disk.written",
    "disk.throttle.time",
];
/// ATA series, in this order.
pub const ATA_METRICS: [&str; 5] = [
    "disk.temp",
    "disk.reallocated",
    "disk.pending",
    "disk.uncorrectable",
    "disk.crc_errors",
];

impl Protocol {
    /// The protocol of a `STORAGE_BUS_TYPE`, `None` for buses without a health source (USB, RAID, ...).
    pub fn of_bus(bus: u32) -> Option<Protocol> {
        match bus {
            BUS_NVME => Some(Protocol::Nvme),
            BUS_ATA | BUS_SATA => Some(Protocol::Ata),
            _ => None,
        }
    }

    pub fn source(self) -> &'static str {
        match self {
            Protocol::Nvme => NVME_SOURCE,
            Protocol::Ata => ATA_SOURCE,
        }
    }

    pub fn metrics(self) -> &'static [&'static str] {
        match self {
            Protocol::Nvme => &NVME_METRICS,
            Protocol::Ata => &ATA_METRICS,
        }
    }

    /// Sampling period: NVMe 30 s (0.3-0.7 ms per read); ATA 10 min (about 120 ms of blocking device
    /// commands per read, measured; design: SMART every 10-60 min).
    pub fn cadence(self) -> Cadence {
        let period_us = match self {
            Protocol::Nvme => 30_000_000,
            Protocol::Ata => 600_000_000,
        };
        Cadence {
            period_us,
            lane: Lane::Slow,
        }
    }
}

/// The cumulative NVMe counters kept between two reads for the delta series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvmeCounters {
    pub data_units_written: u64,
    pub thermal_seconds: [u32; 2],
}

impl NvmeCounters {
    pub fn of(h: &NvmeHealth) -> NvmeCounters {
        NvmeCounters {
            data_units_written: h.data_units_written,
            thermal_seconds: h.thermal_seconds,
        }
    }
}

/// A count as a gauge.
fn count(v: u64) -> Out {
    Out::Value(v as f64, SampleFlags::NONE)
}

/// A percentage byte as a ratio, as read: one above the metric's range is kept for the runtime's plausibility
/// check (DEC-125: flagged IMPLAUSIBLE; it was a source error, BC-08).
fn percent(v: u8) -> Out {
    Out::Value(f64::from(v) / 100.0, SampleFlags::NONE)
}

/// The eight NVMe series from one health log and the counters of the previous read (`None` after start,
/// resume or a failed read: the deltas are invalid with RESET).
pub fn nvme_values(h: &NvmeHealth, prev: Option<&NvmeCounters>) -> [Out; 8] {
    // 0 K is the "not reported" sentinel (BC-08): absent. Any other value is kept as read; the runtime flags one
    // outside the metric's range IMPLAUSIBLE (DEC-125).
    let temp = if h.composite_kelvin == 0 {
        Out::Invalid(SampleFlags::NONE)
    } else {
        Out::Value(f64::from(h.composite_kelvin) - KELVIN, SampleFlags::NONE)
    };
    let (written, throttle) = match prev {
        None => (
            Out::Invalid(SampleFlags::RESET),
            Out::Invalid(SampleFlags::RESET),
        ),
        Some(p) => {
            let written = counter_delta(p.data_units_written, h.data_units_written, 64)
                .map_or(Out::Invalid(SampleFlags::RESET), |d| {
                    Out::Value(d as f64 * NVME_DATA_UNIT, SampleFlags::NONE)
                });
            let parts: Option<Vec<u64>> = p
                .thermal_seconds
                .iter()
                .zip(h.thermal_seconds.iter())
                .map(|(&a, &b)| counter_delta(u64::from(a), u64::from(b), 32))
                .collect();
            let throttle = parts.map_or(Out::Invalid(SampleFlags::RESET), |v| {
                Out::Value(v.iter().map(|&s| s as f64).sum(), SampleFlags::NONE)
            });
            (written, throttle)
        }
    };
    [
        temp,
        // Percentage used may exceed 100 (up to 255) once the rated endurance is used up.
        percent(h.percentage_used),
        percent(h.available_spare),
        Out::Value(f64::from(h.critical_warning), SampleFlags::NONE),
        count(h.media_errors),
        count(h.unsafe_shutdowns),
        written,
        throttle,
    ]
}

/// The raw value of SMART attribute `id`, `None` when the drive does not report it.
fn attribute(smart: &PredictFailure, id: u8) -> Option<u64> {
    smart.attributes.iter().find(|a| a.id == id).map(|a| a.raw)
}

/// The five ATA series from the Device Statistics pages and the SMART attributes (`None`: that read failed).
/// The temperature comes from statistics page 5, else from the low byte of SMART attribute 194. An attribute
/// the drive does not report is invalid without a flag.
pub fn ata_values(stats: Option<&AtaStatistics>, smart: Option<&PredictFailure>) -> [Out; 5] {
    let from_smart = smart
        .and_then(|s| attribute(s, SMART_TEMPERATURE))
        .map(|raw| i16::from((raw & 0xFF) as u8 as i8));
    let celsius = stats
        .and_then(|s| s.current_celsius)
        .map(i16::from)
        .or(from_smart);
    let temp = match celsius {
        // Kept as read; the runtime flags one outside the metric's range IMPLAUSIBLE (DEC-125).
        Some(c) => Out::Value(f64::from(c), SampleFlags::NONE),
        None if stats.is_none() && smart.is_none() => Out::Invalid(SampleFlags::SOURCE_ERROR),
        None => Out::Invalid(SampleFlags::NONE),
    };
    let attr = |id: u8| match smart {
        None => Out::Invalid(SampleFlags::SOURCE_ERROR),
        Some(s) => attribute(s, id).map_or(Out::Invalid(SampleFlags::NONE), count),
    };
    [
        temp,
        attr(SMART_REALLOCATED),
        attr(SMART_PENDING),
        attr(SMART_UNCORRECTABLE),
        attr(SMART_CRC_ERRORS),
    ]
}

/// A disk found by enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub number: u32,
    pub entity: EntityKey,
    pub protocol: Protocol,
}

/// The disks with a health protocol, by number; the first disk of each entity wins (as in the PDH provider).
fn enumerate() -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    for number in 0..MAX_DISKS {
        let Ok(disk) = storage::Disk::open(number) else {
            continue;
        };
        let Ok(d) = disk.device_descriptor() else {
            continue;
        };
        let Some(protocol) = Protocol::of_bus(d.bus_type) else {
            continue;
        };
        let Some(entity) = entity_of(&disk, &d) else {
            continue;
        };
        if !found.iter().any(|f| f.entity == entity) {
            found.push(Found {
                number,
                entity,
                protocol,
            });
        }
    }
    found
}

struct Slot {
    entity: EntityKey,
    prev: Option<NvmeCounters>,
}

/// Health series of every disk of one protocol.
pub struct DiskHealth {
    protocol: Protocol,
    disks: Vec<Slot>,
    /// The set was rebuilt after a tick found a disk not described (BC-460).
    changed: bool,
}

/// What one read of a disk gave.
enum Reading {
    Nvme(Result<NvmeHealth, perfy_win::Error>),
    Ata {
        stats: Option<AtaStatistics>,
        smart: Option<PredictFailure>,
    },
    SpunDown,
}

fn read(protocol: Protocol, number: u32) -> Result<Reading, perfy_win::Error> {
    let disk = storage::Disk::open(number)?;
    Ok(match protocol {
        Protocol::Nvme => Reading::Nvme(disk.nvme_health()),
        Protocol::Ata => {
            if disk.powered_on() == Ok(false) {
                Reading::SpunDown
            } else {
                Reading::Ata {
                    stats: disk.ata_statistics().ok(),
                    smart: disk.predict_failure().ok(),
                }
            }
        }
    })
}

impl DiskHealth {
    /// The provider for `protocol`: `Unavailable{NotPresent}` without such a disk, `Unavailable` with the
    /// error's reason when no disk of that protocol answers its health query (BC-21: never a provider that
    /// only writes errors).
    pub fn new(protocol: Protocol) -> Result<DiskHealth, ProviderError> {
        let found: Vec<Found> = enumerate()
            .into_iter()
            .filter(|f| f.protocol == protocol)
            .collect();
        if found.is_empty() {
            return Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: format!("no {} disk", protocol.source()),
            });
        }
        let mut last_error = None;
        let mut answering = false;
        for f in &found {
            match read(protocol, f.number) {
                Ok(Reading::Nvme(Ok(_)) | Reading::SpunDown) => answering = true,
                Ok(Reading::Ata { stats, smart }) if stats.is_some() || smart.is_some() => {
                    answering = true;
                }
                Ok(Reading::Nvme(Err(e))) | Err(e) => last_error = Some(e),
                Ok(Reading::Ata { .. }) => {}
            }
        }
        if !answering {
            return Err(match last_error {
                Some(e) => super::unavailable("disk health query", &e),
                None => ProviderError::Unavailable {
                    reason: ReasonCode::NotSupported,
                    detail: "no ATA disk answers the statistics or SMART query".to_owned(),
                },
            });
        }
        Ok(DiskHealth {
            protocol,
            disks: found
                .into_iter()
                .map(|f| Slot {
                    entity: f.entity,
                    prev: None,
                })
                .collect(),
            changed: false,
        })
    }

    /// Replaces the described disks with `found` (of this protocol, non-empty), keeping the previous read of
    /// those that stay.
    fn rebuild(&mut self, found: Vec<EntityKey>) {
        let mut disks: Vec<Slot> = Vec::with_capacity(found.len());
        for entity in found {
            let prev = self
                .disks
                .iter()
                .find(|d| d.entity == entity)
                .and_then(|d| d.prev);
            disks.push(Slot { entity, prev });
        }
        self.disks = disks;
    }

    fn write(&self, out: &mut FrameWriter, disk: usize, values: &[Out]) {
        let base = disk.saturating_mul(self.protocol.metrics().len());
        for (k, o) in values.iter().enumerate() {
            let index = base.saturating_add(k);
            match *o {
                Out::Value(v, f) => out.put_flagged(index, v, f),
                Out::Invalid(f) => out.invalid(index, f),
            }
        }
    }
}

impl Provider for DiskHealth {
    fn source(&self) -> &str {
        self.protocol.source()
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        let mut out = Vec::new();
        for d in &self.disks {
            for metric in self.protocol.metrics() {
                // Every (metric, source) pair is a catalogue row (checked by the tests).
                if let Ok(mut desc) =
                    metrics::desc(metric, d.entity.clone(), self.protocol.source())
                {
                    // The drive's counters: data units written 128-bit (low 64 bits read), thermal
                    // management times 32-bit.
                    desc.counter_bits = match *metric {
                        "disk.written" => Some(64),
                        "disk.throttle.time" => Some(32),
                        _ => None,
                    };
                    out.push(desc);
                }
            }
        }
        out
    }

    fn cadence(&self) -> Cadence {
        self.protocol.cadence()
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let found = enumerate();
        let n = self.protocol.metrics().len();
        for i in 0..self.disks.len() {
            let Some(slot) = self.disks.get(i) else {
                continue;
            };
            let number = found
                .iter()
                .find(|f| f.entity == slot.entity && f.protocol == self.protocol)
                .map(|f| f.number);
            let reading = number.map(|n| read(self.protocol, n));
            let (values, prev): (Vec<Out>, Option<NvmeCounters>) = match reading {
                // Absent (removed or renumbered away) or not openable: nothing read this tick.
                None | Some(Err(_)) => (vec![Out::Invalid(SampleFlags::SOURCE_ERROR); n], None),
                Some(Ok(Reading::Nvme(Ok(h)))) => (
                    nvme_values(&h, slot.prev.as_ref()).to_vec(),
                    Some(NvmeCounters::of(&h)),
                ),
                Some(Ok(Reading::Nvme(Err(_)))) => {
                    (vec![Out::Invalid(SampleFlags::SOURCE_ERROR); n], None)
                }
                Some(Ok(Reading::Ata { stats, smart })) => {
                    (ata_values(stats.as_ref(), smart.as_ref()).to_vec(), None)
                }
                Some(Ok(Reading::SpunDown)) => (vec![Out::Invalid(SampleFlags::NONE); n], None),
            };
            self.write(out, i, &values);
            if let Some(slot) = self.disks.get_mut(i) {
                slot.prev = prev;
            }
        }
        // A disk of this protocol found but not described (it arrived after the last device change was
        // handled, BC-460): rebuilt after the tick is written; the runtime describes again before the next.
        let mine: Vec<EntityKey> = found
            .into_iter()
            .filter(|f| f.protocol == self.protocol)
            .map(|f| f.entity)
            .collect();
        let described: Vec<EntityKey> = self.disks.iter().map(|d| d.entity.clone()).collect();
        if super::adds_entity(&described, &mine) {
            self.rebuild(mine);
            self.changed = true;
        }
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::Resume => {
                for d in &mut self.disks {
                    d.prev = None;
                }
            }
            RuntimeEvent::DeviceChange => {
                let found: Vec<EntityKey> = enumerate()
                    .into_iter()
                    .filter(|f| f.protocol == self.protocol)
                    .map(|f| f.entity)
                    .collect();
                if found.is_empty() {
                    return;
                }
                self.rebuild(found);
                self.changed = false;
            }
            _ => {}
        }
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// `crate::provider::Factory` for the NVMe health provider.
pub fn nvme_factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(DiskHealth::new(Protocol::Nvme)?))
}

/// `crate::provider::Factory` for the ATA health provider.
pub fn ata_factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(DiskHealth::new(Protocol::Ata)?))
}

#[cfg(test)]
#[path = "disk_health_tests.rs"]
mod tests;
