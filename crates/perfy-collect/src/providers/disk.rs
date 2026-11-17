//! Disk throughput and latency provider (docs/design/sensors.md section 6.1), source `pdh`.
//!
//! PDH `PhysicalDisk(*)` instances are named `N X: Y:` (disk number, then the volumes on it) or just `N`;
//! `_Total` is skipped. The disk number is a per-boot handle, so each number is resolved to its stable entity
//! `disk/<model>/<serial>` through a zero-access handle on `\\.\PhysicalDriveN` (device descriptor and serial
//! number), and remapped whenever the set of instance numbers changes (BC-04). A disk that reports no serial
//! number gets the serial part `no-serial-<12 hex>`, from the SHA-256 of its device instance key (the PnP
//! instance of its disk interface, stable while the disk stays on the same port; never the disk number), so two
//! disks of the same model without serial numbers keep distinct keys; `no-serial` alone only when that key is
//! unavailable. Serial numbers are identifiers: they appear only in entity keys, never in logs or messages.
//!
//! Busy ratio ([`BusyRule`]): `1 - % Idle Time` on disks with a seek penalty (one command at a time, so the time
//! with a command outstanding is the device's busy time). On disks without a seek penalty (SSD, NVMe) `% Idle Time`
//! counts any outstanding request, flushes included, and reads 92 % busy for one synchronous writer that keeps
//! 0.19 transfers in flight on average (measured, section 6.1), so busy is the average number of transfers in
//! flight (Little's law: reads/s x s/read + writes/s x s/write, equal to `Avg. Disk Queue Length`), saturating at 1.
//!
//! Disk health (temperatures, SMART, NVMe log) is a slow-lane provider of its own (section 6.2, [`super::disk_health`]).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::status::ReasonCode;
use perfy_model::units::{Resolution, Unit};
use perfy_win::{pdh, storage};
use std::collections::HashMap;

/// Source name of the provider.
pub const SOURCE: &str = "pdh";

/// Serial part of the key of a disk that reports no serial number (followed by `-<12 hex>` when its device
/// instance key is known).
pub const NO_SERIAL: &str = "no-serial";
/// Hexadecimal digits of the instance-key digest kept in a serial-less disk's key (48 bits).
const FALLBACK_HEX: usize = 12;

/// PDH counters, in the order of [`Raw`].
const COUNTERS: [&str; 8] = [
    "\\PhysicalDisk(*)\\% Idle Time",
    "\\PhysicalDisk(*)\\Disk Read Bytes/sec",
    "\\PhysicalDisk(*)\\Disk Write Bytes/sec",
    "\\PhysicalDisk(*)\\Disk Reads/sec",
    "\\PhysicalDisk(*)\\Disk Writes/sec",
    "\\PhysicalDisk(*)\\Avg. Disk sec/Read",
    "\\PhysicalDisk(*)\\Avg. Disk sec/Write",
    "\\PhysicalDisk(*)\\Current Disk Queue Length",
];
const IDLE: usize = 0;
const READ_BYTES: usize = 1;
const WRITE_BYTES: usize = 2;
const READS: usize = 3;
const WRITES: usize = 4;
const SEC_READ: usize = 5;
const SEC_WRITE: usize = 6;
const QUEUE: usize = 7;

/// Series per disk, in this order (local index = disk * PER_DISK + position).
const SERIES: [(&str, Unit, f64); 8] = [
    // Busy ratio per [`BusyRule`]; utilisation resolution 0.1 % (storage.md section 9).
    ("disk.busy", Unit::Ratio, 0.001),
    // Byte rates: 1 KiB/s.
    ("disk.read.bytes", Unit::BytePerSecond, 1024.0),
    ("disk.write.bytes", Unit::BytePerSecond, 1024.0),
    // Operations per second: 0.1/s.
    ("disk.read.ops", Unit::PerSecond, 0.1),
    ("disk.write.ops", Unit::PerSecond, 0.1),
    // Average latency per operation: 1 µs (NVMe reads take tens of µs).
    ("disk.read.latency", Unit::Second, 1e-6),
    ("disk.write.latency", Unit::Second, 1e-6),
    // Current queue length (an integer count).
    ("disk.queue", Unit::Count, 1.0),
];
const PER_DISK: usize = SERIES.len();

/// Tolerance within which a busy ratio outside 0-1 is clamped without a flag (`% Idle Time` drifts slightly past
/// 100); further out but within the plausible range it is clamped and flagged CLAMPED, and outside that range kept
/// as read for the runtime's plausibility check (DEC-125, R27-F02).
const CLAMP_TOLERANCE: f64 = 0.01;

/// Valid PDH values of one disk, in [`COUNTERS`] order (`None`: missing or non-valid item).
pub type Raw = [Option<f64>; 8];

/// How `disk.busy` is derived for one disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyRule {
    /// `1 - % Idle Time / 100`: disks with a seek penalty, or whose seek penalty is unknown (design rule).
    IdleTime,
    /// Average transfers in flight, clamped to 0-1: disks without a seek penalty (SSD, NVMe).
    TransfersInFlight,
}

