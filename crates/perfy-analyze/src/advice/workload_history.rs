//! History on the telemetry items (ADV-H, ui.md 3.7): the data and period each item rests on, the share trend over
//! the stored days, and the peak dedicated VRAM (the graphics card's by the GAME sessions' game, the AI process's
//! own for the AI sessions). Pure functions over what the collector read; the store is not touched here.
//!
//! - Data period (every item): the workload's hours, its sessions and the days they ran on, with the first and last
//!   day (LE-27: the days and the range are the sessions', the labelled days only without a stored session).
//! - Trend (items whose condition is a share of the workload's seconds): the condition's share over the first half
//!   and over the second half of the workload's days with data, with their dates; rising or falling from
//!   [`TREND_STEP`] points, else steady. Nothing is said below [`TREND_MIN_DAYS`] days or [`TREND_MIN_HALF_SECONDS`]
//!   seconds in a half: a trend needs data on both sides.
//! - Headroom trend (`GAME.display`, D25, DEC-135): the median of the per-day median headroom H over the CAPPED
//!   seconds, over the first and the second half of the days with a value, with the same day, seconds and step
//!   thresholds as the share trend.
//! - VRAM peaks (`GAME.vram`, `AI.vram`): for GAME, the highest dedicated VRAM of the discrete GPU during the
//!   sessions whose game (`SessionSummary::game_image`, GAME-TARGET 274: the stored game,
//!   not the image with the largest CPU share) was a given image; this line reads the
//!   adapter, every program's memory on it, and says so (LE-08: it read as that program's own). For AI, the
//!   collector files each session under its inference process (the `gpu.proc.*` holder that counts for AI) with
//!   that process's own highest local memory (LE-08), and the line says it is the process's own memory. The
//!   per-process series size the purchases (`WorkloadTelemetry::game_vram` and `ai_placement`), and Perfy stores no
//!   model name: the image stands for a game or an inference runtime.

use super::date::Date;
use super::workload_rules::{
    DayAggregate, HeadroomDay, Media, ResourceRef, RuleKey, SessionSummary, TelemetryItem,
};
use super::{Evidence, Source, plural, words};
use crate::label::{State, Tag};
use crate::score::ResourceKind;
use crate::workload::Workload;
use perfy_model::sanitize;
use std::collections::BTreeSet;

/// The series name of the data period evidence (its source reads `telemetry data period`).
pub const DATA_PERIOD: &str = "data period";
/// Days with data needed before a trend is told.
pub const TREND_MIN_DAYS: usize = 4;
/// Seconds of the workload needed in each half of the days for a trend [P].
pub const TREND_MIN_HALF_SECONDS: u64 = 3600;
/// Change of share, in points of the workload's seconds, from which a trend is rising or falling [P].
pub const TREND_STEP: f64 = 0.10;
/// Images listed in a VRAM peak line.
pub const VRAM_IMAGES_SHOWN: usize = 5;
/// Longest image name shown, bytes.
const IMAGE_MAX: usize = 64;

const GIB: f64 = (1u64 << 30) as f64;

/// The highest dedicated VRAM over the sessions of one workload filed under `image`: for AI, the sessions' AI process
/// and its own local memory (the collector's AI placement read, LE-08); for the other workloads, the sessions' main
/// process and the discrete GPU's memory, with every program's.
#[derive(Debug, Clone, PartialEq)]
pub struct VramPeak {
    pub workload: Workload,
    pub image: String,
    pub peak_bytes: u64,
    pub sessions: u32,
}

/// What the collector read besides the label summaries, for the history lines.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredHistory {
    pub vram_peaks: Vec<VramPeak>,
    /// Where the GAME sessions ran on a part with one V-Cache CCD (X3D-PLACEMENT); `None` without a V-Cache CCD in
    /// the inventory (a non-X3D or symmetric part, no L3 facts) or without parked flags.
    pub x3d: Option<X3dPlacement>,
    /// Whether Windows listed each misplaced game as a game (X3D-PLACEMENT, M2): one entry per game of the GAME
    /// sessions with `x3d_misplaced` seconds; `None` without the `session.game_listed` series.
    pub game_listed: Option<Vec<GameListedSeconds>>,
}

