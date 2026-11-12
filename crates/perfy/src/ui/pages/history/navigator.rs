//! The History navigator (UIR-27): a strip 36 points high under the range bar that shows the whole machine's Load
//! over the retained span, from one query of [`NAV_PX`] columns, with its gaps shaded: on several processors (#186,
//! DEC-190) each column is the mean of the processors' Load weighted by their logical processors, a processor without
//! a value in the column left out; one processor draws its Load as before. The page range is a brush on
//! it: dragging the brush pans the range, dragging one of its edges resizes it, dragging outside it selects a new
//! range, and a click outside it centres the range there. The range chosen applies on release, as a selection on a
//! chart does (`ViewChange::Select`).
//!
//! The retained span is not known in advance: like "All", the navigator first looks one year back at
//! [`FIT_PX`] columns and narrows to the first column with data, then queries from there to the clock at
//! [`NAV_PX`] columns. It queries again every [`REFRESH_S`] seconds.
//!
//! Under the strip, a lane [`LANE_HEIGHT`] points high shows the gaps of the navigator's series by cause (UIR-28):
//! the package's Load is sampled whenever the collector runs, so its gaps are the collector's own (sleep, service
//! stopped, crash), shown once for the whole page. The named value "Measurements navigator: gaps" counts the page's gaps
//! per cause over the page range, from the charts' answers as each chart's line counts its own (PA-10).

use super::query::FIT_PX;
use super::{HistoryData, HistoryState, ViewChange, gaps, legend};
use crate::ui::app::App;
use crate::ui::cpu_view::{CpuEntity, Topology, parse_entity, weighted_mean};
use crate::ui::model::Domain;
use crate::ui::source::{Command, SourceError};
use crate::ui::widgets;
use eframe::egui;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{SeriesData, SeriesQuery};
use std::collections::BTreeMap;

/// The columns of the navigator's query.
pub const NAV_PX: u16 = 400;

/// The navigator's height, in points.
pub const HEIGHT: f32 = 36.0;

/// The height of the gap lane under the navigator, in points (UIR-28).
pub const LANE_HEIGHT: f32 = 10.0;

/// Seconds between two queries of the navigator.
pub const REFRESH_S: i64 = 300;

/// How far back the navigator first looks, in seconds.
const LOOK_BACK_S: i64 = 366 * 86_400;

/// The most fitting passes before the navigator shows what it found.
const MAX_FITS: u8 = 6;

/// Points within which a press grips an edge of the brush.
const GRIP: f32 = 5.0;

/// The shortest range the brush makes, in microseconds.
const MIN_SPAN_US: i64 = 10_000_000;

/// One query of the navigator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NavRound {
    from: Timestamp,
    to: Timestamp,
    px: u16,
    /// A fitting pass: the answer only tells where the data starts.
    fitting: bool,
}

/// The navigator's queries and latest answer.
#[derive(Debug, Clone, Default)]
pub(super) struct Navigator {
    /// The query awaiting its answer.
    pending: Option<(u64, NavRound)>,
    /// The next query to send.
    next: Option<NavRound>,
    /// Fitting passes made since the last answer shown.
    fits: u8,
    /// The latest answer shown.
    answer: Option<Result<HistoryData, SourceError>>,
    /// When the next refresh is due.
    due: Option<Timestamp>,
    /// The logical processors of each processor's Load series, the weight of its Load in the machine's (#186).
    weights: Vec<(SeriesId, usize)>,
}

impl Navigator {
    /// The latest answer shown, if any.
    pub(super) fn answer(&self) -> Option<&Result<HistoryData, SourceError>> {
        self.answer.as_ref()
    }

    /// Takes the answer of a navigator query; `false` if the request is not the navigator's.
    pub(super) fn accept(
        &mut self,
        request: u64,
        result: &Result<SeriesData, SourceError>,
    ) -> bool {
        let Some((_, round)) = self.pending.filter(|(id, _)| *id == request) else {
            return false;
        };
        self.pending = None;
        let data = result.clone().map(|d| HistoryData {
            request,
            from: round.from,
            to: round.to,
            px: round.px,
            tier: d.tier,
            envelopes: d.series.into_iter().map(|e| (e.id, e)).collect(),
        });
        match data {
            Ok(data) if round.fitting && self.fits < MAX_FITS => {
                self.fits += 1;
                self.next = Some(narrowed(&data, round));
            }
            other => {
                self.fits = 0;
                self.answer = Some(other);
            }
        }
        true
    }
}