impl BusyRule {
    /// The rule for a disk from its seek-penalty property (`None`: the query failed).
    pub fn for_seek_penalty(seek_penalty: Option<bool>) -> BusyRule {
        match seek_penalty {
            Some(false) => BusyRule::TransfersInFlight,
            _ => BusyRule::IdleTime,
        }
    }
}

/// What to write for one series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Out {
    Value(f64, SampleFlags),
    Invalid(SampleFlags),
}

/// The disk number of a `PhysicalDisk` instance name (`0 C:`, `12`), `None` for `_Total` or anything else.
pub fn disk_number(instance: &str) -> Option<u32> {
    let digits = instance.split(' ').next()?;
    if digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The model text of a disk: the product id, prefixed with the vendor id unless the vendor is empty, generic
/// (`NVMe`, `ATA`) or already the start of the product. `None` when both are empty.
pub fn model_name(vendor: &str, product: &str) -> Option<String> {
    let vendor = vendor.trim();
    let product = product.trim();
    let generic = ["nvme", "ata"].contains(&vendor.to_ascii_lowercase().as_str());
    let redundant = product
        .to_ascii_lowercase()
        .starts_with(&vendor.to_ascii_lowercase());
    match (
        vendor.is_empty() || generic || redundant,
        product.is_empty(),
    ) {
        (_, true) if vendor.is_empty() => None,
        (_, true) => Some(vendor.to_owned()),
        (true, false) => Some(product.to_owned()),
        (false, false) => Some(format!("{vendor} {product}")),
    }
}

/// The serial part of a disk's key: its serial number, else `no-serial-<12 hex>` from the SHA-256 of its device
/// instance key (BC-04: never the per-boot disk number), else `no-serial`.
pub fn serial_part(serial: Option<&str>, instance_key: Option<&str>) -> String {
    match (serial, instance_key) {
        (Some(s), _) => s.to_owned(),
        (None, Some(k)) => {
            let hex = perfy_win::sha256::hex(&perfy_win::sha256::sha256(k.as_bytes()));
            format!(
                "{NO_SERIAL}-{}",
                hex.get(..FALLBACK_HEX)
                    .unwrap_or_default()
                    .to_ascii_lowercase()
            )
        }
        (None, None) => NO_SERIAL.to_owned(),
    }
}

/// The entity of a disk from its descriptor text, serial number and (for a disk without serial) device
/// instance key.
pub fn disk_entity(
    vendor: &str,
    product: &str,
    serial: Option<&str>,
    instance_key: Option<&str>,
) -> Option<EntityKey> {
    let model = model_name(vendor, product)?;
    EntityKey::disk(&model, &serial_part(serial, instance_key)).ok()
}

/// A resolved disk: its entity and busy rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub entity: EntityKey,
    pub busy: BusyRule,
}

/// The entity of an open disk (descriptor text, serial number, and the device instance key of a disk without
/// serial number); shared with the disk health providers, so both key a disk the same way.
pub(crate) fn entity_of(disk: &storage::Disk, d: &storage::DeviceDescriptor) -> Option<EntityKey> {
    let serial = disk.serial_number().ok().flatten();
    // Only a disk without serial number needs its instance key (one interface enumeration).
    let instance_key = match serial {
        Some(_) => None,
        None => disk.instance_key().ok().flatten(),
    };
    disk_entity(
        &d.vendor,
        &d.product,
        serial.as_deref(),
        instance_key.as_deref(),
    )
}

/// Resolves a disk number to its entity and busy rule (zero-access handle; no privilege needed).
fn identify(number: u32) -> Option<Identity> {
    let disk = storage::Disk::open(number).ok()?;
    let d = disk.device_descriptor().ok()?;
    Some(Identity {
        entity: entity_of(&disk, &d)?,
        busy: BusyRule::for_seek_penalty(disk.seek_penalty().ok()),
    })
}

/// Disk numbers probed by [`disks`] (`\\.\PhysicalDrive0` to `63`).
pub const MAX_DISK_NUMBER: u32 = 64;
/// `STORAGE_BUS_TYPE` of NVMe.
const BUS_NVME: u32 = 17;

/// The class of a disk for the classifier (analytics.md §3.1): `nvme` on the NVMe bus, else `ssd` without a
/// seek penalty, `hdd` with one, `unknown` when the seek penalty cannot be read.
pub fn class_name(bus_type: u32, seek_penalty: Option<bool>) -> &'static str {
    match (bus_type, seek_penalty) {
        (BUS_NVME, _) => "nvme",
        (_, Some(false)) => "ssd",
        (_, Some(true)) => "hdd",
        (_, None) => "unknown",
    }
}

/// One physical disk of the inventory: model text of its entity key (no serial number), class, bus (PG-03), and the
/// disk numbers it answers at (one, or several for a disk seen through more than one path), sorted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InventoryDisk {
    pub model: String,
    pub class: &'static str,
    /// `perfy_win::storage::bus_name` of the device descriptor's bus type.
    pub bus: &'static str,
    pub numbers: Vec<u32>,
}

