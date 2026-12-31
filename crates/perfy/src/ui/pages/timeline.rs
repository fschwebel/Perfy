//! Timeline + Explain (docs/design/ui.md §3.3, ui-review-2026-10-06.md UIR-40, wireframe §4.5), over the wire v3
//! `Timeline` and `Explain` requests.
//!
//! - Range bar: Measurements' range, shared (item 297 SHARED-TIME, DEC-214; `history::shared_bar`, LUI-40): the
//!   presets of 15 min to "All", "Custom", "Earlier" and "Later" by half the range (`[`, `]`), "Zoom out" (`-`),
//!   "Back", "Now" (End), "Follow live" (presets of a day or less follow when chosen) and "Refresh" (F5); one range,
//!   "Follow live", "Back" and selected second for both pages, so that switching pages keeps them. The collector
//!   answers at most 31 days: of a longer range the page shows the last 31 days with a note ([`asked_part`], SD9),
//!   the shared range unchanged. Ranges up to 6 h are asked per second, longer ones per minute (the collector's
//!   limits: 6 h per second, 31 days per minute), through the window's Timeline cache ([`cache`]), which
//!   Measurements' lanes item reads too. The range line carries the UTC offset (UIR-42, UIR-D17).
//! - Filter: one workload or all, shading by confidence (opacity follows the run's mean confidence), and "Show all
//!   lanes" (resources without an ON second in the period).
//! - Lanes ([`crate::ui::lanes`]): workload (neutral, the name in the bar), limiter (DEC-130: Limited in the colour of the
//!   resource's family, [`palette::Family`], with the resource named; Not limited light, Idle faint, Capped hatched), one lane per resource with an ON second (a role, not a
//!   load: solid while it is the dominant limiter, light while it is on, empty while not saturated, LUI-32; episodes
//!   outlined), one lane per tag of the period named in words (LUI-37), events, and the seconds without a label;
//!   a legend under the lanes names each colour in words (LUI-31).
//! - Explain panel (right of the lanes, under them in a narrow window): one second in words (the second with the
//!   buttons "Measurements" and "Sessions & events", workload, verdict with confidence, tags, a reason other than
//!   the highest score, one "how long" row (the limiter's episode, else the run's span) with the programs under it,
//!   the session with its frame rates) and the classifier's trace in the fold "How Perfy decided", its times in
//!   local time (LUI-41; `Explain` explains a
//!   second; episodes have no id). A click on the lanes selects and explains a second; with the lanes focused,
//!   Left and Right move to the previous or next run, Shift+Left and Shift+Right to the previous or next
//!   episode (the panel follows), Enter explains the cursor's second and End ("Now") returns to now. "Refresh", F5
//!   and a new connection ask the second explained again, without selecting it and with its answer kept on screen
//!   until the new one (`ask_second`, item 527). A second older than the raw retention the service's settings give
//!   ([`raw_days`], [`raw_cutoff`]: 1, 7 or 30 days, or forever) is not asked; before the settings of the connection
//!   are known, the service is asked ([`explain_cutoff`]). One the collector holds no raw data for shows the same
//!   sentence ([`raw_expired_text`]) with its label, episode and session.
//! - Under the lanes: the visible period's shares and the events. DEC-139: no Runs, Episodes or Sessions lists; a
//!   click on a lane (or Enter, Left and Right) explains the run, the episode and the session under it in the
//!   Explain panel, which is the lanes' text equivalent and links to Sessions & events.
//!
//! A service that speaks protocol 2 cannot answer: the page says so with the "older service" sentence
//! (`source::older_service`) and sends nothing. Every string of the collector is escaped before it is shown.

use crate::ui::app::App;
use crate::ui::cpu_view::{CpuFacts, GroupKind};
use crate::ui::device_names::DeviceNames;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::glossary;
use crate::ui::kept::{Kept, Tracked};
use crate::ui::lanes::{self, Fill, Lane, Mark, Segment};
use crate::ui::model::{Connection, SeriesInfo};
use crate::ui::pages::advice;
use crate::ui::pages::history;
use crate::ui::palette;
use crate::ui::source::{ColumnMeans, Command, ErrorKind, SourceError, older_service};
use crate::ui::widgets;
use crate::ui::widgets::range_bar::Step;
use eframe::egui::{self, Color32, RichText};
use perfy_analyze::label::{LabelReason, State};
use perfy_analyze::shares::{Digits, Shown, listed, one_list};
use perfy_model::identity::SeriesId;
use perfy_model::retention::Choice;
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::advice::Share;
use perfy_wire::settings::SettingsReply;
use perfy_wire::timeline::{
    EpisodeLine, ExplainReply, LabelState, NameSeconds, SessionLine, TimelinePer, TimelineReply,
    TimelineRun,
};
use perfy_wire::ui::SeriesData;
use std::collections::BTreeMap;
use std::sync::Arc;

pub mod cache;

use cache::Answered;
pub mod score_lanes;
pub mod scores;

const SECOND_US: i64 = 1_000_000;
/// The longest range asked per second (the collector refuses more, `MAX_SECOND_RANGE_S`).
pub const PER_SECOND_MAX_S: i64 = 6 * 3600;
/// The longest range the Timeline asks (the collector answers 31 days per minute at most).
pub const MAX_RANGE_S: i64 = 31 * 86_400;
/// The note under the range line while the shared range is longer than [`MAX_RANGE_S`] (SD9).
pub const RANGE_NOTE: &str = "The range is longer than 31 days: Bottlenecks shows its last 31 days, the most the service answers.";
/// Width of the Explain panel beside the lanes, in points.
pub const EXPLAIN_WIDTH: f32 = 360.0;
/// Below this page width the Explain panel goes under the lanes, in points.
pub const SIDE_BY_SIDE_MIN: f32 = 900.0;
/// The label of the Explain panel's link to the Sessions & events page.
pub const OPEN_IN_SESSIONS: &str = "Open in Sessions & events";
/// The label of the Explain panel's link to Measurements (N25).
pub const SHOW_IN_MEASUREMENTS: &str = "Show in Measurements";
/// Most height of the Explain trace's scroll area beside the lanes, in points: it takes the height the lanes leave
/// in the panel (BC-264), at least [`EXPLAIN_MIN`]; under the lanes it takes the page's view height (LE-17).
const EXPLAIN_MAX: f32 = 520.0;
/// Least height of the Explain trace's scroll area, in points.
const EXPLAIN_MIN: f32 = 120.0;
/// The panel's frame around its content (margins and stroke), in points.
const CARD_CHROME: f32 = 22.0;
/// What the "older service" sentence names.
pub const WHAT: &str = "The Bottlenecks page";
/// Longest shown string of the collector, bytes.
const MAX_SHOWN: usize = 600;
/// Most share entries written per line.
const MAX_SHARES: usize = 3;

/// The sentence of the Explain panel before a second is chosen.
pub const EXPLAIN_HINT: &str =
    "Click a lane, or focus the lanes and press Enter, to explain one second.";
/// One UTC day, µs.
const DAY_US: i64 = 86_400 * SECOND_US;

/// The days the service keeps raw samples, from its "History and recording" choice in Settings (#87, storage.md
/// "History size"): 1, 7 or 30, `None` when it keeps them forever. Before the settings are known, and from a
/// service that cannot send them (protocol before 7) or failed to, the default choice's 30 days: what such a
/// service keeps (BC-2959: the window wrote 30 days whatever the choice). Explain decides from it only once the
/// settings are known ([`explain_cutoff`]).
pub fn raw_days(settings: Option<&Result<SettingsReply, SourceError>>) -> Option<i64> {
    let choice = match settings {
        Some(Ok(s)) => s.choice.listed_equivalent(),
        _ => Choice::default(),
    };
    choice.tiers().raw_days
}

/// The first second whose raw samples the service keeps at `now` when it keeps them `days` days: the start of the
/// UTC day `days` days before today's, as the store's daily retention counts (`perfy_store::jobs`); `None` when it
/// keeps them forever. The store deletes a day once its daily job has run, so the seconds just before the cutoff may
/// still be there for part of a day; Explain does not ask for them.
pub fn raw_cutoff(now: Timestamp, days: Option<i64>) -> Option<Timestamp> {
    let days = days?;
    let today = now.micros().div_euclid(DAY_US).saturating_mul(DAY_US);
    Some(Timestamp::from_micros(
        today.saturating_sub(days.saturating_mul(DAY_US)),
    ))
}

/// The first second Explain asks the service for at `now`, from the settings of the connection (`Model::settings`):
/// [`raw_cutoff`] of [`raw_days`], the default 30 days from a service without settings (`Unsupported`: protocol
/// before 7, which keeps them); `None`, every second is asked. While the settings are not known (`None`: the window
/// asks them again at each connection; or their request failed, until it is asked again), no cutoff: the service
/// says whether it holds the second ("no stored data", [`ExplainView::Expired`]). Item 527 (BC-3432): decided from
/// the default 30 days there, a second older than that was shown past the raw retention under "Keep everything",
/// unasked, and stayed so once the settings came.
fn explain_cutoff(
    now: Timestamp,
    settings: Option<&Result<SettingsReply, SourceError>>,
) -> Option<Timestamp> {
    match settings? {
        Err(e) if e.kind != ErrorKind::Unsupported => None,
        known => raw_cutoff(now, raw_days(Some(known))),
    }
}

/// The sentence of a second without raw samples, from the settings of the connection: the days named only from known
/// settings or from a service without them (`Unsupported`: the default 30 days); while the settings are unknown or
/// their request failed, no duration, as under "Keep everything" (BC-3522: the default 30 days was named there, a
/// default shown as the current value, BC-3260).
pub fn raw_expired_sentence(settings: Option<&Result<SettingsReply, SourceError>>) -> String {
    let days = match settings {
        None => None,
        Some(Err(e)) if e.kind != ErrorKind::Unsupported => None,
        known => raw_days(known),
    };
    raw_expired_text(days)
}

/// The sentence of a second without raw samples (`days` as [`raw_days`]): "Second-by-second detail is kept 7 days
/// (History and recording, in Settings): this second is explained from its label, episode and session."; with raw
/// samples kept forever (the second was not recorded, or was deleted under an earlier choice), "No second-by-second
/// detail is stored for this second: ...".
pub fn raw_expired_text(days: Option<i64>) -> String {
    const REST: &str = "this second is explained from its label, episode and session.";
    match days {
        Some(1) => {
            format!(
                "Second-by-second detail is kept 1 day (History and recording, in Settings): {REST}"
            )
        }
        Some(d) => format!(
            "Second-by-second detail is kept {d} days (History and recording, in Settings): {REST}"
        ),
        None => format!("No second-by-second detail is stored for this second: {REST}"),
    }
}

/// The sentence of a stored second whose process list the service could not read (item 513: the stored block that
/// holds it does not decode), so it cannot recompute how the second was classified.
pub const NOT_READ_TEXT: &str = "The processes stored for this second cannot be read (the stored data is damaged): \
                                 this second is explained from its label, episode and session.";

/// The words that start the service's answer for such a second (`perfy-collector`'s `timeline::NOT_READ`, which its
/// tests pin; the service sends the answer as a refused request).
const NOT_READ_ANSWER: &str = "process rows not read";

/// The sentence of a stored second some of whose other measurements the service could not read (item 528): the ticks
/// of the second's block of the 1 s group do not decode, and the slower groups' measurements decode; or, from a service
/// before item 571 (which explains such a second without them, [`explained_without_text`]), the stored block of the
/// samples of a series that can change its label does not decode, and the second's other measurements decode, which
/// Measurements shows (528-tests-4: the sentence said that its measurements could not be read).
pub const MEASUREMENTS_NOT_READ_TEXT: &str = "Some of the measurements stored for this second cannot be read (the \
                                              stored data is damaged): this second is explained from its label, \
                                              episode and session.";

/// The words that start the service's answer for such a second (`perfy-collector`'s
/// `timeline::MEASUREMENTS_NOT_READ`).
const MEASUREMENTS_NOT_READ_ANSWER: &str = "measurements not read";

/// The sentence of a stored second without a stored process list whose stored label, which tells whether the list was
/// thinned away (an idle second's), the service could not read (item 528). The Timeline leaves an unreadable label out
/// of its runs (item 514), so the second is explained from its episode and session (BC-132: it read as damaged
/// processes, explained from its label).
pub const LABELS_NOT_READ_TEXT: &str = "The label stored for this second cannot be read (the stored data is \
                                        damaged), so Perfy cannot tell whether its processes were recorded: this \
                                        second is explained from its episode and session.";

/// The words that start the service's answer for such a second (`perfy-collector`'s `timeline::LABELS_NOT_READ`).
const LABELS_NOT_READ_ANSWER: &str = "labels not read";

/// The words that start the line of the service's answer for a second it recomputed without the samples of a series
/// that can change its label, whose stored block does not decode (item 571, BC-3454; `perfy-collector`'s
/// `timeline::EXPLAINED_WITHOUT`): "explained without <series>[ and N more series]: <why>; ...".
const EXPLAINED_WITHOUT_ANSWER: &str = "explained without ";

/// The series the answer `r` says its second was recomputed without (item 571), in the window's words: the first one's
/// display name ("Frame time p50"), and "and 2 more series" for the others; `None` for a second recomputed from all
/// its stored measurements, and from a service before item 571.
pub fn explained_without(r: &ExplainReply) -> Option<String> {
    let line = r
        .lines
        .iter()
        .find_map(|l| l.0.strip_prefix(EXPLAINED_WITHOUT_ANSWER))?;
    let series = line.split_once(": ").map_or(line, |(s, _)| s);
    let (first, more) = match series.split_once(" and ") {
        Some((first, more)) => (first, Some(more)),
        None => (series, None),
    };
    let name = crate::ui::model::metric_label(first.trim(), "");
    Some(safe(&match more {
        Some(more) => format!("{name} and {more}"),
        None => name,
    }))
}

/// The Explain panel's note for a second recomputed without the stored measurements `series` (item 571,
/// [`explained_without`]): what was not read, and that the explanation can differ from the label above it, which the
/// lanes and the verdict show as stored.
pub fn explained_without_text(series: &str) -> String {
    format!(
        "Some of the measurements stored for this second cannot be read (the stored data is damaged): {series}. \
         \"{TRACE_FOLD}\" is recomputed without them, so it can differ from the label above, which Perfy computed \
         with them."
    )
}

/// What of a stored second the service could not read ([`ExplainView::NotRead`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// Its process list ([`NOT_READ_TEXT`], item 513).
    Processes,
    /// Some of its other measurements ([`MEASUREMENTS_NOT_READ_TEXT`], item 528).
    Measurements,
    /// Its label, which tells whether its process list was thinned away ([`LABELS_NOT_READ_TEXT`], item 528).
    Labels,
}

impl Unreadable {
    /// The panel's sentence.
    pub fn text(self) -> &'static str {
        match self {
            Unreadable::Processes => NOT_READ_TEXT,
            Unreadable::Measurements => MEASUREMENTS_NOT_READ_TEXT,
            Unreadable::Labels => LABELS_NOT_READ_TEXT,
        }
    }
}

fn safe(text: &str) -> String {
    sanitize::text(text, MAX_SHOWN)
}

/// A whole percentage joined to its sign by a no-break space (BC-225): "86 %".
fn percent(p: &FormatProfile, value: f64) -> String {
    with_unit(&p.number(value, 0), "%")
}

/// The resolution of a range `seconds` long: per second up to [`PER_SECOND_MAX_S`], else per minute.
pub fn per_of(seconds: i64) -> TimelinePer {
    if seconds <= PER_SECOND_MAX_S {
        TimelinePer::Second
    } else {
        TimelinePer::Minute
    }
}

/// The part of the page range `range` the Timeline is asked for (SD9, DEC-214): its last [`MAX_RANGE_S`] (31 days),
/// the most the service answers, and whether that leaves out its beginning. Measurements reaches a year ("All"); the
/// shared range is not changed. Never panics, whatever the range.
pub fn asked_part((from, to): (Timestamp, Timestamp)) -> ((Timestamp, Timestamp), bool) {
    let earliest = Timestamp::from_micros(to.micros().saturating_sub(MAX_RANGE_S * SECOND_US));
    if from < earliest {
        ((earliest, to), true)
    } else {
        ((from, to), false)
    }
}

/// The Timeline key of the page range `range` (item 297): its last 31 days ([`asked_part`]), at the resolution of the
/// strip `strip` chose for that length ([`strip_size`]; `None`: per second up to 6 h, else per minute), for
/// `workload`. Measurements' lanes item and Bottlenecks without a strip choice or workload filter ask one key.
pub fn runs_key(
    range: (Timestamp, Timestamp),
    strip: Option<StripSize>,
    workload: Option<u8>,
) -> cache::Key {
    let (part, _) = asked_part(range);
    let per = strip_size(strip, part.1.micros_since(part.0)).per();
    cache::Key::of(part, per, workload)
}

/// Whether the service answers a range `len_us` long per second.
pub fn per_second_allowed(len_us: i64) -> bool {
    len_us / SECOND_US <= PER_SECOND_MAX_S
}

/// The strip size in effect for a range `len_us` long: `chosen`, except "Per second" beyond 6 h; without a choice,
/// per second up to 6 h and 1 min beyond.
pub fn strip_size(chosen: Option<StripSize>, len_us: i64) -> StripSize {
    let per_second = per_second_allowed(len_us);
    match chosen {
        Some(StripSize::Second) if !per_second => StripSize::Min1,
        Some(size) => size,
        None if per_second => StripSize::Second,
        None => StripSize::Min1,
    }
}

/// The width of a strip of the limiter lane (TL-AGG): "Per second" draws the service's runs of seconds; the other
/// sizes ask the service per minute and, from 5 min, aggregate it into bins aligned to the local clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripSize {
    Second,
    Min1,
    Min5,
    Min30,
}

impl StripSize {
    pub const ALL: [StripSize; 4] = [
        StripSize::Second,
        StripSize::Min1,
        StripSize::Min5,
        StripSize::Min30,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StripSize::Second => "Per second",
            StripSize::Min1 => "1 min",
            StripSize::Min5 => "5 min",
            StripSize::Min30 => "30 min",
        }
    }

    /// The bin width, seconds.
    pub fn seconds(self) -> i64 {
        match self {
            StripSize::Second => 1,
            StripSize::Min1 => 60,
            StripSize::Min5 => 300,
            StripSize::Min30 => 1800,
        }
    }

    /// What the page asks the service for.
    pub fn per(self) -> TimelinePer {
        if self == StripSize::Second {
            TimelinePer::Second
        } else {
            TimelinePer::Minute
        }
    }
}

/// What a bin of seconds is counted under: the limiting resource (by its code), or a state without a limiter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Resource(String),
    Idle,
    Unconstrained,
    Capped,
}

impl Part {
    /// The order of ties: resources in the glossary's order, then the states.
    fn order(&self) -> (u8, usize, &str) {
        match self {
            Part::Resource(n) => (0, resource_rank(n), n),
            Part::Idle => (1, 0, ""),
            Part::Unconstrained => (2, 0, ""),
            Part::Capped => (3, 0, ""),
        }
    }

    fn of(run: &TimelineRun) -> Part {
        match (state_of(run.state), &run.limiter) {
            (State::Limited, Some(l)) => Part::Resource(l.as_str().to_owned()),
            (State::Limited | State::Unconstrained, _) => Part::Unconstrained,
            (State::Idle, _) => Part::Idle,
            (State::Capped, _) => Part::Capped,
        }
    }
}

/// The rank of a resource code in the glossary's order.
fn resource_rank(code: &str) -> usize {
    let head = code.split(' ').next().unwrap_or_default();
    glossary::RESOURCES
        .iter()
        .position(|k| k.name() == head)
        .unwrap_or(usize::MAX)
}

/// One bin of the lanes (TL-AGG): its recorded seconds by limiter [`Part`] and by workload, the largest first, and
/// its length in seconds (a bin the range clips is shorter), so that the seconds no run records are known too.
#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    pub from: Timestamp,
    pub to: Timestamp,
    pub parts: Vec<(Part, f64)>,
    /// The recorded seconds by workload code (`None`: no workload), the largest first.
    pub workloads: Vec<(Option<u8>, f64)>,
    /// The bin's length in seconds.
    pub span_s: f64,
}

/// The order of ties between workloads: the workload filter's order, other codes by number, "No workload" last.
fn workload_order(w: Option<u8>) -> (usize, u8) {
    match w {
        Some(c) => (
            WORKLOAD_FILTER
                .iter()
                .position(|f| *f == c)
                .unwrap_or(usize::MAX - 1),
            c,
        ),
        None => (usize::MAX, 0),
    }
}

impl Strip {
    /// The part with the most seconds.
    pub fn top(&self) -> Option<&Part> {
        self.parts.first().map(|(p, _)| p)
    }

    /// The recorded seconds of the bin.
    pub fn recorded(&self) -> f64 {
        self.parts.iter().map(|(_, s)| s).sum()
    }

    /// The workload with the most recorded seconds (`Some(None)`: no workload) and its share of them (0-1).
    pub fn top_workload(&self) -> Option<(Option<u8>, f64)> {
        let total = self.recorded();
        match self.workloads.first() {
            Some((w, s)) if total > 0.0 => Some((*w, s / total)),
            _ => None,
        }
    }

    /// The share (0-1) of the bin's seconds that no run records.
    pub fn unrecorded_share(&self) -> f64 {
        if self.span_s > 0.0 {
            ((self.span_s - self.recorded()) / self.span_s).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Whether most of the bin's seconds are not recorded.
    pub fn mostly_unrecorded(&self) -> bool {
        self.unrecorded_share() > 0.5
    }

    /// The top part's share of the recorded seconds (0-1).
    pub fn share(&self) -> f64 {
        let total = self.recorded();
        match self.parts.first() {
            Some((_, s)) if total > 0.0 => s / total,
            _ => 0.0,
        }
    }
}

/// The edges (µs UTC) of the `bin`-wide bin of the local clock that holds `t`.
fn bin_edges(t: i64, bin: i64, zone: &crate::ui::tz::TimeZone) -> (i64, i64) {
    let offset = i64::from(zone.offset_at(t).0).saturating_mul(60 * SECOND_US);
    let local = t.saturating_add(offset);
    let start = local
        .div_euclid(bin)
        .saturating_mul(bin)
        .saturating_sub(offset);
    (start, start.saturating_add(bin).max(t.saturating_add(1)))
}

/// The most bins one run is spread over (31 days in minutes is 44 640).
const MAX_RUN_BINS: i64 = 100_000;

/// Aggregates the runs of a reply into bins of `bin_s` seconds aligned to the local clock (TL-AGG). A run spreads
/// its recorded seconds evenly over its time, so a minute run counts for its minute. Every bin of the reply's range
/// is made, also one without a recorded second (the not-recorded lane needs it); edges are clipped to the range.
/// No bins are made for a range of more than [`MAX_RUN_BINS`] of them.
pub fn strips(reply: &TimelineReply, bin_s: i64, zone: &crate::ui::tz::TimeZone) -> Vec<Strip> {
    strips_to(reply, reply.to, bin_s, zone)
}

/// [`strips`] of the reply's range up to `to` (item 618: the start of its pending end).
fn strips_to(
    reply: &TimelineReply,
    to: Timestamp,
    bin_s: i64,
    zone: &crate::ui::tz::TimeZone,
) -> Vec<Strip> {
    type Seconds = (Vec<(Part, f64)>, Vec<(Option<u8>, f64)>);
    let bin = bin_s.max(1).saturating_mul(SECOND_US);
    let (lo, hi) = (reply.from.micros(), to.min(reply.to).micros());
    if hi.saturating_sub(lo) / bin > MAX_RUN_BINS {
        return Vec::new();
    }
    let mut bins: std::collections::BTreeMap<i64, Seconds> = std::collections::BTreeMap::new();
    for r in &reply.runs {
        let (from, to) = (r.from.micros(), r.to.micros());
        let len = to.saturating_sub(from);
        // BC-765: a run is never longer than the range asked for; a longer one is not a run to draw.
        if len <= 0 || r.seconds == 0 || len / bin > MAX_RUN_BINS {
            continue;
        }
        let part = Part::of(r);
        let mut at = from;
        while at < to {
            let (start, end) = bin_edges(at, bin, zone);
            let upto = end.min(to);
            let seconds = f64::from(r.seconds) * (upto.saturating_sub(at) as f64 / len as f64);
            let (parts, workloads) = bins.entry(start).or_default();
            match parts.iter_mut().find(|(p, _)| *p == part) {
                Some((_, s)) => *s += seconds,
                None => parts.push((part.clone(), seconds)),
            }
            match workloads.iter_mut().find(|(w, _)| *w == r.workload) {
                Some((_, s)) => *s += seconds,
                None => workloads.push((r.workload, seconds)),
            }
            at = upto;
        }
    }
    // The bins of the range itself, recorded or not.
    let mut at = lo;
    while at < hi {
        let (start, end) = bin_edges(at, bin, zone);
        bins.entry(start).or_default();
        at = end;
    }
    bins.into_iter()
        .filter_map(|(start, (mut parts, mut workloads))| {
            parts.sort_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| a.0.order().cmp(&b.0.order()))
            });
            workloads.sort_by(|a, b| {
                b.1.total_cmp(&a.1)
                    .then_with(|| workload_order(a.0).cmp(&workload_order(b.0)))
            });
            let (from, to) = (start.max(lo), start.saturating_add(bin).min(hi));
            (from < to).then(|| Strip {
                from: Timestamp::from_micros(from),
                to: Timestamp::from_micros(to),
                parts,
                workloads,
                span_s: (to - from) as f64 / SECOND_US as f64,
            })
        })
        .collect()
}

/// Item 531: the share (0-1) of the seconds of `strip` that lie in a not-read span of `reply` and that no run covers.
fn not_read_share(reply: &Answered, strip: &Strip) -> f64 {
    if reply.not_read.is_empty() {
        return 0.0;
    }
    share_in(&not_read_parts(reply), strip)
}

/// Item 531: the parts of the reply's range that no run covers and that lie in a not-read span (µs, in time order,
/// without overlap; [`gap_parts`]).
fn not_read_parts(reply: &Answered) -> Vec<(i64, i64)> {
    gap_parts(reply)
        .into_iter()
        .filter(|(_, _, not_read)| *not_read)
        .map(|(a, b, _)| (a, b))
        .collect()
}

/// Item 531: the share (0-1) of `strip` that `parts` (µs, in time order, without overlap) cover. Review
/// 531-robustness-1: the parts that meet the strip are found by bisection, so that the strips of a range cost
/// O(strips × log parts + parts) together, not strips × gaps × spans.
fn share_in(parts: &[(i64, i64)], strip: &Strip) -> f64 {
    let (from, to) = (strip.from.micros(), strip.to.micros());
    if to <= from {
        return 0.0;
    }
    let a = parts.partition_point(|p| p.1 <= from);
    let b = parts.partition_point(|p| p.0 < to);
    let inside: i64 = parts
        .get(a..b.max(a))
        .unwrap_or_default()
        .iter()
        .map(|(x, y)| (*y).min(to).saturating_sub((*x).max(from)).max(0))
        .fold(0, i64::saturating_add);
    (inside as f64 / to.saturating_sub(from) as f64).clamp(0.0, 1.0)
}

/// The strip holding `t` (µs).
fn strip_at(strips: &[Strip], t: i64) -> Option<&Strip> {
    strips
        .iter()
        .find(|s| s.from.micros() <= t && t < s.to.micros())
}

/// The separator between the fields of a single-line row (DEC-128).
const FIELD_SEP: &str = " \u{b7} ";

/// The breakdown of a strip, one field per line (DEC-128): "Limited by: GPU 62 %, CPU (single thread) 25 %",
/// "Not limited: 13 %", "Capped: n %", "Idle: under 1 %", rounded together so that they add up to 100 % (item 623,
/// A-08, [`one_list`]).
pub fn strip_lines(strip: &Strip, p: &FormatProfile, devices: &DeviceNames) -> Vec<String> {
    let seconds: Vec<(f64, bool)> = strip
        .parts
        .iter()
        .map(|(part, s)| (*s, matches!(part, Part::Resource(_))))
        .collect();
    let (mut limited, mut others) = (Vec::new(), Vec::new());
    for ((part, _), share) in strip
        .parts
        .iter()
        .zip(one_list(&seconds, strip.recorded(), Digits::Whole))
        .filter(|(_, share)| !share.is_zero())
    {
        let share = p.share(share);
        match part {
            Part::Resource(code) => {
                limited.push(format!("{} {share}", resource_text(code, devices).0));
            }
            Part::Idle => others.push(format!("Idle: {share}")),
            Part::Unconstrained => others.push(format!("Not limited: {share}")),
            Part::Capped => others.push(format!("Capped: {share}")),
        }
    }
    let mut lines = Vec::new();
    if !limited.is_empty() {
        lines.push(format!("Limited by: {}", limited.join(", ")));
    }
    lines.extend(others);
    lines
}

/// The workload breakdown of a strip, one line (DEC-128): "Workload: Gaming 80 %, No workload 20 %", rounded together
/// so that they add up to 100 % (item 623, A-08, [`listed`]).
pub fn workload_lines(strip: &Strip, p: &FormatProfile) -> Vec<String> {
    let seconds: Vec<f64> = strip.workloads.iter().map(|(_, s)| *s).collect();
    let shares: Vec<String> = strip
        .workloads
        .iter()
        .zip(listed(&seconds, strip.recorded(), Digits::Whole))
        .filter(|(_, share)| !share.is_zero())
        .map(|((w, _), share)| format!("{} {}", workload_text(*w), p.share(share)))
        .collect();
    if shares.is_empty() {
        Vec::new()
    } else {
        vec![format!("Workload: {}", shares.join(", "))]
    }
}

/// The workload filter in the wireframe's order (codes of analytics.md §4), Rendering after Compiling (DEC-172).
pub const WORKLOAD_FILTER: [u8; 8] = [2, 3, 8, 4, 1, 5, 6, 7];

/// What the Explain panel shows.
#[derive(Debug, Clone, PartialEq)]
pub enum ExplainView {
    /// The request for this second is in flight.
    Pending(Timestamp),
    Answer(ExplainReply),
    /// The second's raw data has expired: older than the raw retention (`raw_cutoff`), or the collector holds none.
    Expired(Timestamp),
    /// The second is stored, and the service could not read its process list, some of its other measurements, or the
    /// label that tells whether its process list was thinned away ([`Unreadable`], items 513 and 528).
    NotRead(Timestamp, Unreadable),
    Failed(Timestamp, SourceError),
}

impl ExplainView {
    /// The second explained.
    pub fn at(&self) -> Timestamp {
        match self {
            ExplainView::Pending(t)
            | ExplainView::Expired(t)
            | ExplainView::NotRead(t, _)
            | ExplainView::Failed(t, _) => *t,
            ExplainView::Answer(r) => r.at,
        }
    }
}