/// The next query after a fitting pass: from the first column with data to the pass's end, fitting again while
/// that span covers less than a quarter of the columns; the whole pass when it found no data.
fn narrowed(data: &HistoryData, round: NavRound) -> NavRound {
    let first = data
        .envelopes
        .values()
        .filter_map(|e| e.columns.first())
        .map(|c| c.index)
        .min();
    let Some(lo) = first else {
        return on_grid(round.from, round.to);
    };
    let span = i128::from(round.to.micros_since(round.from));
    let from = i128::from(round.from.micros()) + i128::from(lo) * span / i128::from(round.px);
    let from = Timestamp::from_micros(i64::try_from(from).unwrap_or(round.from.micros()));
    let fitting = lo > 0 && i128::from(round.px - lo) < i128::from(round.px) / 4;
    if fitting {
        NavRound {
            from,
            to: round.to,
            px: FIT_PX,
            fitting,
        }
    } else {
        on_grid(from, round.to)
    }
}

/// The column widths of the navigator, in seconds: whole multiples of the store's tiers where the store reads them
/// (raw 1 s samples up to 50 s columns, 1-minute rollups up to 3 000 s, 1-hour rollups beyond), so that a column
/// never falls between two buckets and stays empty.
const COLUMN_STEPS_S: [i64; 22] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1_800, 3_600, 7_200, 10_800, 21_600, 43_200,
    86_400, 172_800, 604_800, 1_209_600, 2_592_000,
];

/// Item 238 (BC-1801): the navigator's query of `[from, to)` on a fixed grid: columns of the first of
/// [`COLUMN_STEPS_S`] that covers the span in [`NAV_PX`] columns, counted from the epoch, from the column holding
/// `from` to the one holding `to`. Before, every refresh asked `[from, now)` in exactly [`NAV_PX`] columns, so each
/// refresh changed the width and the boundaries of every column and a past peak moved and changed height.
fn on_grid(from: Timestamp, to: Timestamp) -> NavRound {
    let span = to.micros_since(from).max(1);
    let px_max = i64::from(NAV_PX);
    let step_s = COLUMN_STEPS_S
        .iter()
        .copied()
        .find(|s| s.saturating_mul(1_000_000).saturating_mul(px_max) >= span)
        .unwrap_or(2_592_000);
    let w = step_s.saturating_mul(1_000_000);
    let start = from.micros().div_euclid(w).saturating_mul(w);
    let end = to
        .micros()
        .saturating_add(w.saturating_sub(1))
        .div_euclid(w)
        .saturating_mul(w)
        .max(start.saturating_add(w));
    let px = end
        .saturating_sub(start)
        .div_euclid(w)
        .clamp(1, i64::from(perfy_wire::ui::MAX_QUERY_PX));
    NavRound {
        from: Timestamp::from_micros(start),
        to: Timestamp::from_micros(start.saturating_add(px.saturating_mul(w))),
        px: u16::try_from(px).unwrap_or(NAV_PX),
        fitting: false,
    }
}

/// The navigator's series (#186): every processor package's Load series (the first of each package), in package
/// order, with the package's logical processors in the catalogue's topology.
pub(super) fn series(app: &App) -> Vec<(SeriesId, usize)> {
    let mut loads: BTreeMap<u16, SeriesId> = BTreeMap::new();
    for s in app.model.series_of(super::cpu::LOAD) {
        if let Some(CpuEntity::Package { package }) = parse_entity(s.desc.key.entity.as_str()) {
            loads.entry(package).or_insert(s.id);
        }
    }
    let topology = Topology::from_keys(
        app.model
            .series
            .values()
            .filter(|s| s.domain == Domain::Cpu)
            .map(|s| s.desc.key.entity.as_str()),
    );
    loads
        .into_iter()
        .map(|(p, id)| (id, topology.logical().filter(|l| l.package == p).count()))
        .collect()
}

