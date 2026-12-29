//! The store side of the per-workload telemetry advice (advisor.md §6, §12.1; M7b.2): builds the
//! [`WorkloadTelemetry`] summary that `perfy_analyze::advice::workload_rules` reads, read-only, over the last
//! [`WORKLOAD_DAYS`] days:
//!
//! - per UTC day and workload, from the L1 label rollups (stored for rolled-up days, computed from raw data for
//!   the later ones): seconds, seconds per state and per dominant resource (exact, from the state × dominant ×
//!   workload combinations), ON-seconds per resource, seconds per tag and the overlaps of D-17 (kept per 60 s
//!   bucket, not per workload: shared among the bucket's workloads in proportion to their seconds; the overlaps are
//!   `None` for a day whose rollup was stored before they were counted), the confidence sum;
//! - the workload sessions and limiter episodes of the window;
//! - the median `label.headroom` over the CAPPED seconds of each workload (raw data, 30 days);
//! - the highest `gpu.vram.dedicated` of the discrete GPU during each AI session (adapter level);
//! - the AI model's placement (AI.5): the GPU memory of the AI process among the `gpu.proc.*` holders (AI.1) over
//!   the most recent [`AI_PLACEMENT_SECONDS_MAX`] AI seconds, its highest local + non-local memory (overall and per
//!   session) and its median local and non-local memory over the seconds tagged `offload`;
//! - per UTC day and workload, the seconds in which a known stress tool ran and the `thermal_limit` seconds with a
//!   clock deficit (H1-04), from the per-second records and process rows of the hours whose buckets hold MEM ON,
//!   COMMIT ON or `thermal_limit` seconds, at most [`MAX_SCAN_HOURS`] of them;
//! - per UTC day, the highest minute of memory use (commit or in use) outside stress-tool minutes (H1-01);
//! - per game, the session peaks of its main process's GPU memory, local + non-local (H1-02);
//! - over the GAME seconds of the UTC days whose rollups hold some (item 408, [`headroom_and_game_seconds`]): per
//!   GAME session, the refresh rate Windows ran the display at (`session.display.refresh`), the display that showed
//!   the game (`session.display.index`, item 466) and the power source of its seconds; the power source of the
//!   CAPPED, `ecore_misplaced` and GPU `power` seconds (`power.ac`, written only with a battery); per game, the median
//!   headroom of its CAPPED seconds.
//!
//! Resources are named without identifiers: GPU vendor and device id, disk model, `Wi-Fi` or `wired` for an
//! interface; a disk's medium comes from the inventory's `disk.N.class` (by model), else from its NVMe health
//! series.

use crate::advice_reads::{
    NotReadSeries, SeriesReads, UnreadSeconds, UnreadSlots, UnreadSpan, said,
};
use crate::advice_timing::mark;
use perfy_analyze::advice::date::Date;
use perfy_analyze::advice::workload_rules::{
    AiPlacement, CappedFps, CoolingClocks, CrossDay, DayAggregate, EpisodeSummary, GameHeadroom,
    GameSeconds, GameVram, HeadroomDay, LearnedClock, MAX_STRESS_TOOLS, Media, Overlaps,
    POWER_TAGS, Peaks, PowerSplit, ResourceRef, SessionReadings, SessionSummary, ShownOn,
    Unchecked, VramHolder, WorkloadTelemetry, power_union_bound,
};
use perfy_analyze::inventory::DiskClass;
use perfy_analyze::label::{State, Tag, Tags};
use perfy_analyze::mapper::{MachineFacts, disk_model, display_index, gpu_device};
use perfy_analyze::record;
use perfy_analyze::score::ResourceKind;
use perfy_analyze::signals::{clock_mhz, temperature_limit_c};
use perfy_analyze::workload::Workload;
use perfy_model::identity::EntityKey;
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::label_rollup::{AIR_LINK_NET_ON, ECORE_CPU_DOMINANT, LabelBucket, LabelRollup};
use perfy_store::rollup::Level;
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, BTreeSet};

/// Days of labels the telemetry advice reads [P].
pub const WORKLOAD_DAYS: i64 = 30;

const DAY_US: i64 = 86_400_000_000;
const HOUR_US: i64 = 3_600_000_000;
/// Hours of per-second records and process rows the stress scan reads at most, those with the most MEM ON, COMMIT
/// ON, `thermal_limit` and power-limit seconds first: a stress test fills its hours, and the scan stays bounded on a
/// machine that is always under pressure. N4-DSR-F-01 (BC-2730): no stress-tool check covers the hours left unread
/// (beyond this bound, refused by the evaluation's bound of block reads, or not readable): their seconds still count
/// in the shares and days as the rollups give them, and their MEM ON, COMMIT ON, lost-clock and power-limit seconds
/// are passed apart ([`CrossDay::unchecked`]), so that a cross item whose verdict they could change does not conclude
/// from them (no purchase, an early signal that names them).
/// BOUND (BC-975): 48, as D4's stress check; a week of hours of process rows did not fit the 5 s query time-out.
pub const MAX_SCAN_HOURS: usize = 48;

fn ctx<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// How resources are named: the inventory's disk classes and the interfaces with a Wi-Fi signal series.
pub(crate) struct Names {
    disks: MachineFacts,
    nvme_entities: BTreeSet<String>,
    wifi_entities: BTreeSet<String>,
}

impl Names {
    pub(crate) fn new(view: &StoreView, entries: &[SeriesEntry]) -> Result<Names, String> {
        let inventory = view.latest_inventory().map_err(ctx("inventory"))?;
        let disks = inventory
            .as_ref()
            .map(|s| MachineFacts::from_items(s.items()))
            .unwrap_or_default();
        Ok(Names::from_facts(disks, entries))
    }

    /// [`Names::new`] with the facts of an inventory snapshot already read (`MachineFacts::default()` without one).
    pub(crate) fn from_facts(disks: MachineFacts, entries: &[SeriesEntry]) -> Names {
        let set = |pred: &dyn Fn(&SeriesEntry) -> bool| -> BTreeSet<String> {
            entries
                .iter()
                .filter(|e| pred(e))
                .map(|e| e.entity.clone())
                .collect()
        };
        Names {
            disks,
            nvme_entities: set(&|e| e.source == "nvme"),
            wifi_entities: set(&|e| e.metric == "net.wifi.rssi"),
        }
    }

    pub(crate) fn resource(&self, kind: ResourceKind, entity: &str) -> ResourceRef {
        let Ok(key) = EntityKey::parse(entity) else {
            return ResourceRef::new(kind, "");
        };
        match kind {
            ResourceKind::Gpu | ResourceKind::Vram => {
                ResourceRef::new(kind, &gpu_device(&key).unwrap_or_default())
            }
            ResourceKind::Disk => {
                let model = disk_model(&key).unwrap_or_default();
                // BC-2952: the key's model has the whitespace runs of the inventory's collapsed (compared word by
                // word, as the classifier's inventory does).
                let class = self.disks.disk(&model).map(|d| d.class);
                let media = match class {
                    Some(DiskClass::Hdd) => Some(Media::Hdd),
                    Some(DiskClass::Nvme) => Some(Media::Nvme),
                    Some(DiskClass::Unknown) | None => {
                        self.nvme_entities.contains(entity).then_some(Media::Nvme)
                    }
                };
                ResourceRef::disk(&sanitize::text(&model, 64), media)
            }
            ResourceKind::Net => ResourceRef::new(
                kind,
                if self.wifi_entities.contains(entity) {
                    "Wi-Fi"
                } else {
                    "wired"
                },
            ),
            _ => ResourceRef::new(kind, ""),
        }
    }

    pub(crate) fn of_code(&self, code: u8, entity: &str) -> Option<ResourceRef> {
        Some(self.resource(record::kind_of_code(code)?, entity))
    }
}

/// Per (day, workload) accumulators, in f64 for the shared bucket values.
#[derive(Default)]
struct Acc {
    seconds: u64,
    confidence_sum: f64,
    confidence_n: f64,
    states: BTreeMap<u8, u64>,
    dominant: BTreeMap<ResourceRef, u64>,
    on: BTreeMap<ResourceRef, f64>,
    tags: BTreeMap<u8, f64>,
    /// D-17: the overlap seconds per code, shared as the tags are.
    overlaps: BTreeMap<u8, f64>,
}

/// The active (not IDLE) seconds of each workload code in a bucket.
fn active_seconds(b: &LabelBucket) -> BTreeMap<u8, u64> {
    let mut per_w: BTreeMap<u8, u64> = BTreeMap::new();
    for (c, n) in &b.combos {
        let Some(w) = c.workload else { continue };
        if State::from_code(c.state).is_none_or(|s| s == State::Idle) {
            continue;
        }
        let e = per_w.entry(w).or_default();
        *e = e.saturating_add(u64::from(*n));
    }
    per_w
}

/// The part of a bucket's tag seconds that a workload with `n` of the bucket's `total` active seconds gets: tags are
/// counted over every second of the bucket, IDLE included, so only the active part is shared, in proportion.
fn tag_share(n: u64, total: u64, b: &LabelBucket) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let all = f64::from(b.seconds.max(1));
    n as f64 / total as f64 * (total as f64 / all).min(1.0)
}

fn days(
    names: &Names,
    rollups: &[LabelRollup],
    out: &mut Vec<DayAggregate>,
    versions: &mut BTreeSet<u32>,
) {
    for r in rollups {
        let resources: Vec<Option<ResourceRef>> = r
            .resources
            .iter()
            .map(|(suffix, entity)| {
                record::resource_metric(&format!("label.role.{suffix}"))
                    .map(|(k, _)| names.resource(k, entity))
            })
            .collect();
        let mut by_workload: BTreeMap<u8, Acc> = BTreeMap::new();
        for b in &r.buckets {
            versions.extend(b.versions.iter().copied());
            let mut per_w: BTreeMap<u8, u64> = BTreeMap::new();
            for (c, n) in &b.combos {
                let Some(w) = c.workload else { continue };
                if State::from_code(c.state).is_none_or(|s| s == State::Idle) {
                    continue;
                }
                *per_w.entry(w).or_default() += u64::from(*n);
                let acc = by_workload.entry(w).or_default();
                acc.seconds += u64::from(*n);
                *acc.states.entry(c.state).or_default() += u64::from(*n);
                if let Some(res) = c.dominant.and_then(|i| resources.get(i).cloned().flatten()) {
                    *acc.dominant.entry(res).or_default() += u64::from(*n);
                }
            }
            let total: u64 = per_w.values().sum();
            if total == 0 {
                continue;
            }
            for (w, n) in per_w {
                let share = n as f64 / total as f64;
                let acc = by_workload.entry(w).or_default();
                // The bucket's confidence is the mean over all its seconds; each workload gets its seconds' part.
                if let Some(c) = b.mean_confidence() {
                    acc.confidence_sum += c * n as f64;
                    acc.confidence_n += n as f64;
                }
                for (i, on) in &b.on {
                    if let Some(res) = resources.get(*i).cloned().flatten() {
                        *acc.on.entry(res).or_default() += f64::from(*on) * share;
                    }
                }
                let part = tag_share(n, total, b);
                for (bit, s) in &b.tags {
                    *acc.tags.entry(*bit).or_default() += f64::from(*s) * part;
                }
                // D-17: an overlap is a part of its tag's seconds, counted over the same seconds, so it is shared
                // in the same proportion.
                for (code, s) in &b.overlaps {
                    *acc.overlaps.entry(*code).or_default() += f64::from(*s) * part;
                }
            }
        }
        let day = Date::of(r.day);
        // D-17: a rollup stored before the overlaps did not measure them.
        let counted = r.overlaps_counted;
        for (w, acc) in by_workload {
            let Some(workload) = Workload::from_code(w) else {
                continue;
            };
            if acc.seconds == 0 {
                continue;
            }
            let overlap = |code: u8| {
                acc.overlaps
                    .get(&code)
                    .map_or(0, |v| v.round().max(0.0) as u64)
            };
            let overlaps = counted.then(|| Overlaps {
                air_link_net: overlap(AIR_LINK_NET_ON.code),
                ecore_cpu: overlap(ECORE_CPU_DOMINANT.code),
            });
            out.push(DayAggregate {
                workload,
                day,
                seconds: acc.seconds,
                confidence_sum: acc.confidence_sum,
                confidence_n: acc.confidence_n.round() as u64,
                states: acc
                    .states
                    .into_iter()
                    .filter_map(|(s, n)| Some((State::from_code(s)?, n)))
                    .collect(),
                dominant: acc.dominant.into_iter().collect(),
                on: acc
                    .on
                    .into_iter()
                    .map(|(r, v)| (r, v.round() as u64))
                    .filter(|(_, v)| *v > 0)
                    .collect(),
                tags: acc
                    .tags
                    .into_iter()
                    .filter_map(|(bit, v)| Some((tag_of_bit(bit)?, v.round() as u64)))
                    .filter(|(_, v)| *v > 0)
                    .collect(),
                overlaps,
            });
        }
    }
}

/// The seconds of a bucket tagged `t`.
fn bucket_tag(b: &LabelBucket, t: Tag) -> u64 {
    let bit = t as u8;
    b.tags
        .iter()
        .filter(|(x, _)| *x == bit)
        .fold(0u64, |a, (_, n)| a.saturating_add(u64::from(*n)))
}

/// A lower bound of a bucket's seconds at one or more of X.power's limits (N3A-F01, BC-1600), at most the bucket's
/// length.
fn bucket_power(r: &LabelRollup, b: &LabelBucket) -> u64 {
    let length = u64::try_from(r.level.seconds()).unwrap_or(u64::MAX);
    power_union_bound(
        bucket_tag(b, Tag::Pl1Limit),
        bucket_tag(b, Tag::Pl2Limit),
        bucket_tag(b, Tag::PptLimit),
        bucket_tag(b, Tag::ProbablePowerLimit),
    )
    .min(length)
}

/// The hours (start, µs) whose L1 buckets hold MEM ON, COMMIT ON, `thermal_limit` or power-limit seconds (X.power's
/// tags, N3A-F01: their union per second is read from the labels), at most [`MAX_SCAN_HOURS`], and how many hours hold
/// such seconds in all. N3V-F04: the hours rank by their MEM ON, COMMIT ON and `thermal_limit` seconds first (what a
/// stress tool's seconds are left out of), then (item 463) by their `clock_deficit` seconds (without the processor's
/// temperature a stress hour has no `thermal_limit` second; ranked second, so that long builds whose clock falls do
/// not push a short stress-tool hour of MEM or COMMIT seconds out, review R472), then by their power-limit seconds,
/// so long power-limited builds take only the reads the other hours leave.
fn scan_hours(rollups: &[LabelRollup]) -> (Vec<i64>, usize) {
    ranked_hours(hour_seconds(rollups))
}

/// Per hour (index since the epoch) whose L1 buckets hold some: the stress-relevant seconds (MEM ON, COMMIT ON and
/// `thermal_limit`), the `clock_deficit` seconds, then the power-limit seconds ([`scan_hours`]).
fn hour_seconds(rollups: &[LabelRollup]) -> BTreeMap<i64, (u64, u64, u64)> {
    let mut by_hour: BTreeMap<i64, (u64, u64, u64)> = BTreeMap::new();
    for r in rollups {
        let wanted: BTreeSet<usize> = r
            .resources
            .iter()
            .enumerate()
            .filter(|(_, (suffix, _))| {
                record::resource_metric(&format!("label.role.{suffix}"))
                    .is_some_and(|(k, _)| matches!(k, ResourceKind::Mem | ResourceKind::Commit))
            })
            .map(|(i, _)| i)
            .collect();
        for b in &r.buckets {
            let on =
                b.on.iter()
                    .filter(|(i, _)| wanted.contains(i))
                    .fold(0u64, |a, (_, n)| a.saturating_add(u64::from(*n)));
            let stress = on.saturating_add(bucket_tag(b, Tag::ThermalLimit));
            let deficit = bucket_tag(b, Tag::ClockDeficit);
            let power = bucket_power(r, b);
            if stress > 0 || deficit > 0 || power > 0 {
                let hour = r.bucket_start(b).micros().div_euclid(HOUR_US);
                let e = by_hour.entry(hour).or_default();
                *e = (
                    e.0.saturating_add(stress),
                    e.1.saturating_add(deficit),
                    e.2.saturating_add(power),
                );
            }
        }
    }
    by_hour
}

/// The hours of `by_hour` ([`hour_seconds`]) in [`scan_hours`]'s rank (start, µs), at most [`MAX_SCAN_HOURS`], and how
/// many there are in all.
fn ranked_hours(by_hour: BTreeMap<i64, (u64, u64, u64)>) -> (Vec<i64>, usize) {
    let mut hours: Vec<(i64, (u64, u64, u64))> = by_hour.into_iter().collect();
    let all = hours.len();
    hours.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    hours.truncate(MAX_SCAN_HOURS);
    let hours = hours
        .into_iter()
        .map(|(h, _)| h.saturating_mul(HOUR_US))
        .collect();
    (hours, all)
}

/// Item 529 (BC-977, BC-3492): an hour whose seconds the label rollups leave out for a block moved to quarantine
/// ([`quarantined_label_hours`]): the block's cause, and whether the scan reads its series (the hour is then unknown to
/// the scan as well, without a read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftOutHour {
    cause: String,
    scanned: bool,
}