/// The second explained and when it was asked (item 527): the count of "Refresh" and F5 on either page
/// (`HistoryState::refreshes`) and the connection (`Model::connected_at`) it was asked on, or its Explain or record
/// answered over. Another count, or another connection while none of its requests is in flight, asks its Explain and
/// its record again ([`ask_second`], [`TimelineState::stale_second`]), as the score lanes are keyed (item 310,
/// BC-221).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Explained {
    at: Timestamp,
    refresh: u64,
    connection: Option<Timestamp>,
}

/// The Timeline page's state. The range, "Follow live", "Back" and the selected second are the time context it
/// shares with Measurements (`HistoryState`, item 297); its answers are the window's Timeline cache's ([`cache`]).
#[derive(Debug, Clone, Default)]
pub struct TimelineState {
    pub workload: Option<u8>,
    pub shade: bool,
    /// "Show details" (DEC-131): the resource and tag lanes and the events lane; off, only the workload, limiter and
    /// not-recorded lanes. Kept in ui.toml.
    pub details: bool,
    /// The strip size chosen this session (not persisted); `None`: the default of the range's length.
    pub strip: Option<StripSize>,
    /// The key of the answer shown (`data`): the page's key once answered; a former key while the new one loads.
    shown: Option<cache::Key>,
    /// The answer shown, read from the window's Timeline cache, shared with it (`Arc`); its revision changes when
    /// another answer is read, and what the page builds from it is kept until then ([`TimelineState::built`]).
    pub data: Tracked<Option<cache::Answer>>,
    /// The cache's revision of the answer in `data` ([`cache::TimelineCache::revised`]): it is read again only when
    /// the cache holds another.
    read: Option<u64>,
    /// What a pass draws from the answer, kept under its [`BuiltKey`] (P-F21 of the 0.2.4 audit).
    built: Kept<BuiltKey, Arc<Built>>,
    /// The tessellation of the lanes of `built`, kept under the same key and the plot's geometry (item 312).
    drawn: lanes::KeptDrawing<BuiltKey>,
    /// The second last explained (asked, or found past the raw retention), whatever its answer: the selected second
    /// of the shared time context is explained when it is another (item 297), and the second is asked again after
    /// "Refresh", F5 or a new connection (item 527).
    explained: Option<Explained>,
    explain_pending: Option<(u64, Timestamp)>,
    pub explain: Option<ExplainView>,
    /// The stored record of the explained second (item 282).
    pub second: scores::SecondRecord,
    /// The score lanes of the range shown, with Details on (item 283).
    pub score_lanes: score_lanes::ScoreLanes,
    /// The devices of the latest inventory, which name the GPU and disk lanes (LUI-07).
    pub devices: std::sync::Arc<DeviceNames>,
}

impl TimelineState {
    /// The state of a new session, "Show details" as stored (DEC-131).
    pub fn with_details(details: bool) -> TimelineState {
        TimelineState {
            details,
            ..TimelineState::default()
        }
    }

    /// The state of a new session, "Details" and "Shade by confidence" as stored (both off by default).
    pub fn with_view(view: crate::ui::prefs::TimelineView) -> TimelineState {
        TimelineState {
            details: view.details,
            shade: view.shade,
            ..TimelineState::default()
        }
    }
}

impl TimelineState {
    /// Takes the answer to the latest Explain request, which came over `connection` (`Model::connected_at`); others are
    /// ignored. "No stored data" from the collector is the raw-expired case; "process rows not read" a stored second
    /// whose process list it could not read, "measurements not read" one some of whose other measurements it could not
    /// read, and "labels not read" one without a stored process list whose label, which tells whether the list was
    /// thinned away, it could not read.
    ///
    /// Item 527: the second explained counts as asked on `connection` ([`TimelineState::answered_over`]).
    pub fn accept_explain(
        &mut self,
        request: u64,
        result: Result<ExplainReply, SourceError>,
        connection: Option<Timestamp>,
    ) -> bool {
        let Some((id, at)) = self.explain_pending else {
            return false;
        };
        if id != request {
            return false;
        }
        self.explain_pending = None;
        self.answered_over(at, connection);
        self.explain = Some(match result {
            Ok(r) => ExplainView::Answer(r),
            Err(e) if e.kind == ErrorKind::Server && e.detail.contains("no stored data") => {
                ExplainView::Expired(at)
            }
            Err(e) if e.kind == ErrorKind::Server && e.detail.contains(NOT_READ_ANSWER) => {
                ExplainView::NotRead(at, Unreadable::Processes)
            }
            Err(e)
                if e.kind == ErrorKind::Server
                    && e.detail.contains(MEASUREMENTS_NOT_READ_ANSWER) =>
            {
                ExplainView::NotRead(at, Unreadable::Measurements)
            }
            Err(e) if e.kind == ErrorKind::Server && e.detail.contains(LABELS_NOT_READ_ANSWER) => {
                ExplainView::NotRead(at, Unreadable::Labels)
            }
            Err(e) => ExplainView::Failed(at, e),
        });
        true
    }

    /// Takes an answer to a `QuerySeries` of the stored record of the second explained ([`scores::SecondRecord`]),
    /// which came over `connection` (`Model::connected_at`): the second counts as asked on it, as for its Explain
    /// (item 527, BC-3431: a second past the raw retention asks its record alone, and asked while the service was
    /// away it was asked a second time on the next connection).
    pub fn accept_record(
        &mut self,
        request: u64,
        result: &Result<SeriesData, SourceError>,
        series: &BTreeMap<SeriesId, SeriesInfo>,
        connection: Option<Timestamp>,
    ) -> scores::Next {
        let at = self.second.asked_at();
        let next = self.second.accept(request, result, series);
        self.record_answered(at, next, connection);
        next
    }

    /// [`TimelineState::accept_record`] for a `QuerySeriesMeans` of the second's minute.
    pub fn accept_record_means(
        &mut self,
        request: u64,
        result: &Result<(SeriesData, ColumnMeans), SourceError>,
        series: &BTreeMap<SeriesId, SeriesInfo>,
        connection: Option<Timestamp>,
    ) -> scores::Next {
        let at = self.second.asked_at();
        let next = self.second.accept_means(request, result, series);
        self.record_answered(at, next, connection);
        next
    }

    /// After an answer to the record asked for `at`: unless it was not ours, the second counts as asked on
    /// `connection`.
    fn record_answered(
        &mut self,
        at: Option<Timestamp>,
        next: scores::Next,
        connection: Option<Timestamp>,
    ) {
        if let Some(at) = at.filter(|_| next != scores::Next::NotOurs) {
            self.answered_over(at, connection);
        }
    }

    /// An answer about the second `at` came over `connection`: the second explained, when it is `at`, counts as
    /// asked on that connection (item 527, BC-3431). The session keeps a request made while the service is away, or
    /// queued while the connection changed, and sends it on the next connection: recorded on the connection it was
    /// made on, it would be asked a second time there.
    fn answered_over(&mut self, at: Timestamp, connection: Option<Timestamp>) {
        if let Some(e) = self.explained.as_mut().filter(|e| e.at == at) {
            e.connection = connection;
        }
    }

    /// Forgets the Explain request `request`, which the session did not send because a newer one replaced it
    /// (BC-2963): the Explain of the selected second is asked again as the page draws, and its panel says
    /// "Explaining" meanwhile, also where it kept the answer shown while the second was asked again (item 527).
    /// `false` if the request is not ours (the Timeline requests are the cache's, item 297).
    pub fn superseded(&mut self, request: u64) -> bool {
        if let Some((_, at)) = self.explain_pending.filter(|(id, _)| *id == request) {
            self.explain_pending = None;
            self.explain = Some(ExplainView::Pending(at));
            return true;
        }
        false
    }

    /// The second whose Explain is to be asked again: the panel waits for it ("Explaining") while no request of it is
    /// in flight, after [`TimelineState::superseded`].
    fn explain_again(&self) -> Option<Timestamp> {
        match self.explain {
            Some(ExplainView::Pending(at)) if self.explain_pending.is_none() => Some(at),
            _ => None,
        }
    }

    /// Whether a request of the second `at` is in flight: its Explain or a part of its record.
    fn asking(&self, at: Timestamp) -> bool {
        self.explain_pending.is_some_and(|(_, p)| p == at) || self.second.is_pending(at)
    }

    /// The second explained when "Refresh" or F5 (the count `refresh`) or a new connection (`connection`) came since
    /// it was asked: its Explain and its record are asked again (item 527). A new connection asks nothing while a
    /// request of the second is in flight: the session sends it on the new connection, and its answer counts the
    /// second as asked there ([`TimelineState::answered_over`]); asked again, the record would be read twice, as the
    /// session replaces only an Explain not sent yet (527-robustness-2). "Refresh" and F5 ask at once.
    fn stale_second(&self, refresh: u64, connection: Option<Timestamp>) -> Option<Timestamp> {
        let e = self.explained?;
        let refreshed = e.refresh != refresh;
        let reconnected = e.connection != connection && !self.asking(e.at);
        (refreshed || reconnected).then_some(e.at)
    }

    /// The strip size in effect for a range `len_us` long ([`strip_size`]).
    pub fn strip_size(&self, len_us: i64) -> StripSize {
        strip_size(self.strip, len_us)
    }
}

/// `range` as the service accepts it for `per` (TL-31D): the service rounds `from` down and `to` up to whole seconds or
/// minutes before it checks the limit, so a range of exactly the limit (31 days per minute, the part of a longer
/// range the page asks, [`asked_part`]) that does not begin on a whole minute is refused with "BadRequest: a timeline
/// per minute covers at most 31 days". A range whose rounded span is over the limit loses its beginning, to a whole unit; any other
/// range is returned as it is. Never panics or overflows, whatever the range.
pub fn service_range(
    (from, to): (Timestamp, Timestamp),
    per: TimelinePer,
) -> (Timestamp, Timestamp) {
    let (unit, max_s) = match per {
        TimelinePer::Second => (SECOND_US, PER_SECOND_MAX_S),
        TimelinePer::Minute => (60 * SECOND_US, MAX_RANGE_S),
    };
    let max = max_s.saturating_mul(SECOND_US);
    let rounded_from = from.micros().div_euclid(unit).saturating_mul(unit);
    let rounded_to = to
        .micros()
        .div_euclid(unit)
        .saturating_add(i64::from(to.micros().rem_euclid(unit) != 0))
        .saturating_mul(unit);
    if rounded_to.saturating_sub(rounded_from) <= max {
        return (from, to);
    }
    (Timestamp::from_micros(rounded_to.saturating_sub(max)), to)
}

/// `at` floored to its second.
fn whole_second(at: Timestamp) -> Timestamp {
    Timestamp::from_micros(at.micros().div_euclid(SECOND_US).saturating_mul(SECOND_US))
}

/// Selects `at` (floored to its second) on both pages (item 297) and explains it ([`ask_second`]).
fn explain(app: &mut App, at: Timestamp) {
    let at = whole_second(at);
    app.history.select_second(at);
    ask_second(app, at, Asking::Selected);
}

/// Why a second is asked, which sets what the Explain panel shows meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asking {
    /// A second selected: "Explaining" until its answer.
    Selected,
    /// The second explained, asked again after "Refresh", F5 or a new connection: the panel keeps what it shows of
    /// that second until the new answer (item 527, BC-3433), as the lanes keep a stale answer while it is asked
    /// again. Replaced by "Explaining", the trace's fold "How Perfy decided" left the panel until the answer, and with
    /// it the keyboard focus (egui drops the focus of a widget not drawn in a frame).
    Again,
}

/// Explains `at`, unless its raw data has expired ([`explain_cutoff`]), and asks its stored record (its minute's means
/// past the raw retention, item 282), without selecting it: after a selection ([`explain`]), and again after
/// "Refresh", F5 or a new connection (item 527), which leave the selected second and Measurements' cursor where they
/// are. The count of "Refresh" and the connection it is asked on are kept with the second ([`Explained`]).
fn ask_second(app: &mut App, at: Timestamp, asking: Asking) {
    app.timeline.explained = Some(Explained {
        at,
        refresh: app.history.refreshes(),
        connection: app.model.connected_at,
    });
    let cutoff = explain_cutoff(app.clock.now_utc(), app.model.settings.as_ref());
    if cutoff.is_some_and(|c| at < c) {
        app.timeline.explain_pending = None;
        app.timeline.explain = Some(ExplainView::Expired(at));
        scores::ask(app, at, scores::Scope::Minute);
        return;
    }
    let keep =
        asking == Asking::Again && app.timeline.explain.as_ref().is_some_and(|v| v.at() == at);
    ask_explain(app, at, keep);
    scores::ask(app, at, scores::Scope::Second);
}

/// Sends the Explain request of `at`; the panel says "Explaining" until its answer, or with `keep` goes on showing
/// what it shows ([`Asking::Again`]).
fn ask_explain(app: &mut App, at: Timestamp, keep: bool) {
    let id = app.request_id();
    app.timeline.explain_pending = Some((id, at));
    if !keep {
        app.timeline.explain = Some(ExplainView::Pending(at));
    }
    app.send(Command::Explain { request: id, at });
}

/// Opens the page on the range it shares with Measurements, with `at` selected and explained, and no workload filter
/// that could hide it: the link from Measurements' cursor readout (N25, DEC-214 SD10). Before item 297, the link
/// opened the page on the hour around the second instead.
pub fn open_second(app: &mut App, at: Timestamp) {
    app.timeline.workload = None;
    explain(app, at);
    app.page = crate::ui::app::Page::Timeline;
}

// ---------------------------------------------------------------------------------------------------------------
// Text

/// The label state of a wire state.
pub(crate) fn state_of(s: LabelState) -> State {
    match s {
        LabelState::Idle => State::Idle,
        LabelState::Limited => State::Limited,
        LabelState::Unconstrained => State::Unconstrained,
        LabelState::Capped => State::Capped,
    }
}

/// The label reason of a code name (`CAPPED_VSYNC`).
fn reason_by_name(code: &str) -> Option<LabelReason> {
    (1..=u8::MAX)
        .filter_map(LabelReason::from_code)
        .find(|r| r.name() == code)
}

/// The display name of a resource name from the collector and the code behind it: `CPU_ALL` → "CPU (all cores)",
/// `GPU 1002:7550` → "GPU AMD Radeon RX 9070" with the GPU named by the inventory (`devices`, BC-375), else
/// "GPU"; the name its lane has.
pub fn resource_text(code: &str, devices: &DeviceNames) -> (String, Option<String>) {
    glossary::share_name_with(&safe(code), devices)
}

/// The name of a resource lane, the one the lists use (LUI-39: the lanes had their own short names, "CPU (1T)"
/// beside "CPU (single thread)"), and its full name with the code for the hover text.
pub fn lane_name(code: &str) -> (String, String) {
    lane_name_with(code, &DeviceNames::default())
}

/// [`lane_name`] with the device named from the inventory (LUI-07): "GPU AMD Radeon RX 9070", as Advice and
/// Compare name it (`glossary::share_name_with`).
pub fn lane_name_with(code: &str, devices: &DeviceNames) -> (String, String) {
    let (display, hover) = glossary::share_name_with(&safe(code), devices);
    let full = match hover {
        Some(code) => format!("{display} ({code})"),
        None => display.clone(),
    };
    (display, full)
}

/// The names of the resource lanes `codes` (LUI-07): the glossary's name, and the instance the collector sends
/// ("GPU 1002:7550") where two lanes would read the same ("GPU" for the iGPU and the discrete GPU).
pub fn lane_names(codes: &[String]) -> Vec<String> {
    lane_names_with(codes, &DeviceNames::default())
}

/// [`lane_names`] with the devices named from the inventory: a GPU lane reads the GPU's name, so two GPUs the
/// inventory names need no PCI id. Network lanes that would read the same are numbered, "Network adapter 2": the
/// instance of their codes is the first digits of the adapter's GUID, no name (item 302, BC-2999). The number is the
/// adapter's place among the catalogue's adapters (`DeviceNames::adapter_number_by_code`), the one Measurements, the
/// score lanes and the Explain rows give it, when the catalogue tells it for each of those lanes; else their order
/// here.
pub fn lane_names_with(codes: &[String], devices: &DeviceNames) -> Vec<String> {
    let names: Vec<String> = codes.iter().map(|c| lane_name_with(c, devices).0).collect();
    let numbers: Vec<Option<usize>> = codes
        .iter()
        .map(|c| match c.split_once(' ') {
            Some(("NET", rest)) => devices.adapter_number_by_code(rest),
            _ => None,
        })
        .collect();
    names
        .iter()
        .zip(codes)
        .zip(&numbers)
        .enumerate()
        .map(|(i, ((name, code), number))| {
            let twice = names.iter().filter(|n| *n == name).count() > 1;
            match code.split_once(' ') {
                Some(("NET", _)) if twice => {
                    let by_catalogue = names
                        .iter()
                        .zip(&numbers)
                        .filter(|(n, _)| *n == name)
                        .all(|(_, k)| k.is_some());
                    let n = match number {
                        Some(k) if by_catalogue => *k,
                        _ => names.iter().take(i + 1).filter(|n| *n == name).count(),
                    };
                    format!("Network adapter {n}")
                }
                Some((_, instance)) if twice && !name.ends_with(instance) => {
                    format!("{name} {}", safe(instance))
                }
                _ => name.clone(),
            }
        })
        .collect()
}

/// The labels of the resource lanes `codes` (LD-08): [`lane_names_with`], with a disk the inventory names with its
/// drive letters by its letters and medium ("Disk D: (HDD)", `DeviceNames::disk_short`) instead of its model, which
/// is cut in the lane column ("Disk D: WDC WD80EAZZ…"); the lane's hover text keeps the full name. Disks that
/// would share a label keep their full names.
pub fn lane_labels_with(codes: &[String], devices: &DeviceNames) -> Vec<String> {
    let names = lane_names_with(codes, devices);
    let short: Vec<Option<String>> = codes
        .iter()
        .map(|c| {
            let (head, model) = c.split_once(' ')?;
            let s = (head == "DISK").then(|| devices.disk_short(&safe(model)))??;
            s.contains(':').then_some(s)
        })
        .collect();
    names
        .into_iter()
        .zip(&short)
        .map(|(name, s)| match s {
            Some(s) if short.iter().filter(|o| o.as_ref() == Some(s)).count() == 1 => s.clone(),
            _ => name,
        })
        .collect()
}

/// The state of a run: "GPU limited", "Capped (vsync)", "Idle".
pub fn state_text(run: &TimelineRun, devices: &DeviceNames) -> String {
    let state = state_of(run.state);
    match (state, &run.limiter) {
        (State::Limited, Some(l)) => format!("{} limited", resource_text(l.as_str(), devices).0),
        _ => glossary::state_with_reason(
            state,
            run.reason.as_ref().and_then(|r| reason_by_name(r.as_str())),
        ),
    }
}

/// The workload of a run or a filter ("Game"; "No workload" without one).
pub fn workload_text(code: Option<u8>) -> String {
    code.map_or_else(|| "No workload".to_owned(), glossary::workload_code)
}

/// "high confidence (86 %)" (no-break space before the sign), after a comma, so that the percentage is not read
/// as a load (LUI-33); `None` without a confidence.
pub fn confidence_text(c: Option<f32>, p: &FormatProfile) -> Option<String> {
    c.map(|c| glossary::confidence_phrase(f64::from(c), &percent(p, f64::from(c) * 100.0)))
}

/// The limit of a run with its confidence, the one wording of every line that shows both (DEC-128):
/// "Limited by: CPU (single thread), high confidence (76 %)", "Not limited (idle), high confidence (75 %)",
/// "Capped by vsync".
pub fn limit_text(run: &TimelineRun, p: &FormatProfile, devices: &DeviceNames) -> String {
    let state = state_of(run.state);
    let limiter = match (state, &run.limiter) {
        (State::Limited, Some(l)) => Some(resource_text(l.as_str(), devices).0),
        _ => None,
    };
    let reason = run.reason.as_ref().and_then(|r| reason_by_name(r.as_str()));
    glossary::with_confidence(
        glossary::limit_phrase(state, reason, limiter.as_deref()),
        confidence_text(run.confidence, p),
    )
}

/// What the process shares of an episode on `resource` measure (the collector ranks the processes by their use of
/// the episode's resource; a session's by CPU time): "CPU time", "GPU use".
pub fn top_noun(resource: &str) -> &'static str {
    use perfy_analyze::score::ResourceKind as K;
    let head = resource.split(' ').next().unwrap_or_default();
    match glossary::resource_by_name(head) {
        Some(K::CpuAll | K::MemBw) => "CPU time",
        Some(K::Cpu1T) => "busiest thread",
        Some(K::Mem | K::Commit) => "private memory",
        Some(K::Gpu) => "GPU use",
        Some(K::Vram) => "VRAM",
        Some(K::Disk) => "disk I/O",
        Some(K::Net) | None => "share",
    }
}

/// What a session's process shares measure.
pub const SESSION_TOP: &str = "CPU time";

/// A time of the page: with its date when `dated`.
fn when(p: &FormatProfile, t: Timestamp, dated: bool) -> String {
    if dated { p.date_time(t) } else { p.time(t) }
}

/// "13:00:00–13:22:41": the first and the last second of `[from, to)`, joined by an en dash; one second alone,
/// "13:00:00" (LUI-58).
pub fn span_text(p: &FormatProfile, from: Timestamp, to: Timestamp, dated: bool) -> String {
    let last = Timestamp::from_micros((to.micros() - SECOND_US).max(from.micros()));
    if last <= from {
        return when(p, from, dated);
    }
    format!("{}\u{2013}{}", when(p, from, dated), when(p, last, dated))
}

/// Whether the times of `reply` need their date: its range covers more than one local day.
fn dated(p: &FormatProfile, from: Timestamp, to: Timestamp) -> bool {
    p.date(from) != p.date(Timestamp::from_micros(to.micros() - SECOND_US))
}

/// A tag in words (analytics.md §6, LUI-37): "paging" → "hard page faults"; a code this build does not know with
/// its underscores as spaces. A parked group (`parked_ccd`) reads "CCD parked" on a CPU whose groups are CCDs,
/// and without CPU facts, else "cores parked" (CP2-11 G1, cpu-support.md §5.3: no "CCD" on Intel).
pub fn tag_name(code: &str, cpu: &CpuFacts) -> String {
    let words = match code {
        "ppt_limit" => "CPU at its PPT power limit",
        "tdc_limit" => "CPU at its TDC current limit",
        "edc_limit" => "CPU at its EDC current limit",
        "probable_power_limit" => "CPU probably at its power limit",
        "thermal_limit" => "CPU at its temperature limit",
        "clock_deficit" => "CPU clock below its usual",
        "parked_ccd" if cpu.kind(0, 0) != GroupKind::Ccd => "cores parked",
        "parked_ccd" => "CCD parked",
        "thread_pool" => "thread pool at full load",
        "bg_spinner" => "background thread at full load",
        "x3d_misplaced" => "game off the V-Cache CCD",
        "ecore_misplaced" => "game running on E-cores",
        "ccd_split_game" => "game spread over several CCDs",
        "pl1_limit" => "CPU at its PL1 power limit",
        "pl2_limit" => "CPU at its PL2 power limit",
        "current_limit" => "CPU at its current limit",
        "prochot" => "CPU slowed from outside (PROCHOT)",
        // DEC-172: what a rendering second ran on.
        "render_cpu" => "CPU render",
        "render_gpu" => "GPU render",
        "render_hwenc" => "hardware video encoder",
        "paging" => "hard page faults",
        "compression_growth" => "memory compression growing",
        "standby_depleted" => "standby memory used up",
        "commit_high" => "commit charge near its limit",
        "pagefile_grew" => "page file grew",
        "vm_at_cap" => "virtual machine at its memory cap",
        "power" => "GPU at its power limit",
        "thermal" => "GPU at its temperature limit",
        "stutter" => "stutter",
        "encoder_bound" => "video encoder at full load",
        "vram_bw" => "VRAM bandwidth high",
        "vsync_quantised" => "frame rate held to vsync steps",
        "vram_full" => "VRAM nearly full",
        "spill" => "VRAM spilling to system memory",
        "smr_cliff" => "SMR drive write slowdown",
        "stutter_disk" => "stutter with slow disk reads",
        "nvme_thermal" => "NVMe drive throttling",
        "retrans" => "network retransmissions",
        "wifi_degraded" => "Wi-Fi signal degraded",
        "wan_bound" => "internet connection at capacity",
        "air_link" => "VR over Wi-Fi",
        // AI inference (ai-inference.md section 4).
        "offload" => "AI model partly in system memory",
        "prefill" => "AI prompt processing",
        "generate" => "AI token generation",
        "wrong_gpu" => "AI model on the integrated GPU",
        "vram_taken" => "VRAM held by other programs",
        "kv_growth" => "AI context cache growing",
        "cpu_split" => "AI layers on every CPU core",
        // Item 411: the graphics card's cooling and PCIe link.
        "gpu_hw_thermal" => "GPU clock cut for heat",
        "gpu_fan_stopped" => "GPU fan stopped at its temperature limit",
        "gpu_hot_gap" => "GPU hotspot far above its edge temperature",
        "pcie_slow" => "GPU link below its capability",
        other => return safe(other).replace('_', " "),
    };
    words.to_owned()
}

