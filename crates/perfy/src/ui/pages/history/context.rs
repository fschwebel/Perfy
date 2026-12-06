//! The Bottlenecks lanes item of Measurements (item 298 CONTEXT-LANES; DEC-214 step 9, SD6 to SD9; UIR-46;
//! docs/design/ui.md §3.2): the Workload, Limited by and Not recorded lanes of Bottlenecks as an item of the chart
//! list ([`compose::ChartKind::Lanes`](super::ChartKind)), first in the Overview, added from the series picker, moved,
//! collapsed and removed as the charts are, stored with them, one per page and no chart number.
//!
//! - Data: the Timeline runs of the page range, only through [`HistoryState::timeline_runs`] and
//!   [`HistoryState::timeline_error`], with the range asked for the page range ([`PageView::asked`]; the request is
//!   sent while the page has the item, `limiters::request`). The lanes are built once per answer, theme and device
//!   names (the model's, `Model::device_names`), and kept ([`LanesView`]): the answer is fingerprinted at each frame,
//!   never cloned. They are drawn in columns of one point, at most one rectangle per column and lane ([`by_column`]),
//!   worked out once per answer and column width.
//! - Layout: the names stand in the left gutter of the page's time column and the plot over the charts' time axis
//!   (`TimeColumn::plot_x`, SD7: the gutter is the widest of the value marks, the lane names and the heat strip's row
//!   labels, at most 200 points; a longer name is elided, whole on hover). The legend stands beside the lanes in the
//!   legend column where the charts' legend tables do, else under them.
//! - Colours (SD8): the Limited by lane keeps the resource families' hues (DEC-130); its legend lists the limiter
//!   shares over the range shown, every share or the largest ones and "Other", in whole percentages that add up to
//!   100 % (BC-135); the workloads are named in the Workload lane's runs. The charts keep their positional colours.
//! - Pointer (SD6): hovering a lane moves the page's one cursor, drawn through the lanes and every chart, through the
//!   page's rule (`history::Pointer`): while a cursor placed from Bottlenecks holds, a pointer at rest on the lanes is
//!   no hover and gets no tooltip (SD10, BC-2968); a click on a lane selects its second on both pages (item 297): held
//!   for "What limited this?" and explained by Bottlenecks; in a hatched or pending part, which Bottlenecks' lanes do
//!   not hold, the readout holds it only (BC-2969); a click on a workload session zooms to the session with a
//!   margin of 10 % either side (UIR-46); the charts and the heat strip keep their clicks.
//! - Range (SD9): past 31 days the lanes cover the last 31 days (the service's limit) and the earlier part is hatched,
//!   with a note, while the shared range is clipped so; any other part of the range the answer does not cover of the
//!   range asked is drawn as pending: the end not answered yet while following live data, and, until the charts
//!   answer a new range, the part of the range they still show that the new request does not ask (BC-2993). Its hover
//!   text says that the service's answer is awaited, except for the end after the range asked while following live
//!   data with no request in flight: not asked yet, and how often the lanes are updated (BC-2925).
//! - Faults: the body is drawn inside a fault boundary of its own (`App::draw_part`, `guard::Part::HistoryLanes`): a
//!   panic shows a notice in its place and every chart keeps drawing; an error answer is a line in its place.

use super::column::TimeColumn;
use super::compose::HeaderAction;
use super::limiters::Asked;
use super::range::ViewChange;
use super::{Chart, HistoryState, views};
use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::lanes::{self, Fill, Lane};
use crate::ui::model::Model;
use crate::ui::pages::timeline;
use crate::ui::widgets;
use eframe::egui::{self, RichText, Role, WidgetInfo};
use perfy_analyze::label::State;
use perfy_model::time::Timestamp;
use perfy_wire::timeline::{SessionLine, TimelineReply};
use std::sync::Arc;

/// The item's title.
pub const TITLE: &str = "Bottlenecks lanes";

/// The accessible name of the lanes' plot, valued by the second under the cursor.
pub const NODE: &str = "Measurements Bottlenecks lanes";

/// The names of the lanes, top to bottom (as Bottlenecks names them without a workload filter).
pub const NAMES: [&str; 3] = ["Workload", "Limited by", "Not recorded"];

/// What keeps working while the body of the item cannot be drawn.
pub const REST: &str = "The charts keep working.";

/// The picker's entry, first in the list: the heading [`PICKER_SECTION`] and a check box showing [`PICKER_TEXT`],
/// named [`PICKER_NAME`].
pub const PICKER_SECTION: &str = "Bottlenecks";
pub const PICKER_TEXT: &str = "Workload, Limited by and Not recorded lanes";
pub const PICKER_NAME: &str = "Bottlenecks: Workload, Limited by and Not recorded lanes";

/// What the picker's search reads for the entry.
pub const PICKER_WORDS: &str =
    "Bottlenecks lanes Workload Limited by Not recorded limiter timeline context sessions";

/// The most share rows of the legend; past it, the smaller shares are one "Other" row.
pub const MAX_SHARES: usize = 6;

/// The longest range the lanes cover, µs: the Timeline answers at most 31 days (`timeline::MAX_RANGE_S`).
const COVER_US: i64 = timeline::MAX_RANGE_S * 1_000_000;

/// The margin of a zoom to a session, as a share of its length either side (UIR-46).
const ZOOM_MARGIN: i64 = 10;

/// The accessible name of the item's line `part` ("state", "note", "cursor row", "shares"):
/// "Measurements Bottlenecks lanes: note".
pub fn node(part: &str) -> String {
    format!("{NODE}: {part}")
}

/// The accessible name of the legend's share of `name` ("GPU", "Not limited", "Other"):
/// "Measurements Bottlenecks lanes share: GPU".
pub fn share_node(name: &str) -> String {
    format!("{NODE} share: {name}")
}