/// Item 529 (BC-977, BC-3492): the hours (start, µs) of the days of `rollups` whose seconds the label rollups left out
/// for a block moved to quarantine, which [`scan_hours`] cannot find. The daily job leaves out the seconds of a block of
/// a series that places a second in the rollups (`label_rollup::leaves_seconds_out`: the state, the workload, the tags
/// and every role, whether the scan reads it or not) whose samples are unknown (`label_rollup::completed_day`), and so
/// does the rollup of a day computed before the job. An hour counts when it holds ticks of such a block (a quarantined chunk
/// keeps its block's ticks, which the reader gives without a value; a quarantined ticks row keeps none, and neither do
/// the rollups) and the rollups hold no second of the block's part of it: a block moved after its day's rollups were
/// written (an upgrade's blob rewrite, a later night's compaction of an older day) left them whole, and the scan finds
/// its hours there. `scanned` says whether a series the scan reads (`reads`) has such a block in the hour. A block
/// counts whole, also once a relabel wrote it again, as the rollups leave it out whole
/// ([`crate::advice_reads::unread_blocks`], review 581-robustness-1).
///
/// BOUND: one read of the ticks of each quarantined block of these series in the window (blocks of several series with
/// the same span are read once), and the rollups' minutes of the window once. Item 609 (review 609-robustness-1): a
/// series with more moved blocks in the window than [`crate::advice_reads::MAX_MOVED_BLOCKS`] gives one span over the
/// window ([`crate::advice_reads::UnreadSpan::past_bound`]), read over by no series: each hour of the window that
/// holds no second in the rollups counts, one entry per hour.
pub(crate) fn quarantined_label_hours(
    view: &StoreView,
    entries: &[SeriesEntry],
    rollups: &[LabelRollup],
    reads: impl Fn(&str) -> bool,
) -> Result<BTreeMap<i64, LeftOutHour>, String> {
    let mut out: BTreeMap<i64, LeftOutHour> = BTreeMap::new();
    let days = rollups.iter().map(|r| r.day.micros());
    let (Some(from), Some(last)) = (days.clone().min(), days.max()) else {
        return Ok(out);
    };
    let range = (
        Timestamp::from_micros(from),
        Timestamp::from_micros(last.saturating_add(DAY_US)),
    );
    // The seconds of each minute bucket of the window (start, µs).
    let minutes: BTreeMap<i64, u64> = rollups
        .iter()
        .flat_map(|r| {
            r.buckets
                .iter()
                .map(move |b| (r.bucket_start(b).micros(), u64::from(b.seconds)))
        })
        .collect();
    let holds_seconds = |a: i64, b: i64| a < b && minutes.range(a..b).any(|(_, n)| *n > 0);
    // The hours with ticks of each span read (group, from, to).
    let mut ticks: BTreeMap<(u16, i64, i64), BTreeSet<i64>> = BTreeMap::new();
    let labels = entries.iter().filter(|e| {
        e.metric.starts_with("label.") && perfy_store::label_rollup::leaves_seconds_out(&e.metric)
    });
    for e in labels {
        let scanned = reads(&e.metric);
        for u in crate::advice_reads::unread_blocks(view, e, &[], range).map_err(ctx("labels"))? {
            // Item 609 (review 609-robustness-1): a span past the bound of moved blocks stands for the whole window,
            // not a block; its ticks are unknown, so every hour of it may hold some, without a read over it.
            let every_hour: BTreeSet<i64>;
            let hours = if u.past_bound {
                every_hour = hours_of(u.from, u.to);
                &every_hour
            } else {
                match ticks.entry((e.group.0, u.from, u.to)) {
                    std::collections::btree_map::Entry::Occupied(o) => o.into_mut(),
                    std::collections::btree_map::Entry::Vacant(v) => {
                        let read = view
                            .read_series(
                                e.id,
                                Timestamp::from_micros(u.from),
                                Timestamp::from_micros(u.to),
                            )
                            .map_err(ctx("labels"))?;
                        v.insert(
                            read.points
                                .iter()
                                .map(|p| p.ts.micros().div_euclid(HOUR_US).saturating_mul(HOUR_US))
                                .collect(),
                        )
                    }
                }
            };
            for &hour in hours.iter() {
                let (a, b) = (hour.max(u.from), hour.saturating_add(HOUR_US).min(u.to));
                if holds_seconds(a, b) {
                    continue;
                }
                let left = LeftOutHour {
                    cause: u.cause.to_string(),
                    scanned,
                };
                match out.entry(hour) {
                    std::collections::btree_map::Entry::Vacant(v) => {
                        v.insert(left);
                    }
                    std::collections::btree_map::Entry::Occupied(mut o) => {
                        if scanned && !o.get().scanned {
                            o.insert(left);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// The starts (µs) of the hours that meet `[from, to)`, for a span whose ticks are unknown.
fn hours_of(from: i64, to: i64) -> BTreeSet<i64> {
    let mut out = BTreeSet::new();
    let mut h = from.div_euclid(HOUR_US).saturating_mul(HOUR_US);
    while h < to {
        out.insert(h);
        let next = h.saturating_add(HOUR_US);
        if next <= h {
            break;
        }
        h = next;
    }
    out
}

/// Item 529 (BC-3492, review 529-correctness-2 and 529-robustness-2): which of the hours `left` the label rollups left
/// out ([`quarantined_label_hours`]) the cross scan reads, given the hours it ranked (`hours`, at most
/// [`MAX_SCAN_HOURS`]) and every hour it counted (`ranked`, start µs). An hour already counted is left to the ranked
/// read: it has seconds in the rollups beyond the block. An hour of a series the scan reads is unknown without a read.
/// The others (a block of a role the scan does not read, such as a GPU's) are read, the newest first, while the scan's
/// bound leaves room ([`MAX_SCAN_HOURS`] hours in all, BC-975), and taken as unknown beyond it: their seconds are in no
/// rollup, so they cannot be counted from the minute buckets as an hour beyond the bound is. Returns the hours to read,
/// the hours taken as unknown, the cause of the first of them, and the hours counted.
fn left_out_hours(
    left: BTreeMap<i64, LeftOutHour>,
    hours: &[i64],
    ranked: &BTreeSet<i64>,
) -> (Vec<i64>, usize, Option<String>, usize) {
    let mut unknown = 0usize;
    let mut cause: Option<String> = None;
    let mut counted = 0usize;
    let mut readable: Vec<(i64, String)> = Vec::new();
    for (hour, l) in left {
        if ranked.contains(&hour) {
            continue;
        }
        counted += 1;
        if l.scanned {
            unknown += 1;
            cause.get_or_insert(l.cause);
        } else {
            readable.push((hour, l.cause));
        }
    }
    let room = MAX_SCAN_HOURS.saturating_sub(hours.len());
    readable.sort_by_key(|(hour, _)| std::cmp::Reverse(*hour));
    let mut read = Vec::new();
    for (k, (hour, c)) in readable.into_iter().enumerate() {
        if k < room {
            read.push(hour);
        } else {
            unknown += 1;
            cause.get_or_insert(c);
        }
    }
    (read, unknown, cause, counted)
}

/// What H1-04's scan covered, for the Inputs paragraph.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct ScanRead {
    /// Hours with MEM ON, COMMIT ON, `thermal_limit` or power-limit seconds, and those read ([`MAX_SCAN_HOURS`]).
    pub hours: usize,
    pub read: usize,
    /// Hours whose labels or process rows did not read (left out), and the first error.
    pub unreadable: usize,
    pub error: Option<String>,
    /// Hours not read because the evaluation's bound of process-row block reads was spent (BOUND-FOLLOW,
    /// `advice_cmd::STRESS_BLOCKS_MAX`): not checked for a stress tool, as the hours beyond [`MAX_SCAN_HOURS`]
    /// ([`CrossDay::unchecked`], N4-DSR-F-01). The scan reads its hours in rank order, so the bound refuses the
    /// lowest-ranked ones.
    pub not_checked: usize,
    /// The first error of the clock reads of X.cooling's measured clocks (COOLING-REF); the hours still count.
    pub clock_error: Option<String>,
    /// Item 514 (BC-132): the 4 h blocks scanned that a clock read error left without clocks (their stored tags
    /// count), and those a temperature-limit read error left without limits, for the Inputs line of `clock_error`.
    pub clocks_left: usize,
    pub limits_left: usize,
    /// N3C-F03 (BC-1400): `thermal_limit` seconds without a stress tool in which a measured power or current limit
    /// held (`workload_rules::MEASURED_POWER_LIMITS`): left out of the lost clock speed, whatever the reference (the
    /// learned cool-start clock included).
    pub power_held: u64,
    /// N3A-F07 (BC-1600): the thermal-limit seconds with lost clock speed of the hours not read that a measured power or
    /// current limit may explain, from the minute buckets (`CrossDay::thermal_power_unread`), taken off the lost clock
    /// speed.
    pub power_bound: u64,
}

/// One cross-workload day being counted.
fn cross_day(w: Workload, day: Date) -> CrossDay {
    CrossDay {
        workload: w,
        day,
        stress_seconds: 0,
        stress_mem_on: 0,
        stress_commit_on: 0,
        stress_cpu_on: 0,
        stress_thermal: 0,
        stress_deficit: 0,
        stress_power: [0; 4],
        thermal_read: 0,
        thermal_deficit: 0,
        power_read: 0,
        power_unread: 0,
        thermal_power_unread: 0,
        probable_read: 0,
        probable_temp: 0,
        unchecked: Unchecked::default(),
    }
}

/// H1-04 (BC-990): per UTC day and workload, the seconds in which a known stress tool ran in the process rows
/// (`perfy_analyze::workload::is_stress_tool`, as D4 reads them) and the `thermal_limit` seconds, read from the
/// hours of [`scan_hours`] (process rows through the shared stress-tool hours, [`crate::advice_cmd::StressHours`]);
/// and the stress tools seen. A read error leaves the hour out and is counted: the scan is an optional input, never a
/// reason to lose the advice; an interrupted read ends the evaluation (BOUND, BC-975).
///
/// ADVICE-PARTS (BC-1111): the labels are read once per 4 h block for the scanned hours it holds (from the first to
/// the last of them), not once per hour: each one-hour read decoded the whole block (4 h, or the compacted day) of
/// every label series again. At most 4 h of labels are held at once.
///
/// COOLING-REF (DEC-152): with the labels, the block's package actual frequency and package temperatures are read;
/// each labelled second gets the episode reference clock the classifier used: the one stored with the labels
/// (`label.clock.reference`, N3C-F01), and for labels written before that series existed the one rebuilt from the
/// stored CPU_ALL score (`tags::EpisodeClock`, from [`COOLING_PREROLL_US`] before the block's first hour, so that an
/// all-core run that began shortly before it has its first seconds). The `thermal_limit` seconds with
/// `clock_deficit` and without a stress tool give the medians of [`CoolingClocks`]. A clock read error leaves the
/// clocks out, not the hour. N3V-F05: `tjmax_known` says that the CPU facts table gives the processor's TjMax; else
/// the stored temperature limits of each block are read too.
///
/// Item 504 (F4 of the performance hunt): only the label series the scan uses are read ([`scan_metric`]: at most 8,
/// 6 of the 16 of the 14-day measure store), where it read every label series of the catalogue, and each series
/// keeps the blocks of its last read for the next block ([`SeriesReads::last_read`]: a compacted day whose blocks
/// the scan reads one after the other is decoded once). The result is that of plain reads of every label series
/// (`advice_reads_tests`), except that a read error of a label series the scan does not use, or a block of it that
/// does not decode (item 514), no longer leaves the block's hours unread.
///
/// Item 514 (BC-977): an hour that meets a block of a label series the scan reads that does not decode is unknown, as
/// an hour whose labels did not read, and a clock, temperature or limit block that does not decode is a clock read
/// error. Labels of older builds rebuild their reference clock over the seconds read, so that a run that began in such
/// a block starts again after it, as after a gap.
fn cross_scan(
    view: &StoreView,
    entries: &[SeriesEntry],
    rollups: &[LabelRollup],
    shared: &crate::advice_cmd::StressHours,
    learned: (Option<f64>, bool),
) -> Result<CrossScan, String> {
    cross_scan_with(
        view,
        entries,
        rollups,
        shared,
        learned,
        &mut SeriesReads::last_read(),
    )
}

/// The label series the cross scan uses (item 504): [`CrossCount::hour`] reads the state, the workload, the tags and
/// the roles of memory, commit and all-core CPU (`StoredLabel::on`); [`episode_references`] reads the stored
/// reference clock and the all-core CPU score. The scan's labels of these series equal those of every series for
/// what it reads of them.
fn scan_metric(metric: &str) -> bool {
    match metric {
        "label.state" | "label.workload" | "label.tags" | record::REFERENCE_METRIC => true,
        m => record::resource_metric(m).is_some_and(|(kind, role)| match kind {
            ResourceKind::Mem | ResourceKind::Commit => role,
            ResourceKind::CpuAll => true,
            _ => false,
        }),
    }
}

/// [`cross_scan`] reading its series through `reads` (the tests compare it with `SeriesReads::reference`).
pub(crate) fn cross_scan_with(
    view: &StoreView,
    entries: &[SeriesEntry],
    rollups: &[LabelRollup],
    shared: &crate::advice_cmd::StressHours,
    (learned, tjmax_known): (Option<f64>, bool),
    reads: &mut SeriesReads,
) -> Result<CrossScan, String> {
    let every = reads.every_label();
    let mut count = CrossCount {
        learned,
        tjmax_known,
        ..CrossCount::default()
    };
    let clock_ids = ClockSeries::of(entries);
    let since = reference_since(entries);
    let (mut hours, all) = scan_hours(rollups);
    // Every hour counted in `all`, the ranked ones beyond the bound included (a second pass over the minute buckets).
    let ranked: BTreeSet<i64> = hour_seconds(rollups)
        .into_keys()
        .map(|h| h.saturating_mul(HOUR_US))
        .collect();
    // Item 529 (BC-3492): the hours the label rollups left out for a quarantined block.
    let left = quarantined_label_hours(view, entries, rollups, |m| every || scan_metric(m))?;
    let (left_read, left_unknown, left_cause, left_counted) = left_out_hours(left, &hours, &ranked);
    hours.extend(left_read);
    let mut read = ScanRead {
        hours: all.saturating_add(left_counted),
        ..ScanRead::default()
    };
    // The hours (index, UTC) whose labels and process rows were read.
    let mut read_hours: BTreeSet<i64> = BTreeSet::new();
    // N4-DSR-F-01 (BC-2730): the blocks in the rank of their highest-ranked hour ([`scan_hours`] gives the hours
    // highest first), so that a spent bound of block reads refuses the lowest-ranked hours, not the newest.
    let mut by_block: Vec<(i64, Vec<i64>)> = Vec::new();
    for start in hours {
        let block = start.div_euclid(SCAN_BLOCK_US);
        match by_block.iter_mut().find(|(b, _)| *b == block) {
            Some((_, starts)) => starts.push(start),
            None => by_block.push((block, vec![start])),
        }
    }
    for (_, mut starts) in by_block {
        crate::advice_cmd::checkpoint()?;
        starts.sort_unstable();
        let (Some(&first), Some(&last)) = (starts.first(), starts.last()) else {
            continue;
        };
        // N3C-F15: labels that carry the stored reference need no preroll.
        let preroll = if since.is_some_and(|s| s <= first) {
            0
        } else {
            COOLING_PREROLL_US
        };
        let from = Timestamp::from_micros(first.saturating_sub(preroll));
        let to = Timestamp::from_micros(last.saturating_add(HOUR_US));
        let crate::timeline::StoredRead { labels, unread, .. } =
            match crate::advice_cmd::optional(crate::timeline::stored_labels(
                view,
                entries,
                (from, to),
                |m| every || scan_metric(m),
                reads,
            ))? {
                Ok(read) => read,
                Err(e) => {
                    read.read += starts.len();
                    read.unreadable += starts.len();
                    read.error.get_or_insert(e);
                    continue;
                }
            };
        // Item 514 (BC-977): an hour that meets a block of a label series the scan reads that does not decode is unknown,
        // as an hour whose labels did not read: its seconds come from the rollups, not checked (`unread_buckets`).
        // Before, its seconds read as seconds without the block's series: no tag, no MEM ON, or no label at all.
        let (starts, unknown): (Vec<i64>, Vec<i64>) = starts.into_iter().partition(|start| {
            !unread
                .iter()
                .any(|u| u.meets(*start, start.saturating_add(HOUR_US)))
        });
        if let Some(u) = unread.iter().find(|u| {
            unknown
                .iter()
                .any(|start| u.meets(*start, start.saturating_add(HOUR_US)))
        }) {
            read.read += unknown.len();
            read.unreadable += unknown.len();
            read.error
                .get_or_insert_with(|| format!("labels: {}", u.cause));
        }
        if starts.is_empty() {
            continue;
        }
        // A clock read error leaves the block without clocks (the stored tags count; N3A-F03: its inferred
        // power-limit seconds say nothing about the temperature).
        count.clocks = match crate::advice_cmd::optional(clock_ids.read(view, from, to, reads))? {
            Ok(clocks) => {
                let references = episode_references(&labels, &clocks, since);
                Some((clocks, references))
            }
            Err(e) => {
                read.clock_error.get_or_insert(e);
                read.clocks_left += 1;
                None
            }
        };
        // N3V-F05: without a TjMax, a second's temperature counts only with a stored limit; a read error leaves
        // none (the inferred limit is then worded as a power or a temperature limit).
        count.limits = if tjmax_known || count.clocks.is_none() {
            BTreeSet::new()
        } else {
            match crate::advice_cmd::optional(clock_ids.limit_seconds(view, from, to, reads))? {
                Ok(limits) => limits,
                Err(e) => {
                    read.clock_error.get_or_insert(e);
                    read.limits_left += 1;
                    BTreeSet::new()
                }
            }
        };
        for start in starts {
            let stress =
                match crate::advice_cmd::optional(shared.get(view, start.div_euclid(HOUR_US)))? {
                    Ok(Some(s)) => {
                        read.read += 1;
                        s
                    }
                    // BOUND-FOLLOW: the evaluation's bound of block reads is spent; as an hour not read, the
                    // analyser takes its seconds from the rollups, as not checked for a stress tool (N4-DSR-F-01).
                    Ok(None) => {
                        read.not_checked += 1;
                        continue;
                    }
                    Err(e) => {
                        read.read += 1;
                        read.unreadable += 1;
                        read.error.get_or_insert(e);
                        continue;
                    }
                };
            let end = start.saturating_add(HOUR_US);
            let lo = labels.partition_point(|l| l.t.micros() < start);
            let hi = labels.partition_point(|l| l.t.micros() < end);
            count.hour(labels.get(lo..hi).unwrap_or_default(), &stress);
            read_hours.insert(start.div_euclid(HOUR_US));
        }
    }
    // Item 529 (BC-3492): the hours left out of the rollups that the scan takes as unknown without reading them, named
    // after the hours it read, as an unknown hour it read would be.
    if left_unknown > 0 {
        read.read += left_unknown;
        read.unreadable += left_unknown;
        if let Some(cause) = left_cause {
            read.error.get_or_insert_with(|| format!("labels: {cause}"));
        }
    }
    // N3A-F01, N3A-F07: the hours not read (beyond the bound, or unreadable) count their power-limit seconds, and the
    // lost-clock seconds a measured limit may explain, from their minute buckets.
    read.power_bound = unread_buckets(rollups, &read_hours, &mut count.out);
    let cooling = count.cooling.summary();
    read.power_held = count.power_held;
    Ok((
        count.out.into_values().collect(),
        count.tools.into_iter().collect(),
        read,
        cooling,
    ))
}

/// Per (UTC day, workload code): what the unread hours of the day hold for the cross items ([`unread_buckets`]).
#[derive(Default)]
struct UnreadAcc {
    power: f64,
    thermal_power: f64,
    mem_on: f64,
    commit_on: f64,
    thermal: f64,
    lost_clock: f64,
    hours: Unchecked,
}

/// For the hours the scan did not read, from their minute buckets, shared among a bucket's workloads as [`days`]
/// shares its tags and added to the cross day of each workload (a day without a scanned hour gets a row of its own):
/// X.power's seconds at a power limit ([`bucket_power`], a lower bound of the union; N3A-F01), and X.cooling's
/// thermal seconds with lost clock speed that a measured power or current limit may explain ([`bucket_thermal_power`];
/// N3A-F07). N4-DSR-F-01 (BC-2730): no stress-tool check covered those hours, so their MEM ON and COMMIT ON seconds
/// (shared as [`days`] shares the ON-seconds), their lost-clock seconds (per bucket the smaller of its thermal-limit
/// and clock-deficit seconds, shared as its tags; N4-F01-02, N4-F01R-01) and the hours with MEM ON, COMMIT ON,
/// lost-clock or power-limit seconds go to [`CrossDay::unchecked`], for the cross items not to conclude from them; a
/// day with thermal-limit seconds in them gets a row. Returns the total of the lost-clock seconds a measured limit may explain, for the
/// Inputs paragraph.
fn unread_buckets(
    rollups: &[LabelRollup],
    read_hours: &BTreeSet<i64>,
    out: &mut BTreeMap<(Date, u8), CrossDay>,
) -> u64 {
    let mut acc: BTreeMap<(Date, u8), UnreadAcc> = BTreeMap::new();
    for r in rollups {
        let day = Date::of(r.day);
        let of_kind = |k: ResourceKind| -> BTreeSet<usize> {
            r.resources
                .iter()
                .enumerate()
                .filter(|(_, (suffix, _))| {
                    record::resource_metric(&format!("label.role.{suffix}"))
                        .is_some_and(|(kind, _)| kind == k)
                })
                .map(|(i, _)| i)
                .collect()
        };
        let (mem, commit) = (of_kind(ResourceKind::Mem), of_kind(ResourceKind::Commit));
        for b in &r.buckets {
            let hour = r.bucket_start(b).micros().div_euclid(HOUR_US);
            if read_hours.contains(&hour) {
                continue;
            }
            let on = |set: &BTreeSet<usize>| {
                b.on.iter()
                    .filter(|(i, _)| set.contains(i))
                    .fold(0u64, |a, (_, n)| a.saturating_add(u64::from(*n)))
            };
            let (mem_on, commit_on) = (on(&mem), on(&commit));
            let power = bucket_power(r, b);
            let thermal_power = bucket_thermal_power(b);
            // N4-F01R-01: the lost-clock seconds of an hour not read are bounded by the bucket's own clock-deficit
            // seconds (`Unchecked::lost_clock`), and name its hour; its thermal-limit seconds still give the day a
            // row, so that `cross_days` never takes the day-level bound for it.
            let thermal = bucket_tag(b, Tag::ThermalLimit);
            let lost = thermal.min(bucket_tag(b, Tag::ClockDeficit));
            if power == 0 && thermal_power == 0 && mem_on == 0 && commit_on == 0 && thermal == 0 {
                continue;
            }
            let per_w = active_seconds(b);
            let total: u64 = per_w.values().sum();
            // The hour of the UTC day, 0 to 23.
            let bit = u32::try_from(hour.rem_euclid(24))
                .ok()
                .and_then(|h| 1u32.checked_shl(h))
                .unwrap_or(0);
            for (w, n) in per_w {
                let part = tag_share(n, total, b);
                let share = if total == 0 {
                    0.0
                } else {
                    n as f64 / total as f64
                };
                let e = acc.entry((day, w)).or_default();
                e.power += power as f64 * part;
                e.thermal_power += thermal_power as f64 * part;
                e.mem_on += mem_on as f64 * share;
                e.commit_on += commit_on as f64 * share;
                e.thermal += thermal as f64 * part;
                e.lost_clock += lost as f64 * part;
                let mark = |mask: &mut u32, seconds: u64| {
                    if seconds > 0 {
                        *mask |= bit;
                    }
                };
                mark(&mut e.hours.mem_hours, mem_on);
                mark(&mut e.hours.commit_hours, commit_on);
                mark(&mut e.hours.thermal_hours, lost);
                mark(&mut e.hours.power_hours, power);
            }
        }
    }
    let mut thermal_power_total = 0u64;
    for ((day, code), a) in acc {
        let Some(w) = Workload::from_code(code) else {
            continue;
        };
        let (p, tp) = (a.power.round() as u64, a.thermal_power.round() as u64);
        let (mem_on, commit_on) = (a.mem_on.round() as u64, a.commit_on.round() as u64);
        let (thermal, lost) = (a.thermal.round() as u64, a.lost_clock.round() as u64);
        let marked =
            a.hours.mem_hours | a.hours.commit_hours | a.hours.thermal_hours | a.hours.power_hours;
        if p > 0 || tp > 0 || mem_on > 0 || commit_on > 0 || thermal > 0 || marked != 0 {
            let c = out.entry((day, code)).or_insert_with(|| cross_day(w, day));
            c.power_unread = c.power_unread.saturating_add(p);
            c.thermal_power_unread = c.thermal_power_unread.saturating_add(tp);
            thermal_power_total = thermal_power_total.saturating_add(tp);
            let u = &mut c.unchecked;
            u.mem_on = u.mem_on.saturating_add(mem_on);
            u.commit_on = u.commit_on.saturating_add(commit_on);
            u.lost_clock = u.lost_clock.saturating_add(lost);
            u.mem_hours |= a.hours.mem_hours;
            u.commit_hours |= a.hours.commit_hours;
            u.thermal_hours |= a.hours.thermal_hours;
            u.power_hours |= a.hours.power_hours;
        }
    }
    thermal_power_total
}

/// N3A-F07 (BC-1600): a bucket's `thermal_limit` seconds with `clock_deficit` that a measured power or current limit
/// may explain: the smallest of its thermal-limit, clock-deficit and largest single-limit seconds. The largest limit
/// is a lower bound of their union (a second at PPT and EDC counts once), and the result never exceeds the bucket's
/// lost-clock seconds (power-limit seconds outside them, or in another bucket, take nothing off).
fn bucket_thermal_power(b: &LabelBucket) -> u64 {
    let largest = perfy_analyze::advice::workload_rules::MEASURED_POWER_LIMITS
        .iter()
        .map(|t| bucket_tag(b, *t))
        .max()
        .unwrap_or(0);
    bucket_tag(b, Tag::ThermalLimit)
        .min(bucket_tag(b, Tag::ClockDeficit))
        .min(largest)
}

/// What [`cross_scan`] gives: the cross days, the stress tools seen, what it read, and X.cooling's clocks.
type CrossScan = (Vec<CrossDay>, Vec<String>, ScanRead, Option<CoolingClocks>);

/// The labels of a read covering the scanned hours of one 4 h block (ADVICE-PARTS).
const SCAN_BLOCK_US: i64 = 4 * HOUR_US;

/// COOLING-REF: the clocks are read from this long before a block's first scanned hour (15 min), so that the first
/// seconds of an all-core run that began then are known; a run that began earlier has no reference.
const COOLING_PREROLL_US: i64 = 15 * 60 * 1_000_000;

/// The package clock and temperature series the cross scan reads (COOLING-REF, DEC-152).
#[derive(Debug, Default)]
struct ClockSeries<'a> {
    /// `cpu.freq.actual` of each package, with its package number.
    freq: Vec<(u16, &'a SeriesEntry)>,
    /// #193: `cpu.busy` of each package, which package's clock is the package clock on several packages.
    busy: Vec<(u16, &'a SeriesEntry)>,
    temp: Vec<&'a SeriesEntry>,
    /// N3V-F05: the temperature limits the plateau rule compares the temperature with: Intel's `cpu.temp.limit`
    /// (broker) and the Ryzen Master SDK's cHTC limit `cpu.htc.limit`.
    limit: Vec<&'a SeriesEntry>,
}

/// Item 514 (BC-977): the points of `e` over `[from, to)`, with the spans of the read whose samples are unknown (a
/// block of `e` that does not decode) and that hold a second `keep` accepts. Those seconds are unknown, never seconds
/// without a clock, temperature or limit: the cross scan takes such a span as a read error of its block's clocks
/// ([`ClockSeries::read`], named in the Inputs paragraph), the cool-start clock leaves out the runs it meets. `what`
/// names a read error.
fn read_kept_spans(
    reads: &mut SeriesReads,
    view: &StoreView,
    e: &SeriesEntry,
    (from, to): (Timestamp, Timestamp),
    keep: &impl Fn(i64) -> bool,
    what: &str,
) -> Result<(Vec<perfy_store::reader::RawPoint>, Vec<UnreadSpan>), String> {
    let read = reads.read_known(view, e, from, to).map_err(ctx(what))?;
    let unread = read
        .unread
        .into_iter()
        .filter(|u| {
            let first = u.from.div_euclid(1_000_000);
            let last = u.to.saturating_sub(1).div_euclid(1_000_000);
            (first..=last).any(keep)
        })
        .collect();
    Ok((read.points, unread))
}

/// Per UTC second: the package actual frequency (MHz, the clock package's, [`clock_of`]) and the highest package
/// temperature read (°C).
type Clocks = BTreeMap<i64, (Option<f64>, Option<f64>)>;

/// The package number of a CPU package entity (`cpu/pkgP`, `P` a canonical decimal as the keys are written, #193).
fn package_of(entity: &str) -> Option<u16> {
    let p = entity.strip_prefix("cpu/pkg")?;
    let canonical =
        !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (p == "0" || !p.starts_with('0'));
    canonical.then(|| p.parse().ok()).flatten()
}

/// Item 637 (review 637-robustness-2, BC-3875): the CPU packages whose series [`ClockSeries`] reads at most, those of
/// the lowest package numbers. A desktop or workstation has one or two; a crafted catalogue can name 65,536, and the
/// cross scan's clock read keeps each package's reading of each second of its 4 h 15 min block (15,300 s times 10,000
/// packages made about 153 million entries, computed).
pub(crate) const CLOCK_PACKAGES_MAX: usize = 16;

/// Each package's (load, clock MHz) of one second, by package number.
type PackageClocks = BTreeMap<u16, (Option<f64>, Option<f64>)>;

/// The clock of a second from each package's (load, clock MHz), by package number (#193): the clock package's, as
/// the classifier reads it (`signals::busiest_clock`: the busiest package with a clock reading).
fn clock_of(readings: &PackageClocks) -> Option<f64> {
    let readings: Vec<(Option<f64>, Option<f64>)> = readings.values().copied().collect();
    let i = perfy_analyze::signals::busiest_clock(&readings)?;
    readings.get(i).and_then(|(_, clock)| *clock)
}

impl<'a> ClockSeries<'a> {
    /// `cpu.freq.actual` and `cpu.busy` of every package (#184, #193: the classifier reads the busiest package's
    /// clock), and their temperatures: Tctl (Ryzen Master SDK or PawnIO) and Intel's `cpu.temp.package`, and their
    /// limits. Item 637 (review 637-robustness-2, BC-3875): only the series of the lowest [`CLOCK_PACKAGES_MAX`]
    /// package numbers these series name, so that [`ClockSeries::read_kept`]'s per-second readings of each package
    /// hold at most that many packages a second; before, every package the catalogue named was kept (up to 65,536).
    fn of(entries: &'a [SeriesEntry]) -> ClockSeries<'a> {
        const METRICS: [&str; 6] = [
            "cpu.freq.actual",
            "cpu.busy",
            "cpu.tctl",
            "cpu.temp.package",
            "cpu.temp.limit",
            "cpu.htc.limit",
        ];
        let kept: BTreeSet<u16> = entries
            .iter()
            .filter(|e| METRICS.contains(&e.metric.as_str()))
            .filter_map(|e| package_of(&e.entity))
            .collect::<BTreeSet<u16>>()
            .into_iter()
            .take(CLOCK_PACKAGES_MAX)
            .collect();
        let numbered = |metrics: &[&str]| -> Vec<(u16, &'a SeriesEntry)> {
            entries
                .iter()
                .filter(|e| metrics.contains(&e.metric.as_str()))
                .filter_map(|e| Some((package_of(&e.entity)?, e)))
                .filter(|(p, _)| kept.contains(p))
                .collect()
        };
        let all = |metrics: &[&str]| numbered(metrics).into_iter().map(|(_, e)| e).collect();
        ClockSeries {
            freq: numbered(&["cpu.freq.actual"]),
            busy: numbered(&["cpu.busy"]),
            temp: all(&["cpu.tctl", "cpu.temp.package"]),
            limit: all(&["cpu.temp.limit", "cpu.htc.limit"]),
        }
    }

    /// N3V-F05: the seconds of `[from, to)` with a temperature limit in the plausible range, as the plateau rule
    /// takes it (`signals::temperature_limit_c`). Item 514: a block that does not decode is a read error
    /// ([`read_kept_spans`]).
    fn limit_seconds(
        &self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
        reads: &mut SeriesReads,
    ) -> Result<BTreeSet<i64>, String> {
        let mut out = BTreeSet::new();
        for e in &self.limit {
            crate::advice_cmd::checkpoint()?;
            let (points, unread) =
                read_kept_spans(reads, view, e, (from, to), &|_| true, "temperature limits")?;
            if let Some(u) = unread.first() {
                return Err(format!("temperature limits: {}", u.cause));
            }
            for p in points {
                if temperature_limit_c(p.usable()).is_some() {
                    out.insert(p.ts.micros().div_euclid(1_000_000));
                }
            }
        }
        Ok(out)
    }

    /// The usable values of `[from, to)` by second; a value outside a physical range (a clock outside
    /// `signals::clock_mhz`, as the classifier reads it, N3C-F05; a temperature outside −40 to 200 °C) or not finite
    /// is no reading. Item 514: a block that does not decode is a read error ([`read_kept_spans`]). Item 637
    /// (BC-3771): the read stops at the first series whose read gives a span, whose cause names the error, so it
    /// holds at most one read's spans (its corrupt rows plus 5,120, item 609); before, it kept the spans of every
    /// CPU series of the catalogue over the block's 4 h 15 min range in a list and used only the first.
    fn read(
        &self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
        reads: &mut SeriesReads,
    ) -> Result<Clocks, String> {
        self.read_kept(
            view,
            (from, to),
            true,
            |_| true,
            reads,
            &mut |unread| match unread.first() {
                Some(u) => Err(format!("clocks: {}", u.cause)),
                None => Ok(()),
            },
        )
    }

    /// [`ClockSeries::read`], keeping only the seconds `keep` accepts (N3C-F11), and the frequency only with `freq`.
    /// On several packages each package's load is read too, for the clock package of each second ([`clock_of`]).
    /// Item 514 (BC-977): each read's spans of a block that does not decode and holds a kept second
    /// ([`read_kept_spans`]) go to `unread` as the read returns them; before, its seconds read as seconds without a
    /// clock or a temperature. Item 637 (BC-3771): `unread` checks them and drops them, and an error it returns ends
    /// the read; before, the spans of every series read were gathered in a list returned with the clocks. BOUND of the
    /// readings held: one clock and temperature a kept second, and each package's load and clock a kept second (at most
    /// [`CLOCK_PACKAGES_MAX`] packages, [`ClockSeries::of`]).
    fn read_kept(
        &self,
        view: &StoreView,
        (from, to): (Timestamp, Timestamp),
        freq: bool,
        keep: impl Fn(i64) -> bool,
        reads: &mut SeriesReads,
        unread: &mut impl FnMut(Vec<UnreadSpan>) -> Result<(), String>,
    ) -> Result<Clocks, String> {
        let mut out = Clocks::new();
        // Per second, each package's (load, clock).
        let mut packages: BTreeMap<i64, PackageClocks> = BTreeMap::new();
        let several = self
            .freq
            .iter()
            .map(|(p, _)| *p)
            .collect::<BTreeSet<u16>>()
            .len()
            > 1;
        let none = Vec::new();
        let freq_ids = if freq { &self.freq } else { &none };
        let busy_ids = if freq && several { &self.busy } else { &none };
        let temp_ids: Vec<(u16, &SeriesEntry)> = self.temp.iter().map(|e| (0, *e)).collect();
        for (ids, what) in [(busy_ids, 0), (freq_ids, 1), (&temp_ids, 2)] {
            for (package, e) in ids {
                // Item 637: each series' read stops at the job's interrupt, as the series of a source can be many.
                crate::advice_cmd::checkpoint()?;
                let (points, spans) = read_kept_spans(reads, view, e, (from, to), &keep, "clocks")?;
                unread(spans)?;
                for p in points {
                    let second = p.ts.micros().div_euclid(1_000_000);
                    if !keep(second) {
                        continue;
                    }
                    let Some(v) = p.usable().filter(|v| v.is_finite()) else {
                        continue;
                    };
                    match what {
                        0 => {
                            packages
                                .entry(second)
                                .or_default()
                                .entry(*package)
                                .or_default()
                                .0 = Some(v);
                        }
                        1 => {
                            out.entry(second).or_default();
                            if let Some(mhz) = perfy_analyze::signals::clock_mhz(Some(v / 1e6)) {
                                packages
                                    .entry(second)
                                    .or_default()
                                    .entry(*package)
                                    .or_default()
                                    .1 = Some(mhz);
                            }
                        }
                        _ => {
                            let e = out.entry(second).or_default();
                            if (-40.0..=200.0).contains(&v) {
                                e.1 = Some(e.1.map_or(v, |t: f64| t.max(v)));
                            }
                        }
                    }
                }
            }
        }
        for (second, readings) in &packages {
            if let Some(e) = out.get_mut(second) {
                e.0 = clock_of(readings);
            }
        }
        Ok(out)
    }
}

/// The first tick (µs) from which the labels carry the stored reference clock (`label.clock.reference`, N3C-F01):
/// its series' first stored value; `None` without the series (labels of older builds only).
fn reference_since(entries: &[SeriesEntry]) -> Option<i64> {
    entries
        .iter()
        .filter(|e| {
            e.group == perfy_collect::groups::LABEL_GROUP.id
                && e.metric == record::REFERENCE_METRIC
                && package_of(&e.entity).is_some()
        })
        .filter_map(|e| e.first_ts.map(|t| t.micros()))
        .min()
}

/// The episode reference clock of each labelled second, as the classifier used it: from `since` on the one stored
/// with the labels (N3C-F01); before it (labels of older builds) rebuilt with `tags::EpisodeClock` over the stored
/// CPU_ALL score (an episode is a run of ACTIVE seconds with S̃ ≥ .6; a missing second or an IDLE second ends it).
fn episode_references(
    labels: &[record::StoredLabel],
    clocks: &Clocks,
    since: Option<i64>,
) -> BTreeMap<i64, f64> {
    let mut out = BTreeMap::new();
    let mut clock = perfy_analyze::tags::EpisodeClock::default();
    let mut previous: Option<i64> = None;
    for l in labels {
        let second = l.t.micros().div_euclid(1_000_000);
        if since.is_some_and(|s| l.t.micros() >= s) {
            if let Some(r) = l.reference_mhz {
                out.insert(second, r);
            }
            continue;
        }
        if previous.is_some_and(|p| p.saturating_add(1) != second) {
            clock = perfy_analyze::tags::EpisodeClock::default();
        }
        previous = Some(second);
        let active = l.state.is_some_and(|s| s != State::Idle);
        let gate = active
            && l.resources.iter().any(|r| {
                r.kind == ResourceKind::CpuAll
                    && r.score.is_some_and(|s| s >= perfy_analyze::score::ONSET)
            });
        clock.observe(gate, clocks.get(&second).and_then(|c| c.0));
        if let Some(r) = clock.reference_mhz() {
            out.insert(second, r);
        }
    }
    out
}

/// The clocks of the counted `thermal_limit` seconds with `clock_deficit` (COOLING-REF).
#[derive(Default)]
struct CoolingCount {
    clock: Vec<f64>,
    reference: Vec<f64>,
    temp: Vec<f64>,
}

/// The median of `v` (the mean of the two middle values for an even count, as `tags::EpisodeClock`).
fn cooling_median(v: &mut [f64]) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let mid = n / 2;
    match n {
        0 => None,
        _ if n % 2 == 1 => v.get(mid).copied(),
        _ => Some((v.get(mid - 1)? + v.get(mid)?) / 2.0),
    }
}

impl CoolingCount {
    fn summary(mut self) -> Option<CoolingClocks> {
        Some(CoolingClocks {
            seconds: self.clock.len() as u64,
            clock_mhz: cooling_median(&mut self.clock)?,
            reference_mhz: cooling_median(&mut self.reference)?,
            temp_c: cooling_median(&mut self.temp),
            learned: None,
        })
    }
}

/// DEC-152: the cool-start clock reads at most this many all-core runs, the most recent first.
pub(crate) const COOL_STARTS_MAX: usize = 100;
/// A cool start: the run's first temperature reading at least this far below the temperature limit [P].
pub(crate) const COOL_START_MARGIN_C: f64 = 15.0;
/// The cool-start clock needs this many cool starts.
pub(crate) const COOL_STARTS_MIN: usize = 5;
/// The first seconds of a run whose median clock is its start clock (as `tags::EpisodeClock`).
const START_US: i64 = 10 * 1_000_000;

/// What the cool-start clock read, for the Inputs paragraph.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct CoolRead {
    /// The window's start (30 days, or the last CPU or BIOS change), and whether a change set it.
    pub since: Option<Timestamp>,
    pub after_change: bool,
    /// All-core runs in the window, those read, and among them the cool starts with a start clock.
    pub runs: usize,
    pub read: usize,
    pub cool: usize,
    pub learned: Option<f64>,
    pub error: Option<String>,
    /// Item 514 (BC-977, BC-2509): the runs left out because a stored block of a series read around their start does
    /// not decode, and the first cause; the clock is learned from the others.
    pub not_read: usize,
    pub not_read_cause: Option<String>,
}

/// One all-core run's start: the median clock of its first 10 s (MHz, from at least 5 sane readings), its first
/// temperature reading and the temperature limit read in those seconds (°C).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct RunStart {
    pub clock_mhz: Option<f64>,
    pub temp_c: Option<f64>,
    pub limit_c: Option<f64>,
}

/// The learned clock of `starts` (DEC-152): the 90th percentile of the start clocks of the runs whose first
/// temperature is at least [`COOL_START_MARGIN_C`] below their limit (`limit_c`, else `tjmax_c`); `None` with fewer than
/// [`COOL_STARTS_MIN`] such runs. Returns it with the count of cool starts.
pub(crate) fn learned_clock(starts: &[RunStart], tjmax_c: Option<f64>) -> (Option<f64>, usize) {
    let mut clocks: Vec<f64> = starts
        .iter()
        .filter(|s| {
            // N3C-F04: a limit outside the plausible range is none, so the next source counts.
            let limit = temperature_limit_c(s.limit_c).or(temperature_limit_c(tjmax_c));
            matches!((s.temp_c, limit), (Some(t), Some(l)) if t <= l - COOL_START_MARGIN_C)
        })
        .filter_map(|s| clock_mhz(s.clock_mhz))
        .collect();
    let n = clocks.len();
    if n < COOL_STARTS_MIN {
        return (None, n);
    }
    clocks.sort_by(f64::total_cmp);
    let idx = ((n as f64 - 1.0) * 0.9).round() as usize;
    (clocks.get(idx.min(n - 1)).copied(), n)
}

/// Whether an inventory change of `key` is a CPU or BIOS change, which restarts the cool-start window (DEC-152).
pub(crate) fn is_cpu_or_bios_change(key: &str) -> bool {
    key.starts_with("bios.")
        || matches!(
            key,
            "cpu.name"
                | "cpu.vendor"
                | "cpu.family"
                | "cpu.model"
                | "cpu.stepping"
                | "cpu.microcode"
        )
}

/// N3C-F01: the classifier's run that begins with a stored CPU_ALL episode is looked for from this many seconds
/// before the episode's start to this many after it (the S̃ ≥ .6 run begins a few seconds after the raw-score run
/// of the episode; its reference is stored from its 11th second).
const RUN_BEFORE_S: i64 = 15;
const RUN_AFTER_S: i64 = 70;

/// The µs `[from, to)` of the seconds the cool-start clock keeps around a run that starts at the second `s0`: from
/// [`RUN_BEFORE_S`] (and one) before it to [`RUN_AFTER_S`] after it. Both ends grow with `s0`.
fn run_kept(s0: i64) -> (i64, i64) {
    (
        s0.saturating_sub(RUN_BEFORE_S + 1)
            .saturating_mul(1_000_000),
        s0.saturating_add(RUN_AFTER_S).saturating_mul(1_000_000),
    )
}

/// Item 637 (BC-3771): the runs of one UTC day of the cool-start clock that a span read meets, each with the cause of
/// the first span read that meets its kept seconds ([`run_kept`]), the cause it is left out for. Each read's spans
/// are checked against the runs as the read returns them and then dropped. BOUND: one cause per run of the day (at
/// most [`COOL_STARTS_MAX`]), shared with the span it comes from (`Arc<str>`), and the runs' kept seconds. Before, the
/// day's spans of every CPU series read (each read's bound times the series of the catalogue) were kept in a list
/// until the runs were checked against it.
#[derive(Debug)]
struct RunCauses {
    /// Each run's kept µs `[from, to)` with its index in the day, in time order: both ends in order ([`run_kept`]).
    kept: Vec<(i64, i64, usize)>,
    /// By index in the day: the cause of the first span that met the run.
    cause: Vec<Option<std::sync::Arc<str>>>,
    /// Runs without a cause yet.
    open: usize,
}

impl RunCauses {
    /// No run of `day` (run starts) met yet.
    fn new(day: &[Timestamp]) -> RunCauses {
        let mut kept: Vec<(i64, i64, usize)> = day
            .iter()
            .enumerate()
            .map(|(k, t)| {
                let (a, b) = run_kept(t.micros().div_euclid(1_000_000));
                (a, b, k)
            })
            .collect();
        kept.sort_unstable();
        RunCauses {
            kept,
            cause: vec![None; day.len()],
            open: day.len(),
        }
    }

    /// Gives each run that a span of `spans` meets and that none met before the cause of the first such span.
    fn mark(&mut self, spans: &[UnreadSpan]) {
        #[cfg(test)]
        COOL_SPANS.with(|c| {
            let (seen, held) = c.get();
            c.set((seen.saturating_add(spans.len()), held));
        });
        self.mark_spans(spans);
        #[cfg(test)]
        COOL_SPANS.with(|c| {
            let (seen, held) = c.get();
            c.set((seen, held.max(self.held())));
        });
    }

    /// [`RunCauses::mark`] without the tests' count.
    fn mark_spans(&mut self, spans: &[UnreadSpan]) {
        for u in spans {
            if self.open == 0 {
                return;
            }
            // The runs that start before the span ends and end after it starts (a contiguous range, both ends of the
            // kept seconds being in order).
            let first = self.kept.partition_point(|(_, b, _)| *b <= u.from);
            let end = self.kept.partition_point(|(a, _, _)| *a < u.to);
            for (_, _, k) in self.kept.get(first..end).unwrap_or_default() {
                if let Some(c @ None) = self.cause.get_mut(*k) {
                    *c = Some(std::sync::Arc::clone(&u.cause));
                    self.open = self.open.saturating_sub(1);
                }
            }
        }
    }

    /// The cause the run of index `k` of the day is left out for, `None` when no span met it.
    fn of(&self, k: usize) -> Option<&str> {
        self.cause.get(k).and_then(|c| c.as_deref())
    }

    /// The causes held (the tests of the bound).
    #[cfg(test)]
    fn held(&self) -> usize {
        self.cause.iter().flatten().count()
    }
}

#[cfg(test)]
thread_local! {
    /// Review 637-tests-1: on this thread, the spans the cool-start clock's reads gave to [`RunCauses::mark`] and the
    /// most causes a day's [`RunCauses`] held, so that a test counts what [`cool_start_clock`] holds.
    pub(crate) static COOL_SPANS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// N3C-F11: the seconds of `windows` (sorted `[start, end)` ranges, merged) that contain `s`.
fn in_windows(windows: &[(i64, i64)], s: i64) -> bool {
    let i = windows.partition_point(|(a, _)| *a <= s);
    i > 0 && windows.get(i - 1).is_some_and(|(_, b)| s < *b)
}

/// The TjMax of the CPU facts table for the stored inventory's processor (`inv.cpu.tjmax_c`, the limit the tag rules
/// take without a limit series), °C; `None` for a processor outside the table.
fn table_tjmax(view: &StoreView) -> Result<Option<f64>, String> {
    Ok(view
        .latest_inventory()
        .map_err(ctx("inventory"))?
        .and_then(|s| {
            s.items()
                .iter()
                .find(|i| i.key == "cpu.name")
                .map(|i| i.value.clone())
        })
        .and_then(|name| perfy_analyze::advice::cpus::find(&name))
        .and_then(|m| m.spec.tjmax_c)
        .map(f64::from))
}

/// The cool-start clock of X.cooling (DEC-152) over `[from, now]`, from after the last CPU or BIOS change event:
/// the starts of the most recent [`COOL_STARTS_MAX`] CPU_ALL episodes, read one UTC day at a time (with the
/// interrupt check per day). A run's start clock is the reference clock the classifier stored with its labels
/// (`label.clock.reference`, N3C-F01: the median of the S̃ ≥ .6 run's first 10 s), with the first package
/// temperature and the temperature limit of those 10 s; for runs before that series existed, the median package
/// actual frequency of the episode's first 10 s. Only the seconds around each start are kept while reading
/// (N3C-F11). The limit is the stored cHTC (`cpu.htc.limit`) or Intel limit (`cpu.temp.limit`), else the model's
/// TjMax of the CPU facts table, each only in the plausible range of `signals::temperature_limit_c` (N3C-F04: a
/// 200 °C limit made every run a cool start).
pub(crate) fn cool_start_clock(
    view: &StoreView,
    entries: &[SeriesEntry],
    episodes: &[EpisodeSummary],
    from: Timestamp,
    now: Timestamp,
) -> Result<(Option<LearnedClock>, CoolRead), String> {
    let mut read = CoolRead::default();
    // Item 519 (BC-3329): the rows this read refuses are counted by the Advice's read of the inventory changes, which
    // reads the same newest rows over a longer window and names them on its Inputs line (`advice_cmd`).
    let change = view
        .events(from, now)
        .map_err(ctx("events"))?
        .into_iter()
        .filter_map(|e| match e {
            perfy_store::event::Event::InventoryChange { ts, key, .. }
                if is_cpu_or_bios_change(&key) =>
            {
                Some(ts)
            }
            _ => None,
        })
        .max();
    let since = change.map_or(from, |c| {
        Timestamp::from_micros(c.micros().max(from.micros()))
    });
    read.since = Some(since);
    read.after_change = change.is_some_and(|c| c.micros() >= from.micros());
    let tjmax = table_tjmax(view)?;
    let mut runs: Vec<Timestamp> = episodes
        .iter()
        .filter(|e| e.resource.kind == ResourceKind::CpuAll && e.start.micros() >= since.micros())
        .map(|e| e.start)
        .collect();
    read.runs = runs.len();
    runs.sort_by_key(|t| std::cmp::Reverse(t.micros()));
    runs.truncate(COOL_STARTS_MAX);
    let ids = ClockSeries::of(entries);
    // #193: the limits of every package, as `ClockSeries::limit`.
    let limits = ids.limit.clone();
    let stored_from = reference_since(entries);
    let references_of: Vec<&SeriesEntry> = entries
        .iter()
        .filter(|e| {
            e.group == perfy_collect::groups::LABEL_GROUP.id
                && e.metric == record::REFERENCE_METRIC
                && package_of(&e.entity).is_some()
        })
        .collect();
    let mut by_day: BTreeMap<i64, Vec<Timestamp>> = BTreeMap::new();
    for t in runs {
        by_day
            .entry(t.micros().div_euclid(DAY_US))
            .or_default()
            .push(t);
    }
    let first_seconds = perfy_analyze::tags::EPISODE_REFERENCE_SECONDS;
    let mut starts = Vec::new();
    for day in by_day.into_values() {
        crate::advice_cmd::checkpoint()?;
        // The seconds kept: around each start, merged (N3C-F11).
        let mut windows: Vec<(i64, i64)> = day
            .iter()
            .map(|t| {
                let s0 = t.micros().div_euclid(1_000_000);
                (
                    s0.saturating_sub(RUN_BEFORE_S + 1),
                    s0.saturating_add(RUN_AFTER_S),
                )
            })
            .collect();
        windows.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(windows.len());
        for (a, b) in windows {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        let (Some(&(lo, _)), Some(&(_, hi))) = (merged.first(), merged.last()) else {
            continue;
        };
        let lo = Timestamp::from_micros(lo.saturating_mul(1_000_000));
        let hi = Timestamp::from_micros(hi.saturating_mul(1_000_000));
        let keep = |s: i64| in_windows(&merged, s);
        // Item 514 (BC-977, BC-2509): the spans of a stored block of a series read that does not decode and holds a kept
        // second; a run whose kept seconds meet one is left out and counted, and the clock is learned from the other
        // runs. Before, such a run read as one without its reference, temperature or limit. Item 637 (BC-3771): each
        // read's spans are checked against the runs as the read returns them, and each run keeps one cause.
        let mut left_out = RunCauses::new(&day);
        let mut plain = SeriesReads::plain();
        let mut references: BTreeMap<i64, f64> = BTreeMap::new();
        for e in &references_of {
            crate::advice_cmd::checkpoint()?;
            let (points, unread) =
                read_kept_spans(&mut plain, view, e, (lo, hi), &keep, "reference clock")?;
            left_out.mark(&unread);
            for p in points {
                let s = p.ts.micros().div_euclid(1_000_000);
                if let Some(mhz) = clock_mhz(p.usable().map(|hz| hz / 1e6)).filter(|_| keep(s)) {
                    references.insert(s, mhz);
                }
            }
        }
        // The frequency only for runs of labels written before the stored reference.
        let fallback = day
            .iter()
            .any(|t| stored_from.is_none_or(|f| t.micros() < f));
        let clocks = ids.read_kept(view, (lo, hi), fallback, keep, &mut plain, &mut |unread| {
            left_out.mark(&unread);
            Ok(())
        })?;
        let mut limit_at: BTreeMap<i64, f64> = BTreeMap::new();
        for e in &limits {
            crate::advice_cmd::checkpoint()?;
            let (points, unread) = read_kept_spans(&mut plain, view, e, (lo, hi), &keep, "limits")?;
            left_out.mark(&unread);
            for p in points {
                let s = p.ts.micros().div_euclid(1_000_000);
                if let Some(v) = temperature_limit_c(p.usable()).filter(|_| keep(s)) {
                    // #193: the lowest package limit of the second, against the hottest package.
                    limit_at.entry(s).and_modify(|l| *l = l.min(v)).or_insert(v);
                }
            }
        }
        for (k, start) in day.into_iter().enumerate() {
            let s0 = start.micros().div_euclid(1_000_000);
            if let Some(cause) = left_out.of(k) {
                read.not_read += 1;
                read.not_read_cause.get_or_insert_with(|| cause.to_owned());
                continue;
            }
            read.read += 1;
            // The classifier's run: its reference first stored at its 11th second, not continuing an earlier run.
            let run = references
                .range(s0.saturating_sub(RUN_BEFORE_S)..s0.saturating_add(RUN_AFTER_S))
                .find(|(s, _)| !references.contains_key(&s.saturating_sub(1)))
                .map(|(s, r)| (*s, *r));
            let (window, clock_mhz) = match run {
                Some((s, r)) => (s.saturating_sub(i64::from(first_seconds))..s, Some(r)),
                None if stored_from.is_some_and(|f| start.micros() >= f) => {
                    (s0..s0.saturating_add(START_US / 1_000_000), None)
                }
                None => {
                    let window = s0..s0.saturating_add(START_US / 1_000_000);
                    let mut freq: Vec<f64> = clocks
                        .range(window.clone())
                        .filter_map(|(_, c)| c.0)
                        .collect();
                    let clock = (freq.len() >= perfy_analyze::tags::EPISODE_REFERENCE_MIN_SAMPLES)
                        .then(|| cooling_median(&mut freq))
                        .flatten();
                    (window, clock)
                }
            };
            starts.push(RunStart {
                clock_mhz,
                temp_c: clocks.range(window.clone()).find_map(|(_, c)| c.1),
                limit_c: limit_at.range(window).map(|(_, l)| *l).next(),
            });
        }
    }
    let (mhz, cool) = learned_clock(&starts, tjmax);
    read.cool = cool;
    read.learned = mhz;
    let days = u32::try_from(
        now.micros()
            .saturating_sub(since.micros())
            .div_euclid(DAY_US),
    )
    .unwrap_or(u32::MAX)
    .max(1);
    Ok((
        mhz.map(|mhz| LearnedClock {
            mhz,
            starts: u32::try_from(cool).unwrap_or(u32::MAX),
            days,
        }),
        read,
    ))
}

/// [`cross_scan`]'s counts: per UTC day and workload, and the stress tools seen.
#[derive(Default)]
struct CrossCount {
    out: BTreeMap<(Date, u8), CrossDay>,
    tools: BTreeSet<String>,
    /// The current block's clocks and episode references (COOLING-REF).
    clocks: Option<(Clocks, BTreeMap<i64, f64>)>,
    cooling: CoolingCount,
    /// The learned cool-start clock, MHz (DEC-152).
    learned: Option<f64>,
    /// N3C-F03: `thermal_limit` seconds at a measured power or current limit, left out of the deficit.
    power_held: u64,
    /// N3V-F05: the CPU facts table gives the processor's TjMax, the limit the plateau rule takes without a limit
    /// series.
    tjmax_known: bool,
    /// N3V-F05: the current block's seconds with a stored temperature limit ([`ClockSeries::limit_seconds`]).
    limits: BTreeSet<i64>,
}

impl CrossCount {
    /// Counts the labels of one scanned hour with its stress-tool seconds.
    fn hour(&mut self, labels: &[record::StoredLabel], stress: &crate::advice_cmd::HourRows) {
        let thermal_bit = Tag::ThermalLimit;
        for l in labels {
            let (Some(state), Some(w)) = (l.state, l.workload) else {
                continue;
            };
            if state == State::Idle {
                continue;
            }
            let day = Date::of(l.t);
            let c = self
                .out
                .entry((day, w.code()))
                .or_insert_with(|| cross_day(w, day));
            let thermal = l.tags.contains(thermal_bit);
            c.thermal_read += u64::from(thermal);
            let stressed = stress.get(&l.t.micros().div_euclid(1_000_000));
            if stressed.is_none() {
                // N3A-F01 (BC-1600): a second at one or more of X.power's limits counts once; N3A-F02 (BC-990):
                // a stress second does not count.
                c.power_read += u64::from(POWER_TAGS.iter().any(|t| l.tags.contains(*t)));
                // N3A-F03 (BC-1610): whether the plateau rule had a temperature for its inferred limit; N3V-F05:
                // and the limit to compare it with (a stored limit, or the facts table's TjMax), as the rule
                // needs both to tell a temperature limit apart.
                if l.tags.contains(Tag::ProbablePowerLimit)
                    && let Some((clocks, _)) = &self.clocks
                {
                    let second = l.t.micros().div_euclid(1_000_000);
                    let temperature = clocks.get(&second).is_some_and(|(_, temp)| temp.is_some());
                    let limit = self.tjmax_known || self.limits.contains(&second);
                    c.probable_read += 1;
                    c.probable_temp += u64::from(temperature && limit);
                }
            }
            match stressed {
                Some(tool) => {
                    if self.tools.len() < MAX_STRESS_TOOLS {
                        self.tools.insert(tool.image.clone());
                    }
                    let on = |k: ResourceKind| u64::from(l.on().any(|r| r.kind == k));
                    c.stress_seconds += 1;
                    c.stress_mem_on += on(ResourceKind::Mem);
                    c.stress_commit_on += on(ResourceKind::Commit);
                    c.stress_cpu_on += on(ResourceKind::CpuAll);
                    c.stress_thermal += u64::from(thermal);
                    // Item 463: the stress second's clock deficit, which the day's tag loses.
                    c.stress_deficit += u64::from(l.tags.contains(Tag::ClockDeficit));
                    // N3A-F02: X.power's tags of the stress second, so that its counts lose them.
                    for (n, t) in c.stress_power.iter_mut().zip(POWER_TAGS) {
                        *n += u64::from(l.tags.contains(t));
                    }
                }
                None if thermal
                    && perfy_analyze::advice::workload_rules::MEASURED_POWER_LIMITS
                        .iter()
                        .any(|t| l.tags.contains(*t)) =>
                {
                    // N3C-F03: the power or current limit set the clock in this second, not the cooler.
                    self.power_held += 1;
                }
                None => {
                    // DEC-152: with the second's clock and episode reference, the deficit is counted against
                    // max(the reference, the learned cool-start clock); without them the stored tag counts.
                    let second = l.t.micros().div_euclid(1_000_000);
                    let measured = self.clocks.as_ref().and_then(|(clocks, references)| {
                        let at = clocks.get(&second).copied().unwrap_or((None, None));
                        Some((at.0?, *references.get(&second)?, at.1))
                    });
                    let deficit = match measured {
                        Some((mhz, own, temp)) if thermal => {
                            let reference = self.learned.map_or(own, |l| own.max(l));
                            let low = mhz < perfy_analyze::tags::CLOCK_DEFICIT_RATIO * reference;
                            if low {
                                self.cooling.clock.push(mhz);
                                self.cooling.reference.push(own);
                                self.cooling.temp.extend(temp);
                            }
                            low
                        }
                        _ => thermal && l.tags.contains(Tag::ClockDeficit),
                    };
                    c.thermal_deficit += u64::from(deficit);
                }
            }
        }
    }
}

/// Minutes of a UTC day.
const DAY_MINUTES: u32 = 1440;
/// A day needs this many minutes of memory data to give a daily peak, unless no day has that many (as D4).
const DAY_MIN_MINUTES: usize = 60;

/// Whether a stress tool ran in a minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MinuteStress {
    Tool,
    None,
    /// The minute's hour was not read ([`crate::advice_cmd::STRESS_HOURS_MAX`] other hours were).
    NotChecked,
    /// The process rows of the minute's hour did not read: unknown, never "no stress tool".
    Unreadable,
}

/// What the stress-minute check of [`memory_need`] covered, for the Inputs paragraph.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct MinutesRead {
    /// Hours of process rows read.
    pub hours: usize,
    /// Peak-candidate minutes whose hour was not read, or did not read (and the first error).
    pub not_checked: u64,
    pub unreadable: u64,
    pub error: Option<String>,
    /// N4-COL-01 (BC-2686): the day whose peak minute a bound left unchecked and the days after it, not read: the RAM
    /// need is then not sized.
    pub days_not_checked: usize,
    /// Item 557 (BC-977): the minutes of the window whose memory data could not be read (a stored rollup row or block of
    /// `mem.commit`, `mem.total` or `mem.available` that does not decode or was moved to quarantine, whose data the
    /// envelope returns as a gap), and the first cause. Item 611 (BC-3494): the days that hold them are left out
    /// ([`MinutesRead::days_left_out`]); the other days give the peaks.
    pub not_read: UnreadSeconds,
    /// Item 611 (BC-3494): the UTC days of the window left out because a read of theirs gave a span not read, oldest
    /// first. BOUND: at most one per day of the window (`WORKLOAD_DAYS` + 1).
    pub days_left_out: Vec<Date>,
    /// Item 611: what the days left out did to the need, for the Inputs paragraph.
    pub left_out_need: LeftOutNeed,
}

/// Item 611 (BC-3494): what the days left out of H1-01's RAM need ([`MinutesRead::days_left_out`]) did to it, so that
/// the Inputs paragraph names the days left out as the cause of a need not sized only where they are.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeftOutNeed {
    /// No day left out, or the need not sized for another reason (a peak minute not checked for a stress tool, no
    /// peak-candidate minute), which its own line names (review 611-correctness-2).
    #[default]
    Other,
    /// Sized from the other days.
    Sized,
    /// Not sized because of them: every day with memory data was left out, or every day that could hold
    /// [`DAY_MIN_MINUTES`] minutes of it (review 611-correctness-1).
    NotSized,
}

/// The minutes (µs of their start) in which a stress tool ran, from the shared stress-tool hours
/// ([`crate::advice_cmd::StressHours`]), only for the hours a peak candidate falls in and at most
/// [`crate::advice_cmd::STRESS_HOURS_MAX`] of them (BOUND, BC-975, as D4).
struct StressMinutes<'a> {
    view: &'a StoreView,
    shared: &'a crate::advice_cmd::StressHours,
    /// Per UTC hour: the minutes with a stress tool, or `None` when the hour did not read.
    hours: BTreeMap<i64, Option<BTreeSet<i64>>>,
    read: MinutesRead,
}

impl StressMinutes<'_> {
    /// Whether a stress tool ran in `minute`; an interrupted read ends the evaluation (`Err`).
    fn at(&mut self, minute: i64) -> Result<MinuteStress, String> {
        let hour = minute.div_euclid(HOUR_US);
        if !self.hours.contains_key(&hour) {
            if self.hours.len() >= crate::advice_cmd::STRESS_HOURS_MAX {
                self.read.not_checked += 1;
                return Ok(MinuteStress::NotChecked);
            }
            let minutes = match crate::advice_cmd::optional(self.shared.get(self.view, hour))? {
                Ok(Some(rows)) => Some(
                    rows.keys()
                        .map(|s| {
                            s.saturating_mul(1_000_000)
                                .div_euclid(60_000_000)
                                .saturating_mul(60_000_000)
                        })
                        .collect(),
                ),
                // BOUND-FOLLOW: the evaluation's bound of block reads is spent: not read, not kept.
                Ok(None) => {
                    self.read.not_checked += 1;
                    return Ok(MinuteStress::NotChecked);
                }
                Err(e) => {
                    self.read.error.get_or_insert(e);
                    None
                }
            };
            self.hours.insert(hour, minutes);
            self.read.hours = self.hours.len();
        }
        Ok(match self.hours.get(&hour) {
            Some(Some(m)) if m.contains(&minute) => MinuteStress::Tool,
            Some(Some(_)) => MinuteStress::None,
            Some(None) => {
                self.read.unreadable += 1;
                MinuteStress::Unreadable
            }
            None => MinuteStress::NotChecked,
        })
    }
}

/// H1-01 (BC-991): per UTC day of `[from, to)`, the highest minute of memory use, the larger of `mem.commit` and
/// in-use memory (`mem.total` − `mem.available`), read as per-minute envelopes; minutes in which a stress tool ran
/// are skipped (the day's next-highest minute counts). Days with fewer than [`DAY_MIN_MINUTES`] minutes of data are
/// left out when another day has that many. N4-COL-01 (BC-2686): a peak-candidate minute that a bound of process-row
/// reads left unchecked gives no peaks at all (`None`, counted in [`MinutesRead::days_not_checked`]): the peaks of
/// the other days would understate the need, and the reads left go to the cross scan. Item 557 (BC-977): a minute
/// whose data could not be read is not read ([`MinutesRead::not_read`]); before, such a day read as a day without
/// memory data (a `mem.commit` rollup that does not decode left the day out) or its minutes as minutes without it.
/// Item 611 (BC-3494, as D4's labels since item 575): a day whose reads give a span not read is left out and named
/// ([`MinutesRead::days_left_out`]), and the other days give the peaks; with every day that holds memory data left out
/// there are no peaks. A day left out counts for the day-length rule as a day of [`DAY_MIN_MINUTES`] minutes or more
/// when its minutes read plus its minutes not read reach that many (review 611-correctness-1): with such a day left
/// out, the shorter days are still left out, and with only shorter days left there are no peaks, never the peak of a
/// few minutes after a boot. Before, one span on any day gave no peaks for the whole window, so one block moved to
/// quarantine (item 584, [`crate::advice_reads::query_known`]) withheld the need for as long as its quarantine row lay
/// in the window. Cost (advisor.md §12.2b): the need may be understated when the peak fell on a day left out; X.memory
/// (`WorkloadTelemetry::memory_need_days_left_out`) and the Inputs paragraph say so. Only the rows this function
/// reads count: a `mem.commit` block, or a `mem.total` or `mem.available` block of a day that holds `mem.commit`
/// minutes (the other two are read only on such days); a ticks row of the memory group, which every read of a series
/// of the group lists (`quarantine::raw_blocks_of`), whichever series' data it held; a moved block of another `mem.*`
/// series (`mem.commit.limit`, `mem.pagefile.usage`), or a ticks row of another sample group, leaves out nothing. A
/// moved row counts only where its block reads as not read: from raw data, or where the rollup of its day holds no
/// sample over it; a day rolled up while the row decoded reads its rollup, and the moved row changes nothing. Tests
/// (items 617 and 611):
/// `advice_points_tests::h1_01_leaves_out_the_day_of_a_moved_*` and `h1_01_sizes_the_need_with_a_moved_*`.
fn memory_need(
    view: &StoreView,
    entries: &[SeriesEntry],
    from: Timestamp,
    to: Timestamp,
    shared: &crate::advice_cmd::StressHours,
) -> Result<(Option<Peaks>, MinutesRead), String> {
    let Some(commit) = find(entries, "mem.commit", "mem") else {
        return Ok((None, MinutesRead::default()));
    };
    let (total, available) = (
        find(entries, "mem.total", "mem"),
        find(entries, "mem.available", "mem"),
    );
    // Item 557 (BC-977): the spans of the days read whose data could not be read. Item 616 (review
    // 616-robustness-1, BC-3771): added to a bounded holder as each day's read gives them, not gathered first (3
    // series over the 31 days of the window).
    let mut unread = NotReadSeries::default();
    let mut minutes = |e: &SeriesEntry, day: i64, pick: fn(&perfy_store::m4::Column) -> f64| {
        crate::advice_reads::query_known(
            view,
            e,
            (
                Timestamp::from_micros(day),
                Timestamp::from_micros(day.saturating_add(DAY_US)),
            ),
            DAY_MINUTES,
        )
        .map_err(ctx("memory"))
        .map(|(r, spans)| {
            unread.add(&e.metric, &e.entity, &spans);
            let values = r
                .columns
                .iter()
                .filter(|c| pick(c).is_finite())
                .map(|c| (c.index, pick(c)))
                .collect::<BTreeMap<u32, f64>>();
            // The minutes the spans cover, for the day-length rule (the spans lie inside the day read); `None` when
            // the read gave no span. Item 585: a raw block's span covers the time its group's ticks row holds ticks,
            // not the block's extent, which runs to the day's end after a shutdown, unless those ticks are unknown.
            let unread_minutes = spans
                .iter()
                .map(|s| s.to.saturating_sub(s.from).max(0) / 60_000_000)
                .fold(0i64, i64::saturating_add);
            (
                values,
                (!spans.is_empty()).then(|| usize::try_from(unread_minutes).unwrap_or(usize::MAX)),
            )
        })
    };
    let mut stress = StressMinutes {
        view,
        shared,
        hours: BTreeMap::new(),
        read: MinutesRead::default(),
    };
    let first = from.micros().div_euclid(DAY_US);
    let last = to.micros().saturating_sub(1).div_euclid(DAY_US);
    let mut days: Vec<(i64, Vec<(i64, f64)>)> = Vec::new();
    let mut left_out: Vec<Date> = Vec::new();
    // Review 611-correctness-1: whether a day left out may hold `DAY_MIN_MINUTES` minutes of memory data.
    let mut full_left_out = false;
    for d in first..=last {
        let day = d.saturating_mul(DAY_US);
        let (c, c_unread) = minutes(commit, day, |c| c.max)?;
        if c.is_empty() && c_unread.is_none() {
            continue;
        }
        // `mem.total` and `mem.available` only on a day with `mem.commit` minutes (item 617 pins it).
        let (t, t_unread) = match total {
            Some(e) if !c.is_empty() => minutes(e, day, |c| c.max)?,
            _ => (BTreeMap::new(), None),
        };
        let (a, a_unread) = match available {
            Some(e) if !c.is_empty() => minutes(e, day, |c| c.min)?,
            _ => (BTreeMap::new(), None),
        };
        // Item 611 (BC-3494): a day with a span not read is left out; its peak is not known.
        if c_unread.is_some() || t_unread.is_some() || a_unread.is_some() {
            left_out.push(Date::of(Timestamp::from_micros(day)));
            full_left_out |= c.len().saturating_add(c_unread.unwrap_or(0)) >= DAY_MIN_MINUTES;
            continue;
        }
        let mut v: Vec<(i64, f64)> = c
            .iter()
            .map(|(i, commit)| {
                let in_use = t.get(i).zip(a.get(i)).map_or(0.0, |(t, a)| t - a);
                let start = day.saturating_add(i64::from(*i).saturating_mul(60_000_000));
                (start, commit.max(in_use))
            })
            .filter(|(_, v)| v.is_finite() && *v > 0.0)
            .collect();
        v.sort_by(|x, y| y.1.total_cmp(&x.1));
        days.push((day, v));
    }
    if !unread.is_empty() {
        let s = unread.seconds();
        stress.read.not_read.add(s.seconds, s.cause.as_deref());
    }
    let full = full_left_out || days.iter().any(|(_, v)| v.len() >= DAY_MIN_MINUTES);
    days.retain(|(_, v)| !full || v.len() >= DAY_MIN_MINUTES);
    // Item 611: with every day that holds memory data left out, or every day long enough to give a peak, no peaks (as
    // before item 611 for any span).
    if days.is_empty() {
        if !left_out.is_empty() {
            stress.read.left_out_need = LeftOutNeed::NotSized;
        }
        stress.read.days_left_out = left_out;
        return Ok((None, stress.read));
    }
    stress.read.days_left_out = left_out;
    let mut peaks: Vec<(Timestamp, u64)> = Vec::new();
    for (k, (_, v)) in days.iter().enumerate() {
        // The day's highest minute without a stress tool; a minute whose process rows did not read is not a
        // candidate (L3); one that a bound left unchecked ends the read with no peaks (N4-COL-01).
        for &(t, b) in v {
            match stress.at(t)? {
                MinuteStress::None => {
                    peaks.push((Timestamp::from_micros(t), b as u64));
                    break;
                }
                MinuteStress::NotChecked => {
                    stress.read.days_not_checked = days.len().saturating_sub(k);
                    return Ok((None, stress.read));
                }
                MinuteStress::Tool | MinuteStress::Unreadable => {}
            }
        }
    }
    let peaks = Peaks::of(&peaks);
    if peaks.is_some() && !stress.read.days_left_out.is_empty() {
        stress.read.left_out_need = LeftOutNeed::Sized;
    }
    Ok((peaks, stress.read))
}

/// The valid samples of a series over `[from, to)`, by tick, and the spans of the range whose samples are not known
/// (item 530, BC-977: a stored block that does not decode).
fn values(
    view: &StoreView,
    e: &SeriesEntry,
    from: Timestamp,
    to: Timestamp,
) -> Result<(BTreeMap<i64, f64>, Vec<UnreadSpan>), String> {
    let read = crate::advice_reads::read_known(view, e, from, to).map_err(ctx("read"))?;
    let values = read
        .points
        .iter()
        .filter_map(|p| p.usable().map(|v| (p.ts.micros(), v)))
        .collect();
    Ok((values, read.unread))
}

fn find<'a>(entries: &'a [SeriesEntry], metric: &str, entity: &str) -> Option<&'a SeriesEntry> {
    entries
        .iter()
        .find(|e| e.metric == metric && e.entity == entity)
}