/// Tag codes in words, joined: "hard page faults, stutter".
fn tags_text(tags: &[perfy_wire::timeline::Name], cpu: &CpuFacts) -> String {
    tags.iter()
        .map(|t| tag_name(t.as_str(), cpu))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `text` with its first letter in upper case (a lane name).
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// The longest run of hexadecimal digits an image name shows whole; a longer one (a build hash) keeps
/// [`HEX_KEPT`] digits and "…" (LUI-59).
pub const HEX_RUN_MAX: usize = 12;
/// The digits kept of a longer hexadecimal run.
const HEX_KEPT: usize = 8;

/// An image name as the lists show it: a hexadecimal run longer than [`HEX_RUN_MAX`] digits is cut to its first
/// [`HEX_KEPT`] and "…" ("perfy_store-e25bb0d3e6602fa1.exe" → "perfy_store-e25bb0d3….exe"); the full name is in
/// the hover text.
pub fn image_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.chars().count() > HEX_RUN_MAX {
            out.extend(run.chars().take(HEX_KEPT));
            out.push('\u{2026}');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in name.chars() {
        if c.is_ascii_hexdigit() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// "Limited by: GPU 62 %, CPU 13 %, Disk 2 % of the time, and 2 more": the shown `limiters` of a session of `all`
/// limiters (item 458 (e): the shares are of its time; item 470: the ones past [`MAX_SHARES`] are counted).
fn limited_by(limiters: &[String], all: usize) -> String {
    let mut text = format!("Limited by: {} of the time", limiters.join(", "));
    let more = all.saturating_sub(limiters.len());
    if more > 0 {
        text.push_str(&format!(", and {more} more"));
    }
    text
}

/// "cl.exe 27 %, link.exe under 1 %": the first programs of `shares`, each with its share of the whole resource (the
/// rule of [`listed`] over the programs named, the others being part of the rest).
pub(crate) fn shares_text(shares: &[Share], p: &FormatProfile) -> String {
    let named = shares.get(..MAX_SHARES).unwrap_or(shares);
    let parts: Vec<f64> = named.iter().map(|s| f64::from(s.share)).collect();
    named
        .iter()
        .zip(listed(&parts, 1.0, Digits::Whole))
        .map(|(s, share)| format!("{} {}", image_name(&safe(&s.name.0)), p.share(share)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The limiters of a session with their shares of its `seconds` (the rule of [`listed`]: they add up to 100 % when they
/// limited every second of it, and to less otherwise), a limiter without a second left out.
pub(crate) fn limiter_shares(limiters: &[NameSeconds], seconds: u32) -> Vec<(&NameSeconds, Shown)> {
    let parts: Vec<f64> = limiters.iter().map(|l| f64::from(l.seconds)).collect();
    limiters
        .iter()
        .zip(listed(&parts, f64::from(seconds), Digits::Whole))
        .filter(|(_, share)| !share.is_zero())
        .collect()
}

/// "GPU 62 %", "CPU (single thread) under 1 %".
pub(crate) fn limiter_text(
    limiter: &NameSeconds,
    share: Shown,
    p: &FormatProfile,
    devices: &DeviceNames,
) -> String {
    format!(
        "{} {}",
        resource_text(limiter.name.as_str(), devices).0,
        p.share(share)
    )
}

/// [`limited_by`] of a session: its first [`MAX_SHARES`] limiters and the count of the others; `None` without one.
fn session_limited_by(s: &SessionLine, p: &FormatProfile, devices: &DeviceNames) -> Option<String> {
    let limiters = limiter_shares(&s.limiters, s.seconds);
    let shown: Vec<String> = limiters
        .iter()
        .take(MAX_SHARES)
        .map(|(l, share)| limiter_text(l, *share, p, devices))
        .collect();
    (!shown.is_empty()).then(|| limited_by(&shown, limiters.len()))
}

/// The full names of the shown shares that [`image_name`] shortened, for the hover text; `None` when none was.
fn full_names(shares: &[Share]) -> Option<String> {
    let cut: Vec<String> = shares
        .iter()
        .take(MAX_SHARES)
        .map(|s| safe(&s.name.0))
        .filter(|n| image_name(n) != *n)
        .collect();
    (!cut.is_empty()).then(|| format!("Full names: {}", cut.join(", ")))
}

/// The optional fields of a run after its limit, one per entry (DEC-128): "Labelled: 59 s", "Also on: GPU",
/// "Tags: stutter".
fn run_extras(run: &TimelineRun, devices: &DeviceNames) -> Vec<String> {
    let len = run.to.micros_since(run.from) / SECOND_US;
    let mut fields = Vec::new();
    if i64::from(run.seconds) < len {
        fields.push(format!("Labelled: {}\u{a0}s", run.seconds));
    }
    if !run.also_on.is_empty() {
        let on: Vec<String> = run
            .also_on
            .iter()
            .map(|n| resource_text(n.as_str(), devices).0)
            .collect();
        fields.push(format!("Also on: {}", on.join(", ")));
    }
    if !run.tags.is_empty() {
        fields.push(format!("Tags: {}", tags_text(&run.tags, devices.cpu())));
    }
    fields
}

/// A run as a hover block, one field per line (DEC-128): "13:00:00\–13:22:41 (22 min 42 s)",
/// "Workload: Gaming", "Limited by: GPU, high confidence (86 %)", "Tags: ...".
pub fn run_lines(
    run: &TimelineRun,
    p: &FormatProfile,
    dated: bool,
    devices: &DeviceNames,
) -> Vec<String> {
    let len = run.to.micros_since(run.from) / SECOND_US;
    let mut lines = vec![
        format!(
            "{} ({})",
            span_text(p, run.from, run.to, dated),
            p.duration(len as f64)
        ),
        // Item 458 (b): "No workload" alone, not "Workload: No workload".
        run.workload.map_or_else(
            || workload_text(None),
            |w| format!("Workload: {}", workload_text(Some(w))),
        ),
        limit_text(run, p, devices),
    ];
    lines.extend(run_extras(run, devices));
    lines
}

/// The hover block of `run` on the Workload lane, where its segment `stretch` may hold the touching runs of its
/// workload (item 313): when the segment is longer than the run, the workload line gives the segment's span and
/// length, "Workload: Compiling, 13:00:00\–13:10:00 (10 min 00 s)", and the first line keeps the run's own.
fn stretch_lines(
    run: &TimelineRun,
    stretch: Option<&Segment>,
    p: &FormatProfile,
    dated: bool,
    devices: &DeviceNames,
) -> Vec<String> {
    let mut lines = run_lines(run, p, dated, devices);
    let (Some(w), Some(s)) = (run.workload, stretch) else {
        return lines;
    };
    let (from, to) = (Timestamp::from_micros(s.from), Timestamp::from_micros(s.to));
    if (from, to) == (run.from, run.to) || to <= from {
        return lines;
    }
    let len = to.micros_since(from) / SECOND_US;
    if let Some(line) = lines.get_mut(1) {
        *line = format!(
            "Workload: {}, {} ({})",
            workload_text(Some(w)),
            span_text(p, from, to, dated),
            p.duration(len as f64)
        );
    }
    lines
}

/// The line of the merged Workload segment `stretch` that holds `strip` (item 313), when it spans more than the strip:
/// "Mostly Compiling, 13:00\–15:00 (2 h 00 min)", each strip of it being led by that workload. None for a segment no
/// longer than the strip, one without a name, or none.
fn bin_stretch_line(
    strip: &Strip,
    stretch: Option<&Segment>,
    p: &FormatProfile,
    dated: bool,
) -> Option<String> {
    let s = stretch?;
    let name = s.text.as_deref()?;
    let (from, to) = (Timestamp::from_micros(s.from), Timestamp::from_micros(s.to));
    if (from, to) == (strip.from, strip.to) || to <= from {
        return None;
    }
    let len = to.micros_since(from) / SECOND_US;
    Some(format!(
        "Mostly {name}, {} ({})",
        span_text(p, from, to, dated),
        p.duration(len as f64)
    ))
}

/// An episode: "Limited by: CPU (all cores), high confidence (79 %) \· 02:01:00\–02:02:59 \· 2 min 00 s \·
/// sustained \· Workload: Compiling \· Tags: ... \· Top CPU time: cl.exe 27 %".
pub fn episode_text(
    e: &EpisodeLine,
    p: &FormatProfile,
    dated: bool,
    devices: &DeviceNames,
) -> String {
    let end = if e.end > e.start {
        e.end
    } else {
        Timestamp::from_micros(e.start.micros() + SECOND_US)
    };
    let limit = glossary::with_confidence(
        format!(
            "Limited by: {}",
            resource_text(e.resource.as_str(), devices).0
        ),
        confidence_text(Some(e.confidence), p),
    );
    let mut parts = vec![
        limit,
        span_text(p, e.start, end, dated),
        p.duration(end.micros_since(e.start) as f64 / 1e6),
    ];
    if e.sustained {
        parts.push("sustained".to_owned());
    }
    if let Some(w) = e.workload {
        parts.push(format!("Workload: {}", workload_text(Some(w))));
    }
    if !e.tags.is_empty() {
        parts.push(format!("Tags: {}", tags_text(&e.tags, devices.cpu())));
    }
    if !e.top.is_empty() {
        parts.push(format!(
            "Top {}: {}",
            top_noun(e.resource.as_str()),
            shares_text(&e.top, p)
        ));
    }
    parts.join(FIELD_SEP)
}

/// A session: "Compiling \· 02:01:00\–02:02:59 \· 2 min 00 s \· Limited by: CPU (all cores) 97 % \· Top CPU
/// time: cl.exe 27 %". The length is the span's; when fewer of its seconds carry the workload, their time follows:
/// "7 min 54 s (7 min 08 s as Gaming)" (BC-328: the labelled seconds were shown as the span's length).
pub fn session_text(
    s: &SessionLine,
    p: &FormatProfile,
    dated: bool,
    devices: &DeviceNames,
) -> String {
    let end = if s.end > s.start {
        s.end
    } else {
        Timestamp::from_micros(s.start.micros() + SECOND_US)
    };
    let span = end.micros_since(s.start) / SECOND_US;
    let workload = workload_text(Some(s.workload));
    let mut length = p.duration(span as f64);
    if i64::from(s.seconds) < span {
        length.push_str(&format!(
            " ({} as {workload})",
            p.duration(f64::from(s.seconds))
        ));
    }
    let mut parts = vec![workload, span_text(p, s.start, end, dated), length];
    // Item 458 (e): the shares are of the session's time; item 470: the others are counted, not dropped.
    parts.extend(session_limited_by(s, p, devices));
    if !s.top.is_empty() {
        parts.push(format!("Top {SESSION_TOP}: {}", shares_text(&s.top, p)));
    }
    if let (Some(p50), Some(p1)) = (s.fps_p50, s.fps_p1) {
        parts.push(format!(
            "Frame rate: median {}, 1\u{a0}% low {}",
            with_unit(&p.number(f64::from(p50), 0), "fps"),
            with_unit(&p.number(f64::from(p1), 0), "fps")
        ));
    }
    parts.join(FIELD_SEP)
}

/// The pieces of the reply's range up to `to`: its runs and the gaps between them.
fn pieces(reply: &TimelineReply, to: Timestamp) -> Vec<lanes::Piece> {
    let spans: Vec<(i64, i64)> = reply
        .runs
        .iter()
        .map(|r| (r.from.micros(), r.to.micros()))
        .collect();
    lanes::cover((reply.from.micros(), to.min(reply.to).micros()), &spans)
}

/// The gaps of a reply: the parts of its range no run covers.
pub fn gap_count(reply: &TimelineReply) -> usize {
    pieces(reply, reply.to)
        .iter()
        .filter(|p| p.span.is_none())
        .count()
}

/// The share key of a run inside its workload: the text of its limit and, for a limiting resource, its code (the
/// colour of the bar).
pub(crate) fn share_key(run: &TimelineRun, devices: &DeviceNames) -> (String, Option<String>) {
    match (state_of(run.state), &run.limiter) {
        (State::Limited, Some(l)) => (
            format!("Limited by {}", resource_text(l.as_str(), devices).0),
            Some(l.as_str().to_owned()),
        ),
        (s, _) => (
            glossary::limit_phrase(
                s,
                run.reason.as_ref().and_then(|r| reason_by_name(r.as_str())),
                None,
            ),
            None,
        ),
    }
}

/// A workload, its labelled seconds and the seconds of each limiter or state within it.
type Group = (Option<u8>, u64, Vec<((String, Option<String>), u64)>);

/// One row of the visible period: "Limited by GPU · 93 %".
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodRow {
    pub text: String,
    /// The share of the workload's seconds, 0 to 1 (the length of the row's bar).
    pub share: f64,
    /// The code of the limiting resource; none for a state (a neutral bar).
    pub resource: Option<String>,
}

/// A workload of the visible period: "Gaming · 1 h 00 min (62 %)" and its rows, the largest share first.
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodWorkload {
    pub heading: String,
    pub rows: Vec<PeriodRow>,
}

/// The visible period as a block (DEC-128): a heading "Visible period (1 h 00 min)", a sub-heading per workload by
/// time, a row per limiter or state by share, and the closing line "19 episodes · Not recorded: 2 gaps (3 min 00 s)".
/// The workloads' shares add up to 100 % ([`listed`]), and so do the shares of each workload's rows, a limiter with the
/// figure it has in the session's line and on Sessions & events ([`one_list`]); a share above zero that rounds to zero
/// reads "under 1 %" (item 623, A-08; LUI-39 left it out).
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodBlock {
    pub heading: String,
    pub workloads: Vec<PeriodWorkload>,
    pub footer: String,
}

pub fn period_block(reply: &Answered, p: &FormatProfile, devices: &DeviceNames) -> PeriodBlock {
    let total: u64 = reply.runs.iter().map(|r| u64::from(r.seconds)).sum();
    let length = reply.to.micros_since(reply.from) as f64 / 1e6;
    // Item 531: the seconds whose stored labels were not read are not gaps; the line counts them apart.
    let parts = gap_parts(reply);
    let gaps: Vec<(i64, i64)> = parts
        .iter()
        .filter(|(_, _, not_read)| !not_read)
        .map(|(a, b, _)| (*a, *b))
        .collect();
    let gap_seconds: i64 = gaps.iter().map(|(a, b)| (b - a) / SECOND_US).sum();
    let not_read_seconds: i64 = parts
        .iter()
        .filter(|(_, _, not_read)| *not_read)
        .map(|(a, b, _)| (b - a) / SECOND_US)
        .sum();
    let not_read = if not_read_seconds > 0 {
        format!(
            "{FIELD_SEP}{NOT_READ_LANE}: {}",
            p.duration(not_read_seconds as f64)
        )
    } else {
        String::new()
    };
    let episodes = reply.episodes.len() + reply.episodes_left_out as usize;
    let s = if episodes == 1 { "" } else { "s" };
    let footer = if reply.workload.is_some() {
        // H3-01 (BC-1056): under a workload filter the uncovered time is the filter's, not missing data.
        format!(
            "{episodes} episode{s}{FIELD_SEP}Filtered out: {}{not_read}",
            p.duration(gap_seconds as f64)
        )
    } else {
        format!(
            "{episodes} episode{s}{FIELD_SEP}Not recorded: {} gap{} ({}){not_read}",
            gaps.len(),
            if gaps.len() == 1 { "" } else { "s" },
            p.duration(gap_seconds as f64)
        )
    };
    // Item 623 (A-07): the workloads' shares are of the runs' seconds; a range with fewer states that base, so that
    // "6 min 51 s (60 %)" under "15 min 00 s" is not read as a share of the range. Review 623: under a workload filter
    // the runs hold that workload's seconds only (the others are filtered out, not unlabelled), and seconds whose
    // stored labels were not read were labelled: the base says which.
    let heading = if total > 0 && (total as f64) < length - 0.5 {
        let base = match reply.workload {
            Some(w) => format!("of {}", workload_text(Some(w))),
            None if not_read_seconds > 0 => "labelled and read".to_owned(),
            None => "labelled".to_owned(),
        };
        format!(
            "Visible period ({}, {} {base})",
            p.duration(length),
            p.duration(total as f64)
        )
    } else {
        format!("Visible period ({})", p.duration(length))
    };
    if total == 0 {
        return PeriodBlock {
            heading,
            workloads: Vec::new(),
            footer,
        };
    }
    // (workload, its seconds, [(key, seconds)]) in order of first appearance, then by seconds.
    let mut groups: Vec<Group> = Vec::new();
    for run in &reply.runs {
        let n = u64::from(run.seconds);
        let at = match groups.iter().position(|g| g.0 == run.workload) {
            Some(i) => i,
            None => {
                groups.push((run.workload, 0, Vec::new()));
                groups.len().saturating_sub(1)
            }
        };
        let Some(group) = groups.get_mut(at) else {
            continue;
        };
        group.1 += n;
        let key = share_key(run, devices);
        match group.2.iter_mut().find(|(k, _)| *k == key) {
            Some((_, s)) => *s += n,
            None => group.2.push((key, n)),
        }
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.1));
    let parts: Vec<f64> = groups.iter().map(|g| g.1 as f64).collect();
    let workloads = groups
        .iter_mut()
        .zip(listed(&parts, total as f64, Digits::Whole))
        .filter(|(_, share)| !share.is_zero())
        .map(|((w, seconds, keys), share)| {
            keys.sort_by_key(|k| std::cmp::Reverse(k.1));
            let parts: Vec<(f64, bool)> = keys
                .iter()
                .map(|((_, limiter), s)| (*s as f64, limiter.is_some()))
                .collect();
            // Item 470 (review 447, A2-02): one row per share above zero, as ui.md says (it kept 3 and dropped the
            // others without a count).
            let rows = keys
                .iter()
                .zip(one_list(&parts, *seconds as f64, Digits::Whole))
                .filter(|(_, share)| !share.is_zero())
                .map(|(((text, resource), s), share)| PeriodRow {
                    text: format!("{text}{FIELD_SEP}{}", p.share(share)),
                    share: *s as f64 / *seconds as f64,
                    resource: resource.clone(),
                })
                .collect();
            PeriodWorkload {
                heading: format!(
                    "{}{FIELD_SEP}{} ({})",
                    workload_text(*w),
                    p.duration(*seconds as f64),
                    p.share(share)
                ),
                rows,
            }
        })
        .collect();
    PeriodBlock {
        heading,
        workloads,
        footer,
    }
}

/// The block's texts, one per line: heading, each workload and its rows, the footer.
pub fn period_lines(block: &PeriodBlock) -> Vec<String> {
    let mut lines = vec![block.heading.clone()];
    for w in &block.workloads {
        lines.push(w.heading.clone());
        lines.extend(w.rows.iter().map(|r| r.text.clone()));
    }
    lines.push(block.footer.clone());
    lines
}

/// Draws the visible period: each line its own AccessKit node, "Visible period", "Visible period workload n",
/// "Visible period row n.m" and "Visible period summary", with a small bar beside each row.
fn period_widget(ui: &mut egui::Ui, block: &PeriodBlock) {
    let colours = Colours::of(ui);
    widgets::named_value(ui, "Visible period", &block.heading, true);
    for (i, w) in block.workloads.iter().enumerate() {
        widgets::named_value(
            ui,
            &format!("Visible period workload {}", i + 1),
            &w.heading,
            true,
        );
        for (k, r) in w.rows.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                period_bar(ui, r, &colours);
                widgets::named_value(
                    ui,
                    &format!("Visible period row {}.{}", i + 1, k + 1),
                    &r.text,
                    false,
                );
            });
        }
    }
    widgets::named_value(ui, "Visible period summary", &block.footer, false);
}

/// The bar of a row, 80 points for the whole workload, neutral for a state.
fn period_bar(ui: &mut egui::Ui, row: &PeriodRow, colours: &Colours) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(80.0, 6.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let text = ui.visuals().text_color();
        ui.painter()
            .rect_filled(rect, 1.0, text.gamma_multiply(0.15));
        let mut filled = rect;
        filled.set_width(rect.width() * row.share.clamp(0.0, 1.0) as f32);
        let fill = row
            .resource
            .as_deref()
            .map_or(text.gamma_multiply(0.6), |code| colours.resource(code));
        ui.painter().rect_filled(filled, 1.0, fill);
    }
}

/// The run that holds the second `t`.
pub fn run_at(reply: &TimelineReply, t: Timestamp) -> Option<&TimelineRun> {
    reply.runs.iter().find(|r| r.from <= t && t < r.to)
}

/// Whether the second `t` lies in `[start, end)`, the end being exclusive as everywhere on the wire; a span that
/// ends where it starts holds its own second (an episode of one second).
fn within(start: Timestamp, end: Timestamp, t: Timestamp) -> bool {
    let end = end.max(Timestamp::from_micros(
        start.micros().saturating_add(SECOND_US),
    ));
    start <= t && t < end
}

/// The episode of the limiter of the run at `t` that holds the second `t` (the latest to start when the reply holds
/// two); `None` when the run is not limited or no episode of its limiter covers `t`. Episodes are per resource and
/// overlap: the GPU's and the VRAM's run side by side (BC-2958).
pub fn limiter_episode_at(reply: &TimelineReply, t: Timestamp) -> Option<&EpisodeLine> {
    let run = run_at(reply, t).filter(|r| state_of(r.state) == State::Limited)?;
    let limiter = run.limiter.as_ref()?;
    reply
        .episodes
        .iter()
        .filter(|e| e.resource == *limiter && within(e.start, e.end, t))
        .max_by_key(|e| e.start)
}

/// The episode that holds the second `t`: the limiter's ([`limiter_episode_at`]). A limited second without an
/// episode of its limiter has none, so that another resource's episode is never shown as the limiter's (BC-2958);
/// a second that is not limited (capped, not limited, idle) or that no run covers takes the latest to start of the
/// episodes that hold it.
pub fn episode_at(reply: &TimelineReply, t: Timestamp) -> Option<&EpisodeLine> {
    let limited = run_at(reply, t).is_some_and(|r| state_of(r.state) == State::Limited);
    if limited {
        return limiter_episode_at(reply, t);
    }
    reply
        .episodes
        .iter()
        .filter(|e| within(e.start, e.end, t))
        .max_by_key(|e| e.start)
}

/// The session that holds the second `t` (the latest to start).
fn session_at(reply: &TimelineReply, t: Timestamp) -> Option<&SessionLine> {
    reply
        .sessions
        .iter()
        .filter(|s| within(s.start, s.end, t))
        .max_by_key(|s| s.start)
}

/// The label of the second `t`: "Game \· Limited by: GPU, high confidence (86 %)".
fn label_at(
    reply: &TimelineReply,
    t: Timestamp,
    p: &FormatProfile,
    devices: &DeviceNames,
) -> Option<String> {
    run_at(reply, t).map(|r| {
        format!(
            "{}{FIELD_SEP}{}",
            workload_text(r.workload),
            limit_text(r, p, devices)
        )
    })
}

/// The gap of the reply's range that holds the second `t` (no run covers it): from the end of the run before to
/// the start of the run after, or the range's edges. Item 618: none in the pending end of the range, which ends the
/// gap before it.
pub fn gap_at(reply: &Answered, t: Timestamp) -> Option<(Timestamp, Timestamp)> {
    let end = reply.labelled_to();
    if t < reply.from || t >= end || run_at(reply, t).is_some() {
        return None;
    }
    let from = reply
        .runs
        .iter()
        .filter(|r| r.to <= t)
        .map(|r| r.to)
        .max()
        .unwrap_or(reply.from);
    let to = reply
        .runs
        .iter()
        .filter(|r| r.from > t)
        .map(|r| r.from)
        .min()
        .unwrap_or(end);
    Some((from, to))
}

/// The one line of a second inside a gap, instead of a list of absent fields: "Not recorded: no data from the Perfy
/// service (not running, asleep, recording stopped or without sensors) · 17:00:00–17:09:59 (10 min 00 s)". The wire
/// carries no cause; a gap that reaches into the current stop of recording (`stopped`: since when, from the service's
/// settings, #88) says so: "Not recorded: recording stopped in Settings since ...".
pub fn gap_text(
    p: &FormatProfile,
    (from, to): (Timestamp, Timestamp),
    dated: bool,
    stopped: Option<Timestamp>,
) -> String {
    let cause = match stopped {
        Some(since) if since < to => format!("recording stopped in Settings since {}", when(p, since, true)),
        _ => "no data from the Perfy service (not running, asleep, recording stopped or without sensors)".to_owned(),
    };
    format!(
        "Not recorded: {cause}{FIELD_SEP}{} ({})",
        span_text(p, from, to, dated),
        p.duration(to.micros_since(from) as f64 / 1e6)
    )
}

/// H3-01 (BC-1056): the one line of a second no run covers while the reply is filtered to one workload: the
/// service sends only that workload's runs, so the second is recorded time of another workload, idle time or a
/// gap, not shown by the filter: "Filtered out (Compiling only): time of other workloads, idle time or no data ·
/// 17:00:00–17:09:59 (10 min 00 s)". The reply's note holds the exact time of the other workloads.
pub fn filtered_text(
    p: &FormatProfile,
    workload: u8,
    (from, to): (Timestamp, Timestamp),
    dated: bool,
) -> String {
    format!(
        "Filtered out ({} only): time of other workloads, idle time or no data{FIELD_SEP}{} ({})",
        workload_text(Some(workload)),
        span_text(p, from, to, dated),
        p.duration(to.micros_since(from) as f64 / 1e6)
    )
}

/// The line of a second no run covers: "Not recorded" without a filter, "Filtered out" under one.
pub fn uncovered_text(
    reply: &TimelineReply,
    p: &FormatProfile,
    span: (Timestamp, Timestamp),
    dated: bool,
    stopped: Option<Timestamp>,
) -> String {
    match reply.workload {
        Some(w) => filtered_text(p, w, span, dated),
        None => gap_text(p, span, dated, stopped),
    }
}

/// Item 618: the words of a second in the end of a range that the classifier had not labelled, or the service not
/// stored, when the answer came ("not stored yet" holds for both). Its promises are those of the cache: the range is
/// asked once more when the latest live label is [`cache::AGAIN_AFTER_US`] past its end (or the label goes stale),
/// and the answer of that ask has no pending end, so the seconds it still lacks read as "Not recorded" (review 618;
/// `cache::tests::a_pending_end_is_asked_once_more_once_labelled`).
pub const NOT_LABELLED_TEXT: &str = "Not stored yet: Perfy labels and stores each second a few seconds after it. \
     This page will ask for these seconds again once Perfy has labelled the end of this range, and will show those \
     still missing then as Not recorded";

/// Item 618: the one line of a second in the pending end `(from, to)` of a range: "Not stored yet: ... ·
/// 17:14:57–17:15:00 (3 s)".
pub fn not_labelled_text(
    p: &FormatProfile,
    (from, to): (Timestamp, Timestamp),
    dated: bool,
) -> String {
    format!(
        "{NOT_LABELLED_TEXT}{FIELD_SEP}{} ({})",
        span_text(p, from, to, dated),
        p.duration(to.micros_since(from) as f64 / 1e6)
    )
}

/// Item 531: the words of a second whose stored labels the service could not read (a block that does not decode, in
/// place or moved to quarantine): its labels were recorded, so it is not a gap.
pub const BLOCK_NOT_READ_TEXT: &str = "Not read: the stored labels of this block do not decode";

/// Item 531: the one line of a second inside a not-read span `(from, to)`: "Not read: the stored labels of this block do
/// not decode · 17:00:00–17:09:59 (10 min 00 s)".
pub fn not_read_text(p: &FormatProfile, (from, to): (Timestamp, Timestamp), dated: bool) -> String {
    format!(
        "{BLOCK_NOT_READ_TEXT}{FIELD_SEP}{} ({})",
        span_text(p, from, to, dated),
        p.duration(to.micros_since(from) as f64 / 1e6)
    )
}

/// The line of the second `at` when no run covers it: in the pending end of the range (item 618), [`not_labelled_text`];
/// inside a not-read span (item 531, BC-132), [`not_read_text`] of the span's part within the gap, whatever the
/// workload filter; else [`uncovered_text`] of its gap. `None` outside the reply's range or on a run.
pub fn uncovered_line(
    reply: &Answered,
    p: &FormatProfile,
    at: Timestamp,
    dated: bool,
    stopped: Option<Timestamp>,
) -> Option<String> {
    if let Some(span) = reply.pending_at(at) {
        return Some(not_labelled_text(p, span, dated));
    }
    let gap = gap_at(reply, at)?;
    Some(match reply.not_read_at(at) {
        Some((a, b)) => not_read_text(p, (a.max(gap.0), b.min(gap.1)), dated),
        None => uncovered_text(reply, p, recorded_gap(reply, gap, at), dated, stopped),
    })
}

/// Review 531-tests-1: the part of `gap` that holds the second `at` outside every not-read span: from the end of the
/// span before `at` to the start of the span after it, within the gap, as the lane draws it ([`gap_parts`]) and the
/// visible period counts it, so that the gap's line names neither the not-read seconds nor their length.
fn recorded_gap(
    reply: &Answered,
    (from, to): (Timestamp, Timestamp),
    at: Timestamp,
) -> (Timestamp, Timestamp) {
    let i = reply.not_read.partition_point(|s| s.1 <= at);
    let before = i
        .checked_sub(1)
        .and_then(|j| reply.not_read.get(j))
        .map_or(from, |s| s.1.max(from));
    let after = reply
        .not_read
        .get(i)
        .map_or(to, |s| s.0.min(to))
        .max(before);
    (before, after)
}

/// The cursor's text, also the accessible value of the lanes: "13:41:07: Game \· Limited by: GPU, high confidence (86 %)".
pub fn cursor_text(
    reply: &Answered,
    cursor: Option<Timestamp>,
    p: &FormatProfile,
    devices: &DeviceNames,
    stopped: Option<Timestamp>,
) -> String {
    let Some(t) = cursor else {
        return "No second selected".to_owned();
    };
    let at = when(p, t, dated(p, reply.from, reply.to));
    match label_at(reply, t, p, devices) {
        Some(l) => format!("{at}: {l}"),
        None => match uncovered_line(reply, p, t, dated(p, reply.from, reply.to), stopped) {
            Some(line) => format!("{at}: {line}"),
            None => format!("{at}: not recorded"),
        },
    }
}

/// The range line (UIR-42, UIR-D17): "2026-10-06 13:00:00 to 14:00:00 (1 h 00 min), UTC+02:00, per second".
pub fn range_text(
    p: &FormatProfile,
    (from, to): (Timestamp, Timestamp),
    per: TimelinePer,
) -> String {
    let end = if p.date(from) == p.date(to) {
        p.time(to)
    } else {
        p.date_time(to)
    };
    let (a, b) = (p.offset_label(from), p.offset_label(to));
    let offset = if a == b { a } else { format!("{a} to {b}") };
    let per = match per {
        TimelinePer::Second => "per second",
        TimelinePer::Minute => "per minute",
    };
    format!(
        "{} to {end} ({}), {offset}, {per}",
        p.date_time(from),
        p.duration(to.micros_since(from) as f64 / 1e6)
    )
}

/// The start of the next (or previous) run or episode from the cursor.
fn next_start(starts: &[Timestamp], cursor: Option<Timestamp>, forward: bool) -> Option<Timestamp> {
    match (cursor, forward) {
        (None, true) => starts.iter().min().copied(),
        (None, false) => starts.iter().max().copied(),
        (Some(c), true) => starts.iter().filter(|s| **s > c).min().copied(),
        (Some(c), false) => starts.iter().filter(|s| **s < c).max().copied(),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Lanes

/// The colours of the lanes in the current theme (LUI-31): the workloads take the hues of
/// [`palette::workload`]; the limiter lane is neutral, so that no hue means a workload in one lane and a resource
/// in the next (the resource is named in the segment and has its own lane).
#[derive(Debug, Clone, PartialEq)]
struct Colours {
    dark: bool,
    /// A limited second (the limiter lane).
    limited: Color32,
    idle: Color32,
    unconstrained: Color32,
    gap: Color32,
    /// Item 531: the seconds whose stored labels were not read, a solid grey in the gap's colour, fainter.
    not_read: Color32,
    /// The time a workload filter leaves out (H3-01): neutral, fainter than idle.
    filtered: Color32,
    /// A workload without a colour of its own ("Other").
    other: Color32,
    /// A second with the tag of a tag lane.
    tag: Color32,
}

impl Colours {
    fn of(ui: &egui::Ui) -> Colours {
        Colours::from_visuals(ui.visuals())
    }

    fn from_visuals(v: &egui::Visuals) -> Colours {
        Colours {
            dark: v.dark_mode,
            limited: v.text_color(),
            idle: v.weak_text_color().gamma_multiply(0.2),
            unconstrained: v.text_color().gamma_multiply(0.4),
            gap: v.weak_text_color(),
            // Item 585: Measurements' charts draw not-read time in the same grey.
            not_read: crate::ui::pages::history::not_read_fill(v),
            filtered: v.weak_text_color().gamma_multiply(0.1),
            other: v.weak_text_color().gamma_multiply(0.7),
            tag: v.weak_text_color(),
        }
    }

    /// The colour of a workload (LC-17): its own muted colour ([`palette::workload`]), neutral for an unknown code.
    fn workload(&self, code: u8) -> Color32 {
        palette::workload(code, self.dark).unwrap_or(self.other)
    }

    /// The colour of a limiting resource by its family (DEC-130): the family's hue, its second shade for CPU single
    /// thread, VRAM and commit; neutral for a code that belongs to none.
    fn resource(&self, code: &str) -> Color32 {
        match resource_family(code) {
            Some((family, second)) => family.colour(second, self.dark),
            None => self.limited,
        }
    }
}

/// The opacity of a resource lane's "on" seconds against its solid "dominant" ones.
const ON_OPACITY: f32 = 0.45;

/// The family of a resource code and whether it is the family's second shade (DEC-130).
pub fn resource_family(code: &str) -> Option<(palette::Family, bool)> {
    use palette::Family;
    use perfy_analyze::score::ResourceKind as K;
    let head = code.split(' ').next().unwrap_or_default();
    Some(match glossary::resource_by_name(head)? {
        K::CpuAll => (Family::Cpu, false),
        K::Cpu1T => (Family::Cpu, true),
        K::Gpu => (Family::Gpu, false),
        K::Vram => (Family::Gpu, true),
        K::Mem | K::MemBw => (Family::Memory, false),
        K::Commit => (Family::Memory, true),
        K::Disk => (Family::Disk, false),
        K::Net => (Family::Network, false),
    })
}

/// `c` with the opacity of `confidence` when shading is on (at least 35 %).
fn shaded(c: Color32, confidence: Option<f32>, shade: bool) -> Color32 {
    if shade {
        // BC-762: a NaN confidence is no confidence: `clamp` keeps a NaN and egui's `gamma_multiply` panics on it.
        let confidence = confidence.filter(|c| c.is_finite()).unwrap_or(1.0);
        c.gamma_multiply(0.35 + 0.65 * confidence.clamp(0.0, 1.0))
    } else {
        c
    }
}

/// The resource names of a reply with an ON second (dominant or on) or an episode, in resource order.
pub fn resource_lanes(reply: &TimelineReply, all: bool, devices: &DeviceNames) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    fn add(names: &mut Vec<String>, n: &str) {
        if !names.iter().any(|x| x == n) {
            names.push(n.to_owned());
        }
    }
    for r in &reply.runs {
        if let Some(l) = &r.limiter {
            add(&mut names, l.as_str());
        }
        for o in &r.also_on {
            add(&mut names, o.as_str());
        }
    }
    for e in &reply.episodes {
        add(&mut names, e.resource.as_str());
    }
    let head = |n: &str| n.split(' ').next().unwrap_or_default().to_owned();
    if all {
        for k in glossary::RESOURCES {
            if !names.iter().any(|n| head(n) == k.name()) {
                add(&mut names, k.name());
            }
        }
    }
    let rank = |n: &String| {
        glossary::RESOURCES
            .iter()
            .position(|k| k.name() == head(n))
            .unwrap_or(usize::MAX)
    };
    // H2-12: within the GPU and VRAM lanes the discrete GPU's come first, from the inventory.
    let gpu_rank = |n: &String| match n.split_once(' ') {
        Some(("GPU" | "VRAM", pci)) => devices.gpu_rank(pci),
        _ => 0,
    };
    names.sort_by(|a, b| {
        (rank(a), gpu_rank(a))
            .cmp(&(rank(b), gpu_rank(b)))
            .then(a.cmp(b))
    });
    names
}

/// What a resource lane's fills mean, in its hover text.
/// The index of the limiter lane in [`build_lanes`].
const LIMITER_LANE: usize = 1;
/// The index of the workload lane.
const WORKLOAD_LANE: usize = 0;

/// The hover text of a resource lane's name, after its name; its lowest state by Explain's word (item 318).
const RESOURCE_LANE: &str = "solid while it is the dominant limiter, light while it is on, empty while it is not saturated; outlined: an episode";

/// The tag codes of a reply's runs, in the order of the tag list (analytics.md §6), then any other code.
pub fn tag_codes(reply: &TimelineReply) -> Vec<String> {
    let mut codes: Vec<String> = reply
        .runs
        .iter()
        .flat_map(|r| r.tags.iter().map(|t| safe(t.as_str())))
        .collect();
    let rank = |c: &String| {
        perfy_analyze::label::Tag::all()
            .iter()
            .position(|t| t.name() == c)
            .unwrap_or(usize::MAX)
    };
    codes.sort_by(|a, b| rank(a).cmp(&rank(b)).then(a.cmp(b)));
    codes.dedup();
    codes
}

/// The lanes of a reply.
fn build_lanes(
    reply: &Answered,
    state: &TimelineState,
    c: &Colours,
    strips: &[Strip],
) -> Vec<Lane> {
    let shade = state.shade;
    let mut workload = Lane {
        name: "Workload".to_owned(),
        hover: Some("The workload of each second".to_owned()),
        ..Lane::default()
    };
    let mut limiter = Lane {
        name: "Limited by".to_owned(),
        hover: Some(
            "The dominant limiter, named in the segment: Limited solid, Not limited light, Idle faint, Capped \
             hatched"
                .to_owned(),
        ),
        ..Lane::default()
    };
    for r in &reply.runs {
        let (from, to) = (r.from.micros(), r.to.micros());
        if let Some(w) = r.workload {
            workload.segments.push(Segment {
                from,
                to,
                fill: Fill::Solid(shaded(c.workload(w), r.confidence, shade)),
                text: Some(workload_text(Some(w))),
            });
        }
        let label = state_of(r.state);
        let fill = match limiter_fill_in(label, r.limiter.as_ref().map(|l| l.as_str()), c) {
            Fill::Solid(base) if label == State::Limited => {
                Fill::Solid(shaded(base, r.confidence, shade))
            }
            fill => fill,
        };
        let text = match (state_of(r.state), &r.limiter) {
            (State::Limited, Some(l)) => lane_name_with(l.as_str(), &state.devices).0,
            _ => state_text(r, &state.devices),
        };
        limiter.segments.push(Segment {
            from,
            to,
            fill,
            text: Some(text),
        });
    }
    if !strips.is_empty() {
        // Aggregated strips replace the runs of the workload lane: the workload with the most seconds, shaded by
        // its share of them; a bin mostly without a workload stays the lane's background.
        workload.segments = strips
            .iter()
            .filter_map(|s| {
                let (w, share) = s.top_workload()?;
                let w = w?;
                Some(Segment {
                    from: s.from.micros(),
                    to: s.to.micros(),
                    fill: Fill::Solid(shaded(c.workload(w), Some(share as f32), shade)),
                    text: Some(workload_text(Some(w))),
                })
            })
            .collect();
        // ... and those of the limiter lane: the part with the most seconds, shaded by its share of them.
        limiter.segments = strips
            .iter()
            .filter_map(|s| {
                let (fill, text) = match s.top()? {
                    Part::Resource(code) => (
                        Fill::Solid(shaded(c.resource(code), Some(s.share() as f32), shade)),
                        lane_name_with(code, &state.devices).0,
                    ),
                    Part::Idle => (
                        Fill::Solid(c.idle),
                        glossary::state_with_reason(State::Idle, None),
                    ),
                    Part::Unconstrained => (
                        Fill::Solid(c.unconstrained),
                        glossary::state_with_reason(State::Unconstrained, None),
                    ),
                    Part::Capped => (
                        Fill::Hatched(c.gap),
                        glossary::state_with_reason(State::Capped, None),
                    ),
                };
                Some(Segment {
                    from: s.from.micros(),
                    to: s.to.micros(),
                    fill,
                    text: Some(text),
                })
            })
            .collect();
    }
    // Item 313: the touching runs (or bins) of one workload and one fill are one segment, named once, as Measurements'
    // lanes item draws them; the Limited by lane keeps one segment per run, and with "Shade by confidence" on, runs of
    // another confidence have another fill and stay apart.
    lanes::merge_touching(&mut workload.segments);
    // AI.4: the phase of local AI inference, as a lane of its own while the period holds AI seconds.
    let ai = ai_phase_lane(reply, c);
    if !state.details {
        // DEC-131: only the workload, the limiter and the not-recorded lanes (and the AI phase while there is one).
        let mut out = vec![workload, limiter];
        out.extend(ai);
        out.push(not_recorded_lane(reply, c, strips));
        return out;
    }
    let mut out = vec![workload, limiter];
    out.extend(ai);
    let names = resource_lanes(reply, state.details, &state.devices);
    let shown = lane_labels_with(&names, &state.devices);
    for (name, short) in names.into_iter().zip(shown) {
        let (_, full) = lane_name_with(&name, &state.devices);
        let mut lane = Lane {
            name: short,
            hover: Some(format!("{full}: {RESOURCE_LANE}")),
            ..Lane::default()
        };
        for r in &reply.runs {
            // A role, not a load (LUI-32): solid while the resource is the dominant limiter, light while it is on,
            // nothing while it is not saturated.
            let fill = if r.limiter.as_ref().is_some_and(|l| l.as_str() == name) {
                c.resource(&name)
            } else if r.also_on.iter().any(|o| o.as_str() == name) {
                c.resource(&name).gamma_multiply(ON_OPACITY)
            } else {
                continue;
            };
            lane.segments.push(Segment {
                from: r.from.micros(),
                to: r.to.micros(),
                fill: Fill::Solid(shaded(fill, r.confidence, shade)),
                text: None,
            });
        }
        for e in reply
            .episodes
            .iter()
            .filter(|e| e.resource.as_str() == name)
        {
            lane.outlines.push((
                e.start.micros(),
                e.end.micros().max(e.start.micros() + SECOND_US),
            ));
        }
        out.push(lane);
    }
    // One lane per tag of the period, its seconds as spans with adjacent runs merged (LUI-37: one lane of a mark
    // per change of the tag set drew hundreds of touching triangles at 1 h).
    let tags: Vec<Lane> = tag_codes(reply)
        .into_iter()
        .map(|code| {
            let mut segments: Vec<Segment> = Vec::new();
            for r in reply
                .runs
                .iter()
                .filter(|r| r.tags.iter().any(|t| t.as_str() == code))
            {
                let (from, to) = (r.from.micros(), r.to.micros());
                match segments.last_mut() {
                    Some(last) if last.to == from => last.to = to,
                    _ => segments.push(Segment {
                        from,
                        to,
                        fill: Fill::Solid(c.tag),
                        text: None,
                    }),
                }
            }
            Lane {
                name: capitalised(&tag_name(&code, state.devices.cpu())),
                hover: Some(format!(
                    "Tag {} ({code})",
                    tag_name(&code, state.devices.cpu())
                )),
                segments,
                ..Lane::default()
            }
        })
        .collect();
    // LE-20 (U24 a, U34 A): one mark per device and second, as the lists below group them.
    let events = Lane {
        name: "Events".to_owned(),
        hover: Some("Changes, annotations and runs".to_owned()),
        marks: crate::ui::pages::sessions::event_rows(reply.events.iter())
            .iter()
            .map(|r| {
                // BC-3132: the same label and wording as the lists, the Advice page and Sessions & events.
                let (label, text) = glossary::event_line(r.kind, &r.text);
                Mark {
                    at: r.at.micros(),
                    text: format!("{label}: {text}"),
                }
            })
            .collect(),
        ..Lane::default()
    };
    out.extend(tags);
    out.extend([events, not_recorded_lane(reply, c, strips)]);
    out
}

/// The fill of a second of `state` limited by `limiter` in the Limited by lane, before any shading by confidence:
/// a limited second in its resource's family colour (DEC-130), the other states neutral.
fn limiter_fill_in(state: State, limiter: Option<&str>, c: &Colours) -> Fill {
    match state {
        State::Idle => Fill::Solid(c.idle),
        State::Unconstrained => Fill::Solid(c.unconstrained),
        State::Capped => gap_fill_in(c),
        State::Limited => Fill::Solid(limiter.map_or(c.limited, |l| c.resource(l))),
    }
}

/// The hatch of the seconds no run covers (the Not recorded lane); a Capped run of the Limited by lane has the same
/// one, so that the legend names each by its lane (item 594).
fn gap_fill_in(c: &Colours) -> Fill {
    Fill::Hatched(c.gap)
}

/// [`gap_fill_in`] in the theme of `visuals`: the swatch of the Not recorded entry of Measurements' lanes legend.
pub(crate) fn gap_fill(visuals: &egui::Visuals) -> Fill {
    gap_fill_in(&Colours::from_visuals(visuals))
}

/// [`limiter_fill_in`] in the theme of `visuals`: the swatches of Measurements' lanes legend (item 298).
pub(crate) fn limiter_fill(state: State, limiter: Option<&str>, visuals: &egui::Visuals) -> Fill {
    limiter_fill_in(state, limiter, &Colours::from_visuals(visuals))
}

/// The Workload, Limited by and Not recorded lanes of `reply` for Measurements' lanes item (item 298, UIR-46): as this
/// page draws them with Details off and without shading by confidence, from the runs as they are (no strip bins),
/// without the AI phase lane; `devices` name the GPUs, drives and adapters (the model's, `Model::device_names`, as this
/// page's), `visuals` give the theme's colours.
pub(crate) fn context_lanes(
    reply: &Answered,
    devices: &std::sync::Arc<DeviceNames>,
    visuals: &egui::Visuals,
) -> Vec<Lane> {
    let state = TimelineState {
        devices: std::sync::Arc::clone(devices),
        ..TimelineState::default()
    };
    let lanes = build_lanes(reply, &state, &Colours::from_visuals(visuals), &[]);
    let last = lanes.len().saturating_sub(1);
    lanes
        .into_iter()
        .enumerate()
        .filter(|(i, _)| *i == WORKLOAD_LANE || *i == LIMITER_LANE || *i == last)
        .map(|(_, lane)| lane)
        .collect()
}

/// The workload code of local AI (analytics.md section 4).
const AI_WORKLOAD: u8 = 4;

/// The "AI phase" lane (ai-inference.md section 5, AI-D2): for the runs of the AI workload, prompt processing,
/// token generation or the time between replies, from the runs' `prefill` and `generate` tags; `None` while the
/// period holds no AI second. Neutral, as the workload and limiter lanes are.
fn ai_phase_lane(reply: &TimelineReply, c: &Colours) -> Option<Lane> {
    let mut segments: Vec<Segment> = Vec::new();
    for r in reply
        .runs
        .iter()
        .filter(|r| r.workload == Some(AI_WORKLOAD))
    {
        let has = |code: &str| r.tags.iter().any(|t| t.as_str() == code);
        let (fill, text) = if has("generate") {
            (c.limited, perfy_analyze::ai::Phase::Generate.text())
        } else if has("prefill") {
            (c.unconstrained, perfy_analyze::ai::Phase::Prefill.text())
        } else {
            (c.idle, perfy_analyze::ai::Phase::Idle.text())
        };
        let (from, to) = (r.from.micros(), r.to.micros());
        match segments.last_mut() {
            Some(last)
                if last.to == from && last.text.as_deref() == Some(capitalised(text).as_str()) =>
            {
                last.to = to;
            }
            _ => segments.push(Segment {
                from,
                to,
                fill: Fill::Solid(fill),
                text: Some(capitalised(text)),
            }),
        }
    }
    (!segments.is_empty()).then(|| Lane {
        name: "AI phase".to_owned(),
        hover: Some(
            "Local AI inference: prompt processing (compute-bound), token generation (bandwidth-bound) or between \
             replies"
                .to_owned(),
        ),
        segments,
        ..Lane::default()
    })
}

/// Item 531: the words of a not-read span in the Not recorded lane and in the legend.
pub const NOT_READ_LANE: &str = "Not read";

/// The parts of the reply's range that no run covers, in time order, `true` for a part inside a not-read span (item
/// 531): a gap split where such a span starts and ends. The spans are in time order without overlap
/// ([`Answered`]), so each gap is split by the spans that meet it, found by bisection (review 531-robustness-1: each gap
/// covered with every span made a 31-day reply of 4 096 runs and 256 spans cost about 1 ms a call).
fn gap_parts(reply: &Answered) -> Vec<(i64, i64, bool)> {
    let spans: Vec<(i64, i64)> = reply
        .not_read
        .iter()
        .map(|(a, b)| (a.micros(), b.micros()))
        .collect();
    // Item 618: the pending end of the range is not a gap.
    pieces(reply, reply.labelled_to())
        .iter()
        .filter(|g| g.span.is_none())
        .flat_map(|g| {
            let a = spans.partition_point(|s| s.1 <= g.from);
            let b = spans.partition_point(|s| s.0 < g.to);
            lanes::cover((g.from, g.to), spans.get(a..b.max(a)).unwrap_or_default())
                .into_iter()
                .map(|p| (p.from, p.to, p.span.is_some()))
        })
        .collect()
}

/// The name of the last lane, the seconds no run covers: "Not recorded", or "Filtered out" under a workload filter
/// (H3-01).
fn uncovered_lane_name(reply: &TimelineReply) -> &'static str {
    match reply.workload {
        Some(_) => "Filtered out",
        None => "Not recorded",
    }
}

/// The "Not recorded" lane: the seconds no run covers. H3-01 (BC-1056): under a workload filter those seconds are
/// recorded time the filter leaves out, so the lane is "Filtered out", neutral, not hatched. Item 531: the seconds whose
/// stored labels were not read are drawn apart, a solid grey fainter than a gap's hatch, named "Not read" in the lane;
/// a strip of the aggregated sizes keeps its share of seconds without a run.
fn not_recorded_lane(reply: &Answered, c: &Colours, strips: &[Strip]) -> Lane {
    let name = uncovered_lane_name(reply);
    let (mut hover, fill) = match reply.workload {
        Some(w) => (
            format!(
                "Time of other workloads, idle time or no data: left out while only {} is shown",
                workload_text(Some(w))
            ),
            Fill::Solid(c.filtered),
        ),
        None => (
            "Seconds without a label: the service was stopped or the computer asleep".to_owned(),
            gap_fill_in(c),
        ),
    };
    // Review 531-tests-6: the lane also holds the seconds whose labels were recorded but do not read.
    if !reply.not_read.is_empty() {
        hover.push_str(&format!(
            "; its \"{NOT_READ_LANE}\" parts hold stored labels that do not decode"
        ));
    }
    let segments = if strips.is_empty() {
        gap_parts(reply)
            .into_iter()
            .map(|(from, to, not_read)| Segment {
                from,
                to,
                fill: if not_read {
                    Fill::Solid(c.not_read)
                } else {
                    fill
                },
                text: not_read.then(|| NOT_READ_LANE.to_owned()),
            })
            .collect()
    } else {
        // TL-AGG: a bin is not recorded when most of its seconds are; touching bins of one fill are drawn as one span.
        // Item 531: a bin whose seconds without a run are mostly not read is drawn as not read. The not-read parts are
        // worked out once for every strip (review 531-robustness-1).
        let read_parts = if reply.not_read.is_empty() {
            Vec::new()
        } else {
            not_read_parts(reply)
        };
        let mut segments: Vec<Segment> = Vec::new();
        for s in strips.iter().filter(|s| s.mostly_unrecorded()) {
            let (from, to) = (s.from.micros(), s.to.micros());
            let read = share_in(&read_parts, s);
            let (fill, text) = if read * 2.0 > s.unrecorded_share() {
                (Fill::Solid(c.not_read), Some(NOT_READ_LANE.to_owned()))
            } else {
                (fill, None)
            };
            match segments.last_mut() {
                Some(last) if last.to == from && last.fill == fill => last.to = to,
                _ => segments.push(Segment {
                    from,
                    to,
                    fill,
                    text,
                }),
            }
        }
        segments
    };
    Lane {
        name: name.to_owned(),
        hover: Some(hover),
        segments,
        ..Lane::default()
    }
}

/// The axis labels of lanes `width` points wide: round local times, as History's charts mark them (LUI-57: five
/// times at a fifth of the range each, "21:30:26 + k·12 min", left the last fifth without a mark).
pub fn ticks(p: &FormatProfile, range: (Timestamp, Timestamp), width: f32) -> Vec<(i64, String)> {
    crate::ui::pages::history::time_ticks(p, range, width)
}

/// The hover text of the lanes at a lane and a time.
fn hover_text(
    reply: &Answered,
    lanes: &[Lane],
    strips: &[Strip],
    (lane, t): (usize, i64),
    p: &FormatProfile,
    (devices, stopped, scored): (
        &DeviceNames,
        Option<Timestamp>,
        &[(usize, score_lanes::ScoreLane)],
    ),
) -> Option<String> {
    let dated = dated(p, reply.from, reply.to);
    let at = Timestamp::from_micros(t);
    // Item 283: a score lane names the score under the pointer first.
    let score = scored
        .iter()
        .find(|(i, _)| *i == lane)
        .and_then(|(_, s)| s.value_at(t, p, dated));
    // TL-AGG: the lanes of a strip size hover its bin: the limiter and workload lanes list the shares of the bin's
    // recorded seconds, the last lane (not recorded, or filtered out) the share no run records.
    let strip = strip_at(strips, t);
    let bin_lines = |s: &Strip| -> Vec<String> {
        if lane == LIMITER_LANE {
            strip_lines(s, p, devices)
        } else if lane == WORKLOAD_LANE {
            workload_lines(s, p)
        } else if lane + 1 == lanes.len() {
            let name = lanes.get(lane).map_or("Not recorded", |l| l.name.as_str());
            // Item 531: the seconds whose stored labels were not read are counted apart.
            let read = not_read_share(reply, s);
            // The rounding noise of a difference of whole seconds is no share: a second is over 1e-4 of a strip.
            let gap = Some(s.unrecorded_share() - read).filter(|g| *g > 1e-6);
            [name, NOT_READ_LANE]
                .into_iter()
                .zip(listed(&[gap.unwrap_or(0.0), read], 1.0, Digits::Whole))
                .enumerate()
                // The lane's own share is given even when it is zero.
                .filter(|(i, (_, share))| *i == 0 || !share.is_zero())
                .map(|(_, (name, share))| format!("{name}: {}", p.share(share)))
                .collect()
        } else {
            Vec::new()
        }
    };
    let bin = strip.and_then(|s| {
        let mut lines = bin_lines(s);
        // Item 313: a strip of a merged Workload segment also gives the segment's span.
        if lane == WORKLOAD_LANE && !lines.is_empty() {
            let stretch = lanes
                .get(WORKLOAD_LANE)
                .and_then(|l| lanes::segment_at(&l.segments, t));
            lines.extend(bin_stretch_line(s, stretch, p, dated));
        }
        (!lines.is_empty()).then(|| {
            let mut all = vec![span_text(p, s.from, s.to, dated)];
            all.extend(lines);
            all
        })
    });
    let mut lines = match (bin, run_at(reply, at)) {
        (Some(lines), _) => lines,
        (None, Some(r)) if lane == WORKLOAD_LANE => {
            let stretch = lanes
                .get(WORKLOAD_LANE)
                .and_then(|l| lanes::segment_at(&l.segments, t));
            stretch_lines(r, stretch, p, dated, devices)
        }
        (None, Some(r)) => run_lines(r, p, dated, devices),
        (None, None) => vec![
            uncovered_line(reply, p, at, dated, stopped)
                .unwrap_or_else(|| format!("{}: not recorded", when(p, at, dated))),
        ],
    };
    // Marks within 1 % of the range of the pointer.
    let near = reply.to.micros_since(reply.from) / 100;
    if let Some(l) = lanes.get(lane) {
        lines.extend(
            l.marks
                .iter()
                .filter(|m| (m.at - t).abs() <= near)
                .map(|m| m.text.clone()),
        );
    }
    if let Some(score) = score {
        lines.insert(0, score);
    }
    Some(lines.join("\n"))
}

// ---------------------------------------------------------------------------------------------------------------
// Drawing

/// The colours of the Details toggle (DETAILS-TOGGLE): the fill egui draws behind it and its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToggleLook {
    pub fill: Color32,
    pub text: Color32,
}

/// The look of the Details toggle in `visuals`: on, the selection style (the fill of the selected range button) with
/// strong text; off, a framed button (the inactive widget's fill) with strong text. Both keep the text at the
/// contrast floor against their fill, in the dark and the light theme (a test checks it).
pub fn details_look(visuals: &egui::Visuals, on: bool) -> ToggleLook {
    ToggleLook {
        fill: if on {
            visuals.selection.bg_fill
        } else {
            visuals.widgets.inactive.weak_bg_fill
        },
        text: visuals.strong_text_color(),
    }
}

/// The row of "Details", the workload filter and "Shade by confidence".
fn view_row(ui: &mut egui::Ui, app: &mut App) {
    // H2-11: only the workloads Perfy has seen (DEC-143's rule), and the current choice.
    advice::ensure_loaded(app);
    let seen = advice::seen_workloads(app);
    ui.horizontal_wrapped(|ui| {
        let state = &mut app.timeline;
        // TIMELINE-TOGGLES: a toggle button with its state in its label, so that it is plain whether the lanes of
        // details are shown (AccessKit: a button with a toggled state). DETAILS-TOGGLE: filled with the selection
        // colour when on, a framed button when off, strong text in both ([`details_look`]).
        let details = if state.details {
            "Details: on"
        } else {
            "Details: off"
        };
        let look = details_look(ui.visuals(), state.details);
        let button = egui::Button::new(egui::RichText::new(details).strong().color(look.text))
            .selected(state.details)
            .frame(true)
            .frame_when_inactive(true);
        if ui
            .add(button)
            .on_hover_text(
                "Show the resource lanes, the tag lanes and the events lane under the limiter lane",
            )
            .clicked()
        {
            state.details = !state.details;
        }
        ui.add_space(6.0);
        // BC-2994: no separator starts a row of a narrow page.
        let next = widgets::item_width(ui, "Workload:", 0.0);
        widgets::separate(ui, next);
        ui.label("Workload:");
        ui.selectable_value(&mut state.workload, None, "(All)");
        for code in WORKLOAD_FILTER {
            if advice::offers(seen.as_deref(), code, state.workload) {
                ui.selectable_value(&mut state.workload, Some(code), workload_text(Some(code)));
            }
        }
        let next = widgets::checkbox_width(ui, "Shade by confidence");
        widgets::separate(ui, next);
        ui.checkbox(&mut state.shade, "Shade by confidence");
    });
}

/// The "Strip" selector (TL-AGG) for a range `len_us` long: "Per second" only where the service answers per second.
fn strip_row(ui: &mut egui::Ui, t: &mut TimelineState, len_us: i64) {
    let current = t.strip_size(len_us);
    let per_second = per_second_allowed(len_us);
    ui.horizontal_wrapped(|ui| {
        ui.label("Strip:");
        for size in StripSize::ALL {
            let enabled = size != StripSize::Second || per_second;
            let shown = ui
                .add_enabled_ui(enabled, |ui| {
                    ui.selectable_label(current == size, size.label())
                })
                .inner;
            let shown = if enabled {
                shown.on_hover_text(match size {
                    StripSize::Second => "One strip per second, as the service answers up to 6 h",
                    StripSize::Min1 => "One strip per minute",
                    _ => "Each lane shows, per bin, what has the most seconds, aligned to the local clock; hover a bin for the breakdown",
                })
            } else {
                shown.on_disabled_hover_text("The service answers per second only up to 6 h")
            };
            if enabled && shown.clicked() {
                t.strip = Some(size);
            }
        }
    });
}

fn status(ui: &mut egui::Ui, text: &str) {
    widgets::named_value(ui, "Bottlenecks status", text, false);
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    // Item 302: with the catalogue's adapters, which number an adapter without an alias as Measurements does
    // (kept by the model, `Model::device_names`).
    app.timeline.devices = app.model.device_names();
    ui.heading("Bottlenecks");
    // Item 297: the range control of the range shared with Measurements (F5 is its "Refresh").
    history::shared_bar(ui, app, "Bottlenecks custom range");
    view_row(ui, app);
    // The range both pages show and ask the Timeline for, taken once for both and again as live data moves on; of a
    // range longer than the service answers, its last 31 days (SD9), with a note ("All" stands for its year until
    // Measurements has found where the data starts).
    let now = app.range_end();
    let range = app.history.timeline_range(now);
    let ((from, to), clipped) = asked_part(range);
    strip_row(ui, &mut app.timeline, to.micros_since(from));
    let size = app.timeline.strip_size(to.micros_since(from));
    if let Connection::Connected { ack, .. } = &app.model.connection
        && let Some(text) = older_service(ack, 3, WHAT)
    {
        status(ui, &text);
        return;
    }
    let key = runs_key(range, app.timeline.strip, app.timeline.workload);
    if app.model.is_connected() {
        // One request per key for the window: Measurements' lanes item of the same range reads the same answer.
        cache::ask(app, key);
        // BC-2963: an Explain that a newer one replaced unsent is asked again.
        if let Some(at) = app.timeline.explain_again() {
            ask_explain(app, at, false);
        }
    }
    if let Some((revision, answer)) = app.timelines.revised(&key) {
        // P-F21: read again only when the cache holds another answer, so that what is built from it is kept.
        if app.timeline.read != Some(revision) {
            *app.timeline.data = Some(answer.clone());
            app.timeline.read = Some(revision);
        }
        app.timeline.shown = Some(key);
    }
    // The answer of another key stays drawn until this one's arrives; so does a stale one asked again ("Refresh").
    let updating = app.timeline.shown != Some(key) || app.timelines.is_pending(&key);
    // While the collector is away, the line names the range of the answer drawn (DEC-119).
    let line = if app.model.is_connected() {
        Some(key)
    } else {
        app.timeline.shown
    };
    if let Some(line) = line {
        let text = range_text(&app.profile, line.range(), line.per);
        let shown = widgets::named_value(ui, "Bottlenecks range", &text, false);
        if updating && app.model.is_connected() {
            shown.on_hover_text("Loading");
        }
        if clipped {
            widgets::named_value(ui, "Bottlenecks range note", RANGE_NOTE, false);
        }
        // The lanes keep the last answer while the collector is away (DEC-119).
        if let Some(note) = crate::ui::app::disconnected_note(&app.model.connection) {
            widgets::named_value(ui, "Bottlenecks note", &note, false);
        }
    }
    // The answer is shared with the cache (`Arc`), not copied.
    let reply = match (*app.timeline.data).clone() {
        None if app.model.is_connected() => {
            status(ui, "Loading the bottlenecks from the service");
            return;
        }
        None => {
            // LE-28: the wording of every page.
            let text = crate::ui::app::not_connected_text(&app.model.connection, "Bottlenecks")
                .unwrap_or_else(|| crate::ui::app::CONNECTING.to_owned());
            status(ui, &text);
            return;
        }
        Some(Err(e)) if e.kind == ErrorKind::Unsupported => {
            status(ui, &e.detail);
            return;
        }
        Some(Err(e)) => {
            status(ui, &e.page_text("The Bottlenecks page could not be loaded"));
            return;
        }
        Some(Ok(r)) => r,
    };
    if updating && app.model.is_connected() {
        status(ui, "Updating");
    }
    // Item 297: the selected second of both pages (a selection, never the pointer on Measurements' charts, E2) is the
    // one explained here, once the lanes hold it; compared with the second last asked, not with the answer's own, so
    // that an answer naming another second asks nothing again.
    if app.model.is_connected()
        && let Some(at) = app.history.selected_second().map(whole_second)
        && reply.from <= at
        && at < reply.to
        && app.timeline.explained.map(|e| e.at) != Some(at)
    {
        explain(app, at);
    }
    // Item 527 (BC-221, BC-3392): "Refresh" or F5 on either page and a new connection ask the second explained again,
    // its Explain and its record, once, without selecting it (Measurements' cursor stays where it is). Before, a failed
    // Explain read "The explanation could not be made" until another second was selected. Once the settings of the
    // connection are known (BC-3432): a connection clears them and asks them again, and the raw retention decides
    // whether the second is asked.
    if app.model.is_connected()
        && app.model.settings.is_some()
        && let Some(at) = app
            .timeline
            .stale_second(app.history.refreshes(), app.model.connected_at)
    {
        ask_second(app, at, Asking::Again);
    }
    for (i, n) in reply.notes.iter().enumerate() {
        widgets::named_value(
            ui,
            &format!("Bottlenecks note {}", i + 1),
            &safe(&n.0),
            false,
        );
    }
    ui.add_space(4.0);
    let wide = ui.available_width() >= SIDE_BY_SIDE_MIN;
    let mut built = None;
    // Item 310: the score lanes are asked for the answer of the page's key, not for one drawn while it loads.
    let current = !updating;
    if wide {
        ui.horizontal_top(|ui| {
            let left = ui.available_width() - EXPLAIN_WIDTH - ui.spacing().item_spacing.x;
            let lanes = ui
                .vertical(|ui| {
                    ui.set_width(left);
                    built = lanes_part(ui, app, (&reply, current), size);
                })
                .response
                .rect
                .height();
            ui.vertical(|ui| {
                ui.set_width(EXPLAIN_WIDTH);
                explain_panel(ui, app, &reply, Some(lanes));
            });
        });
    } else {
        built = lanes_part(ui, app, (&reply, current), size);
        explain_panel(ui, app, &reply, None);
    }
    ui.add_space(8.0);
    events_part(ui, app, &reply, built.as_ref().map(|b| &b.events));
}

/// What a pass draws from the answer beside the answer itself: every input of [`build`] (BC-2976).
#[derive(Debug, Clone, PartialEq)]
struct BuiltKey {
    /// The revision of the answer shown ([`TimelineState::data`]).
    answer: u64,
    /// The revision of the score lanes' columns ([`score_lanes::ScoreLanes::data`]), drawn with "Details" on.
    scores: u64,
    /// `Model::device_names_key`: the inventory, which names the GPUs, drives and adapters of the lanes, the rows and
    /// the score lanes, and the catalogue, which numbers the adapters and gives the score lanes their series.
    model: (u64, u64),
    details: bool,
    shade: bool,
    size: StripSize,
    /// The number format of the texts, and the time zone of the strips' bins and of the events' times.
    profile: FormatProfile,
    /// The theme's colours.
    colours: Colours,
}

/// What a pass draws from the answer, built once per [`BuiltKey`] (P-F21 of the 0.2.4 audit): each pass went
/// through the runs once per lane, once for the strips and once more for the visible period, up to 4 096 runs.
#[derive(Debug, Clone, PartialEq)]
struct Built {
    /// The bins of the strip size (none below 5 min).
    strips: Vec<Strip>,
    /// The lanes, the score lanes among them with "Details" on.
    lanes: Vec<Lane>,
    /// The score lanes and their places among the lanes, for the hover text.
    scored: Vec<(usize, score_lanes::ScoreLane)>,
    period: PeriodBlock,
    /// The workloads of the legend's first row ([`workloads_shown`]).
    workloads: Vec<u8>,
    events: EventTexts,
}

/// Builds what a pass draws from `reply` with the page's options in `state`, the catalogue `series` (the score
/// lanes' series), the profile `p`, the colours `c` and the strip size `size`.
fn build(
    reply: &Answered,
    state: &TimelineState,
    series: &BTreeMap<SeriesId, SeriesInfo>,
    (p, c, size): (&FormatProfile, &Colours, StripSize),
) -> Built {
    let strips = if size.seconds() >= 300 {
        // Item 618: no bin in the pending end of the range, which is not a gap.
        strips_to(reply, reply.labelled_to(), size.seconds(), &p.zone)
    } else {
        Vec::new()
    };
    let mut lanes = build_lanes(reply, state, c, &strips);
    // Item 283: with Details on, the score lanes after the resource lanes (before the tags, the events and the last
    // lane).
    let scored: Vec<(usize, score_lanes::ScoreLane)> = if state.details {
        let made = state
            .score_lanes
            .data
            .as_ref()
            .map(|d| score_lanes::lanes(d, series, &state.devices, c.dark))
            .unwrap_or_default();
        let at = lanes.len().saturating_sub(2 + tag_codes(reply).len());
        made.into_iter()
            .enumerate()
            .map(|(i, s)| {
                lanes.insert(at + i, s.lane.clone());
                (at + i, s)
            })
            .collect()
    } else {
        Vec::new()
    };
    Built {
        period: period_block(reply, p, &state.devices),
        workloads: workloads_shown(reply),
        events: event_texts(reply, p),
        strips,
        lanes,
        scored,
    }
}

/// The key of what the page builds from its answer with the colours `c` and the strip size `size`.
fn built_key(app: &App, c: &Colours, size: StripSize) -> BuiltKey {
    let t = &app.timeline;
    BuiltKey {
        answer: t.data.revision(),
        scores: t.score_lanes.data.revision(),
        model: app.model.device_names_key(),
        details: t.details,
        shade: t.shade,
        size,
        profile: app.profile.clone(),
        colours: c.clone(),
    }
}

/// What the page builds from its answer, kept: built again only when an input of its [`BuiltKey`] changed; `None`
/// without an answer.
fn kept_build(app: &App, c: &Colours, size: StripSize) -> Option<Arc<Built>> {
    let Some(Ok(reply)) = &*app.timeline.data else {
        return None;
    };
    let t = &app.timeline;
    Some(t.built.get(built_key(app, c, size), || {
        Arc::new(build(reply, t, &app.model.series, (&app.profile, c, size)))
    }))
}

/// The lanes in strips of `size`, their keyboard and pointer handling, and the visible period's line; returns what
/// the page built from its answer (the events' texts are drawn later). `current`: the answer is the page key's, not
/// one drawn while it loads or is asked again.
fn lanes_part(
    ui: &mut egui::Ui,
    app: &mut App,
    (reply, current): (&Answered, bool),
    size: StripSize,
) -> Option<Arc<Built>> {
    let colours = Colours::of(ui);
    let p = app.profile.clone();
    // Item 297: the selected second of both pages, while the lanes hold it.
    let selected = app
        .history
        .selected_second()
        .map(whole_second)
        .filter(|t| reply.from <= *t && *t < reply.to);
    // Item 283: with Details on, the score lanes are asked at one column per point of the plot. Item 310 (BC-221):
    // again after "Refresh" or F5 and on a new connection, once the answer they bring is shown, so that an answer
    // drawn while another loads is not asked again; another workload filter asks nothing.
    if app.timeline.details && current {
        let width = ui.available_width() * (1.0 - lanes::LABEL_SHARE);
        let seconds = reply.to.micros_since(reply.from) / SECOND_US;
        let key = score_lanes::Key {
            from: reply.from,
            to: reply.to,
            labelled_to: reply.labelled_to(),
            px: score_lanes::columns_for(seconds, reply.per, width),
            refresh: app.history.refreshes(),
            connection: app.model.connected_at,
        };
        score_lanes::ask(app, key);
    }
    let built = kept_build(app, &colours, size)?;
    let (strips, lanes, scored) = (&built.strips, &built.lanes, &built.scored);
    if app.timeline.details
        && let Some(e) = &app.timeline.score_lanes.error
    {
        widgets::named_value(
            ui,
            "Bottlenecks scores status",
            &e.page_text("The saturation scores of the range could not be loaded"),
            false,
        );
    }
    let view = lanes::View {
        from: reply.from.micros(),
        to: reply.to.micros(),
        cursor: selected.map(|c| c.micros().saturating_add(SECOND_US / 2)),
        // The plot's width: the page less the lane names (at most a fifth of it).
        ticks: ticks(
            &p,
            (reply.from, reply.to),
            ui.available_width() * (1.0 - lanes::LABEL_SHARE),
        ),
    };
    let stopped = app.model.recording_stopped();
    let value = cursor_text(reply, selected, &p, &app.timeline.devices, stopped);
    // Item 312: the lanes' tessellation is kept under the key of the build they belong to (BC-175).
    let drawn = built_key(app, &colours, size);
    let out = lanes::show(
        ui,
        ("Bottlenecks lanes", &value),
        lanes,
        &view,
        Some((&app.timeline.drawn, &drawn)),
    );
    if let Some(t) = out.clicked_at {
        // A bin of any lane selects its first second.
        let at = strip_at(strips, t).map_or(t, |s| s.from.micros());
        explain(app, Timestamp::from_micros(at));
    } else if out.response.clicked() {
        // Enter or Space on the focused lanes, or an AccessKit click: explain the cursor's second.
        let at = selected.or_else(|| {
            reply
                .runs
                .last()
                .map(|r| Timestamp::from_micros(r.to.micros() - SECOND_US))
        });
        if let Some(at) = at {
            explain(app, at);
        }
    }
    if out.response.has_focus() {
        let (left, right, shift, end) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.modifiers.shift,
                i.key_pressed(egui::Key::End),
            )
        });
        // The range bar's keys are not read while a widget has the focus: End ("Now") on the focused lanes, on the
        // shared range (item 297).
        if end {
            let now = app.range_end();
            app.history.step(Step::Now, now);
        } else if left || right {
            let starts: Vec<Timestamp> = if shift {
                reply.episodes.iter().map(|e| e.start).collect()
            } else {
                reply.runs.iter().map(|r| r.from).collect()
            };
            // DEC-139: the Explain panel follows the step.
            if let Some(t) = next_start(&starts, selected, right) {
                explain(app, t);
            }
        }
    }
    if let Some(at) = out.hovered
        && let Some(text) = hover_text(
            reply,
            lanes,
            strips,
            at,
            &p,
            (&app.timeline.devices, stopped, scored),
        )
    {
        out.response.on_hover_text_at_pointer(text);
    }
    legend(
        ui,
        reply,
        &colours,
        (&built.workloads, app.timeline.details, !scored.is_empty()),
    );
    ui.add_space(4.0);
    widgets::named_value(ui, "Bottlenecks cursor", &value, false);
    period_widget(ui, &built.period);
    Some(built)
}