/// Every physical disk numbered below [`MAX_DISK_NUMBER`] (zero-access handles, no privilege), in model order,
/// each entity once with all its disk numbers. The model is the one of the disk's entity key; no serial number is
/// returned.
pub fn disks() -> Vec<InventoryDisk> {
    keyed_disks().into_iter().map(|(_, d)| d).collect()
}

/// [`disks`] with the entity key of each disk (`disk/<model>/<serial>`, as the PDH and health providers key it),
/// for the fill level provider ([`super::disk_fill`]); the key stays inside the collector's series keys.
pub fn keyed_disks() -> Vec<(EntityKey, InventoryDisk)> {
    let mut found: Vec<(EntityKey, InventoryDisk)> = Vec::new();
    for n in 0..MAX_DISK_NUMBER {
        let Ok(disk) = storage::Disk::open(n) else {
            continue;
        };
        let Ok(d) = disk.device_descriptor() else {
            continue;
        };
        let (Some(entity), Some(model)) = (entity_of(&disk, &d), model_name(&d.vendor, &d.product))
        else {
            continue;
        };
        match found.iter_mut().find(|(e, _)| *e == entity) {
            Some((_, seen)) => seen.numbers.push(n),
            None => found.push((
                entity,
                InventoryDisk {
                    model,
                    class: class_name(d.bus_type, disk.seek_penalty().ok()),
                    bus: d.bus(),
                    numbers: vec![n],
                },
            )),
        }
    }
    found.sort_by(|a, b| a.1.model.cmp(&b.1.model).then(a.1.class.cmp(b.1.class)));
    found
}

/// A counter value as read; a missing item is a source error. A negative or non-finite value is nonsense, not a
/// failed read: it is kept for the runtime's plausibility check (DEC-125: flagged IMPLAUSIBLE).
fn non_negative(v: Option<f64>) -> Out {
    match v {
        Some(v) => Out::Value(v, SampleFlags::NONE),
        None => Out::Invalid(SampleFlags::SOURCE_ERROR),
    }
}

/// Average latency, invalid (no flag) when no operation completed in the interval.
fn latency(sec: Option<f64>, ops: Option<f64>) -> Out {
    match ops {
        Some(0.0) => Out::Invalid(SampleFlags::NONE),
        _ => non_negative(sec),
    }
}

/// Average transfers in flight over the interval: Σ (operations/s × seconds per operation) over reads and
/// writes, which is how PDH computes `Avg. Disk Queue Length`. `None` when a value is missing (a failed read); a
/// negative or non-finite input gives a nonsense result that the caller passes as read (DEC-125, BC-551).
fn transfers_in_flight(get: impl Fn(usize) -> Option<f64>) -> Option<f64> {
    let part = |ops: usize, sec: usize| -> Option<f64> { Some(get(ops)? * get(sec)?) };
    Some(part(READS, SEC_READ)? + part(WRITES, SEC_WRITE)?)
}

/// The eight series of one disk from its raw values. Before the first full interval (`primed == false`) every
/// rate is invalid with RESET (BC-02); the queue length is an instantaneous value and stays valid.
pub fn derive(raw: &Raw, primed: bool, rule: BusyRule) -> [Out; PER_DISK] {
    let get = |i: usize| raw.get(i).copied().flatten();
    let busy = match rule {
        BusyRule::IdleTime => match get(IDLE) {
            Some(idle) => {
                let busy = 1.0 - idle / 100.0;
                let plausible = perfy_model::metrics::plausible_range("disk.busy")
                    .is_some_and(|r| r.contains(busy));
                if !plausible {
                    Out::Value(busy, SampleFlags::NONE)
                } else if (-CLAMP_TOLERANCE..=1.0 + CLAMP_TOLERANCE).contains(&busy) {
                    Out::Value(busy.clamp(0.0, 1.0), SampleFlags::NONE)
                } else {
                    Out::Value(busy.clamp(0.0, 1.0), SampleFlags::CLAMPED)
                }
            }
            None => Out::Invalid(SampleFlags::SOURCE_ERROR),
        },
        // Above 1, transfers overlap: the ratio saturates by definition, so it is not flagged CLAMPED.
        // A negative or non-finite result is kept for the runtime's plausibility check (DEC-125).
        BusyRule::TransfersInFlight => match transfers_in_flight(get) {
            Some(q) if q >= 0.0 => Out::Value(q.min(1.0), SampleFlags::NONE),
            Some(q) => Out::Value(q, SampleFlags::NONE),
            None => Out::Invalid(SampleFlags::SOURCE_ERROR),
        },
    };
    let mut out = [
        busy,
        non_negative(get(READ_BYTES)),
        non_negative(get(WRITE_BYTES)),
        non_negative(get(READS)),
        non_negative(get(WRITES)),
        latency(get(SEC_READ), get(READS)),
        latency(get(SEC_WRITE), get(WRITES)),
        non_negative(get(QUEUE)),
    ];
    if !primed {
        for o in out.iter_mut().take(QUEUE) {
            *o = Out::Invalid(SampleFlags::RESET);
        }
    }
    out
}