/// 247 (AR-05): whether the graphics driver's board power limit (`gpu.power.limit`, #79) was read in the window for
/// every GPU whose board power was: each GPU entity with a `gpu.power.board` sample at or after `from` also has a
/// `gpu.power.limit` sample there, and at least one limit was read. From the catalogue's last committed tick (no
/// sample read). Per GPU, so a limit read on one card does not stand for another's (review L1: an integrated GPU's
/// limit lifted the Medium cap of the discrete card's item).
pub(crate) fn gpu_power_limit_read(entries: &[SeriesEntry], from: Timestamp) -> bool {
    let recent = |e: &&SeriesEntry| e.last_ts.is_some_and(|t| t >= from);
    // Item 411 (G-04): an NVIDIA card's clock-event reasons (`gpu.clock.reasons`) state the power cap themselves (SW
    // Power Cap), so its `power` tag compares nothing with a model's typical limit.
    let limits: Vec<&str> = entries
        .iter()
        .filter(|e| e.metric == "gpu.power.limit" || e.metric == "gpu.clock.reasons")
        .filter(recent)
        .map(|e| e.entity.as_str())
        .collect();
    !limits.is_empty()
        && entries
            .iter()
            .filter(|e| e.metric == "gpu.power.board")
            .filter(recent)
            .all(|e| limits.contains(&e.entity.as_str()))
}