/// The lanes built from one answer, and the share keys of its runs.
#[derive(Debug, PartialEq)]
struct Built {
    /// Workload, Limited by and Not recorded, touching segments of one fill and text merged.
    lanes: Vec<Lane>,
    /// The rank of each segment of `lanes` in a point column ([`by_column`]): 1 for a gap of the Not recorded lane
    /// and a limited run of the Limited by lane, which a column shows whenever they touch it; 0 for the others.
    ranks: Vec<Vec<u8>>,
    /// The share of each run of the answer, in its order: an index into `keys`; `None` for an idle run.
    run_keys: Vec<Option<usize>>,
    /// The shares: their name (a limiter by its resource, a state by its words) and the fill of their swatch.
    keys: Vec<(String, Fill)>,
    /// The fill of the idle seconds (the legend's last entry).
    idle: Fill,
}

/// The item's state: the lanes of the latest answer drawn, and the one-time offer of item 298's migration.
#[derive(Debug, Clone, Default)]
pub(crate) struct LanesView {
    /// The fingerprint of what the lanes were built from ([`fingerprint`]) and the lanes.
    built: Option<(u64, Arc<Built>)>,
    /// The lanes as drawn ([`columns_kept`]): of which lanes, in columns of how many µs.
    drawn: Option<(Arc<Built>, i64, Arc<Vec<Lane>>)>,
    /// A chart list stored before item 298 is to get the lanes item at its top if it is the former Overview
    /// ([`HistoryState::offer_lanes`]).
    offered: bool,
    /// How many times the lanes were built (tests: once per answer, not at every frame).
    builds: u64,
}

impl HistoryState {
    /// Adds the lanes item at the top (item 298), or says why not: the page has it already. The lanes item is no chart
    /// of the page's limit (item 458 (i)).
    pub(super) fn add_lanes(&mut self) -> Result<(), String> {
        if self.charts.iter().any(Chart::is_lanes) {
            return Err(format!("The page shows the {TITLE} already"));
        }
        self.charts.insert(0, Chart::lanes());
        Ok(())
    }

    /// Item 298: the stored chart list was written before the lanes item (no `layout` key): it gets the item once at
    /// its top if it is the former Overview, the Overview without the item ([`HistoryState::settle_lanes`]).
    pub(crate) fn offer_lanes(&mut self) {
        self.context.offered = true;
    }

    /// Whether the offer of [`HistoryState::offer_lanes`] still waits to be settled: the list is then saved in its
    /// earlier form, without `layout` (BC-2971), so that the next session makes the offer again.
    pub(crate) fn lanes_offer_pending(&self) -> bool {
        self.context.offered
    }

    /// Item 298: applies the offer of [`HistoryState::offer_lanes`] once: a list equal to the former Overview of
    /// `model` gets the lanes item at its top. While the list differs, the offer waits until `model` can tell the
    /// series the service no longer collects (`judged`, LE-11: the Overview leaves them out), then lapses; any other
    /// list stays as it is. `App::poll` settles it at every pass, whatever the page shown (BC-2971: settled only by
    /// Measurements, the offer was lost in a session that never showed it).
    pub(super) fn settle_lanes(&mut self, model: &Model, judged: bool) {
        if !self.context.offered || model.series.is_empty() {
            return;
        }
        let former: Vec<Chart> = views::charts(model, 0)
            .into_iter()
            .filter(|c| !c.is_lanes())
            .collect();
        let same = !former.is_empty()
            && former.len() == self.charts.len()
            && former
                .iter()
                .zip(&self.charts)
                .all(|(f, c)| f.kind == c.kind && f.series == c.series);
        if same {
            self.context.offered = false;
            if self.add_lanes().is_ok() {
                self.view_checked = None;
            }
        } else if judged {
            self.context.offered = false;
        }
    }

    /// How many times the lanes item built its lanes from an answer (tests).
    pub fn lanes_builds(&self) -> u64 {
        self.context.builds
    }
}

/// A 64-bit FNV-1a fold, to fingerprint an answer at each frame without hashing it through SipHash (4 096 runs).
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    fn word(&mut self, w: u64) {
        self.0 = (self.0 ^ w).wrapping_mul(0x0000_0100_0000_01b3);
    }

    fn signed(&mut self, w: i64) {
        self.word(u64::from_ne_bytes(w.to_ne_bytes()));
    }

    fn text(&mut self, s: &str) {
        for b in s.bytes() {
            self.word(u64::from(b));
        }
        self.word(0x1_0000);
    }
}

/// The fingerprint of what the lanes and the share keys are built from: the answer's range and runs (their span,
/// labelled seconds, state, limiter, workload and reason), the theme and the key of the model's device names
/// (`Model::device_names_key`: the inventory, and the catalogue that numbers the adapters, item 302).
fn fingerprint(reply: &TimelineReply, dark: bool, devices: (u64, u64)) -> u64 {
    let mut f = Fnv::new();
    f.signed(reply.from.micros());
    f.signed(reply.to.micros());
    f.word(u64::from(reply.workload.map_or(0, |w| u16::from(w) + 1)));
    f.word(u64::from(dark));
    f.word(devices.0);
    f.word(devices.1);
    f.word(reply.runs.len() as u64);
    for r in &reply.runs {
        f.signed(r.from.micros());
        f.signed(r.to.micros());
        f.word(u64::from(r.seconds));
        f.word(u64::from(r.state as u8));
        f.word(u64::from(r.workload.map_or(0, |w| u16::from(w) + 1)));
        f.text(r.limiter.as_ref().map_or("", |l| l.as_str()));
        f.text(r.reason.as_ref().map_or("", |l| l.as_str()));
    }
    f.0
}