/// Valid values per disk number of one counter array (BC-03: non-valid items are skipped).
pub fn values_by_number(items: &pdh::Samples) -> HashMap<u32, f64> {
    items
        .iter()
        .filter(|s| s.is_valid())
        .filter_map(|s| Some((disk_number(s.instance)?, s.value)))
        .collect()
}

/// Disk numbers present in an instance list, sorted and deduplicated.
pub fn numbers(items: &pdh::Samples) -> Vec<u32> {
    let mut n: Vec<u32> = items
        .iter()
        .filter_map(|s| disk_number(s.instance))
        .collect();
    n.sort_unstable();
    n.dedup();
    n
}

/// Maps each described entity to its current disk number (`None` when absent); unmatched numbers are ignored.
pub fn assign(described: &[EntityKey], found: &[(u32, EntityKey)]) -> Vec<Option<u32>> {
    described
        .iter()
        .map(|e| found.iter().find(|(_, f)| f == e).map(|&(n, _)| n))
        .collect()
}

struct Slot {
    entity: EntityKey,
    busy: BusyRule,
    number: Option<u32>,
}

impl Slot {
    fn new(number: u32, id: Identity) -> Slot {
        Slot {
            entity: id.entity,
            busy: id.busy,
            number: Some(number),
        }
    }
}

/// Per-disk throughput, operations, latency, queue and busy ratio from PDH.
pub struct DiskPdh {
    disks: Vec<Slot>,
    query: pdh::Query,
    counters: Vec<pdh::CounterId>,
    /// One array per counter, kept so that a read allocates nothing per instance (P-F16). Borrowed by
    /// `sample()`, never moved out of the provider: a panic in the call leaves them in place (BC-2984).
    arrays: Vec<pdh::Samples>,
    /// Instance numbers at the last mapping.
    numbers: Vec<u32>,
    primed: bool,
    /// The set was rebuilt after a remap found a disk not described (BC-460).
    changed: bool,
    /// Resolves disk numbers to entities: [`identify_all`] (device queries); a test puts a fault in its place.
    identify: fn(&[u32]) -> Vec<(u32, Identity)>,
}

/// Identifies every number; the first disk of each entity wins (keys must be unique; only disks without serial
/// number and without instance key can collide).
fn identify_all(numbers: &[u32]) -> Vec<(u32, Identity)> {
    let mut found: Vec<(u32, Identity)> = Vec::new();
    for &n in numbers {
        if let Some(id) = identify(n)
            && !found.iter().any(|(_, f)| f.entity == id.entity)
        {
            found.push((n, id));
        }
    }
    found
}

impl DiskPdh {
    pub fn new() -> Result<DiskPdh, ProviderError> {
        let pdh_error = |e: perfy_win::Error| ProviderError::Unavailable {
            reason: ReasonCode::NotSupported,
            detail: format!("PDH PhysicalDisk counters: {e}"),
        };
        let mut query = pdh::Query::open().map_err(pdh_error)?;
        let counters = COUNTERS
            .iter()
            .map(|path| query.add_english(path))
            .collect::<Result<Vec<_>, _>>()
            .map_err(pdh_error)?;
        // One collection expands the wildcard into the instance list. Rate counters cannot be read after a single
        // collection (PDH_CSTATUS_INVALID_DATA for the whole array), so the instance list comes from the queue
        // length, an instantaneous counter.
        query.collect().map_err(pdh_error)?;
        let queue = counters.get(QUEUE).copied().ok_or_else(|| {
            pdh_error(perfy_win::Error::Malformed {
                api: "PdhAddEnglishCounterW",
                what: "no counter",
            })
        })?;
        let mut first = pdh::Samples::new();
        query
            .read_array_into(queue, &mut first)
            .map_err(pdh_error)?;
        let numbers = numbers(&first);
        let disks: Vec<Slot> = identify_all(&numbers)
            .into_iter()
            .map(|(n, id)| Slot::new(n, id))
            .collect();
        if disks.is_empty() {
            return Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no identifiable physical disk".to_owned(),
            });
        }
        Ok(DiskPdh {
            disks,
            query,
            arrays: counters.iter().map(|_| pdh::Samples::new()).collect(),
            counters,
            numbers,
            primed: false,
            changed: false,
            identify: identify_all,
        })
    }

    /// Resolves the described entities to the current disk numbers. Returns the disks found when one of them
    /// is not described (a disk that arrived after the last device change was handled, BC-460): the caller
    /// rebuilds the set from them once the tick is written.
    fn remap(&mut self, numbers: Vec<u32>) -> Option<Vec<(u32, Identity)>> {
        let found = (self.identify)(&numbers);
        let keys: Vec<(u32, EntityKey)> = found
            .iter()
            .map(|(n, id)| (*n, id.entity.clone()))
            .collect();
        let described: Vec<EntityKey> = self.disks.iter().map(|d| d.entity.clone()).collect();
        for (slot, n) in self.disks.iter_mut().zip(assign(&described, &keys)) {
            slot.number = n;
        }
        self.numbers = numbers;
        super::adds_entity(&described, keys.iter().map(|(_, e)| e)).then_some(found)
    }
}