/// Item 411 (G-04): whether the processor's temperature against its limit was read in the window: a series that the
/// `thermal_limit` tag reads (`cpu.tctl`, from the Ryzen Master SDK or PawnIO; `cpu.temp.package` and `cpu.throttle`,
/// from PawnIO's IntelMSR module) with a sample at or after `from`. From the catalogue's last committed tick (no sample
/// read), as [`gpu_power_limit_read`]. Without one, X.cooling cannot tell a temperature limit from another cause of a
/// clock loss.
pub(crate) fn cpu_temperature_read(entries: &[SeriesEntry], from: Timestamp) -> bool {
    entries.iter().any(|e| {
        matches!(
            e.metric.as_str(),
            "cpu.tctl" | "cpu.temp.package" | "cpu.throttle"
        ) && e.last_ts.is_some_and(|t| t >= from)
    })
}

/// The median headroom over the CAPPED seconds of each workload, and the same median per UTC day (D25, DEC-135).
pub(crate) type Headroom = (Vec<(Workload, f64)>, Vec<HeadroomDay>);

/// The upper median, as the headroom has always been reported.
fn upper_median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied()
}

/// Values counted by value, for their [`upper_median`] without keeping one value per second (item 504, review
/// 504-correctness-1, BC-3302): the headroom of the window's CAPPED seconds, which the one pass keeps while the GAME seconds
/// keep the GAME ones too. BOUND: one entry per distinct value; `label.headroom` is stored to 0.001 (1,001 values
/// from 0 to 1), where a vector took 8 bytes per CAPPED second (21 MB for a game capped all through the 30 days).
#[derive(Debug, Default)]
struct ValueCounts {
    /// How many times each value was counted, by its key in the order of `f64::total_cmp` ([`total_key`]).
    counts: BTreeMap<i64, u64>,
    len: u64,
}

