//! Compare (docs/design/ui.md §3.5, advisor.md §7, ui-review-2026-10-06.md §4.3 and UIR-32): two windows of equal
//! length, A the earlier ("before") and B the later ("after"), and the units to compare: the workload sessions (of
//! one workload, or all) or the `perfy run` runs of one label. Three modes place the windows:
//!
//! - "Before / after a change": A ends and B starts at an anchor, a change event, annotation or run of the Advice
//!   reply's window (the last 30 days; `Events` of wire v3 later, UIR-43);
//! - "Runs of a label": the runs of a label chosen from the labels of the window's runs, in two periods;
//! - "Two periods": B ends now and A ends where B starts, unless a start is typed for either.
//!
//! Each side defaults to 24 h. Until the user picks a mode, the mode is "Before / after a change" on the latest change
//! event of the last 30 days, else "Two periods" (UIR-D18, DEC-112). The collector answers with per-metric means and
//! 95 % bootstrap intervals over units (not seconds), the difference B − A with its interval, limiter shares, and a
//! "not comparable" warning with its reasons (wire v2 `Compare`). Strings from the reply are escaped before display.

use crate::ui::app::App;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::glossary;
use crate::ui::source::{Command, SourceError};
use crate::ui::tz::{TimeZone, civil_from_days, days_from_civil};
use crate::ui::widgets;
use crate::ui::widgets::option_row::option_row;
use eframe::egui::{self, RichText};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{
    AdviceReply, CompareReply, CompareRequest, EstimateLine, EventKind, MAX_COMPARE_SPAN_US,
    MetricLine,
};
use perfy_wire::ui::MarkLabel;

/// Side lengths offered. A minute was offered before and is shorter than any unit (UIF-39).
pub const SIDES: [(i64, &str); 5] = [
    (15 * 60, "15 min"),
    (3600, "1 h"),
    (86_400, "24 h"),
    (7 * 86_400, "7 days"),
    (30 * 86_400, "30 days"),
];
/// The default side: 24 h, which holds whole sessions and builds (UIR-D18).
pub const DEFAULT_SIDE: usize = 2;
/// How far back the default change anchor may lie, µs (UIR-D18).
pub const ANCHOR_WINDOW_US: i64 = 30 * 86_400 * 1_000_000;
/// Workloads offered as a filter (codes of analytics.md §4); `None`: all sessions.
pub const WORKLOADS: [(Option<u8>, &str); 9] = [
    (None, "All sessions"),
    (Some(2), "Gaming sessions"),
    (Some(1), "VR sessions"),
    (Some(3), "Compiling sessions"),
    (Some(8), "Rendering sessions"),
    (Some(4), "Local AI sessions"),
    (Some(5), "Virtual machine sessions"),
    (Some(6), "Media sessions"),
    (Some(7), "General use sessions"),
];

/// How the two windows are placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A ends and B starts at an anchor.
    Change,
    /// The runs of one label, in two periods.
    Runs,
    /// Two periods: B ends now, A ends where B starts, unless typed.
    Periods,
}

/// The modes in display order, with their option text.
pub const MODES: [(Mode, &str); 3] = [
    (Mode::Change, "Before / after a change"),
    (Mode::Runs, "Runs of a label"),
    (Mode::Periods, "Two periods"),
];

/// A point to compare around: a change event, an annotation or a run of the Advice reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub at: Timestamp,
    pub kind: EventKind,
    /// As shown, escaped.
    pub text: String,
    /// A change anchor with at least one change of the machine (`glossary::meaningful_change`); annotations and
    /// runs are `true`.
    pub meaningful: bool,
    /// A change anchor with at least one change that can affect performance (`glossary::performance_change`: BIOS,
    /// CPU, X3D, memory, page file, GPU, power plan, ..., not a device count alone); annotations and runs are `true`.
    pub performance: bool,
}

/// Subjects named in a change anchor's text before "and n more".
const ANCHOR_SUBJECTS: usize = 4;

/// What a change row of an anchor's second names: a short text ("Disk 3 added"), or its changed fields.
#[derive(Clone)]
enum Named {
    Text(String),
    Facts(Vec<glossary::Fact>),
}

/// The subjects of an anchor, in order (CMP-NAMES): a text as it is; a changed field by name and values ("Memory
/// JEDEC speed 4800 -> 6000 MT/s"), the same change of several devices once with their count ("Memory JEDEC speed
/// 4800 -> 6000 MT/s, 2 modules").
fn named_subjects(named: Vec<Named>) -> Vec<String> {
    // Name, values, noun, count; the text subjects keep their place with a count of 0.
    let mut out: Vec<(String, Option<String>, usize)> = Vec::new();
    for n in named {
        match n {
            Named::Text(t) => out.push((t, None, 0)),
            Named::Facts(facts) => {
                for f in facts {
                    let text = format!("{} {}", f.name, f.values());
                    match out
                        .iter_mut()
                        .find(|(t, noun, count)| *count > 0 && *t == text && *noun == f.noun)
                    {
                        Some((_, _, count)) => *count += 1,
                        None => out.push((text, f.noun, 1)),
                    }
                }
            }
        }
    }
    out.into_iter()
        .map(|(text, noun, count)| match noun {
            Some(noun) if count > 1 => format!("{text}, {count} {}", glossary::plural(&noun)),
            _ => text,
        })
        .collect()
}

/// How much a subject of an anchor weighs (LC-05): a change that can affect performance, another change of the
/// machine, or a minor change (an agent fact, a list position, an adapter's name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Weight {
    Performance,
    Machine,
    Minor,
}

/// The weight of a change of `keys`.
fn weight<'a>(mut keys: impl Iterator<Item = &'a String> + Clone) -> Weight {
    if keys.clone().any(|k| glossary::performance_change(k)) {
        Weight::Performance
    } else if keys.any(|k| glossary::meaningful_change(k)) {
        Weight::Machine
    } else {
        Weight::Minor
    }
}

/// A subject of an anchor: what it names, its weight, and whether it is only the collector's placeholder for a fact
/// the agent reads (`not_available.*`).
type Subject = (Named, Weight, bool);

/// "1 minor change", "3 minor changes".
fn minor_changes(n: usize) -> String {
    if n == 1 {
        "1 minor change".to_owned()
    } else {
        format!("{n} minor changes")
    }
}

/// The text of an anchor from its subjects (LC-05): the changes that can affect performance first, then the other
/// changes of the machine, at most [`ANCHOR_SUBJECTS`] of them, "and n more", and the minor changes counted ("and 3
/// minor changes"); an anchor of minor changes only names them. `None` without a subject.
fn anchor_text(subjects: Vec<(Named, Weight)>) -> Option<String> {
    let of = |keep: &dyn Fn(Weight) -> bool| {
        named_subjects(
            subjects
                .iter()
                .filter(|(_, w)| keep(*w))
                .map(|(n, _)| n.clone())
                .collect(),
        )
    };
    let mut important = of(&|w| w == Weight::Performance);
    important.extend(of(&|w| w == Weight::Machine));
    let minor = of(&|w| w == Weight::Minor);
    let (shown, minor) = if important.is_empty() {
        (minor, 0)
    } else {
        (important, minor.len())
    };
    if shown.is_empty() {
        return None;
    }
    let rest = shown.len().saturating_sub(ANCHOR_SUBJECTS);
    let mut text = shown
        .iter()
        .take(ANCHOR_SUBJECTS)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    match (rest, minor) {
        (0, 0) => {}
        (r, 0) => text.push_str(&format!(" and {r} more")),
        (0, m) => text.push_str(&format!(" and {}", minor_changes(m))),
        (r, m) => text.push_str(&format!(", {r} more and {}", minor_changes(m))),
    }
    Some(text)
}