/// The workload codes of a reply's runs, in the order of the workload filter, then any other code.
pub fn workloads_shown(reply: &TimelineReply) -> Vec<u8> {
    let mut codes: Vec<u8> = reply.runs.iter().filter_map(|r| r.workload).collect();
    codes.sort_by_key(|w| {
        (
            WORKLOAD_FILTER
                .iter()
                .position(|f| f == w)
                .unwrap_or(usize::MAX),
            *w,
        )
    });
    codes.dedup();
    codes
}

/// One legend entry: a swatch of `fill` and the entry's name; the swatch's node is named "Legend: <name>, <colour
/// in words>" (LUI-31).
fn legend_entry(ui: &mut egui::Ui, fill: Fill, name: &str, colour: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 11.0), egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Unknown,
            true,
            format!("Legend: {name}, {colour}"),
        )
    });
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 1.0, ui.visuals().extreme_bg_color);
        match fill {
            Fill::Solid(c) => {
                painter.rect_filled(rect, 1.0, c);
            }
            Fill::Hatched(c) => {
                painter.rect_filled(rect, 1.0, c.gamma_multiply(0.25));
                lanes::hatch(painter, rect, c);
            }
        }
        painter.rect_stroke(
            rect,
            1.0,
            egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
            egui::StrokeKind::Inside,
        );
    }
    ui.label(name);
}