impl ValueCounts {
    fn push(&mut self, v: f64) {
        let n = self.counts.entry(total_key(v)).or_insert(0);
        *n = n.saturating_add(1);
        self.len = self.len.saturating_add(1);
    }

    /// The value [`upper_median`] gives for the values counted: the one at index `len / 2` in their sorted order.
    fn upper_median(&self) -> Option<f64> {
        let at = self.len / 2;
        let mut before = 0u64;
        for (key, n) in &self.counts {
            before = before.saturating_add(*n);
            if before > at {
                return Some(f64::from_bits(total_bits(*key)));
            }
        }
        None
    }
}

/// The key of `v` whose integer order is the order of `f64::total_cmp`: the transform that function applies to the
/// bits (a negative value has its other bits flipped).
fn total_key(v: f64) -> i64 {
    let bits = v.to_bits() as i64;
    bits ^ ((((bits >> 63) as u64) >> 1) as i64)
}

/// The bits of the value whose [`total_key`] is `key`: the transform is its own inverse, as it keeps the sign bit.
fn total_bits(key: i64) -> u64 {
    (key ^ ((((key >> 63) as u64) >> 1) as i64)) as u64
}

/// The values of one series over a UTC day, in a buffer used again for the next day.
#[derive(Default)]
struct DaySeries {
    /// The valid samples, in time order with one sample per tick.
    values: Vec<(i64, f64)>,
    /// Item 514 (BC-977): the sealed rows of the read that do not decode, whose seconds have no value in `values`, and
    /// the read's range. The headroom leaves those seconds out without looking at them; the GAME seconds take their
    /// spans ([`DaySeries::unread`]) as a read error.
    corrupt: Vec<perfy_store::quarantine::CorruptRow>,
    range: (i64, i64),
}

impl DaySeries {
    /// No value, for a series that does not exist.
    fn clear(&mut self) {
        self.values.clear();
        self.corrupt.clear();
    }

    /// The spans of the read whose samples of `e` (the series read) are unknown ([`crate::advice_reads::unread_spans`]:
    /// also those of its raw rows moved to quarantine, which the read does not report, item 529).
    fn unread(&self, view: &StoreView, e: &SeriesEntry) -> Result<Vec<UnreadSpan>, String> {
        let (from, to) = self.range;
        crate::advice_reads::unread_spans(
            view,
            e,
            &self.corrupt,
            (Timestamp::from_micros(from), Timestamp::from_micros(to)),
        )
        .map_err(ctx("read"))
    }
}

/// The valid samples of a series over `[from, to)` into `out`, in time order with one sample per tick (the last
/// one read, as a map by tick keeps), with the sealed rows that do not decode (item 514).
fn day_values(
    view: &StoreView,
    e: &SeriesEntry,
    from: Timestamp,
    to: Timestamp,
    out: &mut DaySeries,
) -> Result<(), String> {
    out.clear();
    let read = view.read_series(e.id, from, to).map_err(ctx("read"))?;
    out.corrupt = read.corrupt;
    out.range = (from.micros(), to.micros());
    let values = &mut out.values;
    values.extend(
        read.points
            .iter()
            .filter_map(|p| p.usable().map(|v| (p.ts.micros(), v))),
    );
    values.sort_by_key(|p| p.0);
    values.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            *kept = *later;
        }
        same
    });
    Ok(())
}

/// The value of the sample of `series` (in time order) at the tick `t`, looked for from `*at` on, which moves up to
/// it: for ticks asked in rising order.
fn value_at(series: &[(i64, f64)], at: &mut usize, t: i64) -> Option<f64> {
    while series.get(*at).is_some_and(|p| p.0 < t) {
        *at = at.saturating_add(1);
    }
    series.get(*at).filter(|p| p.0 == t).map(|p| p.1)
}

/// The headroom alone ([`HeadroomFold`]), through the one pass without GAME seconds
/// ([`headroom_and_game_seconds`]; the tests' entry).
#[cfg(test)]
pub(crate) fn headroom(
    view: &StoreView,
    entries: &[SeriesEntry],
    from: Timestamp,
    to: Timestamp,
) -> Result<Headroom, String> {
    headroom_and_game_seconds(view, entries, (&[], &BTreeSet::new()), from, to).map(|(h, _)| h)
}

/// The headroom read alone, as the Advice read it before item 504: the reference of the one pass's tests.
#[cfg(test)]
pub(crate) fn headroom_alone(
    view: &StoreView,
    entries: &[SeriesEntry],
    from: Timestamp,
    to: Timestamp,
) -> Result<Headroom, String> {
    let Some((h, s, w)) = headroom_series(entries) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut fold = HeadroomFold::default();
    let (mut hs, mut ss, mut ws) = (
        DaySeries::default(),
        DaySeries::default(),
        DaySeries::default(),
    );
    for (a, b) in crate::advice_cmd::utc_days(from, to) {
        day_values(view, h, a, b, &mut hs)?;
        if hs.values.is_empty() {
            continue;
        }
        day_values(view, s, a, b, &mut ss)?;
        day_values(view, w, a, b, &mut ws)?;
        fold.day(a, &hs.values, &ss.values, &ws.values);
    }
    Ok(fold.finish())
}

/// The headroom's series: `label.headroom`, `label.state` and `label.workload` of the system; `None` without one of
/// them.
fn headroom_series(entries: &[SeriesEntry]) -> Option<(&SeriesEntry, &SeriesEntry, &SeriesEntry)> {
    let sys = EntityKey::system();
    Some((
        find(entries, "label.headroom", sys.as_str())?,
        find(entries, "label.state", sys.as_str())?,
        find(entries, "label.workload", sys.as_str())?,
    ))
}

/// The headroom of the CAPPED seconds being counted: per workload code over the window, and per workload and UTC
/// day. Item 254 (P-F01): the three label series are read one UTC day at a time into buffers used again for the next
/// day, and only the headroom of the CAPPED seconds is kept for the window's medians. Before, each series of the 30
/// days was read whole (2.6 million points of 32 bytes on a PC that is always on) and kept as a map by tick. The
/// figures are those of the whole window: the same seconds, the same medians, in the same order. Item 504: read with
/// the GAME seconds in one pass ([`headroom_and_game_seconds`]); the window's values are counted by value
/// ([`ValueCounts`]), so that the pass does not keep the CAPPED GAME seconds' values twice (the GAME seconds keep them
/// per game).
#[derive(Default)]
struct HeadroomFold {
    by: BTreeMap<u8, ValueCounts>,
    days: BTreeMap<(u8, Date), HeadroomDay>,
}

impl HeadroomFold {
    /// Counts the CAPPED seconds of the UTC day from `a`, from its headroom, state and workload values (in time order,
    /// one per tick).
    fn day(&mut self, a: Timestamp, hs: &[(i64, f64)], ss: &[(i64, f64)], ws: &[(i64, f64)]) {
        let capped = f64::from(State::Capped.code());
        // The capped seconds of this day, by workload code.
        let mut of_day: BTreeMap<u8, Vec<f64>> = BTreeMap::new();
        let (mut si, mut wi) = (0usize, 0usize);
        for &(t, v) in hs {
            let state = value_at(ss, &mut si, t);
            let code = value_at(ws, &mut wi, t);
            if state == Some(capped)
                && let Some(code) = code.filter(|c| c.fract() == 0.0 && (0.0..=255.0).contains(c))
                && v.is_finite()
            {
                let code = code as u8;
                self.by.entry(code).or_default().push(v);
                of_day.entry(code).or_default().push(v);
            }
        }
        let day = Date::of(a);
        for (code, v) in of_day {
            let seconds = u64::try_from(v.len()).unwrap_or(u64::MAX);
            if let (Some(workload), Some(median)) = (Workload::from_code(code), upper_median(v)) {
                self.days.insert(
                    (code, day),
                    HeadroomDay {
                        workload,
                        day,
                        median,
                        seconds,
                    },
                );
            }
        }
    }

    fn finish(self) -> Headroom {
        let overall = self
            .by
            .into_iter()
            .filter_map(|(code, v)| Some((Workload::from_code(code)?, v.upper_median()?)))
            .collect();
        (overall, self.days.into_values().collect())
    }
}

/// Item 408 (G-08): a `power.ac` sample (the battery source writes one every 5 s, LAP-04) stands for the seconds up to
/// two periods after it; a second further from every sample has no power reading.
pub const POWER_HOLD_US: i64 = 10_000_000;

/// The value of the newest sample of `series` (in time order) at or before the tick `t` and less than `hold_us` before
/// it, looked for from `*at` on, which moves up to it: for ticks asked in rising order.
fn latest_at(series: &[(i64, f64)], at: &mut usize, t: i64, hold_us: i64) -> Option<f64> {
    while series.get(at.saturating_add(1)).is_some_and(|p| p.0 <= t) {
        *at = at.saturating_add(1);
    }
    series
        .get(*at)
        .filter(|p| p.0 <= t && t.saturating_sub(p.0) < hold_us)
        .map(|p| p.1)
}

/// Counts one second in a power split: `power.ac` 1 on mains power, 0 on battery; any other value is no reading.
fn add_power(split: &mut Option<PowerSplit>, ac: Option<f64>) {
    let mains = match ac {
        Some(1.0) => true,
        Some(0.0) => false,
        _ => return,
    };
    let s = split.get_or_insert_with(PowerSplit::default);
    if mains {
        s.mains = s.mains.saturating_add(1);
    } else {
        s.battery = s.battery.saturating_add(1);
    }
}

/// Items 466 and 483: the monitor a session's GAME seconds were shown on most, from its seconds per monitor (an index
/// of [`ListedMonitors::names`], `None` for the seconds whose display was not identified); a tie goes to an identified
/// monitor, then to the one met first. `None` without a second.
fn most_seconds(seconds: &BTreeMap<Option<usize>, u64>) -> Option<Option<usize>> {
    seconds
        .iter()
        .max_by(|(da, na), (db, nb)| {
            na.cmp(nb)
                .then(da.is_some().cmp(&db.is_some()))
                .then(db.cmp(da))
        })
        .map(|(d, _)| *d)
}

/// Item 483: the monitors of an inventory snapshot's display list, by index: `display.<n>.monitor` (the EDID's
/// manufacturer and product code, `perfy_collect::inventory::display_items`) of each listed display, below
/// `display.count` (read as the classifier reads it, `perfy_analyze::mapper::listed_displays`: at most 16, the indices
/// an agent reports); `None` for a display without one (no EDID, one that does not parse or could not be read). Empty
/// without a valid count.
fn snapshot_monitors(s: &perfy_model::inventory::Snapshot) -> Vec<Option<String>> {
    let count = s
        .get("display.count")
        .and_then(perfy_analyze::mapper::listed_displays)
        .unwrap_or(0);
    (0..count)
        .map(|n| s.get(&format!("display.{n}.monitor")).map(str::to_owned))
        .collect()
}

/// Item 483 (review R483-F3): what the scan of the GAME seconds read of the inventory's display lists, named in the
/// Advice Inputs paragraph ([`notes_lines`]) when it leaves the displays of some GAME seconds unidentified; and (item
/// 529) the days whose GAME seconds it left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DisplaysRead {
    /// Item 529 (review 529-robustness-1, BC-977): the UTC days whose GAME seconds were left out because a block of a
    /// series they read is unknown where it decides a GAME second (it does not decode, or was moved to quarantine;
    /// [`GameFold::read_day`]), and the cause of the first. The other days' GAME seconds count.
    pub days_left_out: usize,
    pub left_out_cause: Option<String>,
    /// The inventory's history did not read (an interrupted read ends the scan instead): every display index is
    /// unidentified, so the GAME items read no display's EDID facts.
    pub error: Option<String>,
    /// Snapshots that did not decode, left out: those of the window, and those before it newer than the snapshot in
    /// effect at its start (`perfy_store::inventory::HistoryRead::skipped`, BC-3436); their seconds are resolved in
    /// the snapshot before them.
    pub skipped: u32,
    /// Item 519 (BC-3329): why the newest of them was refused (`perfy_store::inventory::HistoryRead::reason`).
    pub skipped_reason: Option<String>,
    /// More snapshots in the window than one read returns: the newest were read, and the GAME seconds before this
    /// time (the oldest snapshot read; the end of the window when none decoded) are not identified.
    pub cut_before: Option<Timestamp>,
}

/// Item 483 (R466-F1): the monitor at each display index of the inventory snapshots in effect over the scanned window.
/// A GAME second's `session.display.index` is a position in the display list of that second, which a dock, a change of
/// primary display or a display added ahead of another changes: it is resolved to the monitor at that position in the
/// snapshot in effect then, never in today's. The agent's index and the stored list can disagree for the time the
/// inventory takes to record a change of the displays (an agent's facts are recorded at most every 10 minutes,
/// SG3AR-F02); a session takes the monitor of most of its seconds.
#[derive(Debug, Default)]
struct ListedMonitors {
    /// By time: when each snapshot was taken (µs) and the index in `names` of the monitor at each listed display
    /// ([`snapshot_monitors`]).
    snapshots: Vec<(i64, Vec<Option<usize>>)>,
    /// The distinct monitors.
    names: Vec<String>,
    /// What the read left out, for the Inputs paragraph.
    read: DisplaysRead,
}

impl ListedMonitors {
    /// From a read of the snapshots in effect over the window, the newest kept when there are too many
    /// (`perfy_store::inventory::history_newest_with`, each mapped by [`snapshot_monitors`]), ending at `to`. A row that
    /// does not decode is left out and counted (R483-F3: it made every display unidentified). Each monitor is looked up
    /// in a map (R483-F2: a list scan cost up to about 10^8 comparisons over 1000 snapshots of 16 displays).
    fn new(
        read: perfy_store::inventory::HistoryRead<(i64, Vec<Option<String>>)>,
        to: Timestamp,
    ) -> ListedMonitors {
        let mut out = ListedMonitors {
            read: DisplaysRead {
                skipped: read.skipped,
                skipped_reason: read.reason.map(|why| why.to_string()),
                cut_before: read.truncated.then(|| {
                    read.within
                        .first()
                        .map_or(to, |(at, _)| Timestamp::from_micros(*at))
                }),
                error: None,
                ..DisplaysRead::default()
            },
            ..ListedMonitors::default()
        };
        let mut ids: BTreeMap<String, usize> = BTreeMap::new();
        for (at, monitors) in read.before.into_iter().chain(read.within) {
            let listed = monitors
                .into_iter()
                .map(|m| {
                    m.map(|m| match ids.get(&m) {
                        Some(&i) => i,
                        None => {
                            let i = out.names.len();
                            ids.insert(m.clone(), i);
                            out.names.push(m);
                            i
                        }
                    })
                })
                .collect();
            out.snapshots.push((at, listed));
        }
        out
    }

    /// No snapshot read: every display unidentified, and why (R483-F3).
    fn unread(error: String) -> ListedMonitors {
        ListedMonitors {
            read: DisplaysRead {
                error: Some(error),
                ..DisplaysRead::default()
            },
            ..ListedMonitors::default()
        }
    }

    /// The monitor (its index in `names`) at display `index` of the snapshot in effect at `t` µs, the last one taken at
    /// or before it; `cursor` is that snapshot's place in `snapshots`, moved forward as `t` grows (the seconds are
    /// scanned in time order). `None` when no snapshot read is in effect (before the first one: none was stored, or the
    /// read kept only the newest) or it names no monitor at `index`.
    fn at(&self, cursor: &mut usize, t: i64, index: u8) -> Option<usize> {
        while self
            .snapshots
            .get(cursor.saturating_add(1))
            .is_some_and(|(at, _)| *at <= t)
        {
            *cursor = cursor.saturating_add(1);
        }
        let (at, monitors) = self.snapshots.get(*cursor)?;
        if *at > t {
            return None;
        }
        monitors.get(usize::from(index)).copied().flatten()
    }
}

/// The GAME seconds alone ([`GameFold`], item 408), through the one pass with the headroom
/// ([`headroom_and_game_seconds`]); a read error of the GAME seconds is its `Err` (the tests' entry).
#[cfg(test)]
pub(crate) fn game_seconds(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
    game_days: &BTreeSet<Date>,
    from: Timestamp,
    to: Timestamp,
) -> Result<(GameSeconds, DisplaysRead), String> {
    headroom_and_game_seconds(view, entries, (sessions, game_days), from, to)?.1
}

/// The GAME seconds read alone, as the Advice read them before item 504: the reference of the one pass's tests.
#[cfg(test)]
pub(crate) fn game_seconds_alone(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
    game_days: &BTreeSet<Date>,
    from: Timestamp,
    to: Timestamp,
) -> Result<(GameSeconds, DisplaysRead), String> {
    let Some(series) = GameSeries::of(entries) else {
        return Ok((GameSeconds::default(), DisplaysRead::default()));
    };
    let mut fold = GameFold::new(view, &series, sessions, (from, to))?;
    let mut days = DayValues::default();
    for (a, b) in crate::advice_cmd::utc_days(from, to) {
        if !game_days.contains(&Date::of(a)) {
            continue;
        }
        fold.read_day(view, &series, (a, b), &mut days, Shared::default())?;
    }
    Ok(fold.finish())
}

/// What [`headroom_and_game_seconds`] read: the headroom, and the GAME seconds or the read error that left them out.
pub(crate) type HeadroomAndGame = (Headroom, Result<(GameSeconds, DisplaysRead), String>);

/// Item 504 (F4 of the performance hunt): the headroom of the CAPPED seconds ([`HeadroomFold`]) and the GAME seconds
/// ([`GameFold`], item 408) in one pass over the UTC days of the window. A day's `label.headroom`, `label.state`
/// and `label.workload` are read once for both, where each reader read them before; the results are those of the two
/// reads (`advice_reads_tests`). The headroom's reads come first, as before: a read error of them ends the evaluation.
/// A read error of the GAME seconds' own reads (and of a label series the headroom did not read that day) leaves the
/// GAME seconds out with its error, an optional input, and the pass goes on for the headroom; an interrupted read ends
/// the evaluation. Item 514 (BC-977): a block that does not decode is no read error of the headroom, whose seconds count
/// only with their three label values, so that the block's seconds are left out; when it holds GAME seconds or their
/// workload, it leaves that day's GAME seconds out (item 529, [`GameFold::read_day`], [`DisplaysRead::days_left_out`]),
/// and the other days' count.
pub(crate) fn headroom_and_game_seconds(
    view: &StoreView,
    entries: &[SeriesEntry],
    (sessions, game_days): (&[SessionSummary], &BTreeSet<Date>),
    from: Timestamp,
    to: Timestamp,
) -> Result<HeadroomAndGame, String> {
    let head = headroom_series(entries);
    let mut headroom = HeadroomFold::default();
    // The GAME seconds being counted; `Err` once one of their reads failed.
    let mut game = match GameSeries::of(entries) {
        Some(series) => {
            let fold = GameFold::new(view, &series, sessions, (from, to))?;
            Ok(Some((series, fold)))
        }
        None => Ok(None),
    };
    let mut days = DayValues::default();
    for (a, b) in crate::advice_cmd::utc_days(from, to) {
        let mut shared = Shared::default();
        if let Some((h, s, w)) = head {
            day_values(view, h, a, b, &mut days.headroom)?;
            shared.headroom = true;
            if !days.headroom.values.is_empty() {
                day_values(view, s, a, b, &mut days.state)?;
                day_values(view, w, a, b, &mut days.workload)?;
                (shared.state, shared.workload) = (true, true);
                headroom.day(
                    a,
                    &days.headroom.values,
                    &days.state.values,
                    &days.workload.values,
                );
            }
        }
        let read = match &mut game {
            Ok(Some((series, fold))) if game_days.contains(&Date::of(a)) => {
                Some(fold.read_day(view, series, (a, b), &mut days, shared))
            }
            _ => None,
        };
        if let Some(Err(e)) = read {
            if perfy_store::interrupt::interrupted() {
                return Err(e);
            }
            game = Err(e);
        }
    }
    let game = match game {
        Ok(Some((_, fold))) => Ok(fold.finish()),
        Ok(None) => Ok((GameSeconds::default(), DisplaysRead::default())),
        Err(e) => Err(e),
    };
    Ok((headroom.finish(), game))
}

/// The series the GAME seconds read: the workload and the state labels (without them nothing is read), the tags, the
/// headroom, the refresh rate, the display index and the power source of the system.
#[derive(Clone, Copy)]
struct GameSeries<'a> {
    workload: &'a SeriesEntry,
    state: &'a SeriesEntry,
    tags: Option<&'a SeriesEntry>,
    headroom: Option<&'a SeriesEntry>,
    refresh: Option<&'a SeriesEntry>,
    index: Option<&'a SeriesEntry>,
    power: Option<&'a SeriesEntry>,
}

impl<'a> GameSeries<'a> {
    fn of(entries: &'a [SeriesEntry]) -> Option<GameSeries<'a>> {
        let sys = EntityKey::system();
        Some(GameSeries {
            workload: find(entries, "label.workload", sys.as_str())?,
            state: find(entries, "label.state", sys.as_str())?,
            tags: find(entries, "label.tags", sys.as_str()),
            headroom: find(entries, "label.headroom", sys.as_str()),
            refresh: find(entries, "session.display.refresh", sys.as_str()),
            index: find(entries, "session.display.index", sys.as_str()),
            power: entries.iter().find(|e| {
                e.metric == "power.ac" && e.entity == sys.as_str() && e.source == "battery"
            }),
        })
    }
}

/// The values of one UTC day, in buffers used again for the next day.
#[derive(Default)]
struct DayValues {
    workload: DaySeries,
    state: DaySeries,
    tags: DaySeries,
    headroom: DaySeries,
    refresh: DaySeries,
    index: DaySeries,
    power: DaySeries,
}

/// The label series of [`DayValues`] that the headroom read that day for both readers.
#[derive(Clone, Copy, Default)]
struct Shared {
    headroom: bool,
    state: bool,
    workload: bool,
}

/// The GAME seconds being counted. Item 408 (RD-08, G-08, BC-3155): what the GAME seconds of the window read
/// besides the labels and summaries, one UTC day at a time over the days whose rollups hold GAME seconds
/// (`game_days`), each series read once per day into buffers used again for the next day (as [`HeadroomFold`]): per
/// stored GAME session, the median of
/// `session.display.refresh` over its GAME seconds with a plausible value (`perfy_model::metrics::REFRESH_RANGE`) and
/// its GAME seconds by power source (`power.ac`, the newest sample at or before the second within [`POWER_HOLD_US`]);
/// the CAPPED, `ecore_misplaced` and GPU `power` GAME seconds by power source; per game (the session's
/// [`SessionSummary::game_image`]; a second outside every stored session, or in one without a game, in the group
/// without a name), the upper median of `label.headroom` over its CAPPED seconds, as the window's. Item 466: per stored
/// GAME session, also the display that showed the game in most of its GAME seconds with a valid
/// `session.display.index` ([`display_index`], [`most_seconds`]); item 483: as the monitor at that index in the
/// inventory snapshot in effect at each second ([`ListedMonitors`]), [`ShownOn::Unidentified`] when that snapshot names
/// none (an inventory that cannot be read names none), with what that read left out ([`DisplaysRead`], for the Inputs
/// paragraph). Without the label series nothing is read; a missing `session.display.refresh`, `session.display.index`
/// or `power.ac` series reads as no value. Item 504: read with the headroom in one pass
/// ([`headroom_and_game_seconds`]).
struct GameFold<'a> {
    /// The stored GAME sessions, by start.
    games: Vec<&'a SessionSummary>,
    /// Per session (in `games` order): its refresh readings, its power split and its seconds per monitor (items 466,
    /// 483).
    rates: Vec<Vec<f64>>,
    powers: Vec<Option<PowerSplit>>,
    shown: Vec<BTreeMap<Option<usize>, u64>>,
    monitors: ListedMonitors,
    /// The snapshot in effect of `monitors`, moved forward as the seconds go.
    mi: usize,
    out: GameSeconds,
    heads: BTreeMap<Option<String>, Vec<f64>>,
    /// Item 529: the days left out, and the cause of the first ([`DisplaysRead::days_left_out`]).
    days_left_out: usize,
    left_out_cause: Option<String>,
}

