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
//! - An NVMe health log of zeros (power-on hours and power cycles both 0), or one whose power-on hours went below
//!   the drive's latest accepted log, is not a reading: a failed read ([`judged`], item 309, ING-11).
//! - A disk that `GetDevicePowerState` reports powered down is not queried, whatever its protocol (the queries
//!   are device commands, which would bring a spun-down hard disk or an NVMe drive in a low-power device state
//!   back up); its series are invalid without a flag for that tick, and its counters of the read before stay.
//! - Deadline (S-F08 of the audit of 2026-11-15): each health read runs on a thread of its own and is waited
//!   for until a deadline (NVMe 5 s, ATA 20 s; 40 s for all reads of one `sample()` or `on_event()` call, the
//!   reads of disks that arrive in it and the grace after a cancel included). A read still out then is asked
//!   to be given up (`CancelSynchronousIo`) and, when it does not return, left to its thread: the disk's series
//!   are source errors, the other disks are read, and no other read of that disk is started until it returns,
//!   also when the disk leaves the enumeration and comes back meanwhile (its slot is kept aside with the read
//!   until it returns). The request itself can block (measured on a named pipe, not on a disk:
//!   `perfy_win::device::cancel_synchronous_io`), so it is made on a thread of its own, one at a time per read.
//!   A drive that does not answer its health read therefore holds at most two threads, the read's and the
//!   request's, and not the lane. At most [`MAX_OUTSTANDING`] reads are out at once. The periods are unchanged.
//!   The enumeration and the seek-penalty query of an arriving ATA disk run on the lane without a deadline.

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
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Source of the NVMe health log series.
pub const NVME_SOURCE: &str = "nvme";
/// Source of the ATA statistics and SMART series.
pub const ATA_SOURCE: &str = "ata";

/// Disk numbers probed: the PDH disk provider's and the inventory's bound (`\\.\PhysicalDrive0` to `63`, PG-03),
/// so that every disk the inventory lists can have its health series.
const MAX_DISKS: u32 = super::disk::MAX_DISK_NUMBER;

/// Threads one read that is out may hold: its own and the one of the request to give it up.
const THREADS_PER_READ: usize = 2;

/// Reads of one provider that may be out at once, so that they and the requests to give them up hold at most one
/// thread per disk number probed (64), all together. One read per disk at most is out (also for a disk that left
/// the enumeration), so this is reached only by that many distinct disks that stopped answering; no read is
/// started then until one returns.
const MAX_OUTSTANDING: usize = MAX_DISKS as usize / THREADS_PER_READ;

/// The error of a disk whose read did not end in time or was not started.
const LATE: perfy_win::Error = perfy_win::Error::Timeout {
    api: "disk health query",
};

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
pub const ATA_METRICS: [&str; 6] = [
    "disk.temp",
    "disk.reallocated",
    "disk.pending",
    "disk.uncorrectable",
    "disk.crc_errors",
    "disk.wear",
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

/// The six ATA series from the Device Statistics pages and the SMART attributes (`None`: that read failed).
/// The temperature comes from statistics page 5, else from the low byte of SMART attribute 194; the wear is page
/// 7's Percentage Used Endurance Indicator as a ratio, like NVMe's (PG-03). An attribute or a page the drive does
/// not report (a hard disk lists no page 7) is invalid without a flag.
pub fn ata_values(stats: Option<&AtaStatistics>, smart: Option<&PredictFailure>) -> [Out; 6] {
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
        match stats {
            None => Out::Invalid(SampleFlags::SOURCE_ERROR),
            Some(s) => s
                .percentage_used
                .map_or(Out::Invalid(SampleFlags::NONE), percent),
        },
    ]
}

/// A disk found by enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub number: u32,
    pub entity: EntityKey,
    pub protocol: Protocol,
}

/// Position of `disk.temp` in both metric lists.
const TEMP: usize = 0;
/// Position of `disk.wear` in [`ATA_METRICS`].
const ATA_WEAR: usize = 5;
/// ATA series position to the SMART attribute that feeds it.
const ATA_ATTRIBUTES: [(usize, u8); 4] = [
    (1, SMART_REALLOCATED),
    (2, SMART_PENDING),
    (3, SMART_UNCORRECTABLE),
    (4, SMART_CRC_ERRORS),
];