/// Whether Windows listed one game as a game (X3D-PLACEMENT): over the seconds of its GAME sessions in which it
/// was the foreground process, the seconds of the stored `session.game_listed` series at 1 (listed) and at 0 (not
/// listed); seconds without a value (unknown) or with another window in the foreground are not counted (M2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GameListedSeconds {
    /// The game of its sessions (image name, `SessionSummary::game_image`).
    pub image: String,
    pub listed: u64,
    pub not_listed: u64,
}

/// What the advice concludes from [`GameListedSeconds`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    Yes,
    No,
    Unknown,
}

/// The verdict over the misplaced games: `No` when Windows does not list one of them, else `Unknown` when one of
/// them has no counted second or none is known, else `Yes`.
pub fn listed_verdict(games: &[GameListedSeconds]) -> Listed {
    let verdicts: Vec<Listed> = games.iter().map(GameListedSeconds::verdict).collect();
    if verdicts.contains(&Listed::No) {
        Listed::No
    } else if verdicts.is_empty() || verdicts.contains(&Listed::Unknown) {
        Listed::Unknown
    } else {
        Listed::Yes
    }
}

impl GameListedSeconds {
    /// `No` when the not-listed seconds are at least the listed ones (and some exist), `Yes` when the listed ones
    /// are more, `Unknown` without either.
    pub fn verdict(&self) -> Listed {
        match (self.listed, self.not_listed) {
            (0, 0) => Listed::Unknown,
            (l, n) if n >= l => Listed::No,
            _ => Listed::Yes,
        }
    }
}

/// The parked flags of the CCD without V-Cache over the GAME sessions (X3D-PLACEMENT): the AMD V-Cache driver parks
/// that CCD while it recognises a game, which keeps the game's threads on the V-Cache CCD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X3dPlacement {
    /// The CCD without V-Cache as the advice names it (`CCD1`).
    pub other_ccd: String,
    /// GAME seconds with a parked flag for every logical processor of that CCD.
    pub seconds: u64,
    /// Of those, the seconds with each of its logical processors parked.
    pub parked_seconds: u64,
}

impl X3dPlacement {
    /// The parked share of the measured GAME seconds; `None` without such seconds.
    pub fn parked_share(&self) -> Option<f64> {
        (self.seconds > 0)
            .then(|| self.parked_seconds.min(self.seconds) as f64 / self.seconds as f64)
    }
}

/// The condition of a rule, as a share of the workload's seconds.
#[derive(Debug, Clone, Copy)]
enum Cond {
    State(State),
    Tag(Tag),
    On(ResourceKind),
    Dominant(ResourceKind),
    DominantHdd,
    /// AI.membw (T4-50): the larger of MEM_BW ON and the `offload` tag, per day, as the rule counts its share and its
    /// days.
    MemBwOrOffload,
}