/// The legend under the lanes: the resource families of the Limited by and resource lanes (DEC-130), the neutral
/// fills of the states, and, while the resource lanes are drawn (Details on), their roles: "Dominant", "On" and
/// [`scores::NOT_SATURATED`], the word Explain gives the same state (item 318; it read "Off", and the roles were
/// listed with Details off, without the lanes they describe).
/// `workloads` are those of the reply ([`workloads_shown`]); `details`: whether the resource lanes are drawn;
/// `scores`: whether score lanes are drawn.
fn legend(
    ui: &mut egui::Ui,
    reply: &Answered,
    c: &Colours,
    (workloads, details, scores): (&[u8], bool, bool),
) {
    // LC-17: the Workload lane's colours, for the workloads of the visible range, and its empty seconds.
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Workload:").weak());
        for &code in workloads {
            legend_entry(
                ui,
                Fill::Solid(c.workload(code)),
                &workload_text(Some(code)),
                palette::workload_colour_name(code),
            );
        }
        legend_entry(
            ui,
            Fill::Solid(Color32::TRANSPARENT),
            &workload_text(None),
            "empty",
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Limited by:").weak());
        for family in palette::Family::ALL {
            legend_entry(
                ui,
                Fill::Solid(family.colour(false, c.dark)),
                family.name(),
                &format!(
                    "{}, a second shade for the second resource",
                    family.colour_name()
                ),
            );
        }
        // BC-2994: no separator starts a row of a narrow page.
        let next = widgets::item_width(ui, "State:", 0.0);
        widgets::separate(ui, next);
        ui.label(RichText::new("State:").weak());
        for (fill, name, colour) in [
            (Fill::Solid(c.unconstrained), "Not limited", "light grey"),
            (Fill::Solid(c.idle), "Not limited (idle)", "faint grey"),
            (gap_fill_in(c), "Capped", "hatched, in the Limited by lane"),
        ] {
            legend_entry(ui, fill, name, colour);
        }
        // Item 594: the gap's hatch is the Capped swatch's, so the entry says which lane it is drawn in. Under a
        // workload filter that lane is "Filtered out", neutral and not hatched, and has its own entry below.
        if reply.workload.is_none() {
            legend_entry(
                ui,
                gap_fill_in(c),
                uncovered_lane_name(reply),
                "hatched, in the Not recorded lane",
            );
        }
        // H3-01: only while a workload filter leaves time out.
        if reply.workload.is_some() {
            legend_entry(
                ui,
                Fill::Solid(c.filtered),
                "Filtered out",
                "very faint grey",
            );
        }
        // Item 531: only while the answer holds seconds whose stored labels were not read.
        if !reply.not_read.is_empty() {
            legend_entry(
                ui,
                Fill::Solid(c.not_read),
                NOT_READ_LANE,
                // Review 531-tests-6: the lane by the name it shows ("Filtered out" under a workload filter).
                &format!(
                    "faint grey, named in the {} lane",
                    uncovered_lane_name(reply)
                ),
            );
        }
        // Item 318: the resource lanes' roles while the lanes are drawn, the lowest by Explain's word.
        if details {
            let next = widgets::item_width(ui, "Resource lanes:", 0.0);
            widgets::separate(ui, next);
            ui.label(RichText::new("Resource lanes:").weak());
            for (fill, name, colour) in [
                (
                    Fill::Solid(c.limited),
                    "Dominant",
                    "solid, in the family colour",
                ),
                (
                    Fill::Solid(c.unconstrained),
                    "On",
                    "light, in the family colour",
                ),
                (
                    Fill::Solid(Color32::TRANSPARENT),
                    scores::NOT_SATURATED,
                    "empty",
                ),
            ] {
                legend_entry(ui, fill, name, colour);
            }
        }
        // Item 283: the score lanes, while drawn.
        if scores {
            let next = widgets::item_width(ui, "Score\u{a0}lanes:", 0.0);
            widgets::separate(ui, next);
            ui.label(RichText::new("Score\u{a0}lanes:").weak());
            let family = palette::Family::Gpu.colour(false, c.dark);
            for (fill, name, colour) in [
                (
                    Fill::Solid(family.gamma_multiply(0.3)),
                    "Low score",
                    "faint, in the family colour",
                ),
                (
                    Fill::Solid(family),
                    "Score 1",
                    "solid, in the family colour",
                ),
            ] {
                legend_entry(ui, fill, name, colour);
            }
        }
    });
}

/// The Explain trace line `line` as shown: its spaces are no-break spaces except after a comma, a semicolon or a
/// colon, so that a narrow panel wraps it between its parts ("S~ 0.940", "(up 89, down 0)" stay whole as far as
/// they fit), never inside one.
pub fn trace_line_text(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut previous = None;
    for c in line.chars() {
        let breaks = matches!(previous, Some(',' | ';' | ':'));
        out.push(if c == ' ' && !breaks { '\u{a0}' } else { c });
        previous = Some(c);
    }
    out
}

/// The network adapters the window names, as (the first 8 hex digits of the interface GUID in lower case, the
/// adapter's name): the entities `net/{GUID}` of the catalogue with the label the inventory gives them
/// (`Model::device_names`, "Wi-Fi"). A prefix two adapters share is left out.
pub fn net_adapters(model: &crate::ui::model::Model) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut shared: Vec<String> = Vec::new();
    for s in model.series.values() {
        let key = s.desc.key.entity.as_str();
        let Some(guid) = key.strip_prefix("net/{") else {
            continue;
        };
        let Some(prefix) = guid
            .get(..8)
            .filter(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        let prefix = prefix.to_ascii_lowercase();
        match out.iter().find(|(p, _)| *p == prefix) {
            Some((_, name)) if *name == s.entity_label => {}
            Some(_) => shared.push(prefix),
            None => out.push((prefix, s.entity_label.clone())),
        }
    }
    out.retain(|(p, name)| !shared.contains(p) && !name.is_empty());
    out
}

/// The trace's resources line ("resources: GPU 0 = ..., Disk 0 = <model>, Network 0 = ...") with each drive named
/// as the rest of the window names it, by its letters, model and medium ("Disk 0 = D: <model> (HDD)",
/// [`DeviceNames::disk_by_model`]; item 623, A-09: the indexes run in another order than the letters). A model the
/// inventory does not list once (two drives of one model, a model the collector cut) keeps the trace's words; every
/// other line is returned as it is.
pub fn disk_names(line: &str, devices: &DeviceNames) -> String {
    let Some(list) = line.strip_prefix(RESOURCES) else {
        return line.to_owned();
    };
    // The items, a model's own ", " kept inside its item: an item starts with a resource kind and an index.
    let starts = |s: &str| {
        ["GPU ", "Disk ", "Network "].iter().any(|kind| {
            s.strip_prefix(kind).is_some_and(|rest| {
                rest.split_once(" = ")
                    .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
        })
    };
    let mut items: Vec<String> = Vec::new();
    for part in list.split(", ") {
        match items.last_mut() {
            Some(last) if !starts(part) => {
                last.push_str(", ");
                last.push_str(part);
            }
            _ => items.push(part.to_owned()),
        }
    }
    let named: Vec<String> = items
        .into_iter()
        .map(|item| {
            let disk = item
                .strip_prefix("Disk ")
                .and_then(|rest| rest.split_once(" = "))
                .and_then(|(n, model)| Some((n, devices.disk_by_model(model)?)));
            match disk {
                Some((n, name)) => format!("Disk {n} = {name}"),
                None => item,
            }
        })
        .collect();
    format!("{RESOURCES}{}", named.join(", "))
}

/// The start of the trace's resources line.
const RESOURCES: &str = "resources: ";

/// The words of the classifier's trace for an adapter the window does not name ([`adapter_names`], DEC-218).
pub const UNKNOWN_ADAPTER: &str = "(unknown adapter)";

/// The length in bytes of an interface identifier at the start of `text`: a brace and 8 hex digits, then every hex
/// digit, hyphen and dot that follows, and the closing brace if one does. It takes the collector's shortened form
/// `{90d4b67a...}`, a whole braced GUID, the digits braced alone `{90d4b67a}` and a GUID cut before its end, so no
/// group of it is left; it reads as the adapter's name, as a network code does whose instance starts with a brace
/// (review nit: the digits braced alone stayed). `None` when `text` does not start with a brace and 8 hex digits.
fn interface_id_len(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    let hex8 = b
        .get(1..9)
        .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit));
    if b.first() != Some(&b'{') || !hex8 {
        return None;
    }
    let mut end = 9usize;
    while b
        .get(end)
        .is_some_and(|c| c.is_ascii_hexdigit() || *c == b'-' || *c == b'.')
    {
        end = end.saturating_add(1);
    }
    if b.get(end) == Some(&b'}') {
        end = end.saturating_add(1);
    }
    Some(end)
}

/// `line` with each interface identifier of the collector's trace header ("Network 0 = {90d4b67a...}", or a whole
/// braced GUID) named by its adapter from `adapters` ([`net_adapters`]): "Network 0 = Wi-Fi" (LE-17). An identifier
/// the window does not name (an adapter not in the catalogue, or 8 hex digits two adapters share) reads
/// [`UNKNOWN_ADAPTER`]: no digit of an interface GUID is shown (DEC-218; it stayed as it was).
pub fn adapter_names(line: &str, adapters: &[(String, String)]) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find('{') {
        let tail = &rest[at..];
        match interface_id_len(tail) {
            Some(len) => {
                let hex = tail.get(1..9).unwrap_or_default().to_ascii_lowercase();
                let name = adapters
                    .iter()
                    .find(|(p, _)| *p == hex)
                    .map_or(UNKNOWN_ADAPTER, |(_, n)| n.as_str());
                out.push_str(&rest[..at]);
                out.push_str(name);
                rest = tail.get(len..).unwrap_or_default();
            }
            None => {
                out.push_str(&rest[..=at]);
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The instant of an ISO 8601 UTC time written `yyyy-MM-ddTHH:mm:ssZ` (the trace's times).
fn iso_utc(text: &str) -> Option<Timestamp> {
    let b = text.as_bytes();
    let shape = b.len() == 20
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            19 => *c == b'Z',
            _ => c.is_ascii_digit(),
        });
    if !shape {
        return None;
    }
    let n = |r: std::ops::Range<usize>| {
        b.get(r)
            .unwrap_or(&[])
            .iter()
            .fold(0i64, |v, c| v * 10 + i64::from(c - b'0'))
    };
    let (m, d, h, mi, sec) = (n(5..7), n(8..10), n(11..13), n(14..16), n(17..19));
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    let days = crate::ui::tz::days_from_civil(n(0..4), m, d);
    Some(Timestamp::from_secs(
        days * 86_400 + h * 3600 + mi * 60 + sec,
    ))
}

/// A trace line with its UTC times in the page's local time (LUI-41): "2026-10-09T20:14:35Z" and "second
/// 1791576875 s UTC" read as the profile writes a date and time.
pub fn trace_local(line: &str, p: &FormatProfile) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(i) = rest.find('T') {
        // An ISO time has its 'T' 10 bytes in.
        let start = i.saturating_sub(10);
        let candidate = rest.get(start..start + 20);
        match candidate.and_then(iso_utc) {
            Some(t) if i >= 10 => {
                out.push_str(&rest[..start]);
                out.push_str(&p.date_time(t));
                rest = &rest[start + 20..];
            }
            _ => {
                out.push_str(&rest[..=i]);
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    // "1791576875 s UTC": Unix seconds.
    if let Some(at) = out.find(" s UTC") {
        // Past the last character that is not a digit, whatever its width (item 447, BC-3253: `j + 1` cut a
        // character of several bytes, and the slice panicked).
        let digits = out[..at]
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_ascii_digit())
            .map_or(0, |(j, c)| j + c.len_utf8());
        if let Ok(secs) = out[digits..at].parse::<i64>()
            && at > digits
        {
            let local = p.date_time(Timestamp::from_secs(secs));
            out.replace_range(digits..at + " s UTC".len(), &local);
        }
    }
    out
}

/// The largest whole number of rows `row` points high in `room` points (one row at least).
pub fn whole_rows(room: f32, row: f32) -> f32 {
    if row <= 0.0 {
        return room;
    }
    (room / row).floor().max(1.0) * row
}

/// The lines of an explained second above its spans (DEC-128): "Workload: Compiling" ("No workload" while idle or
/// without a workload, as Now's limiter line and the lanes, item 458 (b)), the verdict "Limited by: CPU (all cores), high confidence (80 %)", "Tags: ..."
/// when the run has tags, and "Reason: tie broken by priority" when a limited second's reason is not the highest
/// score. The verdict's hover text names the other resources that are on ("Also on: VRAM").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub workload: String,
    pub limit: String,
    pub limit_hover: Option<String>,
    pub tags: Option<String>,
    pub reason: Option<String>,
    /// "Frame headroom: 45 %" while capped (from the second's record, [`scores::record_verdict`]).
    pub headroom: Option<String>,
}

/// The [`Verdict`] of the run of an explained second.
pub fn explain_verdict(run: &TimelineRun, p: &FormatProfile, devices: &DeviceNames) -> Verdict {
    let state = state_of(run.state);
    let workload = match run.workload {
        Some(w) if state != State::Idle => format!("Workload: {}", workload_text(Some(w))),
        _ => workload_text(None),
    };
    let reason = run
        .reason
        .as_ref()
        .and_then(|r| reason_by_name(r.as_str()))
        .filter(|r| state == State::Limited && *r != LabelReason::DominantMax)
        .map(|r| format!("Reason: {}", glossary::reason(r)));
    let also_on: Vec<String> = run
        .also_on
        .iter()
        .map(|n| resource_text(n.as_str(), devices).0)
        .collect();
    Verdict {
        workload,
        limit: limit_text(run, p, devices),
        limit_hover: (!also_on.is_empty()).then(|| format!("Also on: {}", also_on.join(", "))),
        tags: (!run.tags.is_empty())
            .then(|| format!("Tags: {}", tags_text(&run.tags, devices.cpu()))),
        reason,
        headroom: None,
    }
}

/// One span row of the Explain panel: a short name in the label column ("GPU episode", "Capped", "Session"), its
/// value ("11:06:52–11:35:10 (28 min 19 s)") and the hover text of the value, one field per line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanRow {
    pub label: String,
    pub value: String,
    pub hover: Vec<String>,
}

/// "11:06:52–11:35:10 (28 min 19 s)": a span of at least one second and its length.
fn span_with_length(p: &FormatProfile, from: Timestamp, to: Timestamp, dated: bool) -> String {
    let to = if to > from {
        to
    } else {
        Timestamp::from_micros(from.micros().saturating_add(SECOND_US))
    };
    format!(
        "{} ({})",
        span_text(p, from, to, dated),
        p.duration(to.micros_since(from) as f64 / 1e6)
    )
}

/// The kind of a resource name in words, without its device: "GPU" for `GPU 1002:7550`, "CPU (all cores)" for
/// `CPU_ALL`; an unknown kind as the collector wrote it.
fn resource_kind_text(code: &str) -> String {
    let head = code.split(' ').next().unwrap_or_default();
    glossary::resource_by_name(head)
        .map_or_else(|| safe(head), |k| glossary::resource(k).to_owned())
}

/// The "how long" row of an explained second: the limiter's episode when one covers it ("GPU episode" and its span;
/// the episode's own confidence, "sustained", workload and tags, then the span of the run, in the hover text), else
/// the span of the run under the name of its state ("Limited", "Capped", "Not limited", "Idle").
pub fn how_long_row(
    run: &TimelineRun,
    episode: Option<&EpisodeLine>,
    p: &FormatProfile,
    dated: bool,
    devices: &DeviceNames,
) -> SpanRow {
    let len = run.to.micros_since(run.from) / SECOND_US;
    let labelled =
        (i64::from(run.seconds) < len).then(|| format!("Labelled: {}\u{a0}s", run.seconds));
    let Some(e) = episode else {
        return SpanRow {
            label: glossary::state(state_of(run.state)).to_owned(),
            value: span_with_length(p, run.from, run.to, dated),
            hover: labelled.into_iter().collect(),
        };
    };
    let mut hover = vec![glossary::with_confidence(
        format!(
            "Limited by: {}",
            resource_text(e.resource.as_str(), devices).0
        ),
        confidence_text(Some(e.confidence), p),
    )];
    if e.sustained {
        hover.push("Sustained: on for 60\u{a0}s or more".to_owned());
    }
    if let Some(w) = e.workload {
        hover.push(format!("Workload: {}", workload_text(Some(w))));
    }
    if !e.tags.is_empty() {
        hover.push(format!("Tags: {}", tags_text(&e.tags, devices.cpu())));
    }
    hover.push(format!(
        "Same label: {}",
        span_with_length(p, run.from, run.to, dated)
    ));
    hover.extend(labelled);
    SpanRow {
        label: format!("{} episode", resource_kind_text(e.resource.as_str())),
        value: span_with_length(p, e.start, e.end, dated),
        hover,
    }
}

/// The session row of an explained second: "Session" and "Compiling, 00:01:00–00:02:59 (2 min 00 s)" ("(7 min
/// 54 s, 7 min 08 s as Gaming)" when fewer of its seconds carry the workload, BC-328); in the hover text the limiter
/// shares ("Limited by: GPU 74 %, VRAM 5 %") and, unless the programs line shows them (`top_shown`), the session's
/// top processes.
pub fn session_row(
    s: &SessionLine,
    p: &FormatProfile,
    dated: bool,
    devices: &DeviceNames,
    top_shown: bool,
) -> SpanRow {
    let end = if s.end > s.start {
        s.end
    } else {
        Timestamp::from_micros(s.start.micros().saturating_add(SECOND_US))
    };
    let span = end.micros_since(s.start) / SECOND_US;
    let workload = workload_text(Some(s.workload));
    let mut length = p.duration(span as f64);
    if i64::from(s.seconds) < span {
        length.push_str(&format!(
            ", {} as {workload}",
            p.duration(f64::from(s.seconds))
        ));
    }
    let mut hover = Vec::new();
    hover.extend(session_limited_by(s, p, devices));
    if !top_shown && !s.top.is_empty() {
        hover.push(format!("Top {SESSION_TOP}: {}", shares_text(&s.top, p)));
    }
    SpanRow {
        label: "Session".to_owned(),
        value: format!(
            "{workload}, {} ({length})",
            span_text(p, s.start, end, dated)
        ),
        hover,
    }
}

/// The frame rates of a session: "142 fps median, 97 fps 1 % low"; `None` without both.
pub fn frame_rates_text(s: &SessionLine, p: &FormatProfile) -> Option<String> {
    let (p50, p1) = (s.fps_p50?, s.fps_p1?);
    Some(format!(
        "{} median, {} 1\u{a0}% low",
        with_unit(&p.number(f64::from(p50), 0), "fps"),
        with_unit(&p.number(f64::from(p1), 0), "fps")
    ))
}

/// The heading of the fold that holds the classifier's trace.
pub const TRACE_FOLD: &str = "How Perfy decided";
/// The key of the trace's notation, above it (item 623, A-19): the provenance tags its thresholds carry
/// (`perfy_analyze::score::Provenance`, analytics.md section 1), then the smoothed score and the ramps (section 2).
pub const TRACE_KEY: &str = "[PAL] PAL thresholds, [MS] Microsoft documentation, [G] Gregg's USE method, [P] Perfy \
                             default; S~ smoothed score; ramp a..b gives 0 at a and 1 at b";
/// The widest label column of the Explain panel's span rows, in points: a longer name wraps in it.
const ROW_LABEL_MAX: f32 = 150.0;
/// The space between the label column and the values, in points.
const ROW_GAP: f32 = 8.0;

/// The width of `text` in the body font, unwrapped.
fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
    })
}

/// A line under the value of a span row: its node name, its text and its hover text.
type UnderLine = (&'static str, String, Option<String>);

/// One span row of the Explain panel: its label in the label column (`width` points, weak text), then in the value
/// column the value as the node `name` with its hover text, and the `under` lines below it.
fn span_row(ui: &mut egui::Ui, width: f32, name: &str, row: &SpanRow, under: &[UnderLine]) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = ROW_GAP;
        ui.allocate_ui_with_layout(
            egui::vec2(width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                ui.label(RichText::new(&row.label).weak());
            },
        );
        ui.vertical(|ui| {
            let shown = widgets::named_value(ui, name, &row.value, false);
            if !row.hover.is_empty() {
                shown.on_hover_text(row.hover.join("\n"));
            }
            for (n, text, hover) in under {
                let shown = widgets::named_value(ui, n, text, false);
                if let Some(h) = hover {
                    shown.on_hover_text(h);
                }
            }
        });
    });
}

/// A small button that shows `short` and whose accessible name is the full action `name`, which its hover text
/// explains: "Measurements" for "Show in Measurements".
fn short_button(ui: &mut egui::Ui, short: &str, name: &'static str, hover: &str) -> bool {
    let response = ui.small_button(short).on_hover_text(hover);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    response.clicked()
}