/// The Load the strip draws in each column of `data` (#186): the column maximum of each processor's Load, as one
/// processor's was drawn, combined over the processors weighted by their logical processors
/// (`cpu_view::weighted_mean`); a processor without the column is left out, and one processor's value is drawn as
/// it is. In column order.
fn column_loads(data: &HistoryData, weights: &[(SeriesId, usize)]) -> Vec<(u16, f64)> {
    let mut by_column: BTreeMap<u16, Vec<(f64, usize)>> = BTreeMap::new();
    for env in data.envelopes.values() {
        let weight = weights
            .iter()
            .find(|(id, _)| *id == env.id)
            .map_or(0, |(_, w)| *w);
        for c in &env.columns {
            by_column
                .entry(c.index)
                .or_default()
                .push((f64::from(c.max), weight));
        }
    }
    by_column
        .into_iter()
        .filter_map(|(c, values)| {
            let load = match values.as_slice() {
                [(v, _)] => Some(*v),
                _ => weighted_mean(&values),
            };
            load.map(|l| (c, l))
        })
        .collect()
}

/// Sends the navigator's next query when one is due: the first look back, a further fitting pass, or a refresh.
pub(super) fn request(app: &mut App) {
    if !app.model.is_connected() || app.history.nav.pending.is_some() {
        return;
    }
    let series = series(app);
    if series.is_empty() {
        return;
    }
    let ids: Vec<SeriesId> = series.iter().map(|(id, _)| *id).collect();
    let now = app.range_end();
    let nav = &mut app.history.nav;
    let round = match nav.next.take() {
        Some(round) => round,
        None if nav.answer.is_none() => NavRound {
            from: now
                .checked_add_micros(-LOOK_BACK_S * 1_000_000)
                .unwrap_or(super::range::OLDEST)
                .max(super::range::OLDEST),
            to: now,
            px: FIT_PX,
            fitting: true,
        },
        None if nav.due.is_some_and(|due| now >= due) => match &nav.answer {
            Some(Ok(data)) => on_grid(data.from, now),
            // After an error, start again.
            _ => {
                nav.answer = None;
                return;
            }
        },
        None => return,
    };
    if !round.fitting {
        nav.due = now.checked_add_micros(REFRESH_S * 1_000_000);
    }
    let request = app.request_id();
    app.history.nav.pending = Some((request, round));
    app.history.nav.weights = series;
    app.send(Command::Query {
        request,
        query: SeriesQuery {
            ids,
            from: round.from,
            to: round.to,
            px: round.px,
        },
    });
}

/// What a drag on the navigator holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Grip {
    /// The brush's start.
    Left,
    /// The brush's end.
    Right,
    /// The whole brush.
    Pan,
    /// A new range, from the press to the pointer.
    New,
}

/// The range a drag makes of `(from, to)` with `grip`, from time `origin` (the press) to time `at` (the pointer),
/// within `(lo, hi)`: a pan keeps the length; an edge stops [`MIN_SPAN_US`] before the other.
pub(super) fn dragged(
    grip: Grip,
    (from, to): (Timestamp, Timestamp),
    origin: Timestamp,
    at: Timestamp,
    (lo, hi): (Timestamp, Timestamp),
) -> (Timestamp, Timestamp) {
    let at = at.clamp(lo, hi);
    let us = Timestamp::from_micros;
    match grip {
        Grip::Left => (at.min(us(to.micros() - MIN_SPAN_US)).max(lo), to),
        Grip::Right => (from, at.max(us(from.micros() + MIN_SPAN_US)).min(hi)),
        Grip::Pan => {
            let len = to.micros_since(from);
            let start = from.micros() + at.micros_since(origin);
            let start = start.min(hi.micros() - len).max(lo.micros());
            (us(start), us(start + len))
        }
        Grip::New => {
            let origin = origin.clamp(lo, hi);
            let (a, b) = (origin.min(at), origin.max(at));
            if b.micros_since(a) >= MIN_SPAN_US {
                (a, b)
            } else {
                (from, to)
            }
        }
    }
}

/// The grip of a press at screen x `x` on a brush drawn from `x0` to `x1`.
pub(super) fn grip_at(x: f32, x0: f32, x1: f32) -> Grip {
    if (x - x0).abs() <= GRIP {
        Grip::Left
    } else if (x - x1).abs() <= GRIP {
        Grip::Right
    } else if x0 < x && x < x1 {
        Grip::Pan
    } else {
        Grip::New
    }
}

/// A drag in progress: the grip, the time pressed and the range when it started.
#[derive(Debug, Clone, Copy)]
struct Drag {
    grip: Grip,
    origin: Timestamp,
    range: (Timestamp, Timestamp),
}

