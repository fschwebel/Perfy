//! What the advisor reads: the latest inventory snapshot, its change events, summary telemetry from the store,
//! the platform facts and "now". The caller builds these from the store (`InventoryChange` events, kind 6;
//! series of docs/design/metrics.md); the advisor never reads the clock or the store itself.

use super::cause::EpisodeStats;
use super::date::Date;
use super::facts::PlatformFacts;
use super::workload_rules::EpisodeSummary;
use crate::workload::Workload;
use perfy_model::inventory::Snapshot;
pub use perfy_model::syslog::SystemEvent;
use perfy_model::time::Timestamp;

/// One inventory change event (`InventoryChange`): a key added (`old` empty), removed (`new` empty) or changed;
/// `at` is when the newer snapshot was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeEvent {
    pub at: Timestamp,
    pub key: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// A process and the private bytes it held (`ProcessRow::private_bytes`, stored in MiB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitHolder {
    /// Image name only (no path).
    pub image: String,
    pub bytes: u64,
}

/// The seconds of the window in which a known stress tool ran (`perfy_analyze::workload::is_stress_tool`:
/// OCCT, Prime95 and the like). They are left out of the typical peak and of `commit_high_seconds`: a stress
/// test commits memory on purpose (DEC-142).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StressCommit {
    /// The highest commit of such a second.
    pub commit_bytes: u64,
    /// Such seconds with commit at 90 % of the limit or more.
    pub high_seconds: u64,
    /// The stress-tool process that held the most private bytes in the second of `commit_bytes`.
    pub tool: CommitHolder,
}

/// Memory and commit statistics over a window of stored seconds (series `mem.total`, `mem.available`,
/// `mem.commit`, `mem.commit.limit`, `mem.pagefile.usage`; process rows for the stress-tool seconds).
#[derive(Debug, Clone, PartialEq)]
pub struct MemorySummary {
    pub from: Timestamp,
    pub to: Timestamp,
    /// Seconds with memory data in the window.
    pub seconds: u64,
    /// Physical memory visible to Windows: the latest `mem.total` reading of the window (LC-07).
    pub ram_bytes: u64,
    /// The typical commit peak (DEC-142): the second-highest of the daily (UTC) peaks of the window, the
    /// highest when only one day has data, with seconds of a running stress tool left out; and the
    /// `mem.commit.limit` of the same second. 0 when every second had a stress tool running.
    pub commit_peak_bytes: u64,
    pub commit_limit_at_peak_bytes: u64,
    /// Days that gave a peak (with data, and no stress tool for the whole day).
    pub peak_days: u32,
    /// Days with data whose peak is not known (N4-COL-01, BC-2686): a bound of process-row reads left a peak
    /// candidate unchecked, so whether a stress tool ran then is not known. The typical peak of two or more other
    /// days is then a lower bound: it can show that the pressure recurs, never that it does not. With one other day
    /// it is that day's peak, which may be the one extreme day (N4-DSR-F-02, BC-950), so it shows neither.
    pub peak_days_not_checked: u32,
    /// Item 611 (review 611-robustness-1, BC-820): the seconds that the walk down each day's seconds skipped, above the
    /// day's peak or on a day that gave none, because their process rows did not read (L3: whether a stress tool ran
    /// then is not known). The typical peak may then be too low; D4 states it in its own evidence.
    pub peak_seconds_unreadable: u64,
    /// The process with the most private bytes in the second of the typical peak, when process rows exist.
    pub peak_holder: Option<CommitHolder>,
    /// Seconds with commit ≥ 90 % of the limit (`commit_high`, [PAL]), stress-tool seconds left out.
    pub commit_high_seconds: u64,
    /// Of [`MemorySummary::commit_high_seconds`], those whose hour no stress-tool check covered (a bound of
    /// process-row reads; N4-DSR-F-01, BC-2730): whether a stress tool ran then is not known, so D4's 60 s do not
    /// rest on them.
    pub commit_high_not_checked: u64,
    /// The stress-tool seconds that were left out; `None` when no stress tool ran.
    pub stress: Option<StressCommit>,
    /// Lowest `mem.available`; `None` without a usable sample (H1-15: no data is not "plenty available").
    pub available_min_bytes: Option<u64>,
    /// Seconds with available memory below 10 % of RAM (physical pressure, advisor.md §6.2).
    pub physical_pressure_seconds: u64,
    /// Highest `mem.pagefile.usage` (0 to 1).
    pub pagefile_usage_peak: Option<f64>,
    /// When, how and by what commit was high (245, DEC-205, DEC-206).
    pub detail: CommitDetail,
}

/// D4's detail of the window's high-commit seconds (commit at 90 % of the limit or more, the seconds of
/// [`MemorySummary::commit_high_seconds`]: stress-tool seconds left out), and of its low-available seconds (245).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CommitDetail {
    /// The high seconds per UTC day, oldest first (DEC-205's recurrence).
    pub high_days: Vec<(Date, u64)>,
    /// The high seconds as episodes: seconds at most [`COMMIT_EPISODE_GAP_SECONDS`] apart are one episode.
    pub episodes: EpisodeStats,
    /// DEC-206: the images with the most private bytes in the high seconds whose process rows were read (the top 3
    /// of each second), each with the sum over those seconds of its share of the second's private bytes; and those
    /// seconds.
    pub holders: Vec<(String, f64)>,
    pub holder_seconds: u64,
    /// The workload labels (`label.workload`) of the high seconds, `None` for a second without one; empty when the
    /// label series was not read or holds none of them.
    pub labels: Vec<(Option<Workload>, u64)>,
    /// Item 575 (review 575-tests-1): the high seconds whose labels were left out, their UTC day's `label.workload`
    /// block being unknown. They count in the labels' shares ("labels not read" on the cause line), so that the labels
    /// of the other days are not shares of fewer seconds than the line describes.
    pub labels_not_read: u64,
    /// No label of the high seconds is known (I3): the label series did not read, or every day of high seconds was
    /// left out (item 575). The cause line has no labels, and D4 names the missing input.
    pub labels_unread: bool,
    /// Items 575 and 559 (BC-3494, BC-820): the UTC days, oldest first, whose high seconds' labels were left out (their
    /// `label.workload` block is unknown); empty after a read error of the labels, which the Inputs paragraph names.
    /// D4 states them in its own item, since the reply's cap of Inputs lines may cut the line that names them. BOUND:
    /// at most one per day of D4's window.
    pub labels_days_left_out: Vec<Date>,
    /// The stored COMMIT episodes of the window with their top lists: the cause when no process row was read.
    pub fallback: Vec<EpisodeSummary>,
    /// Times the commit limit rose while commit was high (Windows enlarging the page file), and the highest limit of
    /// the high seconds.
    pub limit_growths: u32,
    pub limit_high_max_bytes: u64,
    /// The longest run of consecutive high seconds with commit at [`FLAT_AT_LIMIT_RATIO`] of an unchanged limit or
    /// more: Windows did not, or could not, enlarge the page file.
    pub flat_at_limit_seconds: u64,
    /// The seconds with available memory below 10 % of the RAM, per UTC day and as episodes of consecutive seconds.
    pub low_available_days: Vec<(Date, u64)>,
    pub low_available: EpisodeStats,
}