/// The condition each rule fires on, with its name; `None` for a rule that is not a plain share of the workload's
/// seconds.
fn condition(rule: RuleKey) -> Option<(Cond, &'static str)> {
    Some(match rule {
        RuleKey::GameDisplay => (Cond::State(State::Capped), "capped frame rate"),
        RuleKey::GameVsync => (Cond::Tag(Tag::VsyncQuantised), "frames held to the refresh"),
        RuleKey::GameVram => (Cond::On(ResourceKind::Vram), "graphics memory full"),
        RuleKey::GameGpu | RuleKey::VrGpu => (Cond::Dominant(ResourceKind::Gpu), "GPU limit"),
        RuleKey::GameCpu1t | RuleKey::BuildLink => {
            (Cond::Dominant(ResourceKind::Cpu1T), "one-thread limit")
        }
        RuleKey::GameDisk => (Cond::DominantHdd, "hard disk limit"),
        RuleKey::VrEncoder => (Cond::Tag(Tag::EncoderBound), "video encoder limit"),
        RuleKey::BuildCpu => (Cond::Dominant(ResourceKind::CpuAll), "all-core limit"),
        // T4-09: the tag adds up every virtual machine's memory, WSL's or not.
        RuleKey::BuildVmCap => (
            Cond::Tag(Tag::VmAtCap),
            "virtual machines at half of the RAM",
        ),
        // T4-50: the item's own condition and name.
        RuleKey::AiMemBw => (Cond::MemBwOrOffload, "part of the model in system memory"),
        RuleKey::AiVram => (Cond::On(ResourceKind::Vram), "graphics memory full"),
        RuleKey::GameEcores => (Cond::Tag(Tag::EcoreMisplaced), "game on the E-cores"),
        // 247 (AR-05): GAME.gpupower and VR.gpupower are information; a "rising" trend note would read as a warning.
        RuleKey::RenderCpu => (Cond::Dominant(ResourceKind::CpuAll), "all-core limit"),
        RuleKey::RenderGpu => (Cond::Dominant(ResourceKind::Gpu), "GPU limit"),
        RuleKey::RenderVram => (Cond::On(ResourceKind::Vram), "graphics memory full"),
        _ => return None,
    })
}

fn is_hdd(r: &ResourceRef) -> bool {
    r.kind == ResourceKind::Disk && r.media == Some(Media::Hdd)
}

/// Seconds of the day's workload on which `cond` held.
fn cond_seconds(d: &DayAggregate, cond: Cond) -> u64 {
    let sum = |it: &mut dyn Iterator<Item = u64>| it.fold(0u64, u64::saturating_add);
    match cond {
        Cond::State(s) => sum(&mut d.states.iter().filter(|(k, _)| *k == s).map(|(_, n)| *n)),
        Cond::Tag(t) => sum(&mut d.tags.iter().filter(|(k, _)| *k == t).map(|(_, n)| *n)),
        // The busiest resource of the kind, as the rules count it: two GPUs' VRAM ON in one second count once
        // (N3A-F01, BC-1600).
        Cond::On(k) => {
            d.on.iter()
                .filter(|(r, _)| r.kind == k)
                .map(|(_, n)| *n)
                .max()
                .unwrap_or(0)
        }
        Cond::Dominant(k) => sum(&mut d
            .dominant
            .iter()
            .filter(|(r, _)| r.kind == k)
            .map(|(_, n)| *n)),
        Cond::DominantHdd => sum(&mut d
            .dominant
            .iter()
            .filter(|(r, _)| is_hdd(r))
            .map(|(_, n)| *n)),
        Cond::MemBwOrOffload => cond_seconds(d, Cond::On(ResourceKind::MemBw))
            .max(cond_seconds(d, Cond::Tag(Tag::Offload))),
    }
}

/// T4-50 (BC-3119): a share as every item text writes it (advisor.md §12.7 rule a: one decimal below 10 %).
fn pct(x: f64) -> String {
    words::pct(x)
}

/// The days of `w` with seconds, oldest first (one row per day: the aggregate of the day's rows).
fn days_with_data(days: &[DayAggregate], w: Workload) -> Vec<(Date, u64, Vec<&DayAggregate>)> {
    let set: BTreeSet<Date> = days
        .iter()
        .filter(|d| d.workload == w && d.seconds > 0)
        .map(|d| d.day)
        .collect();
    set.into_iter()
        .map(|day| {
            let rows: Vec<&DayAggregate> = days
                .iter()
                .filter(|d| d.workload == w && d.day == day)
                .collect();
            let seconds = rows.iter().fold(0u64, |s, d| s.saturating_add(d.seconds));
            (day, seconds, rows)
        })
        .collect()
}

