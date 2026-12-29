//! `perfy-collector query advice`: the day-0 advice D1-D19 (`perfy_analyze::advice`, docs/design/advisor.md
//! §3-§5) from what the store holds, read-only: the latest inventory snapshot, the inventory change events of
//! the last [`CHANGE_DAYS`] days, and summary telemetry built here from the stored series:
//!
//! - memory and commit over the last [`MEMORY_DAYS`] days (`mem.total`, `mem.available`, `mem.commit`,
//!   `mem.commit.limit`, `mem.pagefile.usage`, joined per tick); the commit peak is the second-highest daily peak
//!   without the seconds in which a known stress tool ran, read from the process rows (DEC-142);
//! - the SoC voltage peak over the last [`SOC_DAYS`] days (`cpu.voltage.soc`, source `rmsdk`, usable samples
//!   only);
//! - per disk, the oldest kept and the latest `disk.crc_errors` value (ATA) and the rises of the last
//!   [`D6_RISE_DAYS`] days (D-06), and the NVMe disks; only the model part of the entity key is used (never the
//!   serial);
//! - per disk with a `disk.write.bytes` series (keyed by entity, passed by model), the daily fill level and the
//!   per-minute rates of its long writes for the SSD fill rule D11 ([`crate::advice_drive`]);
//! - the network interface with the most traffic over the last [`NETWORK_HOURS`] hours, Wi-Fi when it has a
//!   `net.wifi.rssi` series (median RSSI), else "other", with the classifier's stored NET episodes tagged
//!   `wifi_degraded` and `wan_bound` over the telemetry window ([`crate::workload_cmd::WORKLOAD_DAYS`]);
//! - the CPU-family telemetry of D12 and D14 over the last [`crate::advice_cpu::CPU_DAYS`] days, passed with
//!   `advice::evaluate_with` ([`crate::advice_cpu`]): the integrated GPU's 3D use in the seconds labelled in use,
//!   and the broker's Intel power limits and throttle seconds;
//! - item 410: per disk, D16's error counts with their rises of the last [`D16_RISE_DAYS`] days and its latest
//!   warning, spare and wear readings ([`drive_health`]); D18's newest power mode, Energy saver and power source
//!   readings ([`power_state`]); D19's newest link speed of each interface without a Wi-Fi signal series
//!   ([`wired_links`]), with the adapter's kind and highest speed from the inventory (item 419);
//! - item 419: per disk with a `disk.free` series, D17's free space at the latest readings ([`drive_free`]).
//!
//! - G-01: the System-log events of the last [`SYSTEM_LOG_DAYS`] days per UTC day and kind, as the `eventlog` source
//!   stored them ([`crate::system_log`]), for D4, the stability watch and D15.
//!
//! Then the per-workload telemetry advice (advisor.md §6, M7b) over the stored labels
//! ([`crate::workload_cmd`]). The platform facts are the built-in ones. Every string printed goes through
//! `perfy_model::sanitize`.

use crate::advice_reads::{
    NotReadSeries, SeriesReads, UnreadSeconds, UnreadSlots, UnreadSpan, said,
};
use crate::advice_timing::mark;
use perfy_analyze::advice::cause::Runs;
use perfy_analyze::advice::date::Date;
use perfy_analyze::advice::health::{D16_RISE_DAYS, DriveHealth, HealthReading};
use perfy_analyze::advice::inputs::{
    COMMIT_EPISODE_GAP_SECONDS, CommitDetail, CommitHolder, CounterSpan, DiskProtocol, DiskSummary,
    DriveWrites, EpisodeDays, FLAT_AT_LIMIT_RATIO, LinkKind, LogDay, MemorySummary, NetworkSummary,
    SOC_RECENT_HOURS, SocFold, SocVoltageSummary, StressCommit, SystemEvent, SystemLog,
    WorkloadUse,
};
use perfy_analyze::advice::power_settings::{POWER_HOURS, PowerReading, PowerState};
use perfy_analyze::advice::rules::D6_RISE_DAYS;
use perfy_analyze::advice::wired_link::{LINK_HOURS, WiredLink};
// Item 419: D17's free space and D19's inventory facts.
use perfy_analyze::advice::inputs::FILL_LEVEL_MINUTES;
use perfy_analyze::advice::system_volume::{DriveFree, FREE_HOURS};
use perfy_analyze::advice::wired_link::{kind_is_wired, speed_max_bits};
use perfy_analyze::advice::workload_history::{
    GameListedSeconds, StoredHistory, VramPeak, X3dPlacement,
};
use perfy_analyze::advice::workload_rules::{
    self, DayAggregate, EpisodeSummary, SessionSummary, WorkloadAdvice, WorkloadInputs,
    WorkloadTelemetry,
};
use perfy_analyze::advice::{self, Advice, ChangeEvent, Inputs, PlatformFacts, Telemetry};
use perfy_analyze::label::Tag;
use perfy_analyze::mapper::{MachineFacts, ProcSecond, gpu_device};
use perfy_analyze::score::ResourceKind;
use perfy_analyze::workload::Workload;
use perfy_model::identity::{EntityKey, unescape_part};
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::event::Event;
use perfy_store::m4::MAX_PX;
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, HashMap};

/// Days of SoC voltage data summarised for D2.
pub const SOC_DAYS: i64 = 30;
/// Days of memory data summarised for D4.
pub const MEMORY_DAYS: i64 = 7;
/// Hours of traffic used to find the primary network interface.
pub const NETWORK_HOURS: i64 = 24;
/// Days of inventory change events read for the post-change checks.
pub const CHANGE_DAYS: i64 = 400;
/// G-01: days of System-log events read for D4, the stability watch and D15 (`lookback::SYSTEM_LOG_DAYS`).
pub const SYSTEM_LOG_DAYS: i64 = perfy_analyze::advice::lookback::SYSTEM_LOG_DAYS;

/// G-01 (REL-F10, item 409): the System-log events of the last [`SYSTEM_LOG_DAYS`] days per UTC day and kind, as the
/// collector's reader stored them (`perfy_store::system_event`), within what it covered; `None` while it covered
/// nothing of them. A stored kind this build does not know (a later build's) is left out; a day at the store's cap
/// reads as "at least".
fn system_log(view: &StoreView, now: Timestamp) -> Result<Option<SystemLog>, String> {
    let from = before(now, SYSTEM_LOG_DAYS.saturating_mul(DAY_US));
    let Some(w) = view.system_log(from, now).map_err(ctx("System log"))? else {
        return Ok(None);
    };
    let days = w
        .days
        .iter()
        .filter_map(|d| {
            Some(LogDay {
                day: d.day,
                kind: SystemEvent::from_code(d.kind)?,
                count: d.count,
                capped: d.count >= perfy_store::system_event::MAX_PER_KIND_DAY,
                first: d.first,
                last: d.last,
            })
        })
        .collect();
    Ok(Some(SystemLog {
        from: w.from,
        to: w.to,
        days,
    }))
}

/// The Inputs line of the built-in platform facts. A reply cut at its cap of Inputs lines keeps it in place
/// ([`crate::ipc::advice_wire::inputs_lines`], item 559), as every rule that reads the facts depends on their date.
pub(crate) const PLATFORM_FACTS_LINE: &str = "platform facts: built in, as of 2026-10-03";

const HOUR_US: i64 = 3_600_000_000;
const DAY_US: i64 = 24 * HOUR_US;

fn ctx<E: std::fmt::Display>(context: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{context}: {e}")
}

fn before(now: Timestamp, us: i64) -> Timestamp {
    Timestamp::from_micros(now.micros().saturating_sub(us))
}

/// The UTC days of `[from, to)` in time order: each `[a, b)` starts at `from` or a midnight and ends at the next
/// midnight or `to`. Item 254 (P-F01): the evaluation reads its long windows through it, one day at a time, so that
/// it holds a day of a series (86 400 points at 1 Hz) and not the 7 or 30 days of the window.
pub(crate) fn utc_days(
    from: Timestamp,
    to: Timestamp,
) -> impl Iterator<Item = (Timestamp, Timestamp)> {
    let end = to.micros();
    let mut a = from.micros();
    std::iter::from_fn(move || {
        let midnight = a.div_euclid(DAY_US).checked_add(1)?.checked_mul(DAY_US)?;
        let b = midnight.min(end);
        if b <= a {
            return None;
        }
        let day = (Timestamp::from_micros(a), Timestamp::from_micros(b));
        a = b;
        Some(day)
    })
}

/// The valid samples of a series over `[from, to)`, in time order, and the spans of the range whose samples are unknown
/// (item 530, BC-977: a stored block that does not decode, whose seconds have no value in the list; before, they read as
/// seconds without a sample).
fn values(
    view: &StoreView,
    e: &SeriesEntry,
    from: Timestamp,
    to: Timestamp,
) -> Result<KnownValues, String> {
    let read = crate::advice_reads::read_known(view, e, from, to).map_err(ctx("read"))?;
    Ok((usable_in_order(&read.points), read.unread))
}

/// The usable values of `points` by tick (µs), in time order.
fn usable_in_order(points: &[perfy_store::reader::RawPoint]) -> Vec<(i64, f64)> {
    let mut v: Vec<(i64, f64)> = points
        .iter()
        .filter_map(|p| p.usable().map(|x| (p.ts.micros(), x)))
        .collect();
    v.sort_by_key(|p| p.0);
    v
}

/// The usable values of a read by tick (µs) in time order, and the spans of its range whose samples are unknown.
type KnownValues = (Vec<(i64, f64)>, Vec<UnreadSpan>);

/// [`values`] read through `reads` (item 504), with the spans of the range whose samples are unknown (item 514,
/// BC-977: a block that does not decode, whose seconds have no value in the list).
fn values_with(
    reads: &mut SeriesReads,
    view: &StoreView,
    e: &SeriesEntry,
    (from, to): (Timestamp, Timestamp),
) -> Result<KnownValues, String> {
    let read = reads.read_known(view, e, from, to).map_err(ctx("read"))?;
    Ok((usable_in_order(&read.points), read.unread))
}

fn find<'a>(entries: &'a [SeriesEntry], metric: &str, entity: &str) -> Option<&'a SeriesEntry> {
    entries
        .iter()
        .find(|e| e.metric == metric && e.entity == entity)
}

/// The value of `series` at each tick of `ticks` (both in time order), or `None` where it has no sample.
fn at_ticks(ticks: &[(i64, f64)], series: &[(i64, f64)]) -> Vec<Option<f64>> {
    let mut out = Vec::with_capacity(ticks.len());
    let mut j = 0;
    for &(t, _) in ticks {
        while series.get(j).is_some_and(|p| p.0 < t) {
            j += 1;
        }
        out.push(series.get(j).filter(|p| p.0 == t).map(|p| p.1));
    }
    out
}

/// The highest usable `cpu.voltage.soc` sample of the `rmsdk` source over the last [`SOC_DAYS`] days, and the
/// highest of the last [`SOC_RECENT_HOURS`] hours (BC-591: an IMPLAUSIBLE sample is not used; BC-590: the last day
/// tells whether a peak is still current; SOC-SANE, DEC-181: an hour with an impossible reading is left out whole,
/// `SocFold`). `None` without such a series or a usable sample. The samples are folded as they are read, one UTC
/// day at a time (item 254, P-F01): 30 days at 1 Hz are 2.6 million points, 83 MB in one read, and a day is 2.8 MB.
/// The fold gets the same samples in the same order as from one read of the window.
///
/// Item 530 (BC-977): the samples of a stored block that does not decode are left out (before, they read as seconds
/// without a sample, and nothing said so) and named ([`SocRead::not_read`]: the Inputs line and D2's note); when such a
/// block meets the last [`SOC_RECENT_HOURS`] hours, the recent peak is not known (`None`, as without a sample there),
/// since one of its readings may have been above the limit: a peak above the limit is then never "back within" it.
pub(crate) fn soc_voltage(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<SocRead, String> {
    let from = before(now, SOC_DAYS * DAY_US);
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    let recent_from = before(now, SOC_RECENT_HOURS * HOUR_US);
    let mut fold = SocFold::new(recent_from);
    let mut not_read = NotReadSeries::default();
    for e in entries
        .iter()
        .filter(|e| e.metric == "cpu.voltage.soc" && e.source == "rmsdk")
    {
        for (a, b) in utc_days(from, to) {
            let read = crate::advice_reads::read_known(view, e, a, b).map_err(ctx("read"))?;
            for p in &read.points {
                fold.push(p.ts, p.value, p.usable());
            }
            not_read.add(&e.metric, &e.entity, &read.unread);
        }
    }
    let mut summary = fold.finish();
    if let Some(s) = summary.as_mut()
        && not_read.meets(recent_from.micros(), to.micros())
    {
        s.recent_peak_volts = None;
    }
    Ok(SocRead { summary, not_read })
}

/// What [`soc_voltage`] read: the summary, and the samples it could not read (item 530).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SocRead {
    pub summary: Option<SocVoltageSummary>,
    pub not_read: NotReadSeries,
}

/// Sessions whose VRAM is read for the history lines: the most recent ones (a bound on the reads).
const VRAM_SESSIONS_MAX: usize = 400;

/// ADV-H: the peak dedicated GPU memory per workload: per game of the GAME sessions, per AI process of the AI
/// sessions.
/// - GAME: the highest `gpu.vram.dedicated` of the discrete GPU (adapter level) under the session's game
///   ([`SessionSummary::game_image`], GAME-TARGET 274: the stored game, not the busiest program by CPU time, which
///   named a compiler that ran beside the game; the game's own memory is `workload_cmd::game_vram`'s).
/// - AI (LE-08): the AI process of the session ([`AiProcess`], from `workload_cmd::ai_placement_read`: the
///   `gpu.proc.*` holder that counts for the AI workload) with its own highest local memory. The adapter's memory
///   filed under the busiest CPU process named Defender, xtask and test binaries as holding 14 GiB while a model ran.
///   An AI session without such a holder (CPU inference, or beyond the placement's bound of the most recent AI
///   seconds) is left out.
///
/// GAME sessions without a game and sessions without a reading are left out. Item 514 (BC-977): the seconds of a GAME
/// session in a block of `gpu.vram.dedicated` that does not decode are left out of its peak and counted
/// ([`VramHistory::not_read`], named in the Inputs paragraph); before, they read as seconds without a reading.
pub(crate) fn vram_peaks(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&perfy_model::inventory::Snapshot>,
    sessions: &[SessionSummary],
    ai: &[crate::workload_cmd::AiProcess],
) -> Result<VramHistory, String> {
    vram_peaks_with(
        view,
        entries,
        (inventory, sessions, ai),
        &mut SeriesReads::last_read(),
    )
}

/// What [`vram_peaks`] found: the peaks, and the seconds of the GAME sessions it left out (item 514).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct VramHistory {
    pub peaks: Vec<VramPeak>,
    pub not_read: UnreadSeconds,
}

/// [`vram_peaks`] reading its series through `reads` (item 504: two sessions of one day read its compacted block
/// once; the tests compare it with `SeriesReads::reference`).
pub(crate) fn vram_peaks_with(
    view: &StoreView,
    entries: &[SeriesEntry],
    (inventory, sessions, ai): (
        Option<&perfy_model::inventory::Snapshot>,
        &[SessionSummary],
        &[crate::workload_cmd::AiProcess],
    ),
    reads: &mut SeriesReads,
) -> Result<VramHistory, String> {
    let facts = inventory
        .map(|s| MachineFacts::from_items(s.items()))
        .unwrap_or_default();
    let discrete: Vec<&str> = facts
        .gpus
        .iter()
        .filter(|g| g.kind == Some(perfy_analyze::inventory::GpuKind::Discrete))
        .map(|g| g.device.as_str())
        .collect();
    let gpus: Vec<&SeriesEntry> = entries
        .iter()
        .filter(|e| e.metric == "gpu.vram.dedicated")
        .filter(|e| {
            EntityKey::parse(&e.entity)
                .ok()
                .and_then(|k| gpu_device(&k))
                .is_some_and(|d| discrete.is_empty() || discrete.contains(&d.as_str()))
        })
        .collect();
    let mut wanted: Vec<&SessionSummary> = sessions
        .iter()
        .filter(|s| match s.workload {
            Workload::Game => !gpus.is_empty(),
            Workload::Ai => true,
            _ => false,
        })
        .collect();
    wanted.sort_by_key(|s| std::cmp::Reverse(s.start));
    wanted.truncate(VRAM_SESSIONS_MAX);
    let mut out = VramHistory::default();
    for s in wanted {
        let (image, bytes) = if s.workload == Workload::Ai {
            let Some(p) = ai.iter().find(|p| p.start == s.start && p.local_bytes > 0) else {
                continue;
            };
            (p.image.as_str(), p.local_bytes)
        } else {
            let Some(image) = s.game_image() else {
                continue;
            };
            let mut peak: Option<f64> = None;
            // Item 616 (BC-3771): the spans of every GPU's read, within the bound of a `NotReadSeries`, not gathered
            // whole (one read per GPU series of the catalogue).
            let mut unread = NotReadSeries::default();
            for e in &gpus {
                let read = reads
                    .read_known(view, e, s.start, s.end)
                    .map_err(ctx("read"))?;
                unread.add(&e.metric, "", &read.unread);
                for v in read.points.iter().filter_map(|p| p.usable()) {
                    if v.is_finite() {
                        peak = Some(peak.map_or(v, |p| p.max(v)));
                    }
                }
            }
            let unread = unread.seconds();
            out.not_read.add(unread.seconds, unread.cause.as_deref());
            let Some(bytes) = peak.filter(|p| *p > 0.0).map(|p| p as u64) else {
                continue;
            };
            (image, bytes)
        };
        match out
            .peaks
            .iter_mut()
            .find(|p| p.workload == s.workload && p.image == image)
        {
            Some(p) => {
                p.peak_bytes = p.peak_bytes.max(bytes);
                p.sessions = p.sessions.saturating_add(1);
            }
            None => out.peaks.push(VramPeak {
                workload: s.workload,
                image: image.to_owned(),
                peak_bytes: bytes,
                sessions: 1,
            }),
        }
    }
    Ok(out)
}

/// A UTC day needs this many seconds of commit data to give a daily peak, unless no day has that many (a few
/// minutes of data after midnight are not a typical day, DEC-142).
const DAY_MIN_SECONDS: u64 = 3600;
/// Commit at this share of the limit or more counts as high (`commit_high`).
const HIGH_RATIO: f64 = 0.9;
const MIB: u64 = 1 << 20;

/// Hours of process rows D4 loads to find the stress-tool seconds (M3, BC-975): a week of rows of a busy machine
/// does not fit the query time-out. The seconds of other hours are "not checked".
pub const STRESS_HOURS_MAX: usize = 48;

/// Whether a stress tool ran in a second.
enum Stress<'a> {
    Tool(&'a CommitHolder),
    None,
    /// The second's hour was not loaded ([`STRESS_HOURS_MAX`]).
    NotChecked,
    /// The process rows of the second's hour did not read (L3, BC-977): unknown, never "no stress tool".
    Unreadable,
}

/// The stress-tool seconds of one hour: for each second with a stress tool in the process rows, the stress process
/// with the most private bytes. A second without process rows (idle-thinned, or a gap) has no entry.
pub(crate) type HourRows = HashMap<i64, CommitHolder>;

/// Images kept per second for D4's cause (DEC-206).
const HOLDERS_PER_SECOND: usize = 3;
/// Distinct holder images kept per hour, and in D4's summary, at most [P]: the smaller ones fold into "other"
/// (a share no image holds).
pub(crate) const HOLDER_IMAGES_MAX: usize = 64;

/// A set of seconds (since 1970) within a bounded window, one bit each: D4's high-commit seconds, whose holders the
/// reads of process rows keep (DEC-206). A week is 75 KiB.
#[derive(Debug, Clone, Default)]
pub(crate) struct SecondSet {
    from: i64,
    bits: Vec<u64>,
    /// Members.
    len: u64,
}

impl SecondSet {
    /// An empty set of the seconds `[from, to)`, at most [`MEMORY_DAYS`] days and one hour long (later seconds are
    /// never members).
    pub(crate) fn new(from: i64, to: i64) -> SecondSet {
        let max = MEMORY_DAYS
            .saturating_mul(DAY_US)
            .saturating_add(HOUR_US)
            .div_euclid(1_000_000);
        let len = to.saturating_sub(from).clamp(0, max);
        let words = usize::try_from(len.div_euclid(64).saturating_add(1)).unwrap_or(0);
        SecondSet {
            from,
            bits: vec![0; words],
            len: 0,
        }
    }

    fn slot(&self, s: i64) -> Option<(usize, u32)> {
        let k = u64::try_from(s.checked_sub(self.from)?).ok()?;
        let word = usize::try_from(k / 64).ok()?;
        (word < self.bits.len()).then_some((word, u32::try_from(k % 64).unwrap_or(0)))
    }

    pub(crate) fn insert(&mut self, s: i64) {
        if let Some((w, b)) = self.slot(s)
            && let Some(x) = self.bits.get_mut(w)
            && *x & (1u64 << b) == 0
        {
            *x |= 1u64 << b;
            self.len = self.len.saturating_add(1);
        }
    }

    pub(crate) fn contains(&self, s: i64) -> bool {
        self.slot(s)
            .and_then(|(w, b)| self.bits.get(w).map(|x| x & (1u64 << b) != 0))
            .unwrap_or(false)
    }

    /// Whether no second is a member (the reads then keep no holder).
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The members among the `n` seconds from `from`, as bits: bit `k % 64` of word `k / 64` is the second
    /// `from + k`. No trailing zero word, so that the bits of two sets are equal when their members there are (item
    /// 503: the key of a kept block, `advice_memo::BlockKey`).
    pub(crate) fn members_in(&self, from: i64, n: u64) -> Vec<u64> {
        let mut out: Vec<u64> = Vec::new();
        let end = from.saturating_add(i64::try_from(n).unwrap_or(i64::MAX));
        // The set's words from the one that holds `from` (the first word when `from` lies before the set).
        let skip = usize::try_from(from.saturating_sub(self.from).div_euclid(64)).unwrap_or(0);
        for (w, word) in self.bits.iter().enumerate().skip(skip) {
            let base = i64::try_from(w)
                .ok()
                .and_then(|w| w.checked_mul(64))
                .and_then(|o| self.from.checked_add(o));
            let Some(base) = base.filter(|b| *b < end) else {
                break;
            };
            let mut x = *word;
            while x != 0 {
                let bit = x.trailing_zeros();
                x &= x.wrapping_sub(1);
                let Some(k) = base
                    .checked_add(i64::from(bit))
                    .filter(|s| *s < end)
                    .and_then(|s| s.checked_sub(from))
                    .and_then(|k| u64::try_from(k).ok())
                else {
                    continue;
                };
                let Ok(i) = usize::try_from(k / 64) else {
                    continue;
                };
                if out.len() <= i {
                    out.resize(i.saturating_add(1), 0);
                }
                if let Some(slot) = out.get_mut(i) {
                    *slot |= 1u64 << (k % 64);
                }
            }
        }
        out
    }
}

/// D4's commit holders of one hour (DEC-206): over the wanted seconds of the hour with process rows and no stress
/// tool, the images with the most private bytes (the top [`HOLDERS_PER_SECOND`] of each second, processes of one
/// image summed), each with the sum of its share of the second's private bytes (the rows and the "other" bucket);
/// at most [`HOLDER_IMAGES_MAX`] images, the largest.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct HourHolders {
    pub seconds: u64,
    /// By the lower-case form of the sanitised name (at most 64 bytes): that name and its summed share.
    pub images: BTreeMap<String, (String, f64)>,
}

impl HourHolders {
    fn add(&mut self, other: &HourHolders) {
        self.seconds = self.seconds.saturating_add(other.seconds);
        for (k, (name, w)) in &other.images {
            self.images
                .entry(k.clone())
                .or_insert_with(|| (name.clone(), 0.0))
                .1 += w;
        }
        self.cap();
    }