/// The anchors of an Advice reply, newest first (LUI-10): the changes of one second are one anchor, "Disk 3 added,
/// Game Mode, BitLocker C:" at the second's first event; each annotation and run is one.
pub fn anchors(reply: &AdviceReply) -> Vec<Anchor> {
    let texts: Vec<(Timestamp, EventKind, String)> = reply
        .events
        .iter()
        .map(|e| (e.at, e.kind, sanitize::text(e.text.as_str(), 256)))
        .collect();
    let rows = glossary::event_rows(texts.iter().map(|(at, k, t)| (*at, *k, t.as_str())));
    let second = |t: Timestamp| t.micros().div_euclid(1_000_000);
    // Each anchor with what its changes name, each with its weight and whether it is only the collector's
    // placeholder for a fact the agent reads (`not_available.*`).
    let mut list: Vec<(Anchor, Vec<Subject>)> = Vec::new();
    for r in rows {
        let change = r.kind == EventKind::Change && !r.keys.is_empty();
        let meaningful = !change || r.keys.iter().any(|k| glossary::meaningful_change(k));
        let performance = !change || r.keys.iter().any(|k| glossary::performance_change(k));
        let placeholder = r.keys.iter().all(|k| k.starts_with("not_available."));
        // LC-05: a row's facts by weight, without the identifiers (`net.0.entity`, a GUID key).
        let named: Vec<(Named, Weight)> = if r.facts.is_empty() {
            vec![(Named::Text(r.summary.clone()), weight(r.keys.iter()))]
        } else {
            [Weight::Performance, Weight::Machine, Weight::Minor]
                .into_iter()
                .filter_map(|w| {
                    let facts: Vec<glossary::Fact> = r
                        .facts
                        .iter()
                        .filter(|f| !glossary::id_change(&f.key))
                        .filter(|f| weight(std::iter::once(&f.key)) == w)
                        .cloned()
                        .collect();
                    (!facts.is_empty()).then_some((Named::Facts(facts), w))
                })
                .collect()
        };
        let named = named.into_iter().map(|(n, w)| (n, w, placeholder));
        match list.last_mut() {
            Some((a, subjects))
                if change && !subjects.is_empty() && second(a.at) == second(r.at) =>
            {
                a.at = a.at.min(r.at);
                a.meaningful |= meaningful;
                a.performance |= performance;
                subjects.extend(named);
            }
            _ => {
                let subjects = if change { named.collect() } else { Vec::new() };
                let anchor = Anchor {
                    at: r.at,
                    kind: r.kind,
                    text: r.text,
                    meaningful,
                    performance,
                };
                list.push((anchor, subjects));
            }
        }
    }
    let mut out: Vec<Anchor> = list
        .into_iter()
        .map(|(mut a, subjects)| {
            // LA-14: one subject per fact: the agent's placeholders go when the second changed a fact too.
            let facts = subjects.iter().any(|(_, _, placeholder)| !placeholder);
            let subjects: Vec<(Named, Weight)> = subjects
                .into_iter()
                .filter(|(_, _, placeholder)| !(facts && *placeholder))
                .map(|(s, w, _)| (s, w))
                .collect();
            if let Some(text) = anchor_text(subjects) {
                a.text = text;
            }
            a
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.at));
    out
}

/// The default anchor (UIR-D18, LUI-10, LC-05): the latest change that can affect performance at most 30 days
/// before `end`; changes of the agent's facts, of list positions or of a device count alone (an agent restart, an
/// adapter reorder, a USB stick plugged in) are no default.
pub fn default_anchor(anchors: &[Anchor], end: Timestamp) -> Option<Timestamp> {
    anchors
        .iter()
        .filter(|a| a.kind == EventKind::Change && a.meaningful && a.performance)
        .filter(|a| a.at <= end && end.micros_since(a.at) <= ANCHOR_WINDOW_US)
        .map(|a| a.at)
        .max()
}

/// The `perfy run` labels of an Advice reply's runs with their counts, by label. The collector writes a run as
/// `<label>: wall <s> s, CPU ..., exit code <n>`; a label may itself contain ": ".
pub fn run_labels(reply: &AdviceReply) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for e in reply.events.iter().filter(|e| e.kind == EventKind::Run) {
        if let Some((label, _)) = e.text.as_str().rsplit_once(": wall ")
            && MarkLabel::new(label).is_ok()
        {
            *counts.entry(label.to_owned()).or_default() += 1;
        }
    }
    counts.into_iter().collect()
}

/// Windows A and B, each as (from, to).
pub type Windows = ((Timestamp, Timestamp), (Timestamp, Timestamp));

/// What the windows are computed from, besides the page's choices.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// Newest first ([`anchors`]).
    pub anchors: &'a [Anchor],
    /// The end of ranges ending now (`App::range_end`).
    pub end: Timestamp,
    pub zone: &'a TimeZone,
    /// The event rows of the list's range that the service's read refused (item 554): with some, an empty list is
    /// not "no event".
    pub events_not_read: u64,
}

/// The choices a request was made from, with the defaults resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices {
    pub mode: Mode,
    pub side: usize,
    pub anchor: Option<Timestamp>,
    pub workload: usize,
    /// Trimmed.
    pub label: String,
    /// Trimmed.
    pub a_start: String,
    /// Trimmed.
    pub b_start: String,
}

/// A request sent, kept with its answer (UIR-05): the result is shown against the windows it was computed for,
/// not against the current choices.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub choices: Choices,
    pub query: CompareRequest,
    /// When the connection the request went over was established (`Model::connected_at`), and once answered the one
    /// its answer came over. Item 527 (BC-3431): the session keeps a request made while the service is away and sends
    /// it on the next connection; recorded on no connection, its result read "From before the disconnection".
    pub connected_at: Option<Timestamp>,
}

/// The note shown above a result made for other choices than the current ones.
pub const PREVIOUS_CHOICES: &str = "These results are for the previous choices";

/// The note shown above a result received before the connection was lost.
pub const BEFORE_DISCONNECTION: &str = "From before the disconnection";

/// The format of the typed window starts, in local time.
pub const START_FORMAT: &str = "yyyy-MM-dd HH:mm";

/// The Compare page's state.
#[derive(Debug, Clone)]
pub struct CompareState {
    /// `None` until the user picks a mode: the default of UIR-D18.
    pub mode: Option<Mode>,
    pub side: usize,
    /// The chosen anchor; `None`: the default anchor.
    pub anchor: Option<Timestamp>,
    /// The change list offers the changes of minor churn too (DEC-134 P2 A; not kept between sessions).
    pub show_minor: bool,
    pub workload: usize,
    /// A `perfy run` label, compared in the "Runs of a label" mode.
    pub label: String,
    /// Typed local starts of A and B (`START_FORMAT`); empty: the default.
    pub a_start: String,
    pub b_start: String,
    pending: Option<(u64, Sent)>,
    pub data: Option<Result<CompareReply, SourceError>>,
    /// The request `data` answers.
    pub answered: Option<Sent>,
}

impl Default for CompareState {
    fn default() -> CompareState {
        CompareState {
            mode: None,
            side: DEFAULT_SIDE,
            anchor: None,
            show_minor: false,
            workload: 0,
            label: String::new(),
            a_start: String::new(),
            b_start: String::new(),
            pending: None,
            data: None,
            answered: None,
        }
    }
}

/// The times the service accepts for a compare window, 2000-01-01 to 2200-01-01 UTC (it refuses the rest with
/// BadRequest, H3-04, BC-1090).
const SERVICE_TIMES_US: std::ops::Range<i64> = 946_684_800_000_000..7_258_118_400_000_000;

/// The refusal text of a time outside [`SERVICE_TIMES_US`].
const OUT_OF_RANGE: &str = "the year must be from 2000 to 2199";

/// The refusal text of windows that span more than [`MAX_COMPARE_SPAN_US`] (20 years), from A's start to B's end: the
/// service refuses them (item 330, BC-1090).
const SPAN_TOO_LONG: &str = "A must start at most 20 years before B ends: choose a later A start";

/// Local `yyyy-MM-dd HH:mm` in `zone` as a UTC time, from the year 2000 to 2199 (BC-1090: the service refuses the
/// rest, so a typed year such as 1999 or 2300 is refused here, in words, before anything is sent).
pub fn parse_start(text: &str, zone: &TimeZone) -> Result<Timestamp, String> {
    let at = parse_local(text, zone)?;
    if SERVICE_TIMES_US.contains(&at.micros()) {
        Ok(at)
    } else {
        Err(OUT_OF_RANGE.to_owned())
    }
}

/// [`parse_start`] without the range check.
fn parse_local(text: &str, zone: &TimeZone) -> Result<Timestamp, String> {
    let bad = || format!("write the start as {START_FORMAT}, for example 2026-10-04 09:10");
    let (date, time) = text.trim().split_once(' ').ok_or_else(bad)?;
    let num = |s: &str, len: usize| -> Result<i64, String> {
        if s.len() == len && s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<i64>().map_err(|_| bad())
        } else {
            Err(bad())
        }
    };
    let mut d = date.split('-');
    let (y, m, day) = (
        num(d.next().unwrap_or(""), 4)?,
        num(d.next().unwrap_or(""), 2)?,
        num(d.next().unwrap_or(""), 2)?,
    );
    let (h, mi) = time.split_once(':').ok_or_else(bad)?;
    let (h, mi) = (num(h, 2)?, num(mi, 2)?);
    if d.next().is_some() || !(1..=12).contains(&m) || h > 23 || mi > 59 {
        return Err(bad());
    }
    let days = days_from_civil(y, m, day);
    if civil_from_days(days) != (y, m, day) {
        return Err(bad());
    }
    let local_us = (days * 86_400 + h * 3600 + mi * 60) * 1_000_000;
    // UTC = local − offset; the offset is taken at the converted instant (twice, for the days of a transition).
    let first = local_us - i64::from(zone.offset_at(local_us).0) * 60_000_000;
    Ok(Timestamp::from_micros(
        local_us - i64::from(zone.offset_at(first).0) * 60_000_000,
    ))
}

impl CompareState {
    /// Takes the answer to the request in flight, which came over `connection` (`Model::connected_at`); other answers
    /// are ignored.
    pub fn accept(
        &mut self,
        request: u64,
        result: Result<CompareReply, SourceError>,
        connection: Option<Timestamp>,
    ) -> bool {
        match self.pending.take() {
            Some((id, sent)) if id == request => {
                self.data = Some(result);
                self.answered = Some(Sent {
                    connected_at: connection,
                    ..sent
                });
                true
            }
            other => {
                self.pending = other;
                false
            }
        }
    }