/// Days one session is counted on at most [P]: a session whose times are absurd (years apart) does not make the
/// period's loop long.
const SESSION_DAYS_MAX: i64 = 31;

/// The UTC days the sessions ran on: each session's days from its start to its end (the end excluded, so a session
/// that ends at midnight does not count the next day).
pub fn session_days(sessions: &[&SessionSummary]) -> BTreeSet<Date> {
    let mut out = BTreeSet::new();
    for s in sessions {
        let last = Date::of(
            s.end
                .checked_add_micros(-1)
                .filter(|e| *e >= s.start)
                .unwrap_or(s.start),
        );
        let mut d = Date::of(s.start);
        for _ in 0..SESSION_DAYS_MAX {
            out.insert(d);
            if d >= last {
                break;
            }
            d = d.add_days(1);
        }
    }
    out
}

/// "2026-09-27 to 2026-10-04"; one day is named once ("2026-10-16", LE-27).
fn range_text(first: Date, last: Date) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first} to {last}")
    }
}

/// "16 h of gaming in 4 sessions on 4 days, 2026-09-27 to 2026-10-04", "47 min of local AI use in 14 sessions on 1
/// day, 2026-10-16"; `None` without data. The days and their range are those of the workload's sessions (LE-27,
/// BC-2641: the days with any labelled second counted stray seconds of days without a session, "14 sessions on 8
/// days, 2026-10-06 to 2026-10-31" for 14 sessions of one day); without a stored session, the labelled days.
pub fn data_period(
    days: &[DayAggregate],
    w: Workload,
    sessions: &[&SessionSummary],
    seconds: u64,
) -> Option<Evidence> {
    let dates: BTreeSet<Date> = if sessions.is_empty() {
        days_with_data(days, w)
            .into_iter()
            .map(|(d, _, _)| d)
            .collect()
    } else {
        session_days(sessions)
    };
    let range = range_text(*dates.first()?, *dates.last()?);
    // T5-18 (item 387): the sessions in the workload's unit, "in 4 builds" for Compiling, as the page's Details name them.
    Some(Evidence::telemetry(
        DATA_PERIOD,
        format!(
            "{} of {} in {} on {}, {range}",
            words::duration(seconds),
            words::activity(w),
            words::sessions(w, sessions.len()),
            plural(dates.len(), "day", "days"),
        ),
    ))
}

/// The share trend of the rule's condition over the stored days of `w`, as one sentence; `None` when the rule has
/// no plain condition or the data is too thin on either side.
pub fn trend(days: &[DayAggregate], w: Workload, rule: RuleKey) -> Option<String> {
    let (cond, name) = condition(rule)?;
    let rows = days_with_data(days, w);
    if rows.len() < TREND_MIN_DAYS {
        return None;
    }
    // T3-16 (item 387, BC-3100): the VRAM share is named as the item's summary names it: "full" only with
    // `vram_full` seconds in the days read, "under pressure" otherwise.
    let full = rows.iter().any(|(_, _, rs)| {
        rs.iter()
            .any(|d| cond_seconds(d, Cond::Tag(Tag::VramFull)) > 0)
    });
    let name = match cond {
        Cond::On(ResourceKind::Vram) if !full => "graphics memory under pressure",
        _ => name,
    };
    let (early, late) = rows.split_at(rows.len() / 2);
    let half = |part: &[(Date, u64, Vec<&DayAggregate>)]| {
        let seconds = part.iter().fold(0u64, |s, (_, n, _)| s.saturating_add(*n));
        let held = part.iter().fold(0u64, |s, (_, _, rs)| {
            rs.iter()
                .fold(s, |s, d| s.saturating_add(cond_seconds(d, cond)))
        });
        (seconds, held.min(seconds))
    };
    let (e_secs, e_held) = half(early);
    let (l_secs, l_held) = half(late);
    if e_secs < TREND_MIN_HALF_SECONDS || l_secs < TREND_MIN_HALF_SECONDS {
        return None;
    }
    let e = e_held as f64 / e_secs as f64;
    let l = l_held as f64 / l_secs as f64;
    let verdict = if l - e >= TREND_STEP {
        "rising"
    } else if e - l >= TREND_STEP {
        "falling"
    } else {
        "steady"
    };
    let (e_from, e_to) = (early.first()?.0, early.last()?.0);
    let (l_from, l_to) = (late.first()?.0, late.last()?.0);
    Some(format!(
        "Trend: {name} {} of {} time from {e_from} to {e_to}, {} from {l_from} to {l_to}: {verdict}.",
        pct(e),
        words::activity(w),
        pct(l),
    ))
}