/// The lanes and share keys of `reply` (`devices` name the GPUs and drives, `visuals` give the theme's colours).
fn build(reply: &TimelineReply, devices: &Arc<DeviceNames>, visuals: &egui::Visuals) -> Built {
    let mut lanes = timeline::context_lanes(reply, devices, visuals);
    for lane in &mut lanes {
        merge_touching(&mut lane.segments);
    }
    // A run of the Limited by lane that is neither idle, not limited nor capped is limited.
    let plain: Vec<Fill> = [State::Idle, State::Unconstrained, State::Capped]
        .into_iter()
        .map(|s| timeline::limiter_fill(s, None, visuals))
        .collect();
    let ranks = lanes
        .iter()
        .map(|lane| {
            let notable = |s: &lanes::Segment| match lane.name.as_str() {
                name if name == NAMES[1] => !plain.contains(&s.fill),
                name => name == NAMES[2],
            };
            lane.segments.iter().map(|s| u8::from(notable(s))).collect()
        })
        .collect();
    let mut keys: Vec<(String, Fill)> = Vec::new();
    let mut run_keys = Vec::with_capacity(reply.runs.len());
    for r in &reply.runs {
        let state = timeline::state_of(r.state);
        if state == State::Idle {
            run_keys.push(None);
            continue;
        }
        let (text, code) = timeline::share_key(r, devices);
        let name = text
            .strip_prefix("Limited by ")
            .map_or_else(|| text.clone(), str::to_owned);
        let at = match keys.iter().position(|(n, _)| *n == name) {
            Some(at) => at,
            None => {
                let fill = timeline::limiter_fill(state, code.as_deref(), visuals);
                keys.push((name, fill));
                keys.len() - 1
            }
        };
        run_keys.push(Some(at));
    }
    Built {
        lanes,
        ranks,
        run_keys,
        keys,
        idle: timeline::limiter_fill(State::Idle, None, visuals),
    }
}

/// Merges the touching segments of one fill and text into one, so that thousands of one-second runs of one state are
/// one rectangle to draw.
fn merge_touching(segments: &mut Vec<lanes::Segment>) {
    let mut merged: Vec<lanes::Segment> = Vec::with_capacity(segments.len());
    for s in segments.drain(..) {
        match merged.last_mut() {
            Some(last) if last.to == s.from && last.fill == s.fill && last.text == s.text => {
                last.to = s.to;
            }
            _ => merged.push(s),
        }
    }
    *segments = merged;
}

/// The columns of one lane being worked out ([`by_column`]).
struct Columns<'a> {
    /// The lane's segments.
    segments: &'a [lanes::Segment],
    /// The rank of each segment (0 when missing): a segment of a higher rank takes any column it touches.
    ranks: &'a [u8],
    /// The width of a column, µs.
    width: i64,
    /// The column being filled, and the time of it each fill and text covers (by the index of a segment that has
    /// them).
    open: Option<i64>,
    parts: Vec<(usize, i64)>,
    /// The spans drawn: start, end and the index of the segment whose fill and text they take.
    spans: Vec<(i64, i64, usize)>,
}

impl Columns<'_> {
    /// The start of column `c`.
    fn edge(&self, c: i64) -> i64 {
        c.saturating_mul(self.width)
    }

    /// Whether segments `a` and `b` have one fill and text.
    fn alike(&self, a: usize, b: usize) -> bool {
        self.segments
            .get(a)
            .zip(self.segments.get(b))
            .is_some_and(|(x, y)| x.fill == y.fill && x.text == y.text)
    }

    /// The rank of segment `i`.
    fn rank(&self, i: usize) -> u8 {
        self.ranks.get(i).copied().unwrap_or(0)
    }

    /// Ends the open column: it takes the fill of the highest rank that touches it, the one covering most of it
    /// among those of that rank; of rank 0, none when the time without a segment covers more.
    fn close(&mut self) {
        let Some(c) = self.open.take() else {
            return;
        };
        let (start, end) = (self.edge(c), self.edge(c.saturating_add(1)));
        let covered = self
            .parts
            .iter()
            .fold(0i64, |sum, p| sum.saturating_add(p.1));
        let empty = end.saturating_sub(start).saturating_sub(covered);
        let best = self
            .parts
            .iter()
            .fold(None, |best: Option<(usize, i64)>, p| match best {
                Some(b) if (self.rank(b.0), b.1) >= (self.rank(p.0), p.1) => Some(b),
                _ => Some(*p),
            });
        if let Some((i, _)) = best.filter(|b| self.rank(b.0) > 0 || b.1 >= empty) {
            self.spans.push((start, end, i));
        }
        self.parts.clear();
    }

    /// Adds `time` µs of segment `i` to column `c`.
    fn add(&mut self, c: i64, i: usize, time: i64) {
        if self.open.is_some_and(|at| at != c) {
            self.close();
        }
        self.open = Some(c);
        let found =
            (0..self.parts.len()).find(|k| self.parts.get(*k).is_some_and(|p| self.alike(p.0, i)));
        match found.and_then(|k| self.parts.get_mut(k)) {
            Some(p) => p.1 = p.1.saturating_add(time),
            None => self.parts.push((i, time)),
        }
    }
}

/// `segments` (in time order, without overlap) of the ranks `ranks` as drawn in columns `width` µs wide from the Unix
/// epoch (item 298), one per point of the plot: a segment keeps the whole columns it covers; a column where shorter
/// segments, or a segment and the time without one, meet takes a segment of rank 1 that touches it (a gap of the Not
/// recorded lane, a limited run of the Limited by lane: as Bottlenecks draws every run at least a point wide, a short
/// one stays visible), else the fill that covers most of it, or none when the time without a segment covers more;
/// touching segments of one fill and text are then one, which clones its text. So a lane draws at most one rectangle
/// per point. Before, 4 096 runs of 5 s over 6 h were 4 096 rectangles per lane, each widened to a point, drawn and
/// tessellated at every frame: 2.8 ms of a 7-ms frame in a release build. The columns stand on the epoch, not on the
/// page range, so that a range following the clock keeps them ([`LanesView`]). Never panics, whatever the times.
fn by_column(segments: &[lanes::Segment], ranks: &[u8], width: i64) -> Vec<lanes::Segment> {
    let mut c = Columns {
        segments,
        ranks,
        width: width.max(1),
        open: None,
        parts: Vec::new(),
        spans: Vec::new(),
    };
    let column_of = |t: i64| t.div_euclid(width.max(1));
    for (i, s) in segments.iter().enumerate() {
        let (a, b) = (s.from, s.to);
        if b <= a {
            continue;
        }
        let (first, last) = (column_of(a), column_of(b.saturating_sub(1)));
        let head = c.edge(first.saturating_add(1)).min(b).saturating_sub(a);
        c.add(first, i, head);
        if last > first {
            c.close();
            if last > first.saturating_add(1) {
                let span = (c.edge(first.saturating_add(1)), c.edge(last), i);
                c.spans.push(span);
            }
            let tail = b.saturating_sub(c.edge(last));
            c.add(last, i, tail);
        }
    }
    c.close();
    let segment = |(a, b, i): (i64, i64, usize)| {
        segments.get(i).map(|s| lanes::Segment {
            from: a,
            to: b,
            fill: s.fill,
            text: s.text.clone(),
        })
    };
    let mut out: Vec<lanes::Segment> = Vec::new();
    let mut last: Option<(i64, i64, usize)> = None;
    for &(a, b, i) in &c.spans {
        last = match last {
            Some((la, lb, li)) if lb == a && c.alike(li, i) => Some((la, b, li)),
            Some(l) => {
                out.extend(segment(l));
                Some((a, b, i))
            }
            None => Some((a, b, i)),
        };
    }
    out.extend(last.and_then(segment));
    out
}