/// The NVMe series a drive offers, by position (BC-2870). Every field of the health log exists on every drive;
/// the composite temperature is the one a drive may leave at the "not reported" sentinel of 0 K (BC-08), which
/// would leave its series described and never written. `None` (the read failed) offers everything.
pub fn nvme_offered(health: Option<&NvmeHealth>) -> Vec<usize> {
    (0..NVME_METRICS.len())
        .filter(|&k| !(k == TEMP && health.is_some_and(|h| h.composite_kelvin == 0)))
        .collect()
}

/// Whether the statistics offer the wear figure of page 7.
fn offers_page_7(stats: &AtaStatistics) -> bool {
    stats.percentage_used.is_some()
        || stats
            .listed
            .is_some_and(|l| l.contains(storage::ATA_PAGE_SOLID_STATE))
}

/// The ATA series a drive offers, by position (LV-01, BC-2870).
///
/// - `disk.wear` comes from statistics page 7, which only solid-state drives list: it is offered when the drive is
///   solid-state or its statistics offer the page. A hard disk gets no wear series (a described series without a
///   value reads as a source problem on `Now`).
/// - A series fed by data that a successful read did not contain is not offered: a SMART attribute the drive does
///   not report, and the temperature when neither statistics page 5 nor SMART attribute 194 gives one. A read that
///   failed or was not made (a spun-down drive) says nothing, so those series stay offered.
pub fn ata_offered(
    solid_state: Option<bool>,
    stats: Option<&AtaStatistics>,
    smart: Option<&PredictFailure>,
) -> Vec<usize> {
    let temperature_absent = stats.zip(smart).is_some_and(|(st, sm)| {
        st.current_celsius.is_none() && attribute(sm, SMART_TEMPERATURE).is_none()
    });
    (0..ATA_METRICS.len())
        .filter(|&k| match k {
            TEMP => !temperature_absent,
            ATA_WEAR => solid_state == Some(true) || stats.is_some_and(offers_page_7),
            _ => ATA_ATTRIBUTES
                .iter()
                .find(|&&(position, _)| position == k)
                .is_none_or(|&(_, id)| smart.is_none_or(|s| attribute(s, id).is_some())),
        })
        .collect()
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
    /// The power-on hours of the drive's latest NVMe health log that was a reading (item 309, ING-11): a later log
    /// with fewer is not one ([`judged`]). Kept across a resume; a drive that arrives (again) starts without one.
    hours: Option<u64>,
    /// The run of logs in a row refused because their power-on hours went below `hours` and that agree with each
    /// other ([`HOURS_BACK_READS`], [`hours_agree`]): the last one's hours and the run's length.
    back: Option<(u64, u32)>,
    /// Positions in the protocol's metric list that this drive offers and that are therefore described
    /// (LV-01, BC-2870): a series is described per device capability, not per protocol.
    offered: Vec<usize>,
    /// A health query of this disk that did not return within its deadline: no other is started while it is
    /// still out.
    pending: Option<Pending>,
}

/// Asks Windows to give up the I/O the thread waits in; may block for as long as that I/O.
type GiveUp = Arc<dyn Fn(&JoinHandle<()>) + Send + Sync>;

/// A health query that is still out, on a thread of its own.
struct Pending {
    result: Receiver<Result<Reading, perfy_win::Error>>,
    /// The thread of the query, which makes this one query and ends: a request that comes late finds the same
    /// thread without I/O, or ended. Shared with the thread of the request, so that the handle stays open for as
    /// long as the request runs, also when the provider is dropped meanwhile.
    thread: Arc<JoinHandle<()>>,
    /// The thread of the last request to give the query up.
    request: Option<JoinHandle<()>>,
}