    /// L1: keeps the [`HOLDER_IMAGES_MAX`] largest images (ties by name); the others' shares become "other".
    fn cap(&mut self) {
        if self.images.len() <= HOLDER_IMAGES_MAX {
            return;
        }
        let mut v: Vec<(String, (String, f64))> =
            std::mem::take(&mut self.images).into_iter().collect();
        v.sort_by(|a, b| b.1.1.total_cmp(&a.1.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(HOLDER_IMAGES_MAX);
        self.images = v.into_iter().collect();
    }
}

/// Where D4 gets its commit holders: the reader of process rows keeps them for the seconds it is told about before
/// it reads ([`StressHours`]); tests without process rows use `NoHolders`.
pub(crate) trait Holders {
    /// The seconds whose holders to keep, given before any hour is read.
    fn want(&self, seconds: SecondSet);
    /// The holders kept for the UTC hour `hour`; `None` when its rows were not read.
    fn of_hour(&self, hour: i64) -> Option<HourHolders>;
}

/// No process rows: D4 falls back to the stored COMMIT episodes.
#[cfg(test)]
pub(crate) struct NoHolders;

#[cfg(test)]
impl Holders for NoHolders {
    fn want(&self, _: SecondSet) {}
    fn of_hour(&self, _: i64) -> Option<HourHolders> {
        None
    }
}

/// The stress-tool seconds of the UTC hour `hour` from the stored process rows.
#[cfg(test)]
fn stress_hour(view: &StoreView, hour: i64) -> Result<HourRows, String> {
    stress_hours(view, hour, 1, None).map(|mut r| r.hours.pop().unwrap_or_default())
}

/// L3 (BC-977): the cause naming the first block of the analysed group in `[from, to)` whose rows are unknown: a
/// stored block that `procs` (a read of that range) could not decode, or one moved to quarantine (item 513,
/// BC-3401); another group's block does not count, as only the analysed group's rows are used
/// ([`crate::recompute::undecodable_blocks`], which the recompute shares). Its seconds are unknown, never seconds
/// with process rows and no stress tool or no foreground: [`stress_hours`] fails its read, so that the path for hours
/// whose rows did not read applies and names the block, and [`foreground_is`] leaves its slice out (item 575). `Err`
/// only when the quarantine or the catalogue did not read.
fn undecodable_block(
    view: &StoreView,
    procs: &perfy_store::proc_query::ProcRead,
    from: Timestamp,
    to: Timestamp,
) -> Result<Option<String>, String> {
    Ok(
        crate::recompute::undecodable_blocks(view, &procs.corrupt, from, to)?
            .first()
            .map(|bad| {
                format!(
                    "process rows: the block of {} {}",
                    crate::format::utc(bad.start),
                    bad.cause
                )
            }),
    )
}

/// One read of process rows by [`stress_hours`].
struct ProcHours {
    /// Per UTC hour: its stress-tool seconds and D4's commit holders.
    hours: Vec<HourRows>,
    holders: Vec<HourHolders>,
    /// Every stored block of the range decoded (item 503: only such a read is kept across evaluations).
    whole: bool,
}

/// The stress-tool seconds of the `n` UTC hours from `first`, one entry per hour, from one read of the process rows;
/// with `want`, also the commit holders of the wanted seconds of each hour ([`HourHolders`], DEC-206).
///
/// ADVICE-PARTS (BC-1110): the stress-tool test runs once per stored instance, not once per row: testing each row's
/// image (a lowered copy per test) and copying every row into a [`ProcSecond`] took most of the cross scan (about
/// 4.6 s of 5.8 s on the 14-day measure store, docs/dev/overhead.md §8). The result is that of [`holder`] over
/// [`crate::recompute::proc_seconds`] (test `stress_hours_match_the_holder_of_each_second`). The holders follow the
/// same rule: each instance's image is sanitised and lowered once, into an index, and each wanted second sums its
/// rows per index in one reused list, so a second allocates nothing.
///
/// Item 503: only the analysed group's rows count, and only their instances are read, so that the result of a range
/// depends on that group's stored rows alone (the instances of another group's rows took part in the order of the
/// image indices, which breaks ties between holders of equal bytes) and the Advice worker can keep it while the
/// group's stored blocks are unchanged (`advice_memo`).
///
/// L3 (BC-977): a block of the analysed group that does not decode, stored or moved to quarantine (item 513),
/// leaves the hours of the range unknown: the read fails, naming the block, so that D4, H1-01 and the cross scan
/// count them as hours whose process rows did not read and say so in the Inputs paragraph. Before, its hours read as
/// having process rows and no stress tool, so a stress-test second could become a daily commit peak. Another group's
/// block that does not decode changes nothing.
fn stress_hours(
    view: &StoreView,
    first: i64,
    n: i64,
    want: Option<&SecondSet>,
) -> Result<ProcHours, String> {
    let from = Timestamp::from_micros(first.saturating_mul(HOUR_US));
    let to = Timestamp::from_micros(first.saturating_add(n).saturating_mul(HOUR_US));
    let procs = view.read_procs(from, to).map_err(ctx("process rows"))?;
    let whole = procs.corrupt.is_empty();
    if let Some(cause) = undecodable_block(view, &procs, from, to)? {
        return Err(cause);
    }
    let ids = procs
        .ticks
        .iter()
        .filter(|(g, _)| *g == crate::analytics::ANALYSED_GROUP)
        .flat_map(|(_, t)| t.rows.iter().map(|r| r.instance));
    let known = view.instances(ids).map_err(ctx("process instances"))?;
    // The instances of a stress tool, with a valid PID as `proc_seconds` keeps them.
    let tools: HashMap<i64, &str> = known
        .iter()
        .filter(|(_, i)| u64::try_from(i.pid).is_ok())
        .filter(|(_, i)| perfy_analyze::workload::is_stress_tool(&i.image))
        .map(|(id, i)| (*id, i.image.as_str()))
        .collect();
    let mut out: Vec<HourRows> = (0..n).map(|_| HourRows::new()).collect();
    let n_hours = usize::try_from(n).unwrap_or(0);
    // Per hour, the summed share of each image index.
    let mut sums: Vec<HashMap<usize, f64>> = (0..n_hours).map(|_| HashMap::new()).collect();
    let mut seconds: Vec<u64> = vec![0; n_hours];
    let want = want.filter(|w| !w.is_empty());
    if tools.is_empty() && want.is_none() {
        return Ok(ProcHours {
            hours: out,
            holders: (0..n).map(|_| HourHolders::default()).collect(),
            whole,
        });
    }
    // DEC-206, BC-1110: each image once (sanitised, at most 64 bytes, then lowered as the key), each instance with a
    // valid, non-zero PID mapped to its image's index.
    let mut names: Vec<(String, String)> = Vec::new();
    let mut image_of: HashMap<i64, usize> = HashMap::new();
    if want.is_some() {
        let mut index: HashMap<String, usize> = HashMap::new();
        for (id, i) in known
            .iter()
            .filter(|(_, i)| u64::try_from(i.pid).is_ok_and(|p| p != 0))
        {
            let shown = perfy_model::sanitize::text(&i.image, 64);
            let key = shown.to_lowercase();
            let k = *index.entry(key.clone()).or_insert_with(|| {
                names.push((key, shown));
                names.len().saturating_sub(1)
            });
            image_of.insert(*id, k);
        }
    }
    let mut second_rows: Vec<(usize, u64)> = Vec::new();
    for (g, t) in &procs.ticks {
        if *g != crate::analytics::ANALYSED_GROUP {
            continue;
        }
        let best = t
            .rows
            .iter()
            .filter_map(|r| {
                tools
                    .get(&r.instance)
                    .map(|image| (r.private_bytes, *image))
            })
            .max_by_key(|(bytes, _)| *bytes);
        let tick = t.tick.micros();
        let second = tick.div_euclid(1_000_000);
        let k = usize::try_from(tick.div_euclid(HOUR_US).saturating_sub(first)).ok();
        if let (Some(hour), Some((bytes, image))) = (k.and_then(|k| out.get_mut(k)), best) {
            hour.insert(
                second,
                CommitHolder {
                    image: perfy_model::sanitize::text(image, 64),
                    bytes: u64::try_from(bytes).unwrap_or(0).saturating_mul(MIB),
                },
            );
        }
        // DEC-206: a wanted second without a stress tool gives its top holders (D4 leaves the stress seconds out).
        if best.is_some() || !want.is_some_and(|w| w.contains(second)) {
            continue;
        }
        let (Some(sum), Some(count)) = (
            k.and_then(|k| sums.get_mut(k)),
            k.and_then(|k| seconds.get_mut(k)),
        ) else {
            continue;
        };
        second_rows.clear();
        let mut total = u64::try_from(t.other.private_bytes).unwrap_or(0);
        for r in &t.rows {
            let bytes = u64::try_from(r.private_bytes).unwrap_or(0);
            total = total.saturating_add(bytes);
            if let Some(i) = image_of.get(&r.instance) {
                second_rows.push((*i, bytes));
            }
        }
        if total == 0 {
            continue;
        }
        // The processes of one image summed: sorted by index, then merged in place.
        second_rows.sort_unstable_by_key(|(i, _)| *i);
        let mut merged = 0usize;
        for j in 0..second_rows.len() {
            let Some(&(i, b)) = second_rows.get(j) else {
                break;
            };
            match merged.checked_sub(1).and_then(|m| second_rows.get_mut(m)) {
                Some(last) if last.0 == i => last.1 = last.1.saturating_add(b),
                _ => {
                    if let Some(slot) = second_rows.get_mut(merged) {
                        *slot = (i, b);
                    }
                    merged = merged.saturating_add(1);
                }
            }
        }
        second_rows.truncate(merged);
        second_rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        *count = count.saturating_add(1);
        for &(i, bytes) in second_rows.iter().take(HOLDERS_PER_SECOND) {
            *sum.entry(i).or_insert(0.0) += bytes as f64 / total as f64;
        }
    }
    let holders = sums
        .into_iter()
        .zip(seconds)
        .map(|(sum, seconds)| {
            let mut h = HourHolders {
                seconds,
                images: sum
                    .into_iter()
                    .filter_map(|(i, w)| names.get(i).map(|(k, n)| (k.clone(), (n.clone(), w))))
                    .collect(),
            };
            h.cap();
            h
        })
        .collect();
    Ok(ProcHours {
        hours: out,
        holders,
        whole,
    })
}

/// Hours of process rows read at once by [`StressHours`]: the 4 h block of a 1 Hz group, which one read decodes whole
/// anyway (about 140 ms per block at opt-level 0).
pub(crate) const STRESS_BLOCK_HOURS: i64 = 4;

/// Process-row block reads of one Advice evaluation, at most (BOUND-FOLLOW, next step 45) [P]: the three readers of
/// [`StressHours`] share it, so an evaluation decodes at most 48 four-hour blocks (about 140 ms each at opt-level 0)
/// whatever hours they ask for; each reader's own bound of 48 hours allowed up to 144 on disjoint hours. N4-COL-01:
/// the readers without a fallback read first, D4 (its 7 days span at most 43 blocks, so it always has its reads),
/// then H1-01's memory need; H1-04's cross scan, which takes the hours it cannot read from the rollups, reads last.
/// N4-DSR-F-01 (BC-2730): the scan reads its hours in rank order, and the cross items do not conclude from the seconds
/// of the hours it could not read (`workload_rules::CrossDay::unchecked`).
pub const STRESS_BLOCKS_MAX: usize = 48;

/// The stress-tool seconds of the UTC hours read during one Advice evaluation, shared by its readers (D4's
/// [`StressSeconds`], H1-01's stress minutes, H1-04's scan; BOUND, BC-975): an hour is read once, with the other hours
/// of its 4 h block, and the evaluation reads at most its budget of blocks ([`STRESS_BLOCKS_MAX`], failed reads
/// included): an hour asked for after that is not checked, and each reader keeps its own bound of hours too. An
/// interrupted read is not kept.
///
/// Item 503: with the Advice worker's memo ([`StressHours::with_memo`], [`crate::advice_memo`]), a sealed block
/// whose results the memo kept for the same stored rows and wanted seconds is taken from it instead of being read;
/// it counts as a block read, so the evaluation is that of one without the memo.
pub(crate) struct StressHours {
    hours: std::cell::RefCell<HashMap<i64, Result<std::rc::Rc<HourRows>, String>>>,
    /// Block reads made, failed ones and those the memo answered included.
    blocks: std::cell::Cell<usize>,
    /// The hours asked for after the budget was spent.
    refused: std::cell::RefCell<std::collections::BTreeSet<i64>>,
    budget: usize,
    /// DEC-206: D4's high-commit seconds, whose holders each block read keeps, and those holders per hour read.
    want: std::cell::RefCell<Option<std::rc::Rc<SecondSet>>>,
    holders: std::cell::RefCell<HashMap<i64, HourHolders>>,
    /// Item 503: the Advice worker's memo of sealed blocks (`None`: every block is read).
    memo: Option<std::sync::Arc<crate::advice_memo::StressMemo>>,
    /// The analysed group's sealed-until mark in the evaluation's snapshot (µs), read once for the memo.
    sealed: std::cell::OnceCell<Option<i64>>,
    /// Blocks read from the store (not from the memo, not failed by the fault battery).
    #[cfg(test)]
    decoded: std::cell::Cell<usize>,
    /// The fault battery: the read of the block that holds this hour fails.
    #[cfg(test)]
    failing: Option<i64>,
    /// The fault battery: this interrupt is raised just before the read of the block that holds the hour.
    #[cfg(test)]
    interrupting: Option<(i64, std::sync::Arc<perfy_store::interrupt::Interrupt>)>,
    /// The fault battery: this interrupt is raised after the whole read of the block that holds the hour, before the
    /// memo would keep it.
    #[cfg(test)]
    interrupting_after: Option<(i64, std::sync::Arc<perfy_store::interrupt::Interrupt>)>,
}

/// The fault battery: whether the block from the UTC hour `first` holds the hour `h`.
#[cfg(test)]
fn holds(h: i64, first: i64) -> bool {
    h.div_euclid(STRESS_BLOCK_HOURS) == first.div_euclid(STRESS_BLOCK_HOURS)
}

impl Holders for StressHours {
    fn want(&self, seconds: SecondSet) {
        *self.want.borrow_mut() = Some(std::rc::Rc::new(seconds));
    }

    fn of_hour(&self, hour: i64) -> Option<HourHolders> {
        self.holders.borrow().get(&hour).cloned()
    }
}

impl Default for StressHours {
    fn default() -> Self {
        StressHours::with_budget(STRESS_BLOCKS_MAX)
    }
}

impl StressHours {
    /// A cache that reads at most `budget` blocks.
    pub(crate) fn with_budget(budget: usize) -> StressHours {
        StressHours {
            hours: std::cell::RefCell::default(),
            blocks: std::cell::Cell::new(0),
            refused: std::cell::RefCell::default(),
            budget,
            want: std::cell::RefCell::default(),
            holders: std::cell::RefCell::default(),
            memo: None,
            sealed: std::cell::OnceCell::new(),
            #[cfg(test)]
            decoded: std::cell::Cell::new(0),
            #[cfg(test)]
            failing: None,
            #[cfg(test)]
            interrupting: None,
            #[cfg(test)]
            interrupting_after: None,
        }
    }

    /// The cache of one evaluation of the Advice worker: [`STRESS_BLOCKS_MAX`] block reads, sealed blocks taken from
    /// `memo` when it kept them, and the sealed blocks read whole kept in it (item 503).
    pub(crate) fn with_memo(memo: std::sync::Arc<crate::advice_memo::StressMemo>) -> StressHours {
        StressHours {
            memo: Some(memo),
            ..StressHours::default()
        }
    }

    /// Block reads made so far, failed ones and those the memo answered included.
    pub(crate) fn blocks(&self) -> usize {
        self.blocks.get()
    }

    /// Blocks read from the store so far (item 503: the others came from the memo or failed by the fault battery).
    #[cfg(test)]
    pub(crate) fn decoded(&self) -> usize {
        self.decoded.get()
    }

    /// Hours asked for after the budget was spent: not checked.
    pub(crate) fn refused(&self) -> usize {
        self.refused.borrow().len()
    }

    /// The stress-tool seconds of the UTC hour `hour` (µs / [`HOUR_US`]), or the error its read gave; `Ok(None)` for
    /// an hour of a block not read yet once the budget is spent: not checked, nothing read.
    pub(crate) fn get(
        &self,
        view: &StoreView,
        hour: i64,
    ) -> Result<Option<std::rc::Rc<HourRows>>, String> {
        if let Some(r) = self.hours.borrow().get(&hour) {
            return r.clone().map(Some);
        }
        if self.blocks.get() >= self.budget {
            self.refused.borrow_mut().insert(hour);
            return Ok(None);
        }
        self.blocks.set(self.blocks.get().saturating_add(1));
        let first = hour
            .div_euclid(STRESS_BLOCK_HOURS)
            .saturating_mul(STRESS_BLOCK_HOURS);
        let want = self.want.borrow().clone();
        let read = self.block(view, first, want.as_deref());
        if let Err(e) = &read
            && perfy_store::interrupt::interrupted()
        {
            return Err(e.clone());
        }
        let mut hours = self.hours.borrow_mut();
        match read {
            Ok((v, held)) => {
                for (h, rows) in (first..).zip(v) {
                    hours.entry(h).or_insert_with(|| Ok(std::rc::Rc::new(rows)));
                }
                let mut holders = self.holders.borrow_mut();
                for (h, kept) in (first..).zip(held) {
                    holders.entry(h).or_insert(kept);
                }
            }
            Err(e) => {
                for h in first..first.saturating_add(STRESS_BLOCK_HOURS) {
                    hours.entry(h).or_insert_with(|| Err(e.clone()));
                }
            }
        }
        hours
            .get(&hour)
            .cloned()
            .unwrap_or_else(|| Ok(std::rc::Rc::default()))
            .map(Some)
    }

    /// The per-hour results of the 4 h block from the UTC hour `first`: those the memo kept for the same stored rows
    /// and wanted seconds, else a read of the store, which the memo keeps when the block is sealed and the read whole
    /// and not interrupted (item 503).
    fn block(
        &self,
        view: &StoreView,
        first: i64,
        want: Option<&SecondSet>,
    ) -> Result<(Vec<HourRows>, Vec<HourHolders>), String> {
        #[cfg(test)]
        {
            if self.failing.is_some_and(|h| holds(h, first)) {
                return Err("process rows: injected fault".to_owned());
            }
            if let Some((_, interrupt)) =
                self.interrupting.as_ref().filter(|(h, _)| holds(*h, first))
            {
                interrupt.interrupt();
            }
        }
        let memo = self
            .memo
            .as_ref()
            .and_then(|memo| Some((memo, self.key(view, first, want)?)));
        if let Some((memo, key)) = &memo
            && let Some(kept) = memo.get(first, key)
        {
            return Ok(kept);
        }
        #[cfg(test)]
        self.decoded.set(self.decoded.get().saturating_add(1));
        let read = stress_hours(view, first, STRESS_BLOCK_HOURS, want)?;
        #[cfg(test)]
        if let Some((_, interrupt)) = self
            .interrupting_after
            .as_ref()
            .filter(|(h, _)| holds(*h, first))
        {
            interrupt.interrupt();
        }
        // A read is kept only when every stored block of its range decoded. An interrupt that arrives after a whole
        // read (the deadline passed or the service stops, between two statements) ends the evaluation: its read is
        // complete, but nothing more is kept, so that the interrupted evaluation spends no time on it.
        if let Some((memo, key)) = memo
            && read.whole
            && !perfy_store::interrupt::interrupted()
        {
            memo.keep(first, key, &read.hours, &read.holders);
        }
        Ok((read.hours, read.holders))
    }

    /// What the memo keeps the block from the UTC hour `first` for: the analysed group's stored blocks of its range,
    /// by identity, and its wanted seconds. `None` (read, not kept) when the block's hours do not all lie before the
    /// group's sealed-until mark in this snapshot (the open block or the stage rows may still hold some of its rows),
    /// or when the identities did not read.
    fn key(
        &self,
        view: &StoreView,
        first: i64,
        want: Option<&SecondSet>,
    ) -> Option<crate::advice_memo::BlockKey> {
        let from = first.checked_mul(HOUR_US)?;
        let to = first
            .checked_add(STRESS_BLOCK_HOURS)?
            .checked_mul(HOUR_US)?;
        let sealed = *self.sealed.get_or_init(|| {
            view.sealed_until(crate::analytics::ANALYSED_GROUP)
                .ok()
                .flatten()
                .map(Timestamp::micros)
        });
        if !sealed.is_some_and(|s| to <= s) {
            return None;
        }
        let rows = view
            .proc_blocks(
                crate::analytics::ANALYSED_GROUP,
                Timestamp::from_micros(from),
                Timestamp::from_micros(to),
            )
            .ok()?;
        let seconds = u64::try_from(STRESS_BLOCK_HOURS.checked_mul(3600)?).ok()?;
        let start = first.checked_mul(3600)?;
        let wanted = want.map_or_else(Vec::new, |w| w.members_in(start, seconds));
        Some(crate::advice_memo::BlockKey { rows, wanted })
    }

    /// The same cache with a budget of `budget` block reads.
    #[cfg(test)]
    pub(crate) fn with_budget_of(mut self, budget: usize) -> StressHours {
        self.budget = budget;
        self
    }

    /// The fault battery: makes the read of the block that holds `hour` fail.
    #[cfg(test)]
    pub(crate) fn failing_at(mut self, hour: i64) -> StressHours {
        self.failing = Some(hour);
        self
    }

    /// The fault battery: raises `interrupt` just before the read of the block that holds `hour` (the evaluation runs
    /// inside its scope, `perfy_store::interrupt::scope`), so that the read is interrupted.
    #[cfg(test)]
    pub(crate) fn interrupting_at(
        mut self,
        hour: i64,
        interrupt: std::sync::Arc<perfy_store::interrupt::Interrupt>,
    ) -> StressHours {
        self.interrupting = Some((hour, interrupt));
        self
    }

    /// The fault battery: raises `interrupt` after the whole read of the block that holds `hour`, before the memo
    /// would keep it (the evaluation runs inside its scope): the read stands, nothing is kept.
    #[cfg(test)]
    pub(crate) fn interrupting_after_read_at(
        mut self,
        hour: i64,
        interrupt: std::sync::Arc<perfy_store::interrupt::Interrupt>,
    ) -> StressHours {
        self.interrupting_after = Some((hour, interrupt));
        self
    }
}

/// The Inputs line of the evaluation's bound of process-row block reads ([`STRESS_BLOCKS_MAX`]), when it left hours
/// not checked; empty otherwise.
pub(crate) fn stress_bound_line(hours: &StressHours) -> String {
    let refused = hours.refused();
    if refused == 0 {
        return String::new();
    }
    format!(
        "  stress tools: process rows of {} four-hour blocks read, the bound of one evaluation; {refused} {} not \
         checked\n",
        hours.blocks(),
        if refused == 1 { "hour" } else { "hours" }
    )
}

/// The stress-tool seconds of the window, read one hour at a time through `load` ([`stress_hour`]) and only for the
/// hours a decision needs (a day's peak candidate first, then a high second), at most [`STRESS_HOURS_MAX`] hours: a
/// week of rows is never held at once. `load` gives `None` for an hour it may not read (the evaluation's bound of
/// block reads, [`StressHours`]): that hour is not checked and not kept.
struct StressSeconds<F: FnMut(i64) -> Result<Option<HourRows>, String>> {
    load: F,
    /// Per UTC hour: its stress-tool seconds, or the error its read gave (kept, L3).
    hours: HashMap<i64, Result<HourRows, String>>,
}

impl<F: FnMut(i64) -> Result<Option<HourRows>, String>> StressSeconds<F> {
    fn new(load: F) -> Self {
        Self {
            load,
            hours: HashMap::new(),
        }
    }

    /// Hours of process rows loaded, read or not.
    fn hours_read(&self) -> usize {
        self.hours.len()
    }

    /// The first read error, if any hour did not read.
    fn error(&self) -> Option<&str> {
        let mut errors: Vec<(&i64, &String)> = self
            .hours
            .iter()
            .filter_map(|(h, r)| r.as_ref().err().map(|e| (h, e)))
            .collect();
        errors.sort();
        errors.first().map(|(_, e)| e.as_str())
    }

    /// The stress tool running in the second `t` (µs), if any; `NotChecked` once [`STRESS_HOURS_MAX`] other hours
    /// are loaded, `Unreadable` when the hour's rows did not read. The process rows are an optional input of D4,
    /// never a reason to lose the advice; an interrupted read ends it (`Err`).
    fn at(&mut self, t: i64) -> Result<Stress<'_>, String> {
        let hour = t.div_euclid(HOUR_US);
        if !self.hours.contains_key(&hour) {
            if self.hours.len() >= STRESS_HOURS_MAX {
                return Ok(Stress::NotChecked);
            }
            let read = (self.load)(hour);
            if let Err(e) = &read
                && perfy_store::interrupt::interrupted()
            {
                return Err(e.clone());
            }
            match read {
                // The evaluation's bound of block reads: not read, not kept.
                Ok(None) => return Ok(Stress::NotChecked),
                Ok(Some(rows)) => self.hours.insert(hour, Ok(rows)),
                Err(e) => self.hours.insert(hour, Err(e)),
            };
        }
        Ok(match self.hours.get(&hour) {
            Some(Ok(rows)) => match rows.get(&t.div_euclid(1_000_000)) {
                Some(tool) => Stress::Tool(tool),
                None => Stress::None,
            },
            Some(Err(_)) => Stress::Unreadable,
            None => Stress::NotChecked,
        })
    }
}

/// D4's memory summary and what its stress-tool check covered.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct MemoryRead {
    summary: Option<MemorySummary>,
    /// Hours of process rows read for the stress-tool check.
    stress_hours: usize,
    /// High-commit seconds and peak candidates whose process rows were not read ([`STRESS_HOURS_MAX`]).
    not_checked: u64,
    /// High-commit seconds and peak candidates in hours whose process rows did not read (L3), and the first error.
    unreadable: u64,
    read_error: Option<String>,
    /// I3: the read error of `label.workload` (an optional input of D4's cause).
    labels_error: Option<String>,
    /// Item 575 (BC-3494): the UTC days whose high seconds' labels were left out, because a block of `label.workload`
    /// that holds one of them is unknown (it does not decode, or was moved to quarantine), and the cause of the first.
    /// The other days' labels count; the Inputs paragraph names the days and the block.
    labels_days_left_out: usize,
    labels_left_out_cause: Option<String>,
    /// Item 530 (BC-977): the memory series whose samples of the window did not all read (a stored block that does not
    /// decode): `mem.commit`, `mem.commit.limit`, `mem.available` and `mem.pagefile.usage` for any such block, and
    /// `mem.total` for one after the newest reading of the RAM read. Their samples are left out; the Inputs line names
    /// them and D4 states no absence from them (`Telemetry::not_read`).
    not_read: NotReadSeries,
}

/// The process with the most private bytes of one stored second, among the stress tools only when `stress`.
fn holder(second: &ProcSecond, stress: bool) -> Option<CommitHolder> {
    second
        .rows
        .iter()
        .filter(|r| !stress || perfy_analyze::workload::is_stress_tool(&r.image))
        .max_by_key(|r| r.private_bytes)
        .map(|r| CommitHolder {
            image: perfy_model::sanitize::text(&r.image, 64),
            bytes: u64::try_from(r.private_bytes)
                .unwrap_or(0)
                .saturating_mul(MIB),
        })
}

/// The process with the most private bytes in the second `t` (µs), when the store has process rows for it.
fn holder_at(view: &StoreView, t: i64) -> Option<CommitHolder> {
    let from = Timestamp::from_micros(t.div_euclid(1_000_000).saturating_mul(1_000_000));
    let to = Timestamp::from_micros(from.micros().saturating_add(1_000_000));
    let rows = crate::recompute::proc_seconds(view, from, to).ok()?;
    holder(rows.values().next()?, false)
}

/// Keeps the stress-tool second with the highest commit.
fn note_stress(best: &mut Option<(f64, CommitHolder)>, commit: f64, tool: &CommitHolder) {
    if best.as_ref().is_none_or(|b| commit > b.0) {
        *best = Some((commit, tool.clone()));
    }
}

/// GAME seconds whose stored flags are read for the X3D placement: the most recent ones, at most 20 h (M3, BC-975:
/// a heavy gamer's 200 sessions were tens of millions of points, past the 5 s query time-out).
pub const X3D_GAME_SECONDS_MAX: i64 = 20 * 3600;
/// Seconds per read slice: a slice is counted in fixed arrays of one slot per second.
pub(crate) const SLICE_SECONDS: usize = 3600;

/// The slices `[from, to)` (µs, at most one hour each) of the most recent `sessions`, newest first, holding at most
/// `max_seconds` seconds in all.
pub(crate) fn recent_slices(sessions: &[&SessionSummary], max_seconds: i64) -> Vec<(i64, i64)> {
    let mut wanted: Vec<&SessionSummary> = sessions.to_vec();
    wanted.sort_by_key(|s| std::cmp::Reverse(s.start));
    let mut left = max_seconds.saturating_mul(1_000_000);
    let mut out = Vec::new();
    for s in wanted {
        if left <= 0 {
            break;
        }
        let end = s.end.micros();
        let start = s.start.micros().max(end.saturating_sub(left));
        if end <= start {
            continue;
        }
        left = left.saturating_sub(end.saturating_sub(start));
        let mut a = start;
        while a < end {
            let b = a.saturating_add(HOUR_US).min(end);
            out.push((a, b));
            a = b;
        }
    }
    out
}

/// The slot of the tick `t` (µs) in a slice starting at `from`: its second, when inside the slice.
pub(crate) fn slot(t: i64, from: i64) -> Option<usize> {
    usize::try_from(t.saturating_sub(from).div_euclid(1_000_000))
        .ok()
        .filter(|s| *s < SLICE_SECONDS)
}

/// Ends the read when the caller gave up (the query time-out interrupts the job, BC-975).
pub(crate) fn checkpoint() -> Result<(), String> {
    perfy_store::interrupt::check().map_err(ctx("interrupted"))
}

#[cfg(test)]
thread_local! {
    /// The fault battery (review 558-tests-1): the optional reads named here fail with an injected read error, on this
    /// thread ([`injected`]).
    pub(crate) static FAILING_READS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The fault battery's error for the read named `name`, when [`FAILING_READS`] names it.
#[cfg(test)]
fn injected_error(name: &str) -> Option<String> {
    FAILING_READS
        .with_borrow(|f| f.contains(&name))
        .then(|| format!("{name}: injected read error"))
}

/// No fault battery outside the tests.
#[cfg(not(test))]
fn injected_error(_: &str) -> Option<String> {
    None
}

/// `read`, or in the tests the fault battery's read error for the optional read named `name` (review 558-tests-1: the
/// evaluation's handling of each optional read that fails whole is tested through `evaluate`).
pub(crate) fn injected<T>(name: &str, read: Result<T, String>) -> Result<T, String> {
    match injected_error(name) {
        Some(e) => Err(e),
        None => read,
    }
}

/// An optional input: its read error is kept for the Inputs paragraph instead of reading as "no data", except an
/// interrupted read, which ends the evaluation.
pub(crate) fn optional<T>(read: Result<T, String>) -> Result<Result<T, String>, String> {
    match read {
        Err(e) if perfy_store::interrupt::interrupted() => Err(e),
        other => Ok(other),
    }
}

/// What the inventory says about the PC, for the Inputs lines that exist only for some PCs (BC-3238). Without an
/// inventory the PC is unknown and nothing applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InputsApply {
    /// An AMD processor: its SoC voltage is an input.
    amd: bool,
    /// A CCD with V-Cache (`vcache_of`, the rule X3D-PLACEMENT uses): the parked flags of the other CCD and the
    /// Windows game list of the misplaced games are inputs.
    vcache: bool,
}

impl InputsApply {
    fn of(inventory: Option<&perfy_model::inventory::Snapshot>) -> InputsApply {
        let Some(snapshot) = inventory else {
            return InputsApply {
                amd: false,
                vcache: false,
            };
        };
        let facts = MachineFacts::from_items(snapshot.items());
        InputsApply {
            amd: facts.cpu().vendor == Some(perfy_analyze::advice::cpus::CpuVendor::Amd),
            vcache: vcache_of(&facts).1.is_some(),
        }
    }
}

/// The inventory's core groups in key order and the index of the one with the V-Cache, by the classifier's rule
/// (`perfy_analyze::inventory::vcache_group`: a part with two core types has none). The one rule for the Inputs lines
/// and for X3D-PLACEMENT (BC-3244: two rules for the V-Cache CCD).
fn vcache_of(facts: &MachineFacts) -> (Vec<EntityKey>, Option<usize>) {
    let mut ccds: Vec<EntityKey> = facts.ccd_l3.iter().map(|(e, _)| e.clone()).collect();
    ccds.sort();
    let kinds: Vec<Option<perfy_analyze::inventory::GroupKind>> = ccds
        .iter()
        .map(|e| facts.ccd_groups.get(e).and_then(|g| g.0))
        .collect();
    let vcache = perfy_analyze::inventory::vcache_group(&facts.l3_of(&ccds), &kinds);
    (ccds, vcache)
}

/// X3D-PLACEMENT: the share of GAME seconds with the CCD without V-Cache parked, from the stored `cpu.parked` flags
/// of its logical processors over the most recent [`X3D_GAME_SECONDS_MAX`] GAME seconds, read one hour at a time.
/// The V-Cache CCD is the one the classifier finds (`vcache_of`: the strictly largest L3 fact of the inventory among
/// core groups that are CCDs); `None` without one, with more than one other CCD, or without parked
/// series. A second counts when every logical processor of that CCD has a flag; it is parked when each flag is.
fn x3d_placement(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&perfy_model::inventory::Snapshot>,
    sessions: &[SessionSummary],
) -> Result<Option<X3dPlacement>, String> {
    x3d_placement_with(
        view,
        entries,
        (inventory, sessions),
        &mut SeriesReads::last_read(),
    )
}

/// [`x3d_placement`] reading its series through `reads` (item 504: a compacted day is decoded once for its one-hour
/// slices; the tests compare it with `SeriesReads::reference`).
pub(crate) fn x3d_placement_with(
    view: &StoreView,
    entries: &[SeriesEntry],
    (inventory, sessions): (Option<&perfy_model::inventory::Snapshot>, &[SessionSummary]),
    reads: &mut SeriesReads,
) -> Result<Option<X3dPlacement>, String> {
    let facts = inventory
        .map(|s| MachineFacts::from_items(s.items()))
        .unwrap_or_default();
    let (ccds, Some(v)) = vcache_of(&facts) else {
        return Ok(None);
    };
    let others: Vec<&EntityKey> = ccds
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != v)
        .map(|(_, e)| e)
        .collect();
    let [other] = others.as_slice() else {
        return Ok(None);
    };
    let prefix = format!("{}/", other.as_str());
    let lps: Vec<&SeriesEntry> = entries
        .iter()
        .filter(|e| e.metric == "cpu.parked" && e.entity.starts_with(&prefix))
        .collect();
    if lps.is_empty() {
        return Ok(None);
    }
    let name = other
        .as_str()
        .rsplit('/')
        .next()
        .and_then(|c| c.strip_prefix("ccd"))
        .map_or_else(|| "the other CCD".to_owned(), |n| format!("CCD{n}"));
    let games: Vec<&SessionSummary> = sessions
        .iter()
        .filter(|s| s.workload == Workload::Game)
        .collect();
    let (mut seconds, mut parked_seconds) = (0u64, 0u64);
    for (from, to) in recent_slices(&games, X3D_GAME_SECONDS_MAX) {
        checkpoint()?;
        // Per second of the slice: flags seen and flags parked.
        let mut seen = [0u16; SLICE_SECONDS];
        let mut parked = [0u16; SLICE_SECONDS];
        for e in &lps {
            let read = reads
                .read(
                    view,
                    e.id,
                    Timestamp::from_micros(from),
                    Timestamp::from_micros(to),
                )
                .map_err(ctx("read"))?;
            for p in &read.points {
                let (Some(v), Some(i)) = (p.usable(), slot(p.ts.micros(), from)) else {
                    continue;
                };
                if let Some(n) = seen.get_mut(i) {
                    *n = n.saturating_add(1);
                }
                if v >= 0.5
                    && let Some(n) = parked.get_mut(i)
                {
                    *n = n.saturating_add(1);
                }
            }
        }
        for (s, p) in seen.iter().zip(&parked) {
            if usize::from(*s) == lps.len() {
                seconds = seconds.saturating_add(1);
                if p == s {
                    parked_seconds = parked_seconds.saturating_add(1);
                }
            }
        }
    }
    Ok(Some(X3dPlacement {
        other_ccd: name,
        seconds,
        parked_seconds,
    }))
}

/// The GAME sessions with `x3d_misplaced` seconds: those a stored episode tagged `x3d_misplaced` overlaps.
fn misplaced_games<'a>(
    sessions: &'a [SessionSummary],
    episodes: &[EpisodeSummary],
) -> Vec<&'a SessionSummary> {
    sessions
        .iter()
        .filter(|s| s.workload == Workload::Game)
        .filter(|s| {
            episodes
                .iter()
                .any(|e| e.tags.contains(Tag::X3dMisplaced) && e.start < s.end && e.end > s.start)
        })
        .collect()
}