/// `lanes` of the segment ranks `ranks` (one list per lane, [`Built::ranks`]) as drawn in columns `width` µs wide
/// ([`by_column`]).
fn in_columns(lanes: &[Lane], ranks: &[Vec<u8>], width: i64) -> Vec<Lane> {
    lanes
        .iter()
        .enumerate()
        .map(|(i, l)| Lane {
            name: l.name.clone(),
            hover: l.hover.clone(),
            segments: by_column(
                &l.segments,
                ranks.get(i).map_or(&[][..], Vec::as_slice),
                width,
            ),
            outlines: l.outlines.clone(),
            marks: l.marks.clone(),
        })
        .collect()
}

/// The width of a column for the page range `(from, to)` on a plot `points` wide: one point, in µs, at least 1.
fn column_width((from, to): (Timestamp, Timestamp), points: f32) -> i64 {
    let span = to.micros_since(from).max(1);
    if points.is_finite() && points >= 1.0 {
        // The cast of a finite f32 saturates.
        (span / (points.floor() as i64).max(1)).max(1)
    } else {
        span
    }
}

/// The lanes of `built` as drawn in columns `width` µs wide ([`in_columns`]), kept while the answer and the column width
/// stay (a range following the clock keeps both), worked out again otherwise.
fn columns_kept(app: &mut App, built: &Arc<Built>, width: i64) -> Arc<Vec<Lane>> {
    let view = &mut app.history.context;
    if let Some((b, w, lanes)) = &view.drawn
        && Arc::ptr_eq(b, built)
        && *w == width
    {
        return Arc::clone(lanes);
    }
    let lanes = Arc::new(in_columns(&built.lanes, &built.ranks, width));
    view.drawn = Some((Arc::clone(built), width, Arc::clone(&lanes)));
    lanes
}

/// Whole percentages of `weights` that add up to 100 when any weight is positive (the largest remainders get the
/// points the rounding down left, BC-135); all 0 otherwise. A weight that is not finite or below zero counts as 0.
pub fn percents(weights: &[f64]) -> Vec<u32> {
    let clean: Vec<f64> = weights
        .iter()
        .map(|w| if w.is_finite() && *w > 0.0 { *w } else { 0.0 })
        .collect();
    let total: f64 = clean.iter().sum();
    if !(total.is_finite() && total > 0.0) {
        return vec![0; clean.len()];
    }
    let exact: Vec<f64> = clean.iter().map(|w| w / total * 100.0).collect();
    let mut out: Vec<u32> = exact
        .iter()
        .map(|e| e.floor().clamp(0.0, 100.0) as u32)
        .collect();
    let given: u32 = out.iter().sum();
    let mut order: Vec<usize> = (0..exact.len()).collect();
    order.sort_by(|a, b| {
        let fa = exact.get(*a).map_or(0.0, |e| e - e.floor());
        let fb = exact.get(*b).map_or(0.0, |e| e - e.floor());
        fb.total_cmp(&fa).then(a.cmp(b))
    });
    for i in order
        .into_iter()
        .take(100u32.saturating_sub(given) as usize)
    {
        if let Some(p) = out.get_mut(i) {
            *p = p.saturating_add(1);
        }
    }
    out
}

/// One row of the legend: its name, the fill of its swatch and its share in whole percent.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareRow {
    pub name: String,
    pub fill: Fill,
    pub percent: u32,
}

/// The shares of the limiters and states over `range` from the runs of `reply` (each counted for its labelled
/// seconds, in proportion to its part inside `range`; idle seconds left out), the largest first: every share while
/// there are at most [`MAX_SHARES`], else the largest ones and "Other" for the rest (BC-135), in whole percentages that
/// add up to 100; and the seconds counted.
fn shares(
    reply: &TimelineReply,
    built: &Built,
    (from, to): (Timestamp, Timestamp),
    other: Fill,
) -> (Vec<ShareRow>, f64) {
    let mut seconds = vec![0.0f64; built.keys.len()];
    for (r, key) in reply.runs.iter().zip(&built.run_keys) {
        let Some(slot) = key.and_then(|k| seconds.get_mut(k)) else {
            continue;
        };
        let span = r.to.micros_since(r.from);
        let inside = to.min(r.to).micros_since(from.max(r.from));
        if span <= 0 || inside <= 0 {
            continue;
        }
        *slot += f64::from(r.seconds) * (inside as f64 / span as f64).min(1.0);
    }
    let mut order: Vec<usize> = (0..seconds.len())
        .filter(|i| seconds.get(*i).is_some_and(|s| *s > 0.0))
        .collect();
    order.sort_by(|a, b| {
        let (sa, sb) = (
            seconds.get(*a).copied().unwrap_or(0.0),
            seconds.get(*b).copied().unwrap_or(0.0),
        );
        sb.total_cmp(&sa).then(a.cmp(b))
    });
    let total: f64 = order.iter().filter_map(|i| seconds.get(*i)).sum();
    let mut rows: Vec<(String, Fill, f64)> = Vec::new();
    let shown = if order.len() > MAX_SHARES {
        MAX_SHARES - 1
    } else {
        order.len()
    };
    for i in order.iter().take(shown) {
        if let (Some((name, fill)), Some(s)) = (built.keys.get(*i), seconds.get(*i)) {
            rows.push((name.clone(), *fill, *s));
        }
    }
    if order.len() > shown {
        let rest: f64 = order
            .iter()
            .skip(shown)
            .filter_map(|i| seconds.get(*i))
            .sum();
        rows.push((format!("Other ({})", order.len() - shown), other, rest));
    }
    let weights: Vec<f64> = rows.iter().map(|(_, _, s)| *s).collect();
    let rows = rows
        .into_iter()
        .zip(percents(&weights))
        .map(|((name, fill, _), percent)| ShareRow {
            name,
            fill,
            percent,
        })
        .collect();
    (rows, total)
}