impl Pending {
    /// Whether the last request has returned (or none was made).
    fn request_returned(&self) -> bool {
        self.request.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Asks for the query to be given up, on a thread of its own because the request can block; nothing while
    /// the request before it is still out. A thread that cannot be started is a request not made: the next
    /// tick asks again.
    fn ask(&mut self, give_up: &GiveUp) {
        if !self.request_returned() {
            return;
        }
        let (thread, give_up) = (Arc::clone(&self.thread), Arc::clone(give_up));
        self.request = std::thread::Builder::new()
            .name("perfy-disk-cancel".to_owned())
            .spawn(move || give_up(&thread))
            .ok();
    }

    /// Whether the query has returned (its data is then old and dropped), and the request to give it up too: a
    /// disk with either out gets no new read, so that it never holds more than [`THREADS_PER_READ`] threads.
    /// While the query is out, Windows is asked again to give it up: a request made before the command reached
    /// the device stack cancels nothing. Never waits for either.
    fn returned(&mut self, give_up: &GiveUp) -> bool {
        match self.result.try_recv() {
            Err(TryRecvError::Empty) => {
                self.ask(give_up);
                false
            }
            Ok(_) | Err(TryRecvError::Disconnected) => self.request_returned(),
        }
    }
}

/// How the provider reaches the disks: the OS in production, a script in the tests; and how long it waits.
#[derive(Clone)]
struct Access {
    /// The disks with a health protocol.
    enumerate: Arc<dyn Fn() -> Vec<Found> + Send + Sync>,
    /// One health read of the disk with this number: blocking device commands.
    read: Arc<dyn Fn(Protocol, u32) -> Result<Reading, perfy_win::Error> + Send + Sync>,
    /// Whether the disk with this number has no seek penalty.
    solid_state: Arc<dyn Fn(u32) -> Option<bool> + Send + Sync>,
    /// The request to give up the read a thread is in; called on a thread of its own ([`Pending::ask`]).
    give_up: GiveUp,
    /// How long one read may take before the provider goes on without it.
    deadline: Duration,
    /// How long all the reads of one tick may take together.
    budget: Duration,
}

/// The grace a query gets to return after Windows was asked to give it up.
const CANCEL_GRACE: Duration = Duration::from_millis(250);

impl Access {
    /// The OS, with the deadlines of `protocol` (S-F08 of the audit of 2026-11-15: a device query had no
    /// time-out, so a failing drive held the lane until the storage stack gave up).
    ///
    /// - NVMe: a health log read takes 0.3 to 0.7 ms; 5 s is far above any healthy read.
    /// - ATA: the two reads take about 120 ms on a spinning disk and several seconds on one that its own timer
    ///   spun down (it spins up for them); 20 s covers a spin-up.
    /// - Per call (`sample()`, `on_event()` or the construction): 40 s for all its reads, the reads of disks that
    ///   arrive in it and each [`CANCEL_GRACE`] included, so that a second and a third disk that do not answer
    ///   are not waited for in the same call. The runtime judges a call of these providers as hung after 60 s
    ///   (`RuntimeConfig::hard_limit_us`: `slow_hard_limit_us`, 60 s, is below twice the 30 s and 10 min periods;
    ///   `on_event()` gets the larger of it and the 10 s event limit); the 20 s left cover the enumeration
    ///   and the seek-penalty query of an arriving ATA disk, which are not timed.
    fn os(protocol: Protocol) -> Access {
        Access {
            enumerate: Arc::new(enumerate),
            read: Arc::new(read),
            solid_state: Arc::new(solid_state),
            give_up: Arc::new(|thread| {
                perfy_win::device::cancel_synchronous_io(thread);
            }),
            deadline: match protocol {
                Protocol::Nvme => Duration::from_secs(5),
                Protocol::Ata => Duration::from_secs(20),
            },
            budget: Duration::from_secs(40),
        }
    }

    /// One read of disk `number` within what is left of the budget of a call that began at `started`: the
    /// reading, or a time-out error with the query that is still out, if one is. The wait leaves room for the
    /// grace after a cancel, so the call's reads end within the budget; nothing is started once it is used up.
    fn read_within(
        &self,
        protocol: Protocol,
        number: u32,
        started: Instant,
    ) -> (Result<Reading, perfy_win::Error>, Option<Pending>) {
        let left = self
            .budget
            .saturating_sub(started.elapsed())
            .saturating_sub(CANCEL_GRACE);
        if left.is_zero() {
            return (Err(LATE), None);
        }
        match self.timed_read(protocol, number, self.deadline.min(left)) {
            Timed::Done(reading) => (reading, None),
            Timed::Late(pending) => (Err(LATE), Some(pending)),
        }
    }