    /// The mode in use: the chosen one, else "Before / after a change" when there is a default anchor, else "Two
    /// periods" (UIR-D18).
    pub fn mode(&self, cx: &Context<'_>) -> Mode {
        self.mode
            .unwrap_or(if default_anchor(cx.anchors, cx.end).is_some() {
                Mode::Change
            } else {
                Mode::Periods
            })
    }

    /// The anchor in use: the chosen one, else the default.
    pub fn anchor(&self, cx: &Context<'_>) -> Option<Timestamp> {
        self.anchor.or_else(|| default_anchor(cx.anchors, cx.end))
    }

    /// The current choices, defaults resolved.
    pub fn choices(&self, cx: &Context<'_>) -> Choices {
        let mode = self.mode(cx);
        Choices {
            mode,
            side: self.side,
            anchor: if mode == Mode::Change {
                self.anchor(cx)
            } else {
                None
            },
            workload: if mode == Mode::Runs { 0 } else { self.workload },
            label: if mode == Mode::Runs {
                self.label.trim().to_owned()
            } else {
                String::new()
            },
            a_start: self.a_start.trim().to_owned(),
            b_start: self.b_start.trim().to_owned(),
        }
    }

    /// The notes on the shown result: made for other choices, or received before a disconnection.
    /// `connected_at` is the current connection's start (`None` while not connected).
    pub fn result_notes(
        &self,
        cx: &Context<'_>,
        connected_at: Option<Timestamp>,
    ) -> Vec<&'static str> {
        let Some(sent) = &self.answered else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        if sent.choices != self.choices(cx) {
            notes.push(PREVIOUS_CHOICES);
        }
        if connected_at.is_none() || sent.connected_at != connected_at {
            notes.push(BEFORE_DISCONNECTION);
        }
        notes
    }

    /// Windows A (earlier) and B (later), or why there are none.
    pub fn windows(&self, cx: &Context<'_>) -> Result<Windows, String> {
        let len = SIDES.get(self.side).map_or(86_400, |s| s.0) * 1_000_000;
        let at = |t: Timestamp, us: i64| t.checked_add_micros(us).unwrap_or(t);
        let end = cx.end;
        let (a, b) = match self.mode(cx) {
            Mode::Change => {
                let t = self.anchor(cx).ok_or_else(|| {
                    // Item 447: the list may hold changes that cannot affect performance, so "No change event" read
                    // as a contradiction, and "anchor" is no word the page shows. Item 554: with event rows not read,
                    // one may be among them.
                    if cx.events_not_read > 0 {
                        "No change that can affect performance was listed in the last 30 days, and some event rows \
                         could not be read: choose an event in the list, or Two periods"
                    } else {
                        "No change in the last 30 days that can affect performance: choose an event in the list, or \
                         Two periods"
                    }
                    .to_owned()
                })?;
                ((at(t, -len), t), (t, at(t, len).min(end)))
            }
            Mode::Runs | Mode::Periods => {
                let b0 = match self.b_start.trim() {
                    "" => at(end, -len),
                    s => parse_start(s, cx.zone).map_err(|e| format!("B start: {e}"))?,
                };
                let a0 = match self.a_start.trim() {
                    "" => at(b0, -len),
                    s => parse_start(s, cx.zone).map_err(|e| format!("A start: {e}"))?,
                };
                let a1 = at(a0, len);
                if a1 > b0 {
                    return Err("A must end before B starts".to_owned());
                }
                ((a0, a1), (b0, at(b0, len).min(end)))
            }
        };
        if b.1 <= b.0 {
            return Err("B lies in the future: choose an earlier start".to_owned());
        }
        // Item 330 (BC-1090): the service refuses a span of more than 20 years from A's start to B's end.
        if b.1.micros().saturating_sub(a.0.micros()) > MAX_COMPARE_SPAN_US {
            return Err(SPAN_TOO_LONG.to_owned());
        }
        Ok((a, b))
    }

    /// The request for the current choices, or why there is none.
    pub fn request(&self, cx: &Context<'_>) -> Result<CompareRequest, String> {
        let ((a_from, a_to), (b_from, b_to)) = self.windows(cx)?;
        let runs = self.mode(cx) == Mode::Runs;
        let label = if runs {
            let label = self.label.trim();
            if label.is_empty() {
                return Err("Choose the label of the runs to compare".to_owned());
            }
            Some(MarkLabel::new(label).map_err(|e| e.to_string())?)
        } else {
            None
        };
        Ok(CompareRequest {
            a_from,
            a_to,
            b_from,
            b_to,
            workload: if runs {
                None
            } else {
                WORKLOADS.get(self.workload).and_then(|w| w.0)
            },
            label,
        })
    }
}

/// `v` with "+" before a positive value when `plus` (UIR-32); a negative value has U+2212 from
/// [`FormatProfile::number`].
pub fn signed(p: &FormatProfile, v: f64, decimals: usize, plus: bool) -> String {
    let text = p.number(v, decimals);
    if plus && v > 0.0 && text.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        format!("+{text}")
    } else {
        text
    }
}

/// A value of a metric in `unit`, signed when `plus`. Seconds read as a duration ("5 min 02 s") when they are 10 s
/// or more and as seconds with one decimal below that, the unit inside the text (H2-09); every other unit follows
/// the number after a no-break space, one decimal.
fn metric_value(p: &FormatProfile, v: f64, unit: &str, plus: bool) -> String {
    if unit != "s" || !v.is_finite() {
        return with_unit(&signed(p, v, 1, plus), unit);
    }
    let text = if v.abs() < 10.0 {
        with_unit(&p.number(v.abs(), 1), "s")
    } else {
        p.duration(v.abs())
    };
    // The sign only for a value that does not round to nothing.
    let shows_value = text.bytes().any(|b| (b'1'..=b'9').contains(&b));
    match (v < 0.0, plus && v > 0.0) {
        (true, _) if shows_value => format!("{}{text}", crate::ui::format::MINUS),
        (_, true) if shows_value => format!("+{text}"),
        _ => text,
    }
}

/// The bounds of an interval for the same metric: the numbers only, in "[a to b]" (a comma between the bounds reads
/// as a decimal comma in this locale, H2-09). A duration keeps its unit inside each bound.
fn bound(p: &FormatProfile, v: f64, unit: &str, plus: bool) -> String {
    if unit == "s" {
        metric_value(p, v, unit, plus)
    } else {
        signed(p, v, 1, plus)
    }
}

/// A mean with its interval: "5 min 02 s [5 min 01 s to 5 min 03 s]", "60.0 fps [58.0 to 62.0]"; the mean alone with
/// "(no interval)" with too few units.
pub fn estimate(p: &FormatProfile, e: Option<&EstimateLine>, unit: &str, plus: bool) -> String {
    let Some(e) = e else {
        return "\u{2013}".to_owned();
    };
    let mean = metric_value(p, e.mean, unit, plus);
    match (e.lo, e.hi) {
        (Some(lo), Some(hi)) => format!(
            "{mean} [{} to {}]",
            bound(p, lo, unit, plus),
            bound(p, hi, unit, plus)
        ),
        _ => format!("{mean} (no interval)"),
    }
}

/// The change B − A with its share of A: "−26 s (−8.6 %) [−28 s to −25 s]"; no share when A's mean is 0, nor for a
/// temperature, whose zero is arbitrary (LE-18: "GPU temperature −19.3 °C (−42.1 %)").
pub fn change(p: &FormatProfile, m: &MetricLine, unit: &str) -> String {
    let Some(d) = &m.diff else {
        return "\u{2013}".to_owned();
    };
    let share =
        m.a.as_ref()
            .map(|a| a.mean)
            .filter(|a| *a != 0.0 && a.is_finite() && unit != "°C")
            .map(|a| {
                format!(
                    " ({})",
                    with_unit(&signed(p, d.mean / a.abs() * 100.0, 1, true), "%")
                )
            });
    let mean = format!(
        "{}{}",
        metric_value(p, d.mean, unit, true),
        share.unwrap_or_default()
    );
    match (d.lo, d.hi) {
        (Some(lo), Some(hi)) => format!(
            "{mean} [{} to {}]",
            bound(p, lo, unit, true),
            bound(p, hi, unit, true)
        ),
        _ => format!("{mean} (no interval)"),
    }
}

/// What a "not comparable" result means and what to do (UIF-42).
pub const NOT_COMPARABLE_ADVICE: &str = "Differences may come from these causes rather than from the change. \
     Choose windows where they match, for example both after an upgrade.";