/// What the page gives the item: the range it shows, the request of the runs of the shared range, its cursor, its time
/// column, whether it follows live data, and the clock.
pub(super) struct PageView {
    /// The range the charts show: the shared range once they answered it (a preset as answered, `HistoryState::shown`).
    pub range: (Timestamp, Timestamp),
    /// The Timeline request of the shared range (`limiters::request`), taken as soon as the range changes: the part of
    /// `range` before its start is hatched while the shared range is clipped, and any other part of `range` the answer
    /// does not cover of it is drawn as pending (SD9).
    pub asked: Asked,
    pub cursor: Option<Timestamp>,
    /// Whether `cursor` was placed from Bottlenecks and holds while the pointer rests (SD10, BC-2968): the pointer on
    /// the lanes is no hover and gets no tooltip, as on the charts (`ChartView::held`).
    pub held: bool,
    pub column: TimeColumn,
    /// Whether the range follows live data: the end after the latest answer is asked again every [`Asked::every`].
    pub follow: bool,
    pub now: Timestamp,
}

/// What the pointer did on the item.
#[derive(Debug, Default)]
pub(super) struct Output {
    /// The time under the pointer on a lane: the page's cursor (SD6).
    pub hover: Option<Timestamp>,
    /// A second a click, Enter or Space holds (SD6).
    pub hold: Option<Hold>,
    /// A zoom to a session (UIR-46).
    pub view: Option<ViewChange>,
}

/// A second a click, Enter or Space on the lanes holds (SD6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hold {
    /// A second the lanes show: selected on both pages (item 297), held for "What limited this?" and explained by
    /// Bottlenecks (`HistoryState::select_clicked_second`).
    Select(Timestamp),
    /// A second of a part the lanes do not show, hatched or pending, which Bottlenecks' lanes do not hold either: held
    /// for Measurements' readout only (`HistoryState::hold_second`), so that the second selected on both pages stays
    /// (BC-2969: selected, it was neither explained nor marked by Bottlenecks, which kept the Explain before and
    /// explained the old click, unasked, once a range change brought the second into its answer).
    Readout(Timestamp),
}

impl Hold {
    /// The hold of the second holding `t`, a part the lanes show or not by `uncovered`.
    fn at(t: i64, uncovered: &Uncovered) -> Hold {
        let second = second_of(t);
        if uncovered.hides(t) {
            Hold::Readout(second)
        } else {
            Hold::Select(second)
        }
    }
}

/// Gives a widget the accessible name `name` instead of its visible text.
fn named(response: &egui::Response, kind: Role, name: &str) {
    response.widget_info(|| WidgetInfo::labeled(kind, true, name));
}

/// The item's header, at `index` of the `count` items of the list (collapsed or not): the title and its controls,
/// named by the item, which has no chart number: the menu "Lanes menu" with "Collapse lanes" (or "Expand lanes"),
/// "Move lanes up" and "Move lanes down", and "Remove lanes". It stands outside the item's fault boundary, so that a
/// failing item can still be removed.
pub(super) fn header(
    ui: &mut egui::Ui,
    (index, count): (usize, usize),
    spec: &Chart,
) -> Option<HeaderAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(TITLE).strong());
        let menu = ui.menu_button("\u{2026}", |ui| {
            let mut item = |ui: &mut egui::Ui, text: &str, enabled: bool, a: HeaderAction| {
                if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                    action = Some(a);
                }
            };
            let collapse = if spec.collapsed {
                "Expand lanes"
            } else {
                "Collapse lanes"
            };
            item(ui, collapse, true, HeaderAction::Collapse(!spec.collapsed));
            item(ui, "Move lanes up", index > 0, HeaderAction::MoveUp);
            item(
                ui,
                "Move lanes down",
                index + 1 < count,
                HeaderAction::MoveDown,
            );
        });
        named(&menu.response, Role::Button, "Lanes menu");
        if ui.button("Remove lanes").clicked() {
            action = Some(HeaderAction::Remove);
        }
    });
    action
}

/// The parts of the page range the lanes do not show from the answer held: hatched, before the last 31 days of a
/// longer range, or before the start asked when the service's rounding to whole minutes put it later (SD9); pending,
/// the rest of the range outside what the answer covers of the range asked.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Uncovered {
    beyond: Option<(i64, i64)>,
    pending: [Option<(i64, i64)>; 2],
    /// While the range follows live data and no request is in flight: the end of the range asked and how often the
    /// range is asked again, µs. The pending part after that end is not asked yet, not waiting for an answer.
    again: Option<(i64, i64)>,
}