    /// One health read of disk `number` on a thread of its own, waited for until `deadline`. A read that is
    /// still out then is asked to be given up ([`Pending::ask`]) and gets [`CANCEL_GRACE`] to return, whether
    /// or not the request does; after that it is left to the thread ([`Timed::Late`]), which ends when the
    /// storage stack returns. A read that panics, or a thread that cannot be started, is an error of this disk.
    fn timed_read(&self, protocol: Protocol, number: u32, deadline: Duration) -> Timed {
        const FAILED: perfy_win::Error = perfy_win::Error::Malformed {
            api: "disk health query",
            what: "the query ended without a result",
        };
        let (tx, result) = mpsc::sync_channel(1);
        let read = Arc::clone(&self.read);
        let spawned = std::thread::Builder::new()
            .name("perfy-disk-query".to_owned())
            .spawn(move || {
                let _ = tx.send(read(protocol, number));
            });
        let Ok(thread) = spawned else {
            return Timed::Done(Err(FAILED));
        };
        match result.recv_timeout(deadline) {
            Ok(reading) => Timed::Done(reading),
            Err(RecvTimeoutError::Disconnected) => Timed::Done(Err(FAILED)),
            Err(RecvTimeoutError::Timeout) => {
                let mut pending = Pending {
                    result,
                    thread: Arc::new(thread),
                    request: None,
                };
                pending.ask(&self.give_up);
                match pending.result.recv_timeout(CANCEL_GRACE) {
                    // What a read that was given up returns is not a reading of this tick.
                    Ok(_) | Err(RecvTimeoutError::Disconnected) if pending.request_returned() => {
                        Timed::Done(Err(LATE))
                    }
                    // The read or its request is still out.
                    _ => Timed::Late(pending),
                }
            }
        }
    }
}

/// What [`Access::timed_read`] gave.
enum Timed {
    Done(Result<Reading, perfy_win::Error>),
    /// The read, or the request to give it up, did not return: it is still out on its thread.
    Late(Pending),
}

/// Health series of every disk of one protocol.
pub struct DiskHealth {
    protocol: Protocol,
    disks: Vec<Slot>,
    /// Disks that left the enumeration while a read of them was out (BC-2201): kept until that read returns, so
    /// that a disk that comes back meanwhile gets no second read beside it. One entry per disk.
    departed: Vec<Slot>,
    /// The set was rebuilt after a tick found a disk not described (BC-460).
    changed: bool,
    access: Access,
}

/// What one read of a disk gave.
#[derive(Debug)]
enum Reading {
    Nvme(Result<NvmeHealth, perfy_win::Error>),
    Ata {
        stats: Option<AtaStatistics>,
        smart: Option<PredictFailure>,
    },
    /// Windows reports the device powered down: it was not queried.
    SpunDown,
}

/// The failed read of an NVMe health log of zeros ([`judged`]).
pub const ZEROED_LOG: perfy_win::Error = perfy_win::Error::Malformed {
    api: "NVMe health log",
    what: "power-on hours and power cycles both 0, a log of zeros",
};

/// The failed read of an NVMe health log whose power-on hours went back ([`judged`]).
pub const HOURS_BACK: perfy_win::Error = perfy_win::Error::Malformed {
    api: "NVMe health log",
    what: "power-on hours below an earlier log of the drive",
};

/// Item 309 (ING-11, BC-2909): `reading` with an NVMe health log that is not a reading turned into a failed read
/// (SOURCE_ERROR for that read): a log whose power-on hours and power cycles are both 0 (a drive that answers has
/// been powered on at least once, so this is a page of zeros, which `parse_nvme_health` accepts as it checks only
/// the length), or whose power-on hours are below `hours`, the highest of the drive's earlier logs (the drive's
/// count never goes back). A driver that answered the query with success and a zeroed page would have stored
/// `disk.spare` 0 % (no spare left), `disk.wear` 0 and error counts of 0 as readings. An equal count is a reading
/// (the hours advance once an hour, the log is read every 30 s).
fn judged(reading: Reading, hours: Option<u64>) -> Reading {
    match reading {
        Reading::Nvme(Ok(h)) if h.power_on_hours == 0 && h.power_cycles == 0 => {
            Reading::Nvme(Err(ZEROED_LOG))
        }
        Reading::Nvme(Ok(h)) if hours.is_some_and(|last| h.power_on_hours < last) => {
            Reading::Nvme(Err(HOURS_BACK))
        }
        other => other,
    }
}

/// Logs in a row whose power-on hours went below the drive's latest accepted count after which that lower count is
/// taken as the drive's count (security review of item 309, L3: the drive stayed refused until the service
/// restarted). Three logs, 90 s at the 30 s cadence: a page of garbage is a single read, while a drive whose count
/// really started again (a firmware update, a counter reset) reads the lower count at every read; the drive's series
/// are SOURCE_ERROR for those three reads, the third reports the change once (the source is Degraded for that tick,
/// which the host logs), and the next log is judged against the new count.
pub const HOURS_BACK_READS: u32 = 3;

/// The hours a refused log may be above the one before it in a run of [`HOURS_BACK_READS`] (security review of item
/// 309, N5): the count advances once an hour and the logs are read 30 s apart, so two logs of one drive whose count
/// started again read the same count or one more; logs that disagree beyond that are garbage, not a new count, and
/// start the run again.
pub const HOURS_BACK_SLACK: u64 = 1;

/// Whether a log whose hours went back to `new` agrees with the run's last one, `last` ([`HOURS_BACK_SLACK`]).
fn hours_agree(last: u64, new: u64) -> bool {
    new.checked_sub(last)
        .is_some_and(|more| more <= HOURS_BACK_SLACK)
}

/// The power-on hours of a log whose hours went below `hours`, before [`judged`] refuses it (not a log of zeros,
/// which is refused as such).
fn hours_back(reading: &Reading, hours: Option<u64>) -> Option<u64> {
    match reading {
        Reading::Nvme(Ok(h))
            if hours.is_some_and(|last| h.power_on_hours < last)
                && (h.power_on_hours != 0 || h.power_cycles != 0) =>
        {
            Some(h.power_on_hours)
        }
        _ => None,
    }
}

/// The power-on hours of an NVMe health log that was a reading.
fn hours_of(reading: Option<&Result<Reading, perfy_win::Error>>) -> Option<u64> {
    match reading {
        Some(Ok(Reading::Nvme(Ok(h)))) => Some(h.power_on_hours),
        _ => None,
    }
}

fn read(protocol: Protocol, number: u32) -> Result<Reading, perfy_win::Error> {
    let disk = storage::Disk::open(number)?;
    Ok(reading(
        protocol,
        disk.powered_on(),
        || disk.nvme_health(),
        || (disk.ata_statistics().ok(), disk.predict_failure().ok()),
    ))
}

/// The reading of a disk whose power state is `powered` (`GetDevicePowerState`). A device that Windows reports
/// powered down is not queried, whatever its protocol: a health query is a device command, which would bring a
/// hard disk Windows spun down, or an NVMe drive in a low-power device state, back up (S-F08). A power state
/// that cannot be read does not stop the query.
fn reading(
    protocol: Protocol,
    powered: Result<bool, perfy_win::Error>,
    nvme: impl FnOnce() -> Result<NvmeHealth, perfy_win::Error>,
    ata: impl FnOnce() -> (Option<AtaStatistics>, Option<PredictFailure>),
) -> Reading {
    if powered == Ok(false) {
        return Reading::SpunDown;
    }
    match protocol {
        Protocol::Nvme => Reading::Nvme(nvme()),
        Protocol::Ata => {
            let (stats, smart) = ata();
            Reading::Ata { stats, smart }
        }
    }
}

/// Whether the disk has no seek penalty (a solid-state drive); `None` when that cannot be read. Asked once for a
/// disk that is not yet described, never at every enumeration.
fn solid_state(number: u32) -> Option<bool> {
    let disk = storage::Disk::open(number).ok()?;
    disk.seek_penalty().ok().map(|penalty| !penalty)
}

/// The series positions the disk `found` offers, from one read of it (`None`: the read failed); `solid_state`
/// is asked for an ATA disk only.
fn offered_by(
    found: &Found,
    reading: Option<&Reading>,
    solid_state: &dyn Fn(u32) -> Option<bool>,
) -> Vec<usize> {
    match found.protocol {
        Protocol::Nvme => match reading {
            Some(Reading::Nvme(Ok(h))) => nvme_offered(Some(h)),
            _ => nvme_offered(None),
        },
        Protocol::Ata => {
            let solid_state = solid_state(found.number);
            match reading {
                Some(Reading::Ata { stats, smart }) => {
                    ata_offered(solid_state, stats.as_ref(), smart.as_ref())
                }
                _ => ata_offered(solid_state, None, None),
            }
        }
    }
}

impl DiskHealth {
    /// The provider for `protocol`: `Unavailable{NotPresent}` without such a disk, `Unavailable` with the
    /// error's reason when no disk of that protocol answers its health query (BC-21: never a provider that
    /// only writes errors).
    pub fn new(protocol: Protocol) -> Result<DiskHealth, ProviderError> {
        DiskHealth::with_access(protocol, Access::os(protocol))
    }