/// The median of `v` (the upper one of an even count); `None` when empty.
fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied()
}

/// The headroom trend of `w` from its per-day medians, as one sentence; `None` when the data is too thin on either
/// side (D25, DEC-135).
pub fn headroom_trend(days: &[HeadroomDay], w: Workload) -> Option<String> {
    let mut rows: Vec<&HeadroomDay> = days
        .iter()
        .filter(|d| d.workload == w && d.seconds > 0 && d.median.is_finite())
        .collect();
    rows.sort_by_key(|d| d.day);
    rows.dedup_by_key(|d| d.day);
    if rows.len() < TREND_MIN_DAYS {
        return None;
    }
    let (early, late) = rows.split_at(rows.len() / 2);
    let half = |part: &[&HeadroomDay]| {
        let seconds = part.iter().fold(0u64, |s, d| s.saturating_add(d.seconds));
        (seconds, median(part.iter().map(|d| d.median).collect()))
    };
    let (e_secs, e) = half(early);
    let (l_secs, l) = half(late);
    if e_secs < TREND_MIN_HALF_SECONDS || l_secs < TREND_MIN_HALF_SECONDS {
        return None;
    }
    let (e, l) = (e?, l?);
    let verdict = if l - e >= TREND_STEP {
        "rising"
    } else if e - l >= TREND_STEP {
        "falling"
    } else {
        "steady"
    };
    let (e_from, e_to) = (early.first()?.day, early.last()?.day);
    let (l_from, l_to) = (late.first()?.day, late.last()?.day);
    Some(format!(
        "Trend of how much of each frame the busier of the graphics card and the processor was idle while the \
         frame rate was capped: {} from {e_from} to \
         {e_to}, {} from {l_from} to {l_to} (daily medians): {verdict}.",
        pct(e),
        pct(l),
    ))
}

/// The VRAM peaks of `w` as one evidence line, highest first; `None` without a peak.
pub fn vram_peaks(history: &StoredHistory, w: Workload) -> Option<Evidence> {
    let mut peaks: Vec<&VramPeak> = history
        .vram_peaks
        .iter()
        .filter(|p| p.workload == w && p.peak_bytes > 0)
        .collect();
    peaks.sort_by(|a, b| b.peak_bytes.cmp(&a.peak_bytes).then(a.image.cmp(&b.image)));
    let shown: Vec<String> = peaks
        .iter()
        .take(VRAM_IMAGES_SHOWN)
        .map(|p| {
            format!(
                "{} {:.1} GiB in {}",
                sanitize::text(&p.image, IMAGE_MAX),
                p.peak_bytes as f64 / GIB,
                plural(
                    usize::try_from(p.sessions).unwrap_or(usize::MAX),
                    "session",
                    "sessions"
                ),
            )
        })
        .collect();
    if shown.is_empty() {
        return None;
    }
    let more = peaks.len().saturating_sub(VRAM_IMAGES_SHOWN);
    // LE-08: an AI peak is the inference process's own local memory (the collector's AI placement read of
    // `gpu.proc.*`); any other peak is the card's, with every program's memory, by the GAME sessions' game
    // (GAME-TARGET, 274: `SessionSummary::game_image`, the collector's `advice_cmd::vram_peaks`).
    let (series, mut text) = if w == Workload::Ai {
        (
            "gpu.proc.first.local",
            format!(
                "peak dedicated VRAM of the AI process during the sessions (its own memory): {}",
                shown.join("; ")
            ),
        )
    } else {
        (
            "gpu.vram.dedicated",
            format!(
                "peak dedicated VRAM of the graphics card (all programs) during the sessions, by their game: {}",
                shown.join("; ")
            ),
        )
    };
    if more > 0 {
        text.push_str(&format!("; {more} more"));
    }
    Some(Evidence::telemetry(series, text))
}