impl Uncovered {
    /// The parts of the page range `(from, to)` the lanes do not show from the answer covering `covered`, for the
    /// request `asked`, the range following live data or not (`follow`). Hatched only while the shared range is
    /// clipped ([`Asked::clipped`]); pending, any other part of the range outside what the answer covers of the range
    /// asked: the end of a range that follows live data after the latest answer, the parts of an answer for another
    /// range, and, until the charts answer a new range, the part of the range they still show that the new request
    /// does not ask. BC-2993: every part before the start asked was hatched, so that a shorter preset chosen at 1 h
    /// hatched three quarters of the plot as before the last 31 days, with the note, until the charts answered. Never
    /// panics, whatever the ranges.
    fn of(
        (from, to): (Timestamp, Timestamp),
        asked: &Asked,
        covered: (Timestamp, Timestamp),
        follow: bool,
    ) -> Uncovered {
        let (from, to) = (from.micros(), to.micros());
        let (a0, a1) = (asked.range.0.micros(), asked.range.1.micros());
        let limit = if asked.clipped {
            to.saturating_sub(COVER_US).max(a0)
        } else {
            from
        };
        let beyond = (from < limit).then_some((from, limit));
        let start = from.max(limit);
        // What the answer shows: the part of the range asked it covers.
        let (s0, s1) = (a0.max(covered.0.micros()), a1.min(covered.1.micros()));
        let span = |x: i64, y: i64| (x < y).then_some((x, y));
        let pending = if s0 < s1 {
            [span(start, s0.min(to)), span(s1.max(start), to)]
        } else {
            [span(start, to), None]
        };
        Uncovered {
            beyond,
            pending,
            again: (follow && !asked.in_flight).then_some((a1, asked.every)),
        }
    }

    /// Whether `t` stands in a part the lanes do not show (hatched or pending).
    fn hides(&self, t: i64) -> bool {
        let within = |s: &Option<(i64, i64)>| s.is_some_and(|(a, b)| a <= t && t < b);
        within(&self.beyond) || self.pending.iter().any(within)
    }

    /// The hover text of the part holding `t`, if any: why it is hatched; for the end of a range that follows live
    /// data after the range asked while no request is in flight, that it is not asked yet and how often the lanes are
    /// updated (BC-2925: it said "Waiting for the service's answer" for up to the live interval, 6 min at 6 h and 10
    /// min at 24 h, with nothing asked); else that the service's answer is awaited.
    fn text_at(&self, t: i64, p: &FormatProfile) -> Option<String> {
        if !self.hides(t) {
            return None;
        }
        if self.beyond.is_some_and(|(a, b)| a <= t && t < b) {
            return Some(BEYOND_TEXT.to_owned());
        }
        Some(match self.again {
            Some((end, every)) if t >= end => {
                format!("{NOT_ASKED_TEXT} {}", p.duration(every as f64 / 1e6))
            }
            _ => PENDING_TEXT.to_owned(),
        })
    }
}

/// The hover text of the hatched part before the last 31 days of the range.
pub const BEYOND_TEXT: &str =
    "Before the last 31 days of the range: the Bottlenecks lanes cover at most 31 days";

/// The hover text of a part not answered yet while a request of it is in flight, or until the charts answer a new
/// range.
pub const PENDING_TEXT: &str = "Waiting for the service's answer";

/// The hover text of the end of a range that follows live data after the range asked, while no request is in flight,
/// before the interval at which the lanes are asked again ("6 min 00 s").
pub const NOT_ASKED_TEXT: &str =
    "Not asked yet: while the range follows live data, the lanes are updated every";

/// The note under the lanes of a range longer than 31 days.
pub const BEYOND_NOTE: &str = "The lanes cover the last 31 days of the range, the most the service answers; the \
     earlier part is hatched.";

/// Paints the parts of the range the lanes do not show over the lanes of the plot `rect` for `range`: hatched before
/// the last 31 days, a faint fill while pending.
fn paint_uncovered(ui: &egui::Ui, rect: egui::Rect, range: (i64, i64), u: &Uncovered, rows: usize) {
    let top = rect.top() + lanes::AXIS;
    let bottom = (top + lanes::ROW * rows as f32).min(rect.bottom());
    let painter = ui.painter_at(rect);
    let xr = rect.x_range();
    let span_rect = |(a, b): (i64, i64)| {
        let (x0, x1) = (
            lanes::x_of(a, range, xr).max(xr.min),
            lanes::x_of(b, range, xr).min(xr.max),
        );
        (x1 > x0).then(|| egui::Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x1, bottom)))
    };
    let weak = ui.visuals().weak_text_color();
    if let Some(r) = u.beyond.and_then(span_rect) {
        painter.rect_filled(r, 0.0, ui.visuals().extreme_bg_color);
        painter.rect_filled(r, 0.0, weak.gamma_multiply(0.15));
        lanes::hatch(&painter, r, weak);
    }
    for r in u.pending.iter().flatten().copied().filter_map(span_rect) {
        painter.rect_filled(r, 0.0, ui.visuals().extreme_bg_color);
        painter.rect_filled(r, 0.0, weak.gamma_multiply(0.3));
    }
}

/// The session of `reply` holding `t` (the latest to start).
fn session_at(reply: &TimelineReply, t: Timestamp) -> Option<&SessionLine> {
    reply
        .sessions
        .iter()
        .filter(|s| {
            let end = s.end.max(Timestamp::from_micros(
                s.start.micros().saturating_add(1_000_000),
            ));
            s.start <= t && t < end
        })
        .max_by_key(|s| s.start)
}

/// The range a click on session `s` zooms to (UIR-46): the session with a tenth of its length either side (at least a
/// second long), not after `now`; `None` when nothing would be left.
pub fn session_zoom(s: &SessionLine, now: Timestamp) -> Option<(Timestamp, Timestamp)> {
    let (start, end) = (s.start.micros(), s.end.micros());
    let len = end.saturating_sub(start).max(1_000_000);
    let margin = len / ZOOM_MARGIN;
    let from = Timestamp::from_micros(start.saturating_sub(margin));
    let to = Timestamp::from_micros(
        end.max(start.saturating_add(1_000_000))
            .saturating_add(margin),
    )
    .min(now);
    (from < to).then_some((from, to))
}

/// The second holding `t` (its first microsecond).
fn second_of(t: i64) -> Timestamp {
    Timestamp::from_micros(t.div_euclid(1_000_000).saturating_mul(1_000_000))
}