impl Provider for DiskPdh {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        let mut out = Vec::with_capacity(self.disks.len().saturating_mul(PER_DISK));
        for d in &self.disks {
            for (metric, unit, lsb) in SERIES {
                let (Ok(metric), Ok(source), Some(resolution)) = (
                    MetricName::new(metric),
                    SourceName::new(SOURCE),
                    Resolution::new(lsb),
                ) else {
                    continue;
                };
                out.push(SeriesDesc {
                    key: SeriesKey {
                        metric,
                        entity: d.entity.clone(),
                        source,
                    },
                    unit,
                    kind: SeriesKind::Gauge,
                    resolution,
                    counter_bits: None,
                });
            }
        }
        out
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.query
            .collect()
            .map_err(|e| ProviderError::Transient(format!("PDH PhysicalDisk collection: {e}")))?;
        // The kept arrays are borrowed, not moved out: a panic below (the device queries of a remap) leaves them
        // in the provider, which the runtime keeps and calls again (BC-2984).
        let (query, arrays) = (&self.query, &mut self.arrays);
        let ok: Vec<bool> = self
            .counters
            .iter()
            .zip(arrays.iter_mut())
            .map(|(&c, a)| query.read_array_into(c, a).is_ok())
            .collect();
        let arrays = &self.arrays;
        let read = |i: usize| -> Option<&pdh::Samples> {
            ok.get(i).copied().unwrap_or(false).then(|| arrays.get(i))?
        };
        let present = read(QUEUE).map(numbers);
        let maps: Vec<HashMap<u32, f64>> = (0..ok.len())
            .map(|i| read(i).map(values_by_number).unwrap_or_default())
            .collect();
        // The values are keyed by disk number; the remap only moves the described disks to their new numbers.
        let rebuild = match present {
            Some(present) if present != self.numbers => self.remap(present),
            _ => None,
        };
        for (i, d) in self.disks.iter().enumerate() {
            let base = i.saturating_mul(PER_DISK);
            let derived = match d.number {
                Some(n) => {
                    let mut raw: Raw = [None; 8];
                    for (r, m) in raw.iter_mut().zip(&maps) {
                        *r = m.get(&n).copied();
                    }
                    derive(&raw, self.primed, d.busy)
                }
                None => [Out::Invalid(SampleFlags::SOURCE_ERROR); PER_DISK],
            };
            for (k, o) in derived.into_iter().enumerate() {
                let index = base.saturating_add(k);
                match o {
                    Out::Value(v, f) => out.put_flagged(index, v, f),
                    Out::Invalid(f) => out.invalid(index, f),
                }
            }
        }
        self.primed = true;
        // After the tick is written with the described indexes; the runtime describes again before the next.
        if let Some(found) = rebuild {
            self.disks = found.into_iter().map(|(n, id)| Slot::new(n, id)).collect();
            self.primed = false;
            self.changed = true;
        }
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::Resume => self.primed = false,
            RuntimeEvent::DeviceChange => {
                let found = (self.identify)(&self.numbers);
                if !found.is_empty() {
                    self.disks = found.into_iter().map(|(n, id)| Slot::new(n, id)).collect();
                }
                self.primed = false;
                self.changed = false;
                // The numbers above are those of the last collection, which may predate the change: the next
                // tick maps the current instance list again (BC-460).
                self.numbers.clear();
            }
            _ => {}
        }
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// Builds the PDH disk provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(DiskPdh::new()?))
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_model::time::{QpcInstant, Timestamp};
    use perfy_testkit::check;
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    fn item(instance: &str, value: f64, status: u32) -> pdh::Sample {
        pdh::Sample {
            instance: instance.to_owned(),
            value,
            status,
        }
    }

    #[test]
    fn instance_names_give_disk_numbers() {
        assert_eq!(disk_number("0 C:"), Some(0));
        assert_eq!(disk_number("1 D: E:"), Some(1));
        assert_eq!(disk_number("12"), Some(12));
        for bad in ["_Total", "", " 0 C:", "x1", "-1", "99999999999"] {
            assert_eq!(disk_number(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn disk_number_never_panics_on_arbitrary_text() {
        check("disk-instance-names", 20_000, |rng, _| {
            let alphabet = b"0123456789 _:CDTotal";
            let len = rng.below(16) as usize;
            let s: String = (0..len)
                .map(|_| char::from(alphabet[rng.below(alphabet.len() as u64) as usize]))
                .collect();
            let _ = disk_number(&s);
            Ok(())
        });
    }

    #[test]
    fn model_names_drop_generic_and_repeated_vendors() {
        let m = |v, p| model_name(v, p);
        assert_eq!(m("", "Example SSD 4TB").as_deref(), Some("Example SSD 4TB"));
        assert_eq!(m("NVMe", "Example SSD").as_deref(), Some("Example SSD"));
        assert_eq!(m("ATA", "ST0000DM000").as_deref(), Some("ST0000DM000"));
        assert_eq!(m("WD", "WD Example").as_deref(), Some("WD Example"));
        assert_eq!(
            m("Generic", "USB Disk").as_deref(),
            Some("Generic USB Disk")
        );
        assert_eq!(m("Vendor", "  ").as_deref(), Some("Vendor"));
        assert_eq!(m(" ", ""), None);
    }

    #[test]
    fn a_disk_without_serial_gets_the_placeholder_part() {
        let e = disk_entity("", "Example SSD", None, None).unwrap();
        assert_eq!(e.as_str(), "disk/Example%20SSD/no-serial");
        let e = disk_entity("", "Example SSD", Some("SN-1"), Some("ignored")).unwrap();
        assert_eq!(e.as_str(), "disk/Example%20SSD/SN-1");
        assert_eq!(disk_entity("", "Bad\u{7}", Some("x"), None), None);
    }

    /// Regression (BC-04): a second disk of the same model without serial number was skipped. Each gets a
    /// stable fallback from its device instance key, never from its disk number.
    #[test]
    fn two_disks_of_one_model_without_serial_get_distinct_stable_keys() {
        let k0 = "scsi#disk&ven_&prod_example_ssd#5&1a&0&000000";
        let k1 = "scsi#disk&ven_&prod_example_ssd#5&1a&0&000100";
        let a = disk_entity("", "Example SSD", None, Some(k0)).unwrap();
        let b = disk_entity("", "Example SSD", None, Some(k1)).unwrap();
        assert_ne!(a, b);
        assert_eq!(
            a,
            disk_entity("", "Example SSD", None, Some(k0)).unwrap(),
            "stable"
        );
        let part = a.as_str().rsplit('/').next().unwrap();
        assert!(part.starts_with("no-serial-") && part.len() == "no-serial-".len() + FALLBACK_HEX);
        assert!(
            part["no-serial-".len()..]
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }

    fn raw(values: [f64; 8]) -> Raw {
        values.map(Some)
    }

    #[test]
    fn derivation_converts_idle_to_busy_and_keeps_rates() {
        let out = derive(
            &raw([75.0, 4096.0, 0.0, 10.0, 0.0, 0.002, 0.0, 3.0]),
            true,
            BusyRule::IdleTime,
        );
        assert_eq!(out[0], Out::Value(0.25, SampleFlags::NONE));
        assert_eq!(out[1], Out::Value(4096.0, SampleFlags::NONE));
        assert_eq!(out[3], Out::Value(10.0, SampleFlags::NONE));
        assert_eq!(out[5], Out::Value(0.002, SampleFlags::NONE));
        assert_eq!(
            out[6],
            Out::Invalid(SampleFlags::NONE),
            "no write, no latency"
        );
        assert_eq!(out[7], Out::Value(3.0, SampleFlags::NONE));
    }

    /// Regression (BC-02): the first sample of rate counters is invalid with RESET, not zero.
    #[test]
    fn the_first_sample_of_every_rate_is_invalid() {
        let out = derive(
            &raw([100.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]),
            false,
            BusyRule::TransfersInFlight,
        );
        for o in &out[..QUEUE] {
            assert_eq!(*o, Out::Invalid(SampleFlags::RESET));
        }
        assert_eq!(out[QUEUE], Out::Value(1.0, SampleFlags::NONE));
    }

    #[test]
    fn busy_is_clamped_and_flagged_only_beyond_the_tolerance() {
        let busy = |idle| {
            derive(
                &raw([idle, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
                true,
                BusyRule::IdleTime,
            )[0]
        };
        assert_eq!(busy(100.4), Out::Value(0.0, SampleFlags::NONE));
        // Beyond the tolerance but plausible: clamped and flagged, as before DEC-125 (R27-F02).
        assert_eq!(busy(-4.0), Out::Value(1.0, SampleFlags::CLAMPED));
        assert_eq!(busy(104.0), Out::Value(0.0, SampleFlags::CLAMPED));
        // Outside the plausible range: kept as read for the runtime's plausibility check (DEC-125).
        assert_eq!(
            busy(130.0),
            Out::Value(-0.30000000000000004, SampleFlags::NONE)
        );
        assert_eq!(busy(-20.0), Out::Value(1.2, SampleFlags::NONE));
    }

    /// Regression: on a disk without a seek penalty, `% Idle Time` counts any outstanding request (flushes
    /// included) and overstates busy (measured: 0.92 for one synchronous writer at 2,700 IOPS that keeps 0.19
    /// transfers in flight). Busy is the average number of transfers in flight there.
    #[test]
    fn busy_without_seek_penalty_is_the_average_number_of_transfers_in_flight() {
        // % Idle Time 8 %, 2,600 writes/s at 70 µs and 100 reads/s at 100 µs: 0.182 + 0.01 transfers in flight.
        let r = raw([8.0, 0.0, 0.0, 100.0, 2600.0, 100e-6, 70e-6, 0.0]);
        let Out::Value(v, f) = derive(&r, true, BusyRule::TransfersInFlight)[0] else {
            panic!("busy is valid");
        };
        assert!((v - 0.192).abs() < 1e-9, "{v}");
        assert_eq!(f, SampleFlags::NONE);
        assert_eq!(
            derive(&r, true, BusyRule::IdleTime)[0],
            Out::Value(0.92, SampleFlags::NONE),
            "disks with a seek penalty keep 1 - idle"
        );
    }

    #[test]
    fn busy_from_transfers_saturates_at_one_without_a_flag_and_needs_every_input() {
        let r = raw([0.0, 0.0, 0.0, 4000.0, 0.0, 300e-6, 0.0, 4.0]);
        assert_eq!(
            derive(&r, true, BusyRule::TransfersInFlight)[0],
            Out::Value(1.0, SampleFlags::NONE)
        );
        let mut r = raw([50.0, 0.0, 0.0, 10.0, 10.0, 1e-4, 1e-4, 0.0]);
        r[SEC_WRITE] = None;
        assert_eq!(
            derive(&r, true, BusyRule::TransfersInFlight)[0],
            Out::Invalid(SampleFlags::SOURCE_ERROR)
        );
        // DEC-125 (BC-551): a negative latency is nonsense, kept for the plausibility check (was SOURCE_ERROR).
        let r = raw([50.0, 0.0, 0.0, 10.0, 10.0, -1e-2, 1e-4, 0.0]);
        let Out::Value(v, SampleFlags::NONE) = derive(&r, true, BusyRule::TransfersInFlight)[0]
        else {
            panic!("kept as read")
        };
        assert!((v - -0.099).abs() < 1e-9, "{v}");
    }

    #[test]
    fn the_busy_rule_follows_the_seek_penalty() {
        assert_eq!(
            BusyRule::for_seek_penalty(Some(false)),
            BusyRule::TransfersInFlight
        );
        assert_eq!(BusyRule::for_seek_penalty(Some(true)), BusyRule::IdleTime);
        assert_eq!(BusyRule::for_seek_penalty(None), BusyRule::IdleTime);
    }

    #[test]
    /// A missing item is a failed read (SOURCE_ERROR); a negative or non-finite one is nonsense, kept for the
    /// runtime's plausibility check (DEC-125, BC-551: it was a source error).
    fn missing_values_are_source_errors_and_nonsense_is_kept() {
        let mut r = raw([50.0, -1.0, f64::NAN, 1.0, 1.0, 0.001, 0.001, 0.0]);
        r[IDLE] = None;
        let out = derive(&r, true, BusyRule::IdleTime);
        assert_eq!(out[0], Out::Invalid(SampleFlags::SOURCE_ERROR));
        assert_eq!(out[1], Out::Value(-1.0, SampleFlags::NONE));
        assert!(matches!(out[2], Out::Value(v, SampleFlags::NONE) if v.is_nan()));
    }

    #[test]
    fn values_skip_invalid_items_and_the_total() {
        let items = [
            item("0 C:", 5.0, 0),
            item("1 D:", 7.0, pdh::PDH_CSTATUS_INVALID_DATA),
            item("_Total", 12.0, 0),
        ];
        let items: pdh::Samples = items.into_iter().collect();
        let m = values_by_number(&items);
        assert_eq!(m.len(), 1);
        assert_eq!(m[&0], 5.0);
        assert_eq!(numbers(&items), vec![0, 1]);
    }

    /// Regression (BC-04): renumbered disks keep their entities; a vanished disk maps to nothing.
    #[test]
    fn renumbering_keeps_entities() {
        let a = disk_entity("", "Example SSD", Some("A1"), None).unwrap();
        let b = disk_entity("", "Example HDD", Some("B2"), None).unwrap();
        let c = disk_entity("", "Example USB", Some("C3"), None).unwrap();
        let found = [(0, b.clone()), (3, a.clone()), (1, c)];
        assert_eq!(
            assign(&[a.clone(), b.clone()], &found),
            vec![Some(3), Some(0)]
        );
        assert_eq!(assign(&[a, b], &found[..1]), vec![None, Some(0)]);
    }

    // --- os and hw tests -------------------------------------------------------------------------------

    fn ctx(start: Instant) -> TickCtx {
        TickCtx {
            tick: Timestamp::from_secs(0),
            qpc: QpcInstant(start.elapsed().as_nanos() as u64),
            qpc_frequency: 1_000_000_000,
        }
    }

    fn check_entries(n: usize, out: &FrameWriter) {
        let mut seen = HashSet::new();
        for &(i, v, _) in out.entries() {
            assert!(i < n, "index {i} outside describe()");
            assert!(seen.insert(i), "index {i} written twice");
            if let Some(v) = v {
                if i % PER_DISK == 0 {
                    // DEC-125: a busy share outside the plausible range is kept as read for the runtime's
                    // plausibility check (BC-1160).
                    let implausible = !perfy_model::metrics::plausible_range("disk.busy")
                        .is_some_and(|r| r.contains(v));
                    assert!(
                        (0.0..=1.0).contains(&v) || implausible,
                        "busy is a ratio: {v}"
                    );
                } else {
                    assert!(v.is_finite() && v >= 0.0);
                }
            }
        }
        assert_eq!(seen.len(), n, "every series gets an entry");
    }

    #[test]
    fn os_disk_provider_samples_twice_with_an_invalid_first_rate() {
        let mut p = DiskPdh::new().unwrap();
        let descs = p.describe();
        assert!(!descs.is_empty() && descs.len() == p.disks.len() * PER_DISK);
        assert!(descs.iter().all(|d| d.key.entity.kind() == "disk"));
        let keys: HashSet<_> = descs.iter().map(|d| d.key.clone()).collect();
        assert_eq!(keys.len(), descs.len());
        let start = Instant::now();
        let mut out = FrameWriter::new();
        p.sample(&ctx(start), &mut out).unwrap();
        check_entries(descs.len(), &out);
        for &(i, v, f) in out.entries() {
            if i % PER_DISK != QUEUE {
                assert!(
                    v.is_none() && f == SampleFlags::RESET,
                    "first rate is invalid"
                );
            }
        }
        std::thread::sleep(Duration::from_millis(250));
        out.clear();
        p.sample(&ctx(start), &mut out).unwrap();
        check_entries(descs.len(), &out);
        assert!(
            out.entries()
                .iter()
                .any(|&(i, v, _)| i % PER_DISK == 0 && v.is_some()),
            "busy is valid on the second sample"
        );
    }

    #[allow(clippy::panic)]
    fn identify_panics(_: &[u32]) -> Vec<(u32, Identity)> {
        panic!("injected fault in the device queries")
    }

    /// Fault battery, "panic" (BC-2984): a `sample()` that panics in the device queries of a remap leaves the
    /// kept arrays in the provider; the runtime keeps the provider and calls it again (Resume, then a tick),
    /// and that tick reads every disk's queue length.
    #[test]
    fn os_a_sample_that_panics_leaves_the_next_one_reading_the_disks() {
        let mut p = DiskPdh::new().unwrap();
        let n = p.describe().len();
        let start = Instant::now();
        let mut out = FrameWriter::new();
        p.sample(&ctx(start), &mut out).unwrap();
        // The next tick sees a changed instance list and maps it again, through the fault.
        p.numbers.clear();
        p.identify = identify_panics;
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            p.sample(&ctx(start), &mut FrameWriter::new())
        }));
        assert!(caught.is_err());
        p.identify = identify_all;
        p.on_event(&RuntimeEvent::Resume);
        out.clear();
        p.sample(&ctx(start), &mut out).unwrap();
        check_entries(n, &out);
        let queues: Vec<Option<f64>> = out
            .entries()
            .iter()
            .filter(|&&(i, _, _)| i % PER_DISK == QUEUE)
            .map(|&(_, v, _)| v)
            .collect();
        assert!(
            !queues.is_empty() && queues.iter().all(Option::is_some),
            "every disk's queue length is read: {queues:?}"
        );
    }

    /// This machine: an NVMe and a SATA disk, both with a serial number, within the fast-lane budget; the NVMe
    /// disk (no seek penalty) uses transfers in flight for busy, the HDD `% Idle Time`.
    #[test]
    fn hw_two_disks_with_serials_fit_the_budget() {
        let mut p = DiskPdh::new().unwrap();
        assert!(p.disks.len() >= 2);
        for rule in [BusyRule::IdleTime, BusyRule::TransfersInFlight] {
            assert!(p.disks.iter().any(|d| d.busy == rule), "{rule:?}");
        }
        assert!(
            p.disks
                .iter()
                .all(|d| !d.entity.as_str().ends_with(&format!("/{NO_SERIAL}")))
        );
        let start = Instant::now();
        let mut out = FrameWriter::new();
        p.sample(&ctx(start), &mut out).unwrap();
        let mut total = Duration::ZERO;
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(100));
            out.clear();
            let t = Instant::now();
            p.sample(&ctx(start), &mut out).unwrap();
            total += t.elapsed();
        }
        let ms = total.as_secs_f64() * 1000.0 / 5.0;
        eprintln!("disk pdh: {} disks, sample {ms:.3} ms", p.disks.len());
        // Models only: the serial part of the key is an identifier and is never printed.
        for (i, d) in p.disks.iter().enumerate() {
            let model = d.entity.as_str().split('/').nth(1).unwrap_or_default();
            let values: Vec<String> = out
                .entries()
                .iter()
                .filter(|(k, _, _)| k / PER_DISK == i)
                .map(|(_, v, _)| v.map_or("-".to_owned(), |v| format!("{v:.3e}")))
                .collect();
            eprintln!("disk {model}: {}", values.join(" "));
        }
        assert!(ms < 20.0);
    }
}