/// High-commit seconds at most this many seconds apart are one episode (245).
pub const COMMIT_EPISODE_GAP_SECONDS: i64 = 15;
/// Commit at this share of an unchanged limit or more is "at the limit" (245).
pub const FLAT_AT_LIMIT_RATIO: f64 = 0.98;

/// The health protocol a disk's counters come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiskProtocol {
    Ata,
    Nvme,
}

/// The oldest kept and the latest value of a lifetime counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterSpan {
    pub first: u64,
    pub first_at: Timestamp,
    pub last: u64,
    pub last_at: Timestamp,
    /// 248 (DEC-205, AR-04): how many times the counter rose between two consecutive samples, one rise being one
    /// event and two a recurrence; D-06 (item 390): only the rises of the last [`super::rules::D6_RISE_DAYS`] days.
    pub rises: u32,
    /// When it last rose, over every kept reading (before that window too).
    pub last_rise_at: Option<Timestamp>,
}

/// 248 (DEC-205, AR-04): a day counts for an episode item (weak Wi-Fi, NVMe heat, hard-disk write slowdown) with at
/// least this many seconds of its episodes [P].
pub const EPISODE_DAY_SECONDS: u64 = 60;
/// 248: days with [`EPISODE_DAY_SECONDS`] an episode item needs for advice [P].
pub const EPISODE_RECURRENCE_DAYS: u32 = 3;
/// 248: one episode this long is sustained: advice from it alone [P].
pub const EPISODE_SUSTAINED_SECONDS: u64 = 600;

/// 248 (DEC-205, AR-02, AR-04): a set of episodes summed per UTC day of their start: their count, their days, the days
/// with [`EPISODE_DAY_SECONDS`] or more of them, the longest, and the first and last start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EpisodeDays {
    pub episodes: u32,
    pub days: u32,
    pub days_long: u32,
    pub longest: Option<(Timestamp, u64)>,
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
}

impl EpisodeDays {
    /// The days of episodes given as (start, end); an end before its start counts as 0 s (external input).
    pub fn of(spans: impl IntoIterator<Item = (Timestamp, Timestamp)>) -> EpisodeDays {
        EpisodeDays::of_seconds(spans.into_iter().map(|(start, end)| {
            (
                start,
                u64::try_from(end.micros_since(start).max(0) / 1_000_000).unwrap_or(0),
            )
        }))
    }

    /// The days of episodes given as (start, seconds that count): their length, or what was measured in them (item
    /// 454: an NVMe drive's thermal-management seconds in each of its episodes).
    pub fn of_seconds(items: impl IntoIterator<Item = (Timestamp, u64)>) -> EpisodeDays {
        let mut per_day: std::collections::BTreeMap<Date, u64> = std::collections::BTreeMap::new();
        let mut out = EpisodeDays::default();
        for (start, seconds) in items {
            out.episodes = out.episodes.saturating_add(1);
            let e = per_day.entry(Date::of(start)).or_default();
            *e = e.saturating_add(seconds);
            // Ties: the earliest, so that the order of the input does not change the text.
            if out
                .longest
                .is_none_or(|(t, s)| seconds > s || (seconds == s && start < t))
            {
                out.longest = Some((start, seconds));
            }
            out.first = Some(out.first.map_or(start, |f| f.min(start)));
            out.last = Some(out.last.map_or(start, |l| l.max(start)));
        }
        out.days = u32::try_from(per_day.len()).unwrap_or(u32::MAX);
        out.days_long = u32::try_from(
            per_day
                .values()
                .filter(|n| **n >= EPISODE_DAY_SECONDS)
                .count(),
        )
        .unwrap_or(u32::MAX);
        out
    }

    /// Whether the episodes recur: [`EPISODE_RECURRENCE_DAYS`] days with [`EPISODE_DAY_SECONDS`] each, or one episode
    /// of [`EPISODE_SUSTAINED_SECONDS`].
    pub fn recurs(&self) -> bool {
        self.days_long >= EPISODE_RECURRENCE_DAYS
            || self
                .longest
                .is_some_and(|(_, s)| s >= EPISODE_SUSTAINED_SECONDS)
    }

    /// "5 times on 2 days (2026-10-01 to 2026-10-02); on 1 of these days they added up to 60 s or more; longest 90 s
    /// on 2026-10-02 (advice needs 60 s or more on each of 3 days, or one episode of 10 min)". T5-32: the 60 s is the
    /// total of a day's episodes, and the requirement stands in brackets, so that it does not read as unmet inside a
    /// sentence that says the episodes recurred.
    pub fn text(&self) -> String {
        format!(
            "{} (advice needs {EPISODE_DAY_SECONDS} s or more on each of {EPISODE_RECURRENCE_DAYS} days, or one \
             episode of {} min)",
            self.measured_text(),
            EPISODE_SUSTAINED_SECONDS / 60
        )
    }

    /// [`EpisodeDays::text`] without the requirement in brackets: what was measured, for an item that is already
    /// advised (D7, item 383 T2-46), so that it does not repeat the threshold the episodes met.
    pub fn measured_text(&self) -> String {
        let range = match (self.first, self.last) {
            (Some(f), Some(l)) if Date::of(f) == Date::of(l) => format!(" ({})", Date::of(f)),
            (Some(f), Some(l)) => format!(" ({} to {})", Date::of(f), Date::of(l)),
            _ => String::new(),
        };
        let longest = self.longest.map_or(String::new(), |(t, s)| {
            // Item 374: a long episode as a duration ("26 min"), as on the cause's when line.
            format!(
                "; longest {} on {}",
                super::cause::span_text(s),
                Date::of(t)
            )
        });
        let long = match (self.days, self.days_long) {
            (1, 0) => format!("they added up to less than {EPISODE_DAY_SECONDS} s"),
            (1, _) => format!("they added up to {EPISODE_DAY_SECONDS} s or more"),
            (_, k) => {
                format!("on {k} of these days they added up to {EPISODE_DAY_SECONDS} s or more")
            }
        };
        format!(
            "{} {} on {} {}{range}; {long}{longest}",
            self.episodes,
            if self.episodes == 1 { "time" } else { "times" },
            self.days,
            if self.days == 1 { "day" } else { "days" },
        )
    }
}