/// Draws the navigator for the page range `range` at `now`, with the line counting the page's gaps `page_gaps`
/// (`gaps::page_lacking`), and returns the range a released drag or a click chose.
pub(super) fn show(
    ui: &mut egui::Ui,
    state: &HistoryState,
    range: (Timestamp, Timestamp),
    now: Timestamp,
    profile: &crate::ui::format::FormatProfile,
    page_gaps: &[gaps::Interval],
) -> Option<ViewChange> {
    let Some(Ok(data)) = state.nav.answer() else {
        return None;
    };
    // The retained span, and room for a quarter of the range before it when the range starts earlier, so that its
    // start can still be dragged earlier.
    let room = range
        .0
        .checked_add_micros(-range.1.micros_since(range.0) / 4)
        .unwrap_or(range.0);
    let lo = data.from.min(room).max(super::range::OLDEST);
    let hi = now.max(range.1);
    let span = hi.micros_since(lo).max(1) as f32;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), HEIGHT),
        egui::Sense::click_and_drag(),
    );
    let x_of = |t: Timestamp| rect.left() + rect.width() * t.micros_since(lo) as f32 / span;
    let t_of = |x: f32| {
        let share = f64::from(((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
        Timestamp::from_micros(lo.micros() + (share * f64::from(span)) as i64)
    };
    let key = response.id.with("drag");
    let mut chosen = None;
    let mut brush = range;
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
    {
        let drag = Drag {
            grip: grip_at(p.x, x_of(range.0), x_of(range.1)),
            origin: t_of(p.x),
            range,
        };
        ui.data_mut(|d| d.insert_temp(key, drag));
    }
    let drag: Option<Drag> = ui.data(|d| d.get_temp(key));
    if let (Some(drag), Some(p)) = (drag, ui.input(|i| i.pointer.latest_pos())) {
        brush = dragged(drag.grip, drag.range, drag.origin, t_of(p.x), (lo, hi));
        if response.drag_stopped() {
            ui.data_mut(|d| d.remove::<Drag>(key));
            if brush != range {
                chosen = Some(ViewChange::Select {
                    from: brush.0,
                    to: brush.1,
                });
            }
        }
    } else if response.clicked()
        && let Some(p) = response.interact_pointer_pos()
        && grip_at(p.x, x_of(range.0), x_of(range.1)) == Grip::New
    {
        // A click outside the brush centres the range there.
        let half = range.1.micros_since(range.0) / 2;
        let centre = t_of(p.x);
        let origin = Timestamp::from_micros(range.0.micros() + half);
        let (from, to) = dragged(Grip::Pan, range, origin, centre, (lo, hi));
        chosen = Some(ViewChange::Select { from, to });
        brush = (from, to);
    }
    paint(ui, rect, (data, &state.nav.weights), x_of, brush);
    // The strip's start and end, at its top corners.
    let painter = ui.painter().with_clip_rect(rect);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text = ui.visuals().text_color();
    for (pos, align, t) in [
        (
            rect.left_top() + egui::vec2(4.0, 1.0),
            egui::Align2::LEFT_TOP,
            lo,
        ),
        (
            rect.right_top() + egui::vec2(-4.0, 1.0),
            egui::Align2::RIGHT_TOP,
            hi,
        ),
    ] {
        painter.text(pos, align, profile.date_time(t), font.clone(), text);
    }
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Measurements navigator");
        info.current_text_value = Some(format!(
            "{} to {}, range {} to {}",
            profile.date_time(lo),
            profile.date_time(hi),
            profile.date_time(brush.0),
            profile.date_time(brush.1)
        ));
        info
    });
    // UIR-28: the gap lane, the collector's own gaps once for the whole page, and their count per cause.
    let (lane, _) =
        ui.allocate_exact_size(egui::vec2(rect.width(), LANE_HEIGHT), egui::Sense::hover());
    ui.painter()
        .rect_filled(lane, 0.0, ui.visuals().faint_bg_color);
    gaps::paint_all(ui, lane, &lacking(data), x_of);
    // PA-10: the line counts the page's gaps over the page range, as each chart's line does (the lane shows the
    // navigator's own over the retained span).
    if let Some(text) = legend::gap_summary(page_gaps, range.0, range.1, profile) {
        widgets::named_value(ui, "Measurements navigator: gaps", &text, false);
    }
    chosen
}