/// Whether the times of `range` need their date: it covers more than one local day.
fn dated(p: &FormatProfile, (from, to): (Timestamp, Timestamp)) -> bool {
    let last = Timestamp::from_micros(to.micros().saturating_sub(1_000_000).max(from.micros()));
    p.date(from) != p.date(last)
}

/// The text of the second `t` in the lanes: "13:41:07: Gaming · Limited by: GPU, high confidence (86 %)", from
/// Bottlenecks' cursor text.
fn second_text(
    reply: &TimelineReply,
    t: Timestamp,
    p: &FormatProfile,
    devices: &DeviceNames,
    stopped: Option<Timestamp>,
) -> String {
    timeline::cursor_text(reply, Some(t), p, devices, stopped)
}

/// The hover text of the lanes at lane `lane` and time `t`: a part not shown says why; else the run under the
/// pointer, field by field, or the time no run covers; and what a click does there.
fn hover_text(
    reply: &TimelineReply,
    (lane, t): (usize, i64),
    uncovered: &Uncovered,
    (p, devices, stopped): (&FormatProfile, &DeviceNames, Option<Timestamp>),
    range: (Timestamp, Timestamp),
) -> String {
    if let Some(text) = uncovered.text_at(t, p) {
        return text;
    }
    let at = Timestamp::from_micros(t);
    let dated = dated(p, range);
    let mut lines = match timeline::run_at(reply, at) {
        Some(r) => timeline::run_lines(r, p, dated, devices),
        None => vec![match timeline::gap_at(reply, at) {
            Some(g) => timeline::uncovered_text(reply, p, g, dated, stopped),
            None => format!("{}: not recorded", p.time(at)),
        }],
    };
    match session_at(reply, at).filter(|_| lane == 0) {
        Some(s) => lines.push(format!(
            "Click to zoom to this session: {}",
            timeline::span_text(p, s.start, s.end, dated)
        )),
        None => lines.push(format!(
            "Click to hold this second for \u{201c}{}\u{201d}",
            super::WHAT_LIMITED
        )),
    }
    lines.join("\n")
}

/// The lanes of the answer `reply` built and kept by the page, built again only when the answer, the theme or the
/// model's device names changed (BC-2976: the key names every input of the lanes).
///
/// The page keeps them itself, not in a `kept::Kept`, so debug builds check the key as `Kept::get` does: kept lanes
/// are built again at each use and compared, and a key that misses an input of [`build`] fails at once.
fn kept(app: &mut App, visuals: &egui::Visuals) -> Option<Arc<Built>> {
    let names = app.model.device_names_key();
    let h = &app.history;
    let (_, reply) = h.timeline_runs()?;
    let key = fingerprint(reply, visuals.dark_mode, names);
    if let Some((k, built)) = &h.context.built
        && *k == key
    {
        #[cfg(debug_assertions)]
        assert!(
            **built == build(reply, &app.model.device_names(), visuals),
            "BC-2976: the kept lanes differ from fresh ones, so their key misses an input"
        );
        return Some(Arc::clone(built));
    }
    let devices = app.model.device_names();
    let built = Arc::new(build(reply, &devices, visuals));
    let view = &mut app.history.context;
    view.built = Some((key, Arc::clone(&built)));
    view.builds = view.builds.saturating_add(1);
    Some(built)
}