    fn with_access(protocol: Protocol, access: Access) -> Result<DiskHealth, ProviderError> {
        let found: Vec<Found> = (access.enumerate)()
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
        let mut disks = Vec::with_capacity(found.len());
        let started = Instant::now();
        for f in found {
            let (reading, pending) = access.read_within(protocol, f.number, started);
            // A log of zeros is a failed read (item 309, ING-11): a drive that only answers so is not answering.
            let reading = reading.map(|r| judged(r, None));
            match &reading {
                Ok(Reading::Nvme(Ok(_)) | Reading::SpunDown) => answering = true,
                Ok(Reading::Ata { stats, smart }) if stats.is_some() || smart.is_some() => {
                    answering = true;
                }
                Ok(Reading::Nvme(Err(e))) | Err(e) => last_error = Some(e.clone()),
                Ok(Reading::Ata { .. }) => {}
            }
            let offered = offered_by(&f, reading.as_ref().ok(), &*access.solid_state);
            disks.push(Slot {
                entity: f.entity,
                prev: None,
                hours: hours_of(Some(&reading)),
                back: None,
                offered,
                pending,
            });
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
            disks,
            departed: Vec::new(),
            changed: false,
            access,
        })
    }

    /// Replaces the described disks with `found` (of this protocol, non-empty), keeping the previous read, the
    /// offered series and a query still out of those that stay. A disk that comes back while a read of it is
    /// still out takes its slot back, without a read; a disk that arrives is read once, within what is left of
    /// the budget of the call that began at `started`, to learn what it offers. A disk that leaves with a read
    /// out is kept aside until that read returns.
    fn rebuild(&mut self, found: Vec<Found>, started: Instant) {
        let mut disks: Vec<Slot> = Vec::with_capacity(found.len());
        let mut old = std::mem::take(&mut self.disks);
        let mut departed = std::mem::take(&mut self.departed);
        let mut outstanding = old
            .iter()
            .chain(&departed)
            .filter(|d| d.pending.is_some())
            .count();
        for f in found {
            if let Some(i) = old.iter().position(|d| d.entity == f.entity) {
                disks.push(old.swap_remove(i));
                continue;
            }
            if let Some(i) = departed.iter().position(|d| d.entity == f.entity) {
                let mut back = departed.swap_remove(i);
                let give_up = &self.access.give_up;
                if back.pending.as_mut().is_some_and(|p| !p.returned(give_up)) {
                    // The counters of before it left are not continued (as for a disk that arrives).
                    disks.push(Slot { prev: None, ..back });
                    continue;
                }
            }
            let (reading, pending) = if outstanding < MAX_OUTSTANDING {
                self.access.read_within(self.protocol, f.number, started)
            } else {
                (Err(LATE), None)
            };
            let reading = reading.map(|r| judged(r, None));
            outstanding = outstanding.saturating_add(usize::from(pending.is_some()));
            let offered = offered_by(&f, reading.as_ref().ok(), &*self.access.solid_state);
            disks.push(Slot {
                entity: f.entity,
                prev: None,
                hours: hours_of(Some(&reading)),
                back: None,
                offered,
                pending,
            });
        }
        departed.extend(old.into_iter().filter(|d| d.pending.is_some()));
        self.disks = disks;
        self.departed = departed;
    }