/// The text of an anchor in the combo box: "Change: <text>, <date>"; an annotation reads "Note: <text>, <date>" and a
/// run "Run: <label>: took ..., <date>" as on the Advice page (BC-3132, [`glossary::event_line`]).
fn anchor_label(app: &App, a: &Anchor) -> String {
    let (label, text) = glossary::event_line(a.kind, &a.text);
    format!("{label}: {text}, {}", app.profile.date_time(a.at))
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    ui.heading("Compare");
    ui.label(
        RichText::new(
            "Window A (before) and window B (after): workload sessions or labelled runs (made with the perfy run \
             command), with 95 % confidence intervals.",
        )
        .weak(),
    );
    ui.add_space(6.0);
    // The anchors and run labels come from the Advice reply (its window is the last 30 days).
    if app.advice.data.is_none() && !app.advice.is_pending() {
        crate::ui::pages::advice::request(app);
    }
    let (anchor_list, labels, events_left_out, events_not_read) = match &app.advice.data {
        Some(Ok(reply)) => (
            anchors(reply),
            run_labels(reply),
            glossary::events_left_out(reply.inputs.iter().map(|l| l.as_str())),
            glossary::events_not_read(reply.inputs.iter().map(|l| l.as_str())),
        ),
        _ => (Vec::new(), Vec::new(), 0, 0),
    };
    let end = app.range_end();
    let zone = app.zone.clone();
    let cx = Context {
        anchors: &anchor_list,
        end,
        zone: &zone,
        events_not_read,
    };
    let mode = app.compare.mode(&cx);
    // Option rows: one Tab stop each, changed with Left and Right (UIR-36).
    ui.horizontal_wrapped(|ui| {
        let texts = MODES.map(|(_, text)| text);
        let current = MODES.iter().position(|(m, _)| *m == mode);
        if let Some(i) = option_row(ui, "Compare:", &texts, current).picked
            && let Some((picked, _)) = MODES.get(i)
        {
            app.compare.mode = Some(*picked);
        }
    });
    let mode = app.compare.mode(&cx);
    match mode {
        Mode::Change => anchor_row(ui, app, &cx),
        Mode::Runs => runs_row(ui, app, &labels, events_left_out, events_not_read),
        Mode::Periods => {}
    }
    // H2-11: the units offered are the workloads Perfy has seen (DEC-143's rule) and the current choice.
    let seen = crate::ui::pages::advice::seen_workloads(app);
    let state = &mut app.compare;
    ui.horizontal_wrapped(|ui| {
        let texts = SIDES.map(|(_, text)| text);
        if let Some(i) = option_row(ui, "Each side:", &texts, Some(state.side)).picked {
            state.side = i;
        }
    });
    if mode != Mode::Change {
        ui.horizontal_wrapped(|ui| {
            let caption = ui.label("A starts:");
            ui.add(
                crate::ui::widgets::text_field(&mut state.a_start)
                    .desired_width(150.0)
                    .hint_text(START_FORMAT),
            )
            .labelled_by(caption.id);
            let caption = ui.label("B starts:");
            ui.add(
                crate::ui::widgets::text_field(&mut state.b_start)
                    .desired_width(150.0)
                    .hint_text(START_FORMAT),
            )
            .labelled_by(caption.id);
            ui.label(RichText::new("Empty: B ends now and A ends where B starts").weak());
        });
    }
    // Runs are the units of the runs mode: the workload choice does not apply there (UIF-40).
    ui.add_enabled_ui(mode != Mode::Runs, |ui| {
        ui.horizontal_wrapped(|ui| {
            let current = WORKLOADS.get(state.workload).and_then(|(code, _)| *code);
            let offered: Vec<usize> = (0..WORKLOADS.len())
                .filter(|i| {
                    WORKLOADS
                        .get(*i)
                        .and_then(|(code, _)| *code)
                        .is_none_or(|code| {
                            crate::ui::pages::advice::offers(seen.as_deref(), code, current)
                        })
                })
                .collect();
            let texts: Vec<&str> = offered
                .iter()
                .filter_map(|i| WORKLOADS.get(*i).map(|(_, text)| *text))
                .collect();
            let selected = (mode != Mode::Runs)
                .then(|| offered.iter().position(|i| *i == state.workload))
                .flatten();
            if let Some(i) = option_row(ui, "Sessions:", &texts, selected).picked
                && let Some(index) = offered.get(i)
            {
                state.workload = *index;
            }
        });
    });
    let windows = app.compare.windows(&cx);
    let request = app.compare.request(&cx);
    let pending = app.compare.pending.is_some();
    // F5 is the page's refresh (UIR-09): it compares the current choices, as the button does (BC-220).
    let f5 = app.take_page_refresh();
    ui.horizontal(|ui| {
        let ok = request.is_ok() && !pending;
        let clicked = ui
            .add_enabled(ok, egui::Button::new("Compare the windows"))
            .on_hover_text("Compare the current choices (F5)")
            .clicked();
        if (clicked || (f5 && ok))
            && let Ok(query) = request.clone()
        {
            let id = app.request_id();
            let sent = Sent {
                choices: app.compare.choices(&cx),
                query: query.clone(),
                connected_at: app.model.connected_at,
            };
            app.compare.pending = Some((id, sent));
            app.send(Command::Compare { request: id, query });
        }
        if let Err(e) = &request {
            widgets::named_value(ui, "Compare input", &sanitize::text(e, 256), false);
        }
    });
    let profile = &app.profile;
    // While a result is shown, the windows are those of its request (UIR-05).
    let shown = match (&app.compare.data, &app.compare.answered) {
        (Some(_), Some(sent)) => Some((
            (sent.query.a_from, sent.query.a_to),
            (sent.query.b_from, sent.query.b_to),
        )),
        _ => windows.ok(),
    };
    ui.add_space(6.0);
    widgets::card(ui, "Windows", |ui| {
        let range = |w: Option<(Timestamp, Timestamp)>| {
            w.map_or_else(
                || "\u{2013}".to_owned(),
                |(from, to)| format!("{} to {}", profile.date_time(from), profile.date_time(to)),
            )
        };
        egui::Grid::new("compare-windows")
            .num_columns(2)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                ui.label("A");
                widgets::named_value(ui, "Window A", &range(shown.map(|w| w.0)), false);
                ui.end_row();
                ui.label("B");
                widgets::named_value(ui, "Window B", &range(shown.map(|w| w.1)), false);
                ui.end_row();
            });
    });
    ui.add_space(6.0);
    let data = app.compare.data.clone();
    let notes = app.compare.result_notes(&cx, app.model.connected_at);
    widgets::card(ui, "Statistics", |ui| {
        result(ui, app, mode, data, pending, &notes)
    });
}

/// The width of the change list, at most.
const ANCHOR_WIDTH: f32 = 420.0;

/// The box that shows the changes of minor churn in the change list.
pub const SHOW_MINOR: &str = "Show minor changes";

/// The anchors the change list offers (DEC-134 P2 A): a change made only of minor churn (an agent fact, a list
/// position, an adapter's name: `Anchor::meaningful` false) only with `show_minor`, or while it is the chosen one.
pub fn listed_anchors(
    anchors: &[Anchor],
    show_minor: bool,
    chosen: Option<Timestamp>,
) -> Vec<&Anchor> {
    anchors
        .iter()
        .filter(|a| show_minor || a.meaningful || Some(a.at) == chosen)
        .collect()
}

/// The anchor choice of the change mode.
fn anchor_row(ui: &mut egui::Ui, app: &mut App, cx: &Context<'_>) {
    ui.horizontal_wrapped(|ui| {
        let caption = ui.label("Change:");
        if cx.anchors.is_empty() {
            // The cause of a missing list is the advice error's own (BC-132).
            let why = match &app.advice.data {
                None => "Loading the changes, annotations and runs from the service".to_owned(),
                Some(Err(e)) => format!("No list of changes: {}", e.cause_text()),
                Some(Ok(_)) if cx.events_not_read > 0 => format!(
                    "No change, annotation or run listed in the last 30 days: {} could not be read",
                    glossary::event_rows_text(&app.profile, cx.events_not_read)
                ),
                Some(Ok(_)) => "No change, annotation or run in the last 30 days".to_owned(),
            };
            widgets::named_value(ui, "Change", &why, false);
            return;
        }
        let chosen = app.compare.anchor(cx);
        let selected = cx
            .anchors
            .iter()
            .find(|a| Some(a.at) == chosen)
            .map_or_else(|| "Choose a change".to_owned(), |a| anchor_label(app, a));
        // BC-305: at most the rest of the row, so that the list fits a narrow window.
        let width = ANCHOR_WIDTH.min(ui.available_size_before_wrap().x);
        // LC-05: the chosen change wraps instead of being cut at the box's edge.
        let combo = egui::ComboBox::from_id_salt("compare-anchor")
            .width(width)
            .wrap()
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for a in listed_anchors(cx.anchors, app.compare.show_minor, chosen) {
                    let text = anchor_label(app, a);
                    if ui.selectable_label(chosen == Some(a.at), text).clicked() {
                        app.compare.anchor = Some(a.at);
                    }
                }
            });
        combo.response.labelled_by(caption.id);
        if cx.anchors.iter().any(|a| !a.meaningful) {
            ui.checkbox(&mut app.compare.show_minor, SHOW_MINOR);
        }
    });
}

/// How to create runs (HW-REPORT-BUTTON's search): the full path with PowerShell's `&`, as Perfy is not on PATH and
/// PowerShell does not run a quoted path without it.
pub fn run_hint() -> String {
    format!(
        "Create runs in PowerShell with: & \"{}\\perfy.exe\" run --label <label> -- <command>",
        crate::ui::local::INSTALL_DIR
    )
}