/// One physical disk: its model (from the entity key `disk/<model>/<serial>`; the serial is never passed) and
/// its link-error counter (`disk.crc_errors`, ATA only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSummary {
    pub model: String,
    pub protocol: DiskProtocol,
    pub crc_errors: Option<CounterSpan>,
}

/// The kind of the interface that carried most traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkKind {
    WiFi,
    Ethernet,
    Other,
}

/// Network statistics over a window (`net.rx`, `net.tx`, `net.wifi.rssi`; classifier tags `wifi_degraded` and
/// `wan_bound`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetworkSummary {
    pub from: Timestamp,
    pub to: Timestamp,
    pub primary: LinkKind,
    /// Median RSSI of the Wi-Fi interface, dBm.
    pub wifi_rssi_median_dbm: Option<i32>,
    /// NET episodes tagged `wifi_degraded` and `wan_bound`; `None` while classifier episodes are not stored.
    pub wifi_degraded_episodes: Option<u32>,
    pub wan_bound_episodes: Option<u32>,
    /// 248 (DEC-205): the `wifi_degraded` episodes per day, and the window of the stored labels they come from.
    pub wifi_degraded_days: Option<EpisodeDays>,
    pub episodes_window: Option<(Timestamp, Timestamp)>,
}

/// The System-log events the stability watch counts (advisor.md §5): WHEA-Logger 18, 19 and 47, Kernel-Power 41 and
/// BugCheck 1001. D-09 (2026-11-22): WHEA-Logger event 17 is left out: it is a corrected hardware error whose
/// component is usually a PCI Express root port or endpoint, logged on some PCs before any memory change, while the
/// watch's step rolls the memory back (Perfy does not read it at all).
pub const WATCHED_EVENTS: [SystemEvent; 5] = [
    SystemEvent::FatalHardwareError,
    SystemEvent::CorrectedHardwareError,
    SystemEvent::CorrectedMemoryError,
    SystemEvent::UnexpectedRestart,
    SystemEvent::StopError,
];

/// The events of [`WATCHED_EVENTS`] as D2's steps name them, "WHEA-Logger events 18, 19 or 47, Kernel-Power 41 or
/// BugCheck 1001" (D-09: the steps name what the watch counts), by their source in Event Viewer.
pub fn watched_events_text() -> String {
    let or_list = |items: &[String]| match items {
        [init @ .., last] if !init.is_empty() => format!("{} or {last}", init.join(", ")),
        _ => items.concat(),
    };
    let mut sources: Vec<(&str, Vec<String>)> = Vec::new();
    for k in WATCHED_EVENTS {
        match sources.iter_mut().find(|(s, _)| *s == k.source()) {
            Some((_, ids)) => ids.push(k.event_id().to_string()),
            None => sources.push((k.source(), vec![k.event_id().to_string()])),
        }
    }
    let parts: Vec<String> = sources
        .iter()
        .map(|(source, ids)| {
            if ids.len() > 1 {
                format!("{source} events {}", or_list(ids))
            } else {
                format!("{source} {}", or_list(ids))
            }
        })
        .collect();
    or_list(&parts)
}

/// G-01 (item 409): the System-log events the collector stored (`perfy_store::system_event`), per UTC day and kind,
/// over the part of the window that its reader covered and the history still holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemLog {
    /// The time the read covers: events outside it are not known.
    pub from: Timestamp,
    pub to: Timestamp,
    /// At most one entry per day and kind, in any order.
    pub days: Vec<LogDay>,
}

/// The events of one kind on one UTC day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogDay {
    /// The day's midnight (UTC).
    pub day: Timestamp,
    pub kind: SystemEvent,
    /// Events of that kind that day (at least 1).
    pub count: u32,
    /// The store keeps no more of one kind a day (`perfy_store::system_event::MAX_PER_KIND_DAY`): `count` is a lower
    /// bound.
    pub capped: bool,
    /// The time created of the first and the last of them.
    pub first: Timestamp,
    pub last: Timestamp,
}

const LOG_DAY_US: i64 = 86_400_000_000;

impl LogDay {
    /// Whether the entry can be a reading: at least one event, the day a UTC midnight, the first event not after the
    /// last, both on that day, and one time when there is one event. Rules leave out an entry that is not.
    pub fn usable(&self) -> bool {
        let day = self.day.micros();
        let end = day.checked_add(LOG_DAY_US);
        self.count >= 1
            && day.rem_euclid(LOG_DAY_US) == 0
            && end.is_some_and(|end| {
                day <= self.first.micros() && self.first <= self.last && self.last.micros() < end
            })
            && (self.count > 1 || self.first == self.last)
    }
}

/// What [`SystemLog::tally`] counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Events in the span (a lower bound unless `exact`).
    pub count: u64,
    /// Whether `count` is exact: no day at the store's cap, none that only part of the span covers.
    pub exact: bool,
    /// The time of the latest event known to be in the span.
    pub last: Option<Timestamp>,
}

impl SystemLog {
    /// Whether the read window can be a reading (it does not run backwards).
    pub fn usable(&self) -> bool {
        self.from <= self.to
    }