/// The seconds of the slice `[from, to)` (µs) whose stored foreground process is `image` (case-insensitive), one
/// slot per second; the inner `Err` names a block of the analysed group in the slice that does not decode, stored or
/// moved to quarantine (item 513, [`undecodable_block`]): the slice's foreground is unknown (L3, BC-977: its seconds
/// read as "not the foreground" before). Item 575 (BC-3494): [`game_listed`] leaves that slice out and names the block;
/// before, the block failed the read and the whole list was left out, for every misplaced game, until the block was
/// older than the slices read.
fn foreground_is(
    view: &StoreView,
    from: i64,
    to: i64,
    image: &str,
) -> Result<Result<[bool; SLICE_SECONDS], String>, String> {
    let (start, end) = (Timestamp::from_micros(from), Timestamp::from_micros(to));
    let procs = view.read_procs(start, end).map_err(ctx("process rows"))?;
    if let Some(cause) = undecodable_block(view, &procs, start, end)? {
        return Ok(Err(cause));
    }
    let analysed = || {
        procs
            .ticks
            .iter()
            .filter(|(g, _)| *g == crate::analytics::ANALYSED_GROUP)
    };
    let ids: std::collections::BTreeSet<i64> =
        analysed().filter_map(|(_, t)| t.foreground).collect();
    let known = view.instances(ids).map_err(ctx("process instances"))?;
    let mut out = [false; SLICE_SECONDS];
    for (_, t) in analysed() {
        let main = t
            .foreground
            .and_then(|f| known.get(&f))
            .is_some_and(|i| i.image.eq_ignore_ascii_case(image));
        if main && let Some(slot) = slot(t.tick.micros(), from).and_then(|i| out.get_mut(i)) {
            *slot = true;
        }
    }
    Ok(Ok(out))
}

/// X3D-PLACEMENT (M2, BC-976): per misplaced game (the game of the GAME sessions with `x3d_misplaced` seconds,
/// [`SessionSummary::game_image`]), the seconds at which Windows listed it as a game (`session.game_listed` 1) and
/// did not (0), counting only the seconds in which that game was the stored foreground process, over the most recent
/// [`X3D_GAME_SECONDS_MAX`] seconds of those sessions; `None` without the series. Seconds without a value (the
/// agent did not know) are not counted, and a game without a counted second is left out. Item 514 (BC-977): the
/// seconds of the game in the foreground in a block of `session.game_listed` that does not decode are not counted
/// either, and are counted apart ([`GameList::not_read`], named in the Inputs paragraph); before, nothing said that
/// they had a value nobody could read. Item 575 (BC-3494): so are the seconds of a slice whose process block does not
/// decode, stored or moved to quarantine (item 513, [`foreground_is`]: whether the game had the foreground is
/// unknown); the other slices count. Before, such a block failed the read and left the whole list out, for every
/// misplaced game, until it was older than the slices read.
fn game_listed(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
    episodes: &[EpisodeSummary],
) -> Result<Option<GameList>, String> {
    game_listed_with(
        view,
        entries,
        (sessions, episodes),
        &mut SeriesReads::last_read(),
    )
}

/// What [`game_listed`] found: per misplaced game its listed and not-listed seconds, and the seconds of the games in
/// the foreground whose list flag did not read (item 514) or whose foreground did not read (item 575).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct GameList {
    pub games: Vec<GameListedSeconds>,
    pub not_read: UnreadSeconds,
}

/// [`game_listed`] reading `session.game_listed` through `reads` (item 504: a compacted day is decoded once for its
/// one-hour slices; the tests compare it with `SeriesReads::reference`).
pub(crate) fn game_listed_with(
    view: &StoreView,
    entries: &[SeriesEntry],
    (sessions, episodes): (&[SessionSummary], &[EpisodeSummary]),
    reads: &mut SeriesReads,
) -> Result<Option<GameList>, String> {
    let Some(e) = find(entries, "session.game_listed", EntityKey::system().as_str()) else {
        return Ok(None);
    };
    let mut games = misplaced_games(sessions, episodes);
    games.sort_by_key(|s| std::cmp::Reverse(s.start));
    let mut left = X3D_GAME_SECONDS_MAX;
    let mut out: Vec<GameListedSeconds> = Vec::new();
    let mut not_read = UnreadSeconds::default();
    let mut unknown = UnreadSlots::new(SLICE_SECONDS);
    for s in games {
        if left <= 0 {
            break;
        }
        let Some(image) = s.game_image() else {
            continue;
        };
        let slices = recent_slices(&[s], left);
        let covered: i64 = slices.iter().map(|(a, b)| b.saturating_sub(*a)).sum();
        left = left.saturating_sub(covered.div_euclid(1_000_000));
        let mut g = GameListedSeconds {
            image: perfy_model::sanitize::text(image, 64),
            ..GameListedSeconds::default()
        };
        for (from, to) in slices {
            checkpoint()?;
            let main = match foreground_is(view, from, to, image)? {
                Ok(main) => main,
                // Item 575 (BC-3494): the slice's foreground is unknown: its seconds are left out and counted apart
                // with the block's cause, and the other slices count.
                Err(cause) => {
                    let seconds = to.saturating_sub(from).div_euclid(1_000_000);
                    not_read.add(u64::try_from(seconds).unwrap_or(0), Some(&cause));
                    continue;
                }
            };
            let range = (Timestamp::from_micros(from), Timestamp::from_micros(to));
            let (values, unread) = values_with(reads, view, e, range)?;
            // Item 514: the game's seconds whose flag is unknown (they have no value below).
            unknown.clear();
            unknown.mark(&unread, from);
            let in_front = main
                .iter()
                .enumerate()
                .filter(|(i, m)| **m && unknown.holds(*i))
                .count();
            not_read.add(u64::try_from(in_front).unwrap_or(u64::MAX), unknown.cause());
            for (t, v) in values {
                if !slot(t, from).and_then(|i| main.get(i)).is_some_and(|m| *m) {
                    continue;
                }
                if v >= 0.5 {
                    g.listed = g.listed.saturating_add(1);
                } else {
                    g.not_listed = g.not_listed.saturating_add(1);
                }
            }
        }
        match out
            .iter_mut()
            .find(|o| o.image.eq_ignore_ascii_case(&g.image))
        {
            Some(o) => {
                o.listed = o.listed.saturating_add(g.listed);
                o.not_listed = o.not_listed.saturating_add(g.not_listed);
            }
            None => out.push(g),
        }
    }
    out.retain(|g| g.listed > 0 || g.not_listed > 0);
    Ok(Some(GameList {
        games: out,
        not_read,
    }))
}

fn memory(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
    hours: &StressHours,
) -> Result<MemoryRead, String> {
    memory_with(
        view,
        entries,
        now,
        StressSeconds::new(|h| hours.get(view, h).map(|r| r.map(|r| (*r).clone()))),
        hours,
    )
}

/// D4's memory summary of the store over the window ending at `now` (the overhead measurement's entry).
#[cfg(test)]
pub(crate) fn memory_read(
    view: &StoreView,
    now: Timestamp,
    hours: &StressHours,
) -> Result<Option<MemorySummary>, String> {
    let entries = view.series().map_err(ctx("catalogue"))?;
    memory(view, &entries, now, hours).map(|m| m.summary)
}

/// What an evaluation reads through its shared stress-tool hours, in the evaluation's order: D4's memory read, then
/// the telemetry and its notes (item 503: the tests compare them with and without the memo, besides the evaluation).
#[cfg(test)]
pub(crate) fn stress_inputs(
    view: &StoreView,
    now: Timestamp,
    hours: &StressHours,
) -> Result<
    (
        MemoryRead,
        WorkloadTelemetry,
        crate::workload_cmd::ReadNotes,
    ),
    String,
> {
    let entries = view.series().map_err(ctx("catalogue"))?;
    let memory = memory(view, &entries, now, hours)?;
    let (telemetry, notes) = crate::workload_cmd::telemetry_read(view, now, hours)?;
    Ok((memory, telemetry, notes))
}

/// Seconds at most this far apart are consecutive for D4's runs (a missed sample does not split a run).
const RUN_GAP_SECONDS: i64 = 2;
/// A change of the commit limit below this is no change (rounding of the counters).
const LIMIT_STEP_BYTES: f64 = MIB as f64;

/// D4's detail, gathered over the high seconds in time order (245).
#[derive(Default)]
struct DetailFold {
    days: BTreeMap<Date, u64>,
    runs: Option<Runs>,
    hours: std::collections::BTreeSet<i64>,
    labels: BTreeMap<Option<Workload>, u64>,
    limit_max: f64,
    /// The open run at the limit: its last second, its limit and its length.
    flat: Option<(i64, f64, u64)>,
    flat_max: u64,
}

impl DetailFold {
    fn second(&mut self, t_us: i64, c: f64, l: f64, label: Option<Option<Workload>>) {
        let s = t_us.div_euclid(1_000_000);
        let day = Date::of(Timestamp::from_micros(t_us));
        let n = self.days.entry(day).or_insert(0);
        *n = n.saturating_add(1);
        self.runs
            .get_or_insert_with(|| Runs::new(COMMIT_EPISODE_GAP_SECONDS))
            .second(s);
        self.hours.insert(t_us.div_euclid(HOUR_US));
        if let Some(w) = label {
            let n = self.labels.entry(w).or_insert(0);
            *n = n.saturating_add(1);
        }
        self.limit_max = self.limit_max.max(l);
        self.flat = if c / l >= FLAT_AT_LIMIT_RATIO {
            match self.flat {
                Some((last, limit, n))
                    if s.saturating_sub(last) <= RUN_GAP_SECONDS
                        && s > last
                        && (l - limit).abs() < LIMIT_STEP_BYTES =>
                {
                    Some((s, limit, n.saturating_add(1)))
                }
                _ => Some((s, l, 1)),
            }
        } else {
            None
        };
        if let Some((_, _, n)) = self.flat {
            self.flat_max = self.flat_max.max(n);
        }
    }
}

/// The times the commit limit rose while commit was high (Windows enlarging the page file): a rise between two
/// consecutive seconds after a second at 90 % of its limit or more; consecutive rises are one enlargement.
fn limit_growths(seconds_in: &[(i64, f64, f64)]) -> u32 {
    let mut n = 0u32;
    let mut growing = false;
    for pair in seconds_in.windows(2) {
        let [(t0, c0, l0), (t1, _, l1)] = pair else {
            continue;
        };
        let rose = t1.saturating_sub(*t0) <= RUN_GAP_SECONDS.saturating_mul(1_000_000)
            && *l1 - *l0 >= LIMIT_STEP_BYTES
            && *c0 / *l0 >= HIGH_RATIO;
        if rose && !growing {
            n = n.saturating_add(1);
        }
        growing = rose;
    }
    n
}

/// [`memory`] with the stress-tool seconds read through `stress` and the commit holders through `holders`.
fn memory_with<F: FnMut(i64) -> Result<Option<HourRows>, String>>(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
    mut stress: StressSeconds<F>,
    holders: &dyn Holders,
) -> Result<MemoryRead, String> {
    let from = before(now, MEMORY_DAYS * DAY_US);
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    // Item 254 (P-F01): the window is read one UTC day at a time. Only the joined commit seconds stay for the whole
    // window (24 bytes each): the peak walk and the high seconds need them in their order. The available memory
    // and the pagefile use are folded as they are read, the RAM comes from the newest day that has it, and the
    // labels are kept for the high seconds only. Before, six series of the window were held at once (16 bytes per
    // point each: 58 MB for 7 days at 1 Hz) besides the store's read of each (32 bytes per point).
    // Item 530 (BC-977): each series' samples with the spans of the day whose samples are unknown, which are left out
    // of what the series gives and kept in `not_read`.
    let mut not_read = NotReadSeries::default();
    let day = |metric: &str, a: Timestamp, b: Timestamp| -> Result<KnownValues, String> {
        match find(entries, metric, "mem") {
            Some(e) => values(view, e, a, b),
            None => Ok((Vec::new(), Vec::new())),
        }
    };
    let days: Vec<(Timestamp, Timestamp)> = utc_days(from, to).collect();
    // LC-07: the RAM Windows sees now, the latest usable reading of the window, as the Now tile and Components show
    // it. The largest of the 30 days would state a size the machine had before a firmware or integrated-graphics
    // change took memory away. Item 530: a block after the newest reading read that does not decode may hold a newer
    // one, so the RAM is not known then (D4 then sizes nothing); the reading found still counts the seconds below 10 %
    // of the RAM, which D4 then does not judge.
    // Item 616 (BC-3771): each day's spans go to `not_read` as they are read, within its bound, not gathered first.
    let mut ram = 0.0;
    for &(a, b) in days.iter().rev() {
        let (v, unread) = day("mem.total", a, b)?;
        let latest = v
            .iter()
            .rev()
            .find(|p| p.1.is_finite() && p.1 > 0.0)
            .copied();
        match latest {
            Some((t, v)) => {
                not_read.add(
                    "mem.total",
                    "mem",
                    &crate::advice_reads::unread_after(&unread, t),
                );
                ram = v;
                break;
            }
            None => not_read.add("mem.total", "mem", &unread),
        }
    }
    // Seconds with a commit value, a positive limit and finite numbers: (tick in µs, commit, limit).
    let mut seconds_in: Vec<(i64, f64, f64)> = Vec::new();
    // The first and the last tick with a commit value.
    let mut span: Option<(i64, i64)> = None;
    // 245: the seconds with available memory below 10 % of the RAM, per day and as runs of consecutive seconds.
    let mut low_days: BTreeMap<Date, u64> = BTreeMap::new();
    let mut low_runs = Runs::new(RUN_GAP_SECONDS);
    let mut available_min: Option<f64> = None;
    let mut pressure_seconds = 0u64;
    let mut pagefile_peak: Option<f64> = None;
    for &(a, b) in &days {
        // Item 530: a second whose commit or limit is unknown is left out (it has no value in one of them), and the
        // spans tell D4 that its peaks and high seconds are lower bounds.
        let (commit, commit_unread) = day("mem.commit", a, b)?;
        let (limits, limit_unread) = day("mem.commit.limit", a, b)?;
        not_read.add("mem.commit", "mem", &commit_unread);
        not_read.add("mem.commit.limit", "mem", &limit_unread);
        let limit = at_ticks(&commit, &limits);
        if let (Some(first), Some(last)) = (commit.first(), commit.last()) {
            span = Some((span.map_or(first.0, |s| s.0), last.0));
        }
        seconds_in.extend(commit.iter().zip(&limit).filter_map(|(&(t, c), l)| {
            let l = (*l)?;
            (l > 0.0 && l.is_finite() && c.is_finite()).then_some((t, c, l))
        }));
        let (available, available_unread) = day("mem.available", a, b)?;
        not_read.add("mem.available", "mem", &available_unread);
        for &(t, v) in &available {
            if v.is_finite() {
                available_min = Some(available_min.map_or(v, |m| f64::min(m, v)));
            }
            if ram > 0.0 && v < 0.1 * ram {
                pressure_seconds = pressure_seconds.saturating_add(1);
            }
            if ram > 0.0 && v.is_finite() && v < 0.1 * ram {
                let n = low_days
                    .entry(Date::of(Timestamp::from_micros(t)))
                    .or_insert(0);
                *n = n.saturating_add(1);
                low_runs.second(t.div_euclid(1_000_000));
            }
        }
        let (pagefile, pagefile_unread) = day("mem.pagefile.usage", a, b)?;
        not_read.add("mem.pagefile.usage", "mem", &pagefile_unread);
        for &(_, v) in &pagefile {
            pagefile_peak = Some(pagefile_peak.map_or(v, |p| f64::max(p, v)));
        }
    }
    if seconds_in.is_empty() {
        // Item 530: a window whose commit samples did not read is no window without memory data.
        return Ok(MemoryRead {
            not_read,
            ..MemoryRead::default()
        });
    }
    // DEC-206: the high seconds whose holders the reads of process rows keep, told before the first read.
    let mut wanted = SecondSet::new(
        from.micros().div_euclid(1_000_000),
        to.micros().div_euclid(1_000_000).saturating_add(1),
    );
    let mut high_days: std::collections::BTreeSet<i64> = std::collections::BTreeSet::new();
    for &(t, c, l) in &seconds_in {
        if c / l >= HIGH_RATIO {
            wanted.insert(t.div_euclid(1_000_000));
            high_days.insert(t.div_euclid(DAY_US));
        }
    }
    // DEC-206: the workload labels of the high seconds, an optional input (a read that fails leaves them out).
    // I3: a read that fails is named in the Inputs paragraph and in D4's missing inputs. Item 254: read one day at
    // a time and kept for the high seconds only; a day without a high second is read only until the series is
    // known to have a sample in the window (`labelled`: a high second without one then counts as not labelled).
    let (mut labels, mut labelled, mut labels_error): (Vec<(i64, f64)>, bool, Option<String>) =
        (Vec::new(), false, None);
    // Item 575 (BC-3494): the UTC days (index of `t.div_euclid(DAY_US)`) whose high seconds' labels are left out, and
    // the cause of the first. BOUND: one entry per UTC day of the window ([`MEMORY_DAYS`] + 1).
    let mut labels_left_out: std::collections::BTreeSet<i64> = std::collections::BTreeSet::new();
    let mut labels_left_out_cause: Option<String> = None;
    if let Some(e) = find(entries, "label.workload", "sys") {
        for &(a, b) in &days {
            let day = a.micros().div_euclid(DAY_US);
            if labelled && !high_days.contains(&day) {
                continue;
            }
            match optional(values(view, e, a, b))? {
                Ok((v, unread)) => {
                    labelled |= !v.is_empty();
                    // Item 530 (BC-977): the high seconds of a block of labels that does not decode have a label
                    // nobody can read; before, they counted as seconds without a label. Item 575 (BC-3494): such a
                    // block, in place or moved to quarantine, leaves out the labels of its day's high seconds only;
                    // before, it was a read error of the labels of the whole window, for as long as a quarantined
                    // block stayed in it (7 days). One without a high second leaves out nothing D4 reads.
                    if let Some(u) = unread.iter().find(|u| holds_second_of(u, &wanted)) {
                        labels_left_out.insert(day);
                        labels_left_out_cause.get_or_insert_with(|| u.cause.to_string());
                        continue;
                    }
                    labels.extend(
                        v.into_iter()
                            .filter(|p| wanted.contains(p.0.div_euclid(1_000_000))),
                    );
                }
                // A read error fails the labels of the whole window and wins over the days left out (review
                // 575-tests-4): the Inputs line names the error only.
                Err(e) => {
                    labels.clear();
                    labelled = false;
                    labels_error = Some(e);
                    labels_left_out.clear();
                    labels_left_out_cause = None;
                    break;
                }
            }
        }
    }
    holders.want(wanted);
    let seconds = seconds_in.len() as u64;
    let mut stress_best: Option<(f64, CommitHolder)> = None;
    let (mut not_checked, mut unreadable, mut peak_unreadable) = (0u64, 0u64, 0u64);
    // N4-COL-01 (BC-2686): days whose walk met a candidate a bound left unchecked.
    let mut days_not_checked = 0u32;
    // The peak of each UTC day without the stress-tool seconds: walk the day's seconds from the highest commit
    // down to the first second without a stress tool. A candidate not checked ends the walk with no peak: a lower
    // second of the day would understate it.
    let mut by_day: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (i, s) in seconds_in.iter().enumerate() {
        by_day.entry(s.0.div_euclid(DAY_US)).or_default().push(i);
    }
    let full_days = by_day.values().any(|d| d.len() as u64 >= DAY_MIN_SECONDS);
    let mut peaks: Vec<(i64, f64, f64)> = Vec::new();
    for mut day in by_day.into_values() {
        if full_days && (day.len() as u64) < DAY_MIN_SECONDS {
            continue;
        }
        day.sort_by(|&a, &b| seconds_in[b].1.total_cmp(&seconds_in[a].1));
        for i in day {
            let (t, c, l) = seconds_in[i];
            match stress.at(t)? {
                Stress::Tool(tool) => note_stress(&mut stress_best, c, tool),
                Stress::None => {
                    peaks.push((t, c, l));
                    break;
                }
                // Whether a stress tool ran is not known: the day's peak is not known either.
                Stress::NotChecked => {
                    not_checked += 1;
                    days_not_checked = days_not_checked.saturating_add(1);
                    break;
                }
                // L3: not a peak candidate; the day's peak falls to the next second of a readable hour. Item 611
                // (review 611-robustness-1): counted apart, for D4's own evidence.
                Stress::Unreadable => {
                    unreadable += 1;
                    peak_unreadable += 1;
                }
            }
        }
    }
    // The high seconds, after the peak walk: the peaks have the first claim on the hours of process rows. N4-DSR-F-01
    // (BC-2730): a high second whose hour was not checked or did not read counts as high, and apart.
    let (mut high, mut stress_high, mut high_not_checked) = (0u64, 0u64, 0u64);
    let mut fold = DetailFold::default();
    let mut label_at = 0usize;
    let mut labels_not_read = 0u64;
    for &(t, c, l) in &seconds_in {
        if c / l < HIGH_RATIO {
            continue;
        }
        let counted = match stress.at(t)? {
            Stress::Tool(tool) => {
                stress_high += 1;
                note_stress(&mut stress_best, c, tool);
                false
            }
            Stress::None => true,
            Stress::NotChecked => {
                high_not_checked += 1;
                not_checked += 1;
                true
            }
            Stress::Unreadable => {
                high_not_checked += 1;
                unreadable += 1;
                true
            }
        };
        if !counted {
            continue;
        }
        high += 1;
        // The label of the second, when the label series was read (both in time order) and its day was not left out
        // (item 575). Review 575-tests-1: a second of a day left out counts in the labels' shares, as not read.
        let left_out = labels_left_out.contains(&t.div_euclid(DAY_US));
        if left_out {
            labels_not_read = labels_not_read.saturating_add(1);
        }
        let label = (labelled && !left_out).then(|| {
            while labels.get(label_at).is_some_and(|p| p.0 < t) {
                label_at = label_at.saturating_add(1);
            }
            labels
                .get(label_at)
                .filter(|p| p.0 == t)
                .and_then(|p| u8::try_from(p.1 as i64).ok())
                .and_then(Workload::from_code)
        });
        fold.second(t, c, l, label);
    }
    // DEC-206: the holders kept for the hours of the high seconds (the stress-tool seconds are not among them).
    let mut held = HourHolders::default();
    for h in &fold.hours {
        if let Some(x) = holders.of_hour(*h) {
            held.add(&x);
        }
    }
    // Item 575: with no label read for the high seconds because their days were left out, the labels are unread for
    // D4 as after a read error (D4 names the missing input); with some read, the cause gives theirs.
    let labels_unread =
        labels_error.is_some() || (!labels_left_out.is_empty() && fold.labels.is_empty());
    let detail = CommitDetail {
        high_days: fold.days.into_iter().collect(),
        episodes: fold.runs.map(Runs::finish).unwrap_or_default(),
        holders: held.images.into_values().collect(),
        holder_seconds: held.seconds,
        labels: fold.labels.into_iter().collect(),
        labels_not_read,
        labels_unread,
        labels_days_left_out: labels_left_out
            .iter()
            .map(|d| Date::of(Timestamp::from_micros(d.saturating_mul(DAY_US))))
            .collect(),
        fallback: Vec::new(),
        limit_growths: limit_growths(&seconds_in),
        limit_high_max_bytes: fold.limit_max as u64,
        flat_at_limit_seconds: fold.flat_max,
        low_available_days: low_days.into_iter().collect(),
        low_available: low_runs.finish(),
    };
    peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
    // DEC-142: the second-highest daily peak, the highest when one day only has data. N4-DSR-F-02: with days not
    // checked, D4 concludes nothing from one checked day's peak (`MemorySummary::peak_days_not_checked`).
    let typical = peaks.get(1).or(peaks.first()).copied();
    let (first, last) = span.unwrap_or((from.micros(), now.micros()));
    // Every second had a stress tool: no typical peak (0), the last limit keeps the ratio defined.
    let (peak_t, peak_commit, peak_limit) =
        typical.unwrap_or((last, 0.0, seconds_in.last().map_or(0.0, |s| s.2)));
    let summary = Some(MemorySummary {
        from: Timestamp::from_micros(first),
        to: Timestamp::from_micros(last),
        seconds,
        ram_bytes: ram as u64,
        commit_peak_bytes: peak_commit as u64,
        commit_limit_at_peak_bytes: peak_limit as u64,
        peak_days: u32::try_from(peaks.len()).unwrap_or(u32::MAX),
        peak_days_not_checked: days_not_checked,
        peak_seconds_unreadable: peak_unreadable,
        peak_holder: typical.and_then(|_| holder_at(view, peak_t)),
        commit_high_seconds: high,
        commit_high_not_checked: high_not_checked,
        stress: stress_best.map(|(c, tool)| StressCommit {
            commit_bytes: c as u64,
            high_seconds: stress_high,
            tool,
        }),
        // H1-15: no usable sample is "not measured", never the size of the RAM.
        available_min_bytes: available_min.map(|v| v.clamp(0.0, ram.max(0.0)) as u64),
        physical_pressure_seconds: pressure_seconds,
        pagefile_usage_peak: pagefile_peak,
        detail,
    });
    Ok(MemoryRead {
        summary,
        stress_hours: stress.hours_read(),
        not_checked,
        unreadable,
        read_error: stress.error().map(str::to_owned),
        labels_error,
        labels_days_left_out: labels_left_out.len(),
        labels_left_out_cause,
        not_read,
    })
}

/// The Inputs line of D4's workload labels, empty when they all read. Item 575 (BC-3494, BC-820): the days left out
/// share the line of the read error, which leaves them out with the rest, so that the reply's 16 Inputs lines hold no
/// new one; a read error wins (review 575-tests-4).
fn labels_line(error: Option<&str>, left_out_cause: Option<&str>, days_left_out: usize) -> String {
    if let Some(e) = error {
        format!(
            "  workload labels of the high-commit seconds: read error ({e})\n",
            e = said(&e)
        )
    } else if let Some(e) = left_out_cause {
        format!(
            "  workload labels of the high-commit seconds: {} left out, a block of the labels did not read ({e})\n",
            perfy_analyze::advice::words::count(days_left_out, "day", "days"),
            e = said(&e)
        )
    } else {
        String::new()
    }
}

/// Item 530 (BC-977): whether the span `u` holds a second of `set`.
fn holds_second_of(u: &UnreadSpan, set: &SecondSet) -> bool {
    let first = u.from.saturating_add(999_999).div_euclid(1_000_000);
    let last = u.to.saturating_sub(1).div_euclid(1_000_000);
    (first..=last).any(|s| set.contains(s))
}

/// The model part of a `disk/<model>/<serial>` entity key (the serial is never returned).
pub fn disk_model(entity: &str) -> Option<String> {
    let mut parts = entity.split('/');
    if parts.next() != Some("disk") {
        return None;
    }
    unescape_part(parts.next()?)
}

/// The samples of a lifetime count that [`disks`] (D6's `disk.crc_errors`, item 530, BC-977) or [`drive_health`]
/// (D16's error counts, item 557) could not read, sorted by what they can change in the rule (review
/// 530-correctness-3, 557-correctness-1).
#[derive(Debug, Default)]
pub(crate) struct DisksNotRead {
    /// The spans that may change the rises the rule counts over its window: those that meet the window, and those
    /// before it with no reading read between them and the window (they may hold the rise that the first reading of
    /// the window would otherwise make). The rule judges no such count.
    pub counted: NotReadSeries,
    /// The spans of the oldest kept readings, before the first reading read, with readings read after them before the
    /// window: only the oldest kept reading is not known (`NotRead::oldest`).
    pub oldest: NotReadSeries,
    /// Every span, for the Inputs line.
    pub all: NotReadSeries,
}

impl DisksNotRead {
    /// The rules' entries: the counted spans, and the oldest ones flagged so.
    pub(crate) fn entries(&self) -> Vec<perfy_analyze::advice::inputs::NotRead> {
        let mut out = self.counted.entries();
        out.extend(
            self.oldest
                .entries()
                .into_iter()
                .map(|n| perfy_analyze::advice::inputs::NotRead { oldest: true, ..n }),
        );
        out
    }
}