/// The intervals of the navigator's answer without data: the gaps of its series by cause, and the span before its
/// first sample; an interval that several processors' series share is listed once (#186).
fn lacking(data: &HistoryData) -> Vec<gaps::Interval> {
    let mut out: Vec<gaps::Interval> = Vec::new();
    for i in data.envelopes.values().flat_map(|e| gaps::lacking(e, data)) {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

/// Paints the strip: the machine's Load per column from the bottom ([`column_loads`]), the gaps by cause, and the
/// brush.
fn paint(
    ui: &egui::Ui,
    rect: egui::Rect,
    (data, weights): (&HistoryData, &[(SeriesId, usize)]),
    x_of: impl Fn(Timestamp) -> f32,
    brush: (Timestamp, Timestamp),
) {
    let painter = ui.painter().with_clip_rect(rect);
    let visuals = ui.visuals();
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let span = i128::from(data.to.micros_since(data.from));
    let column_time = |c: i128| {
        let us = i128::from(data.from.micros()) + c * span / i128::from(data.px.max(1));
        Timestamp::from_micros(i64::try_from(us).unwrap_or(i64::MAX))
    };
    let colour = visuals.text_color().gamma_multiply(0.5);
    for (index, load) in column_loads(data, weights) {
        let (a, b) = (
            x_of(column_time(i128::from(index))),
            x_of(column_time(i128::from(index) + 1)),
        );
        let top = rect.bottom() - rect.height() * (load as f32).clamp(0.0, 1.0);
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(a, top),
                egui::pos2(b.max(a + 1.0), rect.bottom()),
            ),
            0.0,
            colour,
        );
    }
    // UIR-28: the series' gaps by cause, as on the charts.
    gaps::paint_all(ui, rect, &lacking(data), &x_of);
    let (a, b) = (x_of(brush.0), x_of(brush.1));
    let brush_rect = egui::Rect::from_x_y_ranges(a..=b.max(a + 2.0), rect.y_range());
    painter.rect_filled(
        brush_rect,
        0.0,
        visuals.selection.bg_fill.gamma_multiply(0.2),
    );
    painter.rect_stroke(
        brush_rect,
        0.0,
        visuals.selection.stroke,
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: i64) -> Timestamp {
        Timestamp::from_micros((1_790_000_000 + s) * 1_000_000)
    }

    /// UIR-27: dragging the brush pans it, an edge resizes it, and outside it a new range is drawn, within the
    /// navigator's span.
    #[test]
    fn dragging_the_brush_pans_resizes_or_draws_a_range() {
        let bounds = (t(0), t(1000));
        let range = (t(600), t(800));
        assert_eq!(
            dragged(Grip::Pan, range, t(700), t(650), bounds),
            (t(550), t(750))
        );
        assert_eq!(
            dragged(Grip::Pan, range, t(700), t(990), bounds),
            (t(800), t(1000))
        );
        assert_eq!(
            dragged(Grip::Left, range, t(600), t(500), bounds),
            (t(500), t(800))
        );
        assert_eq!(
            dragged(Grip::Left, range, t(600), t(900), bounds),
            (t(790), t(800))
        );
        assert_eq!(
            dragged(Grip::Right, range, t(800), t(2000), bounds),
            (t(600), t(1000))
        );
        assert_eq!(
            dragged(Grip::New, range, t(100), t(50), bounds),
            (t(50), t(100))
        );
        assert_eq!(
            dragged(Grip::New, range, t(100), t(105), bounds),
            range,
            "too short"
        );
    }

    #[test]
    fn a_press_grips_an_edge_the_brush_or_the_outside() {
        assert_eq!(grip_at(101.0, 100.0, 200.0), Grip::Left);
        assert_eq!(grip_at(196.0, 100.0, 200.0), Grip::Right);
        assert_eq!(grip_at(150.0, 100.0, 200.0), Grip::Pan);
        assert_eq!(grip_at(50.0, 100.0, 200.0), Grip::New);
    }

    /// A fitting pass narrows to the first column with data and fits again while that is under a quarter of the
    /// columns; a pass without data ends the fitting.
    #[test]
    fn a_fitting_pass_narrows_to_the_first_data() {
        use perfy_wire::ui::{Column, SeriesEnvelope, Tier};
        let round = NavRound {
            from: t(0),
            to: t(8192),
            px: 8192,
            fitting: true,
        };
        let data = |first: Option<u16>| HistoryData {
            request: 1,
            from: round.from,
            to: round.to,
            px: round.px,
            tier: Tier::Raw,
            envelopes: [(
                SeriesId(1),
                SeriesEnvelope {
                    id: SeriesId(1),
                    columns: first
                        .map(|index| Column {
                            index,
                            first: 0.5,
                            min: 0.5,
                            max: 0.5,
                            last: 0.5,
                        })
                        .into_iter()
                        .collect(),
                    gaps: Vec::new(),
                },
            )]
            .into_iter()
            .collect(),
        };
        let late = narrowed(&data(Some(8000)), round);
        assert_eq!((late.from, late.to, late.fitting), (t(8000), t(8192), true));
        let early = narrowed(&data(Some(100)), round);
        assert_eq!(early, on_grid(t(100), t(8192)));
        let none = narrowed(&data(None), round);
        assert_eq!(none, on_grid(t(0), t(8192)));
    }

    /// Item 238 (BC-1801): the navigator's columns are a whole step of the store's tiers, counted from the epoch,
    /// at most [`NAV_PX`] + 1 of them over the span; a later refresh of the same start keeps every column's bounds
    /// while the step stays (8 092 s in 270 columns of 30 s; refreshed at 8 250 s, the same columns and two more).
    #[test]
    fn the_navigator_columns_stay_on_one_grid() {
        let first = on_grid(t(100), t(8192));
        assert_eq!(
            (first.from, first.to, first.px, first.fitting),
            (t(100), t(8200), 270, false)
        );
        let later = on_grid(first.from, t(8250));
        assert_eq!((later.from, later.to, later.px), (t(100), t(8260), 272));
        perfy_testkit::check("navigator-grid", 2000, |rng, _| {
            let from = rng.below(1 << 45) as i64;
            let to = from + 1 + rng.below(366 * 86_400 * 1_000_000) as i64;
            let r = on_grid(Timestamp::from_micros(from), Timestamp::from_micros(to));
            let w = r.to.micros_since(r.from) / i64::from(r.px);
            let whole = r.to.micros_since(r.from) % i64::from(r.px) == 0;
            let step = COLUMN_STEPS_S.iter().any(|s| s * 1_000_000 == w);
            let covers = r.from.micros() <= from && r.to.micros() >= to;
            let on_epoch = r.from.micros() % w == 0;
            if !(whole && step && covers && on_epoch && r.px <= NAV_PX + 1) {
                return Err(format!("{from}..{to}: {r:?}"));
            }
            Ok(())
        });
    }

    /// #186 (BC-2927, DEC-190): the strip draws the whole machine's Load: each column the processors' Load weighted
    /// by their logical processors (8 at 100 % and 24 at 0 % read 25 %), a processor without the column left out,
    /// and one processor's Load as it is. Failed before the fix: the first processor's 100 %.
    #[test]
    fn the_strip_draws_the_machines_load_weighted_by_logical_processors() {
        use perfy_wire::ui::{Column, SeriesEnvelope, Tier};
        let envelope = |id: u32, columns: &[(u16, f32)]| {
            (
                SeriesId(id),
                SeriesEnvelope {
                    id: SeriesId(id),
                    columns: columns
                        .iter()
                        .map(|&(index, v)| Column {
                            index,
                            first: v,
                            min: v,
                            max: v,
                            last: v,
                        })
                        .collect(),
                    gaps: Vec::new(),
                },
            )
        };
        let data = |envelopes: Vec<(SeriesId, SeriesEnvelope)>| HistoryData {
            request: 1,
            from: t(0),
            to: t(400),
            px: NAV_PX,
            tier: Tier::Raw,
            envelopes: envelopes.into_iter().collect(),
        };
        let two = data(vec![
            envelope(1, &[(0, 1.0), (1, 1.0), (2, 0.5)]),
            envelope(2, &[(0, 0.0), (1, 0.25)]),
        ]);
        let weights = [(SeriesId(1), 8), (SeriesId(2), 24)];
        assert_eq!(
            column_loads(&two, &weights),
            [(0, 0.25), (1, 0.4375), (2, 0.5)]
        );
        let one = data(vec![envelope(1, &[(0, 0.3)])]);
        assert_eq!(
            column_loads(&one, &[(SeriesId(1), 8)]),
            [(0, f64::from(0.3f32))]
        );
    }
}