    /// The usable entries of `kinds` with an event known in `[a, b)` and inside the read window, with the events of
    /// each that are in the span: (entry, lower bound, exact, latest time in the span). A day that the span cuts (the
    /// day of a change) counts its first or last event when that one is inside, as a lower bound. A day and kind
    /// given twice is not a reading (the store gives one entry each): neither entry counts, whatever their order.
    pub fn in_span<'a>(
        &'a self,
        kinds: &'a [SystemEvent],
        a: Timestamp,
        b: Timestamp,
    ) -> impl Iterator<Item = (&'a LogDay, u64, bool, Timestamp)> + 'a {
        let (a, b) = (
            a.max(self.from),
            b.min(self.to.checked_add_micros(1).unwrap_or(self.to)),
        );
        let usable = move |d: &&LogDay| d.usable() && kinds.contains(&d.kind);
        let repeated = move |d: &LogDay| {
            self.days
                .iter()
                .filter(|e| usable(e) && e.day == d.day && e.kind == d.kind)
                .nth(1)
                .is_some()
        };
        self.days
            .iter()
            .filter(usable)
            .filter(move |d| !repeated(d))
            .filter_map(move |d| {
                let inside = |t: Timestamp| a <= t && t < b;
                if inside(d.first) && inside(d.last) {
                    Some((d, u64::from(d.count), !d.capped, d.last))
                } else {
                    let known = [d.first, d.last]
                        .into_iter()
                        .filter(|t| inside(*t))
                        .collect::<Vec<_>>();
                    let lower = if d.count > 1 {
                        known.len()
                    } else {
                        known.len().min(1)
                    };
                    known
                        .last()
                        .map(|last| (d, u64::try_from(lower).unwrap_or(1), false, *last))
                }
            })
    }

    /// The events of `kinds` in `[a, b)` (see [`SystemLog::in_span`]); nothing when the read window is not usable.
    pub fn tally(&self, kinds: &[SystemEvent], a: Timestamp, b: Timestamp) -> Tally {
        if !self.usable() {
            return Tally::default();
        }
        let mut t = Tally {
            exact: true,
            ..Tally::default()
        };
        for (_, n, exact, last) in self.in_span(kinds, a, b) {
            t.count = t.count.saturating_add(n);
            t.exact &= exact;
            t.last = t.last.max(Some(last));
        }
        t
    }

    /// The log of `events` (time, kind) read over `[from, to]`, grouped per UTC day and kind as the store groups
    /// them (tests, and a reader that has single events).
    pub fn of_events(
        from: Timestamp,
        to: Timestamp,
        events: &[(Timestamp, SystemEvent)],
    ) -> SystemLog {
        let mut days: Vec<LogDay> = Vec::new();
        for (at, kind) in events {
            let day = Timestamp::from_micros(
                at.micros()
                    .div_euclid(LOG_DAY_US)
                    .saturating_mul(LOG_DAY_US),
            );
            match days.iter_mut().find(|d| d.day == day && d.kind == *kind) {
                Some(d) => {
                    d.count = d.count.saturating_add(1);
                    d.first = d.first.min(*at);
                    d.last = d.last.max(*at);
                }
                None => days.push(LogDay {
                    day,
                    kind: *kind,
                    count: 1,
                    capped: false,
                    first: *at,
                    last: *at,
                }),
            }
        }
        SystemLog { from, to, days }
    }
}

/// The SoC voltage over a window of stored seconds (series `cpu.voltage.soc` of the `rmsdk` source), usable
/// samples only (BC-591).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SocVoltageSummary {
    pub from: Timestamp,
    pub to: Timestamp,
    /// Seconds with a usable sample in the window.
    pub seconds: u64,
    /// Highest usable value, in volts.
    pub peak_volts: f64,
    /// When the highest usable value was read.
    pub peak_at: Timestamp,
    /// Highest usable value over the last [`SOC_RECENT_HOURS`] hours of the window; `None` without a usable
    /// sample there (the current state is then unknown).
    pub recent_peak_volts: Option<f64>,
    /// 250 (DEC-209): the separate minutes in which the reading stayed above the limit plus the sensor's resolution
    /// ([`SOC_SUSTAINED_ABOVE_MV`]) for [`SOC_SUSTAINED_SECONDS`] consecutive seconds (a minute counts for the run that
    /// started in it).
    pub sustained_minutes: u32,
}

/// Hours at the end of the window that tell whether a SoC voltage peak is still current (BC-590).
pub const SOC_RECENT_HOURS: i64 = 24;
/// 250 (DEC-209): a SoC voltage sample counts as above the 1.30 V limit only above the limit plus the series'
/// resolution of 1 mV, in millivolts.
pub const SOC_SUSTAINED_ABOVE_MV: f64 = 1301.0;
/// 250 (DEC-209): consecutive seconds above that make a sustained excess [P]: ten 1 s samples in a row, not one spike.
pub const SOC_SUSTAINED_SECONDS: u32 = 10;
/// 250 (DEC-209): separate minutes with a sustained excess before the Warning [P].
pub const SOC_SUSTAINED_MINUTES: u32 = 2;

/// One hour in microseconds: the unit in which [`SocFold`] keeps or leaves out the SoC voltage samples.
const SOC_HOUR_US: i64 = 3_600_000_000;

/// Folds the stored `cpu.voltage.soc` samples of a window into a [`SocVoltageSummary`], one UTC hour at a time
/// (SOC-SANE, DEC-181). An hour with an impossible reading (a sample flagged IMPLAUSIBLE, or a value outside the
/// metric's plausible range, which the samples stored before that range existed were not checked against) is left
/// out whole, its peaks included: a source that reads 0 V from a running CPU in an hour reads nothing that hour to
/// rely on (the Ryzen Master SDK while AMD Software blocked it, 2026-11-06: 0 V with 2.34 V and 1.52 V spikes). A
/// sample without a value (a failed read) tells nothing and is skipped.
#[derive(Debug, Clone)]
pub struct SocFold {
    recent_from: i64,
    range: Option<perfy_model::metrics::Plausible>,
    hour: Option<i64>,
    hour_impossible: bool,
    hour_summary: Option<SocVoltageSummary>,
    summary: Option<SocVoltageSummary>,
    hours_left_out: u64,
    /// 250: the current run of consecutive seconds above the limit: its start (µs), its last second (µs), its length
    /// and whether it already counted its minute.
    run: Option<(i64, i64, u32, bool)>,
    /// The minutes of the hour that held a sustained run, and the last one counted.
    hour_minutes: u32,
    last_minute: Option<i64>,
}

impl SocFold {
    /// A fold whose samples from `recent_from` on also count for the recent peak.
    pub fn new(recent_from: Timestamp) -> SocFold {
        SocFold {
            recent_from: recent_from.micros(),
            range: perfy_model::metrics::plausible_range("cpu.voltage.soc"),
            hour: None,
            hour_impossible: false,
            hour_summary: None,
            summary: None,
            hours_left_out: 0,
            run: None,
            hour_minutes: 0,
            last_minute: None,
        }
    }

    /// 250 (DEC-209): extends the run of seconds above the limit with the sample at `t` (µs) of `v` volts.
    fn track_run(&mut self, t: i64, v: f64) {
        const SECOND_US: i64 = 1_000_000;
        const MINUTE_US: i64 = 60_000_000;
        if (v * 1000.0).round() <= SOC_SUSTAINED_ABOVE_MV {
            self.run = None;
            return;
        }
        let run = match self.run {
            Some((start, last, len, counted)) if t.saturating_sub(last) == SECOND_US => {
                (start, t, len.saturating_add(1), counted)
            }
            _ => (t, t, 1, false),
        };
        let (start, last, len, mut counted) = run;
        if len >= SOC_SUSTAINED_SECONDS && !counted {
            counted = true;
            let minute = start.div_euclid(MINUTE_US);
            if self.last_minute != Some(minute) {
                self.last_minute = Some(minute);
                self.hour_minutes = self.hour_minutes.saturating_add(1);
            }
        }
        self.run = Some((start, last, len, counted));
    }