impl<'a> GameFold<'a> {
    /// The fold of `sessions`' GAME seconds over `[from, to)`, with the monitors of the inventory snapshots when
    /// display readings need them; `Err` only for an interrupted read.
    fn new(
        view: &StoreView,
        series: &GameSeries<'_>,
        sessions: &'a [SessionSummary],
        (from, to): (Timestamp, Timestamp),
    ) -> Result<GameFold<'a>, String> {
        let mut games: Vec<&SessionSummary> = sessions
            .iter()
            .filter(|s| s.workload == Workload::Game)
            .collect();
        games.sort_by_key(|s| s.start);
        // Item 483: the monitors of the snapshots in effect, read only with display readings to resolve. An inventory
        // that cannot be read leaves every display unidentified (an interrupted read ends the scan, BC-975).
        let monitors = if series.index.is_some() && !games.is_empty() {
            // R483-F3: the newest snapshots when the window holds more than one read returns (the latest games count
            // most), and a read error named in the Inputs paragraph.
            match view.inventory_history_newest_with(from, to, |s| {
                (s.taken_at.micros(), snapshot_monitors(&s))
            }) {
                Ok(read) => ListedMonitors::new(read, to),
                Err(e) if perfy_store::interrupt::interrupted() => {
                    return Err(format!("inventory: {e}"));
                }
                Err(e) => ListedMonitors::unread(e.to_string()),
            }
        } else {
            ListedMonitors::default()
        };
        Ok(GameFold {
            rates: vec![Vec::new(); games.len()],
            powers: vec![None; games.len()],
            shown: vec![BTreeMap::new(); games.len()],
            games,
            monitors,
            mi: 0,
            out: GameSeconds::default(),
            heads: BTreeMap::new(),
            days_left_out: 0,
            left_out_cause: None,
        })
    }

    /// Reads and counts the GAME seconds of the UTC day `[a, b)`: its workload labels first (a day without a GAME
    /// second reads nothing more), then the day's other series, each once; the label series the headroom read that day
    /// (`shared`) are taken from `days` instead of read again.
    ///
    /// Item 514 (BC-977), item 529 (review 529-robustness-1): a block that does not decode, or that was moved to
    /// quarantine, leaves the day's GAME seconds out ([`GameFold::leave_out`]; the Inputs paragraph names the days and
    /// the first block) when it is a block of the workload labels (its seconds may be GAME seconds) or when it holds a
    /// GAME second (its power sample: within [`POWER_HOLD_US`] before one); the other days' GAME seconds count. Before
    /// item 514, the seconds of a `label.tags` block counted as GAME seconds without a tag, and those of a
    /// `label.workload` or `label.state` block as seconds that were not GAME or CAPPED. Until item 529, such a block
    /// left the GAME seconds of the whole window out as a read error, for as long as a quarantined block stayed in the
    /// window (30 days) where a block that does not decode in place lasted until the next daily job.
    fn read_day(
        &mut self,
        view: &StoreView,
        series: &GameSeries<'_>,
        (a, b): (Timestamp, Timestamp),
        days: &mut DayValues,
        shared: Shared,
    ) -> Result<(), String> {
        let read = |e: Option<&SeriesEntry>, a, b, buf: &mut DaySeries| match e {
            Some(e) => day_values(view, e, a, b, buf),
            None => {
                buf.clear();
                Ok(())
            }
        };
        let game = f64::from(Workload::Game.code());
        if !shared.workload {
            day_values(view, series.workload, a, b, &mut days.workload)?;
        }
        if let Some(u) = days.workload.unread(view, series.workload)?.first() {
            self.leave_out(&u.cause);
            return Ok(());
        }
        if !days.workload.values.iter().any(|(_, w)| *w == game) {
            return Ok(());
        }
        if !shared.state {
            day_values(view, series.state, a, b, &mut days.state)?;
        }
        read(series.tags, a, b, &mut days.tags)?;
        if !shared.headroom {
            read(series.headroom, a, b, &mut days.headroom)?;
        }
        read(series.refresh, a, b, &mut days.refresh)?;
        read(series.index, a, b, &mut days.index)?;
        // The power sample of the day's first seconds can be up to one hold before midnight.
        let before = Timestamp::from_micros(a.micros().saturating_sub(POWER_HOLD_US));
        read(series.power, before, b, &mut days.power)?;
        let games: Vec<i64> = days
            .workload
            .values
            .iter()
            .filter(|(_, w)| *w == game)
            .map(|(t, _)| *t)
            .collect();
        // A span holds a GAME second when one lies in it, or for a power sample, within one hold after it.
        let holds_game = |u: &UnreadSpan, hold: i64| {
            let i = games.partition_point(|t| *t < u.from);
            games.get(i).is_some_and(|t| *t < u.to.saturating_add(hold))
        };
        for (e, s, hold) in [
            (Some(series.state), &days.state, 0),
            (series.tags, &days.tags, 0),
            (series.headroom, &days.headroom, 0),
            (series.refresh, &days.refresh, 0),
            (series.index, &days.index, 0),
            (series.power, &days.power, POWER_HOLD_US),
        ] {
            let Some(e) = e else {
                continue;
            };
            if let Some(u) = s.unread(view, e)?.iter().find(|u| holds_game(u, hold)) {
                self.leave_out(&u.cause);
                return Ok(());
            }
        }
        self.day(days);
        Ok(())
    }

    /// Item 529 (review 529-robustness-1): leaves a day's GAME seconds out for a block whose samples are unknown
    /// (`cause` names it), counted for the Inputs paragraph ([`DisplaysRead::days_left_out`]).
    fn leave_out(&mut self, cause: &str) {
        self.days_left_out = self.days_left_out.saturating_add(1);
        if self.left_out_cause.is_none() {
            self.left_out_cause = Some(cause.to_owned());
        }
    }

    /// Counts the GAME seconds of one day's values.
    fn day(&mut self, days: &DayValues) {
        let game = f64::from(Workload::Game.code());
        let capped = f64::from(State::Capped.code());
        let ecore_bit = 1u64 << (Tag::EcoreMisplaced as u8);
        let power_bit = 1u64 << (Tag::Power as u8);
        let (mut si, mut ti, mut hi, mut ri, mut pi) = (0usize, 0usize, 0usize, 0usize, 0usize);
        let mut ii = 0usize;
        for &(t, w) in &days.workload.values {
            if w != game {
                continue;
            }
            let state = value_at(&days.state.values, &mut si, t);
            let tags = value_at(&days.tags.values, &mut ti, t)
                .filter(|v| v.is_finite() && *v >= 0.0 && *v <= u64::MAX as f64)
                .map_or(0, |v| v as u64);
            let h = value_at(&days.headroom.values, &mut hi, t).filter(|h| h.is_finite());
            let hz = value_at(&days.refresh.values, &mut ri, t)
                .filter(|hz| perfy_model::metrics::REFRESH_RANGE.contains(*hz));
            // Item 483: the monitor at that index then (`None` inside: not identified).
            let display = value_at(&days.index.values, &mut ii, t)
                .and_then(display_index)
                .map(|d| self.monitors.at(&mut self.mi, t, d));
            let ac = latest_at(&days.power.values, &mut pi, t, POWER_HOLD_US);
            let at = self.games.partition_point(|s| s.start.micros() <= t);
            let session = at
                .checked_sub(1)
                .filter(|&i| self.games.get(i).is_some_and(|s| t <= s.end.micros()));
            if let Some(i) = session {
                if let (Some(hz), Some(v)) = (hz, self.rates.get_mut(i)) {
                    v.push(hz);
                }
                if let Some(p) = self.powers.get_mut(i) {
                    add_power(p, ac);
                }
                if let (Some(d), Some(m)) = (display, self.shown.get_mut(i)) {
                    let n = m.entry(d).or_insert(0);
                    *n = n.saturating_add(1);
                }
            }
            let is_capped = state == Some(capped);
            if is_capped {
                add_power(&mut self.out.capped_power, ac);
                if let Some(h) = h {
                    let game = session
                        .and_then(|i| self.games.get(i))
                        .and_then(|s| s.game_image())
                        .map(str::to_owned);
                    self.heads.entry(game).or_default().push(h);
                }
            }
            if tags & ecore_bit != 0 {
                add_power(&mut self.out.ecore_power, ac);
            }
            if tags & power_bit != 0 {
                add_power(&mut self.out.gpu_limit_power, ac);
            }
        }
    }

    fn finish(self) -> (GameSeconds, DisplaysRead) {
        let GameFold {
            games,
            rates,
            powers,
            shown,
            monitors,
            mut out,
            heads,
            days_left_out,
            left_out_cause,
            ..
        } = self;
        out.sessions = games
            .iter()
            .zip(rates)
            .zip(powers)
            .zip(shown)
            .filter_map(|(((s, r), power), shown)| {
                let refresh_hz = median(r);
                let display = most_seconds(&shown).map(|m| {
                    m.and_then(|i| monitors.names.get(i))
                        .map_or(ShownOn::Unidentified, |n| ShownOn::Monitor(n.clone()))
                });
                (refresh_hz.is_some() || power.is_some() || display.is_some()).then_some(
                    SessionReadings {
                        start: s.start,
                        refresh_hz,
                        power,
                        display,
                    },
                )
            })
            .collect();
        out.game_headroom = heads
            .into_iter()
            .filter_map(|(game, v)| {
                let seconds = u64::try_from(v.len()).unwrap_or(u64::MAX);
                Some(GameHeadroom {
                    game,
                    median: upper_median(v)?,
                    seconds,
                })
            })
            .collect();
        let read = DisplaysRead {
            days_left_out,
            left_out_cause,
            ..monitors.read
        };
        (out, read)
    }
}

/// The series of `metric` on the discrete GPUs (inventory `gpu.N.kind`; every GPU when the inventory names none).
fn discrete_series<'a>(
    view: &StoreView,
    entries: &'a [SeriesEntry],
    metric: &str,
) -> Result<Vec<&'a SeriesEntry>, String> {
    let inventory = view.latest_inventory().map_err(ctx("inventory"))?;
    let facts = inventory
        .as_ref()
        .map(|s| MachineFacts::from_items(s.items()))
        .unwrap_or_default();
    let discrete: Vec<&str> = facts
        .gpus
        .iter()
        .filter(|g| g.kind == Some(perfy_analyze::inventory::GpuKind::Discrete))
        .map(|g| g.device.as_str())
        .collect();
    Ok(entries
        .iter()
        .filter(|e| e.metric == metric)
        .filter(|e| {
            EntityKey::parse(&e.entity)
                .ok()
                .and_then(|k| gpu_device(&k))
                .is_some_and(|d| discrete.is_empty() || discrete.contains(&d.as_str()))
        })
        .collect())
}

/// The highest dedicated VRAM of the discrete GPU during each AI session (H1-03: per session, for a typical peak).
/// Item 530 (BC-977): the seconds of a stored block that does not decode are left out of the session's peak and counted
/// (named in the Inputs paragraph); before, they read as seconds without a reading. The peaks are evidence only, a
/// lower bound that sizes nothing (advisor.md §12.2b), so a peak of the seconds read stays one.
fn ai_vram_peak(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
) -> Result<(Option<Peaks>, UnreadSeconds), String> {
    let gpus = discrete_series(view, entries, "gpu.vram.dedicated")?;
    let mut peaks: Vec<(Timestamp, u64)> = Vec::new();
    let mut not_read = UnreadSeconds::default();
    for s in sessions.iter().filter(|s| s.workload == Workload::Ai) {
        let mut peak: Option<f64> = None;
        // Item 616 (review 616-robustness-1, BC-3771): one bounded holder per session, each GPU's read added to it.
        let mut unread = NotReadSeries::default();
        for e in &gpus {
            let (v, spans) = values(view, e, s.start, s.end)?;
            unread.add(&e.metric, &e.entity, &spans);
            for v in v.into_values() {
                peak = Some(peak.map_or(v, |p| p.max(v)));
            }
        }
        let u = unread.seconds();
        not_read.add(u.seconds, u.cause.as_deref());
        if let Some(p) = peak.filter(|p| p.is_finite() && *p > 0.0) {
            peaks.push((s.start, p as u64));
        }
    }
    Ok((Peaks::of(&peaks), not_read))
}

/// The median of `v` (the lower middle value for an even count).
fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len().checked_sub(1)? / 2).copied()
}

/// The `gpu.proc.*` series of one GPU entity: per rank, PID, local and non-local bytes.
struct Holders<'a> {
    ranks: [(
        &'a SeriesEntry,
        Option<&'a SeriesEntry>,
        Option<&'a SeriesEntry>,
    ); 2],
}

fn holders(entries: &[SeriesEntry]) -> Vec<Holders<'_>> {
    entries
        .iter()
        .filter(|e| e.metric == "gpu.proc.first.pid")
        .filter_map(|first| {
            let second = find(entries, "gpu.proc.second.pid", &first.entity)?;
            let of = |rank: &str, what: &str| {
                find(entries, &format!("gpu.proc.{rank}.{what}"), &first.entity)
            };
            Some(Holders {
                ranks: [
                    (first, of("first", "local"), of("first", "non_local")),
                    (second, of("second", "local"), of("second", "non_local")),
                ],
            })
        })
        .collect()
}

/// GAME sessions whose GPU memory is read for the VRAM sizing: the most recent ones (a bound on the reads).
const GAME_VRAM_SESSIONS: usize = 200;
/// GAME seconds whose holder series are read for the VRAM sizing: the most recent ones, at most 20 h (BOUND,
/// BC-975: 200 sessions of whole-session reads did not fit the 5 s query time-out), as the X3D read.
pub const GAME_VRAM_SECONDS_MAX: i64 = 20 * 3600;
/// Seconds of one session kept as candidates for its GPU memory peak, the highest first.
const PEAK_CANDIDATES: usize = 16;

/// What the GAME VRAM read covered, for the Inputs paragraph.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct GameVramRead {
    /// GAME sessions whose holder series were read.
    pub sessions: u64,
    /// Candidate seconds whose holder's process instance did not read, and the first error.
    pub unreadable: u64,
    pub error: Option<String>,
    /// Item 514 (BC-977): the seconds of the slices read that a block of a holder series does not decode for, left out.
    pub not_read: UnreadSeconds,
}

/// Fills `buf` (one slot per second of the slice from `from`) with the valid values of `e` over `[from, to)`, and
/// `ticks` with their ticks when given; NaN where there is none. Read through `reads` (item 504: the slice readers
/// keep each series' last decoded blocks, so a compacted day is not decoded again for each one-hour slice). Item 514
/// (BC-977): the seconds of a block of `e` that does not decode are marked in `unknown` (NaN in `buf`, as a second
/// without a value, which the readers must not take it for).
fn fill_slice(
    view: &StoreView,
    e: Option<&SeriesEntry>,
    (from, to): (i64, i64),
    (buf, mut ticks): (&mut [f64], Option<&mut [i64]>),
    unknown: &mut UnreadSlots,
    reads: &mut SeriesReads,
) -> Result<(), String> {
    buf.fill(f64::NAN);
    let Some(e) = e else { return Ok(()) };
    let read = reads
        .read_known(
            view,
            e,
            Timestamp::from_micros(from),
            Timestamp::from_micros(to),
        )
        .map_err(ctx("read"))?;
    unknown.mark(&read.unread, from);
    for p in &read.points {
        let (Some(v), Some(i)) = (p.usable(), crate::advice_cmd::slot(p.ts.micros(), from)) else {
            continue;
        };
        if let Some(b) = buf.get_mut(i) {
            *b = v;
        }
        if let Some(t) = ticks.as_deref_mut().and_then(|t| t.get_mut(i)) {
            *t = p.ts.micros();
        }
    }
    Ok(())
}

/// Keeps the [`PEAK_CANDIDATES`] highest `(value, tick, pid, slice)` entries.
fn keep_top(top: &mut Vec<(f64, i64, u64, usize)>, c: (f64, i64, u64, usize)) {
    if top.len() < PEAK_CANDIDATES {
        top.push(c);
        return;
    }
    let lowest = top
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.0.total_cmp(&b.1.0))
        .map(|(i, v)| (i, v.0));
    if let Some((i, v)) = lowest
        && c.0 > v
        && let Some(slot) = top.get_mut(i)
    {
        *slot = c;
    }
}

/// Other holders of GPU memory followed per session for the background-holder test (H1-10): at most this many PIDs.
const OTHER_PIDS: usize = 8;
/// GPU memory from which another program counts as a background holder during gaming (§6.2: ≥ 2 GB) [P].
pub const BACKGROUND_HOLDER_BYTES: f64 = 2.0 * (1u64 << 30) as f64;

/// What [`proc_gpu_peak`] found in one session: the member's peak, and the other programs that held at least
/// [`BACKGROUND_HOLDER_BYTES`] (image, highest bytes).
struct SessionGpu {
    peak: Option<u64>,
    others: Vec<(String, u64)>,
}

/// The highest local + non-local GPU memory, in one second of the session's `slices` (µs, at most one hour each),
/// of a `gpu.proc.{first,second}` holder whose stored process instance at that second has an image `member`
/// accepts; `None` when no member held GPU memory. Each slice is read into fixed one-slot-per-second buffers with an
/// interrupt check before it; at most [`PEAK_CANDIDATES`] seconds are kept, highest first, and each is checked with
/// one instance lookup ([`StoreView::instances_at`]) instead of a read of the process rows. H1-10: the highest second
/// of each other PID that held at least [`BACKGROUND_HOLDER_BYTES`] (at most [`OTHER_PIDS`]) is looked up the same
/// way, and the ones that are not a member are the session's background holders.
///
/// Item 514 (BC-977): a second in a block of a holder series read that does not decode is left out for every holder
/// (the slice's ranks are all read before its seconds are counted) and counted in [`GameVramRead::not_read`]; before,
/// that series read as no value there, so that the rank's holder was no candidate in those seconds.
fn proc_gpu_peak(
    view: &StoreView,
    gpus: &[Holders<'_>],
    slices: &[(i64, i64)],
    member: impl Fn(&str) -> bool,
    (read, reads): (&mut GameVramRead, &mut SeriesReads),
) -> Result<SessionGpu, String> {
    use crate::advice_cmd::SLICE_SECONDS;
    let mut top: Vec<(f64, i64, u64, usize)> = Vec::with_capacity(PEAK_CANDIDATES);
    let mut big: BTreeMap<u64, (f64, i64)> = BTreeMap::new();
    let mut ranks: Vec<RankSlice> = (0..gpus.len().saturating_mul(2))
        .map(|_| RankSlice::new())
        .collect();
    let mut unknown = UnreadSlots::new(SLICE_SECONDS);
    for (k, &(from, to)) in slices.iter().enumerate() {
        crate::advice_cmd::checkpoint()?;
        unknown.clear();
        let mut buffers = ranks.iter_mut();
        for g in gpus {
            for (p, l, n) in g.ranks {
                let Some(r) = buffers.next() else {
                    continue;
                };
                r.fill(view, (Some(p), l, n), (from, to), &mut unknown, reads)?;
            }
        }
        read.not_read.add(unknown.count(), unknown.cause());
        for r in &ranks {
            let seconds = r.pid.iter().zip(&r.local).zip(&r.nonlocal).zip(&r.ticks);
            for (slot, (((p, lv), nv), tick)) in seconds.enumerate() {
                if unknown.holds(slot) {
                    continue;
                }
                if !(p.is_finite() && *p >= 1.0 && lv.is_finite() && *lv >= 0.0) {
                    continue;
                }
                let nv = if nv.is_finite() && *nv >= 0.0 {
                    *nv
                } else {
                    0.0
                };
                let v = lv + nv;
                if v > 0.0 {
                    keep_top(&mut top, (v, *tick, *p as u64, k));
                }
                if v >= BACKGROUND_HOLDER_BYTES {
                    let key = *p as u64;
                    let room = big.len() < OTHER_PIDS;
                    match big.get_mut(&key) {
                        Some(b) if v > b.0 => *b = (v, *tick),
                        Some(_) => {}
                        None if room => {
                            big.insert(key, (v, *tick));
                        }
                        None => {}
                    }
                }
            }
        }
    }
    top.sort_by(|a, b| b.0.total_cmp(&a.0));
    // The holder's image at that second from the stored process instances: one indexed lookup per candidate, no
    // process block decoded (a block of 4 h of rows takes about 140 ms to decode at opt-level 0).
    let image_at = |pid: u64, tick: i64, read: &mut GameVramRead| -> Result<Vec<String>, String> {
        let Ok(pid_key) = i64::try_from(pid) else {
            return Ok(Vec::new());
        };
        match view.instances_at(pid_key, Timestamp::from_micros(tick)) {
            Ok(found) => Ok(found.into_iter().map(|i| i.image).collect()),
            Err(e) => {
                if perfy_store::interrupt::interrupted() {
                    return Err(format!("process instances: {e}"));
                }
                read.unreadable += 1;
                read.error
                    .get_or_insert_with(|| format!("process instances: {e}"));
                Ok(Vec::new())
            }
        }
    };
    let mut peak = None;
    for (v, tick, pid, _) in top {
        if image_at(pid, tick, read)?.iter().any(|i| member(i)) {
            peak = Some(v as u64);
            break;
        }
    }
    let mut others: Vec<(String, u64)> = Vec::new();
    for (pid, (v, tick)) in big {
        let images = image_at(pid, tick, read)?;
        if let Some(image) = images.first().filter(|_| !images.iter().any(|i| member(i))) {
            others.push((sanitize::text(image, 64), v as u64));
        }
    }
    Ok(SessionGpu { peak, others })
}

/// What [`game_vram`] found: per game its session peaks, the background holders (`None`: no holder series) and what
/// the read covered.
type GameVramFound = (Vec<GameVram>, Option<Vec<VramHolder>>, GameVramRead);

/// H1-02 (BC-950): per game, the session peaks of the GPU memory of the game's process (the session's game,
/// [`SessionSummary::game_image`], GAME-TARGET 274) over the most recent [`GAME_VRAM_SECONDS_MAX`] seconds of the most recent
/// [`GAME_VRAM_SESSIONS`] GAME sessions (BOUND, BC-975), with what the read covered. H1-10 (BC-1014): the other
/// programs that held at least [`BACKGROUND_HOLDER_BYTES`] of GPU memory during those seconds, highest first; `None`
/// when no holder series exist.
fn game_vram(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
) -> Result<GameVramFound, String> {
    game_vram_with(view, entries, sessions, &mut SeriesReads::last_read())
}

/// [`game_vram`] reading its series through `reads` (item 504; the tests compare it with
/// `SeriesReads::reference`).
pub(crate) fn game_vram_with(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
    reads: &mut SeriesReads,
) -> Result<GameVramFound, String> {
    let mut read = GameVramRead::default();
    let gpus = holders(entries);
    if gpus.is_empty() {
        return Ok((Vec::new(), None, read));
    }
    let mut wanted: Vec<&SessionSummary> = sessions
        .iter()
        .filter(|s| s.workload == Workload::Game)
        .collect();
    wanted.sort_by_key(|s| std::cmp::Reverse(s.start));
    wanted.truncate(GAME_VRAM_SESSIONS);
    let mut left = GAME_VRAM_SECONDS_MAX;
    let mut by_image: BTreeMap<String, Vec<(Timestamp, u64)>> = BTreeMap::new();
    let mut others: BTreeMap<String, (u64, u32)> = BTreeMap::new();
    for s in wanted {
        if left <= 0 {
            break;
        }
        let Some(image) = s.game_image() else {
            continue;
        };
        let slices = crate::advice_cmd::recent_slices(&[s], left);
        let covered: i64 = slices.iter().map(|(a, b)| b.saturating_sub(*a)).sum();
        left = left.saturating_sub(covered.div_euclid(1_000_000));
        read.sessions += 1;
        let key = perfy_analyze::signals::image_stem(image);
        let member = |image: &str| perfy_analyze::signals::image_stem(image) == key;
        let found = proc_gpu_peak(view, &gpus, &slices, member, (&mut read, reads))?;
        if let Some(peak) = found.peak {
            by_image
                .entry(sanitize::text(image, 64))
                .or_default()
                .push((s.start, peak));
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (other, bytes) in found.others {
            let e = others.entry(other.clone()).or_insert((0, 0));
            e.0 = e.0.max(bytes);
            if seen.insert(other) {
                e.1 = e.1.saturating_add(1);
            }
        }
    }
    let games = by_image
        .into_iter()
        .filter_map(|(image, v)| {
            Some(GameVram {
                image,
                peaks: Peaks::of(&v)?,
            })
        })
        .collect();
    let mut holders: Vec<VramHolder> = others
        .into_iter()
        .map(|(image, (peak_bytes, sessions))| VramHolder {
            image,
            peak_bytes,
            sessions,
        })
        .collect();
    holders.sort_by(|a, b| b.peak_bytes.cmp(&a.peak_bytes).then(a.image.cmp(&b.image)));
    Ok((games, Some(holders), read))
}

/// AI seconds whose holder series are read for the placement: the most recent ones, at most 20 h (BOUND, BC-975, next
/// step 45), as the GAME VRAM and X3D reads.
pub const AI_PLACEMENT_SECONDS_MAX: i64 = 20 * 3600;
/// Ancestors of a holder looked up for its AI test.
const AI_CHAIN_MAX: usize = 16;

/// One holder rank of one slice: PID values with their ticks, local and non-local bytes, one slot per second.
struct RankSlice {
    pid: Vec<f64>,
    ticks: Vec<i64>,
    local: Vec<f64>,
    nonlocal: Vec<f64>,
}

impl RankSlice {
    fn new() -> RankSlice {
        use crate::advice_cmd::SLICE_SECONDS;
        RankSlice {
            pid: vec![f64::NAN; SLICE_SECONDS],
            ticks: vec![0i64; SLICE_SECONDS],
            local: vec![f64::NAN; SLICE_SECONDS],
            nonlocal: vec![f64::NAN; SLICE_SECONDS],
        }
    }

    /// Reads the rank's PID, local and non-local series over the slice `[from, to)` ([`fill_slice`]), marking in
    /// `unknown` the seconds of their blocks that do not decode.
    fn fill(
        &mut self,
        view: &StoreView,
        (pid, local, nonlocal): (
            Option<&SeriesEntry>,
            Option<&SeriesEntry>,
            Option<&SeriesEntry>,
        ),
        slice: (i64, i64),
        unknown: &mut UnreadSlots,
        reads: &mut SeriesReads,
    ) -> Result<(), String> {
        let ticks = Some(self.ticks.as_mut_slice());
        fill_slice(view, pid, slice, (&mut self.pid, ticks), unknown, reads)?;
        fill_slice(view, local, slice, (&mut self.local, None), unknown, reads)?;
        fill_slice(
            view,
            nonlocal,
            slice,
            (&mut self.nonlocal, None),
            unknown,
            reads,
        )
    }
}

/// What [`ai_placement_read`] found: the placement, the AI process of each AI session read, and (item 514) the seconds
/// of the slices read left out because a stored block does not decode: of a holder series (left out whole), of
/// `label.tags` alone (left out of the offload medians).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct AiPlacementRead {
    pub placement: Option<AiPlacement>,
    pub processes: Vec<AiProcess>,
    pub not_read: UnreadSeconds,
    pub offload_not_read: UnreadSeconds,
}

/// The image of the process `pid` at `tick` when it counts for the AI workload, from its stored instance and its
/// ancestors' images (`perfy_analyze::workload::ai_image_chain`): indexed lookups, no process block decoded. A lookup
/// that fails counts as not AI (the placement is an optional input); an interrupted one ends the read.
fn ai_holder(
    view: &StoreView,
    pid: u64,
    tick: i64,
    cfg: &perfy_analyze::ClassifierConfig,
) -> Result<Option<String>, String> {
    let interrupted = |e: String| {
        if perfy_store::interrupt::interrupted() {
            Err(format!("process instances: {e}"))
        } else {
            Ok(None)
        }
    };
    let Ok(pid) = i64::try_from(pid) else {
        return Ok(None);
    };
    let found = match view.instances_at(pid, Timestamp::from_micros(tick)) {
        Ok(found) => found,
        Err(e) => return interrupted(e.to_string()),
    };
    let Some(first) = found.into_iter().next() else {
        return Ok(None);
    };
    let mut parent = first.parent;
    let mut chain = vec![first.image];
    while let Some(id) = parent {
        if chain.len() >= AI_CHAIN_MAX {
            break;
        }
        match view.instances([id]) {
            Ok(mut m) => match m.remove(&id) {
                Some(i) => {
                    parent = i.parent;
                    chain.push(i.image);
                }
                None => break,
            },
            Err(e) => return interrupted(e.to_string()),
        }
    }
    let images: Vec<&str> = chain.iter().map(String::as_str).collect();
    if !perfy_analyze::workload::ai_image_chain(&images, cfg) {
        return Ok(None);
    }
    Ok(chain.into_iter().next())
}

/// The AI process of one AI session (LE-08): the `gpu.proc.*` holder that counts for the AI workload with the most
/// local (dedicated) GPU memory in the session, by its image, and that memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AiProcess {
    /// The session's start (its key among the sessions).
    pub start: Timestamp,
    pub image: String,
    pub local_bytes: u64,
}