/// The Explain panel (ui.md §3.3); beside the lanes, `lanes` is their height, which the panel does not exceed (its
/// trace scrolls). In order: the second with the short buttons "Measurements" and "Sessions & events" (one row that
/// wraps), the workload, the verdict, the tags and a reason other than the highest score, one "how long" row (the
/// limiter's episode, else the run's span) with the programs under the row they come from, the session with its
/// frame rates, the status and the fold "How Perfy decided".
fn explain_panel(ui: &mut egui::Ui, app: &mut App, reply: &Answered, lanes: Option<f32>) {
    let p = app.profile.clone();
    widgets::card(ui, "Explain", |ui| {
        let Some(view) = app.timeline.explain.clone() else {
            widgets::named_value(ui, "Explain status", EXPLAIN_HINT, false);
            return;
        };
        let at = view.at();
        let dated = dated(&p, reply.from, reply.to);
        // Item 618: a second of the pending end has nothing to explain either.
        let gap = gap_at(reply, at).or_else(|| reply.pending_at(at));
        let run = run_at(reply, at);
        let session = session_at(reply, at);
        // DEC-139: the session when one covers the second, else the run's span, on Sessions & events; no link in a
        // gap, which that page would show empty.
        let target = session
            .map(|s| (s.start, s.end, Some((s.start, s.end, s.workload))))
            .or_else(|| run.map(|r| (r.from, r.to, None)))
            .filter(|_| gap.is_none());
        ui.horizontal_wrapped(|ui| {
            widgets::named_value(ui, "Explain heading", &when(&p, at, dated), true);
            // N25, SD10: Measurements on the range both pages share, with the cursor on this second.
            if short_button(
                ui,
                "Measurements",
                SHOW_IN_MEASUREMENTS,
                "Show in Measurements: the values of this range, with the cursor on this second",
            ) {
                app.history.show_second(at);
                app.page = crate::ui::app::Page::History;
            }
            if let Some((from, to, key)) = target
                && short_button(
                    ui,
                    "Sessions & events",
                    OPEN_IN_SESSIONS,
                    "Open in Sessions & events: this session, or this span, with its events and episodes",
                )
            {
                match key {
                    Some(key) => app.sessions.open_session(key),
                    None => app.sessions.open_span(from, to),
                }
                app.page = crate::ui::app::Page::Sessions;
            }
        });
        // A second in a gap has nothing to explain: one line, no per-field absences.
        if gap.is_some() {
            let stopped = app.model.recording_stopped();
            let line = uncovered_line(reply, &p, at, dated, stopped).unwrap_or_default();
            widgets::named_value(ui, "Explain verdict", &line, false);
            return;
        }
        let devices = app.timeline.devices.clone();
        // Item 282: the verdict of the second's own record once it has arrived; the run's until then, and for a
        // minute's means past the raw retention.
        let second = &app.timeline.second;
        let current = second.record.as_ref().filter(|r| r.at == at);
        let own = current.filter(|r| r.scope == scores::Scope::Second);
        let verdict = own
            .and_then(|r| scores::record_verdict(&r.label, run, &p, &devices))
            .or_else(|| run.map(|r| explain_verdict(r, &p, &devices)));
        // The rows of this second, else, while its record is pending, the previous second's, drawn faint.
        let shown_record =
            current.or_else(|| second.record.as_ref().filter(|_| second.is_pending(at)));
        let block = shown_record
            .filter(|r| r.label.state != Some(State::Idle))
            .map(|r| {
                let minute = r.scope == scores::Scope::Minute;
                (
                    r,
                    minute,
                    scores::saturation(&r.label.resources, minute, &devices),
                )
            })
            .filter(|(_, _, b)| !b.rows.is_empty() || !b.off.is_empty());
        let why = own.zip(block.as_ref()).and_then(|(r, (_, _, b))| {
            scores::why_line(
                r.label.state,
                r.label.reason,
                &b.rows,
                &p,
                r.label.confidence,
            )
        });
        match &verdict {
            Some(v) => {
                widgets::named_value(ui, "Explain workload", &v.workload, false);
                let shown = widgets::named_value(ui, "Explain verdict", &v.limit, false);
                if let Some(h) = &v.limit_hover {
                    shown.on_hover_text(h);
                }
                for (name, line) in [
                    ("Explain tags", &v.tags),
                    ("Explain reason", &v.reason),
                    ("Explain why", &why),
                ] {
                    if let Some(line) = line {
                        widgets::named_value(ui, name, line, false);
                    }
                }
                if let Some(h) = &v.headroom {
                    widgets::named_value(ui, "Explain headroom", h, false)
                        .on_hover_text(scores::HEADROOM_HOVER);
                }
            }
            None => {
                widgets::named_value(ui, "Explain verdict", "No label for this second", false);
            }
        }
        if let Some((r, minute, b)) = &block {
            ui.add_space(4.0);
            scores::show(ui, b, *minute, r.at != at, &p);
        }
        if let Some((t, e)) = &second.error
            && *t == at
        {
            widgets::named_value(
                ui,
                "Explain scores status",
                &e.page_text("The saturation scores of this second could not be read"),
                false,
            );
        }
        // The programs: the episode's when it has some, else the session's, under the row they come from.
        let episode = limiter_episode_at(reply, at);
        let episode_top = episode
            .filter(|e| !e.top.is_empty())
            .map(|e| (top_noun(e.resource.as_str()), &e.top));
        let session_top = session
            .filter(|s| !s.top.is_empty() && episode_top.is_none())
            .map(|s| (SESSION_TOP, &s.top));
        let programs = |top: Option<(&str, &Vec<Share>)>| -> Option<UnderLine> {
            top.map(|(noun, t)| {
                (
                    "Explain top processes",
                    format!("Top processes by {noun}: {}", shares_text(t, &p)),
                    full_names(t),
                )
            })
        };
        let how = run.map(|r| how_long_row(r, episode, &p, dated, &devices));
        let session_line =
            session.map(|s| session_row(s, &p, dated, &devices, session_top.is_some()));
        let width = how
            .iter()
            .chain(&session_line)
            .map(|r| text_width(ui, &r.label))
            .fold(0.0, f32::max)
            .min(ROW_LABEL_MAX);
        if how.is_some() || session_line.is_some() {
            ui.add_space(4.0);
        }
        if let Some(row) = &how {
            let name = if episode.is_some() {
                "Explain episode"
            } else {
                "Explain span"
            };
            let under: Vec<UnderLine> = programs(episode_top).into_iter().collect();
            span_row(ui, width, name, row, &under);
        }
        if let (Some(row), Some(s)) = (&session_line, session) {
            let mut under: Vec<UnderLine> = programs(session_top).into_iter().collect();
            under.extend(frame_rates_text(s, &p).map(|f| ("Explain frame rates", f, None)));
            span_row(ui, width, "Explain session", row, &under);
        }
        match view {
            ExplainView::Pending(_) => {
                widgets::named_value(ui, "Explain status", "Explaining", false);
            }
            ExplainView::Failed(_, e) => {
                widgets::named_value(
                    ui,
                    "Explain status",
                    &e.page_text("The explanation could not be made"),
                    false,
                );
            }
            ExplainView::Expired(_) => {
                let text = raw_expired_sentence(app.model.settings.as_ref());
                widgets::named_value(ui, "Explain status", &text, false);
            }
            ExplainView::NotRead(_, what) => {
                widgets::named_value(ui, "Explain status", what.text(), false);
            }
            ExplainView::Answer(r) => {
                // Item 571: a second recomputed without some of its stored measurements.
                if let Some(series) = explained_without(&r) {
                    widgets::named_value(
                        ui,
                        "Explain note",
                        &explained_without_text(&series),
                        false,
                    );
                }
                trace_fold(ui, app, &r, (&p, dated), lanes)
            }
        }
    });
}

/// The fold "How Perfy decided": the warm-up of the recompute, the key of the trace's notation ([`TRACE_KEY`]), then
/// the classifier's trace in local time; the header's hover text gives the trace's line count and the start of the
/// recompute.
fn trace_fold(
    ui: &mut egui::Ui,
    app: &App,
    r: &ExplainReply,
    (p, dated): (&FormatProfile, bool),
    lanes: Option<f32>,
) {
    let adapters = net_adapters(&app.model);
    let devices = app.model.device_names();
    let warm_up = p.duration(r.at.micros_since(r.from) as f64 / 1e6);
    let fold = egui::CollapsingHeader::new(TRACE_FOLD)
        .id_salt("timeline-trace")
        .default_open(false)
        .show(ui, |ui| {
            widgets::named_value(
                ui,
                "Explain warm-up",
                // At most: the recompute reads the stored seconds of that span, and the trace's first line says how
                // many it had (513-tests-6).
                &format!("Warm-up: up to {warm_up} of stored data before this second"),
                false,
            );
            if !r.lines.is_empty() {
                // Wrapped as the trace's lines are, so that a tag stays with its words.
                let key = ui.label(RichText::new(trace_line_text(TRACE_KEY)).weak());
                key.widget_info(|| {
                    let mut info =
                        egui::WidgetInfo::labeled(egui::Role::Unknown, true, "Explain trace key");
                    info.current_text_value = Some(TRACE_KEY.to_owned());
                    info
                });
            }
            // LE-17 (BC-2856): under the lanes the trace takes the page's view height, whatever part of the view
            // is left where it starts (egui gave it that part, at least 64 points: about 4 of its 58 lines at the
            // bottom of the page); beside them, what the lanes leave in the panel.
            let view = (ui.clip_rect().height() - 2.0 * CARD_CHROME).max(EXPLAIN_MIN);
            let room = lanes.map_or(view, |h| {
                (h - ui.min_rect().height() - CARD_CHROME).clamp(EXPLAIN_MIN, EXPLAIN_MAX)
            });
            // A whole number of text rows, the lines without spacing between them, so that the box does not end in
            // the middle of a line (LUI-60).
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let row = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap("0".to_owned(), font, Color32::WHITE)
                    .size()
                    .y
            });
            let height = whole_rows(room, row);
            let trace = egui::ScrollArea::vertical()
                .id_salt("timeline-explain")
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, l) in r.lines.iter().enumerate() {
                        let text = disk_names(
                            &adapter_names(&trace_local(&safe(&l.0), p), &adapters),
                            &devices,
                        );
                        let shown = ui.label(RichText::new(trace_line_text(&text)).monospace());
                        shown.widget_info(|| {
                            let mut info = egui::WidgetInfo::labeled(
                                egui::Role::Unknown,
                                true,
                                format!("Explain line {}", i + 1),
                            );
                            info.current_text_value = Some(text.clone());
                            info
                        });
                    }
                });
            crate::ui::widgets::name_scroll_bars(ui.ctx(), trace.id, "Explain trace");
        });
    fold.header_response.on_hover_text(format!(
        "The classifier's trace: {} lines, times in local time, recomputed from the stored data since {}",
        r.lines.len(),
        when(p, r.from, dated)
    ));
}

/// The events of the range, and a note for what the reply left out. DEC-139: the runs, episodes and sessions are
/// not listed here; a click on the lanes explains them in the Explain panel, and Sessions & events lists them.
/// The texts of the events of an answer: the fold's title (none without an event or a count left out), its lines, the
/// minor ones apart, and the count the service's cap left out.
#[derive(Debug, Clone, PartialEq, Default)]
struct EventTexts {
    title: Option<String>,
    main: Vec<String>,
    minor: Vec<String>,
    left_out: Option<String>,
}

fn event_texts(reply: &TimelineReply, p: &FormatProfile) -> EventTexts {
    let dated = dated(p, reply.from, reply.to);
    // H3-07 (BC-1055): the number of events the service's cap left out, so that the count is not read as a total.
    let left_out = glossary::events_left_out(reply.notes.iter().map(|n| n.0.as_str()));
    let rows = crate::ui::pages::sessions::event_rows(reply.events.iter());
    if rows.is_empty() && left_out == 0 {
        return EventTexts::default();
    }
    let title = if left_out > 0 {
        format!(
            "Events ({} listed, {} more not listed)",
            rows.len(),
            p.number(left_out as f64, 0)
        )
    } else {
        format!("Events ({})", rows.len())
    };
    let line = |r: &&glossary::EventRow| {
        // BC-3132: an annotation reads "Note: ..." and a run "took ..., CPU time ...", as on the Advice page.
        let (label, text) = glossary::event_line(r.kind, &r.text);
        // The date only when the range covers more than one day (LUI-58).
        format!("{}  {label}: {text}", when(p, r.at, dated))
    };
    // LE-20 (U24 a, U34 A): the changes of one second grouped per device, newest first; H2-15: the minor changes are
    // folded after the others.
    let (main, minor): (Vec<&glossary::EventRow>, Vec<&glossary::EventRow>) =
        rows.iter().partition(|r| !r.is_minor());
    EventTexts {
        title: Some(title),
        main: main.iter().map(line).collect(),
        minor: minor.iter().map(line).collect(),
        left_out: glossary::events_left_out_text(p, left_out),
    }
}

fn events_part(ui: &mut egui::Ui, app: &App, reply: &Answered, events: Option<&EventTexts>) {
    let fresh;
    let events = match events {
        Some(events) => events,
        None => {
            fresh = event_texts(reply, &app.profile);
            &fresh
        }
    };
    if let Some(title) = &events.title {
        egui::CollapsingHeader::new(title.as_str())
            .id_salt("timeline-events")
            .default_open(true)
            .show(ui, |ui| {
                for (i, line) in events.main.iter().enumerate() {
                    widgets::named_value(ui, &format!("Bottlenecks event {}", i + 1), line, false);
                }
                widgets::minor_changes(
                    ui,
                    "timeline-minor-events",
                    "Bottlenecks minor event",
                    &events.minor,
                );
                if let Some(text) = &events.left_out {
                    widgets::named_value(ui, "Bottlenecks events left out", text, false);
                }
            });
    }
    for (name, count, what, advice) in [
        (
            "Runs left out",
            reply.runs_left_out,
            "runs",
            "choose a shorter range",
        ),
        (
            "Episodes left out",
            reply.episodes_left_out,
            "episodes",
            "choose a shorter range",
        ),
        (
            "Sessions left out",
            reply.sessions_left_out,
            "sessions",
            "Sessions & events lists them",
        ),
    ] {
        if count > 0 {
            widgets::named_value(
                ui,
                name,
                &format!("{count} more {what} are not shown; {advice}"),
                false,
            );
        }
    }
    if let Some(text) = not_read_left_out_text(reply.not_read_left_out) {
        widgets::named_value(ui, "Not-read spans left out", &text, false);
    }
}