    /// One sample, as stored: its value and its usable value (none when flagged IMPLAUSIBLE). The samples of one
    /// series come in time order; several series may follow each other.
    pub fn push(&mut self, ts: Timestamp, value: Option<f64>, usable: Option<f64>) {
        let hour = ts.micros().div_euclid(SOC_HOUR_US);
        if self.hour != Some(hour) {
            self.close_hour();
            self.hour = Some(hour);
        }
        let Some(v) = value else {
            return;
        };
        let impossible = match usable {
            None => true,
            Some(u) => !u.is_finite() || self.range.is_some_and(|r| !r.contains(u)),
        };
        if impossible {
            self.hour_impossible = true;
            return;
        }
        let t = ts.micros();
        let recent = t >= self.recent_from;
        self.track_run(t, v);
        merge(
            &mut self.hour_summary,
            SocVoltageSummary {
                from: ts,
                to: ts,
                seconds: 1,
                peak_volts: v,
                peak_at: ts,
                recent_peak_volts: recent.then_some(v),
                sustained_minutes: 0,
            },
        );
    }

    /// The summary of the hours kept; `None` without a usable sample in any of them.
    pub fn finish(mut self) -> Option<SocVoltageSummary> {
        self.close_hour();
        self.summary
    }

    /// How many hours were left out for an impossible reading (so far).
    pub fn hours_left_out(&self) -> u64 {
        self.hours_left_out
    }

    fn close_hour(&mut self) {
        let hour = self.hour_summary.take();
        let minutes = std::mem::take(&mut self.hour_minutes);
        self.run = None;
        if std::mem::take(&mut self.hour_impossible) {
            self.hours_left_out = self.hours_left_out.saturating_add(1);
        } else if let Some(mut h) = hour {
            // DEC-181's sane-hour rule holds for the sustained minutes too: a left-out hour gives none.
            h.sustained_minutes = minutes;
            merge(&mut self.summary, h);
        }
    }
}

/// `into` with the samples of `more` added.
fn merge(into: &mut Option<SocVoltageSummary>, more: SocVoltageSummary) {
    let Some(s) = into else {
        *into = Some(more);
        return;
    };
    s.from = Timestamp::from_micros(s.from.micros().min(more.from.micros()));
    s.to = Timestamp::from_micros(s.to.micros().max(more.to.micros()));
    s.seconds = s.seconds.saturating_add(more.seconds);
    s.sustained_minutes = s.sustained_minutes.saturating_add(more.sustained_minutes);
    if more.peak_volts > s.peak_volts {
        s.peak_volts = more.peak_volts;
        s.peak_at = more.peak_at;
    }
    s.recent_peak_volts = match (s.recent_peak_volts, more.recent_peak_volts) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
}

/// One UTC day of one drive for the SSD fill rule (D11, SSD-FILL): how full it was and how fast its long writes ran.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveDay {
    /// The start of the UTC day.
    pub day: Timestamp,
    /// The highest used share of the drive's volumes that day (0 to 1); `None` when not recorded.
    pub fill: Option<f64>,
    /// The mean write rate, in B/s, of each minute of the day's long writes (`disk.write.bytes`: every second of
    /// the minute at [`LONG_WRITE_MIN_BPS`] or more, in a run of at least [`LONG_WRITE_RUN_MINUTES`] such minutes).
    pub long_write_rates: Vec<f64>,
}

/// D11: a minute is part of a long write when every second of it wrote at least this rate (B/s) [P].
pub const LONG_WRITE_MIN_BPS: f64 = 50e6;
/// D11: a long write lasts at least this many consecutive such minutes [P].
pub const LONG_WRITE_RUN_MINUTES: u32 = 2;
/// D11: the level a drive is at is the median of its `disk.fill` readings of this many minutes up to its newest
/// reading (item 375, review F06 of item 370: one odd reading, a volume briefly unmounted, does not decide) [P].
pub const FILL_LEVEL_MINUTES: u32 = 15;

/// D11: the level a drive is at (item 370; item 375): the median of its readings of the [`FILL_LEVEL_MINUTES`] up to
/// its newest reading of the 24 h before the evaluation time, and the minute of that newest reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatestFill {
    /// The start of the minute of the newest reading.
    pub at: Timestamp,
    /// The used share of the drive's volumes (0 to 1).
    pub fill: f64,
}

/// The write history of one physical disk with a `disk.write.bytes` series: its model (from the entity key
/// `disk/<model>/<serial>`; the serial is never passed) and its days, in any order. One per disk entity: two disks
/// of one model are two entries.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveWrites {
    pub model: String,
    pub days: Vec<DriveDay>,
    /// The level the drive is at ([`LatestFill`]), where a day's `fill` is its highest. `None` when no raw reading
    /// was recorded in the 24 h before the evaluation time; the rule then takes the newest day's highest, dated
    /// (item 370).
    pub latest_fill: Option<LatestFill>,
    /// Items 557 and 558 (BC-977, BC-3443): this drive's `disk.fill` and `disk.write.bytes` readings that could not be
    /// read (a stored row that does not decode, or a read of its history that failed), for D11. Carried by the drive
    /// rather than matched by model in [`Telemetry::not_read`] (review 557-correctness-2): two drives of one model
    /// are two entries, and the readings one of them could not read say nothing of the other.
    pub not_read: Vec<NotRead>,
}

/// Summary telemetry; `None` (or empty) where the store has no data or the source does not exist yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Telemetry {
    pub memory: Option<MemorySummary>,
    pub soc_voltage: Option<SocVoltageSummary>,
    pub disks: Vec<DiskSummary>,
    /// The drives with a stored write rate (D11); empty when none.
    pub drive_writes: Vec<DriveWrites>,
    pub network: Option<NetworkSummary>,
    /// G-01: the System-log events of the last `lookback::SYSTEM_LOG_DAYS` days per day and kind; `None`: the log was
    /// not read (no source, or nothing of the window covered); `Some` with no day: read, no event.
    pub system_log: Option<SystemLog>,
    /// What the stored labels say about the workloads that day-0 steps name (H1-22); `None`: no labels read.
    pub workload_use: Option<WorkloadUse>,
    /// D16 (item 410): the health readings of each drive; empty when none is stored.
    pub drive_health: Vec<super::health::DriveHealth>,
    /// D18 (item 410): the newest power mode, Energy saver and power source readings; `None` when not read.
    pub power_state: Option<super::power_settings::PowerState>,
    /// D19 (item 410): the link speed of each network adapter other than Wi-Fi; empty when none was recorded.
    pub wired_links: Vec<super::wired_link::WiredLink>,
    /// D17 (item 419): the free space of each disk with a recent `disk.free` reading; empty when none was recorded.
    pub drive_free: Vec<super::system_volume::DriveFree>,
    /// Item 530 (BC-977): the series of the inputs above, and of the CPU telemetry of D12 to D14
    /// ([`CpuTelemetry`]), whose stored readings did not all read in the window read ([`NotRead`]); empty when every
    /// one read.
    pub not_read: Vec<NotRead>,
}