/// The label choice of the runs mode: the labels of the window's runs with their counts, or a typed label.
/// `events_left_out` is the number of events the service's cap left out of the list the labels come from: with
/// some, "no run" is not known (H3-07, BC-1055); `events_not_read` is the number of event rows of that range that the
/// service's read refused (item 554, BC-3329), which leaves it unknown as well.
fn runs_row(
    ui: &mut egui::Ui,
    app: &mut App,
    labels: &[(String, usize)],
    events_left_out: u64,
    events_not_read: u64,
) {
    let state = &mut app.compare;
    ui.horizontal_wrapped(|ui| {
        let caption = ui.label("Label:");
        if !labels.is_empty() {
            let selected = labels
                .iter()
                .find(|(l, _)| *l == state.label.trim())
                .map_or_else(|| "Choose a label".to_owned(), |(l, n)| run_text(l, *n));
            let combo = egui::ComboBox::from_id_salt("compare-label")
                .width(260.0)
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for (l, n) in labels {
                        if ui
                            .selectable_label(state.label.trim() == l, run_text(l, *n))
                            .clicked()
                        {
                            state.label = l.clone();
                        }
                    }
                });
            combo.response.labelled_by(caption.id);
        }
        let typed = ui.label("Or type a label:");
        ui.add(
            crate::ui::widgets::text_field(&mut state.label)
                .desired_width(200.0)
                .hint_text("perfy run label"),
        )
        .labelled_by(typed.id);
    });
    let hint = run_hint();
    let mut causes = Vec::new();
    if glossary::events_left_out_text(&app.profile, events_left_out).is_some() {
        causes.push(format!(
            "{} more {} of the last 30 days {} not listed",
            app.profile.number(events_left_out as f64, 0),
            if events_left_out == 1 {
                "event"
            } else {
                "events"
            },
            if events_left_out == 1 { "is" } else { "are" }
        ));
    }
    if events_not_read > 0 {
        causes.push(format!(
            "{} of the last 30 days could not be read",
            glossary::event_rows_text(&app.profile, events_not_read)
        ));
    }
    let capped = (!causes.is_empty()).then(|| {
        format!(
            "{}, so a run may be missing here: type its label.",
            causes.join(" and ")
        )
    });
    let text = match (labels.is_empty(), capped) {
        (true, None) => format!("No perfy run in the last 30 days. {hint}"),
        (true, Some(c)) => format!("No perfy run among the events listed. {c} {hint}"),
        (false, None) => hint,
        (false, Some(c)) => format!("{c} {hint}"),
    };
    widgets::named_value(ui, "Runs hint", &text, false);
}

/// "build (4 runs)".
fn run_text(label: &str, n: usize) -> String {
    format!("{label} ({n} {})", if n == 1 { "run" } else { "runs" })
}

/// The line before a request, in the words of the rows the mode uses (item 623, R-B-18): the Sessions row, which
/// the runs mode disables, or its Label row.
pub const BEFORE_REQUEST: &str = "Choose the windows and the sessions, then press Compare the windows; the statistics will show here.";
pub const BEFORE_REQUEST_RUNS: &str = "Choose the label and the windows, then press Compare the windows; the statistics will show here.";

fn result(
    ui: &mut egui::Ui,
    app: &App,
    mode: Mode,
    data: Option<Result<CompareReply, SourceError>>,
    pending: bool,
    notes: &[&'static str],
) {
    match data {
        None => {
            widgets::named_value(
                ui,
                "Comparability",
                if pending {
                    "Waiting for the service"
                } else if mode == Mode::Runs {
                    BEFORE_REQUEST_RUNS
                } else {
                    BEFORE_REQUEST
                },
                false,
            );
        }
        Some(Err(e)) => {
            widgets::named_value(
                ui,
                "Comparability",
                &e.page_text("The comparison could not be made"),
                false,
            );
        }
        Some(Ok(r)) => statistics(ui, app, &r, notes),
    }
}

/// "4 sessions", or "4 runs" for a result of the runs mode: the units the service compared, the runs of the request's
/// label, else its workload's sessions (`compare_cmd::units`), named as the Sessions row names them (item 623,
/// R-B-18, BC-3838).
fn units(n: u32, runs: bool) -> String {
    let (one, many) = if runs {
        ("run", "runs")
    } else {
        ("session", "sessions")
    };
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Whether the shown result counts runs: its request named a label.
fn counts_runs(app: &App) -> bool {
    app.compare
        .answered
        .as_ref()
        .is_some_and(|sent| sent.query.label.is_some())
}

/// The result: what it is for, its notes, the comparability (a framed warning above the table when not
/// comparable), then the table with the change and the direction that is better.
fn statistics(ui: &mut egui::Ui, app: &App, r: &CompareReply, notes: &[&'static str]) {
    let s = |t: &str| sanitize::text(t, 512);
    let p = &app.profile;
    let runs = counts_runs(app);
    let side = |l: &perfy_wire::advice::SideLine| {
        format!(
            "{} {} to {} ({})",
            s(l.name.as_str()),
            p.date_time(l.from),
            p.date_time(l.to),
            units(l.units, runs)
        )
    };
    widgets::named_value(
        ui,
        "Result for",
        &format!(
            "Result for {}; {}; {}",
            s(r.filter.as_str()),
            side(&r.a),
            side(&r.b)
        ),
        false,
    );
    for note in notes {
        // BC-480 (Y-13): a result from an earlier connection is a plain fact, as History's note; a result for the
        // previous choices is something to act on (Compare again).
        let act = *note == PREVIOUS_CHOICES;
        widgets::with_dot(ui, (act).then(|| widgets::warn_colour(ui)), |ui| {
            // LA-06: the dot carries the warning, the explanation is plain.
            let r = ui.label(RichText::new(*note));
            r.widget_info(|| {
                let mut w = egui::WidgetInfo::labeled(egui::Role::Unknown, true, "Result note");
                w.current_text_value = Some((*note).to_owned());
                w
            });
        });
    }
    let comparable = r.warnings.is_empty();
    if comparable {
        widgets::named_value(
            ui,
            "Comparability",
            "Comparable: no difference in coverage, classifier version, workload mix or coolant found",
            false,
        );
    } else {
        let warn = widgets::warn_colour(ui);
        crate::ui::kit::card_frame(ui)
            .stroke(egui::Stroke::new(1.5, warn))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    widgets::dot(ui, warn);
                    ui.label(RichText::new("Not comparable").color(warn).strong());
                });
                let w: Vec<String> = r.warnings.iter().map(|w| s(w.as_str())).collect();
                widgets::named_value(
                    ui,
                    "Comparability",
                    &format!("{} {NOT_COMPARABLE_ADVICE}", w.join(" ")),
                    false,
                );
            });
    }
    for (n, l) in r.not_checked.iter().enumerate() {
        widgets::named_value(
            ui,
            &format!("Not checked {}", n + 1),
            &format!("Not checked: {}", s(l.as_str())),
            false,
        );
    }
    ui.add_space(4.0);
    table(ui, &rows(app, r, comparable));
    if r.metrics.is_empty() {
        widgets::named_value(ui, "Metrics", "No metric on either side", false);
    }
}

/// The columns of the Statistics table: Metric, A, B, Change, Better is.
const COLUMNS: usize = 5;

/// The gap between two columns of the Statistics table, in points.
const COLUMN_GAP: f32 = 18.0;

/// A cell of the Statistics table.
enum Cell {
    /// A column heading.
    Head(String),
    /// The name of a row, with its hover text.
    Name { text: String, hover: String },
    /// A value with its accessible name; `weak` draws it in the weak text colour.
    Value {
        name: String,
        text: String,
        weak: bool,
    },
    /// Nothing.
    Empty,
}

impl Cell {
    /// The text the cell shows.
    fn text(&self) -> &str {
        match self {
            Cell::Head(t) | Cell::Name { text: t, .. } | Cell::Value { text: t, .. } => t,
            Cell::Empty => "",
        }
    }
}

/// A row of the Statistics table; `firm` when its texts should keep one line (the values of a metric), else they
/// may wrap (the headings, the limiter shares).
struct Row {
    firm: bool,
    cells: [Cell; COLUMNS],
}