/// Draws the item's body under its header (inside its fault boundary): without an answer a line in its place
/// ("Loading", or why the lanes are not available); collapsed, the cursor row; else the lanes in the page's time
/// column with their legend beside them (in the legend column, as the charts' tables) or under them, and the notes.
/// Returns what the pointer did.
pub(super) fn body(ui: &mut egui::Ui, app: &mut App, collapsed: bool, page: &PageView) -> Output {
    let mut out = Output::default();
    let visuals = ui.visuals().clone();
    let built = kept(app, &visuals);
    // The legend stands beside the lanes in the legend column above 1 500 points, as the charts' tables do.
    let gap = ui.spacing().item_spacing.x;
    let kept_width = super::legend::kept_width(ui.ctx(), super::TABLE_WIDTH);
    let wide = super::table_beside(ui.available_width(), gap, kept_width);
    let room = if wide {
        (ui.available_width() - kept_width - gap).max(0.0)
    } else {
        ui.available_width()
    };
    let points = page.column.plot_x(egui::Rangef::new(0.0, room)).span();
    let shown = built
        .as_ref()
        .filter(|_| !collapsed)
        .map(|b| columns_kept(app, b, column_width(page.range, points)));
    let p = app.profile.clone();
    let devices = app.model.device_names();
    let stopped = app.model.recording_stopped();
    let h = &app.history;
    let (Some(built), Some((covered, reply))) = (built, h.timeline_runs()) else {
        let text = match h.timeline_error() {
            Some(e) => format!("Not available: {}", e.cause_text()),
            None if app.model.is_connected() => "Loading".to_owned(),
            None => crate::ui::app::not_connected_text(&app.model.connection, "Measurements")
                .unwrap_or_else(|| "Waiting for the Perfy service".to_owned()),
        };
        widgets::named_value(ui, &node("state"), &text, false);
        return out;
    };
    let (from, to) = page.range;
    if collapsed {
        let text = match page.cursor {
            Some(t) => format!("At {}", second_text(reply, t, &p, &devices, stopped)),
            None => reply.runs.last().map_or_else(
                || "No labelled second in the range".to_owned(),
                |r| {
                    let last = Timestamp::from_micros(r.to.micros().saturating_sub(1_000_000));
                    format!("Last {}", second_text(reply, last, &p, &devices, stopped))
                },
            ),
        };
        widgets::named_value(ui, &node("cursor row"), &text, false);
        return out;
    }
    let uncovered = Uncovered::of(page.range, &page.asked, covered, page.follow);
    let value = match page.cursor {
        Some(t) => second_text(reply, t, &p, &devices, stopped),
        None => "No cursor: point at the lanes or a chart".to_owned(),
    };
    let other = Fill::Solid(visuals.weak_text_color().gamma_multiply(0.7));
    let (rows, total) = shares(reply, &built, page.range, other);
    let beyond = uncovered.beyond.is_some();
    let shown = shown.unwrap_or_default();
    let mut draw = |ui: &mut egui::Ui| {
        let outer = ui.available_rect_before_wrap().x_range();
        let plot_x = page.column.plot_x(outer);
        let view = lanes::View {
            from: from.micros(),
            to: to.micros().max(from.micros().saturating_add(1)),
            cursor: page.cursor.map(Timestamp::micros),
            // Item 298: the charts' marks and labels, which `show_at` centres as egui_plot centres the charts'.
            ticks: super::axis::chart_ticks(&p, (from, to), plot_x.span()),
        };
        let drawn = lanes::show_at(ui, (NODE, &value), &shown, &view, plot_x);
        let rect = drawn.response.rect;
        paint_uncovered(
            ui,
            rect,
            (view.from, view.to),
            &uncovered,
            built.lanes.len(),
        );
        // A pointer at rest under a placed cursor is no pointer (SD10, BC-2968).
        if let Some((lane, t)) = drawn.hovered.filter(|_| !page.held) {
            out.hover = Some(Timestamp::from_micros(t));
            let text = hover_text(
                reply,
                (lane, t),
                &uncovered,
                (&p, &devices, stopped),
                page.range,
            );
            drawn.response.clone().on_hover_text_at_pointer(text);
        }
        if let Some(t) = drawn.clicked_at {
            let at = Timestamp::from_micros(t);
            let lane = drawn.hovered.map(|(lane, _)| lane);
            let zoom = session_at(reply, at)
                .filter(|_| lane == Some(0) && !uncovered.hides(t))
                .and_then(|s| session_zoom(s, page.now));
            match zoom {
                Some((from, to)) => out.view = Some(ViewChange::Select { from, to }),
                None => out.hold = Some(Hold::at(t, &uncovered)),
            }
        } else if drawn.response.clicked() {
            // Enter or Space on the focused lanes, or an AccessKit click: hold the cursor's second.
            out.hold = page.cursor.map(|t| Hold::at(t.micros(), &uncovered));
        }
    };
    if wide {
        ui.horizontal_top(|ui| {
            let w = (ui.available_width() - kept_width - gap).max(0.0);
            ui.allocate_ui_with_layout(
                egui::vec2(w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                &mut draw,
            );
            let taken = ui
                .vertical(|ui| legend(ui, (&rows, total, beyond), &built, &p))
                .response
                .rect
                .width();
            super::legend::keep_width(ui.ctx(), kept_width, taken);
        });
    } else {
        draw(ui);
        legend(ui, (&rows, total, beyond), &built, &p);
    }
    if uncovered.beyond.is_some() {
        widgets::named_value(ui, &node("note"), BEYOND_NOTE, false);
    }
    if reply.runs_left_out > 0 {
        widgets::named_value(
            ui,
            &node("left out"),
            &format!(
                "The service left out {} of the range: {} not drawn or counted.",
                crate::ui::glossary::counted(reply.runs_left_out, "run", "runs"),
                if reply.runs_left_out == 1 {
                    "it is"
                } else {
                    "they are"
                }
            ),
            false,
        );
    }
    out
}

/// The size of a swatch of the legend, in points.
const SWATCH: egui::Vec2 = egui::vec2(16.0, 11.0);

/// A swatch of `fill`, named "Legend: <name>" for AccessKit.
fn swatch(ui: &mut egui::Ui, fill: Fill, name: &str) {
    let (rect, response) = ui.allocate_exact_size(SWATCH, egui::Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Unknown, true, format!("Legend: {name}")));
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
}

/// The legend of the Limited by lane (SD8): what the shares count (over the range shown, or its last 31 days when it is
/// longer, `beyond`), then one row per share, its swatch in the lane's colour, its name and its whole percentage
/// (cells of one width, BC-600), and the idle seconds' swatch, which the shares leave out. Without a counted second,
/// one line says so. Its height is the same whatever the shares (BC-766): the first line is one line, cut with an
/// ellipsis on a narrow page (the whole text in its node and hover text), and a row is kept for each of the
/// [`MAX_SHARES`] shares the range does not have, so that a limiter entering or leaving the range moves nothing below
/// the item.
fn legend(
    ui: &mut egui::Ui,
    (rows, total, beyond): (&[ShareRow], f64, bool),
    built: &Built,
    p: &FormatProfile,
) {
    let over = if beyond {
        "the last 31 days of the range"
    } else {
        "the range shown"
    };
    let head = if total > 0.0 {
        format!(
            "Limited by, over {} of activity in {over}:",
            p.duration(total.round())
        )
    } else {
        // Item 458 (d): "unconstrained" is the classifier's word (LE-22).
        format!("Limited by: no second with work in {over}")
    };
    widgets::named_value_truncated(ui, &node("shares"), &head, false);
    let cell = widgets::live::texts_width(ui, [with_unit("100", "%").as_str()]);
    egui::Grid::new("history-lanes-legend")
        .num_columns(3)
        .spacing([8.0, 2.0])
        .show(ui, |ui| {
            for row in rows {
                swatch(ui, row.fill, &row.name);
                ui.label(&row.name);
                let value = with_unit(&p.number(f64::from(row.percent), 0), "%");
                widgets::live::cell(ui, cell, |ui| {
                    widgets::named_value(ui, &share_node(&row.name), &value, false)
                });
                ui.end_row();
            }
            // Item 458 (a): the state's name everywhere else (DEC-128).
            swatch(ui, built.idle, "Not limited (idle)");
            ui.label(RichText::new("Not limited (idle), not counted").weak());
            widgets::empty_cell(ui);
            ui.end_row();
            // The rows of the shares the range does not have, empty: as high as a share's (a swatch and a cell of one
            // line), without a node.
            for _ in rows.len()..MAX_SHARES {
                ui.allocate_space(SWATCH);
                widgets::empty_cell(ui);
                widgets::live::cell(ui, cell, |_| ());
                ui.end_row();
            }
        });
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