/// Item 645 (BC-3881): the entity of the [`NotRead`] entries of D18's power state, which reads the newest readings of
/// `power.ac`, `power.saver` and `power.effective_mode` over the last hours of the store.
pub const POWER_STATE_ENTITY: &str = "sys";

/// Item 645 (BC-3881): the entity of the [`NotRead`] entry of D13's read of `power.ac` over its window (the last 7
/// days, the window [`AcPower`] counts). The entry of D18's newest reading ([`POWER_STATE_ENTITY`]) names the same
/// metric over a shorter window, and the collector appends it first: a rule that reads one of the two by its metric
/// alone gets the other's seconds.
pub const AC_WINDOW_ENTITY: &str = "window";

/// Item 530 (BC-977): a stored series of a day-0 input with readings that could not be read: a stored block of it in
/// the window read does not decode. The input leaves those readings out (of its peaks, sums and counts; a newest
/// reading they may hold is not passed), so it can show what the readings read show, never that something did not
/// happen: a rule that reads the series states no absence from it (no "below the limit", "has not risen" or "no
/// warning" for its entity) and names it as a missing input. The collector passes an entry only for a series whose
/// unread readings can change what the rule reads from it (a newest reading only when a reading after the newest one
/// read did not read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRead {
    /// The series' metric (`mem.commit`).
    pub metric: String,
    /// The series' entity as the inputs name it: the model of a disk (never its serial), `mem`, `sys` or `cpu/pkg0`;
    /// for a network interface, which the inputs do not name, empty, or `#` and the series' catalogue number where
    /// each interface is an entry of its own (`net.link.rx`, one per adapter for D19). Item 645 (BC-3881): two
    /// reads of one series, over windows of their own, are two entries told apart by this name, never by their order
    /// ([`POWER_STATE_ENTITY`] and [`AC_WINDOW_ENTITY`] for `power.ac`). As the inputs carry it, not
    /// sanitised (review 530-correctness-4): a rule compares it with the model of its own input (`DiskSummary::model`,
    /// `DriveHealth::model`), and the texts are sanitised where they are written, as the rules' other texts.
    pub entity: String,
    /// The seconds of the window whose readings did not read (the union of the blocks' spans within it); 0 for a read
    /// that failed whole (D19's links on a read error of their optional read).
    pub seconds: u64,
    /// The first such block and why: "mem.commit: the block of 2026-10-04T08:00:00Z does not decode (...)", or the read
    /// error.
    pub cause: String,
    /// Review 530-correctness-3: the readings not read are the oldest kept ones of the series, before its first reading
    /// read and before the window the rule judges, with readings read between them and that window: they change
    /// nothing the rule counts over its window, only which reading is the oldest kept. Only D6 reads such an entry
    /// (a link error count over every kept reading); [`Telemetry::not_read_of`] leaves it out.
    pub oldest: bool,
}

impl NotRead {
    /// Item 558 (BC-3443): the entry of an optional read that failed whole (`cause` is the read's error): `metric` is
    /// not known for any entity, never absent from the store. `entity` is empty for a read that names none, or a
    /// disk's model for a read that failed for that drive only.
    pub fn read_error(metric: &str, entity: &str, cause: &str) -> NotRead {
        NotRead {
            metric: metric.to_owned(),
            entity: entity.to_owned(),
            seconds: 0,
            cause: cause.to_owned(),
            oldest: false,
        }
    }

    /// Whether the read failed whole ([`NotRead::read_error`], 0 seconds) rather than lost the blocks of a stored
    /// series that do not decode: a text says "the read failed", not "the stored data is damaged".
    pub fn is_read_error(&self) -> bool {
        self.seconds == 0 && !self.oldest
    }

    /// The reason a text gives in brackets for the readings not read: the failed read, or the stored data that does not
    /// decode.
    pub fn why_unread(&self) -> &'static str {
        if self.is_read_error() {
            "the read of the stored data failed"
        } else {
            "the stored data is damaged"
        }
    }

    /// Whether the entry holds for every entity of its metric: a read that failed whole for a series that has no
    /// entity of its own to name (the whole read of D16's drives, D17's disks, D12's graphics).
    pub fn is_read_error_of_all(&self) -> bool {
        self.is_read_error() && self.entity.is_empty()
    }

    /// The missing input a rule names for it: "telemetry mem.commit: 4.0 h of readings could not be read (mem.commit:
    /// the block of ... does not decode (...))"; with a disk's model, "telemetry disk.crc_errors of <model>: ...".
    pub fn missing(&self) -> String {
        // A disk is named by its model; the other entities are those of the metric's one device.
        let of = if self.metric.starts_with("disk.") && !self.entity.is_empty() {
            format!(" of {}", self.entity)
        } else {
            String::new()
        };
        // A read that failed whole (an optional read's error): no time to name.
        if self.seconds == 0 {
            return format!(
                "telemetry {}{of}: could not be read ({})",
                self.metric, self.cause
            );
        }
        format!(
            "telemetry {}{of}: {} of readings could not be read ({})",
            self.metric,
            super::words::duration(self.seconds),
            self.cause
        )
    }
}

impl Telemetry {
    /// Item 530: the first entry of [`Telemetry::not_read`] of one of `metrics`, of the entity `entity` when given,
    /// whose readings not read may change what a rule reads over its window (not an [`NotRead::oldest`] one).
    pub fn not_read_of(&self, metrics: &[&str], entity: Option<&str>) -> Option<&NotRead> {
        self.not_read.iter().find(|n| {
            !n.oldest
                && metrics.contains(&n.metric.as_str())
                && entity.is_none_or(|e| n.entity == e)
        })
    }

    /// Review 530-correctness-3: the [`NotRead::oldest`] entry of `metric` of `entity`: the oldest kept readings of
    /// the series did not read.
    pub fn oldest_not_read_of(&self, metric: &str, entity: &str) -> Option<&NotRead> {
        self.not_read
            .iter()
            .find(|n| n.oldest && n.metric == metric && n.entity == entity)
    }
}