/// The rows of the Statistics table: the headings, one row per metric and the limiter shares.
fn rows(app: &App, r: &CompareReply, comparable: bool) -> Vec<Row> {
    let s = |t: &str| sanitize::text(t, 512);
    let p = &app.profile;
    let runs = counts_runs(app);
    let mut rows = vec![Row {
        firm: false,
        cells: [
            Cell::Head("Metric".to_owned()),
            Cell::Head(format!("A, {} (95 % CI)", units(r.a.units, runs))),
            Cell::Head(format!("B, {} (95 % CI)", units(r.b.units, runs))),
            Cell::Head("Change (95 % CI)".to_owned()),
            Cell::Head("Better is".to_owned()),
        ],
    }];
    for m in &r.metrics {
        let raw = s(m.name.as_str());
        // Review of item 623 (R-B-18, BC-3838): the length of the compared units in the words of their count.
        let name = match glossary::compare_metric(&raw) {
            Some(perfy_analyze::compare::Metric::Duration) if runs => "Run length".to_owned(),
            _ => glossary::metric_name(&raw),
        };
        let unit = s(m.unit.as_str());
        let value = |label: &str, text: String, weak: bool| Cell::Value {
            name: format!("{name} {label}"),
            text,
            weak,
        };
        let cells = [
            Cell::Name {
                text: name.clone(),
                hover: raw.clone(),
            },
            value("A", estimate(p, m.a.as_ref(), &unit, false), false),
            value("B", estimate(p, m.b.as_ref(), &unit, false), false),
            // Not comparable: the change is drawn in weak text; its value stays readable.
            value("change", change(p, m, &unit), !comparable),
            value(
                "better is",
                glossary::better_is(&raw, m.higher_better).to_owned(),
                false,
            ),
        ];
        rows.push(Row { firm: true, cells });
    }
    // A device named from the inventory (LUI-07); a pair that rounds to 0.0 % on both sides is left out of the
    // shown text (LUI-30), its code stays in the hover text.
    let devices = app.model.device_names();
    let shown: Vec<&perfy_wire::advice::LimiterPair> = r
        .limiters
        .iter()
        .filter(|l| !(glossary::negligible_share(l.a) && glossary::negligible_share(l.b)))
        .collect();
    if !shown.is_empty() {
        // LE-18: each side lists its own limiters only; a share that rounds to 0.0 % on this side is left out
        // ("GPU ... 0.0 %, CPU (single thread) 25.2 %, Disk D: ... 0.0 %").
        let list = |of: fn(&perfy_wire::advice::LimiterPair) -> f32| {
            let named: Vec<String> = shown
                .iter()
                .filter(|l| !glossary::negligible_share(of(l)))
                .map(|l| {
                    let (name, _) = glossary::share_name_with(&s(l.name.as_str()), &devices);
                    let share = p.number(f64::from(of(l)) * 100.0, 1);
                    format!("{name} {}", crate::ui::format::with_unit(&share, "%"))
                })
                .collect();
            if named.is_empty() {
                "none".to_owned()
            } else {
                named.join(", ")
            }
        };
        // DEC-218: a code's identifier-shaped instance is not shown ("NET", never digits of a GUID).
        let codes: Vec<String> = r
            .limiters
            .iter()
            .map(|l| glossary::shown_code(&s(l.name.as_str())))
            .collect();
        let value = |name: &str, text: String| Cell::Value {
            name: name.to_owned(),
            text,
            weak: false,
        };
        rows.push(Row {
            firm: false,
            cells: [
                Cell::Name {
                    text: "Limiter shares".to_owned(),
                    hover: format!(
                        "Shares of the units' labelled seconds ({})",
                        codes.join(", ")
                    ),
                },
                value("Limiter shares A", list(|l| l.a)),
                value("Limiter shares B", list(|l| l.b)),
                Cell::Empty,
                Cell::Empty,
            ],
        });
    }
    rows
}

/// Draws the Statistics table within the width `ui` offers (LD-01, BC-305): the columns share the width by what
/// their texts ask (`widgets::fit_columns`), and a text wider than its column wraps in it. Before, the widest text
/// of a column (the limiter shares) set its width and column B started past the window.
fn table(ui: &mut egui::Ui, rows: &[Row]) {
    let mut firm = [0.0_f32; COLUMNS];
    let mut loose = [0.0_f32; COLUMNS];
    for row in rows {
        let wanted = if row.firm { &mut firm } else { &mut loose };
        for (w, cell) in wanted.iter_mut().zip(&row.cells) {
            // One point more than the text, so that a text measured to fit is not wrapped by rounding.
            *w = w.max(widgets::live::texts_width(ui, [cell.text()]) + 1.0);
        }
    }
    let budget = ui.available_width() - COLUMN_GAP * (COLUMNS - 1) as f32;
    let widths = widgets::fit_columns(&firm, &loose, budget);
    egui::Grid::new("compare-stats")
        .num_columns(COLUMNS)
        .striped(true)
        .spacing([COLUMN_GAP, 4.0])
        .show(ui, |ui| {
            for row in rows {
                for (cell, width) in row.cells.iter().zip(&widths) {
                    if matches!(cell, Cell::Empty) {
                        widgets::empty_cell(ui);
                    } else {
                        widgets::wrapped_cell(ui, *width, |ui| draw_cell(ui, cell));
                    }
                }
                ui.end_row();
            }
        });
}