    /// Writes the values of one disk (one per entry of the protocol's list) for the series it offers, from the
    /// local index `base`; returns the first index after them.
    fn write(&self, out: &mut FrameWriter, disk: usize, base: usize, values: &[Out]) -> usize {
        let Some(slot) = self.disks.get(disk) else {
            return base;
        };
        for (k, &position) in slot.offered.iter().enumerate() {
            let index = base.saturating_add(k);
            match values.get(position) {
                Some(&Out::Value(v, f)) => out.put_flagged(index, v, f),
                Some(&Out::Invalid(f)) => out.invalid(index, f),
                None => out.invalid(index, SampleFlags::SOURCE_ERROR),
            }
        }
        base.saturating_add(slot.offered.len())
    }
}

impl Provider for DiskHealth {
    fn source(&self) -> &str {
        self.protocol.source()
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        let mut out = Vec::new();
        for d in &self.disks {
            for metric in d
                .offered
                .iter()
                .filter_map(|&position| self.protocol.metrics().get(position))
            {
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
        // One budget for the whole call, the rebuild included.
        let started = Instant::now();
        let access = self.access.clone();
        let found = (access.enumerate)();
        let n = self.protocol.metrics().len();
        let mut base = 0;
        // Queries of an earlier tick that have returned are forgotten (their data is old).
        for slot in &mut self.disks {
            let give_up = &access.give_up;
            if slot.pending.as_mut().is_some_and(|p| p.returned(give_up)) {
                slot.pending = None;
            }
        }
        self.departed.retain_mut(|d| {
            d.pending
                .as_mut()
                .is_some_and(|p| !p.returned(&access.give_up))
        });
        let mut outstanding = self
            .disks
            .iter()
            .chain(&self.departed)
            .filter(|d| d.pending.is_some())
            .count();
        for i in 0..self.disks.len() {
            let Some(slot) = self.disks.get_mut(i) else {
                continue;
            };
            // A query of an earlier tick that is still out: no other is started for this disk, so a drive that
            // does not answer holds its two threads at most, never one more per tick.
            let still_out = slot.pending.is_some();
            let number = found
                .iter()
                .find(|f| f.entity == slot.entity && f.protocol == self.protocol)
                .map(|f| f.number);
            // Item 309 (ING-11): a log of zeros, or one whose hours went back, is a failed read ([`judged`]); the
            // disk number and the lower count of a log whose hours went back.
            let mut back = None;
            let reading = match number {
                Some(_) if still_out || outstanding >= MAX_OUTSTANDING => Some(Err(LATE)),
                Some(number) => {
                    let (reading, pending) = access.read_within(self.protocol, number, started);
                    outstanding = outstanding.saturating_add(usize::from(pending.is_some()));
                    slot.pending = pending;
                    back = reading
                        .as_ref()
                        .ok()
                        .and_then(|r| hours_back(r, slot.hours))
                        .map(|new| (number, new));
                    Some(reading.map(|r| judged(r, slot.hours)))
                }
                None => None,
            };
            // L3 and N5 of the security review of item 309: after HOURS_BACK_READS logs in a row whose hours went
            // back and agree with each other, the lower count is the drive's count from then on, reported once; any
            // other outcome of a read (a reading, a failed or late read, a log of zeros, a drive not found) ends
            // the run.
            slot.back = match back {
                Some((number, new)) => {
                    let run = match slot.back {
                        Some((last, run)) if hours_agree(last, new) => run.saturating_add(1),
                        _ => 1,
                    };
                    if run >= HOURS_BACK_READS {
                        out.degraded(
                            ReasonCode::Transient,
                            format!(
                                "the power-on hours of disk {number} went back from {} to {new} in \
                                 {HOURS_BACK_READS} health logs in a row; {new} is its count from now on",
                                slot.hours.unwrap_or(0)
                            ),
                        );
                        slot.hours = Some(new);
                        None
                    } else {
                        Some((new, run))
                    }
                }
                None => None,
            };
            slot.hours = hours_of(reading.as_ref()).or(slot.hours);
            let (values, prev): (Vec<Out>, Option<NvmeCounters>) = match reading {
                // Absent (removed or renumbered away), not openable or not answering in time: nothing read
                // this tick.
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
                // Not queried: the counters of the read before stay, so the first read after the drive is
                // powered again gives the deltas over the time in between.
                Some(Ok(Reading::SpunDown)) => {
                    (vec![Out::Invalid(SampleFlags::NONE); n], slot.prev)
                }
            };
            slot.prev = prev;
            base = self.write(out, i, base, &values);
        }
        // A disk of this protocol found but not described (it arrived after the last device change was
        // handled, BC-460): rebuilt after the tick is written; the runtime describes again before the next.
        let mine: Vec<Found> = found
            .into_iter()
            .filter(|f| f.protocol == self.protocol)
            .collect();
        let mine_entities: Vec<EntityKey> = mine.iter().map(|f| f.entity.clone()).collect();
        let described: Vec<EntityKey> = self.disks.iter().map(|d| d.entity.clone()).collect();
        if super::adds_entity(&described, &mine_entities) {
            self.rebuild(mine, started);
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
                let started = Instant::now();
                let found: Vec<Found> = (self.access.enumerate)()
                    .into_iter()
                    .filter(|f| f.protocol == self.protocol)
                    .collect();
                if found.is_empty() {
                    return;
                }
                self.rebuild(found, started);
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