/// The AI model's placement during the AI sessions (AI.5): per second, the GPU memory (local + non-local) of the
/// AI process, that is of a `gpu.proc.{first,second}` holder that counts for the AI workload ([`ai_holder`]: an
/// inference runtime or `python*`, or a child of one, as the compiled default app map decides), on the adapter where
/// it holds the most (R24-F03: a game, a browser or a program on another GPU never counts); its highest value
/// (overall and per session), and the medians of its local and non-local memory over the seconds whose `label.tags`
/// hold `offload`. `None` when no AI process held GPU memory: the advice then keeps the adapter-level peak.
///
/// BOUND (BC-975, next step 45): only the most recent [`AI_PLACEMENT_SECONDS_MAX`] AI seconds are read, one hour at a
/// time into fixed one-slot-per-second buffers with an interrupt check before each hour; each holder PID of a session
/// is tested once, with indexed instance lookups instead of the process rows (reading every AI session's rows in full
/// did not fit the query time-out).
///
/// Item 514 (BC-977, BC-3404): a second in a block of a holder series that does not decode is left out whole and
/// counted ([`AiPlacementRead::not_read`], named in the Inputs paragraph); before, a holder series read as no value
/// there, so that a second of the AI process could count another AI holder's memory. A second in such a block of
/// `label.tags` alone keeps its memory (the peaks and the AI process) and is left out of the offload medians only, as
/// a second of unknown offload, and counted ([`AiPlacementRead::offload_not_read`]); before, nothing counted it.
#[cfg(test)]
fn ai_placement(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
) -> Result<Option<AiPlacement>, String> {
    ai_placement_read(view, entries, sessions).map(|r| r.placement)
}

/// [`ai_placement`] with the AI process of each AI session read ([`AiProcess`], LE-08: the VRAM history files an
/// AI session under it, with its own memory, instead of under the busiest CPU process with the adapter's).
fn ai_placement_read(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
) -> Result<AiPlacementRead, String> {
    ai_placement_read_with(view, entries, sessions, &mut SeriesReads::last_read())
}

/// [`ai_placement_read`] reading its series through `reads` (item 504; the tests compare it with
/// `SeriesReads::reference`).
pub(crate) fn ai_placement_read_with(
    view: &StoreView,
    entries: &[SeriesEntry],
    sessions: &[SessionSummary],
    reads: &mut SeriesReads,
) -> Result<AiPlacementRead, String> {
    use crate::advice_cmd::SLICE_SECONDS;
    let sys = EntityKey::system();
    let tags = find(entries, "label.tags", sys.as_str());
    let gpus = holders(entries);
    let mut out = AiPlacementRead::default();
    if gpus.is_empty() {
        return Ok(out);
    }
    let cfg = perfy_analyze::ClassifierConfig::default();
    let offload_bit = 1u64 << (Tag::Offload as u8);
    let mut wanted: Vec<&SessionSummary> = sessions
        .iter()
        .filter(|s| s.workload == Workload::Ai)
        .collect();
    wanted.sort_by_key(|s| std::cmp::Reverse(s.start));
    let mut left = AI_PLACEMENT_SECONDS_MAX;
    let mut peak: u64 = 0;
    let mut session_peaks: Vec<(Timestamp, u64)> = Vec::new();
    let (mut local_off, mut nonlocal_off) = (Vec::new(), Vec::new());
    let mut ranks: Vec<RankSlice> = (0..gpus.len().saturating_mul(2))
        .map(|_| RankSlice::new())
        .collect();
    let mut t = vec![f64::NAN; SLICE_SECONDS];
    // Item 514: the seconds whose holder series are unknown (left out whole), and those whose tags are (left out of
    // the offload medians only: the tags decide nothing else).
    let mut unknown = UnreadSlots::new(SLICE_SECONDS);
    let mut tags_unknown = UnreadSlots::new(SLICE_SECONDS);
    for s in wanted {
        if left <= 0 {
            break;
        }
        let slices = crate::advice_cmd::recent_slices(&[s], left);
        let covered: i64 = slices.iter().map(|(a, b)| b.saturating_sub(*a)).sum();
        left = left.saturating_sub(covered.div_euclid(1_000_000));
        let mut session_peak: u64 = 0;
        // The session's AI process: the most local memory of an AI holder, and its image.
        let mut session_process: Option<(u64, String)> = None;
        // The AI test of each holder PID of the session, made at its first second: its image when it counts.
        let mut members: BTreeMap<u64, Option<String>> = BTreeMap::new();
        for &(from, to) in &slices {
            crate::advice_cmd::checkpoint()?;
            unknown.clear();
            tags_unknown.clear();
            let mut buffers = ranks.iter_mut();
            for g in &gpus {
                for (pid, local, nonlocal) in g.ranks {
                    let Some(r) = buffers.next() else {
                        continue;
                    };
                    r.fill(
                        view,
                        (Some(pid), local, nonlocal),
                        (from, to),
                        &mut unknown,
                        reads,
                    )?;
                }
            }
            fill_slice(
                view,
                tags,
                (from, to),
                (&mut t, None),
                &mut tags_unknown,
                reads,
            )?;
            out.not_read.add(unknown.count(), unknown.cause());
            let tags_only = (0..SLICE_SECONDS)
                .filter(|slot| tags_unknown.holds(*slot) && !unknown.holds(*slot))
                .count();
            out.offload_not_read.add(
                u64::try_from(tags_only).unwrap_or(u64::MAX),
                tags_unknown.cause(),
            );
            for slot in 0..SLICE_SECONDS {
                if unknown.holds(slot) {
                    continue;
                }
                let mut best: Option<(f64, f64, u64)> = None;
                for r in &ranks {
                    let (Some(p), Some(tick)) = (r.pid.get(slot), r.ticks.get(slot)) else {
                        continue;
                    };
                    if !(p.is_finite() && *p >= 1.0) {
                        continue;
                    }
                    let Some(lv) = r
                        .local
                        .get(slot)
                        .copied()
                        .filter(|v| v.is_finite() && *v >= 0.0)
                    else {
                        continue;
                    };
                    let nv = r
                        .nonlocal
                        .get(slot)
                        .copied()
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .unwrap_or(0.0);
                    let pid = *p as u64;
                    let member = match members.get(&pid) {
                        Some(m) => m.is_some(),
                        None => {
                            let m = ai_holder(view, pid, *tick, &cfg)?;
                            let member = m.is_some();
                            members.insert(pid, m);
                            member
                        }
                    };
                    if !member {
                        continue;
                    }
                    if best.is_none_or(|b| lv + nv > b.0 + b.1) {
                        best = Some((lv, nv, pid));
                    }
                    // N4-COL-08 (BC-2683): every AI holder of the second, not only the largest by local plus
                    // non-local memory: a model offloaded to shared memory must not hide the one resident in VRAM.
                    if session_process.as_ref().is_none_or(|(b, _)| lv as u64 > *b)
                        && let Some(Some(image)) = members.get(&pid)
                    {
                        session_process = Some((lv as u64, image.clone()));
                    }
                }
                let Some((lv, nv, _)) = best else { continue };
                peak = peak.max((lv + nv) as u64);
                session_peak = session_peak.max((lv + nv) as u64);
                // Item 514 (BC-3404): a second whose tags are unknown may or may not be offloaded.
                if tags_unknown.holds(slot) {
                    continue;
                }
                let offload = t
                    .get(slot)
                    .filter(|b| b.is_finite() && **b >= 0.0 && **b < 2f64.powi(63))
                    .is_some_and(|b| (*b as u64) & offload_bit != 0);
                if offload {
                    local_off.push(lv);
                    nonlocal_off.push(nv);
                }
            }
        }
        if session_peak > 0 {
            session_peaks.push((s.start, session_peak));
        }
        if let Some((local_bytes, image)) = session_process.filter(|(b, _)| *b > 0) {
            out.processes.push(AiProcess {
                start: s.start,
                image,
                local_bytes,
            });
        }
    }
    if peak > 0 {
        out.placement = Some(AiPlacement {
            peak_bytes: peak,
            sessions: Peaks::of(&session_peaks),
            offload: median(local_off)
                .zip(median(nonlocal_off))
                .map(|(l, n)| (l as u64, n as u64)),
        });
    }
    Ok(out)
}

/// What the optional reads of [`telemetry_read`] did not cover or could not read, for the Inputs paragraph.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct ReadNotes {
    /// H1-02: what the GAME VRAM read covered, and the error that ended it (GAME.vram then names the missing input).
    pub game_vram: GameVramRead,
    pub game_vram_error: Option<String>,
    /// H1-04: what the stress and thermal scan covered.
    pub scan: ScanRead,
    /// H1-01: what the stress-minute check of the memory need covered, and the error that ended the memory need.
    pub minutes: MinutesRead,
    pub memory_need_error: Option<String>,
    /// DEC-152: what the cool-start clock of X.cooling read.
    pub cool: CoolRead,
    /// LE-08: the AI process of each AI session the placement read (the most recent [`AI_PLACEMENT_SECONDS_MAX`] AI
    /// seconds), for the VRAM history line.
    pub ai_processes: Vec<AiProcess>,
    /// Item 514 (BC-977): the AI seconds the placement left out, a block of a holder series not decoding, and those it
    /// left out of the offload medians only, a block of `label.tags` not decoding.
    pub ai_not_read: UnreadSeconds,
    pub ai_offload_not_read: UnreadSeconds,
    /// Item 408: the error that ended the scan of the GAME seconds ([`GameFold`]); the GAME items then read the
    /// preferred display mode and no power source, as for older data.
    pub game_seconds_error: Option<String>,
    /// Item 483 (R483-F3): what that scan read of the inventory's display lists, when it left displays unidentified.
    pub game_displays: DisplaysRead,
    /// Item 530 (BC-977): the seconds of the AI sessions whose `gpu.vram.dedicated` did not read, left out of their
    /// adapter peaks (H1-03, evidence only).
    pub ai_vram_not_read: UnreadSeconds,
    /// Item 530: the seconds of the NVMe thermal episodes read whose `disk.temp` did not read, left out of the drives'
    /// peaks; and the episodes whose `disk.throttle.time` did not read, not listed (X.nvme counts them by their length,
    /// as episodes whose counters were not read).
    pub nvme_temp_not_read: UnreadSeconds,
    pub nvme_throttle_not_read: UnreadSeconds,
    /// Item 597 (BC-911): the session and episode rows of the window that their reads left out (the older ones past
    /// `labels::MAX_ROWS`, those that did not decode).
    pub sessions_left: crate::timeline::RowsLeftOut,
    pub episodes_left: crate::timeline::RowsLeftOut,
}

/// The Inputs line of the cool-start clock (DEC-152): what it read and what it learned; empty after a read error
/// (named by [`notes_lines`]).
pub(crate) fn cool_line(k: &CoolRead) -> String {
    if k.error.is_some() {
        return String::new();
    }
    let since = k
        .since
        .map(|s| {
            format!(
                "{}{}",
                if k.after_change {
                    "the CPU or BIOS change of "
                } else {
                    ""
                },
                Date::of(s)
            )
        })
        .unwrap_or_default();
    if k.runs == 0 {
        return format!("  cool-start clock of the CPU: no all-core run since {since}\n");
    }
    // Item 514 (BC-977): the runs left out because a stored block around their start does not decode.
    let not_read = match &k.not_read_cause {
        Some(cause) if k.not_read > 0 => format!(
            "; {} not read, left out ({cause})",
            perfy_analyze::advice::words::count(k.not_read, "run", "runs"),
            cause = said(&cause)
        ),
        _ => String::new(),
    };
    format!(
        "  cool-start clock of the CPU: first 10 s of {} of {} all-core runs since {since} (at most \
         {COOL_STARTS_MAX}), {} started at least {COOL_START_MARGIN_C:.0} °C below the temperature limit: {}{not_read}\n",
        k.read,
        k.runs,
        k.cool,
        match k.learned {
            Some(mhz) => format!("{:.1} GHz", mhz / 1000.0),
            None => format!("none (fewer than {COOL_STARTS_MIN})"),
        }
    )
}

/// The Inputs lines of [`ReadNotes`]: only for what was left out or did not read.
pub(crate) fn notes_lines(n: &ReadNotes) -> String {
    let mut out = String::new();
    if let Some(e) = &n.cool.error {
        out.push_str(&format!(
            "  cool-start clock of the CPU: read error ({e})\n",
            e = said(&e)
        ));
    }
    let c = &n.scan;
    // Hours left beyond the scan's own bound; those of the evaluation's bound of block reads are named once, with
    // the other readers' (`advice_cmd::stress_bound_line`).
    let beyond = c.hours.saturating_sub(c.read).saturating_sub(c.not_checked);
    if beyond > 0 {
        out.push_str(&format!(
            "  stress tools, thermal and power limits: {beyond} of {} hours with memory pressure or a thermal or power \
             limit not checked (at most {MAX_SCAN_HOURS} h read; their power-limit seconds are estimated per minute)\n",
            c.hours
        ));
    }
    if let Some(e) = &c.error {
        out.push_str(&format!(
            "  stress tools, thermal and power limits: {} h left out, their labels or process rows did not read \
             ({e})\n",
            c.unreadable
        , e = said(&e)));
    }
    if let Some(e) = &c.clock_error {
        // Item 514 (BC-132): what the errors left out; "the item gives no clocks" held only when every block failed.
        let blocks = |n: usize| {
            perfy_analyze::advice::words::count(n, "scanned 4 h block", "scanned 4 h blocks")
        };
        let mut left = Vec::new();
        if c.clocks_left > 0 {
            left.push(format!("the clocks of {} left out", blocks(c.clocks_left)));
        }
        if c.limits_left > 0 {
            left.push(format!(
                "the temperature limits of {} left out",
                blocks(c.limits_left)
            ));
        }
        let left: String = left.iter().map(|l| format!("; {l}")).collect();
        out.push_str(&format!(
            "  CPU clocks at the thermal limit: read error ({e}){left}\n",
            e = said(&e)
        ));
    }
    if c.power_held > 0 {
        out.push_str(&format!(
            "  thermal limit: {} at a measured power or current limit (PPT, TDC, EDC, PL1, PL2 or current) left out \
             of the lost clock speed: the limit, not the cooler, set the clock\n",
            perfy_analyze::advice::words::duration(c.power_held)
        ));
    }
    if c.power_bound > 0 {
        out.push_str(&format!(
            "  thermal limit: up to {} of the hours not read estimated at a measured power or current limit (per \
             minute, the largest single limit within the thermal-limit seconds with lost clock speed) left out of the \
             lost clock speed\n",
            perfy_analyze::advice::words::duration(c.power_bound)
        ));
    }
    if let Some(e) = &n.memory_need_error {
        out.push_str(&format!(
            "  daily memory peaks: read error ({e})\n",
            e = said(&e)
        ));
    }
    let m = &n.minutes;
    // N4-COL-01: a peak minute not checked leaves the need unsized (the bound of the evaluation's block reads is
    // named once, by `advice_cmd::stress_bound_line`).
    if m.days_not_checked > 0 {
        out.push_str(&format!(
            "  daily memory peaks: the peaks of {} not checked for a stress tool, so the RAM need is not sized \
             (process rows read for {} h, at most {})\n",
            perfy_analyze::advice::words::count(m.days_not_checked, "day", "days"),
            m.hours,
            crate::advice_cmd::STRESS_HOURS_MAX
        ));
    }
    if let Some(e) = &m.error {
        out.push_str(&format!(
            "  daily memory peaks: {} peak-candidate minutes unknown, their process rows did not read ({e})\n",
            m.unreadable
        , e = said(&e)));
    }
    if let Some(e) = &n.game_seconds_error {
        out.push_str(&format!(
            "  GAME seconds (refresh rate Windows ran, power source, headroom per game): read error ({e})\n"
        , e = said(&e)));
    }
    let d = &n.game_displays;
    // Item 529 (review 529-robustness-1): the days whose GAME seconds a block whose samples are unknown left out.
    if let Some(e) = &d.left_out_cause {
        out.push_str(&format!(
            "  GAME seconds (refresh rate Windows ran, power source, headroom per game): {} left out, a block of their \
             labels or readings did not read ({e})\n",
            perfy_analyze::advice::words::count(d.days_left_out, "day", "days")
        , e = said(&e)));
    }
    // Item 483 (R483-F3): why the monitor of a game's display is not known, so its EDID facts are not read.
    if let Some(e) = &d.error {
        out.push_str(&format!(
            "  monitors of the games' displays (inventory history): read error ({e}); no display's EDID facts are read \
             for the games\n"
        , e = said(&e)));
    }
    if let Some(at) = d.cut_before {
        out.push_str(&format!(
            "  monitors of the games' displays: more than {} inventory snapshots in the window, the newest read; the \
             displays of the GAME seconds before {} are not identified\n",
            perfy_store::inventory::MAX_HISTORY,
            crate::format::utc(at)
        ));
    }
    if d.skipped > 0 {
        // Item 519 (BC-3329): with why the newest of them was refused.
        let why = d
            .skipped_reason
            .as_ref()
            .map_or_else(String::new, |why| format!(" (the newest: {why})"));
        out.push_str(&format!(
            "  monitors of the games' displays: {} that did not decode left out{why}\n",
            perfy_analyze::advice::words::count(
                usize::try_from(d.skipped).unwrap_or(usize::MAX),
                "inventory snapshot",
                "inventory snapshots"
            )
        ));
    }
    let g = &n.game_vram;
    if let Some(e) = &n.game_vram_error {
        out.push_str(&format!(
            "  GPU memory of the games' main processes: read error ({e})\n",
            e = said(&e)
        ));
    }
    if let Some(e) = &g.error {
        out.push_str(&format!(
            "  GPU memory of the games' main processes: {} peak seconds whose process did not read ({e})\n",
            g.unreadable
        , e = said(&e)));
    }
    // Item 514 (BC-977): seconds left out because a block of a series read does not decode.
    if let Some(e) = &g.not_read.cause {
        out.push_str(&format!(
            "  GPU memory of the games' main processes: {} s of their sessions not read, left out ({e})\n",
            g.not_read.seconds
        , e = said(&e)));
    }
    if let Some(e) = &n.ai_not_read.cause {
        out.push_str(&format!(
            "  GPU memory of the AI processes: {} s of the AI sessions not read, left out ({e})\n",
            n.ai_not_read.seconds,
            e = said(&e)
        ));
    }
    if let Some(e) = &n.ai_offload_not_read.cause {
        out.push_str(&format!(
            "  GPU memory of the AI processes while offloaded: {} s of the AI sessions whose tags were not read, left \
             out ({e})\n",
            n.ai_offload_not_read.seconds
        , e = said(&e)));
    }
    out.push_str(&rows_left_line(n.sessions_left, n.episodes_left));
    out
}