/// Adds the history lines to the items of one workload.
pub fn annotate(
    items: &mut [TelemetryItem],
    w: Workload,
    days: &[DayAggregate],
    headroom_days: &[HeadroomDay],
    sessions: &[&SessionSummary],
    seconds: u64,
    history: Option<&StoredHistory>,
) {
    let period = data_period(days, w, sessions, seconds);
    let peaks = history.and_then(|h| vram_peaks(h, w));
    let headroom = headroom_trend(headroom_days, w);
    for item in items {
        if let Some(t) = trend(days, w, item.rule) {
            item.notes.push(t);
        }
        if item.rule == RuleKey::GameDisplay
            && let Some(t) = &headroom
        {
            item.notes.push(t.clone());
        }
        if matches!(item.rule, RuleKey::GameVram | RuleKey::AiVram)
            && let Some(p) = &peaks
        {
            item.evidence.push(p.clone());
        }
        if let Some(p) = &period {
            item.evidence.push(p.clone());
        }
    }
}

/// "150 h of use on 19 days, 2026-10-04 to 2026-11-03": `seconds` of use over `dates`; `None` without a day.
fn use_text(seconds: u64, dates: &BTreeSet<Date>) -> Option<String> {
    Some(format!(
        "{} of use on {}, {}",
        words::duration(seconds),
        plural(dates.len(), "day", "days"),
        range_text(*dates.first()?, *dates.last()?),
    ))
}

/// The data period of a cross-workload item whose finding is a share of the whole use without the stress-tool seconds
/// (X.commit, X.memory, DEC-213): "126 h of use on 19 days, 2026-10-04 to 2026-11-03", `seconds` over `dates`;
/// `None` without a day. [`annotate_cross`] adds the window's whole use after it when that differs (stress-tool
/// seconds left out), so the period line names the time the finding's share is of (LV-12, BC-2883).
pub fn use_period(seconds: u64, dates: &BTreeSet<Date>) -> Option<Evidence> {
    Some(Evidence::telemetry(DATA_PERIOD, use_text(seconds, dates)?))
}

/// Adds the data period to the cross-workload items: every workload's hours over the window's days. An item that
/// already has one ([`use_period`]) keeps it, followed by the whole use when it differs: "126 h of use on 19 days,
/// 2026-10-04 to 2026-11-03 (of 128 h of use on 19 days, 2026-10-04 to 2026-11-03)".
pub fn annotate_cross(items: &mut [TelemetryItem], days: &[DayAggregate]) {
    let set: BTreeSet<Date> = days
        .iter()
        .filter(|d| d.seconds > 0)
        .map(|d| d.day)
        .collect();
    let seconds = days.iter().fold(0u64, |s, d| s.saturating_add(d.seconds));
    let Some(text) = use_text(seconds, &set) else {
        return;
    };
    let line = Evidence::telemetry(DATA_PERIOD, text);
    for item in items {
        match item
            .evidence
            .iter_mut()
            .find(|e| matches!(&e.source, Source::Telemetry(s) if s == DATA_PERIOD))
        {
            Some(own) if own.value == line.value => {}
            Some(own) => own.value = format!("{} (of {})", own.value, line.value),
            None => item.evidence.push(line.clone()),
        }
    }
}

#[cfg(test)]
#[path = "workload_history_tests.rs"]
mod tests;