/// Review 531-window-2: what a page says when the answer left out not-read spans (the oldest, past the wire's cap):
/// their seconds are drawn and worded as gaps. `None` when none was left out.
pub fn not_read_left_out_text(count: u32) -> Option<String> {
    (count > 0).then(|| {
        format!(
            "{} of stored labels that do not decode {} not shown: {} seconds are drawn as gaps. Choose a shorter range \
             to see {}.",
            crate::ui::glossary::counted(count, "older span", "older spans"),
            if count == 1 { "is" } else { "are" },
            if count == 1 { "its" } else { "their" },
            if count == 1 { "it" } else { "them" },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LE-17: the trace header's shortened interface GUID reads as the adapter's name; a brace that is not one and
    /// text that is not ASCII stay as they are, without a panic.
    #[test]
    fn the_trace_names_network_adapters() {
        let adapters = vec![("90d4b67a".to_owned(), "Wi-Fi".to_owned())];
        assert_eq!(
            adapter_names(
                "resources: GPU 0 = AMD Radeon RX 9070, Network 0 = {90D4B67A...}",
                &adapters
            ),
            "resources: GPU 0 = AMD Radeon RX 9070, Network 0 = Wi-Fi"
        );
        for kept in ["a { brace", "{90d4b67\u{e9}...}", "\u{e9}{", "{", ""] {
            assert_eq!(adapter_names(kept, &adapters), kept);
        }
    }

    /// Item 623 (A-09): the trace's drives read as the rest of the window names them, by letters, model and medium;
    /// two drives of one model and a model the inventory does not list keep the trace's words, and a model's own
    /// ", " stays inside its item.
    #[test]
    fn the_trace_names_drives_by_letter_model_and_medium() {
        let devices = DeviceNames::from_items([
            ("disk.0.model", "Big Disk"),
            ("disk.0.class", "hdd"),
            ("disk.0.volumes", "D:"),
            ("disk.1.model", "Fast, Drive"),
            ("disk.1.class", "nvme"),
            ("disk.1.volumes", "C:"),
            ("disk.2.model", "Twin"),
            ("disk.3.model", "Twin"),
        ]);
        assert_eq!(
            disk_names(
                "resources: GPU 0 = G, Disk 0 = Big Disk, Disk 1 = Fast, Drive, Disk 2 = Twin, Disk 3 = Gone, \
                 Network 0 = Wi-Fi",
                &devices
            ),
            "resources: GPU 0 = G, Disk 0 = D: Big Disk (HDD), Disk 1 = C: Fast, Drive (NVMe), Disk 2 = Twin, \
             Disk 3 = Gone, Network 0 = Wi-Fi"
        );
        assert_eq!(
            disk_names("Disk 0 = Big Disk", &devices),
            "Disk 0 = Big Disk"
        );
    }

    /// DEC-218 (BC-3040): an interface identifier the window does not name, the shortened form or a whole braced
    /// GUID, reads as an unknown adapter, never by its digits; it stayed "Network 1 = {0badc0de...}". A whole GUID
    /// of a named adapter reads its name.
    #[test]
    fn the_trace_shows_no_digit_of_an_interface_guid() {
        let adapters = vec![("90d4b67a".to_owned(), "Wi-Fi".to_owned())];
        assert_eq!(
            adapter_names("Network 1 = {0badc0de...}, x", &adapters),
            format!("Network 1 = {UNKNOWN_ADAPTER}, x")
        );
        assert_eq!(
            adapter_names(
                "a {0BADC0DE-1111-2222-3333-444455556666} b {90d4b67a-1111-2222-3333-444455556666}",
                &adapters
            ),
            format!("a {UNKNOWN_ADAPTER} b Wi-Fi")
        );
        // 8 hex digits two adapters share are no name either (`net_adapters` leaves them out).
        assert_eq!(
            adapter_names("{90d4b67a...}", &[]),
            UNKNOWN_ADAPTER.to_owned()
        );
        // Review nit: the digits braced alone, and a GUID cut before its end, are identifiers too; they stayed.
        assert_eq!(
            adapter_names("x {90D4B67A} y {0badc0de}", &adapters),
            format!("x Wi-Fi y {UNKNOWN_ADAPTER}")
        );
        assert_eq!(
            adapter_names("Network 2 = {0badc0de-1111-22", &adapters),
            format!("Network 2 = {UNKNOWN_ADAPTER}")
        );
    }

    /// BC-762: a confidence read from the pipe may be NaN or infinite; egui's `gamma_multiply` panics on a factor
    /// that is not finite, so the shade of a segment must not pass it on.
    #[test]
    fn a_segment_shade_survives_any_confidence() {
        let c = Color32::from_rgb(200, 100, 50);
        for confidence in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 7.0, 0.5] {
            let shaded = shaded(c, Some(confidence), true);
            assert!(shaded.a() >= 89, "{confidence}: {shaded:?}");
        }
        assert_eq!(shaded(c, Some(f32::NAN), true), shaded(c, None, true));
    }

    /// BC-264: a trace line breaks only after a comma, a semicolon or a colon.
    #[test]
    fn trace_lines_break_between_their_parts() {
        assert_eq!(
            trace_line_text("GPU[0]: raw 0.960, S~ 0.940, ON (up 89, down 0)"),
            "GPU[0]: raw\u{a0}0.960, S~\u{a0}0.940, ON\u{a0}(up\u{a0}89, down\u{a0}0)"
        );
        assert_eq!(trace_line_text("  [x] g"), "\u{a0}\u{a0}[x]\u{a0}g");
    }
    use perfy_wire::timeline::Name;

    fn t(s: i64) -> Timestamp {
        Timestamp::from_secs(1_791_072_000 + s)
    }

    fn run(from: i64, to: i64, state: LabelState, limiter: Option<&str>) -> TimelineRun {
        TimelineRun {
            from: t(from),
            to: t(to),
            seconds: u32::try_from(to - from).expect("short"),
            state,
            limiter: limiter.and_then(Name::cut),
            also_on: Vec::new(),
            workload: Some(3),
            confidence: Some(0.8),
            reason: None,
            tags: Vec::new(),
        }
    }

    fn reply(runs: Vec<TimelineRun>) -> TimelineReply {
        TimelineReply {
            from: t(0),
            to: t(240),
            per: TimelinePer::Second,
            workload: None,
            runs,
            runs_left_out: 0,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn zone(bias_min: i32) -> crate::ui::tz::TimeZone {
        crate::ui::tz::TimeZone {
            name: "test".to_owned(),
            bias_min,
            daylight: None,
            fallback: false,
            windows: None,
        }
    }

    fn episode(from: i64, to: i64, resource: &str) -> EpisodeLine {
        EpisodeLine {
            start: t(from),
            end: t(to),
            resource: Name::cut(resource).expect("a name"),
            sustained: false,
            confidence: 0.8,
            workload: Some(2),
            tags: Vec::new(),
            top: Vec::new(),
        }
    }

    /// Bug class BC-2958: the episode of a second was the latest to start of any resource, so a GPU-limited second
    /// showed the VRAM's episode, which started later inside the GPU's. It is the limiter's, in either order.
    #[test]
    fn a_limited_second_takes_the_episode_of_its_limiter() {
        let mut r = reply(vec![run(0, 240, LabelState::Limited, Some("GPU"))]);
        r.episodes = vec![episode(10, 200, "GPU"), episode(20, 100, "VRAM")];
        let resource =
            |r: &TimelineReply, s: i64| episode_at(r, t(s)).map(|e| e.resource.as_str().to_owned());
        assert_eq!(resource(&r, 50).as_deref(), Some("GPU"));
        r.episodes.reverse();
        assert_eq!(resource(&r, 50).as_deref(), Some("GPU"));
        // No episode of the limiter covers the second: none, not the VRAM's.
        r.episodes = vec![episode(20, 100, "VRAM")];
        assert_eq!(resource(&r, 50), None);
        assert!(limiter_episode_at(&r, t(50)).is_none());
    }

    /// BC-2958: a second that is not limited, or that no run covers, takes the latest episode to start that holds it.
    #[test]
    fn a_second_without_a_limiter_takes_the_latest_episode() {
        let mut r = reply(vec![run(0, 120, LabelState::Unconstrained, None)]);
        r.episodes = vec![episode(10, 200, "GPU"), episode(20, 100, "VRAM")];
        for s in [50, 150] {
            assert_eq!(
                episode_at(&r, t(s)).map(|e| e.resource.as_str()),
                Some(if s < 100 { "VRAM" } else { "GPU" }),
                "{s}"
            );
            assert!(limiter_episode_at(&r, t(s)).is_none());
        }
    }

    fn settings(choice: Choice) -> Option<Result<SettingsReply, SourceError>> {
        Some(Ok(SettingsReply {
            choice,
            pending: None,
            recording: perfy_wire::settings::Recording::On,
            error: None,
            profile: perfy_wire::settings::MeasuredProfile::default(),
        }))
    }

    /// Bug class BC-2959: the raw retention is the one of the service's choice (1, 7 or 30 days, or forever), not
    /// 30 days; before the settings are known or without them, the default choice's 30 days.
    #[test]
    fn the_raw_retention_follows_the_services_choice() {
        let days = |c: Choice| raw_days(settings(c).as_ref());
        assert_eq!(days(Choice::OneDay), Some(1));
        assert_eq!(days(Choice::OneWeek), Some(7));
        assert_eq!(days(Choice::OneMonth), Some(30));
        assert_eq!(days(Choice::TwoYears), Some(30));
        assert_eq!(days(Choice::KeepEverything), None);
        assert_eq!(raw_days(None), Some(30));
        let failed = Some(Err(SourceError::new(ErrorKind::Server, "x")));
        assert_eq!(raw_days(failed.as_ref()), Some(30));
    }

    /// Item 527 (BC-3432): Explain decides from the raw retention of the connection's settings once they are known: the
    /// service's choice, or the default 30 days from a service without them (`Unsupported`); before they are known,
    /// and after a failed request of them, no cutoff, and the service says whether it holds the second. With the
    /// default 30 days there, a second 40 days old under "Keep everything" was not asked.
    #[test]
    fn the_explain_cutoff_waits_for_the_settings_of_the_connection() {
        let now = Timestamp::from_secs(1_791_072_000 + 15 * 3600);
        let cutoff = |c: Choice| explain_cutoff(now, settings(c).as_ref());
        let failed = |kind| explain_cutoff(now, Some(&Err(SourceError::new(kind, "x"))));
        assert_eq!(
            [
                explain_cutoff(now, None),
                failed(ErrorKind::Timeout),
                failed(ErrorKind::Server),
                cutoff(Choice::KeepEverything),
                cutoff(Choice::OneWeek),
                failed(ErrorKind::Unsupported),
            ],
            [
                None,
                None,
                None,
                None,
                raw_cutoff(now, Some(7)),
                raw_cutoff(now, Some(30))
            ]
        );
    }

    /// BC-2959: the cutoff is the start of the UTC day `days` before today's, as the store's daily job counts.
    #[test]
    fn the_raw_cutoff_counts_whole_utc_days_before_today() {
        // 2026-10-04T15:30:00Z.
        let now = Timestamp::from_secs(1_791_072_000 + 15 * 3600 + 1800);
        let day = |d: i64| Timestamp::from_secs(1_791_072_000 - d * 86_400);
        assert_eq!(raw_cutoff(now, Some(1)), Some(day(1)));
        assert_eq!(raw_cutoff(now, Some(7)), Some(day(7)));
        assert_eq!(raw_cutoff(now, None), None);
        for extreme in [i64::MIN, i64::MAX] {
            let _ = raw_cutoff(Timestamp::from_micros(extreme), Some(i64::MAX));
        }
    }

    /// BC-3522 (an instance of BC-3260): the Explain panel's expired sentence names the days only from known settings or
    /// from a service without them; while the settings are unknown or their request failed, it names no duration.
    #[test]
    fn the_expired_sentence_names_no_default_while_the_settings_are_unknown() {
        let none = raw_expired_text(None);
        assert_eq!(raw_expired_sentence(None), none, "settings unknown");
        for kind in [ErrorKind::Timeout, ErrorKind::Server] {
            let failed = Err(SourceError::new(kind, "x"));
            assert_eq!(
                raw_expired_sentence(Some(&failed)),
                none,
                "failed: {kind:?}"
            );
        }
        let unsupported = Err(SourceError::new(ErrorKind::Unsupported, "x"));
        assert_eq!(
            raw_expired_sentence(Some(&unsupported)),
            raw_expired_text(Some(30))
        );
        let week = settings(Choice::OneWeek);
        assert_eq!(
            raw_expired_sentence(week.as_ref()),
            raw_expired_text(Some(7))
        );
        let forever = settings(Choice::KeepEverything);
        assert_eq!(raw_expired_sentence(forever.as_ref()), none);
    }

    /// BC-2959: the sentence names the days kept.
    #[test]
    fn the_expired_sentence_names_the_days_kept() {
        assert!(raw_expired_text(Some(1)).starts_with("Second-by-second detail is kept 1 day ("));
        assert!(raw_expired_text(Some(7)).starts_with("Second-by-second detail is kept 7 days ("));
        assert!(raw_expired_text(None).starts_with("No second-by-second detail is stored"));
        for d in [Some(1), Some(7), Some(30), None] {
            assert!(!raw_expired_text(d).contains("30 days") || d == Some(30));
        }
    }

    /// BC-765: a run of a reply may span any time; the bins of a run longer than the page can ask for (31 days in
    /// minutes) are not made, instead of one entry per bin (billions of them for a run of years, which filled the
    /// memory of the window).
    #[test]
    fn a_run_far_longer_than_any_range_makes_no_bins() {
        let zone = crate::ui::tz::TimeZone::utc();
        let minutes = |n: i64| {
            let mut r = reply(vec![run(0, n * 60, LabelState::Limited, Some("CPU_ALL"))]);
            r.to = t(n * 60);
            r
        };
        assert_eq!(strips(&minutes(60), 60, &zone).len(), 60);
        assert_eq!(strips(&minutes(44_640), 60, &zone).len(), 44_640, "31 days");
        assert!(strips(&minutes(1_000_000), 60, &zone).is_empty());
    }

    /// TL-AGG: the part with the most seconds is the strip's, with its share of the recorded seconds.
    #[test]
    fn a_strip_takes_the_limiter_with_the_most_seconds_and_its_share() {
        let mut r = reply(vec![
            run(0, 180, LabelState::Limited, Some("CPU_ALL")),
            run(180, 270, LabelState::Limited, Some("GPU")),
            run(270, 300, LabelState::Idle, None),
        ]);
        r.to = t(300);
        let s = strips(&r, 300, &crate::ui::tz::TimeZone::utc());
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].top(), Some(&Part::Resource("CPU_ALL".to_owned())));
        assert!((s[0].share() - 0.6).abs() < 1e-9);
        assert_eq!((s[0].from, s[0].to), (t(0), t(300)));
    }

    /// TL-AGG: ties go to the resource order, then resources before states.
    #[test]
    fn a_tie_goes_to_the_resource_order_then_to_resources_before_states() {
        let tie = |first: (&str, LabelState), second: (&str, LabelState)| {
            fn limiter(n: &str) -> Option<&str> {
                (!n.is_empty()).then_some(n)
            }
            let r = reply(vec![
                run(0, 150, first.1, limiter(first.0)),
                run(150, 300, second.1, limiter(second.0)),
            ]);
            strips(&r, 300, &crate::ui::tz::TimeZone::utc())[0]
                .top()
                .cloned()
        };
        let gpu_first = tie(
            ("GPU", LabelState::Limited),
            ("CPU_ALL", LabelState::Limited),
        );
        let cpu_first = tie(
            ("CPU_ALL", LabelState::Limited),
            ("GPU", LabelState::Limited),
        );
        assert_eq!(
            gpu_first, cpu_first,
            "the order of the runs does not matter"
        );
        assert!(resource_rank("CPU_ALL") < resource_rank("GPU"));
        assert_eq!(cpu_first, Some(Part::Resource("CPU_ALL".to_owned())));
        assert_eq!(
            tie(("", LabelState::Idle), ("GPU", LabelState::Limited)),
            Some(Part::Resource("GPU".to_owned()))
        );
    }

    /// TL-AGG: bins follow the local clock (here UTC+05:45, so 30 min bins start at :15 and :45 UTC), and the
    /// first and last strips are clipped to the range.
    #[test]
    fn bins_are_aligned_to_the_local_clock_and_clipped_to_the_range() {
        let mut r = reply(vec![run(0, 3600, LabelState::Idle, None)]);
        r.to = t(3600);
        let s = strips(&r, 1800, &zone(-345));
        let edges: Vec<(i64, i64)> = s
            .iter()
            .map(|x| {
                (
                    x.from.micros() / 1_000_000 - t(0).micros() / 1_000_000,
                    x.to.micros() / 1_000_000 - t(0).micros() / 1_000_000,
                )
            })
            .collect();
        assert_eq!(edges, vec![(0, 900), (900, 2700), (2700, 3600)]);
        // Half the seconds of the first bin's run belong to it, and the shares of each bin stay whole.
        assert!(s.iter().all(|x| (x.share() - 1.0).abs() < 1e-9));
    }

    /// TL-AGG: the hover breakdown names the glossary's resources, then the states, with a no-break space before %.
    #[test]
    fn the_breakdown_lists_shares_in_glossary_names() {
        let r = reply(vec![
            run(0, 186, LabelState::Limited, Some("GPU")),
            run(186, 261, LabelState::Limited, Some("CPU_ALL")),
            run(261, 300, LabelState::Unconstrained, None),
        ]);
        let s = strips(&r, 300, &crate::ui::tz::TimeZone::utc());
        assert_eq!(
            strip_lines(&s[0], &FormatProfile::en_us(), &DeviceNames::default()),
            [
                "Limited by: GPU 62\u{a0}%, CPU (all cores) 25\u{a0}%",
                "Not limited: 13\u{a0}%"
            ]
        );
    }

    /// A reply of 15 minutes with mixed workloads and two gaps: bin 0 (0-300 s) is 80 % workload 2 and 20 % workload
    /// 3, bin 1 (300-600 s) 120 s without a workload, 60 s of workload 3 and 120 s not recorded, bin 2 (600-900 s)
    /// 60 s of workload 2 and 240 s not recorded.
    fn mixed() -> TimelineReply {
        let with = |mut r: TimelineRun, w: Option<u8>| {
            r.workload = w;
            r
        };
        let mut r = reply(vec![
            with(run(0, 240, LabelState::Limited, Some("GPU")), Some(2)),
            with(run(240, 300, LabelState::Limited, Some("CPU_ALL")), Some(3)),
            with(run(300, 420, LabelState::Idle, None), None),
            with(run(420, 480, LabelState::Limited, Some("CPU_ALL")), Some(3)),
            with(run(600, 660, LabelState::Limited, Some("GPU")), Some(2)),
        ]);
        r.to = t(900);
        r
    }

    fn lanes_of(r: &TimelineReply, bin_s: i64) -> Vec<Lane> {
        let c = Colours::from_visuals(&crate::ui::visuals(egui::Theme::Dark));
        let strips = if bin_s > 1 {
            strips(r, bin_s, &crate::ui::tz::TimeZone::utc())
        } else {
            Vec::new()
        };
        build_lanes(&r.clone().into(), &TimelineState::default(), &c, &strips)
    }

    fn spans(lane: &Lane) -> Vec<(i64, i64)> {
        lane.segments
            .iter()
            .map(|s| {
                (
                    (s.from - t(0).micros()) / 1_000_000,
                    (s.to - t(0).micros()) / 1_000_000,
                )
            })
            .collect()
    }

    /// TL-AGG: at 5 min the workload lane shows the workload with the most seconds of each bin (none where "no
    /// workload" leads), and the not-recorded lane the bins that are mostly not recorded.
    #[test]
    fn every_lane_is_aggregated_into_bins() {
        let lanes = lanes_of(&mixed(), 300);
        let names: Vec<&str> = lanes.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Workload", "Limited by", "Not recorded"]);
        assert_eq!(spans(&lanes[0]), [(0, 300), (600, 900)]);
        assert_eq!(lanes[0].segments[0].text, Some(workload_text(Some(2))));
        assert_eq!(spans(&lanes[1]), [(0, 300), (300, 600), (600, 900)]);
        assert_eq!(spans(&lanes[2]), [(600, 900)]);
    }

    /// Item 313: six touching 100 s runs of one workload, the limiter changing at each and the confidence alternating
    /// between 0.9 and 0.5; `gap` leaves 100 s without a run after the third.
    fn six_runs(gap: bool) -> TimelineReply {
        let limiters = ["CPU_ALL", "GPU", "CPU_1T", "GPU", "CPU_ALL", "GPU"];
        let runs = limiters
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let from = 100 * i as i64 + if gap && i >= 3 { 100 } else { 0 };
                let mut r = run(from, from + 100, LabelState::Limited, Some(l));
                r.confidence = Some(if i % 2 == 0 { 0.9 } else { 0.5 });
                r
            })
            .collect();
        let mut r = reply(runs);
        r.to = t(700);
        r
    }

    fn lanes_shaded(r: &TimelineReply, shade: bool) -> Vec<Lane> {
        let c = Colours::from_visuals(&crate::ui::visuals(egui::Theme::Dark));
        let state = TimelineState {
            shade,
            ..TimelineState::default()
        };
        build_lanes(&r.clone().into(), &state, &c, &[])
    }

    /// Item 313: without shading by confidence, the six touching runs of one workload are one Workload segment, named
    /// once, over the six Limited by segments (one per run), as Measurements' lanes item draws them.
    #[test]
    fn touching_runs_of_one_workload_are_one_workload_segment() {
        let lanes = lanes_shaded(&six_runs(false), false);
        assert_eq!(
            (spans(&lanes[0]), lanes[1].segments.len()),
            (vec![(0, 600)], 6)
        );
    }

    /// Item 313: with "Shade by confidence" on, runs of another confidence have another fill and keep their own
    /// Workload segments.
    #[test]
    fn shaded_runs_of_another_confidence_keep_their_workload_segments() {
        let lanes = lanes_shaded(&six_runs(false), true);
        assert_eq!(lanes[0].segments.len(), 6);
    }

    /// Item 313: a gap between runs of one workload keeps a Workload segment either side of it.
    #[test]
    fn a_gap_keeps_a_workload_segment_either_side() {
        let lanes = lanes_shaded(&six_runs(true), false);
        assert_eq!(spans(&lanes[0]), [(0, 300), (400, 700)]);
    }

    /// Item 313: touching bins led by one workload are one Workload segment while the page does not shade.
    #[test]
    fn touching_bins_of_one_workload_are_one_workload_segment() {
        let mut r = six_runs(false);
        r.to = t(600);
        assert_eq!(spans(&lanes_of(&r, 300)[0]), [(0, 600)]);
    }

    /// Item 313: a strip of a merged Workload segment gives the segment's span after its own shares; a segment no
    /// longer than the strip gives no such line.
    #[test]
    fn the_workload_hover_of_a_bin_gives_its_stretch() {
        let mut r = six_runs(false);
        r.to = t(600);
        let bins = strips(&r, 300, &crate::ui::tz::TimeZone::utc());
        let lanes = lanes_of(&r, 300);
        let p = FormatProfile::en_us();
        let stretch = lanes::segment_at(&lanes[0].segments, t(50).micros());
        let alone = Segment {
            from: t(0).micros(),
            to: t(300).micros(),
            fill: Fill::Solid(Color32::WHITE),
            text: Some(workload_text(Some(3))),
        };
        assert_eq!(
            (
                bin_stretch_line(&bins[0], stretch, &p, false),
                bin_stretch_line(&bins[0], Some(&alone), &p, false),
            ),
            (
                Some(format!(
                    "Mostly {}, {} ({})",
                    workload_text(Some(3)),
                    span_text(&p, t(0), t(600), false),
                    p.duration(600.0)
                )),
                None,
            )
        );
    }

    /// Item 313: on the Workload lane the hover gives the span of the merged segment in the workload line, and the
    /// run's own span first; a segment no longer than the run leaves the run's block as it is.
    #[test]
    fn the_workload_hover_gives_the_stretch_and_the_run() {
        let r = six_runs(false);
        let lanes = lanes_shaded(&r, false);
        let p = FormatProfile::en_us();
        let run = &r.runs[2];
        let stretch = lanes::segment_at(&lanes[0].segments, t(250).micros());
        let lines = stretch_lines(run, stretch, &p, false, &DeviceNames::default());
        let alone = Segment {
            from: run.from.micros(),
            to: run.to.micros(),
            fill: Fill::Solid(Color32::WHITE),
            text: None,
        };
        assert_eq!(
            (
                lines.get(0..2).map(<[String]>::to_vec),
                stretch_lines(run, Some(&alone), &p, false, &DeviceNames::default()),
            ),
            (
                Some(vec![
                    format!(
                        "{} ({})",
                        span_text(&p, t(200), t(300), false),
                        p.duration(100.0)
                    ),
                    format!(
                        "Workload: {}, {} ({})",
                        workload_text(Some(3)),
                        span_text(&p, t(0), t(600), false),
                        p.duration(600.0)
                    ),
                ]),
                run_lines(run, &p, false, &DeviceNames::default()),
            )
        );
    }

    /// TL-AGG: the workload shares and the share not recorded of each bin, for the hover.
    #[test]
    fn the_bins_give_the_shares_of_the_workloads_and_of_the_unrecorded_seconds() {
        let s = strips(&mixed(), 300, &crate::ui::tz::TimeZone::utc());
        let p = FormatProfile::en_us();
        assert_eq!(
            workload_lines(&s[0], &p),
            [format!(
                "Workload: {} 80\u{a0}%, {} 20\u{a0}%",
                workload_text(Some(2)),
                workload_text(Some(3))
            )]
        );
        assert_eq!(
            workload_lines(&s[1], &p),
            [format!(
                "Workload: No workload 67\u{a0}%, {} 33\u{a0}%",
                workload_text(Some(3))
            )]
        );
        let unrecorded: Vec<u32> = s
            .iter()
            .map(|x| (100.0 * x.unrecorded_share()).round() as u32)
            .collect();
        assert_eq!(unrecorded, [0, 40, 80]);
        assert_eq!(
            s.iter().map(Strip::mostly_unrecorded).collect::<Vec<_>>(),
            [false, false, true]
        );
    }

    /// TL-AGG: equal seconds go to the workload filter's order, "No workload" last.
    #[test]
    fn a_workload_tie_goes_to_the_filters_order_and_no_workload_comes_last() {
        let with = |from: i64, w: Option<u8>| {
            let mut r = run(from, from + 100, LabelState::Idle, None);
            r.workload = w;
            r
        };
        let mut r = reply(vec![with(0, None), with(100, Some(3)), with(200, Some(2))]);
        r.to = t(300);
        let s = strips(&r, 300, &crate::ui::tz::TimeZone::utc());
        let order: Vec<Option<u8>> = s[0].workloads.iter().map(|(w, _)| *w).collect();
        assert_eq!(order, [Some(2), Some(3), None]);
    }

    /// DETAILS-TOGGLE: on and off differ in fill, and the strong text keeps the contrast floor on both fills in the
    /// dark and the light theme.
    #[test]
    fn the_details_toggle_differs_on_and_off_and_keeps_its_contrast() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let v = crate::ui::visuals(theme);
            let (on, off) = (details_look(&v, true), details_look(&v, false));
            assert_eq!(on.fill, v.selection.bg_fill, "{theme:?}");
            assert_ne!(on.fill, off.fill, "{theme:?}");
            for look in [on, off] {
                let ratio = crate::ui::contrast(look.text, look.fill);
                assert!(ratio >= crate::ui::MIN_CONTRAST, "{theme:?}: {ratio:.2}:1");
            }
        }
    }

    /// TL-AGG: "Per second" keeps the exact runs on every lane, the gaps between them in the not-recorded lane.
    #[test]
    fn per_second_keeps_the_exact_runs_on_every_lane() {
        let lanes = lanes_of(&mixed(), 1);
        assert_eq!(
            spans(&lanes[0]),
            [(0, 240), (240, 300), (420, 480), (600, 660)]
        );
        assert_eq!(spans(&lanes[1]).len(), 5);
        assert_eq!(spans(&lanes[2]), [(480, 600), (660, 900)]);
    }

    /// TL-AGG: "Per second" is the default up to 6 h and falls back to 1 min beyond, keeping the choice.
    #[test]
    fn per_second_is_the_default_up_to_6_h_and_falls_back_to_one_minute() {
        let (hour, day) = (3600 * SECOND_US, 86_400 * SECOND_US);
        let mut state = TimelineState::default();
        assert_eq!(state.strip_size(hour), StripSize::Second);
        assert_eq!(state.strip_size(day), StripSize::Min1);
        state.strip = Some(StripSize::Second);
        assert_eq!(state.strip_size(day), StripSize::Min1);
        assert_eq!(state.strip_size(day).per(), TimelinePer::Minute);
        assert_eq!(state.strip_size(hour), StripSize::Second);
        state.strip = Some(StripSize::Min30);
        assert_eq!(state.strip_size(hour).per(), TimelinePer::Minute);
    }

    /// SD9 (item 297): of a range longer than the 31 days the service answers, the last 31 days are asked, per minute;
    /// a shorter range is asked whole, per second up to 6 h; Measurements' lanes item and Bottlenecks without a
    /// strip choice or filter ask one key.
    #[test]
    fn the_timeline_asks_the_last_31_days_of_a_longer_range() {
        let year = (t(0), t(366 * 86_400));
        let ((from, to), clipped) = asked_part(year);
        assert!(clipped);
        assert_eq!((from, to), (t(335 * 86_400), t(366 * 86_400)));
        let key = runs_key(year, None, None);
        assert_eq!((key.range(), key.per), ((from, to), TimelinePer::Minute));
        assert_eq!(asked_part((t(0), t(3600))), ((t(0), t(3600)), false));
        assert_eq!(
            runs_key((t(0), t(3600)), None, None).per,
            TimelinePer::Second
        );
        assert_eq!(
            runs_key((t(0), t(3600)), None, None),
            runs_key((t(0), t(3600)), Some(StripSize::Second), None)
        );
        assert_ne!(
            runs_key((t(0), t(3600)), None, None),
            runs_key((t(0), t(3600)), None, Some(3)),
            "a workload filter is another key"
        );
        // Never panics, whatever the range.
        for (a, b) in [(i64::MIN, i64::MAX), (i64::MAX, i64::MIN), (0, 0), (-1, 1)] {
            let range = (Timestamp::from_micros(a), Timestamp::from_micros(b));
            let _ = runs_key(range, Some(StripSize::Min30), None);
        }
    }

    /// LUI-07: two GPUs are not two lanes named "GPU"; a lone GPU keeps the short name.
    #[test]
    fn lanes_of_two_gpus_name_their_instance() {
        let codes = |c: &[&str]| c.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            lane_names(&codes(&["CPU_ALL", "GPU 1002:13C0", "GPU 1002:7550"])),
            [
                resource_text("CPU_ALL", &DeviceNames::default()).0,
                "GPU 1002:13C0".to_owned(),
                "GPU 1002:7550".to_owned()
            ]
        );
        assert_eq!(lane_names(&codes(&["GPU 1002:7550"])), ["GPU"]);
    }

    /// LUI-07: with the inventory, a GPU lane reads the GPU's name, as Advice and Compare name it; a GPU the
    /// inventory does not name keeps the short name.
    #[test]
    fn gpu_lanes_read_the_gpu_name_from_the_inventory() {
        let devices = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
        ]);
        let codes = |c: &[&str]| c.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            lane_names_with(&codes(&["GPU 1002:7550", "GPU 10DE:2684"]), &devices),
            ["GPU AMD Radeon RX 9070", "GPU"]
        );
    }

    /// BC-2999 (item 302): a network lane reads its adapter's alias; two the inventory does not name are numbered,
    /// never told apart by the GUID digits of their codes ("Network {0000000a...}").
    #[test]
    fn network_lanes_read_the_alias_or_a_number() {
        let codes = |c: &[&str]| c.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            lane_names(&codes(&[
                "NET {0000000a...}",
                "NET {0000000b...}",
                "CPU_ALL"
            ])),
            ["Network adapter 1", "Network adapter 2", "CPU (all cores)"]
        );
        let devices = DeviceNames::from_items([
            ("net.0.entity", "net/{0000000a-0000-0000-0000-000000000000}"),
            ("net.0.alias", "Wi-Fi"),
        ]);
        assert_eq!(
            lane_names_with(
                &codes(&["NET {0000000a...}", "NET {0000000b...}"]),
                &devices
            ),
            ["Network Wi-Fi", "Network"]
        );
    }

    /// Item 302 (BC-2999): an adapter without an alias has one number on every list, its place among the catalogue's
    /// adapters, as Measurements labels it. Three unnamed adapters, the catalogue's order not the GUIDs': the runs
    /// name the 2nd and 3rd, the record and the score lanes all three. The resource lane "Network adapter 1" was the
    /// 2nd adapter while the score lane "Network adapter 1 score" was the 1st.
    #[test]
    fn unnamed_adapters_have_one_number_on_every_list() {
        use perfy_analyze::score::ResourceKind as K;
        use perfy_model::identity::EntityKey;
        let guid = |hex: &str| format!("{{{hex}-0000-0000-0000-000000000000}}");
        let key = |hex: &str| EntityKey::net(&guid(hex)).expect("net");
        let (first, second, third) = (key("0000000c"), key("0000000a"), key("0000000b"));
        let devices = DeviceNames::default().with_adapters(
            [&first, &second, &third]
                .map(|k| k.as_str().to_owned())
                .to_vec(),
        );
        let codes = |c: &[&str]| c.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let lanes = lane_names_with(
            &codes(&["NET {0000000a...}", "NET {0000000b...}"]),
            &devices,
        );
        assert_eq!(lanes, ["Network adapter 2", "Network adapter 3"]);
        let mut list = vec![(K::Net, &first), (K::Net, &second), (K::Net, &third)];
        list.sort_by_key(|(k, e)| scores::catalogue_rank(*k, e));
        let named = scores::resource_names(&list, &devices);
        let number = |entity: &EntityKey| {
            list.iter()
                .zip(&named)
                .find(|((_, e), _)| *e == entity)
                .map(|(_, n)| n.full.clone())
        };
        assert_eq!(number(&first).as_deref(), Some("Network adapter 1"));
        assert_eq!(number(&second), lanes.first().cloned());
        assert_eq!(number(&third), lanes.get(1).cloned());
        // Without a catalogue, by their places in each list.
        assert_eq!(
            lane_names(&codes(&["NET {0000000a...}", "NET {0000000b...}"])),
            ["Network adapter 1", "Network adapter 2"]
        );
    }

    /// LD-08: a disk lane the inventory names with its letters is labelled by its letters and medium, not by its
    /// model, which the lane column cut ("Disk D: WDC WD80EAZZ…"); a disk without letters, or two disks with one
    /// label, keep their full names; other lanes keep theirs.
    #[test]
    fn disk_lanes_are_labelled_by_their_letters_and_medium() {
        let codes = |c: &[&str]| c.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let devices = DeviceNames::from_items([
            ("disk.0.model", "WDC WD80EAZZ-00BKLB0"),
            ("disk.0.class", "hdd"),
            ("disk.0.volumes", "D:"),
            ("disk.1.model", "WD_BLACK SN850X 4000GB"),
            ("disk.1.class", "nvme"),
            ("disk.2.model", "Blank HDD"),
            ("disk.2.class", "hdd"),
        ]);
        assert_eq!(
            lane_labels_with(
                &codes(&[
                    "DISK WDC WD80EAZZ-00BKLB0",
                    "DISK WD_BLACK SN850X 4000GB",
                    "CPU_ALL"
                ]),
                &devices
            ),
            [
                "Disk D: (HDD)",
                "Disk WD_BLACK SN850X 4000GB (NVMe)",
                "CPU (all cores)"
            ]
        );
        let twins = DeviceNames::from_items([
            ("disk.0.model", "Data A"),
            ("disk.0.volumes", "E:"),
            ("disk.1.model", "Data B"),
            ("disk.1.volumes", "E:"),
        ]);
        assert_eq!(
            lane_labels_with(&codes(&["DISK Data A", "DISK Data B"]), &twins),
            ["Disk E: Data A", "Disk E: Data B"]
        );
    }

    #[test]
    fn ranges_up_to_6_h_are_asked_per_second() {
        assert_eq!(per_of(6 * 3600), TimelinePer::Second);
        assert_eq!(per_of(86_400), TimelinePer::Minute);
    }

    #[test]
    fn states_and_resources_use_the_glossary() {
        let limited = run(0, 10, LabelState::Limited, Some("GPU 1002:7550"));
        assert_eq!(state_text(&limited, &DeviceNames::default()), "GPU limited");
        let mut capped = run(0, 10, LabelState::Capped, None);
        capped.reason = Name::cut("CAPPED_VSYNC");
        assert_eq!(
            state_text(&capped, &DeviceNames::default()),
            "Capped (vsync)"
        );
        // LUI-39: one name on the lanes and in the lists.
        let one_thread = glossary::resource(perfy_analyze::score::ResourceKind::Cpu1T);
        assert_eq!(
            lane_name("CPU_1T"),
            (one_thread.to_owned(), format!("{one_thread} (CPU_1T)"))
        );
        assert_eq!(
            lane_name("CPU_ALL").0,
            resource_text("CPU_ALL", &DeviceNames::default()).0,
            "the lane is named as the lists name it"
        );
        assert_eq!(lane_name("GPU 1002:7550").0, "GPU");
        assert_eq!(workload_text(None), "No workload");
    }

    /// LUI-33: "High 80 %" after "CPU (single thread) limited" read as a load, and "top Mygame3.exe 41 %" did
    /// not say of what: the confidence and the shares are named.
    #[test]
    fn confidence_and_shares_say_what_they_measure() {
        let p = FormatProfile::user_custom();
        assert_eq!(
            confidence_text(Some(0.8), &p).as_deref(),
            Some("high confidence (80\u{a0}%)")
        );
        assert_eq!(confidence_text(None, &p), None);
        assert_eq!(top_noun("CPU_ALL"), "CPU time");
        assert_eq!(top_noun("GPU 1002:7550"), "GPU use");
        assert_eq!(top_noun("DISK nvme0"), "disk I/O");
        assert_eq!(top_noun("CPU_1T"), "busiest thread");
    }

    /// LUI-58: spans take an en dash, and a one-second run is one time, not "21:30:26-21:30:26".
    #[test]
    fn spans_take_an_en_dash_and_one_second_is_one_time() {
        let p = FormatProfile::user_custom();
        assert_eq!(
            span_text(&p, t(0), t(60), false),
            format!("{}\u{2013}{}", p.time(t(0)), p.time(t(59)))
        );
        assert_eq!(span_text(&p, t(0), t(1), false), p.time(t(0)));
    }

    /// LUI-59: a build hash in an image name is cut, a short hexadecimal word is kept.
    #[test]
    fn image_names_cut_long_hexadecimal_runs() {
        assert_eq!(
            image_name("perfy_store-e25bb0d3e6602fa1.exe"),
            "perfy_store-e25bb0d3\u{2026}.exe"
        );
        assert_eq!(
            image_name("ToolSetup-stable-5e0c71b2f84a96d3c07e1b5a2d9f38c64e17a0b9.tmp"),
            "ToolSetup-stable-5e0c71b2\u{2026}.tmp"
        );
        assert_eq!(image_name("Mygame3.exe"), "Mygame3.exe");
        assert_eq!(image_name("deadbeefcafe.exe"), "deadbeefcafe.exe");
    }

    /// LUI-57: an hour from 21:30:26 is marked on round local times, every 10 minutes from 21:40 to 22:30, so the
    /// last part of the range has a mark too.
    #[test]
    fn ticks_fall_on_round_times_up_to_the_end() {
        let p = FormatProfile::user_custom();
        // A range starting 26 s after a whole minute.
        let from = Timestamp::from_secs(1_791_576_626);
        let to = Timestamp::from_secs(from.micros() / SECOND_US + 3600);
        let marks = ticks(&p, (from, to), 900.0);
        assert!(marks.len() >= 4, "{marks:?}");
        let local_s = |t: i64| p.zone.to_local_us(t) / SECOND_US;
        let step = local_s(marks[1].0) - local_s(marks[0].0);
        assert!(step % 300 == 0, "a round step: {step} s");
        for (t, label) in &marks {
            assert_eq!(local_s(*t) % step, 0, "{label} on a multiple of the step");
            assert!(!label.ends_with(":26"), "{label}");
        }
        let last = marks.last().expect("marks").0;
        assert!(
            to.micros() - last <= step * SECOND_US,
            "a mark in the last step"
        );
    }

    /// LUI-37: each tag of the period has its own lane, named in words, its seconds merged into spans.
    #[test]
    fn each_tag_has_a_lane_of_merged_spans() {
        let mut a = run(0, 10, LabelState::Limited, Some("CPU_1T"));
        a.tags = vec![
            Name::cut("bg_spinner").expect("tag"),
            Name::cut("paging").expect("tag"),
        ];
        let mut b = run(10, 20, LabelState::Limited, Some("CPU_1T"));
        b.tags = vec![Name::cut("paging").expect("tag")];
        let r = reply(vec![a, b, run(20, 30, LabelState::Idle, None)]);
        assert_eq!(tag_codes(&r), ["bg_spinner", "paging"]);
        let c = Colours::from_visuals(&crate::ui::visuals(egui::Theme::Dark));
        let lanes = build_lanes(
            &r.clone().into(),
            &TimelineState::with_details(true),
            &c,
            &[],
        );
        let paging = lanes
            .iter()
            .find(|l| l.name == "Hard page faults")
            .expect("the paging lane");
        assert_eq!(paging.segments.len(), 1, "two adjacent runs, one span");
        assert_eq!(
            (paging.segments[0].from, paging.segments[0].to),
            (t(0).micros(), t(20).micros())
        );
        assert!(
            lanes
                .iter()
                .any(|l| l.name == "Background thread at full load")
        );
        assert_eq!(tag_name("unknown_tag", &CpuFacts::default()), "unknown tag");
    }

    /// The provenance tags of `text` ("[PAL]"): capital letters in brackets, not a slice's type (`&[R]`).
    fn tags_of(text: &str) -> std::collections::BTreeSet<String> {
        text.match_indices('[')
            .filter(|(i, _)| !text[..*i].ends_with('&'))
            .filter_map(|(i, _)| text[i + 1..].split_once(']'))
            .map(|(tag, _)| tag)
            .filter(|tag| !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_uppercase()))
            .map(|tag| format!("[{tag}]"))
            .collect()
    }

    /// Item 623 (A-19): the key above the Explain trace explains each provenance tag the trace's code writes and no
    /// other: those in the string literals of the analysis (without the advice, which the trace does not print) and of
    /// the collector's trace header.
    #[test]
    fn the_trace_key_names_the_tags_the_code_writes() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files: Vec<std::path::PathBuf> =
            std::fs::read_dir(crates.join("perfy-analyze/src"))
                .expect("the analysis' sources")
                .map(|f| f.expect("an entry").path())
                .filter(|f| {
                    let name = f.to_string_lossy();
                    name.ends_with(".rs") && !name.ends_with("_tests.rs")
                })
                .collect();
        files.push(crates.join("perfy-collector/src/timeline.rs"));
        let mut written = std::collections::BTreeSet::new();
        for f in files {
            let text = std::fs::read_to_string(&f).expect("a source");
            for line in crate::source_scan_tests::without_test_items(&text).lines() {
                if !line.trim_start().starts_with("//") {
                    written.extend(tags_of(line));
                }
            }
        }
        assert_eq!(tags_of(TRACE_KEY), written);
    }

    /// Item 623 (A-19): a stored trace (the collector's golden) holds everything the key explains, so the key names
    /// nothing a reader cannot meet, and no other provenance tag.
    #[test]
    fn a_trace_holds_what_its_key_explains() {
        let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../perfy-collector/tests/golden/explain-compile.txt");
        let trace = std::fs::read_to_string(golden).expect("the golden trace");
        assert_eq!(tags_of(&trace), tags_of(TRACE_KEY));
        assert!(trace.contains(", S~ ") && trace.contains("; ramp 0.8..0.97 "));
    }

    /// Item 623 (A-19): "ramp a..b gives 0 at a and 1 at b" is what the scores compute.
    #[test]
    fn a_ramp_gives_0_and_1_at_its_ends_as_the_key_says() {
        use perfy_analyze::score::ramp;
        assert_eq!((ramp(0.8, 0.8, 0.97), ramp(0.97, 0.8, 0.97)), (0.0, 1.0));
    }

    /// LUI-41: the trace's UTC times read in local time.
    #[test]
    fn trace_times_read_in_local_time() {
        let p = FormatProfile::user_custom();
        let at = Timestamp::from_secs(1_791_072_150);
        assert_eq!(iso_utc("2026-10-04T00:02:30Z"), Some(at));
        assert_eq!(
            trace_local(
                "explain 2026-10-04T00:02:30Z (recomputed since 2026-10-03T23:57:30Z; 150 s of warm-up)",
                &p
            ),
            format!(
                "explain {} (recomputed since {}; 150 s of warm-up)",
                p.date_time(at),
                p.date_time(Timestamp::from_secs(1_791_071_850))
            )
        );
        assert_eq!(
            trace_local("second 1791072150 s UTC", &p),
            format!("second {}", p.date_time(at))
        );
        assert_eq!(
            trace_local("state LIMITED, GPU[0] = 1002:7550", &p),
            "state LIMITED, GPU[0] = 1002:7550"
        );
        // Item 447 (BC-3253): a character of several bytes before the seconds (the line comes from the service);
        // the slice started inside it and panicked.
        for sep in ['\u{a0}', '\u{2026}', '\u{2212}'] {
            assert_eq!(
                trace_local(&format!("second{sep}1791072150 s UTC"), &p),
                format!("second{sep}{}", p.date_time(at))
            );
        }
        assert_eq!(trace_local("\u{a0} s UTC", &p), "\u{a0} s UTC");
    }

    #[test]
    fn the_period_gives_workload_shares_and_counts_gaps() {
        let p = FormatProfile::user_custom();
        let mut idle = run(0, 60, LabelState::Idle, None);
        idle.workload = None;
        let r = reply(vec![
            idle,
            run(60, 64, LabelState::Unconstrained, None),
            run(64, 180, LabelState::Limited, Some("CPU_ALL")),
        ]);
        let lines = period_lines(&period_block(
            &r.clone().into(),
            &p,
            &DeviceNames::default(),
        ));
        assert_eq!(
            lines[1..],
            [
                "Compiling \u{b7} 2\u{a0}min\u{a0}00\u{a0}s (67\u{a0}%)",
                "Limited by CPU (all cores) \u{b7} 97\u{a0}%",
                "Not limited \u{b7} 3\u{a0}%",
                "No workload \u{b7} 1\u{a0}min\u{a0}00\u{a0}s (33\u{a0}%)",
                "Not limited (idle) \u{b7} 100\u{a0}%",
                "0 episodes \u{b7} Not recorded: 1 gap (1\u{a0}min\u{a0}00\u{a0}s)",
            ]
        );
        assert_eq!(gap_count(&reply(Vec::new())), 1);
    }

    /// Item 623 (A-08): the shares of the live text audit. The workloads (411, 218 and 61 of 690 s) read 60 + 32 + 9 =
    /// 101 %, and the 2 s limited by a drive had no row; each list adds up to 100 % and the drive reads "under 1 %".
    #[test]
    fn the_shares_of_the_period_add_up_to_100_and_a_small_one_has_its_row() {
        let p = FormatProfile::user_custom();
        let of = |workload, mut r: TimelineRun| {
            r.workload = workload;
            r
        };
        let r = reply(vec![
            of(Some(7), run(0, 357, LabelState::Unconstrained, None)),
            of(Some(7), run(357, 409, LabelState::Limited, Some("CPU_1T"))),
            of(Some(7), run(409, 411, LabelState::Limited, Some("DISK"))),
            of(Some(3), run(411, 629, LabelState::Limited, Some("CPU_ALL"))),
            of(None, run(629, 690, LabelState::Idle, None)),
        ]);
        let block = period_block(&r.into(), &p, &DeviceNames::default());
        let lines = period_lines(&block);
        assert_eq!(
            lines[1..lines.len() - 1],
            [
                "General use \u{b7} 6\u{a0}min\u{a0}51\u{a0}s (59\u{a0}%)",
                "Not limited \u{b7} 87\u{a0}%",
                "Limited by CPU (single thread) \u{b7} 13\u{a0}%",
                "Limited by Disk \u{b7} under\u{a0}1\u{a0}%",
                "Compiling \u{b7} 3\u{a0}min\u{a0}38\u{a0}s (32\u{a0}%)",
                "Limited by CPU (all cores) \u{b7} 100\u{a0}%",
                "No workload \u{b7} 1\u{a0}min\u{a0}01\u{a0}s (9\u{a0}%)",
                "Not limited (idle) \u{b7} 100\u{a0}%",
            ]
        );
    }

    /// Second review of item 623: a strip's hover and the visible period give a limiter the figure of the session's line.
    /// Rounded as one list with the states, they read "GPU 62 %" for the 63 % of the session.
    #[test]
    fn a_strip_and_the_period_give_a_limiter_its_figure_in_the_session() {
        let p = FormatProfile::en_us();
        let devices = DeviceNames::default();
        let r = reply(vec![
            run(0, 563, LabelState::Limited, Some("GPU")),
            run(563, 839, LabelState::Unconstrained, None),
            run(839, 900, LabelState::Capped, None),
        ]);
        let strip = &strips(&r, 1800, &crate::ui::tz::TimeZone::utc())[0];
        let limiter = NameSeconds {
            name: Name::cut("GPU").expect("a name"),
            seconds: 563,
        };
        let session: Vec<String> = limiter_shares(std::slice::from_ref(&limiter), 900)
            .into_iter()
            .map(|(l, share)| limiter_text(l, share, &p, &devices))
            .collect();
        let period = period_block(&r.clone().into(), &p, &devices);
        let rows: Vec<&str> = period.workloads[0]
            .rows
            .iter()
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(session, ["GPU 63\u{a0}%"]);
        assert_eq!(
            strip_lines(strip, &p, &devices),
            [
                "Limited by: GPU 63\u{a0}%",
                "Not limited: 30\u{a0}%",
                "Capped: 7\u{a0}%"
            ]
        );
        assert_eq!(
            rows,
            [
                "Limited by GPU \u{b7} 63\u{a0}%",
                "Not limited \u{b7} 30\u{a0}%",
                "Capped \u{b7} 7\u{a0}%"
            ]
        );
    }

    /// Item 623 (A-08): a run without a labelled second is no share: neither its workload nor its limiter has a line.
    #[test]
    fn a_run_without_a_second_has_no_share_in_the_period() {
        let mut empty = run(60, 120, LabelState::Limited, Some("GPU"));
        empty.seconds = 0;
        empty.workload = Some(2);
        let r = reply(vec![
            run(0, 60, LabelState::Limited, Some("CPU_ALL")),
            empty,
        ]);
        let block = period_block(&r.into(), &FormatProfile::en_us(), &DeviceNames::default());
        assert_eq!(block.workloads.len(), 1, "{block:?}");
    }

    /// Item 623 (A-08): the shares of a strip's hover add up to 100 %, a small one included ("under 1 %"): 1 s of 300
    /// had no entry.
    #[test]
    fn the_breakdown_of_a_strip_names_a_share_under_1_percent() {
        let mut other = run(299, 300, LabelState::Limited, Some("DISK"));
        other.workload = Some(7);
        let r = reply(vec![
            run(0, 299, LabelState::Limited, Some("CPU_ALL")),
            other,
        ]);
        let s = strips(&r, 300, &crate::ui::tz::TimeZone::utc());
        let p = FormatProfile::en_us();
        assert_eq!(
            (
                strip_lines(&s[0], &p, &DeviceNames::default()),
                workload_lines(&s[0], &p)
            ),
            (
                vec!["Limited by: CPU (all cores) 100\u{a0}%, Disk under\u{a0}1\u{a0}%".to_owned()],
                vec!["Workload: Compiling 100\u{a0}%, General use under\u{a0}1\u{a0}%".to_owned()]
            )
        );
    }

    /// Item 623 (A-08): the shares of a session's line are of its seconds: limiters that cover them all add up to
    /// 100 % (62.5 and 37.5 rounded one by one read 63 + 38), a small one reads "under 1 %", one without a second is
    /// neither named nor counted, and limiters of a part of the session are not brought to 100 %.
    #[test]
    fn the_shares_of_a_session_follow_the_one_rounding_rule() {
        let devices = DeviceNames::default();
        let p = FormatProfile::en_us();
        let shares = |limiters: &[(&str, u32)]| {
            let limiters: Vec<NameSeconds> = limiters
                .iter()
                .map(|(n, seconds)| NameSeconds {
                    name: Name::cut(n).expect("a name"),
                    seconds: *seconds,
                })
                .collect();
            limiter_shares(&limiters, 800)
                .into_iter()
                .map(|(l, share)| limiter_text(l, share, &p, &devices))
                .collect::<Vec<_>>()
                .join(", ")
        };
        assert_eq!(
            [
                shares(&[("GPU", 500), ("CPU_ALL", 300)]),
                shares(&[("GPU", 798), ("CPU_ALL", 2), ("DISK", 0)]),
                shares(&[("GPU", 240)]),
            ],
            [
                "GPU 63\u{a0}%, CPU (all cores) 37\u{a0}%",
                "GPU 100\u{a0}%, CPU (all cores) under\u{a0}1\u{a0}%",
                "GPU 30\u{a0}%",
            ]
        );
    }

    /// Item 470 (review 447, A2-02): every share above 0 % of a workload has its row; the block kept three and
    /// dropped the others without a count.
    #[test]
    fn the_period_lists_every_share_of_a_workload() {
        let p = FormatProfile::user_custom();
        let r = reply(vec![
            run(0, 40, LabelState::Limited, Some("CPU_ALL")),
            run(40, 70, LabelState::Limited, Some("CPU_1T")),
            run(70, 90, LabelState::Limited, Some("MEMORY")),
            run(90, 100, LabelState::Unconstrained, None),
        ]);
        let block = period_block(&r.clone().into(), &p, &DeviceNames::default());
        assert_eq!(block.workloads[0].rows.len(), 4, "{block:?}");
    }

    /// Item 470: a session's line names its first limiters and counts the others.
    #[test]
    fn the_limited_by_text_counts_the_limiters_it_does_not_name() {
        let shown = [
            "GPU 62 %".to_owned(),
            "CPU 13 %".to_owned(),
            "Disk 2 %".to_owned(),
        ];
        assert_eq!(
            limited_by(&shown, 5),
            "Limited by: GPU 62 %, CPU 13 %, Disk 2 % of the time, and 2 more"
        );
        assert_eq!(
            limited_by(&shown, 3),
            "Limited by: GPU 62 %, CPU 13 %, Disk 2 % of the time"
        );
    }

    #[test]
    fn the_cursor_moves_by_run_and_by_episode() {
        let starts = [t(0), t(60), t(120)];
        assert_eq!(next_start(&starts, None, true), Some(t(0)));
        assert_eq!(next_start(&starts, None, false), Some(t(120)));
        assert_eq!(next_start(&starts, Some(t(30)), true), Some(t(60)));
        assert_eq!(next_start(&starts, Some(t(60)), false), Some(t(0)));
        assert_eq!(next_start(&starts, Some(t(120)), true), None);
    }

    #[test]
    fn resource_lanes_list_on_resources_in_resource_order() {
        let mut gpu = run(0, 10, LabelState::Limited, Some("GPU 1002:7550"));
        gpu.also_on = vec![Name::cut("VRAM 1002:7550").expect("name")];
        let r = reply(vec![gpu, run(10, 20, LabelState::Limited, Some("CPU_ALL"))]);
        assert_eq!(
            resource_lanes(&r, false, &DeviceNames::default()),
            ["CPU_ALL", "GPU 1002:7550", "VRAM 1002:7550"]
        );
        let all = resource_lanes(&r, true, &DeviceNames::default());
        assert_eq!(all.len(), 9, "{all:?}");
        assert_eq!(all[1], "CPU_1T");
    }

    /// LUI-32: the resource lanes drew the load heat map at fixed levels (95, 60, 8 %), so they read as load. They
    /// draw a role: solid while the resource is the dominant limiter (the limiter lane's fill), light while it is
    /// on, nothing while it is not saturated.
    /// AI.4 (AI-D2): the AI phase lane names the phase of each AI run from its tags, merges adjacent seconds of one
    /// phase, and is absent while the period holds no AI second; the lane is there with and without details.
    #[test]
    fn the_ai_phase_lane_follows_the_tags_of_the_ai_runs() {
        let ai = |from, to, tags: &[&str]| {
            let mut r = run(from, to, LabelState::Limited, Some("GPU 1002:7550"));
            r.workload = Some(AI_WORKLOAD);
            r.tags = tags.iter().filter_map(|t| Name::cut(t)).collect();
            r
        };
        let c = Colours::from_visuals(&crate::ui::visuals(egui::Theme::Dark));
        let r = reply(vec![
            run(0, 10, LabelState::Idle, None),
            ai(10, 20, &["prefill"]),
            ai(20, 30, &["generate", "vram_bw"]),
            ai(30, 40, &["generate"]),
            ai(40, 60, &[]),
        ]);
        for details in [false, true] {
            let state = TimelineState {
                details,
                ..TimelineState::default()
            };
            let lanes = build_lanes(&r.clone().into(), &state, &c, &[]);
            let names: Vec<&str> = lanes.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(
                &names[..3],
                ["Workload", "Limited by", "AI phase"],
                "{names:?}"
            );
            let lane = &lanes[2];
            let phases: Vec<(i64, i64, String)> = lane
                .segments
                .iter()
                .map(|s| {
                    (
                        s.from / SECOND_US,
                        s.to / SECOND_US,
                        s.text.clone().unwrap_or_default(),
                    )
                })
                .collect();
            let at = |s: i64| t(s).micros() / SECOND_US;
            assert_eq!(
                phases,
                [
                    (at(10), at(20), "Prompt processing".to_owned()),
                    (at(20), at(40), "Token generation".to_owned()),
                    (at(40), at(60), "Between replies".to_owned()),
                ]
            );
        }
        let plain = reply(vec![run(0, 10, LabelState::Idle, None)]);
        let lanes = build_lanes(&plain.clone().into(), &TimelineState::default(), &c, &[]);
        assert!(lanes.iter().all(|l| l.name != "AI phase"));
    }

    /// CP2-11 G1: a parked group reads "CCD parked" on a CPU with CCDs and without CPU facts (an old snapshot),
    /// "cores parked" on Intel and on a one-group AMD part; it read "CCD parked" on every CPU.
    #[test]
    fn a_parked_group_is_worded_by_the_cpu() {
        let facts = |items: &[(&str, &str)]| CpuFacts::from_items(items.iter().copied());
        let cases = [
            (CpuFacts::default(), "CCD parked"),
            (
                facts(&[
                    ("cpu.vendor", "AuthenticAMD"),
                    ("cpu.pkg0.ccd0.kind", "ccd"),
                ]),
                "CCD parked",
            ),
            (
                facts(&[
                    ("cpu.vendor", "GenuineIntel"),
                    ("cpu.pkg0.ccd0.kind", "p_cores"),
                ]),
                "cores parked",
            ),
            (facts(&[("cpu.vendor", "GenuineIntel")]), "cores parked"),
            (
                facts(&[
                    ("cpu.vendor", "AuthenticAMD"),
                    ("cpu.pkg0.ccd0.kind", "cores"),
                ]),
                "cores parked",
            ),
        ];
        for (cpu, words) in cases {
            assert_eq!(tag_name("parked_ccd", &cpu), words, "{cpu:?}");
        }
    }

    /// DEC-172: the workload filter lists every workload code once, Rendering after Compiling.
    #[test]
    fn the_workload_filter_lists_every_workload_once() {
        let mut codes = WORKLOAD_FILTER.to_vec();
        assert_eq!(&codes[..3], [2, 3, 8]);
        codes.sort_unstable();
        assert_eq!(
            codes,
            (1..=perfy_wire::timeline::MAX_WORKLOAD).collect::<Vec<u8>>()
        );
        assert_eq!(workload_text(Some(8)), "Rendering");
    }

    /// Every tag code has words of its own in the Timeline (the AI codes were missing: "kv growth").
    #[test]
    fn every_tag_code_has_words_in_the_timeline() {
        for tag in perfy_analyze::label::Tag::all() {
            let code = tag.name();
            if code == "stutter" {
                continue; // the words are the code
            }
            assert_ne!(
                tag_name(code, &CpuFacts::default()),
                code.replace('_', " "),
                "{code}"
            );
        }
    }

    #[test]
    fn resource_lanes_draw_dominant_on_and_off_as_roles() {
        let mut gpu = run(0, 10, LabelState::Limited, Some("GPU 1002:7550"));
        gpu.also_on = vec![Name::cut("VRAM 1002:7550").expect("name")];
        let r = reply(vec![gpu, run(10, 20, LabelState::Idle, None)]);
        let state = TimelineState {
            shade: false,
            details: true,
            ..TimelineState::default()
        };
        let c = Colours::from_visuals(&crate::ui::visuals(egui::Theme::Dark));
        let lanes = build_lanes(&r.clone().into(), &state, &c, &[]);
        let segments = |lane: &str| {
            lanes
                .iter()
                .find(|l| l.name == lane)
                .map(|l| l.segments.clone())
                .expect("lane")
        };
        let gpu = segments("GPU");
        assert_eq!(gpu.len(), 1, "off: no segment");
        let (dominant, on) = (c.resource("GPU 1002:7550"), c.resource("VRAM 1002:7550"));
        assert_eq!(gpu[0].fill, Fill::Solid(dominant), "dominant");
        assert_eq!(
            segments("VRAM")[0].fill,
            Fill::Solid(on.gamma_multiply(ON_OPACITY)),
            "on"
        );
        let names: Vec<String> = resource_lanes(&r, false, &DeviceNames::default())
            .iter()
            .map(|n| lane_name(n).0)
            .collect();
        for l in lanes.iter().filter(|l| names.contains(&l.name)) {
            for s in &l.segments {
                assert!(
                    [
                        Fill::Solid(dominant),
                        Fill::Solid(on.gamma_multiply(ON_OPACITY))
                    ]
                    .contains(&s.fill),
                    "{}: {:?} is not a role fill",
                    l.name,
                    s.fill
                );
            }
        }
    }

    /// DEC-130: the Limited by lane and the resource lanes are coloured by resource family, two shades of one hue
    /// for the two resources of a family; LC-17: the workload lane gives each workload its own muted colour, with the
    /// name in the bar.
    #[test]
    fn lane_colours_follow_the_resource_family() {
        let codes = [
            "CPU_ALL",
            "CPU_1T",
            "GPU 1002:7550",
            "VRAM 1002:7550",
            "MEM",
            "COMMIT",
            "DISK nvme0",
            "NET eth0",
        ];
        let mut runs = Vec::new();
        for (i, code) in codes.iter().enumerate() {
            let at = i as i64 * 2;
            let mut r = run(at, at + 2, LabelState::Limited, Some(code));
            r.workload = Some(1 + (i as u8 % 3));
            runs.push(r);
        }
        let r = TimelineReply {
            to: t(40),
            ..reply(runs)
        };
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let dark = theme == egui::Theme::Dark;
            let state = TimelineState {
                shade: false,
                ..TimelineState::default()
            };
            let c = Colours::from_visuals(&crate::ui::visuals(theme));
            let lanes = build_lanes(&r.clone().into(), &state, &c, &[]);
            let fills = |lane: &str| -> Vec<Fill> {
                lanes
                    .iter()
                    .find(|l| l.name == lane)
                    .expect("lane")
                    .segments
                    .iter()
                    .map(|s| s.fill)
                    .collect()
            };
            use palette::Family::{Cpu, Disk, Gpu, Memory, Network};
            let expected: Vec<Fill> = [
                (Cpu, false),
                (Cpu, true),
                (Gpu, false),
                (Gpu, true),
                (Memory, false),
                (Memory, true),
                (Disk, false),
                (Network, false),
            ]
            .iter()
            .map(|(f, second)| Fill::Solid(f.colour(*second, dark)))
            .collect();
            assert_eq!(fills("Limited by"), expected, "{theme:?}");
            // LC-17: each workload its own colour, none a resource's.
            let workloads = fills("Workload");
            let own: Vec<Fill> = r
                .runs
                .iter()
                .filter_map(|r| r.workload)
                .map(|w| Fill::Solid(palette::workload(w, dark).expect("a workload colour")))
                .collect();
            assert_eq!(workloads, own, "{theme:?}");
            assert!(
                workloads[0] != workloads[1] && workloads[1] != workloads[2],
                "{theme:?}"
            );
            assert!(workloads.iter().all(|w| !expected.contains(w)), "{theme:?}");
        }
    }

    #[test]
    fn an_explain_answer_to_an_older_request_is_ignored() {
        let mut s = TimelineState {
            explain_pending: Some((5, t(10))),
            ..TimelineState::default()
        };
        assert!(!s.accept_explain(4, Err(SourceError::new(ErrorKind::Server, "x")), None));
        assert!(s.accept_explain(
            5,
            Err(SourceError::new(
                ErrorKind::Server,
                "server error BadRequest: no stored data at 2026-08-01T00:00:00Z (raw data is kept 30 days)"
            )),
            None
        ));
        assert_eq!(s.explain, Some(ExplainView::Expired(t(10))));
    }

    /// 513-tests-4: the service's answer for a stored second whose process list it could not read is that state, not
    /// a failure of the service nor expired raw data, whatever the refusal's code.
    #[test]
    fn an_explain_of_a_second_whose_processes_were_not_read_is_that_state() {
        let answer = |detail: &str| {
            let mut s = TimelineState {
                explain_pending: Some((5, t(10))),
                ..TimelineState::default()
            };
            assert!(s.accept_explain(5, Err(SourceError::new(ErrorKind::Server, detail)), None));
            s.explain
        };
        let detail = "process rows not read at 2026-10-04T04:01:40Z: the process block of 2026-10-04T04:00:00Z \
                      does not decode (1397 ticks and 5588 rows for a row of 1398 ticks and 5588 rows)";
        assert_eq!(
            (
                answer(&format!(
                    "the service did not accept this request: {detail}"
                )),
                answer(&format!("the service could not answer: {detail}")),
            ),
            (
                Some(ExplainView::NotRead(t(10), Unreadable::Processes)),
                Some(ExplainView::NotRead(t(10), Unreadable::Processes))
            )
        );
    }

    /// Item 527: the second explained is asked again after "Refresh" or F5 and on another connection than the one it
    /// was asked on; an Explain answered over a later connection (asked while the service was away) counts as asked
    /// on it. While its Explain is in flight, a new connection asks nothing (527-robustness-2: the session sends it on
    /// that connection), and "Refresh" asks at once.
    #[test]
    fn the_second_explained_is_stale_after_a_refresh_or_on_another_connection() {
        let (first, second) = (Some(t(1)), Some(t(2)));
        let mut s = TimelineState {
            explained: Some(Explained {
                at: t(10),
                refresh: 3,
                connection: None,
            }),
            explain_pending: Some((5, t(10))),
            ..TimelineState::default()
        };
        let stale = |s: &TimelineState| {
            [
                s.stale_second(3, first),
                s.stale_second(4, first),
                s.stale_second(3, second),
            ]
        };
        assert_eq!(
            stale(&s),
            [None, Some(t(10)), None],
            "asked while away, in flight"
        );
        assert!(s.accept_explain(5, Err(SourceError::new(ErrorKind::Server, "x")), first));
        assert_eq!(
            stale(&s),
            [None, Some(t(10)), Some(t(10))],
            "answered over the first connection"
        );
    }

    /// Item 527 (BC-2963): an Explain asked again while the panel keeps the answer shown, then replaced unsent by
    /// another caller's, is asked again as the page draws, the panel saying "Explaining" meanwhile.
    #[test]
    fn an_explain_asked_again_and_replaced_unsent_is_asked_again() {
        let reply = ExplainReply {
            at: t(10),
            from: t(0),
            lines: Vec::new(),
        };
        let mut s = TimelineState {
            explain_pending: Some((5, t(10))),
            explain: Some(ExplainView::Answer(reply)),
            ..TimelineState::default()
        };
        assert!(s.superseded(5));
        assert_eq!(
            (s.explain_again(), s.explain.clone()),
            (Some(t(10)), Some(ExplainView::Pending(t(10))))
        );
    }

    /// Item 528: the service's answer for a stored second whose samples of a series that can change its label it could
    /// not read is the state of its measurements, not that of its process list, nor a failure of the service.
    #[test]
    fn an_explain_of_a_second_whose_measurements_were_not_read_is_that_state() {
        let mut s = TimelineState {
            explain_pending: Some((5, t(10))),
            ..TimelineState::default()
        };
        let detail = "the service did not accept this request: measurements not read at 2026-10-04T04:01:40Z: the \
                      samples of frame.time.p50 in the block of 2026-10-04T04:00:00Z do not decode (checksum \
                      mismatch)";
        assert!(s.accept_explain(5, Err(SourceError::new(ErrorKind::Server, detail)), None));
        assert_eq!(
            s.explain,
            Some(ExplainView::NotRead(t(10), Unreadable::Measurements))
        );
    }

    /// Item 528 (528-correctness-3, BC-132): the service's answer for a stored second without a stored process list
    /// whose label, which tells whether the list was thinned away, it could not read is the state of its label. It read
    /// as the state of its process list ("The processes stored for this second cannot be read"), of which none is
    /// stored. The detail is the service's text that `perfy-collector`'s
    /// `explain_names_a_second_whose_thinning_label_does_not_decode_as_not_read` pins.
    #[test]
    fn an_explain_of_a_second_whose_thinning_label_was_not_read_is_that_state() {
        let mut s = TimelineState {
            explain_pending: Some((5, t(10))),
            ..TimelineState::default()
        };
        let detail = "the service did not accept this request: labels not read at 2026-10-04T00:20:05Z: the stored \
                      labels of the block of 2026-10-04T00:00:00Z, which tell whether the store thinned the process \
                      rows of its seconds, do not decode (label.state: chunk envelope: checksum mismatch)";
        assert!(s.accept_explain(5, Err(SourceError::new(ErrorKind::Server, detail)), None));
        assert_eq!(
            s.explain,
            Some(ExplainView::NotRead(t(10), Unreadable::Labels))
        );
    }

    /// What the collector does to a range before it checks the limit (`timeline_wire::timeline`): `from` is floored
    /// and `to` ceiled to whole units (seconds or minutes), and the widened range must not exceed the limit.
    fn collector_accepts(range: (Timestamp, Timestamp), per: TimelinePer) -> bool {
        let (unit, max_s) = match per {
            TimelinePer::Second => (SECOND_US, PER_SECOND_MAX_S),
            TimelinePer::Minute => (60 * SECOND_US, MAX_RANGE_S),
        };
        let from = range.0.micros().div_euclid(unit) * unit;
        let to = -((-range.1.micros()).div_euclid(unit)) * unit;
        to - from <= max_s * SECOND_US
    }

    /// BC-602 (TL-31D): the range sent to the service is within its limit after the service rounds it out to whole
    /// minutes, whatever second of the minute `now` is: the 30-day preset, "All", and the steps beyond 31 days, whose
    /// last 31 days are asked (SD9; a 31-day range at 12:00:17 is 31 days and 60 seconds once widened).
    #[test]
    fn the_requested_range_is_within_the_collectors_limit_at_every_second_of_the_minute() {
        use crate::ui::pages::history::{HistoryState, RangePreset};
        for second in 0..60 {
            let now = t(100 * 86_400 + second);
            let mut cases: Vec<HistoryState> = vec![HistoryState::with_range(RangePreset::All)];
            let longest = HistoryState::with_range(RangePreset::Day30);
            cases.push(longest.clone());
            for steps in [
                &[Step::ZoomOut][..],
                &[Step::ZoomOut, Step::ZoomOut],
                &[Step::ZoomOut, Step::Earlier, Step::ZoomOut],
                &[Step::ZoomOut, Step::Later],
            ] {
                let mut s = longest.clone();
                for step in steps {
                    s.step(*step, now);
                }
                cases.push(s);
            }
            for mut s in cases {
                let key = runs_key(s.timeline_range(now), None, None);
                assert!(
                    collector_accepts(key.range(), key.per),
                    "at second {second}: {} s per {:?}",
                    key.to.micros_since(key.from) / SECOND_US,
                    key.per
                );
            }
        }
    }
    /// BC-602: for any range (including the extremes of the clock), the service range is accepted by the service's
    /// rounding, keeps the end, only loses beginning, and is the range itself when that was accepted already.
    #[test]
    fn the_service_range_is_accepted_loses_only_its_beginning_and_never_panics() {
        use perfy_testkit::check;
        check("timeline-service-range", 4000, |rng, _| {
            let per = if rng.chance(0.5) {
                TimelinePer::Second
            } else {
                TimelinePer::Minute
            };
            let (from, span) = if rng.chance(0.2) {
                (rng.edgy_i64(), rng.edgy_i64())
            } else {
                (
                    rng.range_i64(0, 4_000_000_000_000_000),
                    rng.range_i64(0, 40 * 86_400 * SECOND_US),
                )
            };
            let to = from.saturating_add(span);
            let (a, b) = (Timestamp::from_micros(from), Timestamp::from_micros(to));
            let (f, e) = service_range((a, b), per);
            if e != b {
                return Err(format!("the end moved: {e:?} for {b:?}"));
            }
            if f < a && to >= from {
                return Err(format!("the beginning moved earlier: {f:?} for {a:?}"));
            }
            if to >= from && from > i64::MIN / 2 && to < i64::MAX / 2 {
                if !collector_accepts((f, e), per) {
                    return Err(format!("refused: {f:?} to {e:?} per {per:?}"));
                }
                if collector_accepts((a, b), per) && (f, e) != (a, b) {
                    return Err("an accepted range was changed".to_owned());
                }
            }
            Ok(())
        });
    }

    /// `reply` over `[0, to)` s with the not-read spans `spans` (s), as the cache keeps an answer.
    fn answered(runs: Vec<TimelineRun>, to: i64, spans: &[(i64, i64)]) -> Answered {
        let mut r = reply(runs);
        r.to = t(to);
        Answered {
            reply: r,
            not_read: spans.iter().map(|(a, b)| (t(*a), t(*b))).collect(),
            not_read_left_out: 0,
            pending: None,
        }
    }

    /// Review 531-tests-3 (item 531, TL-AGG): at 5 min strips, a bin whose seconds without a run are mostly not read is
    /// drawn solid in the not-read grey and named "Not read", one mostly a gap keeps the hatch, and touching bins are
    /// joined only when their fills are the same: 0-300 s not read (240 s without a run, all not read), 300-600 s a
    /// gap, 600-1200 s not read (two bins joined).
    #[test]
    fn the_not_recorded_lane_draws_mostly_not_read_bins_apart_from_gaps() {
        let r = answered(
            vec![run(0, 60, LabelState::Limited, Some("GPU"))],
            1200,
            &[(0, 300), (600, 1200)],
        );
        let c = Colours::from_visuals(&egui::Visuals::dark());
        let s = strips(&r, 300, &zone(0));
        let lane = not_recorded_lane(&r, &c, &s);
        let got: Vec<(i64, i64, Fill, Option<String>)> = lane
            .segments
            .iter()
            .map(|g| (g.from, g.to, g.fill, g.text.clone()))
            .collect();
        let read = || Some(NOT_READ_LANE.to_owned());
        assert_eq!(
            got,
            vec![
                (
                    t(0).micros(),
                    t(300).micros(),
                    Fill::Solid(c.not_read),
                    read()
                ),
                (t(300).micros(), t(600).micros(), Fill::Hatched(c.gap), None),
                (
                    t(600).micros(),
                    t(1200).micros(),
                    Fill::Solid(c.not_read),
                    read()
                ),
            ]
        );
    }

    /// Item 531: a strip's not-read share counts only the seconds of a span that no run covers: a span over 0-300 s
    /// with a run over 0-60 s is 80 % of the 0-300 s strip.
    #[test]
    fn a_strip_counts_only_the_not_read_seconds_no_run_covers() {
        let r = answered(
            vec![run(0, 60, LabelState::Limited, Some("GPU"))],
            300,
            &[(0, 300)],
        );
        let s = strips(&r, 300, &zone(0));
        let shares: Vec<f64> = s.iter().map(|s| not_read_share(&r, s)).collect();
        assert_eq!(shares, vec![0.8]);
    }

    /// Review 531-robustness-1: the Not recorded lane of a 31-day answer at the wire's caps (4 096 one-minute runs, one
    /// every 10 minutes, and 256 not-read spans) in 5 min strips is built within its bound. Before, each mostly
    /// unrecorded strip covered every gap with every span again: about 9.5 s on a release build, 15.4 s in the test
    /// profile. BOUND: one split of the gaps by the spans (bisection per gap) and one bisection per strip; asserted
    /// under 250 ms of the thread's CPU time in the test profile, where it took 0.05 s (2026-12-22).
    #[test]
    fn the_lane_of_a_month_with_many_not_read_spans_is_built_within_its_bound() {
        const DAY_S: i64 = 86_400;
        let runs: Vec<TimelineRun> = (0..4096)
            .map(|i| run(i * 600, i * 600 + 60, LabelState::Limited, Some("GPU")))
            .collect();
        let spans: Vec<(i64, i64)> = (0..256)
            .map(|i| (i * 10_000 + 70, i * 10_000 + 590))
            .collect();
        let mut r = answered(runs, 31 * DAY_S, &spans);
        r.reply.per = TimelinePer::Minute;
        let c = Colours::from_visuals(&egui::Visuals::dark());
        let s = strips(&r, 300, &zone(0));
        // The bound is on the CPU time of this thread, not on the wall clock: the default tier runs one test per
        // logical CPU next to other builds (BC-1050).
        let cpu = || perfy_win::sched::thread_cpu_time_us().expect("thread CPU time");
        let cpu0 = cpu();
        let lane = not_recorded_lane(&r, &c, &s);
        let took = std::time::Duration::from_micros(cpu().saturating_sub(cpu0));
        assert_eq!(
            (
                s.len(),
                lane.segments.is_empty(),
                took < std::time::Duration::from_millis(250)
            ),
            (8928, false, true),
            "{took:?}"
        );
    }
}

#[cfg(test)]
mod built_tests;

#[cfg(test)]
mod live_edge_tests;