/// Draws one cell of the Statistics table.
fn draw_cell(ui: &mut egui::Ui, cell: &Cell) {
    match cell {
        Cell::Head(text) => {
            ui.label(RichText::new(text).strong());
        }
        Cell::Name { text, hover } => {
            ui.label(text).on_hover_text(hover);
        }
        Cell::Value { name, text, weak } => {
            if *weak {
                let colour = ui.visuals().weak_text_color();
                widgets::named_value_coloured(ui, name, text, colour);
            } else {
                widgets::named_value(ui, name, text, false);
            }
        }
        Cell::Empty => widgets::empty_cell(ui),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::advice::{EventLine, Line};

    /// DEC-134 P2 A: minor churn leaves the change list unless asked for or chosen; annotations and runs stay.
    #[test]
    fn minor_changes_are_listed_only_on_request_or_while_chosen() {
        let anchor = |at: i64, kind: EventKind, meaningful: bool| Anchor {
            at: Timestamp::from_secs(at),
            kind,
            text: String::new(),
            meaningful,
            performance: meaningful,
        };
        let all = [
            anchor(1, EventKind::Change, true),
            anchor(2, EventKind::Change, false),
            anchor(3, EventKind::Annotation, true),
        ];
        let at = |v: Vec<&Anchor>| {
            v.iter()
                .map(|a| a.at.micros() / 1_000_000)
                .collect::<Vec<_>>()
        };
        assert_eq!(at(listed_anchors(&all, false, None)), [1, 3]);
        assert_eq!(at(listed_anchors(&all, true, None)), [1, 2, 3]);
        assert_eq!(
            at(listed_anchors(&all, false, Some(Timestamp::from_secs(2)))),
            [1, 2, 3],
            "the chosen change stays listed"
        );
    }

    fn utc() -> TimeZone {
        TimeZone::utc()
    }

    fn cx<'a>(anchors: &'a [Anchor], zone: &'a TimeZone, end: i64) -> Context<'a> {
        Context {
            anchors,
            end: Timestamp::from_secs(end),
            zone,
            events_not_read: 0,
        }
    }

    fn anchor(at: i64, kind: EventKind) -> Anchor {
        Anchor {
            at: Timestamp::from_secs(at),
            kind,
            text: "x".to_owned(),
            meaningful: true,
            performance: true,
        }
    }

    const DAY: i64 = 86_400;

    /// LUI-10: the changes of one second form one anchor named by their subjects; a burst of agent facts is not
    /// meaningful, a memory change is. 85b: an added disk is named by its model, not its list position ("Disk 2").
    #[test]
    fn the_changes_of_one_second_form_one_anchor() {
        let line = |at: i64, kind, text: &str| perfy_wire::advice::EventLine {
            at: Timestamp::from_micros(at),
            kind,
            text: Line(text.to_owned()),
        };
        let t = 100 * DAY * 1_000_000;
        let reply = AdviceReply {
            at: Timestamp::from_secs(100 * DAY),
            inventory_at: None,
            from: Timestamp::from_secs(0),
            to: Timestamp::from_secs(100 * DAY),
            versions: Vec::new(),
            inputs: Vec::new(),
            day0: Vec::new(),
            workloads: Vec::new(),
            cross: Vec::new(),
            events: vec![
                line(
                    t - 3_600_000_000,
                    EventKind::Change,
                    "memory.0.configured_speed: 4800 MT/s -> 6000 MT/s",
                ),
                line(t, EventKind::Change, "game_mode: on -> (absent)"),
                line(
                    t + 300_000,
                    EventKind::Change,
                    "bitlocker.c: on -> (absent)",
                ),
                line(
                    t + 400_000,
                    EventKind::Change,
                    "disk.1.model: (absent) -> Example SSD",
                ),
            ],
        };
        let list = anchors(&reply);
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0].text,
            "Game Mode on -> not recorded, BitLocker C: on -> not recorded, Disk Example SSD added"
        );
        assert_eq!(list[0].at, Timestamp::from_micros(t));
        assert!(!list[0].meaningful);
        assert!(list[1].meaningful);
        assert_eq!(list[1].text, "Memory configured speed 4800 -> 6000 MT/s");
        assert_eq!(
            default_anchor(&list, Timestamp::from_secs(100 * DAY)),
            Some(Timestamp::from_micros(t - 3_600_000_000))
        );
    }

    /// CMP-NAMES (DEC-134 P2 A): the EXPO change of 2026-10-10, two modules with two speeds each, is named by
    /// field and value, the same change of both modules once with their count, next to the adapter churn.
    #[test]
    fn a_memory_speed_change_is_named_by_field_and_value() {
        let t = 100 * DAY * 1_000_000;
        let events = [
            "memory.0.configured_speed: 4800 MT/s -> 6000 MT/s",
            "memory.0.speed: 4800 MT/s -> 6000 MT/s",
            "memory.1.configured_speed: 4800 MT/s -> 6000 MT/s",
            "memory.1.speed: 4800 MT/s -> 6000 MT/s",
            "net.count: 5 -> 2",
            "bios.version: 1.A50 -> 1.A30",
        ];
        let reply = AdviceReply {
            at: Timestamp::from_secs(100 * DAY),
            inventory_at: None,
            from: Timestamp::from_secs(0),
            to: Timestamp::from_secs(100 * DAY),
            versions: Vec::new(),
            inputs: Vec::new(),
            day0: Vec::new(),
            workloads: Vec::new(),
            cross: Vec::new(),
            events: events
                .iter()
                .map(|text| perfy_wire::advice::EventLine {
                    at: Timestamp::from_micros(t),
                    kind: EventKind::Change,
                    text: Line((*text).to_owned()),
                })
                .collect(),
        };
        let list = anchors(&reply);
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].text,
            [
                // LC-05: what can affect performance first, then the device count.
                "Memory JEDEC speed 4800 -> 6000 MT/s, 2 modules",
                "Memory configured speed 4800 -> 6000 MT/s, 2 modules",
                "BIOS version 1.A50 -> 1.A30",
                "Network adapters 5 -> 2",
            ]
            .join(", ")
        );
    }

    /// UIR-32: A ends and B starts at the change; each side is 24 h by default; B stops at now.
    #[test]
    fn the_windows_of_a_change_anchor_meet_at_the_change() {
        let zone = utc();
        let end = 100 * DAY;
        let list = [anchor(end - DAY / 2, EventKind::Change)];
        let s = CompareState::default();
        let cx = cx(&list, &zone, end);
        assert_eq!(s.mode(&cx), Mode::Change);
        let t = end - DAY / 2;
        let ((a0, a1), (b0, b1)) = s.windows(&cx).expect("windows");
        assert_eq!(
            (a0, a1, b0, b1),
            (
                Timestamp::from_secs(t - DAY),
                Timestamp::from_secs(t),
                Timestamp::from_secs(t),
                Timestamp::from_secs(end)
            ),
            "B is cut at now"
        );
        let early = [anchor(end - 3 * DAY, EventKind::Change)];
        let cx2 = Context {
            anchors: &early,
            ..cx
        };
        let (_, (b0, b1)) = s.windows(&cx2).expect("windows");
        assert_eq!(b1.micros_since(b0), DAY * 1_000_000, "a whole side");
    }

    /// UIR-D18: the latest change event of the last 30 days, else two periods of 24 h.
    #[test]
    fn the_default_is_the_latest_change_of_30_days_else_two_periods() {
        let zone = utc();
        let end = 100 * DAY;
        let list = [
            anchor(end - DAY, EventKind::Run),
            anchor(end - 2 * DAY, EventKind::Change),
            anchor(end - 3 * DAY, EventKind::Change),
        ];
        assert_eq!(
            default_anchor(&list, Timestamp::from_secs(end)),
            Some(Timestamp::from_secs(end - 2 * DAY)),
            "a run is no change event"
        );
        let mut noise = anchor(end - DAY / 2, EventKind::Change);
        noise.meaningful = false;
        let with_noise = [noise, list[1].clone()];
        assert_eq!(
            default_anchor(&with_noise, Timestamp::from_secs(end)),
            Some(Timestamp::from_secs(end - 2 * DAY)),
            "an agent restart is no default (LUI-10)"
        );
        let old = [anchor(end - 31 * DAY, EventKind::Change)];
        let s = CompareState::default();
        let cx = cx(&old, &zone, end);
        assert_eq!(s.mode(&cx), Mode::Periods);
        let ((a0, a1), (b0, b1)) = s.windows(&cx).expect("windows");
        assert_eq!(
            (a0, a1, b0, b1),
            (
                Timestamp::from_secs(end - 2 * DAY),
                Timestamp::from_secs(end - DAY),
                Timestamp::from_secs(end - DAY),
                Timestamp::from_secs(end)
            )
        );
    }

    #[test]
    fn typed_starts_are_local_times() {
        let zone = TimeZone::by_windows_name("W. Europe Standard Time");
        // 2026-10-04 09:10 local (UTC+02:00) is 07:10 UTC.
        assert_eq!(
            parse_start("2026-10-04 09:10", &zone),
            Ok(Timestamp::from_secs(
                days_from_civil(2026, 10, 4) * DAY + 7 * 3600 + 600
            ))
        );
        // 2026-12-04 09:10 local (UTC+01:00) is 08:10 UTC.
        assert_eq!(
            parse_start(" 2026-12-04 09:10 ", &zone),
            Ok(Timestamp::from_secs(
                days_from_civil(2026, 12, 4) * DAY + 8 * 3600 + 600
            ))
        );
        for bad in [
            "2026-02-30 09:10",
            "2026-10-04",
            "26-10-04 09:10",
            "2026-10-04 9:10",
            "2026-10-04 24:00",
        ] {
            assert!(parse_start(bad, &zone).is_err(), "{bad}");
        }
        // 2026-01-01 + 97 days is 2026-04-08.
        let base = days_from_civil(2026, 1, 1) * DAY;
        let end = base + 100 * DAY;
        let s = CompareState {
            mode: Some(Mode::Periods),
            a_start: "2026-04-08 00:00".to_owned(),
            b_start: "2026-04-09 00:00".to_owned(),
            ..CompareState::default()
        };
        let utc = utc();
        let ((a0, _), (b0, b1)) = s.windows(&cx(&[], &utc, end)).expect("windows");
        assert_eq!(
            (a0, b0, b1),
            (
                Timestamp::from_secs(base + 97 * DAY),
                Timestamp::from_secs(base + 98 * DAY),
                Timestamp::from_secs(base + 99 * DAY)
            )
        );
        let overlap = CompareState {
            a_start: "2026-04-08 12:00".to_owned(),
            ..s.clone()
        };
        assert!(overlap.windows(&cx(&[], &utc, end)).is_err());
    }

    /// Item 554 (BC-3329): with no change listed, the change mode says that none that can affect performance was
    /// listed when event rows were not read, and that there is none when all were.
    #[test]
    fn no_change_to_compare_around_names_the_rows_not_read() {
        let s = CompareState {
            mode: Some(Mode::Change),
            ..CompareState::default()
        };
        let utc = utc();
        let end = 1_790_000_000;
        let plain = s.windows(&cx(&[], &utc, end));
        assert_eq!(
            plain.err().as_deref(),
            Some(
                "No change in the last 30 days that can affect performance: choose an event in the list, or Two \
                 periods"
            )
        );
        let unread = Context {
            events_not_read: 2,
            ..cx(&[], &utc, end)
        };
        assert_eq!(
            s.windows(&unread).err().as_deref(),
            Some(
                "No change that can affect performance was listed in the last 30 days, and some event rows could \
                 not be read: choose an event in the list, or Two periods"
            )
        );
    }

    /// H3-04 (BC-1090): the service refuses times before 2000 and from 2200 (UTC); a typed start outside is refused
    /// in words before anything is sent, at the edges in local time too.
    #[test]
    fn a_typed_start_outside_the_service_years_is_refused_before_sending() {
        let zone = TimeZone::by_windows_name("W. Europe Standard Time");
        for outside in [
            "1999-12-31 10:00",
            "1970-01-01 00:00",
            "2300-01-01 00:00",
            "2200-01-01 12:00",
            "9999-12-31 23:59",
        ] {
            assert_eq!(
                parse_start(outside, &zone),
                Err("the year must be from 2000 to 2199".to_owned()),
                "{outside}"
            );
        }
        // The edges are UTC: 2000-01-01 00:30 local (UTC+01:00) is still 1999 in UTC.
        assert!(parse_start("2000-01-01 00:30", &zone).is_err());
        assert!(parse_start("2000-01-01 01:00", &zone).is_ok());
        assert!(parse_start("2199-12-31 23:59", &zone).is_ok());
        let utc = utc();
        let s = CompareState {
            mode: Some(Mode::Periods),
            a_start: "1999-12-31 10:00".to_owned(),
            ..CompareState::default()
        };
        let why = s
            .request(&cx(&[], &utc, 1_790_000_000))
            .expect_err("refused");
        assert_eq!(why, "A start: the year must be from 2000 to 2199");
    }

    /// Item 330 (BC-1090): the service refuses windows that span more than 20 years from A's start to B's end
    /// (`MAX_COMPARE_SPAN_US`, 7 305 days); a typed A start further back is refused in words before anything is sent,
    /// and one exactly 20 years before B's end is sent.
    #[test]
    fn an_a_start_more_than_20_years_before_b_ends_is_refused_before_sending() {
        let utc = utc();
        let end = days_from_civil(2026, 12, 20) * DAY;
        let typed = |a_start: &str| {
            CompareState {
                mode: Some(Mode::Periods),
                a_start: a_start.to_owned(),
                ..CompareState::default()
            }
            .request(&cx(&[], &utc, end))
            .map(|r| (r.a_from, r.b_to))
        };
        assert_eq!(
            (typed("2006-12-19 23:59"), typed("2006-12-20 00:00")),
            (
                Err(
                    "A must start at most 20 years before B ends: choose a later A start"
                        .to_owned()
                ),
                Ok((
                    Timestamp::from_secs(end - 7_305 * DAY),
                    Timestamp::from_secs(end)
                ))
            )
        );
    }

    fn reply(events: Vec<EventLine>) -> AdviceReply {
        AdviceReply {
            at: Timestamp::from_secs(0),
            inventory_at: None,
            from: Timestamp::from_secs(0),
            to: Timestamp::from_secs(0),
            versions: Vec::new(),
            inputs: Vec::new(),
            day0: Vec::new(),
            workloads: Vec::new(),
            cross: Vec::new(),
            events,
        }
    }

    #[test]
    fn run_labels_are_counted_from_the_runs() {
        let run = |text: &str| EventLine {
            at: Timestamp::from_secs(1),
            kind: EventKind::Run,
            text: Line(text.to_owned()),
        };
        let r = reply(vec![
            run("build: wall 93.5 s, CPU 2400.0 s, exit code 0"),
            run("build: wall 90.1 s, CPU not measured, exit code 0"),
            run("a: b: wall 1.0 s, CPU 1.0 s, exit code 1"),
            run("no wall time here"),
            EventLine {
                at: Timestamp::from_secs(2),
                kind: EventKind::Change,
                text: Line("x: wall 1 -> 2".to_owned()),
            },
        ]);
        assert_eq!(
            run_labels(&r),
            vec![("a: b".to_owned(), 1), ("build".to_owned(), 2)]
        );
    }

    fn sent(state: &CompareState, cx: &Context<'_>, connected_at: i64) -> Sent {
        Sent {
            choices: state.choices(cx),
            query: state.request(cx).expect("valid"),
            connected_at: Some(Timestamp::from_secs(connected_at)),
        }
    }

    /// UIF-11 (BC-136): a result stays bound to the request it answers.
    #[test]
    fn a_result_keeps_its_request_and_notes_changed_choices() {
        let zone = utc();
        let cx = cx(&[], &zone, 10 * DAY);
        let mut s = CompareState::default();
        s.pending = Some((7, sent(&s, &cx, 100)));
        let connected = Some(Timestamp::from_secs(100));
        // Another request's answer is ignored.
        assert!(!s.accept(
            8,
            Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x")),
            connected
        ));
        assert!(s.accept(
            7,
            Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x")),
            connected
        ));
        assert!(s.result_notes(&cx, connected).is_empty());
        s.side = 3;
        assert_eq!(s.result_notes(&cx, connected), vec![PREVIOUS_CHOICES]);
        assert_eq!(
            s.answered.as_ref().map(|a| a.query.b_to),
            Some(Timestamp::from_secs(10 * DAY))
        );
        s.side = DEFAULT_SIDE;
        s.label = "ignored outside the runs mode".to_owned();
        assert!(
            s.result_notes(&cx, connected).is_empty(),
            "a label is no choice outside the runs mode"
        );
        // A new connection, or none: the result is from before the disconnection.
        assert_eq!(
            s.result_notes(&cx, Some(Timestamp::from_secs(200))),
            vec![BEFORE_DISCONNECTION]
        );
        assert_eq!(s.result_notes(&cx, None), vec![BEFORE_DISCONNECTION]);
    }

    /// Item 527 (BC-3431): a result belongs to the connection its answer came over, whatever the connection the
    /// request was made on: a request made while the service was away, which the session sends on the next
    /// connection, gives a result of that connection, without "From before the disconnection".
    #[test]
    fn a_result_belongs_to_the_connection_its_answer_came_over() {
        let zone = utc();
        let cx = cx(&[], &zone, 10 * DAY);
        let mut s = CompareState::default();
        let made = Sent {
            connected_at: None,
            ..sent(&s, &cx, 100)
        };
        s.pending = Some((7, made));
        let connected = Some(Timestamp::from_secs(300));
        assert!(s.accept(
            7,
            Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x")),
            connected
        ));
        // 527-tests-2: the result is taken, on the answer's connection; no note alone also holds with no result.
        assert_eq!(
            (
                s.data.is_some(),
                s.answered.as_ref().map(|a| a.connected_at),
                s.result_notes(&cx, connected)
            ),
            (true, Some(connected), Vec::<&str>::new())
        );
    }

    /// UIR-32, UIF-41: U+2212 for negatives, "+" for a positive change, and the change as a share of A.
    #[test]
    fn changes_are_signed_with_their_share_of_a() {
        let p = FormatProfile::with_style(crate::ui::format::NumberStyle::Point, utc());
        let est = |mean, lo, hi| EstimateLine {
            n: 4,
            mean,
            lo: Some(lo),
            hi: Some(hi),
        };
        let m = MetricLine {
            name: Line("wall time".to_owned()),
            unit: Line("s".to_owned()),
            higher_better: Some(false),
            a: Some(est(301.5, 300.5, 302.5)),
            b: Some(est(275.5, 274.5, 276.5)),
            diff: Some(est(-26.0, -27.5, -24.5)),
        };
        assert_eq!(
            change(&p, &m, "s"),
            "\u{2212}26\u{a0}s (\u{2212}8.6\u{a0}%) [\u{2212}28\u{a0}s to \u{2212}25\u{a0}s]"
        );
        assert_eq!(
            estimate(&p, m.a.as_ref(), "s", false),
            "5\u{a0}min\u{a0}02\u{a0}s [5\u{a0}min\u{a0}01\u{a0}s to 5\u{a0}min\u{a0}03\u{a0}s]"
        );
        assert_eq!(signed(&p, 1.75, 1, true), "+1.8");
        assert_eq!(
            signed(&p, -0.01, 1, true),
            "0.0",
            "no sign on a rounded zero"
        );
        let zero_a = MetricLine {
            a: Some(est(0.0, 0.0, 0.0)),
            diff: Some(EstimateLine {
                n: 0,
                mean: 2.0,
                lo: None,
                hi: None,
            }),
            ..m
        };
        assert_eq!(change(&p, &zero_a, "s"), "+2.0\u{a0}s (no interval)");
        // A frame rate keeps its unit after a no-break space and a comma never separates the bounds.
        let fps = EstimateLine {
            n: 4,
            mean: 60.0,
            lo: Some(58.0),
            hi: Some(62.0),
        };
        let fr = FormatProfile::with_style(crate::ui::format::NumberStyle::Comma, utc());
        assert_eq!(
            estimate(&fr, Some(&fps), "fps", false),
            "60,0\u{a0}fps [58,0 to 62,0]"
        );
    }

    /// LE-18: a temperature change has no share of A, whose zero is arbitrary; before, it read
    /// "−19.3 °C (−42.1 %) [...]".
    #[test]
    fn a_temperature_change_has_no_share_of_a() {
        let p = FormatProfile::with_style(crate::ui::format::NumberStyle::Point, utc());
        let est = |mean, lo, hi| EstimateLine {
            n: 4,
            mean,
            lo: Some(lo),
            hi: Some(hi),
        };
        let m = MetricLine {
            name: Line("GPU temperature".to_owned()),
            unit: Line("°C".to_owned()),
            higher_better: Some(false),
            a: Some(est(45.8, 45.0, 46.6)),
            b: Some(est(26.5, 26.0, 27.0)),
            diff: Some(est(-19.3, -20.1, -18.5)),
        };
        assert_eq!(
            change(&p, &m, "°C"),
            "\u{2212}19.3\u{a0}°C [\u{2212}20.1 to \u{2212}18.5]"
        );
    }

    /// DEC-172: Compare offers every workload's sessions once, Rendering among them.
    #[test]
    fn compare_offers_every_workload_once() {
        let mut codes: Vec<u8> = WORKLOADS.iter().filter_map(|(c, _)| *c).collect();
        codes.sort_unstable();
        assert_eq!(
            codes,
            (1..=perfy_wire::timeline::MAX_WORKLOAD).collect::<Vec<u8>>()
        );
        assert!(WORKLOADS.contains(&(Some(8), "Rendering sessions")));
    }

    #[test]
    fn the_runs_mode_needs_a_valid_label_and_drops_the_workload_filter() {
        let zone = utc();
        let cx = cx(&[], &zone, 1_791_115_200);
        let mut s = CompareState {
            workload: 3,
            ..CompareState::default()
        };
        assert_eq!(s.request(&cx).expect("valid").workload, Some(3));
        s.mode = Some(Mode::Runs);
        assert!(s.request(&cx).is_err(), "no label chosen");
        s.label = " build ".to_owned();
        let r = s.request(&cx).expect("valid");
        assert_eq!(
            (r.workload, r.label.map(|l| l.as_str().to_owned())),
            (None, Some("build".to_owned()))
        );
        s.label = "a;b".to_owned();
        assert!(s.request(&cx).is_err());
    }
}