/// D6's disks, and the `disk.crc_errors` samples they could not read (item 530, BC-977: those of a stored block that
/// does not decode, left out of the count's span; before, they read as readings that never were, so a rise in them was
/// missed and D6 could say that no link error rose). Review 530-correctness-3: a span wholly before D6's window with a
/// reading read after it, before the window, changes neither the rises of the window nor the latest value (a lifetime
/// counter that does not fall stays at or below that reading), so it does not withhold D6's verdict: it can hide only
/// the date of the last rise (then not passed, `last_rise_at` `None`) or, before the first reading read, the oldest
/// kept reading ([`DisksNotRead::oldest`]).
pub(crate) fn disks(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<(Vec<DiskSummary>, DisksNotRead), String> {
    let mut out: Vec<DiskSummary> = Vec::new();
    let mut not_read = DisksNotRead::default();
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    // D-06 (item 390): only the rises of the last D6_RISE_DAYS days count, so that D6 ends after a cable change.
    let rises_since = before(now, D6_RISE_DAYS * DAY_US);
    for e in entries.iter().filter(|e| e.metric == "disk.crc_errors") {
        let Some(model) = disk_model(&e.entity) else {
            continue;
        };
        let from = e
            .first_ts
            .unwrap_or_else(|| before(now, CHANGE_DAYS * DAY_US));
        // Every kept reading is read: the first value and its date stay the oldest kept, and the highest value
        // before the window is known, so a low reading just before it does not make a rise inside it (review I1).
        let (v, unread) = values(view, e, from, to)?;
        not_read.all.add(&e.metric, &model, &unread);
        let since = rises_since.micros();
        let (counted, older): (Vec<UnreadSpan>, Vec<UnreadSpan>) = unread
            .into_iter()
            .partition(|u| u.to > since || !v.iter().any(|(t, _)| u.to <= *t && *t < since));
        not_read.counted.add(&e.metric, &model, &counted);
        let first_read = v.first().map(|p| p.0);
        let oldest: Vec<UnreadSpan> = older
            .iter()
            .filter(|u| first_read.is_some_and(|f| u.to <= f))
            .cloned()
            .collect();
        not_read.oldest.add(&e.metric, &model, &oldest);
        // 248 (DEC-205): the rises between consecutive samples, so that one event is told from a recurrence.
        let (rises, last_rise_at) = counter_rises(&v, rises_since);
        // Review 530-correctness-3: a span between the last rise and the reading read before it may hold that rise, so
        // its date is not known.
        let last_rise_at = last_rise_at.filter(|at| {
            let at = at.micros();
            let previous = v.iter().map(|p| p.0).filter(|t| *t < at).max();
            !older
                .iter()
                .any(|u| previous.is_none_or(|p| u.from >= p) && u.to <= at)
        });
        let crc = match (v.first(), v.last()) {
            (Some(a), Some(b)) => Some(CounterSpan {
                first: a.1.max(0.0) as u64,
                first_at: Timestamp::from_micros(a.0),
                last: b.1.max(0.0) as u64,
                last_at: Timestamp::from_micros(b.0),
                rises,
                last_rise_at,
            }),
            _ => None,
        };
        out.push(DiskSummary {
            model,
            protocol: DiskProtocol::Ata,
            crc_errors: crc,
        });
    }
    let mut nvme: Vec<&str> = entries
        .iter()
        .filter(|e| e.source == "nvme")
        .map(|e| e.entity.as_str())
        .collect();
    nvme.sort_unstable();
    nvme.dedup();
    for entity in nvme {
        if let Some(model) = disk_model(entity) {
            out.push(DiskSummary {
                model,
                protocol: DiskProtocol::Nvme,
                crc_errors: None,
            });
        }
    }
    Ok((out, not_read))
}

/// What [`network`] read: the summary, the samples it could not read (item 530) and whether they leave the
/// interface with the most traffic unknown.
#[derive(Debug, Default)]
struct NetworkRead {
    summary: Option<NetworkSummary>,
    /// Every series of the read with samples that did not read, for the Inputs line.
    not_read: NotReadSeries,
    /// Traffic samples that did not read may give another interface than the one read with the most traffic more
    /// (D7 then names no primary link).
    primary_not_known: bool,
}

impl NetworkRead {
    /// The entries D7 reads: the traffic series only when they leave the primary link unknown.
    fn entries(&self) -> Vec<perfy_analyze::advice::inputs::NotRead> {
        self.not_read
            .entries()
            .into_iter()
            .filter(|n| self.primary_not_known || !matches!(n.metric.as_str(), "net.rx" | "net.tx"))
            .collect()
    }
}

/// The primary network interface (the most traffic over the last [`NETWORK_HOURS`] hours) and its Wi-Fi signal.
/// Item 530 (BC-977): the traffic samples of a stored block that does not decode are left out of the sums. Such
/// samples of an interface other than the one read with the most traffic may give it more, so the primary interface is
/// not known ([`NetworkRead::primary_not_known`], which D7 reads); those of the interface with the most only add to its
/// lead. An interface whose every traffic sample did not read is no interface without traffic: with no traffic read
/// elsewhere it is the primary one, alone, and with another one of the kind the primary one is not known. The
/// signal's median is that of the samples read, and the Inputs line names the samples left out.
fn network(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<NetworkRead, String> {
    let from = before(now, NETWORK_HOURS * HOUR_US);
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    let mut interfaces: Vec<&str> = entries
        .iter()
        .filter(|e| e.metric == "net.rx" || e.metric == "net.tx")
        .map(|e| e.entity.as_str())
        .collect();
    interfaces.sort_unstable();
    interfaces.dedup();
    let mut out = NetworkRead::default();
    let mut best: Option<(f64, &str)> = None;
    // The interfaces with traffic samples that did not read.
    let mut unread_of: Vec<&str> = Vec::new();
    for entity in interfaces {
        let mut bytes = 0.0;
        for metric in ["net.rx", "net.tx"] {
            if let Some(e) = find(entries, metric, entity) {
                // Byte rates at 1 Hz: the sum over the window is the traffic in bytes.
                let (v, spans) = values(view, e, from, to)?;
                bytes += v.iter().map(|p| p.1).sum::<f64>();
                if !spans.is_empty() && !unread_of.contains(&entity) {
                    unread_of.push(entity);
                }
                // The entity key of an interface is not named (the rules do not read it).
                out.not_read.add(metric, "", &spans);
            }
        }
        if bytes > 0.0 && best.is_none_or(|b| bytes > b.0) {
            best = Some((bytes, entity));
        }
    }
    let leader = best.map(|b| b.1);
    out.primary_not_known = match leader {
        Some(l) => unread_of.iter().any(|i| *i != l),
        None => unread_of.len() >= 2,
    };
    let Some(entity) = leader.or(unread_of.first().copied()) else {
        return Ok(out);
    };
    let rssi = match find(entries, "net.wifi.rssi", entity) {
        Some(e) => {
            let (v, spans) = values(view, e, from, to)?;
            out.not_read.add(&e.metric, "", &spans);
            let mut v: Vec<f64> = v.iter().map(|p| p.1).collect();
            v.sort_by(f64::total_cmp);
            Some(v.get(v.len() / 2).map(|m| m.round() as i32))
        }
        None => None,
    };
    out.summary = Some(NetworkSummary {
        from,
        to: now,
        primary: if rssi.is_some() {
            LinkKind::WiFi
        } else {
            LinkKind::Other
        },
        wifi_rssi_median_dbm: rssi.flatten(),
        wifi_degraded_episodes: None,
        wan_bound_episodes: None,
        wifi_degraded_days: None,
        episodes_window: None,
    });
    Ok(out)
}

/// D16 (item 410): the lifetime error counts of the drive health providers (sensors.md §6.2).
const HEALTH_COUNTS: [&str; 4] = [
    "disk.reallocated",
    "disk.pending",
    "disk.uncorrectable",
    "disk.media_errors",
];
/// D16: the state readings of the drive health providers.
const HEALTH_STATES: [&str; 3] = ["disk.critical_warning", "disk.spare", "disk.wear"];

/// What [`health_span`] read of one count: its span, and the spans of readings it could not read, by what they can
/// change in D16.
#[derive(Debug, Default)]
struct HealthSpan {
    span: Option<CounterSpan>,
    /// The spans that can change what D16 counts: those of the window, and those before it with no reading read after
    /// them before the window (they may hold a value above the highest read, so a rise of the window may be none).
    /// D16 judges no such count.
    counted: Vec<UnreadSpan>,
    /// Review 557-correctness-1: the spans before the first reading read, with readings read after them before the
    /// window: they may hold only the oldest kept reading (a lifetime count that does not fall stays at or below the
    /// first reading read), so the count is judged over its window and only "unchanged since the oldest reading Perfy
    /// keeps" is not said (`NotRead::oldest`).
    oldest: Vec<UnreadSpan>,
    /// The spans before the window with readings read on both sides: they change nothing D16 reads, named only.
    named: Vec<UnreadSpan>,
}

#[cfg(test)]
thread_local! {
    /// The test of [`health_span`]'s bound: the one-column queries it made beyond its envelopes, on this thread.
    pub(crate) static HEALTH_SPAN_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// D16: a lifetime count over every kept reading, as D6 reads its link errors: the raw samples of the last
/// [`D16_RISE_DAYS`] days, and before them one envelope for the oldest kept reading and the highest value, so that a
/// reading of years of "Keep everything" is never held at once (a rise counts only above that highest value,
/// [`counter_rises`]). `None` without a reading in the window. Item 530 (BC-977): with the spans of the window whose
/// samples did not read (a stored block that does not decode), which may hold rises; before, they read as readings
/// that never were. Item 557 (BC-977): the envelope before the window too, whose stored rollup rows or blocks that do
/// not decode are sorted by what they can change ([`HealthSpan`]). Before, such a span read as time without readings.
///
/// BOUND (BC-975, review 557-robustness-1): the envelope before the window is one query in one column per UTC day (at
/// most [`MAX_PX`] columns), and whether a span has a reading read before or after it is decided from those columns;
/// only a span that ends or starts inside the first or the last column with a reading read is checked with one more
/// query, over that column only (at most two days). Item 587: with spans before the first reading read, its date takes
/// one more one-column query and one query over the first column read, one column per UTC day (at most three days).
/// The cost is that of one envelope per count plus a fixed number of short reads, whatever the number of rows that do
/// not decode. Before, each such span made two queries over the kept history (test
/// `advice_points_tests::d16_reads_many_rollups_before_its_window_that_do_not_decode_in_bounded_time`).
fn health_span(
    view: &StoreView,
    e: &SeriesEntry,
    since: Timestamp,
    to: Timestamp,
) -> Result<HealthSpan, String> {
    checkpoint()?;
    let (window, counted) = values(view, e, since, to)?;
    let mut out = HealthSpan {
        counted,
        ..HealthSpan::default()
    };
    // The first reading read before the window (its time, its value) and the highest value read there.
    let mut before_window: Option<(Timestamp, f64, f64)> = None;
    if let Some(first) = e.first_ts.filter(|f| *f < since) {
        checkpoint()?;
        let (a, b) = (first.micros(), since.micros());
        let px = u32::try_from((b.saturating_sub(a)).div_euclid(DAY_US))
            .unwrap_or(MAX_PX)
            .clamp(1, MAX_PX);
        let (q, spans) =
            crate::advice_reads::query_known(view, e, (first, since), px).map_err(ctx("query"))?;
        let read: Vec<&perfy_store::m4::Column> = q
            .columns
            .iter()
            .filter(|c| c.first.is_finite() && c.max.is_finite())
            .collect();
        // The start of column `i` (µs): its first tick, as `M4Builder::column_of` assigns them; `px` is its end.
        let start = |i: u32| -> i64 {
            let span = i128::from(b) - i128::from(a);
            let px = i128::from(px);
            let offset = (i128::from(i) * span + px - 1) / px;
            i64::try_from(i128::from(a) + offset).unwrap_or(b)
        };
        // Whether `[from, to)` holds a reading read (one envelope column; `from` and `to` lie in one column).
        let read_in = |from: i64, to: i64| -> Result<bool, String> {
            if from >= to {
                return Ok(false);
            }
            checkpoint()?;
            #[cfg(test)]
            HEALTH_SPAN_CHECKS.set(HEALTH_SPAN_CHECKS.get().saturating_add(1));
            let q = view
                .query_series(
                    e.id,
                    Timestamp::from_micros(from),
                    Timestamp::from_micros(to),
                    1,
                )
                .map_err(ctx("query"))?;
            Ok(q.columns.iter().any(|c| c.max.is_finite()))
        };
        // Item 587 (BC-3619): the start of the first UTC day of `[midnight, to)` that holds a reading read, `midnight`
        // being a UTC midnight: one query in one column per day (`to` lies in the first column read, so at most three
        // days). Past [`MAX_PX`] days (only for an envelope of over 8192² days), a column holds several days, and the
        // first midnight of the first column read is taken.
        let first_day_read = |midnight: i64, to: i64| -> Result<Option<i64>, String> {
            let end = crate::advice_reads::round_up(to, DAY_US).unwrap_or(to);
            if midnight >= end {
                return Ok(None);
            }
            checkpoint()?;
            #[cfg(test)]
            HEALTH_SPAN_CHECKS.set(HEALTH_SPAN_CHECKS.get().saturating_add(1));
            let span = i128::from(end) - i128::from(midnight);
            let days = span / i128::from(DAY_US);
            let px = u32::try_from(days).unwrap_or(MAX_PX).clamp(1, MAX_PX);
            let q = view
                .query_series(
                    e.id,
                    Timestamp::from_micros(midnight),
                    Timestamp::from_micros(end),
                    px,
                )
                .map_err(ctx("query"))?;
            let Some(c) = q
                .columns
                .iter()
                .find(|c| c.first.is_finite() && c.max.is_finite())
            else {
                return Ok(None);
            };
            // The start of column `c.index`, as `M4Builder::column_of` assigns them: a UTC midnight when each column
            // is one day.
            let px = i128::from(px);
            let start = i128::from(midnight) + (i128::from(c.index) * span + px - 1) / px;
            let start = i64::try_from(start).unwrap_or(midnight);
            Ok(Some(
                crate::advice_reads::round_up(start, DAY_US).unwrap_or(start),
            ))
        };
        if let (Some(head), Some(tail)) = (read.first(), read.last()) {
            let highest = read.iter().map(|c| c.max).fold(f64::NEG_INFINITY, f64::max);
            let (first_from, first_to) = (start(head.index), start(head.index.saturating_add(1)));
            let (last_from, last_to) = (start(tail.index), start(tail.index.saturating_add(1)));
            for span in spans {
                // A reading read before the span: in the first column read, wholly before it, or checked in that
                // column when the span starts inside it.
                let before = if first_to <= span.from {
                    true
                } else if first_from >= span.from {
                    false
                } else {
                    read_in(first_from, span.from)?
                };
                let after = if last_from >= span.to {
                    true
                } else if last_to <= span.to {
                    false
                } else {
                    read_in(span.to, last_to)?
                };
                match (before, after) {
                    (true, true) => out.named.push(span),
                    (false, true) => out.oldest.push(span),
                    _ => out.counted.push(span),
                }
            }
            // The first reading read is in the first column read and after every span before it. Item 587 (BC-3619):
            // it is dated by the first UTC day from there that holds a reading read. A column is one to two days wide,
            // so it can span two day starts, and the first of those days may hold no data; before, the date was the
            // first day start in the column, a day early then.
            let first_at = if out.oldest.is_empty() {
                a
            } else {
                let from = out.oldest.iter().map(|s| s.to).fold(first_from, i64::max);
                // `from` lies before `since`, at least 30 days below `i64::MAX`: the round-up never fails.
                let midnight = crate::advice_reads::round_up(from, DAY_US).unwrap_or(from);
                // A reading read before the first midnight dates it by the day `from` lies in.
                if read_in(from, midnight.min(first_to))? {
                    from.checked_sub(from.rem_euclid(DAY_US)).unwrap_or(from)
                } else {
                    first_day_read(midnight, first_to)?.unwrap_or(midnight)
                }
            };
            before_window = Some((Timestamp::from_micros(first_at), head.first, highest));
        } else {
            out.counted.extend(spans);
        }
    }
    let (Some(last), Some(head)) = (window.last(), window.first()) else {
        return Ok(out);
    };
    let mut v: Vec<(i64, f64)> = Vec::with_capacity(window.len().saturating_add(1));
    if let Some((_, _, highest)) = before_window {
        v.push((since.micros().saturating_sub(1), highest));
    }
    v.extend(window.iter().copied());
    let (rises, last_rise_at) = counter_rises(&v, since);
    let (first, first_at) = match before_window {
        Some((at, value, _)) => (value, at),
        None => (head.1, Timestamp::from_micros(head.0)),
    };
    out.span = Some(CounterSpan {
        first: first.max(0.0) as u64,
        first_at,
        last: last.1.max(0.0) as u64,
        last_at: Timestamp::from_micros(last.0),
        rises,
        last_rise_at,
    });
    Ok(out)
}

/// What [`newest_where`] found.
#[derive(Debug, Clone, PartialEq)]
enum Newest {
    /// The newest reading the filter takes: its time and value.
    Reading(Timestamp, f64),
    /// No such reading in the window.
    Absent,
    /// Item 530 (BC-977): the spans of stored blocks of the window that do not decode, after the newest reading read
    /// (or with no reading read): one of them may hold the newest reading, so it is not known.
    NotRead(Vec<UnreadSpan>),
}

impl Newest {
    /// The reading, `None` when there is none or it is not known, and the spans of a reading not known.
    fn split(self) -> (Option<(Timestamp, f64)>, Vec<UnreadSpan>) {
        match self {
            Newest::Reading(at, v) => (Some((at, v)), Vec::new()),
            Newest::Absent => (None, Vec::new()),
            Newest::NotRead(spans) => (None, spans),
        }
    }
}

/// The newest usable sample of `e` in `[from, to)` whose value `keep` takes: the series' latest sample; when that is
/// older than `from` there is none; when `keep` refuses it or it is not usable (IMPLAUSIBLE), the window read back one
/// day at a time (D18's power mode while a game hides it, a state whose newest reading is implausible). Item 530
/// (BC-977): a stored block that does not decode after the newest reading found, or before any is found, may hold the
/// newest one: [`Newest::NotRead`]. Before, the latest block not decoding read as no reading in the window, and one
/// further back as an older reading taken for the newest.
fn newest_where(
    view: &StoreView,
    e: &SeriesEntry,
    from: Timestamp,
    to: Timestamp,
    keep: impl Fn(f64) -> bool,
) -> Result<Newest, String> {
    checkpoint()?;
    let latest = view.latest(e.id).map_err(ctx("latest"))?;
    // Item 529 (BC-977): the block of the series' newest tick moved to quarantine reads as holding no sample, as one
    // that does not decode does.
    let moved = match e.last_ts {
        Some(last) if latest.points.is_empty() && latest.corrupt.is_empty() => {
            crate::advice_reads::quarantined_at(view, e, last)
                .map_err(ctx("latest"))?
                .is_some()
        }
        _ => false,
    };
    if !latest.corrupt.is_empty() || moved {
        // The block of the series' newest tick (the catalogue's last tick): the newest reading of the window is in it,
        // unless that tick is older than the window.
        if e.last_ts.is_some_and(|t| t < from) {
            return Ok(Newest::Absent);
        }
        let spans = crate::advice_reads::unread_spans(view, e, &latest.corrupt, (from, to))
            .map_err(ctx("latest"))?;
        return Ok(if spans.is_empty() {
            Newest::Absent
        } else {
            Newest::NotRead(spans)
        });
    }
    let Some(newest_at) = latest.points.iter().map(|p| p.ts).max() else {
        return Ok(Newest::Absent);
    };
    if newest_at < from {
        return Ok(Newest::Absent);
    }
    let newest = |points: &[perfy_store::reader::RawPoint]| {
        points
            .iter()
            .filter(|p| p.ts >= from && p.ts < to)
            .filter_map(|p| p.usable().filter(|v| keep(*v)).map(|v| (p.ts, v)))
            .max_by_key(|(t, _)| *t)
    };
    if let Some((at, v)) = newest(&latest.points) {
        return Ok(Newest::Reading(at, v));
    }
    let mut end = to.micros().min(newest_at.micros().saturating_add(1));
    while end > from.micros() {
        checkpoint()?;
        let start = end.saturating_sub(DAY_US).max(from.micros());
        let read = crate::advice_reads::read_known(
            view,
            e,
            Timestamp::from_micros(start),
            Timestamp::from_micros(end),
        )
        .map_err(ctx("read"))?;
        match newest(&read.points) {
            Some((at, v)) => {
                let after = crate::advice_reads::unread_after(&read.unread, at.micros());
                return Ok(if after.is_empty() {
                    Newest::Reading(at, v)
                } else {
                    Newest::NotRead(after)
                });
            }
            None if !read.unread.is_empty() => return Ok(Newest::NotRead(read.unread)),
            None => {}
        }
        end = start;
    }
    Ok(Newest::Absent)
}

/// D16 (item 410): the health readings of each disk entity with drive health series (sensors.md §6.2), the counts
/// with their rises of the last [`D16_RISE_DAYS`] days and the latest states of that window; only the model part of
/// the entity key is passed (never the serial). Item 530 (BC-977): with the series whose samples did not all read (a
/// stored block that does not decode), by the drive's model: a count's unread samples are left out of its span (they
/// may hold rises), and a state whose newest reading may be in such a block is not passed (`None`). Before, a count
/// read them as readings that never were, and a state took an older reading for the newest or had none. D16 judges no
/// such drive as one that reports nothing. Item 557: the spans of the envelope before the window are sorted by what
/// they can change ([`health_span`]); [`DisksNotRead::all`] holds every span, those that change nothing D16 reads
/// included, for the Inputs line.
pub(crate) fn drive_health(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<(Vec<DriveHealth>, DisksNotRead), String> {
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    let since = before(now, D16_RISE_DAYS * DAY_US);
    let mut drives: BTreeMap<&str, DriveHealth> = BTreeMap::new();
    let mut not_read = DisksNotRead::default();
    for e in entries.iter().filter(|e| {
        matches!(e.source.as_str(), "ata" | "nvme")
            && (HEALTH_COUNTS.contains(&e.metric.as_str())
                || HEALTH_STATES.contains(&e.metric.as_str()))
    }) {
        let Some(model) = disk_model(&e.entity) else {
            continue;
        };
        let protocol = if e.source == "nvme" {
            DiskProtocol::Nvme
        } else {
            DiskProtocol::Ata
        };
        let d = drives
            .entry(e.entity.as_str())
            .or_insert_with(|| DriveHealth::new(&model, protocol));
        let (count, state) = match e.metric.as_str() {
            "disk.reallocated" => (Some(&mut d.reallocated), None),
            "disk.pending" => (Some(&mut d.pending), None),
            "disk.uncorrectable" => (Some(&mut d.uncorrectable), None),
            "disk.media_errors" => (Some(&mut d.media_errors), None),
            "disk.critical_warning" => (None, Some(&mut d.critical_warning)),
            "disk.spare" => (None, Some(&mut d.spare)),
            "disk.wear" => (None, Some(&mut d.wear)),
            _ => (None, None),
        };
        let unread = match (count, state) {
            (Some(slot), _) => {
                let read = health_span(view, e, since, to)?;
                *slot = read.span;
                not_read.all.add(&e.metric, &model, &read.named);
                not_read.oldest.add(&e.metric, &model, &read.oldest);
                not_read.all.add(&e.metric, &model, &read.oldest);
                read.counted
            }
            (None, Some(slot)) => {
                let (reading, unread) = newest_where(view, e, since, to, |_| true)?.split();
                *slot = reading.map(|(at, value)| HealthReading { at, value });
                unread
            }
            (None, None) => Vec::new(),
        };
        not_read.counted.add(&e.metric, &model, &unread);
        not_read.all.add(&e.metric, &model, &unread);
    }
    Ok((drives.into_values().collect(), not_read))
}

/// D18 (item 410): the newest `power.saver`, `power.effective_mode` with a power mode (codes 0 to 4: a game in Game
/// Mode or mixed reality hides the mode) and `power.ac` readings of the last [`POWER_HOURS`] hours; `None` when the
/// store has no `power` series (a store from before LAP-03). Item 530 (BC-977): a reading whose newest may be in a
/// stored block that does not decode is not passed (D18 names it as a missing input) and is named in the Inputs line;
/// before, an older reading was taken for the newest, or none was read.
pub(crate) fn power_state(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<(Option<PowerState>, NotReadSeries), String> {
    let from = before(now, POWER_HOURS * HOUR_US);
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    let series = |metric: &str| {
        entries
            .iter()
            .find(|e| e.metric == metric && e.entity == "sys")
    };
    let (saver, mode, ac) = (
        series("power.saver"),
        series("power.effective_mode"),
        series("power.ac"),
    );
    let mut not_read = NotReadSeries::default();
    if saver.is_none() && mode.is_none() {
        return Ok((None, not_read));
    }
    let mut reading = |e: Option<&SeriesEntry>, keep: &dyn Fn(f64) -> bool| match e {
        Some(e) => {
            let (r, unread) = newest_where(view, e, from, to, keep)?.split();
            not_read.add(
                &e.metric,
                perfy_analyze::advice::inputs::POWER_STATE_ENTITY,
                &unread,
            );
            Ok::<_, String>(r.map(|(at, value)| PowerReading { at, value }))
        }
        None => Ok(None),
    };
    let state = PowerState {
        saver: reading(saver, &|_| true)?,
        mode: reading(mode, &|v| (0.0..=4.0).contains(&v))?,
        ac: reading(ac, &|_| true)?,
        battery: ac.is_some(),
    };
    Ok((Some(state), not_read))
}

/// D19 (item 419): the inventory's `net.N.kind` and `net.N.speed_max` of the interface `entity` (the index whose
/// `net.N.entity` it is); `None` each when the inventory does not list the interface or records no such value.
fn interface_facts<'a>(
    inventory: Option<&'a perfy_model::inventory::Snapshot>,
    entity: &str,
) -> (Option<&'a str>, Option<&'a str>) {
    let Some(s) = inventory else {
        return (None, None);
    };
    let index = s.items().iter().find_map(|i| {
        let n = i.key.strip_prefix("net.")?.strip_suffix(".entity")?;
        let digits = !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        (digits && i.value == entity).then_some(n)
    });
    let Some(n) = index else {
        return (None, None);
    };
    (
        s.get(&format!("net.{n}.kind")),
        s.get(&format!("net.{n}.speed_max")),
    )
}

/// D19 (item 410): per network interface without a Wi-Fi signal series, its newest receive link speed of the last
/// [`LINK_HOURS`] hours, in bit/s (`net.link.rx` is stored in B/s). Item 419: with the adapter's kind and highest
/// speed from the inventory (`net.N.kind`, `net.N.speed_max`, joined by `net.N.entity`; not known when the inventory
/// does not list the interface or records neither), and an interface the inventory names Wi-Fi left out like one
/// with a signal series. Item 530 (BC-977): an adapter whose newest link speed may be in a stored block that does not
/// decode is not passed, and the series is named (D19 then says no link is fine; the entity key is not passed);
/// before, an older reading was taken for the newest, or the adapter read as one without a link.
pub(crate) fn wired_links(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&perfy_model::inventory::Snapshot>,
    now: Timestamp,
) -> Result<(Vec<WiredLink>, NotReadSeries), String> {
    let from = before(now, LINK_HOURS * HOUR_US);
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    let wifi: std::collections::BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.metric == "net.wifi.rssi")
        .map(|e| e.entity.as_str())
        .collect();
    let mut out = Vec::new();
    let mut not_read = NotReadSeries::default();
    for e in entries
        .iter()
        .filter(|e| e.metric == "net.link.rx" && !wifi.contains(e.entity.as_str()))
    {
        let (kind, speed_max) = interface_facts(inventory, &e.entity);
        if kind.map(str::trim) == Some("wifi") {
            continue;
        }
        let (reading, unread) = newest_where(view, e, from, to, |v| v > 0.0)?.split();
        // One entry per adapter: each is its own series, told apart by its index, never by its entity key.
        not_read.add(&e.metric, &format!("#{}", e.id.0), &unread);
        if let Some((at, bytes)) = reading {
            out.push(WiredLink {
                at,
                bits: bytes * 8.0,
                max_bits: speed_max.and_then(speed_max_bits),
                ethernet: kind.and_then(kind_is_wired),
            });
        }
    }
    Ok((out, not_read))
}

/// Item 530 (BC-977): a part of the Inputs line of the samples left out, "power source over the last 7 days: 86400 s
/// (power.ac: the block of ... does not decode (...))"; `None` when nothing was left out.
fn not_read_part(what: &str, unread: &UnreadSeconds) -> Option<String> {
    let cause = unread.cause.as_ref().filter(|_| unread.seconds > 0)?;
    Some(format!(
        "{what}: {} s ({cause})",
        unread.seconds,
        cause = said(&cause)
    ))
}

/// Item 530 (BC-3443): the entry of D19's links when their optional read failed (`error`): every adapter's link is not
/// known, never "no adapter other than Wi-Fi had a link", which the empty list the read error passes would say.
pub(crate) fn links_read_error(
    error: Option<&String>,
) -> Option<perfy_analyze::advice::inputs::NotRead> {
    error.map(|e| {
        perfy_analyze::advice::inputs::NotRead::read_error(
            "net.link.rx",
            "",
            &perfy_model::sanitize::text(e, 240),
        )
    })
}

/// The errors of the optional reads that fail whole and then pass the rules nothing (an empty list or `None`).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ReadErrors<'a> {
    /// D16's drive health ([`drive_health`]).
    pub health: Option<&'a String>,
    /// D18's power state ([`power_state`]).
    pub power: Option<&'a String>,
    /// D17's free space ([`drive_free`]).
    pub free: Option<&'a String>,
    /// D11's fill levels and long writes ([`crate::advice_drive::drive_writes`]).
    pub drives: Option<&'a String>,
    /// D12's integrated GPU use ([`crate::advice_cpu::igpu_use`]; review 558-correctness-1: apart from D14's).
    pub igpu: Option<&'a String>,
    /// D14's power limits ([`crate::advice_cpu::power_limits`]).
    pub limits: Option<&'a String>,
    /// D15's System log ([`system_log`]; review 558-tests-2).
    pub log: Option<&'a String>,
}

/// Item 558 (BC-3443): the entries of `Telemetry::not_read` for the reads that failed whole (`errors`), so that a rule
/// says that their readings could not be read, never that they are not stored or not recorded, which the empty input
/// a read error passes would say. D19's links are [`links_read_error`].
pub(crate) fn read_errors(errors: ReadErrors<'_>) -> Vec<perfy_analyze::advice::inputs::NotRead> {
    use perfy_analyze::advice::cpu_rules::D14_SERIES;
    use perfy_analyze::advice::crashes::SYSTEM_LOG_READ;
    use perfy_analyze::advice::health::HEALTH_READ;
    use perfy_analyze::advice::inputs::NotRead;
    use perfy_analyze::advice::power_settings::POWER_READ;
    let mut out = Vec::new();
    let mut add = |error: Option<&String>, metrics: &[&str]| {
        if let Some(e) = error {
            let cause = perfy_model::sanitize::text(e, 240);
            out.extend(
                metrics
                    .iter()
                    .map(|metric| NotRead::read_error(metric, "", &cause)),
            );
        }
    };
    add(errors.health, &[HEALTH_READ]);
    add(errors.power, &[POWER_READ]);
    add(errors.free, &["disk.free"]);
    add(errors.drives, &["disk.fill", "disk.write.bytes"]);
    // D12's graphics use and D14's limits, each for its own reader only (review 558-correctness-1). D13's power source
    // keeps the rule's own text for a source not known.
    add(errors.igpu, &["gpu.util.3d"]);
    add(errors.limits, &D14_SERIES);
    add(errors.log, &[SYSTEM_LOG_READ]);
    out
}

/// D17 (item 419): per disk entity with a `disk.free` series (sensors.md §6.3), its model (never the serial) and its
/// free space at the latest readings: the median of its raw readings of the [`FILL_LEVEL_MINUTES`] up to the newest
/// one of the [`FREE_HOURS`] hours before the minute of `now`, in one column per UTC minute, as D11 reads the fill
/// level (`advice_drive::latest_fill`); of an even count the upper middle, so that of two readings one low one does
/// not keep a freed drive judged short. A disk without a raw reading in the window is left out (a store from before
/// item 419 has no such series: not recorded, never 0). BOUND (BC-975): only the series with a sample in the window
/// (`last_ts`; a disk removed long ago keeps its series row) are read, at most [`crate::advice_drive::DRIVES_MAX`]
/// of them, one query each. Item 557 (BC-977): a disk whose newer readings may lie in a stored block of the window that
/// does not decode (the envelope returns its data as a gap) is not passed: its free space is not known, and its series
/// goes to the second list, for the rules (`Telemetry::not_read`: D17 then says that the reading could not be read, not
/// that none was recorded) and the Inputs line.
pub(crate) fn drive_free(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<(Vec<DriveFree>, NotReadSeries), String> {
    const MINUTE_US: i64 = 60_000_000;
    let to = Timestamp::from_micros(now.micros().div_euclid(MINUTE_US).saturating_mul(MINUTE_US));
    let from = Timestamp::from_micros(to.micros().saturating_sub(FREE_HOURS * HOUR_US));
    let columns = u32::try_from(FREE_HOURS.saturating_mul(60)).unwrap_or(u32::MAX);
    let mut out = Vec::new();
    let mut not_read = NotReadSeries::default();
    for e in entries
        .iter()
        .filter(|e| e.metric == "disk.free" && e.last_ts.is_some_and(|t| t >= from))
        .take(crate::advice_drive::DRIVES_MAX)
    {
        let Some(model) = disk_model(&e.entity) else {
            continue;
        };
        checkpoint()?;
        let (r, unread) = crate::advice_reads::query_known(view, e, (from, to), columns)
            .map_err(ctx("disk.free (latest)"))?;
        if r.tier != perfy_store::query::Tier::Raw {
            continue;
        }
        let readings: Vec<(u32, f64)> = r
            .columns
            .iter()
            .filter(|c| c.last.is_finite())
            .map(|c| (c.index, c.last))
            .collect();
        let Some(newest) = readings.iter().map(|(i, _)| *i).max() else {
            not_read.add(&e.metric, &model, &unread);
            continue;
        };
        let after = crate::advice_reads::unread_after(
            &unread,
            from.micros()
                .saturating_add(i64::from(newest).saturating_mul(MINUTE_US)),
        );
        if !after.is_empty() {
            not_read.add(&e.metric, &model, &after);
            continue;
        }
        let oldest = newest.saturating_sub(FILL_LEVEL_MINUTES.saturating_sub(1));
        let mut recent: Vec<f64> = readings
            .iter()
            .filter(|(i, _)| *i >= oldest)
            .map(|(_, b)| *b)
            .collect();
        recent.sort_by(f64::total_cmp);
        if let Some(&bytes) = recent.get(recent.len() / 2) {
            out.push(DriveFree {
                model,
                at: Timestamp::from_micros(
                    from.micros()
                        .saturating_add(i64::from(newest).saturating_mul(MINUTE_US)),
                ),
                bytes,
            });
        }
    }
    Ok((out, not_read))
}

/// 248 (DEC-205, AR-04): how many times a lifetime counter rose between two consecutive samples (`(micros, value)`,
/// time order) at or after `since`, and the time of its last rise in all of `v`. Values that are not finite are
/// skipped; a fall (a reset) is no rise, and a rise counts only above the highest value seen so far, the readings
/// before `since` included, so a transient low reading (746, 0, 746, 751) is one rise, not two (review I1). D-06
/// (item 390): D6 passes the start of its window, so that rises older than [`D6_RISE_DAYS`] days no longer count.
pub(crate) fn counter_rises(v: &[(i64, f64)], since: Timestamp) -> (u32, Option<Timestamp>) {
    let mut rises = 0u32;
    let mut last_at = None;
    let mut highest: Option<f64> = None;
    for (t, x) in v.iter().filter(|(_, x)| x.is_finite()) {
        if highest.is_some_and(|h| *x > h) {
            if *t >= since.micros() {
                rises = rises.saturating_add(1);
            }
            last_at = Some(Timestamp::from_micros(*t));
        }
        highest = Some(highest.map_or(*x, |h| h.max(*x)));
    }
    (rises, last_at)
}

/// 248 (DEC-205): the NET episodes of the telemetry window tagged `tag`, per day.
fn net_episode_days(t: &WorkloadTelemetry, tag: Tag) -> EpisodeDays {
    EpisodeDays::of(
        t.episodes
            .iter()
            .filter(|e| e.resource.kind == ResourceKind::Net && e.tags.contains(tag))
            .map(|e| (e.start, e.end)),
    )
}

/// The day-0 and telemetry advice of the store as of `now`, with a paragraph naming the inputs read.
#[derive(Debug, PartialEq)]
pub struct Evaluation {
    pub day0: Advice,
    pub workload: WorkloadAdvice,
    /// "Inputs (read-only): ..." lines.
    pub inputs: String,
}

/// H1-22: the labelled AI and VM seconds and the `vm_at_cap` seconds of the telemetry window, for the day-0 steps that
/// name WSL or local language models; `None` when the window has no labels (no labels is not "never ran").
fn workload_use(days: &[DayAggregate]) -> Option<WorkloadUse> {
    if days.is_empty() {
        return None;
    }
    let mut u = WorkloadUse::default();
    // 367: the days the labels cover, for texts that name their span.
    let covered: std::collections::BTreeSet<_> = days.iter().map(|d| d.day).collect();
    u.labelled_days = u32::try_from(covered.len()).unwrap_or(u32::MAX);
    for d in days {
        // 432: every labelled second, for the verdicts that state what the labels observed.
        u.labelled_seconds = u.labelled_seconds.saturating_add(d.seconds);
        match d.workload {
            Workload::Ai => u.ai_seconds = u.ai_seconds.saturating_add(d.seconds),
            Workload::Vm => u.vm_seconds = u.vm_seconds.saturating_add(d.seconds),
            Workload::Game => u.game_seconds = u.game_seconds.saturating_add(d.seconds),
            _ => {}
        }
        for (tag, n) in &d.tags {
            if *tag == Tag::VmAtCap {
                u.vm_at_cap_seconds = u.vm_at_cap_seconds.saturating_add(*n);
            }
        }
    }
    Some(u)
}

/// The COMMIT episodes that overlap `[from, to]` (D4's fallback cause, DEC-206).
fn commit_episodes(
    episodes: &[EpisodeSummary],
    from: Timestamp,
    to: Timestamp,
) -> Vec<EpisodeSummary> {
    episodes
        .iter()
        .filter(|e| e.resource.kind == ResourceKind::Commit && e.end >= from && e.start <= to)
        .cloned()
        .collect()
}

/// The NET episodes of the telemetry window tagged `tag`.
fn net_episodes(t: &WorkloadTelemetry, tag: Tag) -> u32 {
    let n = t
        .episodes
        .iter()
        .filter(|e| e.resource.kind == ResourceKind::Net && e.tags.contains(tag))
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The advice as text, with a first paragraph naming the inputs read.
pub fn render(view: &StoreView, now: Timestamp) -> Result<String, String> {
    let e = evaluate(view, now)?;
    Ok(format!(
        "{}\n{}\n{}",
        e.inputs,
        e.day0.render(),
        e.workload.render()
    ))
}

/// What a [`Refresh`] gives the evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refreshed {
    /// The stored snapshot with the facts a user fixes read again now.
    Fresh(perfy_model::inventory::Snapshot),
    /// They were not read again: why (for the Inputs paragraph); the stored snapshot is used.
    Stored(String),
}

/// The facts a [`Refresh`] reads again, as the Inputs paragraph names them.
pub const READ_AGAIN: &str = "the power plan, the V-Cache service and driver, the page file and the machine PATH \
                              (with the agent's latest Game Mode and BitLocker facts)";

/// What the Inputs paragraph says of `.wslconfig` after a refresh (N3L-F07): the service has no user profile, so
/// only the inventory snapshot reads it.
pub const NOT_READ_AGAIN: &str = ".wslconfig as of the snapshot (Refresh does not read it: the service runs without the user's profile)";

/// Reads the facts a user fixes in Windows again (LC-06), given the last stored snapshot. The service's reader
/// (`advice_refresh`) also hands the fresh snapshot to the store, which keeps it, with its change events, when it
/// differs.
pub trait Refresh: Send + Sync {
    /// The snapshot to evaluate with.
    fn refresh(&self, stored: &perfy_model::inventory::Snapshot) -> Refreshed;

    /// The readings still running after their evaluation stopped waiting for them (N3L-F01: at most one), counted
    /// in the threads that a service stop leaves running.
    fn running(&self) -> usize {
        0
    }
}

impl<F> Refresh for F
where
    F: Fn(&perfy_model::inventory::Snapshot) -> Refreshed + Send + Sync,
{
    fn refresh(&self, stored: &perfy_model::inventory::Snapshot) -> Refreshed {
        self(stored)
    }
}

/// Evaluates the day-0 and the telemetry advice over what the store holds as of `now`.
pub fn evaluate(view: &StoreView, now: Timestamp) -> Result<Evaluation, String> {
    evaluate_fresh(view, now, None)
}

/// [`evaluate`] with the volatile facts of the inventory read again by `refresh` (LC-06).
pub fn evaluate_fresh(
    view: &StoreView,
    now: Timestamp,
    refresh: Option<&dyn Refresh>,
) -> Result<Evaluation, String> {
    evaluate_bounded(view, now, refresh, &StressHours::default())
}

/// [`evaluate_fresh`] as of `at` with the Advice worker's memo of sealed process blocks (item 503,
/// [`crate::advice_memo`]): the blocks it kept from earlier evaluations are not read again, and the result is that of
/// [`evaluate_fresh`], except after a kept block was damaged in place under the same identity, which the memo then
/// answers as it read it (until retention deletes the block, the cut below or the byte bound drops it, or the service
/// restarts). First the blocks older than any evaluation reads are dropped: those before
/// [`crate::advice_memo::first_hour_read`] of the earlier of `at` and `now`, the service's clock at the start of the
/// run, so that an evaluation as of a time ahead does not empty the memo of the blocks the next evaluation as of now
/// reads.
pub fn evaluate_kept(
    view: &StoreView,
    at: Timestamp,
    refresh: Option<&dyn Refresh>,
    memo: &std::sync::Arc<crate::advice_memo::StressMemo>,
    now: Timestamp,
) -> Result<Evaluation, String> {
    memo.forget_before(crate::advice_memo::first_hour_read(at.min(now)));
    evaluate_bounded(
        view,
        at,
        refresh,
        &StressHours::with_memo(std::sync::Arc::clone(memo)),
    )
}

/// Item 519 (BC-3329, 519-correctness-2): what the Inputs line of the inventory changes adds for the event rows their
/// read refused (empty without one): "; 2 stored event row(s) since then could not be read (the newest: invalid data:
/// inventory change bits): a change they record may be missing".
fn refused_changes_text(rows: u32, why: Option<&perfy_store::bytes::DecodeError>) -> String {
    match why {
        Some(why) if rows > 0 => format!(
            "; {rows} stored event row(s) since then could not be read (the newest: {why}): a change they record \
             may be missing"
        ),
        _ => String::new(),
    }
}

/// [`evaluate_fresh`] with the evaluation's shared stress-tool hours and their bound of block reads (the tests pass
/// a smaller budget, [`StressHours::with_budget`]).
pub(crate) fn evaluate_bounded(
    view: &StoreView,
    now: Timestamp,
    refresh: Option<&dyn Refresh>,
    stress_hours: &StressHours,
) -> Result<Evaluation, String> {
    let entries = view.series().map_err(ctx("catalogue"))?;
    let stored = view.latest_inventory().map_err(ctx("inventory"))?;
    // N3L-F01: the Inputs paragraph says whether the facts a user fixes were read again, and why not.
    let stored_at = stored.as_ref().map(|s| s.taken_at);
    let (inventory, reading) = match (refresh, stored) {
        (Some(r), Some(s)) => match r.refresh(&s) {
            Refreshed::Fresh(fresh) => {
                let at = fresh.taken_at;
                (Some(fresh), Some(Ok(at)))
            }
            Refreshed::Stored(why) => (Some(s), Some(Err(why))),
        },
        (_, stored) => (stored, None),
    };
    let since = before(now, CHANGE_DAYS * DAY_US);
    // Item 519 (BC-3329, 519-correctness-2): with the rows the read refused, named on the Inputs line of the changes.
    // The read of the cool-start clock (`workload_cmd::cool_start_clock`) reads the newest of these rows again.
    let changes_read = view.events_read(since, now).map_err(ctx("events"))?;
    let changes_refused = refused_changes_text(changes_read.refused, changes_read.reason.as_ref());
    let changes: Vec<ChangeEvent> = changes_read
        .events
        .into_iter()
        .filter_map(|e| match e {
            Event::InventoryChange { ts, key, old, new } => Some(ChangeEvent {
                at: ts,
                key,
                old,
                new,
            }),
            _ => None,
        })
        .collect();
    mark("catalogue, inventory and changes");
    // BOUND: the stress-tool hours are read once for D4, H1-01 and H1-04. N4-COL-01: D4 first, so that the readers
    // before it cannot spend its share of the bound of block reads (STRESS_BLOCKS_MAX).
    let mut memory_read = memory(view, &entries, now, stress_hours)?;
    mark("memory (D4)");
    let (labels, notes) = crate::workload_cmd::telemetry_read(view, now, stress_hours)?;
    // DEC-206: the stored COMMIT episodes of D4's window, its cause when no process row of its seconds was read.
    if let Some(m) = memory_read.summary.as_mut() {
        m.detail.fallback = commit_episodes(&labels.episodes, m.from, m.to);
    }
    // The history lines are optional: a read that fails leaves them out, never the advice, and the Inputs paragraph
    // names the error (an interrupted read ends the evaluation, BC-975).
    let vram = optional(vram_peaks(
        view,
        &entries,
        inventory.as_ref(),
        &labels.sessions,
        &notes.ai_processes,
    ))?;
    mark("VRAM history");
    let x3d = optional(x3d_placement(
        view,
        &entries,
        inventory.as_ref(),
        &labels.sessions,
    ))?;
    mark("X3D placement");
    let listed = optional(game_listed(
        view,
        &entries,
        &labels.sessions,
        &labels.episodes,
    ))?;
    mark("game list");
    let history = StoredHistory {
        vram_peaks: vram.as_ref().map(|v| v.peaks.clone()).unwrap_or_default(),
        x3d: x3d.clone().ok().flatten(),
        game_listed: listed
            .as_ref()
            .ok()
            .and_then(|l| l.as_ref().map(|l| l.games.clone())),
    };
    let network_read = network(view, &entries, now)?;
    let mut network = network_read.summary;
    // Episode counts only when the classifier labelled the window: no labels is not "no episodes".
    if let Some(n) = network.as_mut().filter(|_| !labels.days.is_empty()) {
        n.wifi_degraded_episodes = Some(net_episodes(&labels, Tag::WifiDegraded));
        n.wan_bound_episodes = Some(net_episodes(&labels, Tag::WanBound));
        n.wifi_degraded_days = Some(net_episode_days(&labels, Tag::WifiDegraded));
        n.episodes_window = Some((labels.from, labels.to));
    }
    mark("network");
    // D11's history is optional: a read that fails passes the drives without days and names the error.
    let drive_read = optional(injected(
        "drive_writes",
        crate::advice_drive::drive_writes(view, &entries, inventory.as_ref(), now),
    ))?;
    mark("drive fill and long writes (D11)");
    let drive_writes: Vec<DriveWrites> = match &drive_read {
        Ok(r) => r.drives.clone(),
        Err(_) => crate::advice_drive::listed(&entries)
            .into_iter()
            .map(|(model, _)| DriveWrites {
                model,
                days: Vec::new(),
                latest_fill: None,
                not_read: Vec::new(),
            })
            .collect(),
    };
    // Item 410: D16, D18 and D19 are optional: a read that fails passes nothing and is named below.
    let health_read = optional(injected("drive_health", drive_health(view, &entries, now)))?;
    let power_read = optional(injected("power_state", power_state(view, &entries, now)))?;
    let links_read = optional(wired_links(view, &entries, inventory.as_ref(), now))?;
    // Item 419: D17's free space, optional in the same way.
    let free_read = optional(injected("drive_free", drive_free(view, &entries, now)))?;
    mark("drive health, power settings, wired links and free space (D16 to D19)");
    // Item 530 (BC-977): each line names the samples its read could not read (a stored block that does not decode).
    let health_line = match &health_read {
        // Item 557: every span, those that change nothing D16 reads included.
        Ok((d, not_read)) => {
            // The drives with a reading in the window (a series whose readings are all older counts as none).
            let read = d
                .iter()
                .filter(|d| {
                    [
                        &d.reallocated,
                        &d.pending,
                        &d.uncorrectable,
                        &d.media_errors,
                    ]
                    .iter()
                    .any(|c| c.is_some())
                        || [&d.critical_warning, &d.spare, &d.wear]
                            .iter()
                            .any(|r| r.is_some())
                })
                .count();
            format!(
                "{read} {} with readings{}",
                if read == 1 { "drive" } else { "drives" },
                not_read.all.seconds().suffix()
            )
        }
        Err(e) => format!("read error ({e})", e = said(&e)),
    };
    let power_line = match &power_read {
        Ok((Some(p), unread)) => format!(
            "{}{}",
            match p.saver.or(p.mode) {
                Some(r) => format!("newest reading at {}", crate::format::utc(r.at)),
                None => format!("no reading in the last {POWER_HOURS} h"),
            },
            unread.seconds().suffix()
        ),
        Ok((None, _)) => "no data".to_owned(),
        Err(e) => format!("read error ({e})", e = said(&e)),
    };
    let links_line = match &links_read {
        Ok((l, unread)) => format!(
            "{} {}{}",
            l.len(),
            if l.len() == 1 { "adapter" } else { "adapters" },
            unread.seconds().suffix()
        ),
        Err(e) => format!("read error ({e})", e = said(&e)),
    };
    let free_line = match &free_read {
        Ok((f, unread)) => format!(
            "{} {}{}",
            f.len(),
            if f.len() == 1 { "drive" } else { "drives" },
            unread.seconds().suffix()
        ),
        Err(e) => format!("read error ({e})", e = said(&e)),
    };
    // G-01: the System log as the collector's reader stored it; a read that fails passes none and is named below.
    // Item 504: read in the part that names it (BC-3301).
    let log_read = optional(injected("system_log", system_log(view, now)))?;
    let soc_read = soc_voltage(view, &entries, now)?;
    let (disks, disks_not_read) = disks(view, &entries, now)?;
    // Item 530 (BC-977): the series of these inputs whose samples did not all read, for the rules.
    let mut not_read = memory_read.not_read.entries();
    not_read.extend(soc_read.not_read.entries());
    not_read.extend(disks_not_read.entries());
    // Review 557-correctness-1: D16's counts whose oldest kept readings did not read are flagged so.
    if let Ok((_, unread)) = &health_read {
        not_read.extend(unread.entries());
    }
    not_read.extend(network_read.entries());
    for unread in [
        power_read.as_ref().ok().map(|r| &r.1),
        links_read.as_ref().ok().map(|r| &r.1),
        free_read.as_ref().ok().map(|r| &r.1),
        drive_read.as_ref().ok().map(|r| &r.unread),
    ]
    .into_iter()
    .flatten()
    {
        not_read.extend(unread.entries());
    }
    not_read.extend(links_read_error(links_read.as_ref().err()));
    // Item 558 (BC-3443): the reads that failed whole are readings that could not be read, not readings never stored.
    not_read.extend(read_errors(ReadErrors {
        health: health_read.as_ref().err(),
        power: power_read.as_ref().err(),
        free: free_read.as_ref().err(),
        drives: drive_read.as_ref().err(),
        log: log_read.as_ref().err(),
        ..ReadErrors::default()
    }));
    if let Ok(r) = &drive_read {
        not_read.extend(r.error_entries.iter().cloned());
    }
    let mut telemetry = Telemetry {
        memory: memory_read.summary,
        soc_voltage: soc_read.summary,
        disks,
        drive_writes,
        network,
        system_log: log_read.clone().ok().flatten(),
        workload_use: workload_use(&labels.days),
        drive_health: health_read.map(|r| r.0).unwrap_or_default(),
        power_state: power_read.ok().and_then(|r| r.0),
        wired_links: links_read.map(|r| r.0).unwrap_or_default(),
        drive_free: free_read.map(|r| r.0).unwrap_or_default(),
        not_read,
    };
    mark("SoC voltage, disks and the System log");
    // D12, D13's power source and D14 (CPU-TELEMETRY) are optional, each reader on its own: one that fails passes
    // nothing and is named below (review 558-correctness-1).
    let cpu_read = crate::advice_cpu::cpu_telemetry(view, &entries, inventory.as_ref(), now)?;
    // Item 530: D12, D13 and D14 read the CPU telemetry's samples that could not read from the day-0 telemetry's list
    // (review 530-correctness-2, 530-robustness-2: D13's power source and D14's limits too).
    telemetry.not_read.extend(cpu_read.igpu_not_read.entries());
    telemetry
        .not_read
        .extend(cpu_read.limits_not_read.entries());
    telemetry.not_read.extend(cpu_read.ac_not_read.entries());
    // Item 558 (BC-3443): a read that failed whole is no graphics use or power limit that was not stored.
    telemetry.not_read.extend(read_errors(ReadErrors {
        igpu: cpu_read.errors.igpu.as_ref(),
        limits: cpu_read.errors.limits.as_ref(),
        ..ReadErrors::default()
    }));
    mark("CPU telemetry (D12, D14)");
    let facts = PlatformFacts::builtin();
    let advice = advice::evaluate_with(
        &Inputs {
            now,
            inventory: inventory.as_ref(),
            changes: &changes,
            telemetry: &telemetry,
            facts: &facts,
        },
        &cpu_read.telemetry,
    );
    mark("day-0 rules");
    let mut out = String::from("Inputs (read-only):\n");
    out.push_str(&match (&inventory, stored_at) {
        (Some(s), Some(stored_at)) => format!(
            "  inventory snapshot of {} ({} items){}\n",
            crate::format::utc(stored_at),
            s.items().len(),
            match &reading {
                None => String::new(),
                Some(Ok(at)) => format!(
                    "; {READ_AGAIN} read again at {}; {NOT_READ_AGAIN}",
                    crate::format::utc(*at)
                ),
                Some(Err(why)) => {
                    format!(
                        "; the facts a user fixes were not read again ({why})",
                        why = said(&why)
                    )
                }
            }
        ),
        _ => "  no inventory snapshot\n".to_owned(),
    });
    out.push_str(&format!(
        "  {} inventory change {} since {}{changes_refused}\n",
        changes.len(),
        if changes.len() == 1 {
            "event"
        } else {
            "events"
        },
        crate::format::utc(since)
    ));
    // Item 530 (BC-977): the memory samples that did not read, left out.
    out.push_str(&format!(
        "  memory over the last {MEMORY_DAYS} days: {}{}\n",
        telemetry
            .memory
            .map_or("no data".to_owned(), |m| format!("{} s", m.seconds)),
        memory_read.not_read.seconds().suffix()
    ));
    // Item 559 (BC-820): the optional lines, written only for what a read left out, did not read or did not check,
    // go after the other lines, just before the platform facts line, so that the reply's cap of Inputs lines cuts
    // them first (`ipc::advice_wire::inputs_lines` cuts from the last line back, keeping the platform facts line,
    // the D16-D19 line and the lines read back in place). Before, the stress-tool lines followed the memory line and
    // the samples not read the drive and network lines, so the cap cut the peak VRAM, parked flags, Windows game list
    // and System log lines and kept them.
    let mut optional = String::new();
    if let Some(e) = &memory_read.read_error {
        optional.push_str(&format!(
            "  stress tools: {} high-commit seconds unknown, their process rows did not read ({e})\n",
            memory_read.unreadable
        , e = said(&e)));
    }
    optional.push_str(&labels_line(
        memory_read.labels_error.as_deref(),
        memory_read.labels_left_out_cause.as_deref(),
        memory_read.labels_days_left_out,
    ));
    if memory_read.not_checked > 0 {
        optional.push_str(&format!(
            "  stress tools: {} high-commit seconds not checked (process rows read for {} h, at most \
             {STRESS_HOURS_MAX})\n",
            memory_read.not_checked, memory_read.stress_hours
        ));
    }
    optional.push_str(&stress_bound_line(stress_hours));
    // BC-3238: a line for an input the PC does not have (an AMD processor's SoC voltage, a V-Cache CCD's parked flags)
    // is not written; data that was read is written whatever the inventory says.
    let applies = InputsApply::of(inventory.as_ref());
    if applies.amd || telemetry.soc_voltage.is_some() || !soc_read.not_read.is_empty() {
        out.push_str(&format!(
            "  SoC voltage over the last {SOC_DAYS} days: {}{}\n",
            telemetry
                .soc_voltage
                .map_or("no data".to_owned(), |s| format!("{} s", s.seconds)),
            soc_read.not_read.seconds().suffix()
        ));
    }
    out.push_str(&format!(
        "  disks with health series: {}{}\n",
        telemetry.disks.len(),
        disks_not_read.all.seconds().suffix()
    ));
    out.push_str(&format!(
        "  drives with a stored write rate: {}; {}\n",
        telemetry.drive_writes.len(),
        match &drive_read {
            Err(e) => format!("fill level and long writes: read error ({e})", e = said(&e)),
            // Item 557 (BC-977): the data its envelopes could not read, last.
            Ok(r) => format!(
                "fill level on {} drive-days of the last {} days, long writes read on {} of them (at most {}){}{}{}{}{}",
                r.fill_days,
                crate::advice_drive::DRIVE_DAYS,
                r.write_days,
                crate::advice_drive::DRIVE_WRITE_DAYS_MAX,
                if r.not_read > 0 {
                    format!(", {} not read", r.not_read)
                } else {
                    String::new()
                },
                // FILL-HARDEN (I2): drives beyond the bound.
                if r.drives_not_read > 0 {
                    format!(
                        "; {} drives beyond the first {} not read",
                        r.drives_not_read,
                        crate::advice_drive::DRIVES_MAX
                    )
                } else {
                    String::new()
                },
                // FILL-HARDEN (I3): a drive whose history a store error stopped, the first one named.
                match r.errors.as_slice() {
                    [] => String::new(),
                    [one] => format!("; read error on one drive, left without days ({one})", one = said(&one)),
                    [first, rest @ ..] => format!(
                        "; read error on {} drives, left without days ({first}; {} more)",
                        rest.len().saturating_add(1),
                        rest.len()
                    , first = said(&first)),
                },
                // Item 375 (review F02 of 370): a drive whose latest level a store error stopped keeps its days.
                match r.latest_errors.as_slice() {
                    [] => String::new(),
                    [one] => format!(
                        "; latest level not read on one drive, its newest day's highest used ({one})"
                    , one = said(&one)),
                    [first, rest @ ..] => format!(
                        "; latest level not read on {} drives, their newest day's highest used ({first}; {} more)",
                        rest.len().saturating_add(1),
                        rest.len()
                    , first = said(&first)),
                },
                r.unread.seconds().suffix()
            ),
        }
    ));
    out.push_str(&format!(
        "  primary network interface over the last {NETWORK_HOURS} h: {}{}; network episodes from the stored labels\n",
        match telemetry.network.map(|n| n.primary) {
            _ if network_read.primary_not_known => "not known",
            Some(LinkKind::WiFi) => "Wi-Fi",
            Some(_) => "not Wi-Fi",
            None => "no data",
        },
        network_read.not_read.seconds().suffix()
    ));
    // Named only when the store holds them (an integrated GPU with its use, the broker's Intel series) or their
    // read failed: most stores have neither. T5-30: the items by their titles (LC-08), no inventory key.
    let cpu_days = crate::advice_cpu::CPU_DAYS;
    // Item 530 (BC-977): the samples left out of an input that has no line of its own, in one line (review
    // 530-tests-5: one line each pushed the last of the reply's 16 Inputs lines out).
    let mut not_read_parts: Vec<String> = Vec::new();
    // Review 558-correctness-1: each reader of the CPU telemetry is optional on its own; one whose read failed is named
    // in the line of samples not read, with its error, and the others keep their lines.
    {
        let read = &cpu_read;
        // Item 530 (BC-977): each line names the samples its reader could not read, left out.
        let c = &read.telemetry;
        let several = c.igpu_use.len() > 1;
        let igpu_unread = read.igpu_not_read.seconds().suffix();
        for (n, u) in c.igpu_use.iter().enumerate() {
            let which = if several {
                format!(" {}", n.saturating_add(1))
            } else {
                String::new()
            };
            out.push_str(&format!(
                "  integrated GPU{which} over the last {cpu_days} days: {} s in use{igpu_unread}\n",
                u.active_seconds
            ));
        }
        if c.igpu_use.is_empty() {
            not_read_parts.extend(not_read_part(
                &format!("integrated GPU use over the last {cpu_days} days"),
                &read.igpu_not_read.seconds(),
            ));
        }
        // N3F-F05: the seconds with a mask read, 0 (no reason) included, as D14's evidence counts them.
        if let Some(p) = &c.power_limits {
            out.push_str(&format!(
                "  Intel power limits over the last {cpu_days} days (hardware sensors service): {} s with the package registers \
                 read{}\n",
                p.throttle_seconds,
                read.limits_not_read.seconds().suffix()
            ));
        }
        not_read_parts.extend(not_read_part(
            &format!(
                "power source over the last {cpu_days} days{}",
                c.ac.map_or_else(String::new, |a| format!(
                    " ({} s on AC power and {} s on battery read)",
                    a.on_ac_seconds, a.on_battery_seconds
                ))
            ),
            &read.ac_not_read.seconds(),
        ));
        for (what, error) in [
            ("integrated GPU use", &read.errors.igpu),
            ("Intel power limits", &read.errors.limits),
            ("power source", &read.errors.ac),
        ] {
            if let Some(e) = error {
                not_read_parts.push(format!(
                    "{what} over the last {cpu_days} days: read error ({e})",
                    e = said(&e)
                ));
            }
        }
    }
    not_read_parts.extend(crate::workload_cmd::not_read_parts(&notes));
    if !not_read_parts.is_empty() {
        optional.push_str(&format!(
            "  samples not read, left out: {}\n",
            not_read_parts.join("; ")
        ));
    }
    out.push_str(&crate::workload_cmd::inputs_line(&labels));
    // RELABEL (analytics.md §11.3): while seconds of an older classifier version remain in the window.
    if let Some(line) = crate::relabel::inputs_line(
        view,
        before(now, crate::workload_cmd::WORKLOAD_DAYS * DAY_US),
        now,
        crate::workload_cmd::WORKLOAD_DAYS,
    ) {
        out.push_str(&line);
    }
    optional.push_str(&crate::workload_cmd::notes_lines(&notes));
    out.push_str(&crate::workload_cmd::cool_line(&notes.cool));
    out.push_str(&format!(
        "  peak VRAM per main process (gaming sessions) and per AI process (local AI sessions): {}
",
        match vram.as_ref() {
            Err(e) => format!("read error ({e})", e = said(&e)),
            // Item 514 (BC-977): the GAME seconds left out, a block of their VRAM series not decoding.
            Ok(v) => format!(
                "{}{}",
                match v.peaks.len() {
                    0 => "no data".to_owned(),
                    n => format!("{n} process{}", if n == 1 { "" } else { "es" }),
                },
                v.not_read.suffix()
            ),
        }
    ));
    // Only a PC with a V-Cache CCD in the inventory has these inputs, whatever data is stored (BC-3244).
    if applies.vcache {
        out.push_str(&format!(
            "  parked flags of the CCD without V-Cache during gaming sessions: {}\n",
            match &x3d {
                Err(e) => format!("read error ({e})", e = said(&e)),
                Ok(Some(x)) => format!("{}, {} s", x.other_ccd, x.seconds),
                Ok(None) => "no data".to_owned(),
            }
        ));
        out.push_str(&format!(
            "  Windows game list for the misplaced games, while each had the foreground: {}\n",
            match &listed {
                Err(e) => format!("read error ({e})", e = said(&e)),
                // Item 514 (BC-977): the seconds whose list flag did not read, left out; item 575: also those whose
                // foreground did not read.
                Ok(Some(l)) => format!(
                    "{}{}",
                    if l.games.is_empty() {
                        "no data".to_owned()
                    } else {
                        l.games
                            .iter()
                            .take(workload_rules::GAMES_LISTED_SHOWN)
                            .map(|g| {
                                format!(
                                    "{} listed {} s, not listed {} s",
                                    g.image, g.listed, g.not_listed
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    },
                    l.not_read.suffix()
                ),
                Ok(None) => "no data".to_owned(),
            }
        ));
    }
    // G-01: what the System-log reader covered of the last 30 days.
    out.push_str(&match &log_read {
        Err(e) => format!("  System log: read error ({e})\n", e = said(&e)),
        Ok(None) => format!(
            "  System log: not read in the last {SYSTEM_LOG_DAYS} days (no reader, or nothing stored yet)\n"
        ),
        Ok(Some(l)) => format!(
            "  System log from {} to {}: {} event(s) of the kinds read\n",
            crate::format::utc(l.from),
            crate::format::utc(l.to),
            l.days
                .iter()
                .map(|d| u64::from(d.count))
                .fold(0u64, u64::saturating_add)
        ),
    });
    out.push_str(&optional);
    out.push_str(&format!("  {PLATFORM_FACTS_LINE}\n"));
    // Item 410: D16, D18 and D19 by their titles (T5-30), in one line and last. The reply carries at most 16 Inputs
    // lines (`perfy_wire::advice::MAX_INPUTS`): `ipc::advice_wire::inputs_lines` keeps this line, the platform facts
    // line before it and the lines read back in place, and cuts the others from the last one back: first the notes
    // of the events read, which follow the paragraph, then the optional lines written just before the platform facts
    // line (item 559, BC-820). Item 419: D17's free space at the end of the same line.
    out.push_str(&format!(
        "  {} over the last {D16_RISE_DAYS} days: {health_line}; {} (power mode and Energy saver over the last \
         {POWER_HOURS} h): {power_line}; {} (link speed of the network adapters other than Wi-Fi over the last \
         {LINK_HOURS} h): {links_line}; {} (free space of the disks over the last {FREE_HOURS} h): {free_line}\n",
        advice::RuleId::D16.title(),
        advice::RuleId::D18.title(),
        advice::RuleId::D19.title(),
        advice::RuleId::D17.title()
    ));
    let workload = workload_rules::evaluate(&WorkloadInputs {
        now,
        telemetry: &labels,
        day0: Some(&advice),
        inventory: inventory.as_ref(),
        facts: &facts,
        history: Some(&history),
        // N3A-F08: X.power compares the measured limits with Intel's figure for the model.
        power_limits: cpu_read.telemetry.power_limits.as_ref(),
    });
    mark("workload rules");
    Ok(Evaluation {
        day0: advice,
        workload,
        inputs: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // The tests' writers commit without a flush: they check what the store holds, not its durability (BC-3334).
    use crate::analytics::tests::no_flush;

    /// Follow-up of review R447 (F2-a): D8 matches the inventory's placeholder of an account Perfy does not name by
    /// its text, so the collector's and the analyzer's constants are the same words.
    #[test]
    fn the_inventory_and_d8_name_an_unnamed_account_alike() {
        assert_eq!(
            perfy_collect::inventory::OTHER_ACCOUNT,
            perfy_analyze::advice::rules::OTHER_ACCOUNT
        );
    }

    /// Review 575-tests-4: a read error of D4's labels wins over days left out before it: the Inputs line names the
    /// error only, as the labels of the whole window are not read.
    #[test]
    fn a_read_error_of_the_labels_wins_over_their_days_left_out() {
        assert_eq!(
            labels_line(
                Some("labels: disk I/O error"),
                Some("label.workload: the block of ... does not decode"),
                1
            ),
            "  workload labels of the high-commit seconds: read error (labels: disk I/O error)\n"
        );
    }

    /// 367: the labelled days are the distinct UTC days of the window's label rows (several workloads on one day
    /// count once); no row gives no use at all.
    #[test]
    fn the_workload_use_counts_each_labelled_day_once() {
        let row = |workload: Workload, n: u8, seconds: u64| DayAggregate {
            workload,
            day: Date::new(2026, 11, n).expect("valid date"),
            seconds,
            confidence_sum: 0.0,
            confidence_n: 0,
            states: Vec::new(),
            dominant: Vec::new(),
            on: Vec::new(),
            tags: Vec::new(),
            overlaps: None,
        };
        let u = workload_use(&[
            row(Workload::Game, 18, 600),
            row(Workload::Ai, 18, 60),
            row(Workload::Game, 19, 300),
        ])
        .expect("labels");
        assert_eq!((u.labelled_days, u.game_seconds), (2, 900));
        // 432: every labelled second, whatever the workload.
        assert_eq!(u.labelled_seconds, 960);
        assert_eq!(workload_use(&[]), None);
    }

    /// 248 (DEC-205): one rise of a lifetime counter is one event; a reset is no rise; values that are not finite are
    /// skipped.
    #[test]
    fn counter_rises_count_each_increase_between_samples() {
        let all = Timestamp::from_micros(0);
        assert_eq!(counter_rises(&[], all), (0, None));
        assert_eq!(counter_rises(&[(1, 746.0), (2, 746.0)], all), (0, None));
        assert_eq!(
            counter_rises(&[(1, 746.0), (2, 747.0), (3, 747.0)], all),
            (1, Some(Timestamp::from_micros(2)))
        );
        assert_eq!(
            counter_rises(
                &[(1, 5.0), (2, 0.0), (3, f64::NAN), (4, 3.0), (5, 9.0)],
                all
            ),
            (1, Some(Timestamp::from_micros(5)))
        );
        // Review I1: a transient low reading is not a rise when the counter comes back.
        assert_eq!(
            counter_rises(&[(1, 746.0), (2, 0.0), (3, 746.0), (4, 751.0)], all),
            (1, Some(Timestamp::from_micros(4)))
        );
    }

    /// D-06 (item 390): only the rises at or after the window's start count; the last rise is dated over every
    /// reading, and the highest value before the window is kept, so a low reading just before it is no rise in it.
    #[test]
    fn counter_rises_count_only_the_rises_since_the_window_start() {
        let since = Timestamp::from_micros(10);
        // Two rises before the window and none in it: no rise counted, the last one still dated.
        assert_eq!(
            counter_rises(&[(1, 746.0), (2, 747.0), (5, 751.0), (12, 751.0)], since),
            (0, Some(Timestamp::from_micros(5)))
        );
        // One rise before the window, one at its start and one inside it.
        assert_eq!(
            counter_rises(&[(1, 746.0), (5, 747.0), (10, 748.0), (15, 749.0)], since),
            (2, Some(Timestamp::from_micros(15)))
        );
        // A transient low reading just before the window: back to 751 inside it is no rise.
        assert_eq!(
            counter_rises(&[(1, 751.0), (9, 0.0), (11, 751.0)], since),
            (0, None)
        );
    }

    #[test]
    fn disk_models_never_include_the_serial() {
        assert_eq!(
            disk_model("disk/WDC%20WD80EAAZ-00BXBB0/ZA1234AB").as_deref(),
            Some("WDC WD80EAAZ-00BXBB0")
        );
        assert_eq!(
            disk_model("disk/WD_BLACK%20SN850X%202000GB/S6XYZ").as_deref(),
            Some("WD_BLACK SN850X 2000GB")
        );
        assert_eq!(disk_model("net/{guid}"), None);
    }

    /// ADV-H: the VRAM peak of the discrete GPU is read per session and grouped by the session's main process.
    #[test]
    fn vram_peaks_are_grouped_by_the_main_process_of_each_session() {
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const T0: i64 = 1_791_000_000;
        const GIB: f64 = (1u64 << 30) as f64;
        let dir = perfy_testkit::TestDir::new("advice-cmd-vram-peaks");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "slow", 1_000_000).expect("group");
        let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_1&REV_C0\4&1&0&0").expect("gpu");
        let d = metrics::desc("gpu.vram.dedicated", gpu, "pdh").expect("series");
        let vram = w
            .register_series(&d, g, Timestamp::from_secs(T0))
            .expect("register");
        // Seconds 0..100 hold 10 GiB, 100..200 hold 14 GiB, 200..300 hold 8 GiB and one IMPLAUSIBLE 99 GiB.
        for i in 0..300i64 {
            let (gib, flags) = match i {
                0..100 => (10.0, SampleFlags::NONE),
                100..200 => (14.0, SampleFlags::NONE),
                250 => (99.0, SampleFlags::IMPLAUSIBLE),
                _ => (8.0, SampleFlags::NONE),
            };
            w.accept(&GroupFrame {
                group: g,
                tick: Timestamp::from_secs(T0 + i),
                samples: vec![(
                    vram,
                    Sample {
                        value: Some(gib * GIB),
                        flags,
                    },
                )],
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let session = |workload: Workload, from: i64, to: i64, image: &str| SessionSummary {
            workload,
            start: Timestamp::from_secs(T0 + from),
            end: Timestamp::from_secs(T0 + to),
            seconds: u32::try_from(to - from).expect("seconds"),
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: vec![("helper.exe".to_owned(), 0.1), (image.to_owned(), 0.7)],
            fps_p50: None,
            fps_p1: None,
            game: None,
            fps_capped: None,
        };
        let sessions = [
            session(Workload::Game, 0, 100, "game.exe"),
            session(Workload::Game, 100, 200, "game.exe"),
            session(Workload::Game, 200, 300, "other.exe"),
            // BUILD sessions are not read; a session without a main process is left out.
            session(Workload::Build, 0, 100, "cl.exe"),
            SessionSummary {
                top: Vec::new(),
                ..session(Workload::Game, 0, 100, "x")
            },
        ];
        let peaks = vram_peaks(&view, &entries, None, &sessions, &[])
            .expect("peaks")
            .peaks;
        let find = |image: &str| peaks.iter().find(|p| p.image == image).expect("a peak");
        assert_eq!(peaks.len(), 2, "{peaks:?}");
        assert_eq!(
            (find("game.exe").peak_bytes, find("game.exe").sessions),
            (14 << 30, 2)
        );
        assert_eq!(
            (find("other.exe").peak_bytes, find("other.exe").sessions),
            (8 << 30, 1)
        );
        // No GPU series: no peak, no error.
        assert_eq!(
            vram_peaks(&view, &[], None, &sessions, &[]),
            Ok(VramHistory::default())
        );

        // Regression (LE-08, BC-2683): an AI session whose busiest CPU process is Defender is filed under its AI
        // process with that process's own memory, not under MsMpEng.exe with the adapter's 14 GiB; an AI session
        // without an AI process holding GPU memory (CPU inference) is left out, with or without adapter series.
        let ai_sessions = [
            session(Workload::Ai, 100, 200, "MsMpEng.exe"),
            session(Workload::Ai, 200, 300, "ollama.exe"),
        ];
        let processes = [crate::workload_cmd::AiProcess {
            start: Timestamp::from_secs(T0 + 100),
            image: "llama-server.exe".to_owned(),
            local_bytes: 9 << 30,
        }];
        for e in [&entries[..], &[]] {
            let peaks = vram_peaks(&view, e, None, &ai_sessions, &processes)
                .expect("peaks")
                .peaks;
            let got: Vec<(Workload, &str, u64, u32)> = peaks
                .iter()
                .map(|p| (p.workload, p.image.as_str(), p.peak_bytes, p.sessions))
                .collect();
            assert_eq!(
                got,
                [(Workload::Ai, "llama-server.exe", 9 << 30, 1)],
                "{peaks:?}"
            );
        }
    }

    /// X3D-PLACEMENT: the GAME seconds with every logical processor of CCD1 parked, CCD1 being the CCD without
    /// V-Cache by the L3 facts; nothing without a V-Cache CCD.
    #[test]
    fn the_parked_share_of_the_ccd_without_v_cache_is_read_over_game_sessions() {
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::inventory::{Item, Snapshot};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const T0: i64 = 1_791_000_000;
        let dir = perfy_testkit::TestDir::new("advice-cmd-x3d-parked");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "slow", 1_000_000).expect("group");
        let lps: Vec<_> = (16..18u16)
            .map(|lp| {
                let d = metrics::desc(
                    "cpu.parked",
                    EntityKey::cpu_logical(0, 1, lp / 2, lp),
                    "pdh-cpu",
                )
                .expect("series");
                w.register_series(&d, g, Timestamp::from_secs(T0))
                    .expect("register")
            })
            .collect();
        // Seconds 0..60: both parked; 60..80: LP 17 unparked; 80..100: no flag for LP 17 (not counted).
        for i in 0..100i64 {
            let flags = [1.0, if i < 60 { 1.0 } else { 0.0 }];
            let samples = lps
                .iter()
                .zip(flags)
                .enumerate()
                .filter(|(n, _)| *n == 0 || i < 80)
                .map(|(_, (id, v))| {
                    (
                        *id,
                        Sample {
                            value: Some(v),
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect();
            w.accept(&GroupFrame {
                group: g,
                tick: Timestamp::from_secs(T0 + i),
                samples,
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let inventory = |sizes: [u64; 2]| {
            Snapshot::new(
                Timestamp::from_secs(T0),
                (0..2)
                    .map(|c| {
                        Item::new(&format!("cpu.pkg0.ccd{c}.l3_bytes"), &sizes[c].to_string())
                            .expect("item")
                    })
                    .collect(),
            )
            .expect("snapshot")
        };
        let session = |workload: Workload| SessionSummary {
            workload,
            start: Timestamp::from_secs(T0),
            end: Timestamp::from_secs(T0 + 100),
            seconds: 100,
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
            game: None,
            fps_capped: None,
        };
        let sessions = [session(Workload::Game), session(Workload::Build)];
        let x3d = inventory([96 << 20, 32 << 20]);
        let placed = x3d_placement(&view, &entries, Some(&x3d), &sessions)
            .expect("read")
            .expect("a V-Cache CCD");
        assert_eq!(
            placed,
            X3dPlacement {
                other_ccd: "CCD1".to_owned(),
                seconds: 80,
                parked_seconds: 60
            }
        );
        assert_eq!(placed.parked_share(), Some(0.75));
        let symmetric = inventory([32 << 20, 32 << 20]);
        assert_eq!(
            x3d_placement(&view, &entries, Some(&symmetric), &sessions),
            Ok(None)
        );
        assert_eq!(x3d_placement(&view, &entries, None, &sessions), Ok(None));
        // With CCD1 as the V-Cache CCD, CCD0 has no parked series: no measure.
        let swapped = inventory([32 << 20, 96 << 20]);
        assert_eq!(
            x3d_placement(&view, &entries, Some(&swapped), &sessions),
            Ok(None)
        );
    }

    /// A GAME session over `[from, to)` seconds since `t0`.
    fn game(t0: i64, from: i64, to: i64) -> SessionSummary {
        SessionSummary {
            workload: Workload::Game,
            start: Timestamp::from_secs(t0 + from),
            end: Timestamp::from_secs(t0 + to),
            seconds: u32::try_from(to - from).unwrap_or(u32::MAX),
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
            game: None,
            fps_capped: None,
        }
    }

    /// M3 (BC-975): the slices cover the most recent sessions first, at most the bound in all, one hour at most each.
    #[test]
    fn the_read_slices_take_the_most_recent_game_seconds_up_to_the_bound() {
        let h = 3600;
        let sessions = [game(0, 0, 3 * h), game(0, 10 * h, 11 * h + 1800)];
        let refs: Vec<&SessionSummary> = sessions.iter().collect();
        let s = |a: i64, b: i64| (a * 1_000_000, b * 1_000_000);
        assert_eq!(
            recent_slices(&refs, 2 * h),
            [
                s(10 * h, 11 * h),
                s(11 * h, 11 * h + 1800),
                s(2 * h + 1800, 3 * h)
            ]
        );
        let all: i64 = recent_slices(&refs, 100 * h)
            .iter()
            .map(|(a, b)| b - a)
            .sum();
        assert_eq!(all, (4 * h + 1800) * 1_000_000);
        assert!(recent_slices(&refs, 0).is_empty());
        assert!(recent_slices(&[], h).is_empty());
    }

    /// A store with `lps` parked flags of CCD1 (parked on even seconds) over `seconds` seconds from `t0`, and the
    /// inventory that makes CCD0 the V-Cache CCD.
    fn parked_store(
        dir: &perfy_testkit::TestDir,
        t0: i64,
        lps: u16,
        seconds: i64,
    ) -> (StoreView, perfy_model::inventory::Snapshot) {
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::inventory::{Item, Snapshot};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        // Few large commits: a day of 1 Hz frames in 5 s commits takes tens of seconds to write.
        let policy = StagePolicy {
            interval_us: 600_000_000,
            max_pending_samples: 1 << 18,
            ..StagePolicy::default()
        };
        let mut w = Writer::new(conn, policy);
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "slow", 1_000_000).expect("group");
        let ids: Vec<_> = (0..lps)
            .map(|i| {
                let lp = 16 + i;
                let key = EntityKey::cpu_logical(0, 1, lp / 2, lp);
                let d = metrics::desc("cpu.parked", key, "pdh-cpu").expect("series");
                w.register_series(&d, g, Timestamp::from_secs(t0))
                    .expect("register")
            })
            .collect();
        for t in 0..seconds {
            let value = Some(if t % 2 == 0 { 1.0 } else { 0.0 });
            w.accept(&GroupFrame {
                group: g,
                tick: Timestamp::from_secs(t0 + t),
                samples: ids
                    .iter()
                    .map(|id| {
                        (
                            *id,
                            Sample {
                                value,
                                flags: SampleFlags::NONE,
                            },
                        )
                    })
                    .collect(),
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        let items = (0..2u64)
            .map(|c| {
                let bytes = if c == 0 { 96u64 << 20 } else { 32 << 20 };
                Item::new(&format!("cpu.pkg0.ccd{c}.l3_bytes"), &bytes.to_string()).expect("item")
            })
            .collect();
        let inventory = Snapshot::new(Timestamp::from_secs(t0), items).expect("snapshot");
        (
            StoreView::open(&dir.join("perfy.db")).expect("view"),
            inventory,
        )
    }

    /// M3 (BC-975): a heavy gamer's history (300 GAME sessions over 600 h, the last 21 h with 8 parked flags each
    /// second) reads only the most recent 20 h, within the 5 s query time-out in a debug build: of CPU time of the
    /// reading thread, which waiting for a processor on a loaded machine does not add to (BC-1050, FLAKY-LOAD).
    #[test]
    fn the_x3d_read_of_a_heavy_gamer_is_capped_and_bounded_in_time() {
        const T0: i64 = 1_791_000_000;
        let h = 3600;
        let dir = perfy_testkit::TestDir::new("advice-cmd-x3d-heavy");
        let data_from = 579 * h;
        let (view, inventory) = parked_store(&dir, T0 + data_from, 8, 21 * h);
        let entries = view.series().expect("catalogue");
        let sessions: Vec<SessionSummary> = (0..300)
            .map(|i| game(T0, i * 2 * h, (i + 1) * 2 * h))
            .collect();
        let cpu = || perfy_win::sched::thread_cpu_time_us().expect("thread CPU time");
        let cpu0 = cpu();
        let started = std::time::Instant::now();
        let x3d = x3d_placement(&view, &entries, Some(&inventory), &sessions)
            .expect("read")
            .expect("a V-Cache CCD");
        let listed = game_listed(&view, &entries, &sessions, &[]).expect("read");
        let used = std::time::Duration::from_micros(cpu().saturating_sub(cpu0));
        eprintln!("X3D read: {:?} ({used:?} of CPU)", started.elapsed());
        assert_eq!(
            (x3d.seconds, x3d.parked_seconds),
            (20 * 3600, 10 * 3600),
            "the most recent 20 h only"
        );
        assert_eq!(listed, None, "no game list series");
        assert!(
            used < std::time::Duration::from_secs(5),
            "the X3D read took {used:?} of CPU"
        );
    }

    /// M3 (BC-975): an interrupted job ends the X3D read with an error, and `optional` passes it on instead of
    /// reading it as "no data"; another read error is kept for the Inputs paragraph.
    #[test]
    fn an_interrupted_x3d_read_ends_the_evaluation() {
        const T0: i64 = 1_791_000_000;
        let dir = perfy_testkit::TestDir::new("advice-cmd-x3d-interrupt");
        let (view, inventory) = parked_store(&dir, T0, 2, 120);
        let entries = view.series().expect("catalogue");
        let sessions = [game(T0, 0, 120)];
        let interrupt = perfy_store::interrupt::Interrupt::new();
        interrupt.interrupt();
        let read = perfy_store::interrupt::scope(&interrupt, || {
            optional(x3d_placement(&view, &entries, Some(&inventory), &sessions))
        });
        assert!(read.is_err(), "{read:?}");
        assert_eq!(
            optional::<()>(Err("disk I/O error".to_owned())),
            Ok(Err("disk I/O error".to_owned()))
        );
    }

    /// M3 (BC-975): D4 loads the process rows of at most 48 hours; a second of another hour is "not checked".
    #[test]
    fn the_stress_check_loads_at_most_the_bound_of_hours() {
        let dir = perfy_testkit::TestDir::new("advice-cmd-stress-hours");
        drop(
            perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
                .expect("open"),
        );
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let mut stress = StressSeconds::new(|h| stress_hour(&view, h).map(Some));
        let hour = |n: i64| 1_791_000_000_000_000 + n * HOUR_US;
        for n in 0..STRESS_HOURS_MAX as i64 {
            assert!(matches!(stress.at(hour(n)), Ok(Stress::None)), "hour {n}");
        }
        assert!(
            matches!(stress.at(hour(0) + 5), Ok(Stress::None)),
            "a loaded hour"
        );
        assert!(matches!(
            stress.at(hour(STRESS_HOURS_MAX as i64)),
            Ok(Stress::NotChecked)
        ));
        assert_eq!(stress.hours_read(), STRESS_HOURS_MAX);
    }

    /// X3D-PLACEMENT (M2, BC-976): the listing is counted per misplaced game and only while that game has the
    /// foreground: seconds with another window focused, unknown seconds (no value) and the sessions of a game
    /// without `x3d_misplaced` are not counted; nothing without the series.
    #[test]
    fn the_game_listing_counts_each_misplaced_game_while_it_has_the_foreground() {
        use perfy_analyze::advice::workload_rules::ResourceRef;
        use perfy_analyze::label::Tags;
        use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_model::process::{
            Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
        };
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const T0: i64 = 1_791_000_000;
        let row = |pid: u64, image: &str| ProcessRow {
            pid,
            create_time: pid as i64,
            parent_pid: 4,
            image: std::sync::Arc::from(image),
            cpu_time: Some(156_250),
            working_set: 1 << 30,
            private_bytes: 1 << 30,
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            threads: 4,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        };
        let dir = perfy_testkit::TestDir::new("advice-cmd-game-listed");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = crate::analytics::ANALYSED_GROUP;
        w.register_group(g, "fast", 1_000_000).expect("group");
        let d = metrics::desc("session.game_listed", EntityKey::system(), "agent").expect("series");
        let id = w
            .register_series(&d, g, Timestamp::from_secs(T0))
            .expect("register");
        // Session 1 (misplaced, game.exe), 0..100: game.exe has the foreground on 0..40 (listed 0..30, not listed
        // 30..40) and 60..100 (no value 60..70, listed 70..100); the browser has it on 40..60 (not listed, not
        // counted). Session 2 (other.exe, not misplaced), 100..200: not listed, not counted.
        for i in 0..200i64 {
            let game_fg = matches!(i, 0..40 | 60..100);
            let (fg, value) = match i {
                0..30 | 70..100 => (1000, Some(1.0)),
                30..40 => (1000, Some(0.0)),
                40..60 => (2000, Some(0.0)),
                60..70 => (1000, None),
                _ => (3000, Some(0.0)),
            };
            assert_eq!(game_fg, fg == 1000);
            let tick = Timestamp::from_secs(T0 + i);
            let section = ProcessSection {
                group: g,
                tick,
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows: vec![
                        row(1000, "Game.exe"),
                        row(2000, "browser.exe"),
                        row(3000, "other.exe"),
                    ],
                    other: OtherBucket {
                        processes: 10,
                        cpu_time: 0,
                        private_bytes: 0,
                        io_bytes: 0,
                    },
                    foreground: Some((fg, fg as i64)),
                },
            };
            let sample = Sample {
                value,
                flags: if value.is_some() {
                    SampleFlags::NONE
                } else {
                    SampleFlags::STALE
                },
            };
            w.accept_with_processes(
                &GroupFrame {
                    group: g,
                    tick,
                    samples: vec![(id, sample)],
                },
                Some(&section),
            )
            .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let session = |from: i64, to: i64, image: &str| SessionSummary {
            top: vec![(image.to_owned(), 0.8), ("helper.exe".to_owned(), 0.1)],
            ..game(T0, from, to)
        };
        let sessions = [session(0, 100, "game.exe"), session(100, 200, "other.exe")];
        let episodes = [EpisodeSummary {
            resource: ResourceRef::new(ResourceKind::Cpu1T, "CPU"),
            start: Timestamp::from_secs(T0 + 10),
            end: Timestamp::from_secs(T0 + 50),
            sustained: true,
            tags: {
                let mut t = Tags::EMPTY;
                t.insert(Tag::X3dMisplaced);
                t
            },
            workload: Some(Workload::Game),
            top: Vec::new(),
        }];
        assert_eq!(
            game_listed(&view, &entries, &sessions, &episodes),
            Ok(Some(GameList {
                games: vec![GameListedSeconds {
                    image: "game.exe".to_owned(),
                    listed: 60,
                    not_listed: 10
                }],
                not_read: UnreadSeconds::default()
            }))
        );
        assert_eq!(
            game_listed(&view, &entries, &sessions, &[]),
            Ok(Some(GameList::default())),
            "no misplaced game"
        );
        assert_eq!(game_listed(&view, &[], &sessions, &episodes), Ok(None));
    }

    /// L3 (BC-977, follow-up of review 503B-robustness-1): a misplaced game's slice whose sealed process block does
    /// not decode is unknown, never seconds in which the game did not have the foreground. Item 575 (BC-3494): its
    /// seconds are left out and counted apart with the block's cause, in place or moved to quarantine, and the slice
    /// of the game's other session, in the next block, counts. Before, the block failed the read, and the whole list
    /// was left out for as long as the block stayed among the slices read.
    #[test]
    fn an_undecodable_process_block_leaves_out_its_slice_of_the_game_list() {
        use perfy_analyze::advice::workload_rules::ResourceRef;
        use perfy_analyze::label::Tags;
        use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_model::process::{
            Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
        };
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        // 2026-10-03T08:00:00Z: a 4 h block boundary.
        const T0: i64 = 1_791_014_400;
        let dir = perfy_testkit::TestDir::new("advice-cmd-game-listed-undecodable");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = crate::analytics::ANALYSED_GROUP;
        w.register_group(g, "fast", 1_000_000).expect("group");
        let d = metrics::desc("session.game_listed", EntityKey::system(), "agent").expect("series");
        let id = w
            .register_series(&d, g, Timestamp::from_secs(T0))
            .expect("register");
        // game.exe has the foreground and is listed for 100 s in each of two blocks; a tick 4 h later seals the second.
        for i in (0..100i64)
            .chain(4 * 3600..4 * 3600 + 100)
            .chain([8 * 3600])
        {
            let tick = Timestamp::from_secs(T0 + i);
            let section = ProcessSection {
                group: g,
                tick,
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows: vec![ProcessRow {
                        pid: 1000,
                        create_time: 1000,
                        parent_pid: 4,
                        image: std::sync::Arc::from("Game.exe"),
                        cpu_time: Some(156_250),
                        working_set: 1 << 30,
                        private_bytes: 1 << 30,
                        io_read_bytes: Some(0),
                        io_write_bytes: Some(0),
                        threads: 4,
                        max_thread_busy: None,
                        busiest_thread_id: None,
                        saturated_threads: 0,
                        gpu: None,
                        session: None,
                        in_run: false,
                        run_render: false,
                    }],
                    other: OtherBucket::default(),
                    foreground: Some((1000, 1000)),
                },
            };
            let sample = Sample {
                value: Some(1.0),
                flags: SampleFlags::NONE,
            };
            w.accept_with_processes(
                &GroupFrame {
                    group: g,
                    tick,
                    samples: vec![(id, sample)],
                },
                Some(&section),
            )
            .expect("accept");
        }
        w.stage().expect("stage");
        w.connection()
            .execute(
                "UPDATE proc_block SET tick_count = tick_count + 1 WHERE block_start = ?1",
                [T0 * 1_000_000],
            )
            .expect("corrupt");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let sessions = [(0, 100), (4 * 3600, 4 * 3600 + 100)].map(|(a, b)| SessionSummary {
            top: vec![("game.exe".to_owned(), 0.8)],
            ..game(T0, a, b)
        });
        let episodes = [EpisodeSummary {
            resource: ResourceRef::new(ResourceKind::Cpu1T, "CPU"),
            start: Timestamp::from_secs(T0 + 10),
            end: Timestamp::from_secs(T0 + 4 * 3600 + 50),
            sustained: true,
            tags: {
                let mut t = Tags::EMPTY;
                t.insert(Tag::X3dMisplaced);
                t
            },
            workload: Some(Workload::Game),
            top: Vec::new(),
        }];
        let listed = game_listed(&view, &entries, &sessions, &episodes);
        // Item 513 (BC-3401): the daily job's process step moves the block to quarantine; the slice still does not
        // read (before the fix the list read Ok, without the game's seconds).
        let corrupt = view
            .read_procs(
                Timestamp::from_secs(T0),
                Timestamp::from_secs(T0 + 4 * 3600),
            )
            .expect("read")
            .corrupt;
        drop(view);
        assert_eq!(w.quarantine(&corrupt).expect("quarantine"), 1);
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let quarantined = game_listed(&view, &entries, &sessions, &episodes);
        // The games counted, the seconds left out, and whether their cause names the block.
        let read = |r: &Result<Option<GameList>, String>, what: &str| {
            r.as_ref().ok().and_then(Option::as_ref).map(|l| {
                (
                    l.games.clone(),
                    l.not_read.seconds,
                    l.not_read.cause.as_ref().is_some_and(|c| {
                        c.starts_with(&format!(
                            "process rows: the block of 2026-10-03T08:00:00Z does not decode{what}"
                        ))
                    }),
                )
            })
        };
        let expected = Some((
            vec![GameListedSeconds {
                image: "game.exe".to_owned(),
                listed: 100,
                not_listed: 0,
            }],
            100,
            true,
        ));
        assert_eq!(
            (
                read(&listed, " ("),
                read(&quarantined, " and was moved to quarantine (")
            ),
            (expected.clone(), expected),
            "{listed:?} {quarantined:?}"
        );
    }

    /// L3 (BC-977): an hour whose process rows do not read keeps its error; its high seconds are unknown, not peak
    /// candidates, and the Inputs paragraph names them. The day's peak falls to the next second of a readable hour.
    #[test]
    fn a_high_second_in_an_unreadable_hour_is_not_a_peak_candidate() {
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const GIB: f64 = (1u64 << 30) as f64;
        // 06:00 UTC on a day: hour 6 holds the 95 GiB burst, hour 7 a 92 GiB one, the rest 40 GiB.
        // A UTC midnight (1_791_072_000 is a multiple of 86_400).
        let day0: i64 = 1_791_072_000;
        let t0 = day0 + 6 * 3600;
        let dir = perfy_testkit::TestDir::new("advice-cmd-stress-unreadable");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "fast", 1_000_000).expect("group");
        let mut reg = |metric: &str| {
            let d = metrics::desc(metric, EntityKey::memory(), "pdh-mem").expect("series");
            w.register_series(&d, g, Timestamp::from_secs(t0))
                .expect("series")
        };
        let (commit, limit) = (reg("mem.commit"), reg("mem.commit.limit"));
        let sample = |v: f64| Sample {
            value: Some(v * GIB),
            flags: SampleFlags::NONE,
        };
        for i in 0..7200i64 {
            let c = match i {
                100..110 => 95.0,
                3700..3710 => 92.0,
                _ => 40.0,
            };
            w.accept(&GroupFrame {
                group: g,
                tick: Timestamp::from_secs(t0 + i),
                samples: vec![(commit, sample(c)), (limit, sample(100.0))],
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(t0 + 7200);
        let bad_hour = t0.div_euclid(3600);
        let stress = StressSeconds::new(|h| {
            if h == bad_hour {
                Err("process rows: disk I/O error".to_owned())
            } else {
                Ok(Some(HourRows::new()))
            }
        });
        let m = memory_with(&view, &entries, now, stress, &NoHolders).expect("memory");
        let s = m.summary.expect("a summary");
        assert_eq!(
            s.commit_peak_bytes,
            (92.0 * GIB) as u64,
            "the readable hour's peak"
        );
        assert_eq!(
            s.commit_high_seconds, 20,
            "unknown seconds still count as high"
        );
        assert_eq!(
            m.unreadable,
            10 + 10,
            "10 peak candidates walked and 10 high seconds"
        );
        // Item 611 (review 611-robustness-1): the peak candidates apart, for D4's own evidence.
        assert_eq!(s.peak_seconds_unreadable, 10);
        assert_eq!(
            m.read_error.as_deref(),
            Some("process rows: disk I/O error")
        );
        // Every hour readable: the burst of hour 6 is the peak.
        let clean = memory_with(
            &view,
            &entries,
            now,
            StressSeconds::new(|_| Ok(Some(HourRows::new()))),
            &NoHolders,
        )
        .expect("memory");
        assert_eq!(
            clean.summary.expect("a summary").commit_peak_bytes,
            (95.0 * GIB) as u64
        );
        assert_eq!((clean.unreadable, clean.read_error), (0, None));
    }

    /// N4-COL-01 (BC-2686): a day whose peak candidate a bound of process-row reads left unchecked gives no peak and
    /// is counted, never a lower second of that day as its peak (which made a spent bound read as "no pressure").
    #[test]
    fn a_day_whose_peak_candidate_is_not_checked_gives_no_peak() {
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const GIB: f64 = (1u64 << 30) as f64;
        // Two UTC days, 06:00 to 08:00: day 1 has a 95 GiB burst in hour 6; day 2 a 92 GiB burst in hour 6 and a
        // 91 GiB one in hour 7; the rest is 40 GiB of a 100 GiB limit.
        let day0: i64 = 1_791_072_000;
        let dir = perfy_testkit::TestDir::new("advice-cmd-peak-not-checked");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "fast", 1_000_000).expect("group");
        let mut reg = |metric: &str| {
            let d = metrics::desc(metric, EntityKey::memory(), "pdh-mem").expect("series");
            w.register_series(&d, g, Timestamp::from_secs(day0))
                .expect("series")
        };
        let (commit, limit) = (reg("mem.commit"), reg("mem.commit.limit"));
        let sample = |v: f64| Sample {
            value: Some(v * GIB),
            flags: SampleFlags::NONE,
        };
        for day in 0..2i64 {
            let t0 = day0 + day * 86_400 + 6 * 3600;
            for i in 0..7200i64 {
                let c = match (day, i) {
                    (0, 100..110) => 95.0,
                    (1, 100..110) => 92.0,
                    (1, 3700..3710) => 91.0,
                    _ => 40.0,
                };
                w.accept(&GroupFrame {
                    group: g,
                    tick: Timestamp::from_secs(t0 + i),
                    samples: vec![(commit, sample(c)), (limit, sample(100.0))],
                })
                .expect("accept");
            }
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(day0 + 86_400 + 8 * 3600);
        let unchecked = (day0 + 86_400 + 6 * 3600).div_euclid(3600);
        let stress = StressSeconds::new(|h| Ok((h != unchecked).then(HourRows::new)));
        let m = memory_with(&view, &entries, now, stress, &NoHolders).expect("memory");
        let s = m.summary.expect("a summary");
        assert_eq!(
            (s.peak_days, s.peak_days_not_checked),
            (1, 1),
            "day 2's 91 GiB second is not its peak"
        );
        assert_eq!(s.commit_peak_bytes, (95.0 * GIB) as u64, "day 1's peak");
        assert_eq!(
            m.not_checked,
            1 + 10,
            "the walk ends at its first candidate; the 10 high seconds of the hour are not checked either"
        );
    }

    /// N4-DSR-F-02 (BC-2686, delta review F probe P2): with the peaks of two of three days not checked for a stress
    /// tool, the one checked day's peak is no lower bound of the typical peak, as that day may be the one extreme day
    /// (BC-950): day 1 at 95 GiB of a 100 GiB limit for 700 s, days 2 and 3 at 50 GiB, 64 GiB of RAM. D4 gives
    /// insufficient evidence, where it advised a fixed pagefile of at least 39 GiB; with every day checked it says
    /// that the pressure does not recur.
    #[test]
    fn one_checked_day_of_three_gives_d4_no_typical_peak() {
        use perfy_analyze::advice::State;
        use perfy_analyze::advice::rules::{Inv, d4};
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const GIB: f64 = (1u64 << 30) as f64;
        let day0: i64 = 1_791_072_000;
        let dir = perfy_testkit::TestDir::new("advice-cmd-one-checked-day");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "fast", 1_000_000).expect("group");
        let mut reg = |metric: &str| {
            let d = metrics::desc(metric, EntityKey::memory(), "pdh-mem").expect("series");
            w.register_series(&d, g, Timestamp::from_secs(day0))
                .expect("series")
        };
        let (commit, limit, total, available) = (
            reg("mem.commit"),
            reg("mem.commit.limit"),
            reg("mem.total"),
            reg("mem.available"),
        );
        let sample = |v: f64| Sample {
            value: Some(v * GIB),
            flags: SampleFlags::NONE,
        };
        // Three UTC days, 06:00 to 08:00; the rest of each day at 40 GiB.
        for day in 0..3i64 {
            let t0 = day0 + day * 86_400 + 6 * 3600;
            for i in 0..7200i64 {
                let c = match (day, i) {
                    (0, 100..800) => 95.0,
                    (1 | 2, 100..110) => 50.0,
                    _ => 40.0,
                };
                w.accept(&GroupFrame {
                    group: g,
                    tick: Timestamp::from_secs(t0 + i),
                    samples: vec![
                        (commit, sample(c)),
                        (limit, sample(100.0)),
                        (total, sample(64.0)),
                        (available, sample(20.0)),
                    ],
                })
                .expect("accept");
            }
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(day0 + 2 * 86_400 + 8 * 3600);
        let snapshot = perfy_model::inventory::Snapshot::new(
            Timestamp::from_secs(day0),
            vec![
                perfy_model::inventory::Item::new("pagefile.mode", "automatic").expect("item"),
                perfy_model::inventory::Item::new("pagefile.config", "?:\\pagefile.sys")
                    .expect("item"),
                perfy_model::inventory::Item::new("wsl.config", "absent").expect("item"),
            ],
        )
        .expect("snapshot");
        let verdict = |checked: &dyn Fn(i64) -> bool| {
            let stress = StressSeconds::new(|h| Ok(checked(h).then(HourRows::new)));
            let s = memory_with(&view, &entries, now, stress, &NoHolders)
                .expect("memory")
                .summary
                .expect("a summary");
            let t = Telemetry {
                memory: Some(s.clone()),
                ..Telemetry::default()
            };
            (s, d4(Inv(Some(&snapshot)), &t))
        };
        let (all, item) = verdict(&|_| true);
        assert_eq!((all.peak_days, all.peak_days_not_checked), (3, 0));
        assert_eq!(item.state, State::Ok, "{}", item.summary);
        // The hours of days 2 and 3 not checked, as D4's own bound of 48 hours can leave them.
        let day2 = (day0 + 86_400).div_euclid(3600);
        let (one, item) = verdict(&|h| h < day2);
        assert_eq!((one.peak_days, one.peak_days_not_checked), (1, 2));
        assert_eq!(
            (item.state, item.actions.len()),
            (State::InsufficientEvidence, 0),
            "{}",
            item.summary
        );
        assert!(
            item.summary
                .contains("were not checked for a running stress test"),
            "{}",
            item.summary
        );
    }

    /// N4-DSR-F-01 class sweep (BC-2730): a high-commit second whose hour no stress-tool check covered counts apart
    /// (`commit_high_not_checked`), and D4's 60 s do not rest on such seconds. Three days with 15 s at 95 GiB of a
    /// 100 GiB limit in hour 6 (checked: the daily peaks) and 100 s at 95 GiB in hour 7 (not checked) give 345 high
    /// seconds, 300 of them not checked: insufficient evidence, where D4 advised a pagefile change; with every hour
    /// checked, the advice.
    #[test]
    fn high_seconds_not_checked_for_a_stress_tool_count_apart() {
        use perfy_analyze::advice::State;
        use perfy_analyze::advice::rules::{Inv, d4};
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const GIB: f64 = (1u64 << 30) as f64;
        let day0: i64 = 1_791_072_000;
        let dir = perfy_testkit::TestDir::new("advice-cmd-high-not-checked");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "fast", 1_000_000).expect("group");
        let mut reg = |metric: &str| {
            let d = metrics::desc(metric, EntityKey::memory(), "pdh-mem").expect("series");
            w.register_series(&d, g, Timestamp::from_secs(day0))
                .expect("series")
        };
        let (commit, limit, total, available) = (
            reg("mem.commit"),
            reg("mem.commit.limit"),
            reg("mem.total"),
            reg("mem.available"),
        );
        let sample = |v: f64| Sample {
            value: Some(v * GIB),
            flags: SampleFlags::NONE,
        };
        // Three UTC days, 06:00 to 08:00; the rest of each day at 40 GiB.
        for day in 0..3i64 {
            let t0 = day0 + day * 86_400 + 6 * 3600;
            for i in 0..7200i64 {
                let c = match i {
                    100..115 | 3700..3800 => 95.0,
                    _ => 40.0,
                };
                w.accept(&GroupFrame {
                    group: g,
                    tick: Timestamp::from_secs(t0 + i),
                    samples: vec![
                        (commit, sample(c)),
                        (limit, sample(100.0)),
                        (total, sample(64.0)),
                        (available, sample(20.0)),
                    ],
                })
                .expect("accept");
            }
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(day0 + 2 * 86_400 + 8 * 3600);
        // 245: a custom page file of 1 GiB, which D4 may advise on (a page file Windows manages is information unless
        // its limit stays flat at commit).
        let snapshot = perfy_model::inventory::Snapshot::new(
            Timestamp::from_secs(day0),
            vec![
                perfy_model::inventory::Item::new("pagefile.mode", "custom").expect("item"),
                perfy_model::inventory::Item::new("pagefile.config", "C:\\pagefile.sys 1024 2048")
                    .expect("item"),
                perfy_model::inventory::Item::new("wsl.config", "absent").expect("item"),
            ],
        )
        .expect("snapshot");
        let verdict = |checked: &dyn Fn(i64) -> bool| {
            let stress = StressSeconds::new(|h| Ok(checked(h).then(HourRows::new)));
            let s = memory_with(&view, &entries, now, stress, &NoHolders)
                .expect("memory")
                .summary
                .expect("a summary");
            let t = Telemetry {
                memory: Some(s.clone()),
                ..Telemetry::default()
            };
            (s, d4(Inv(Some(&snapshot)), &t))
        };
        let (all, item) = verdict(&|_| true);
        assert_eq!(
            (all.commit_high_seconds, all.commit_high_not_checked),
            (345, 0)
        );
        assert_eq!(item.state, State::Advised, "{}", item.summary);
        let (part, item) = verdict(&|h| h.rem_euclid(24) != 7);
        assert_eq!(
            (
                part.commit_high_seconds,
                part.commit_high_not_checked,
                part.peak_days
            ),
            (345, 300, 3)
        );
        assert_eq!(
            (item.state, item.actions.len()),
            (State::InsufficientEvidence, 0),
            "{}",
            item.summary
        );
    }

    /// LC-07: the RAM of the summary is the size Windows sees now (the latest `mem.total` of the window), not the
    /// largest of the days before a change took memory away: D12 and Now must state the same figure.
    #[test]
    fn the_ram_of_the_summary_is_the_latest_total_of_the_window() {
        use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        // Sizes the store keeps exactly (it holds single precision).
        let (before, now_size) = (f64::from(66_093_842_000_f32), f64::from(65_938_653_000_f32));
        let t0: i64 = 1_791_072_000;
        let dir = perfy_testkit::TestDir::new("advice-cmd-ram-latest");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = GroupId(1);
        w.register_group(g, "fast", 1_000_000).expect("group");
        let mut reg = |metric: &str| {
            let d = metrics::desc(metric, EntityKey::memory(), "pdh-mem").expect("series");
            w.register_series(&d, g, Timestamp::from_secs(t0))
                .expect("series")
        };
        let (commit, limit, total) = (reg("mem.commit"), reg("mem.commit.limit"), reg("mem.total"));
        let sample = |v: f64| Sample {
            value: Some(v),
            flags: SampleFlags::NONE,
        };
        for i in 0..600i64 {
            // The first half reads the larger size, the second half the smaller one; the last second has no
            // usable total, which must not turn the figure into 0.
            let size = if i < 300 { before } else { now_size };
            let mut samples = vec![(commit, sample(1.0e10)), (limit, sample(1.0e11))];
            if i < 599 {
                samples.push((total, sample(size)));
            }
            w.accept(&GroupFrame {
                group: g,
                tick: Timestamp::from_secs(t0 + i),
                samples,
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(t0 + 600);
        let m = memory_with(
            &view,
            &entries,
            now,
            StressSeconds::new(|_| Ok(Some(HourRows::new()))),
            &NoHolders,
        )
        .expect("memory");
        assert_eq!(m.summary.expect("a summary").ram_bytes, now_size as u64);
    }

    #[test]
    fn samples_are_joined_on_their_ticks() {
        let ticks = [(1, 0.0), (2, 0.0), (4, 0.0)];
        let series = [(0, 9.0), (2, 2.0), (3, 3.0), (4, 4.0)];
        assert_eq!(at_ticks(&ticks, &series), [None, Some(2.0), Some(4.0)]);
    }

    /// Item 254: the UTC days of a window cover it exactly and in order, cut at the midnights between its ends; a
    /// window that is empty or reversed has none, and a time before 1970 is cut at midnights as well.
    #[test]
    fn the_utc_days_of_a_window_cover_it_exactly() {
        let at = Timestamp::from_micros;
        let days = |from: i64, to: i64| -> Vec<(i64, i64)> {
            utc_days(at(from), at(to))
                .map(|(a, b)| (a.micros(), b.micros()))
                .collect()
        };
        let d0 = 20_000 * DAY_US;
        assert_eq!(
            days(d0 + 18 * HOUR_US, d0 + 3 * DAY_US + 6 * HOUR_US),
            [
                (d0 + 18 * HOUR_US, d0 + DAY_US),
                (d0 + DAY_US, d0 + 2 * DAY_US),
                (d0 + 2 * DAY_US, d0 + 3 * DAY_US),
                (d0 + 3 * DAY_US, d0 + 3 * DAY_US + 6 * HOUR_US),
            ]
        );
        assert_eq!(days(d0 + 1, d0 + 2), [(d0 + 1, d0 + 2)], "inside one day");
        assert_eq!(days(d0, d0 + DAY_US), [(d0, d0 + DAY_US)], "a whole day");
        assert_eq!(days(d0, d0), [], "an empty window");
        assert_eq!(days(d0 + 5, d0), [], "a reversed window");
        assert_eq!(
            days(-DAY_US - 1, 1),
            [(-DAY_US - 1, -DAY_US), (-DAY_US, 0), (0, 1)],
            "before 1970"
        );
        // A window of 30 days and one microsecond, as the readers ask: 31 parts that join without a gap.
        let window = days(d0 + 7 * HOUR_US, d0 + 7 * HOUR_US + 30 * DAY_US + 1);
        assert_eq!(window.len(), 31);
        assert!(window.windows(2).all(|p| p[0].1 == p[1].0), "{window:?}");
        assert_eq!(
            (window.first().map(|p| p.0), window.last().map(|p| p.1)),
            (
                Some(d0 + 7 * HOUR_US),
                Some(d0 + 7 * HOUR_US + 30 * DAY_US + 1)
            )
        );
    }

    /// D4's memory read as it was before item 254: every series over the whole window at once. The reference of
    /// the day-by-day read ([`memory_with`]).
    fn memory_with_whole_window<F: FnMut(i64) -> Result<Option<HourRows>, String>>(
        view: &StoreView,
        entries: &[SeriesEntry],
        now: Timestamp,
        mut stress: StressSeconds<F>,
        holders: &dyn Holders,
    ) -> Result<MemoryRead, String> {
        let from = before(now, MEMORY_DAYS * DAY_US);
        let to = Timestamp::from_micros(now.micros().saturating_add(1));
        // The reference reads stores whose blocks all decode (item 530's spans are left aside).
        let read = |metric: &str| -> Result<Vec<(i64, f64)>, String> {
            match find(entries, metric, "mem") {
                Some(e) => values(view, e, from, to).map(|(v, _)| v),
                None => Ok(Vec::new()),
            }
        };
        let commit = read("mem.commit")?;
        let limit = at_ticks(&commit, &read("mem.commit.limit")?);
        let total = read("mem.total")?;
        let available = read("mem.available")?;
        let pagefile = read("mem.pagefile.usage")?;
        // DEC-206: the workload labels of the high seconds, an optional input (a read that fails leaves them out).
        // I3: a read that fails is named in the Inputs paragraph and in D4's missing inputs.
        let (labels, labels_error): (Vec<(i64, f64)>, Option<String>) =
            match find(entries, "label.workload", "sys") {
                Some(e) => match optional(values(view, e, from, to).map(|(v, _)| v))? {
                    Ok(v) => (v, None),
                    Err(e) => (Vec::new(), Some(e)),
                },
                None => (Vec::new(), None),
            };
        // LC-07: the RAM Windows sees now, the latest usable reading of the window, as the Now tile and Components show
        // it. The largest of the 30 days would state a size the machine had before a firmware or integrated-graphics
        // change took memory away.
        let ram = total
            .iter()
            .rev()
            .map(|p| p.1)
            .find(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0);
        // Seconds with a commit value, a positive limit and finite numbers: (tick in µs, commit, limit).
        let seconds_in: Vec<(i64, f64, f64)> = commit
            .iter()
            .zip(&limit)
            .filter_map(|(&(t, c), l)| {
                let l = (*l)?;
                (l > 0.0 && l.is_finite() && c.is_finite()).then_some((t, c, l))
            })
            .collect();
        if seconds_in.is_empty() {
            return Ok(MemoryRead::default());
        }
        // DEC-206: the high seconds whose holders the reads of process rows keep, told before the first read.
        let mut wanted = SecondSet::new(
            from.micros().div_euclid(1_000_000),
            to.micros().div_euclid(1_000_000).saturating_add(1),
        );
        for &(t, c, l) in &seconds_in {
            if c / l >= HIGH_RATIO {
                wanted.insert(t.div_euclid(1_000_000));
            }
        }
        holders.want(wanted);
        let seconds = seconds_in.len() as u64;
        let mut stress_best: Option<(f64, CommitHolder)> = None;
        let (mut not_checked, mut unreadable, mut peak_unreadable) = (0u64, 0u64, 0u64);
        // N4-COL-01 (BC-2686): days whose walk met a candidate a bound left unchecked.
        let mut days_not_checked = 0u32;
        // The peak of each UTC day without the stress-tool seconds: walk the day's seconds from the highest commit
        // down to the first second without a stress tool. A candidate not checked ends the walk with no peak: a lower
        // second of the day would understate it.
        let mut by_day: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
        for (i, s) in seconds_in.iter().enumerate() {
            by_day.entry(s.0.div_euclid(DAY_US)).or_default().push(i);
        }
        let full_days = by_day.values().any(|d| d.len() as u64 >= DAY_MIN_SECONDS);
        let mut peaks: Vec<(i64, f64, f64)> = Vec::new();
        for mut day in by_day.into_values() {
            if full_days && (day.len() as u64) < DAY_MIN_SECONDS {
                continue;
            }
            day.sort_by(|&a, &b| seconds_in[b].1.total_cmp(&seconds_in[a].1));
            for i in day {
                let (t, c, l) = seconds_in[i];
                match stress.at(t)? {
                    Stress::Tool(tool) => note_stress(&mut stress_best, c, tool),
                    Stress::None => {
                        peaks.push((t, c, l));
                        break;
                    }
                    // Whether a stress tool ran is not known: the day's peak is not known either.
                    Stress::NotChecked => {
                        not_checked += 1;
                        days_not_checked = days_not_checked.saturating_add(1);
                        break;
                    }
                    // L3: not a peak candidate; the day's peak falls to the next second of a readable hour.
                    Stress::Unreadable => {
                        unreadable += 1;
                        peak_unreadable += 1;
                    }
                }
            }
        }
        // The high seconds, after the peak walk: the peaks have the first claim on the hours of process rows. N4-DSR-F-01
        // (BC-2730): a high second whose hour was not checked or did not read counts as high, and apart.
        let (mut high, mut stress_high, mut high_not_checked) = (0u64, 0u64, 0u64);
        let mut fold = DetailFold::default();
        let mut label_at = 0usize;
        for &(t, c, l) in &seconds_in {
            if c / l < HIGH_RATIO {
                continue;
            }
            let counted = match stress.at(t)? {
                Stress::Tool(tool) => {
                    stress_high += 1;
                    note_stress(&mut stress_best, c, tool);
                    false
                }
                Stress::None => true,
                Stress::NotChecked => {
                    high_not_checked += 1;
                    not_checked += 1;
                    true
                }
                Stress::Unreadable => {
                    high_not_checked += 1;
                    unreadable += 1;
                    true
                }
            };
            if !counted {
                continue;
            }
            high += 1;
            // The label of the second, when the label series was read (both in time order).
            let label = (!labels.is_empty()).then(|| {
                while labels.get(label_at).is_some_and(|p| p.0 < t) {
                    label_at = label_at.saturating_add(1);
                }
                labels
                    .get(label_at)
                    .filter(|p| p.0 == t)
                    .and_then(|p| u8::try_from(p.1 as i64).ok())
                    .and_then(Workload::from_code)
            });
            fold.second(t, c, l, label);
        }
        // DEC-206: the holders kept for the hours of the high seconds (the stress-tool seconds are not among them).
        let mut held = HourHolders::default();
        for h in &fold.hours {
            if let Some(x) = holders.of_hour(*h) {
                held.add(&x);
            }
        }
        // 245: the seconds with available memory below 10 % of the RAM, per day and as runs of consecutive seconds.
        let mut low_days: BTreeMap<Date, u64> = BTreeMap::new();
        let mut low_runs = Runs::new(RUN_GAP_SECONDS);
        for &(t, a) in &available {
            if ram > 0.0 && a.is_finite() && a < 0.1 * ram {
                let n = low_days
                    .entry(Date::of(Timestamp::from_micros(t)))
                    .or_insert(0);
                *n = n.saturating_add(1);
                low_runs.second(t.div_euclid(1_000_000));
            }
        }
        let detail = CommitDetail {
            high_days: fold.days.into_iter().collect(),
            episodes: fold.runs.map(Runs::finish).unwrap_or_default(),
            holders: held.images.into_values().collect(),
            holder_seconds: held.seconds,
            labels: fold.labels.into_iter().collect(),
            labels_not_read: 0,
            labels_unread: labels_error.is_some(),
            labels_days_left_out: Vec::new(),
            fallback: Vec::new(),
            limit_growths: limit_growths(&seconds_in),
            limit_high_max_bytes: fold.limit_max as u64,
            flat_at_limit_seconds: fold.flat_max,
            low_available_days: low_days.into_iter().collect(),
            low_available: low_runs.finish(),
        };
        peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
        // DEC-142: the second-highest daily peak, the highest when one day only has data. N4-DSR-F-02: with days not
        // checked, D4 concludes nothing from one checked day's peak (`MemorySummary::peak_days_not_checked`).
        let typical = peaks.get(1).or(peaks.first()).copied();
        let first = commit.first().map_or(from.micros(), |p| p.0);
        let last = commit.last().map_or(now.micros(), |p| p.0);
        // Every second had a stress tool: no typical peak (0), the last limit keeps the ratio defined.
        let (peak_t, peak_commit, peak_limit) =
            typical.unwrap_or((last, 0.0, seconds_in.last().map_or(0.0, |s| s.2)));
        let summary = Some(MemorySummary {
            from: Timestamp::from_micros(first),
            to: Timestamp::from_micros(last),
            seconds,
            ram_bytes: ram as u64,
            commit_peak_bytes: peak_commit as u64,
            commit_limit_at_peak_bytes: peak_limit as u64,
            peak_days: u32::try_from(peaks.len()).unwrap_or(u32::MAX),
            peak_days_not_checked: days_not_checked,
            peak_seconds_unreadable: peak_unreadable,
            peak_holder: typical.and_then(|_| holder_at(view, peak_t)),
            commit_high_seconds: high,
            commit_high_not_checked: high_not_checked,
            stress: stress_best.map(|(c, tool)| StressCommit {
                commit_bytes: c as u64,
                high_seconds: stress_high,
                tool,
            }),
            // H1-15: no usable sample is "not measured", never the size of the RAM.
            available_min_bytes: available
                .iter()
                .map(|p| p.1)
                .filter(|v| v.is_finite())
                .reduce(f64::min)
                .map(|v| v.clamp(0.0, ram.max(0.0)) as u64),
            physical_pressure_seconds: available
                .iter()
                .filter(|p| ram > 0.0 && p.1 < 0.1 * ram)
                .count() as u64,
            pagefile_usage_peak: pagefile.iter().map(|p| p.1).reduce(f64::max),
            detail,
        });
        Ok(MemoryRead {
            summary,
            stress_hours: stress.hours_read(),
            not_checked,
            unreadable,
            read_error: stress.error().map(str::to_owned),
            labels_error,
            not_read: NotReadSeries::default(),
            ..MemoryRead::default()
        })
    }

    /// Item 254 (P-F01): D4's memory read one UTC day at a time gives the summary of the read of the whole window,
    /// on 6 seeded stores of nine days sampled every minute: commit runs at 90 % and more that cross midnights, a
    /// commit limit that rises under them, low available memory, the RAM that changes, pagefile use, labels on part
    /// of the samples, samples missing in every series, and process rows that name a stress tool, do not read or
    /// are beyond the bound in some hours. The window starts and ends inside a day.
    #[test]
    fn the_memory_read_day_by_day_equals_the_read_of_the_window() {
        use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const GIB: f64 = (1u64 << 30) as f64;
        const STEP: i64 = 60;
        const DAYS: i64 = 9;
        let day0: i64 = 1_791_072_000;
        // The process rows of an hour: a stress tool in the minutes divisible by 4 of every third hour, a read
        // error every seventh hour, beyond the evaluation's bound every eleventh.
        fn rows(hour: i64) -> Result<Option<HourRows>, String> {
            if hour.rem_euclid(7) == 0 {
                return Err("process rows: injected fault".to_owned());
            }
            if hour.rem_euclid(11) == 0 {
                return Ok(None);
            }
            let mut rows = HourRows::new();
            if hour.rem_euclid(3) == 0 {
                for minute in (0..60i64).step_by(4) {
                    rows.insert(
                        hour * 3600 + minute * 60,
                        CommitHolder {
                            image: "prime95.exe".to_owned(),
                            bytes: 1 << 30,
                        },
                    );
                }
            }
            Ok(Some(rows))
        }
        let mut high_seconds = 0u64;
        perfy_testkit::check("d4-day-by-day", 6, |rng, case| {
            let dir = perfy_testkit::TestDir::new(&format!("advice-cmd-d4-day-by-day-{case}"));
            // Few stage commits: the test is about the reads.
            let policy = StagePolicy {
                interval_us: 6 * HOUR_US,
                max_pending_samples: 1 << 18,
                ..StagePolicy::default()
            };
            let mut w = Writer::new(
                open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
                policy,
            );
            no_flush(&w);
            let g = crate::analytics::ANALYSED_GROUP;
            w.register_group(g, "fast", 1_000_000).expect("group");
            let mut reg = |metric: &str, entity: EntityKey, source: &str| {
                let d = metrics::desc(metric, entity, source).expect("series");
                w.register_series(&d, g, Timestamp::from_secs(day0))
                    .expect("series")
            };
            let commit = reg("mem.commit", EntityKey::memory(), "pdh-mem");
            let limit = reg("mem.commit.limit", EntityKey::memory(), "pdh-mem");
            let total = reg("mem.total", EntityKey::memory(), "pdh-mem");
            let available = reg("mem.available", EntityKey::memory(), "pdh-mem");
            let pagefile = reg("mem.pagefile.usage", EntityKey::memory(), "pdh-mem");
            let label = reg("label.workload", EntityKey::system(), "analytics");
            // A run of one kind lasts 1 to 30 samples, so that high runs cross midnights.
            let (mut left, mut high, mut low, mut l) = (0u64, false, false, 100.0);
            for k in 0..(DAYS * 86_400 / STEP) {
                if left == 0 {
                    left = 1 + rng.below(30);
                    high = rng.chance(0.3);
                    low = rng.chance(0.2);
                    if rng.chance(0.1) {
                        l += 4.0;
                    }
                }
                left -= 1;
                let c = if high {
                    (0.9 + 0.1 * rng.unit_f64()) * l
                } else {
                    (0.3 + 0.5 * rng.unit_f64()) * l
                };
                let a = if low {
                    4.0 * rng.unit_f64()
                } else {
                    20.0 + 30.0 * rng.unit_f64()
                };
                let ram = if k < DAYS * 86_400 / STEP / 2 {
                    64.0
                } else {
                    60.0
                };
                let mut value = |v: f64, p: f64| Sample {
                    value: rng.chance(p).then_some(v),
                    flags: SampleFlags::NONE,
                };
                let mut samples = vec![
                    (commit, value(c * GIB, 0.97)),
                    (limit, value(l * GIB, 0.97)),
                    (total, value(ram * GIB, 0.5)),
                    (available, value(a * GIB, 0.95)),
                    (pagefile, value(c / (2.0 * l), 0.9)),
                ];
                // GAME, AI, a code no workload has, or no label sample.
                let code = [
                    f64::from(Workload::Game.code()),
                    f64::from(Workload::Ai.code()),
                    250.0,
                ][usize::try_from(k.rem_euclid(3)).unwrap_or(0)];
                samples.push((label, value(code, 0.5)));
                samples.sort_by_key(|(id, _)| *id);
                w.accept(&GroupFrame {
                    group: g,
                    tick: Timestamp::from_secs(day0 + k * STEP),
                    samples,
                })
                .map_err(|e| e.to_string())?;
            }
            w.stage().map_err(|e| e.to_string())?;
            drop(w);
            let view = StoreView::open(&dir.join("perfy.db")).map_err(|e| e.to_string())?;
            let entries = view.series().map_err(|e| e.to_string())?;
            // The window of seven days starts and ends inside a day of the nine.
            let now = Timestamp::from_secs(day0 + 8 * 86_400 + rng.range_i64(1, 86_399));
            let by_day = memory_with(&view, &entries, now, StressSeconds::new(rows), &NoHolders)?;
            let whole = memory_with_whole_window(
                &view,
                &entries,
                now,
                StressSeconds::new(rows),
                &NoHolders,
            )?;
            if by_day != whole {
                return Err(format!("day by day {by_day:?}\nthe whole window {whole:?}"));
            }
            let s = whole.summary.ok_or("no summary")?;
            if s.detail.labels.len() < 3 || s.stress.is_none() || whole.not_checked == 0 {
                return Err(format!(
                    "the store does not cover the cases: {:?}, {:?}, {} not checked",
                    s.detail.labels, s.stress, whole.not_checked
                ));
            }
            high_seconds += s.commit_high_seconds;
            Ok(())
        });
        // BC-3412: one replayed store holds fewer.
        if perfy_testkit::prop::whole_campaigns() {
            assert!(high_seconds > 3_000, "{high_seconds} high seconds");
        }
    }

    /// Item 254 (P-F01): D4 reads its window one UTC day at a time and still sees what crosses a midnight as one:
    /// an episode of high seconds from 23:59:45 to 00:00:14 is one episode of 30 s on two days, the run at the
    /// limit goes on over midnight, the commit limit that rises at 00:00:00 is one growth, the low available
    /// memory is one run, the labels of both days are joined, and the RAM is the newest day's.
    #[test]
    fn the_memory_read_joins_what_crosses_a_midnight() {
        use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const GIB: f64 = (1u64 << 30) as f64;
        // 23:00 UTC of a day; two hours of seconds, so that second 3600 is the midnight.
        let day0: i64 = 1_791_072_000;
        let t0 = day0 + 23 * 3600;
        let dir = perfy_testkit::TestDir::new("advice-cmd-commit-midnight");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = crate::analytics::ANALYSED_GROUP;
        w.register_group(g, "fast", 1_000_000).expect("group");
        let mut reg = |metric: &str, entity: EntityKey, source: &str| {
            let d = metrics::desc(metric, entity, source).expect("series");
            w.register_series(&d, g, Timestamp::from_secs(t0))
                .expect("series")
        };
        let commit = reg("mem.commit", EntityKey::memory(), "pdh-mem");
        let limit = reg("mem.commit.limit", EntityKey::memory(), "pdh-mem");
        let total = reg("mem.total", EntityKey::memory(), "pdh-mem");
        let available = reg("mem.available", EntityKey::memory(), "pdh-mem");
        let pagefile = reg("mem.pagefile.usage", EntityKey::memory(), "pdh-mem");
        let label = reg("label.workload", EntityKey::system(), "analytics");
        let sample = |v: f64| Sample {
            value: Some(v),
            flags: SampleFlags::NONE,
        };
        for i in 0..7200i64 {
            // 3585-3614 (23:59:45 to 00:00:14) at 99 % of the limit, which rises from 100 to 110 GiB at 3600.
            let high = (3585..3615).contains(&i);
            let l = if i < 3600 { 100.0 } else { 110.0 };
            let c = if high { 0.99 * l } else { 40.0 };
            // Low available memory from 23:59:50 to 00:00:09.
            let a = if (3590..3610).contains(&i) { 5.0 } else { 50.0 };
            // 64 GiB of RAM before midnight, 60 GiB after (the newest day's is the RAM).
            let ram = if i < 3600 { 64.0 } else { 60.0 };
            let mut samples = vec![
                (commit, sample(c * GIB)),
                (limit, sample(l * GIB)),
                (total, sample(ram * GIB)),
                (available, sample(a * GIB)),
                // The pagefile use peaks at 0.75 one second before midnight.
                (pagefile, sample(if i == 3599 { 0.75 } else { 0.25 })),
            ];
            // GAME until midnight, AI after it; no label in the first ten high seconds.
            if (3595..3615).contains(&i) {
                let w = if i < 3600 {
                    Workload::Game
                } else {
                    Workload::Ai
                };
                samples.push((label, sample(f64::from(w.code()))));
            }
            samples.sort_by_key(|(id, _)| *id);
            w.accept(&GroupFrame {
                group: g,
                tick: Timestamp::from_secs(t0 + i),
                samples,
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(t0 + 7200);
        let stress = StressSeconds::new(|_| Ok(Some(HourRows::new())));
        let s = memory_with(&view, &entries, now, stress, &NoHolders)
            .expect("memory")
            .summary
            .expect("a summary");
        let d = &s.detail;
        let (before, after) = (
            Date::of(Timestamp::from_secs(t0)),
            Date::of(Timestamp::from_secs(t0 + 3600)),
        );
        assert_eq!((s.seconds, s.commit_high_seconds), (7200, 30));
        assert_eq!(
            (s.from, s.to),
            (Timestamp::from_secs(t0), Timestamp::from_secs(t0 + 7199))
        );
        assert_eq!(d.high_days, [(before, 15), (after, 15)]);
        assert_eq!(
            (d.episodes.count(), d.episodes.total(), d.episodes.longest()),
            (1, 30, Some((Timestamp::from_secs(t0 + 3585), 30))),
            "one episode over the midnight"
        );
        assert_eq!(
            (d.limit_growths, d.limit_high_max_bytes),
            (1, (110.0 * GIB) as u64),
            "the rise at 00:00:00"
        );
        // The limit changes at midnight, so the longest run at one limit is the 15 s on either side.
        assert_eq!(d.flat_at_limit_seconds, 15);
        assert_eq!(
            d.labels,
            [
                (None, 10),
                (Some(Workload::Game), 5),
                (Some(Workload::Ai), 15)
            ]
        );
        assert_eq!(d.low_available_days, [(before, 10), (after, 10)]);
        assert_eq!(
            (d.low_available.count(), d.low_available.total()),
            (1, 20),
            "one run of low available memory over the midnight"
        );
        assert_eq!(s.ram_bytes, (60.0 * GIB) as u64, "the newest day's RAM");
        assert_eq!(s.available_min_bytes, Some((5.0 * GIB) as u64));
        assert_eq!(s.physical_pressure_seconds, 20);
        assert_eq!(s.pagefile_usage_peak, Some(0.75));
        // Each day holds an hour of seconds, enough for a daily peak.
        assert_eq!(s.peak_days, 2);
    }

    /// ADVICE-PARTS (BC-1110): the stress-tool seconds tested once per instance are those of [`holder`] over the
    /// process rows of each second: two stress tools (the larger one wins, a tie keeps the later row), seconds
    /// without one, a game that is not a tool, and a tool in another group (not the analysed one) left out.
    #[test]
    fn stress_hours_match_the_holder_of_each_second() {
        use perfy_model::frame::{GroupFrame, GroupId};
        use perfy_model::process::{
            Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
        };
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const T0: i64 = 1_791_000_000;
        let row = |pid: u64, image: &str, mib: u64| ProcessRow {
            pid,
            create_time: pid as i64,
            parent_pid: 4,
            image: std::sync::Arc::from(image),
            cpu_time: Some(156_250),
            working_set: mib << 20,
            private_bytes: mib << 20,
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            threads: 4,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        };
        let dir = perfy_testkit::TestDir::new("advice-cmd-stress-hours-match");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let (g, other) = (crate::analytics::ANALYSED_GROUP, GroupId(2));
        w.register_group(g, "fast", 1_000_000).expect("group");
        w.register_group(other, "2s", 2_000_000).expect("group");
        let section = |group: GroupId, t: i64, rows: Vec<ProcessRow>| ProcessSection {
            group,
            tick: Timestamp::from_secs(t),
            activity: Activity::Unknown,
            data: ProcessTick {
                rows,
                other: OtherBucket::default(),
                foreground: None,
            },
        };
        let frame = |group: GroupId, t: i64| GroupFrame {
            group,
            tick: Timestamp::from_secs(t),
            samples: Vec::new(),
        };
        for i in 0..3 * 3600i64 {
            let t = T0 + i;
            let mut rows = vec![row(1000, "game.exe", 8192)];
            match i % 7 {
                0 | 1 => rows.push(row(10, "prime95.exe", 100 + (i % 50) as u64)),
                2 => {
                    rows.push(row(10, "prime95.exe", 300));
                    rows.push(row(11, "OCCT.exe", 300));
                }
                3 => {
                    rows.push(row(11, "OCCT.exe", 500));
                    rows.push(row(10, "prime95.exe", 200));
                }
                _ => {}
            }
            w.accept_with_processes(&frame(g, t), Some(&section(g, t, rows)))
                .expect("accept");
            if i % 2 == 0 {
                w.accept_with_processes(
                    &frame(other, t),
                    Some(&section(other, t, vec![row(20, "linx.exe", 900)])),
                )
                .expect("accept");
            }
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let first = T0.div_euclid(3600);
        let got = stress_hours(&view, first, 4, None).expect("read").hours;
        let from = Timestamp::from_secs(T0);
        let to = Timestamp::from_secs(T0 + 4 * 3600);
        let mut want: Vec<HourRows> = (0..4).map(|_| HourRows::new()).collect();
        for (tick, second) in crate::recompute::proc_seconds(&view, from, to).expect("rows") {
            if let Some(tool) = holder(&second, true)
                && let Some(hour) = usize::try_from(tick.div_euclid(HOUR_US) - first)
                    .ok()
                    .and_then(|k| want.get_mut(k))
            {
                hour.insert(tick.div_euclid(1_000_000), tool);
            }
        }
        let seconds: usize = got.iter().map(HashMap::len).sum();
        assert_eq!(seconds, 3 * 3600 * 4 / 7 + 1, "the seconds with a tool");
        assert_eq!(got, want);
    }

    /// Item 503: the holders of a range depend on the analysed group's rows only. Two images hold the same bytes and
    /// tie for the third holder of each second; another group's rows name an instance of the second one before the
    /// analysed group's rows do. With or without that group, the same image wins the tie (before, every instance of
    /// the range took part in the order of the image indices that breaks it).
    #[test]
    fn stress_hours_depend_on_the_analysed_groups_rows_only() {
        use perfy_model::frame::{GroupFrame, GroupId};
        use perfy_model::process::{
            Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
        };
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        // 2026-10-03T08:00:00Z: a 4 h block boundary.
        const T0: i64 = 1_791_014_400;
        let row = |pid: u64, image: &str, mib: u64| ProcessRow {
            pid,
            create_time: pid as i64,
            parent_pid: 4,
            image: std::sync::Arc::from(image),
            cpu_time: Some(156_250),
            working_set: mib << 20,
            private_bytes: mib << 20,
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            threads: 4,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        };
        let holders = |name: &str, other: bool| -> Vec<String> {
            let dir = perfy_testkit::TestDir::new(name);
            let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
            let mut w = Writer::new(conn, StagePolicy::default());
            no_flush(&w);
            let (g, o) = (crate::analytics::ANALYSED_GROUP, GroupId(2));
            w.register_group(g, "fast", 1_000_000).expect("group");
            w.register_group(o, "2s", 2_000_000).expect("group");
            let section = |group: GroupId, t: i64, rows: Vec<ProcessRow>| ProcessSection {
                group,
                tick: Timestamp::from_secs(t),
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows,
                    other: OtherBucket::default(),
                    foreground: None,
                },
            };
            let frame = |group: GroupId, t: i64| GroupFrame {
                group,
                tick: Timestamp::from_secs(t),
                samples: Vec::new(),
            };
            for i in 0..600i64 {
                let t = T0 + i;
                if other && i % 2 == 0 {
                    let rows = vec![row(50, "bbb.exe", 64)];
                    w.accept_with_processes(&frame(o, t), Some(&section(o, t, rows)))
                        .expect("accept");
                }
                let rows = vec![
                    row(10, "big.exe", 4096),
                    row(11, "mid.exe", 2048),
                    row(12, "aaa.exe", 64),
                    row(13, "bbb.exe", 64),
                ];
                w.accept_with_processes(&frame(g, t), Some(&section(g, t, rows)))
                    .expect("accept");
            }
            w.stage().expect("stage");
            let view = StoreView::open(&dir.join("perfy.db")).expect("view");
            let mut want = SecondSet::new(T0, T0 + 4 * 3600);
            for i in 0..600 {
                want.insert(T0 + i);
            }
            let read = stress_hours(&view, T0.div_euclid(3600), 4, Some(&want)).expect("read");
            read.holders[0].images.keys().cloned().collect()
        };
        assert_eq!(
            holders("advice-cmd-holders-other-group", true),
            holders("advice-cmd-holders-alone", false)
        );
    }

    /// A store whose process rows hold prime95.exe at the first second of each hour of `hours` (from the UTC hour of
    /// the returned first hour, which starts a 4 h block).
    fn stress_store(name: &str, hours: &[i64]) -> (perfy_testkit::TestDir, StoreView, i64) {
        use perfy_model::frame::GroupFrame;
        use perfy_model::process::{
            Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
        };
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        // 2026-10-03T08:00:00Z: a 4 h block boundary.
        const T0: i64 = 1_791_014_400;
        let dir = perfy_testkit::TestDir::new(name);
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = crate::analytics::ANALYSED_GROUP;
        w.register_group(g, "fast", 1_000_000).expect("group");
        for h in hours {
            let t = T0 + h * 3600;
            let row = ProcessRow {
                pid: 10,
                create_time: 10,
                parent_pid: 4,
                image: std::sync::Arc::from("prime95.exe"),
                cpu_time: Some(156_250),
                working_set: 1 << 30,
                private_bytes: 1 << 30,
                io_read_bytes: Some(0),
                io_write_bytes: Some(0),
                threads: 4,
                max_thread_busy: None,
                busiest_thread_id: None,
                saturated_threads: 0,
                gpu: None,
                session: None,
                in_run: false,
                run_render: false,
            };
            let frame = GroupFrame {
                group: g,
                tick: Timestamp::from_secs(t),
                samples: Vec::new(),
            };
            let section = ProcessSection {
                group: g,
                tick: Timestamp::from_secs(t),
                activity: Activity::Active,
                data: ProcessTick {
                    rows: vec![row],
                    other: OtherBucket::default(),
                    foreground: None,
                },
            };
            w.accept_with_processes(&frame, Some(&section))
                .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        (dir, view, T0.div_euclid(3600))
    }

    /// BOUND-FOLLOW (next step 45): the readers of one evaluation share a bound of block reads. With a budget of 2,
    /// the hours of the first two 4 h blocks are read, an hour of a third block is not checked and nothing is read
    /// for it; an hour of a read block still answers after the budget is spent, and the Inputs line names the bound.
    #[test]
    fn the_shared_stress_hours_read_at_most_their_budget_of_blocks() {
        let (_dir, view, first) = stress_store("advice-cmd-stress-budget", &[0, 4, 8]);
        let shared = StressHours::with_budget(2);
        let seconds = |h: i64| shared.get(&view, first + h).map(|r| r.map(|r| r.len()));
        assert_eq!(seconds(0), Ok(Some(1)));
        assert_eq!(seconds(4), Ok(Some(1)));
        assert_eq!(seconds(8), Ok(None), "the third block is not read");
        assert_eq!(seconds(9), Ok(None), "nor any of its hours");
        assert_eq!((shared.blocks(), shared.refused()), (2, 2));
        assert_eq!(seconds(1), Ok(Some(0)), "an hour of a read block is cached");
        assert_eq!(
            stress_bound_line(&shared),
            "  stress tools: process rows of 2 four-hour blocks read, the bound of one evaluation; 2 hours not \
             checked\n"
        );
        assert_eq!(stress_bound_line(&StressHours::default()), "");
    }

    /// BOUND-FOLLOW, fault battery (AGENTS.md §15): a block whose read fails counts against the budget and its hours
    /// are unreadable (an error, never "no stress tool"), the other blocks still read, and the spent budget leaves
    /// the next block not checked.
    #[test]
    fn a_failed_block_read_counts_against_the_budget_and_the_others_still_read() {
        let (_dir, view, first) = stress_store("advice-cmd-stress-budget-fault", &[0, 4, 8]);
        let shared = StressHours::with_budget(2).failing_at(first);
        assert!(shared.get(&view, first).is_err(), "the failing block");
        assert!(
            shared.get(&view, first + 3).is_err(),
            "and every hour of it"
        );
        assert_eq!(
            shared.get(&view, first + 4).map(|r| r.map(|r| r.len())),
            Ok(Some(1))
        );
        assert_eq!(shared.get(&view, first + 8).map(|r| r.is_some()), Ok(false));
        assert_eq!(shared.blocks(), 2);
    }

    /// L3 (BC-977, review 503B-robustness-1): the hours of a stored block of the analysed group that does not decode
    /// (its stored tick count disagrees with its ticks, T4-F06) do not read: an error naming the block, never hours
    /// with process rows and no stress tool; the hours of the next block still read.
    #[test]
    fn the_hours_of_an_undecodable_block_do_not_read() {
        let (dir, view, first) = stress_store("advice-cmd-stress-undecodable", &[0, 4, 8]);
        drop(view);
        let conn = perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
            .expect("open");
        conn.execute(
            "UPDATE proc_block SET tick_count = tick_count + 1 WHERE block_start = ?1",
            [first * HOUR_US],
        )
        .expect("corrupt");
        drop(conn);
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let hours = StressHours::default();
        let bad = hours.get(&view, first).map(|r| r.map(|r| r.len()));
        let next = hours.get(&view, first + 4).map(|r| r.map(|r| r.len()));
        assert_eq!(
            (
                bad.map_err(|e| e.starts_with(
                    "process rows: the block of 2026-10-03T08:00:00Z does not decode"
                )),
                next
            ),
            (Err(true), Ok(Some(1)))
        );
    }

    /// L3 (BC-977, item 513, BC-3401): the hours of a block that does not decode still do not read once the daily
    /// job's process step (here the writer's quarantine of what a read reported) has moved it to quarantine: an
    /// error naming the block, never hours without process rows; the hours of the next block still read. Before the
    /// fix the quarantined block's hours read as hours with no stress tool.
    #[test]
    fn the_hours_of_a_quarantined_block_do_not_read() {
        let (dir, view, first) = stress_store("advice-cmd-stress-quarantined", &[0, 4, 8]);
        drop(view);
        let db = dir.join("perfy.db");
        let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
        conn.execute(
            "UPDATE proc_block SET tick_count = tick_count + 1 WHERE block_start = ?1",
            [first * HOUR_US],
        )
        .expect("corrupt");
        let mut w =
            perfy_store::writer::Writer::resume(conn, perfy_store::writer::StagePolicy::default())
                .expect("writer");
        no_flush(&w);
        let span = (
            Timestamp::from_micros(first * HOUR_US),
            Timestamp::from_micros((first + 4) * HOUR_US),
        );
        let corrupt = StoreView::open(&db)
            .expect("view")
            .read_procs(span.0, span.1)
            .expect("read")
            .corrupt;
        assert_eq!(w.quarantine(&corrupt).expect("quarantine"), 1);
        drop(w);
        let view = StoreView::open(&db).expect("view");
        let hours = StressHours::default();
        let bad = hours.get(&view, first).map(|r| r.map(|r| r.len()));
        let next = hours.get(&view, first + 4).map(|r| r.map(|r| r.len()));
        assert_eq!(
            (
                bad.map_err(|e| e.starts_with(
                    "process rows: the block of 2026-10-03T08:00:00Z does not decode and was moved to quarantine ("
                )),
                next
            ),
            (Err(true), Ok(Some(1)))
        );
    }

    /// L3 (BC-977): only the analysed group's blocks count: another group's stored block that does not decode leaves
    /// the analysed group's hours readable, with their stress-tool seconds.
    #[test]
    fn another_groups_undecodable_block_leaves_the_hours_readable() {
        use perfy_model::frame::{GroupFrame, GroupId};
        use perfy_model::process::{
            Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
        };
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        // 2026-10-03T08:00:00Z: a 4 h block boundary.
        const T0: i64 = 1_791_014_400;
        let row = |pid: u64, image: &str| ProcessRow {
            pid,
            create_time: pid as i64,
            parent_pid: 4,
            image: std::sync::Arc::from(image),
            cpu_time: Some(156_250),
            working_set: 1 << 30,
            private_bytes: 1 << 30,
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            threads: 4,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        };
        let dir = perfy_testkit::TestDir::new("advice-cmd-other-group-undecodable");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let (g, o) = (crate::analytics::ANALYSED_GROUP, GroupId(2));
        w.register_group(g, "fast", 1_000_000).expect("group");
        w.register_group(o, "other", 1_000_000).expect("group");
        // A tick a minute for 4 h and one more, so that both groups' blocks of the 4 h are sealed.
        for k in 0..=240i64 {
            let t = Timestamp::from_secs(T0 + k * 60);
            for (group, image) in [(g, "prime95.exe"), (o, "other.exe")] {
                let section = ProcessSection {
                    group,
                    tick: t,
                    activity: Activity::Unknown,
                    data: ProcessTick {
                        rows: vec![row(if group == g { 10 } else { 20 }, image)],
                        other: OtherBucket::default(),
                        foreground: None,
                    },
                };
                let frame = GroupFrame {
                    group,
                    tick: t,
                    samples: Vec::new(),
                };
                w.accept_with_processes(&frame, Some(&section))
                    .expect("accept");
            }
        }
        w.stage().expect("stage");
        w.connection()
            .execute(
                "UPDATE proc_block SET tick_count = tick_count + 1 WHERE sample_group = 2",
                [],
            )
            .expect("corrupt");
        let seconds = || {
            let view = StoreView::open(&dir.join("perfy.db")).expect("view");
            stress_hours(&view, T0.div_euclid(3600), 4, None)
                .map(|r| r.hours.iter().map(HashMap::len).sum::<usize>())
        };
        let stored = seconds();
        // Item 513: once quarantined, the block is not the analysed group's either (that group has a stored block
        // at its start).
        let corrupt = StoreView::open(&dir.join("perfy.db"))
            .expect("view")
            .read_procs(
                Timestamp::from_secs(T0),
                Timestamp::from_secs(T0 + 4 * 3600),
            )
            .expect("read")
            .corrupt;
        assert_eq!(w.quarantine(&corrupt).expect("quarantine"), 1);
        assert_eq!((stored, seconds()), (Ok(240), Ok(240)));
    }

    /// BOUND-FOLLOW: D4 maps an hour the evaluation may no longer read to "not checked" seconds, never to "no stress
    /// tool" or an error.
    #[test]
    fn d4_reports_an_hour_beyond_the_shared_bound_as_not_checked() {
        let mut stress = StressSeconds::new(|_| Ok(None));
        let t = 1_791_014_400 * 1_000_000;
        assert!(matches!(stress.at(t), Ok(Stress::NotChecked)));
        assert_eq!(stress.hours_read(), 0, "nothing kept as read");
    }

    /// 245 (DEC-205, DEC-206): D4's detail from a stored store: the high seconds as episodes merged when 15 s apart
    /// or less, per day; the limit growth and the run at an unchanged limit; the holders of the high seconds from
    /// the process rows of the same read, with their labels; the seconds below 10 % available as runs.
    #[test]
    fn the_memory_read_gives_the_episodes_growth_holders_and_labels_of_the_high_seconds() {
        use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
        use perfy_model::metrics;
        use perfy_model::process::{
            Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
        };
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        const GIB: f64 = (1u64 << 30) as f64;
        // 06:00 UTC on a day; two hours of seconds.
        let day0: i64 = 1_791_072_000;
        let t0 = day0 + 6 * 3600;
        let dir = perfy_testkit::TestDir::new("advice-cmd-commit-detail");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        no_flush(&w);
        let g = crate::analytics::ANALYSED_GROUP;
        w.register_group(g, "fast", 1_000_000).expect("group");
        let mut reg = |metric: &str, entity: EntityKey, source: &str| {
            let d = metrics::desc(metric, entity, source).expect("series");
            w.register_series(&d, g, Timestamp::from_secs(t0))
                .expect("series")
        };
        let commit = reg("mem.commit", EntityKey::memory(), "pdh-mem");
        let limit = reg("mem.commit.limit", EntityKey::memory(), "pdh-mem");
        let total = reg("mem.total", EntityKey::memory(), "pdh-mem");
        let available = reg("mem.available", EntityKey::memory(), "pdh-mem");
        let label = reg("label.workload", EntityKey::system(), "analytics");
        let sample = |v: f64| Sample {
            value: Some(v),
            flags: SampleFlags::NONE,
        };
        let row = |pid: u64, image: &str, mib: u64| ProcessRow {
            pid,
            create_time: pid as i64,
            parent_pid: 4,
            image: std::sync::Arc::from(image),
            cpu_time: Some(156_250),
            working_set: mib << 20,
            private_bytes: mib << 20,
            io_read_bytes: Some(0),
            io_write_bytes: Some(0),
            threads: 4,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        };
        for i in 0..7200i64 {
            // 100-129 at 99 % of an unchanged 100 GiB limit; 200-209 at 95 % while the limit rises to 110 GiB from
            // 205; 3700-3704 at 92 %; 40 GiB otherwise.
            let (c, l) = match i {
                100..130 => (99.0, 100.0),
                200..205 => (95.0, 100.0),
                205..210 => (100.0, 110.0),
                3700..3705 => (92.0, 100.0),
                _ => (40.0, 100.0),
            };
            let a = if (3700..3707).contains(&i) { 5.0 } else { 50.0 };
            let mut samples = vec![
                (commit, sample(c * GIB)),
                (limit, sample(l * GIB)),
                (total, sample(64.0 * GIB)),
                (available, sample(a * GIB)),
            ];
            if (100..130).contains(&i) {
                samples.push((label, sample(f64::from(Workload::Game.code()))));
            }
            let t = Timestamp::from_secs(t0 + i);
            let section = ProcessSection {
                group: g,
                tick: t,
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows: vec![
                        row(1000, "game.exe", 30 * 1024),
                        row(1001, "Discord.exe", 2 * 1024),
                    ],
                    other: OtherBucket::default(),
                    foreground: None,
                },
            };
            w.accept_with_processes(
                &GroupFrame {
                    group: g,
                    tick: t,
                    samples,
                },
                Some(&section),
            )
            .expect("accept");
        }
        w.stage().expect("stage");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let entries = view.series().expect("catalogue");
        let now = Timestamp::from_secs(t0 + 7200);
        let hours = StressHours::default();
        let m = memory(&view, &entries, now, &hours).expect("memory");
        let s = m.summary.expect("a summary");
        let d = &s.detail;
        assert_eq!(s.commit_high_seconds, 45);
        assert_eq!(
            d.high_days,
            [(Date::of(Timestamp::from_secs(t0)), 45)],
            "one day"
        );
        assert_eq!(
            (d.episodes.count(), d.episodes.total(), d.episodes.longest()),
            (3, 45, Some((Timestamp::from_secs(t0 + 100), 30))),
            "100-129, 200-209 and 3700-3704: more than 15 s apart"
        );
        assert_eq!(
            (d.limit_growths, d.limit_high_max_bytes),
            (1, (110.0 * GIB) as u64)
        );
        assert_eq!(d.flat_at_limit_seconds, 30);
        assert_eq!(d.holder_seconds, 45, "every high second has process rows");
        let share = |image: &str| {
            d.holders
                .iter()
                .find(|(i, _)| i == image)
                .map_or(0.0, |(_, w)| w / 45.0)
        };
        assert!(
            (share("game.exe") - 30.0 / 32.0).abs() < 1e-9,
            "{:?}",
            d.holders
        );
        assert!(
            (share("Discord.exe") - 2.0 / 32.0).abs() < 1e-9,
            "{:?}",
            d.holders
        );
        assert_eq!(d.labels, [(None, 15), (Some(Workload::Game), 30)]);
        assert_eq!((d.low_available.count(), d.low_available.total()), (1, 7));
        // The same store through D4: the cause names the game and the gaming label, the when line the episodes.
        let item = perfy_analyze::advice::rules::d4(
            perfy_analyze::advice::rules::Inv(None),
            &Telemetry {
                memory: Some(s),
                ..Telemetry::default()
            },
        );
        assert_eq!(
            item.evidence[0].value,
            "game.exe 94 % of the commit charge, Discord.exe 6.2 %; Gaming 67 %, no workload 33 %"
        );
        assert!(
            item.evidence[1].value.starts_with("3 times on 1 day"),
            "{}",
            item.evidence[1].value
        );
    }

    /// BC-1110 (245): a set with no member counts as no wanted second, so a read without a stress tool and without
    /// a high second does no holder work; a member is counted once.
    #[test]
    fn a_second_set_without_members_is_empty() {
        let mut s = SecondSet::new(1_000, 1_000 + 7 * 86_400);
        assert!(s.is_empty());
        s.insert(999);
        s.insert(1_000 + 8 * 86_400);
        assert!(s.is_empty(), "seconds outside the window are never members");
        s.insert(1_500);
        s.insert(1_500);
        assert!(!s.is_empty() && s.contains(1_500) && !s.contains(1_501));
        assert_eq!(s.len, 1);
    }

    /// Item 503: `members_in` gives the members of a range as bits, as a test of each second does, without trailing
    /// zero words, for ranges inside, across and outside the set's window.
    #[test]
    fn members_in_gives_the_members_of_a_range_as_bits() {
        perfy_testkit::check("advice-second-set-members-in", 256, |rng, _| {
            let from = 1_791_000_000 + rng.range_i64(0, 1000);
            let mut set = SecondSet::new(from, from + rng.range_i64(0, 7 * 86_400));
            for _ in 0..rng.range_i64(0, 200) {
                set.insert(from + rng.range_i64(-100, 7 * 86_400));
            }
            // Runs, so that whole words are set too.
            let run = from + rng.range_i64(0, 7 * 86_400);
            for s in run..run + rng.range_i64(0, 500) {
                set.insert(s);
            }
            let start = from + rng.range_i64(-20_000, 7 * 86_400);
            let n = rng.range_i64(0, 20_000) as u64;
            let mut want: Vec<u64> = vec![0; (n as usize).div_ceil(64)];
            for k in 0..n {
                if set.contains(start + k as i64) {
                    want[(k / 64) as usize] |= 1 << (k % 64);
                }
            }
            while want.last() == Some(&0) {
                want.pop();
            }
            let got = set.members_in(start, n);
            if got == want {
                Ok(())
            } else {
                Err(format!("[{start}, +{n}): {got:?} against {want:?}"))
            }
        });
    }

    /// L1 (245): an hour keeps its [`HOLDER_IMAGES_MAX`] largest images, ties by name; the rest fold into "other".
    #[test]
    fn the_holders_of_an_hour_keep_a_bounded_number_of_images() {
        let mut a = HourHolders::default();
        for k in 0..HOLDER_IMAGES_MAX + 6 {
            a.images
                .insert(format!("p{k:03}.exe"), (format!("P{k:03}.exe"), k as f64));
        }
        let mut b = HourHolders {
            seconds: 5,
            ..HourHolders::default()
        };
        b.add(&a);
        assert_eq!(b.images.len(), HOLDER_IMAGES_MAX);
        assert!(!b.images.contains_key("p000.exe") && b.images.contains_key("p069.exe"));
        assert_eq!(b.seconds, 5);
    }
}

/// Item 410: the inputs of D16, D18 and D19 over real stores.
#[cfg(test)]
#[path = "advice_checks_tests.rs"]
mod checks_tests;