/// Item 597 (BC-911): the Inputs line of the session and episode rows the window's reads left out, the older ones past
/// `labels::MAX_ROWS` and those that did not decode; empty when they left none out. One line for both (review
/// 597-robustness-1), as item 530's inputs share one: the reply carries at most 16 Inputs lines
/// (`perfy_wire::advice::MAX_INPUTS`). "  stored rows: workload sessions: the newest 10000 of the window read, 12
/// older left out, 1 stored row that did not decode left out; limiter episodes: the newest 10000 of the window read, 3
/// older left out".
fn rows_left_line(
    sessions: crate::timeline::RowsLeftOut,
    episodes: crate::timeline::RowsLeftOut,
) -> String {
    let mut parts = Vec::new();
    for (what, left) in [
        ("workload sessions", sessions),
        ("limiter episodes", episodes),
    ] {
        let mut part = Vec::new();
        if left.older > 0 {
            part.push(format!(
                "the newest {} of the window read, {} older left out",
                perfy_store::labels::MAX_ROWS,
                left.older
            ));
        }
        if left.corrupt > 0 {
            part.push(format!(
                "{} that did not decode left out",
                perfy_analyze::advice::words::count(left.corrupt, "stored row", "stored rows")
            ));
        }
        if !part.is_empty() {
            parts.push(format!("{what}: {}", part.join(", ")));
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("  stored rows: {}\n", parts.join("; "))
}

/// Item 530 (BC-977): the seconds these reads left out because a block of a series they read does not decode, one part
/// each, for the one Inputs line that names them with the day-0 CPU telemetry's (`advice_cmd`; review 530-tests-5: one
/// line each pushed the last of the reply's 16 Inputs lines out): "dedicated GPU memory during the AI sessions: 7200 s
/// (gpu.vram.dedicated: the block of ... does not decode (...))".
pub(crate) fn not_read_parts(n: &ReadNotes) -> Vec<String> {
    let mut out = Vec::new();
    // Item 557 (BC-977): H1-01's daily memory peaks, read as per-minute envelopes. Item 611 (BC-3494): the days left out,
    // and what that does to the need.
    if let Some(e) = &n.minutes.not_read.cause {
        let m = &n.minutes;
        let k = m.days_left_out.len();
        // Review 611-correctness-2: the days left out are named as the cause of a need not sized only where they are;
        // a need not sized for another reason has its own line.
        let need = match m.left_out_need {
            LeftOutNeed::Sized => format!(
                ", so the RAM need is sized from the other days and may be too low if the peak fell on {}",
                if k == 1 { "that day" } else { "those days" }
            ),
            LeftOutNeed::NotSized => ", so the RAM need is not sized".to_owned(),
            LeftOutNeed::Other => String::new(),
        };
        let days = if k == 0 {
            String::new()
        } else {
            format!(
                ", {}",
                perfy_analyze::advice::words::days_left_out(&m.days_left_out)
            )
        };
        out.push(format!(
            "daily memory peaks over the last {WORKLOAD_DAYS} days: {} s{days}{need} ({e})",
            m.not_read.seconds,
            e = said(&e)
        ));
    }
    if let Some(e) = &n.ai_vram_not_read.cause {
        out.push(format!(
            "dedicated GPU memory during the AI sessions: {} s ({e})",
            n.ai_vram_not_read.seconds,
            e = said(&e)
        ));
    }
    if let Some(e) = &n.nvme_temp_not_read.cause {
        out.push(format!(
            "temperature of the NVMe drives in their thermal episodes: {} s ({e})",
            n.nvme_temp_not_read.seconds,
            e = said(&e)
        ));
    }
    if let Some(e) = &n.nvme_throttle_not_read.cause {
        out.push(format!(
            "thermal-management time of the NVMe drives: {} s of their thermal episodes, those episodes counted by \
             their length ({e})",
            n.nvme_throttle_not_read.seconds
        , e = said(&e)));
    }
    out
}

/// The telemetry summary over `[now − WORKLOAD_DAYS, now]` (the tests' entry; the Advice reads [`telemetry_read`]).
#[cfg(test)]
pub(crate) fn telemetry(view: &StoreView, now: Timestamp) -> Result<WorkloadTelemetry, String> {
    telemetry_read(view, now, &crate::advice_cmd::StressHours::default()).map(|(t, _)| t)
}

/// The telemetry summary over `[now − WORKLOAD_DAYS, now]`, with what its optional reads did not cover
/// ([`ReadNotes`]). An interrupted read ends it.
pub(crate) fn telemetry_read(
    view: &StoreView,
    now: Timestamp,
    stress: &crate::advice_cmd::StressHours,
) -> Result<(WorkloadTelemetry, ReadNotes), String> {
    let from = Timestamp::from_micros(now.micros().saturating_sub(WORKLOAD_DAYS * DAY_US));
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    let entries = view.series().map_err(ctx("catalogue"))?;
    let names = Names::new(view, &entries)?;
    let rollups = view
        .label_rollups(Level::L1, from, to)
        .map_err(ctx("label rollups"))?;
    mark("telemetry: label rollups");
    let mut out = Vec::new();
    let mut versions = BTreeSet::new();
    days(&names, &rollups.days, &mut out, &mut versions);
    let sessions_read = view.sessions(from, to).map_err(ctx("sessions"))?;
    let sessions_left = crate::timeline::RowsLeftOut::of(&sessions_read);
    let sessions: Vec<SessionSummary> = sessions_read
        .rows
        .into_iter()
        .filter_map(|s| {
            versions.insert(s.version);
            Some(SessionSummary {
                workload: Workload::from_code(s.workload)?,
                start: s.start,
                end: s.end,
                seconds: s.seconds,
                limiters: s
                    .limiters
                    .iter()
                    .filter_map(|(k, e, n)| Some((names.of_code(*k, e)?, *n)))
                    .collect(),
                peaks: s
                    .peaks
                    .iter()
                    .filter_map(|(k, e, p)| Some((names.of_code(*k, e)?, *p)))
                    .collect(),
                means: s
                    .means
                    .iter()
                    .filter_map(|(k, e, m, n)| Some((names.of_code(*k, e)?, *m, *n)))
                    .collect(),
                top: s.top,
                fps_p50: s.fps_p50,
                fps_p1: s.fps_p1,
                game: s.game,
                // D-15: `None` for summaries stored before it (not measured).
                fps_capped: s.fps_capped.map(|c| CappedFps {
                    seconds: c.seconds,
                    p50: c.p50,
                }),
            })
        })
        .collect();
    let episodes_read = view.episodes(from, to).map_err(ctx("episodes"))?;
    let episodes_left = crate::timeline::RowsLeftOut::of(&episodes_read);
    let episodes: Vec<EpisodeSummary> = episodes_read
        .rows
        .into_iter()
        .filter_map(|e| {
            Some(EpisodeSummary {
                resource: names.of_code(e.resource, &e.entity)?,
                start: e.start,
                end: e.end,
                sustained: e.sustained,
                tags: Tags::from_bits(e.tags),
                workload: e.workload.and_then(Workload::from_code),
                // DEC-206: the item's cause. The store bounds the list (`labels::MAX_LIST`) and its texts; the
                // advice checks the shares and sanitises the names (`advice::cause`).
                top: e.top,
            })
        })
        .collect();
    mark("telemetry: sessions and episodes");
    // Item 504: the headroom and the GAME seconds in one pass over the label days (`headroom_and_game_seconds`); the
    // GAME seconds are an optional input (item 408): their read error is kept for the Inputs paragraph.
    let game_days: BTreeSet<Date> = out
        .iter()
        .filter(|d| d.workload == Workload::Game && d.seconds > 0)
        .map(|d| d.day)
        .collect();
    let ((headroom, headroom_days), game_read) =
        headroom_and_game_seconds(view, &entries, (&sessions, &game_days), from, to)?;
    mark("telemetry: headroom and GAME seconds");
    // An optional input: a failing read leaves the RAM purchase unsized, nothing else; the Inputs paragraph names it.
    // N4-COL-01: read before the cross scan, which takes the hours it cannot read from the rollups, so that the scan
    // cannot spend the evaluation's bound of block reads first (`advice_cmd::STRESS_BLOCKS_MAX`).
    let (memory_need, minutes, memory_need_error) =
        match crate::advice_cmd::optional(memory_need(view, &entries, from, to, stress))? {
            Ok((peaks, read)) => (peaks, read, None),
            Err(e) => (None, MinutesRead::default(), Some(e)),
        };
    // Items 611 and 559 (BC-3494, BC-820): the days left out, for X.memory's own item, where they decide the need
    // (review 611-correctness-2: a need not sized for another reason does not name them as its cause).
    let memory_need_days_left_out = match minutes.left_out_need {
        LeftOutNeed::Sized | LeftOutNeed::NotSized => minutes.days_left_out.clone(),
        LeftOutNeed::Other => Vec::new(),
    };
    // Item 611 (review 611-robustness-1, BC-820): the minutes the peak walk skipped because their process rows did not
    // read, for X.memory's own item, when they may lower a sized need.
    let memory_need_minutes_unread = if memory_need.is_some() {
        minutes.unreadable
    } else {
        0
    };
    mark("telemetry: memory need");
    // DEC-152: the cool-start clock first, an optional input (a read error leaves the per-episode reference alone).
    let (learned, cool) = match crate::advice_cmd::optional(cool_start_clock(
        view, &entries, &episodes, from, now,
    ))? {
        Ok(x) => x,
        Err(e) => (
            None,
            CoolRead {
                error: Some(e),
                ..CoolRead::default()
            },
        ),
    };
    mark("cool-start clock");
    // N3V-F05: an inventory read error leaves the TjMax unknown (the stored limits decide).
    let tjmax_known = crate::advice_cmd::optional(table_tjmax(view))?
        .ok()
        .flatten()
        .is_some();
    let (cross_days, stress_tools, scan, cooling) = cross_scan(
        view,
        &entries,
        &rollups.days,
        stress,
        (learned.map(|l| l.mhz), tjmax_known),
    )?;
    let cooling = cooling.map(|c| CoolingClocks { learned, ..c });
    mark("cross scan");
    let (ai_vram, ai_vram_not_read) = ai_vram_peak(view, &entries, &sessions)?;
    mark("telemetry: AI VRAM");
    let mut notes = ReadNotes {
        scan,
        cool,
        minutes,
        memory_need_error,
        ai_vram_not_read,
        sessions_left,
        episodes_left,
        ..ReadNotes::default()
    };
    // An optional input as well: without it GAME.vram names the missing input and buys nothing; the Inputs paragraph
    // names the error, and an interrupted read ends the evaluation (BC-975).
    let (game_vram, game_vram_holders) =
        match crate::advice_cmd::optional(game_vram(view, &entries, &sessions))? {
            Ok((games, holders, read)) => {
                notes.game_vram = read;
                (games, holders)
            }
            Err(e) => {
                notes.game_vram_error = Some(e);
                (Vec::new(), None)
            }
        };
    mark("game VRAM");
    let AiPlacementRead {
        placement: ai_placement,
        processes,
        not_read,
        offload_not_read,
    } = ai_placement_read(view, &entries, &sessions)?;
    notes.ai_processes = processes;
    notes.ai_not_read = not_read;
    notes.ai_offload_not_read = offload_not_read;
    // Item 504 (BC-3301): each mark follows the reads it names; before, "telemetry: GAME seconds" came after the AI
    // placement and the GAME seconds, and "AI placement" after the NVMe drives' reads.
    mark("AI placement");
    let game_seconds = match game_read {
        Ok((g, displays)) => {
            notes.game_displays = displays;
            g
        }
        Err(e) => {
            notes.game_seconds_error = Some(e);
            GameSeconds::default()
        }
    };
    // 249 (AR-08): the composite temperature peaks of the NVMe drives' thermal episodes; a read error passes none.
    let (nvme_temp_peaks, nvme_temp_not_read) =
        crate::advice_cmd::optional(nvme_temp_peaks(view, &entries, &episodes))?
            .unwrap_or_default();
    // Item 454: the drives' thermal-management seconds in those episodes; a read error passes none.
    let (nvme_throttle, nvme_throttle_not_read) =
        crate::advice_cmd::optional(nvme_throttle(view, &entries, &episodes))?.unwrap_or_default();
    notes.nvme_temp_not_read = nvme_temp_not_read;
    notes.nvme_throttle_not_read = nvme_throttle_not_read;
    let telemetry = WorkloadTelemetry {
        from,
        to: now,
        headroom,
        headroom_days,
        ai_vram_peak_bytes: ai_vram.map(|p| p.highest),
        ai_vram_sessions: ai_vram,
        ai_placement,
        days: out,
        sessions,
        episodes,
        versions: versions.into_iter().collect(),
        cross_days,
        stress_tools,
        memory_need,
        memory_need_days_left_out,
        memory_need_minutes_unread,
        game_vram,
        game_vram_holders,
        cooling,
        gpu_power_limit_read: Some(gpu_power_limit_read(&entries, from)),
        nvme_temp_peaks,
        nvme_throttle,
        game_seconds,
        cpu_temperature_read: Some(cpu_temperature_read(&entries, from)),
    };
    mark("telemetry: NVMe drives");
    Ok((telemetry, notes))
}

/// One line naming what [`telemetry_read`] read.
pub fn inputs_line(t: &WorkloadTelemetry) -> String {
    let seconds: u64 = t.days.iter().map(|d| d.seconds).sum();
    let days: BTreeSet<Date> = t.days.iter().map(|d| d.day).collect();
    let n = |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
    format!(
        "  labels over the last {WORKLOAD_DAYS} days: {seconds} labelled active seconds on {}, {}, {}\n",
        n(days.len(), "day", "days"),
        n(t.sessions.len(), "session", "sessions"),
        n(t.episodes.len(), "episode", "episodes")
    )
}

/// Tag of a stored tag bit, if known.
pub fn tag_of_bit(bit: u8) -> Option<Tag> {
    Tag::all().iter().copied().find(|t| *t as u8 == bit)
}

#[cfg(test)]
#[path = "workload_cmd_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "span_lists_tests.rs"]
pub(crate) mod span_lists_tests;

/// 249 (AR-08): NVMe `nvme_thermal` episodes whose composite temperature is read, at most.
const NVME_TEMP_EPISODES: usize = 32;
/// 249: seconds read from the start of each such episode, at most (one hour of a 1 s series).
const NVME_TEMP_SECONDS: i64 = 3600;

/// The NVMe `nvme_thermal` episodes whose temperature is read: the newest [`NVME_TEMP_EPISODES`], newest first
/// (item 447: the list comes by start, and the bound kept the oldest, so a recent hotter peak was never read; every
/// other bound of this file keeps the most recent).
fn newest_nvme_thermal(episodes: &[EpisodeSummary]) -> Vec<&EpisodeSummary> {
    let mut thermal: Vec<&EpisodeSummary> = episodes
        .iter()
        .filter(|e| e.resource.media == Some(Media::Nvme) && e.tags.contains(Tag::NvmeThermal))
        .collect();
    thermal.sort_by_key(|e| std::cmp::Reverse(e.start));
    thermal.truncate(NVME_TEMP_EPISODES);
    thermal
}

/// Item 454: how long after an episode's end its drive's thermal-management time is still counted: the SMART
/// health log that holds the counters is read every 30 s, so the read that covers the episode's last seconds may
/// land up to 30 s after it.
const NVME_THROTTLE_TAIL_US: i64 = 30_000_000;

/// Item 454: the seconds of thermal management that `values` (the `disk.throttle.time` deltas read over an episode,
/// usable ones) add up to; a value that is not a finite non-negative number counts as 0 (external input).
fn throttle_seconds(values: impl IntoIterator<Item = f64>) -> u64 {
    let sum = values
        .into_iter()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0f64, |s, v| s + v);
    // Saturating cast: a sum past u64 (or one that overflowed to infinity) reads as the largest count, which
    // [`throttle_bound`] then caps.
    sum.round() as u64
}

/// Item 454 (review R472, finding 3): the window `(from, to)` in microseconds over which `ep`'s thermal-management
/// time is read: from its start to [`NVME_THROTTLE_TAIL_US`] after its end, at most [`NVME_TEMP_SECONDS`] long,
/// and ending before the next episode of the same drive model in `thermal` starts, so that two episodes less
/// than the tail apart do not both count the deltas between them.
fn throttle_window(ep: &EpisodeSummary, thermal: &[&EpisodeSummary]) -> (i64, i64) {
    let from = ep.start.micros();
    let mut to = ep
        .end
        .micros()
        .saturating_add(NVME_THROTTLE_TAIL_US)
        .min(from.saturating_add(NVME_TEMP_SECONDS.saturating_mul(1_000_000)));
    if let Some(next) = thermal
        .iter()
        .filter(|o| o.resource.name == ep.resource.name && o.start > ep.start)
        .map(|o| o.start.micros())
        .min()
    {
        to = to.min(next.saturating_sub(1));
    }
    (from, to.max(from))
}

/// Item 454 (review R472, finding 3): the most thermal-management seconds a drive can have counted over the
/// window `(from, to)`: its length, plus the 30 s that the first health-log read after `from` may cover before
/// it ([`NVME_THROTTLE_TAIL_US`]). A drive cannot throttle for longer than the time that passed, so larger
/// counts (a counter that jumped, a wrap read as a delta) are capped here.
fn throttle_bound(from: i64, to: i64) -> u64 {
    let us = to
        .saturating_sub(from)
        .max(0)
        .saturating_add(NVME_THROTTLE_TAIL_US);
    u64::try_from(us / 1_000_000).unwrap_or(0)
}

/// What [`nvme_throttle`] read: per episode listed its start, its drive's model and its thermal-management seconds, and
/// the seconds of the episodes not listed because a block of their counters does not decode (item 530).
pub(crate) type ThrottleRead = (Vec<(Timestamp, String, u64)>, UnreadSeconds);

/// Item 454 (review 447, B2-01): per NVMe `nvme_thermal` episode read ([`newest_nvme_thermal`]: the newest
/// [`NVME_TEMP_EPISODES`], each read for [`NVME_TEMP_SECONDS`] at most), its start, its drive's model and the seconds
/// of its drive's thermal-management counters (`disk.throttle.time`) over [`throttle_window`], capped by
/// [`throttle_bound`]; an episode whose drive has no such series is not listed. Episodes name the drive by its
/// model only, so with two drives of one model the larger of their counts is taken, never their sum. The
/// evaluation's interrupt is checked before each read. Item 530 (BC-977): an episode whose window holds a stored block
/// of one of those counters that does not decode is not listed, and its unread seconds are counted: X.nvme then counts
/// it by its length, as an episode whose counters were not read. Before, the deltas of that block read as no thermal
/// management, so an episode could count 0 s, and a store whose episodes all read 0 s concluded "temperature only".
pub(crate) fn nvme_throttle(
    view: &StoreView,
    entries: &[SeriesEntry],
    episodes: &[EpisodeSummary],
) -> Result<ThrottleRead, String> {
    let counters: Vec<(&SeriesEntry, String)> = entries
        .iter()
        .filter(|e| e.metric == "disk.throttle.time")
        .filter_map(|e| {
            let key = EntityKey::parse(&e.entity).ok()?;
            Some((e, sanitize::text(&disk_model(&key)?, 64)))
        })
        .collect();
    let mut out = Vec::new();
    let mut not_read = UnreadSeconds::default();
    let thermal = newest_nvme_thermal(episodes);
    for ep in &thermal {
        let (from, to) = throttle_window(ep, &thermal);
        let bound = throttle_bound(from, to);
        let mut counted: Option<u64> = None;
        // Item 616 (review 616-robustness-1, BC-3771): one bounded holder per episode.
        let mut unread = NotReadSeries::default();
        for (series, _) in counters.iter().filter(|(_, m)| *m == ep.resource.name) {
            crate::advice_cmd::checkpoint()?;
            let read = crate::advice_reads::read_known(
                view,
                series,
                Timestamp::from_micros(from),
                Timestamp::from_micros(to.saturating_add(1)),
            )
            .map_err(|e| format!("disk.throttle.time: {e}"))?;
            unread.add(&series.metric, &series.entity, &read.unread);
            let seconds =
                throttle_seconds(read.points.iter().filter_map(|p| p.usable())).min(bound);
            counted = Some(counted.map_or(seconds, |c| c.max(seconds)));
        }
        if !unread.is_empty() {
            let u = unread.seconds();
            not_read.add(u.seconds, u.cause.as_deref());
            continue;
        }
        if let Some(seconds) = counted {
            out.push((ep.start, ep.resource.name.clone(), seconds));
        }
    }
    Ok((out, not_read))
}

/// 249 (AR-08): per NVMe drive (its model, as the episodes name it), the highest usable `disk.temp` in its
/// `nvme_thermal` episodes; bounded to [`NVME_TEMP_EPISODES`] episodes of [`NVME_TEMP_SECONDS`] each (BC-975), with
/// the evaluation's interrupt checked before each read. Item 530 (BC-977): the seconds of a stored block that does not
/// decode are left out of the peak and counted (the Inputs paragraph names them); before, they read as seconds without
/// a reading. The peak is X.nvme's "up to N °C" of the episodes, which a peak of the seconds read still is.
pub(crate) fn nvme_temp_peaks(
    view: &StoreView,
    entries: &[SeriesEntry],
    episodes: &[EpisodeSummary],
) -> Result<(Vec<(String, f64)>, UnreadSeconds), String> {
    let mut peaks: BTreeMap<String, f64> = BTreeMap::new();
    // Item 530: the spans of every read, counted once at the end (two drives of one model, or two episodes, may read
    // the same block). Item 616 (review 616-robustness-1, BC-3771): BOUND: a holder's, `MAX_HELD_SPANS` extents.
    let mut unread = NotReadSeries::default();
    let temps: Vec<(&SeriesEntry, String)> = entries
        .iter()
        .filter(|e| e.metric == "disk.temp")
        .filter_map(|e| {
            let key = EntityKey::parse(&e.entity).ok()?;
            Some((e, sanitize::text(&disk_model(&key)?, 64)))
        })
        .collect();
    for ep in newest_nvme_thermal(episodes) {
        let end = ep.end.micros().min(
            ep.start
                .micros()
                .saturating_add(NVME_TEMP_SECONDS.saturating_mul(1_000_000)),
        );
        for (series, _) in temps.iter().filter(|(_, m)| *m == ep.resource.name) {
            crate::advice_cmd::checkpoint()?;
            let read = crate::advice_reads::read_known(
                view,
                series,
                ep.start,
                Timestamp::from_micros(end.saturating_add(1)),
            )
            .map_err(|e| format!("disk.temp: {e}"))?;
            unread.add(&series.metric, &series.entity, &read.unread);
            for v in read
                .points
                .iter()
                .filter_map(|p| p.usable())
                .filter(|v| v.is_finite())
            {
                let peak = peaks.entry(ep.resource.name.clone()).or_insert(v);
                if v > *peak {
                    *peak = v;
                }
            }
        }
    }
    Ok((peaks.into_iter().collect(), unread.seconds()))
}