/// Labelled seconds of the telemetry window that tell whether a day-0 step applies (H1-07, H1-22): D4 names WSL and
/// local language models only for a user who runs them, and never advises a lower WSL cap while the VM is at its cap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkloadUse {
    /// Seconds labelled with the AI workload (an inference runtime ran).
    pub ai_seconds: u64,
    /// Seconds labelled with the VM workload (`vmmem`: the WSL2 or another Hyper-V virtual machine).
    pub vm_seconds: u64,
    /// Seconds tagged `vm_at_cap` (the VM's working set at its memory cap).
    pub vm_at_cap_seconds: u64,
    /// 249 (AR-06): seconds labelled with the GAME workload; D13 advises a power setting for games only when games ran.
    pub game_seconds: u64,
    /// 367: the UTC days of the window that hold labelled seconds, so that a text names the span the labels cover
    /// (a store one day old does not say "the last 30 days").
    pub labelled_days: u32,
    /// 432 (BC-3236): the labelled active seconds of the window, every workload together: the time the labels observed,
    /// which a verdict that no event happened ("the link was never weak") must name instead of the window it read.
    pub labelled_seconds: u64,
}

/// The integrated GPU's 3D use over the telemetry window (D12, cpu-support.md §7.2): the `gpu.util.3d` samples of
/// the adapter whose `gpu.<i>.kind` is `integrated`, taken while the machine was in use (not idle).
#[derive(Debug, Clone, PartialEq)]
pub struct IgpuUse {
    /// The adapter's inventory index (`gpu.<i>`), as written.
    pub gpu: String,
    pub from: Timestamp,
    pub to: Timestamp,
    /// Seconds of the window with a sample of the adapter while the machine was in use.
    pub active_seconds: u64,
    /// The mean of those samples (0 to 1).
    pub mean_3d: f64,
    /// 249 (AR-09): the mean of the adapter's video codec and compute engines over the same seconds (0 to 1); `None`
    /// when the series was not read (a collector without it, or no sample in those seconds).
    pub mean_video: Option<f64>,
    pub mean_compute: Option<f64>,
    /// 249: UTC days on which any of the 3D, video codec and compute engines was at [`IGPU_BUSY_SHARE`] or more for
    /// [`IGPU_BUSY_DAY_SECONDS`] of the in-use seconds: recurring use keeps the integrated graphics.
    pub busy_days: u32,
}

/// D12 (249): an engine at this share or more counts as busy in a second [P].
pub const IGPU_BUSY_SHARE: f64 = 0.05;
/// D12 (249): a day counts as a day of use with this many busy seconds [P].
pub const IGPU_BUSY_DAY_SECONDS: u64 = 60;
/// D12 (249): days of use from which the integrated graphics count as used [P].
pub const IGPU_BUSY_DAYS: u32 = 2;

impl IgpuUse {
    /// Whether the summary can be a reading: a share from 0 to 1 over a window that does not run backwards.
    pub fn usable(&self) -> bool {
        let share = |v: f64| v.is_finite() && (0.0..=1.0).contains(&v);
        share(self.mean_3d)
            && self.mean_video.is_none_or(share)
            && self.mean_compute.is_none_or(share)
            && self.from <= self.to
    }

    /// 249: whether the adapter's use recurs or reaches [`super::cpu_rules::IGPU_UNUSED_SHARE`] on any engine read.
    pub fn used(&self) -> bool {
        let unused = super::cpu_rules::IGPU_UNUSED_SHARE;
        self.mean_3d >= unused
            || self.mean_video.is_some_and(|v| v >= unused)
            || self.mean_compute.is_some_and(|v| v >= unused)
            || self.busy_days >= IGPU_BUSY_DAYS
    }

    /// The window in whole days, rounded up (at least 1).
    pub fn days(&self) -> usize {
        let span = self.to.micros().saturating_sub(self.from.micros()).max(0);
        let days = u64::try_from(span)
            .unwrap_or(0)
            .div_ceil(86_400_000_000)
            .max(1);
        usize::try_from(days).unwrap_or(usize::MAX)
    }
}

/// Intel power limits read through the broker (D14, cpu-support.md §4.3): the latest `cpu.pl1.limit`,
/// `cpu.pl2.limit` and `cpu.pl1.time` of the window and the seconds with a `cpu.throttle` sample (the broker read
/// the processor's package registers). A limit is absent when it was not read or when the processor reports it
/// disabled; the two cannot be told apart, so an absent limit is never read as "no limit".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerLimitSummary {
    pub from: Timestamp,
    pub to: Timestamp,
    pub throttle_seconds: u64,
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
    pub tau_s: Option<f64>,
}

impl PowerLimitSummary {
    /// Whether the broker recorded anything in the window.
    pub fn has_data(&self) -> bool {
        self.throttle_seconds > 0 || self.pl1_w.is_some() || self.pl2_w.is_some()
    }
}

/// The CPU-family telemetry of the day-0 rules D12 and D14 (CS-C3), passed with [`super::evaluate_with`] (the
/// collector reads it from the store, `perfy-collector` `advice_cpu`); empty: not recorded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuTelemetry {
    pub igpu_use: Vec<IgpuUse>,
    pub power_limits: Option<PowerLimitSummary>,
    /// 249 (AR-06): D13's power source over the window (`power.ac`, written only while a system battery is present);
    /// `None`: not recorded.
    pub ac: Option<AcPower>,
}

/// The seconds of the window on AC power and on battery (`power.ac` samples of 1 and 0).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AcPower {
    pub on_ac_seconds: u64,
    pub on_battery_seconds: u64,
}

/// 432 (BC-3236): recorded seconds of the power source before "most of the time" is said of the battery [P]. Under
/// an hour, a PC on battery for a few minutes after being unplugged is not a pattern of use.
pub const AC_RECORDED_MIN_SECONDS: u64 = 3600;

impl AcPower {
    /// Whether most of the recorded seconds were on battery, over at least [`AC_RECORDED_MIN_SECONDS`].
    pub fn mostly_on_battery(&self) -> bool {
        self.on_battery_seconds > self.on_ac_seconds
            && self.on_battery_seconds.saturating_add(self.on_ac_seconds) >= AC_RECORDED_MIN_SECONDS
    }
}

/// Everything one evaluation reads.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub now: Timestamp,
    pub inventory: Option<&'a Snapshot>,
    pub changes: &'a [ChangeEvent],
    pub telemetry: &'a Telemetry,
    pub facts: &'a PlatformFacts,
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3_600_000_000;

    /// `second` seconds into hour `hour` of a fixed day (hours start on the hour).
    fn at(hour: i64, second: i64) -> Timestamp {
        let day = 1_790_000_000_000_000 - 1_790_000_000_000_000 % H;
        Timestamp::from_micros(
            day.saturating_add(hour.saturating_mul(H))
                .saturating_add(second.saturating_mul(1_000_000)),
        )
    }

    /// T5-32: the 60 s are the total of a day's episodes, said of the days that reached it, and the requirement stands
    /// in brackets; a single day says whether its episodes reached it.
    #[test]
    fn episode_days_say_what_the_60_s_count_and_what_advice_needs() {
        let day = 86_400_000_000;
        let span = |d: i64, s: i64| (at(d * 24, 0), at(d * 24, s));
        let text = EpisodeDays::of([span(0, 40), span(0, 30), span(1, 20)]).text();
        let first = Date::of(at(0, 0));
        let second = Date::of(Timestamp::from_micros(at(0, 0).micros() + day));
        assert_eq!(
            text,
            format!(
                "3 times on 2 days ({first} to {second}); on 1 of these days they added up to 60 s or more; longest \
                 40 s on {first} (advice needs 60 s or more on each of 3 days, or one episode of 10 min)"
            )
        );
        let one = EpisodeDays::of([span(0, 20)]).text();
        assert!(
            one.starts_with(&format!(
                "1 time on 1 day ({first}); they added up to less than 60 s; longest 20 s"
            )),
            "{one}"
        );
    }

    /// A clean sample: stored value and usable value are the same.
    fn clean(fold: &mut SocFold, hour: i64, second: i64, v: f64) {
        fold.push(at(hour, second), Some(v), Some(v));
    }

    /// SOC-SANE (DEC-181): the 2026-11-06 pattern. An hour of 0 V readings with a 2.34 V spike is left out whole;
    /// the clean hours keep their peak.
    #[test]
    fn an_hour_with_an_impossible_reading_is_left_out_with_its_peaks() {
        let mut fold = SocFold::new(at(0, 0));
        clean(&mut fold, 0, 1, 1.10);
        clean(&mut fold, 0, 2, 1.20);
        fold.push(at(1, 1), Some(0.0), Some(0.0));
        fold.push(at(1, 9), Some(2.344), Some(2.344));
        fold.push(at(1, 23), Some(1.523), Some(1.523));
        clean(&mut fold, 2, 1, 1.15);
        assert_eq!(fold.hours_left_out(), 1);
        let s = fold.finish().expect("the clean hours");
        assert_eq!(
            (s.peak_volts, s.seconds, s.recent_peak_volts),
            (1.20, 3, Some(1.20))
        );
    }

    /// Only the spike outside the range: the hour still goes, and the 1.52 V in it with it.
    #[test]
    fn a_spike_above_the_range_takes_its_whole_hour_with_it() {
        let mut fold = SocFold::new(at(0, 0));
        fold.push(at(0, 9), Some(2.344), Some(2.344));
        fold.push(at(0, 23), Some(1.523), Some(1.523));
        clean(&mut fold, 1, 1, 1.05);
        let s = fold.finish().expect("the clean hour");
        assert_eq!(s.peak_volts, 1.05);
    }

    /// A sample flagged IMPLAUSIBLE when stored (no usable value) also leaves its hour out.
    #[test]
    fn a_sample_flagged_implausible_leaves_its_hour_out() {
        let mut fold = SocFold::new(at(0, 0));
        clean(&mut fold, 0, 1, 1.40);
        fold.push(at(0, 2), Some(2.5), None);
        assert_eq!(fold.finish(), None);
    }

    /// A failed read (no value) tells nothing: the hour stays.
    #[test]
    fn a_failed_read_keeps_its_hour() {
        let mut fold = SocFold::new(at(0, 0));
        fold.push(at(0, 1), None, None);
        clean(&mut fold, 0, 2, 1.25);
        let s = fold.finish().expect("the hour");
        assert_eq!((s.peak_volts, s.seconds), (1.25, 1));
    }

    /// A clean window: the peak, its time, the window's bounds and the recent peak.
    #[test]
    fn a_clean_window_keeps_its_peak_and_its_recent_peak() {
        let mut fold = SocFold::new(at(5, 0));
        clean(&mut fold, 0, 1, 1.32);
        clean(&mut fold, 3, 1, 1.10);
        clean(&mut fold, 6, 1, 1.18);
        let s = fold.finish().expect("a summary");
        assert_eq!((s.peak_volts, s.peak_at), (1.32, at(0, 1)));
        assert_eq!((s.from, s.to, s.seconds), (at(0, 1), at(6, 1), 3));
        assert_eq!(s.recent_peak_volts, Some(1.18));
    }

    /// The sensor reads in steps, so a peak recurs: the time is the first reading of it.
    #[test]
    fn a_recurring_peak_keeps_its_first_time() {
        let mut fold = SocFold::new(at(5, 0));
        clean(&mut fold, 0, 1, 1.32);
        clean(&mut fold, 3, 1, 1.32);
        let s = fold.finish().expect("a summary");
        assert_eq!((s.peak_volts, s.peak_at), (1.32, at(0, 1)));
    }

    /// 250 (DEC-209): a single sample above 1.30 V and a run shorter than 10 s make no sustained minute; two runs of
    /// 10 s in two minutes make two; a run inside a left-out hour makes none.
    #[test]
    fn a_sustained_excess_needs_ten_seconds_in_two_minutes() {
        let mut fold = SocFold::new(at(0, 0));
        clean(&mut fold, 0, 1, 1.35);
        for s in 100..109 {
            clean(&mut fold, 0, s, 1.32);
        }
        let s = fold.finish().expect("a summary");
        assert_eq!(s.sustained_minutes, 0, "a spike and 9 s");
        let mut fold = SocFold::new(at(0, 0));
        for s in 0..12 {
            clean(&mut fold, 0, s, 1.33);
        }
        for s in 300..310 {
            clean(&mut fold, 0, s, 1.33);
        }
        // At the limit plus the resolution: not above.
        for s in 600..620 {
            clean(&mut fold, 0, s, 1.301);
        }
        for s in 0..15 {
            clean(&mut fold, 1, s, 1.40);
        }
        fold.push(at(1, 30), Some(0.0), Some(0.0));
        let s = fold.finish().expect("a summary");
        assert_eq!(s.sustained_minutes, 2);
    }

    /// Nothing usable: no summary.
    #[test]
    fn no_sample_gives_no_summary() {
        assert_eq!(SocFold::new(at(0, 0)).finish(), None);
    }

    /// The catalogue's SoC voltage range takes healthy readings and refuses 0 V, 0.05 V and the 2.34 V spike.
    #[test]
    fn the_soc_range_takes_healthy_readings_only() {
        let r = perfy_model::metrics::plausible_range("cpu.voltage.soc").expect("a range");
        assert!(r.contains(0.8) && r.contains(1.2) && r.contains(1.4));
        assert!(!r.contains(0.0) && !r.contains(0.051) && !r.contains(2.344));
    }
}
