//! One History chart: the series' line segments between gaps, their min-max bands and the shaded gaps. The legend
//! table under the chart (`legend::table`, UIR-14) names the series; the plot has no legend of its own (UIR-03).
//!
//! A series' line and band are drawn in the colour of its legend row: both come from [`series_style`], so a swatch
//! always matches its line. The plot's former in-plot legend merged the line and the band of one series, which
//! shared one name, into one entry and dropped its colour (UIF-04, BC-165).

use super::axis::{
    SharedAxis, dual_spacer, from_zero, right_formatter, shared_axis, temperature_bounds,
    time_spacer, value_spacer, x_formatter, x_of, y_formatter,
};
use super::defaults;
use super::legend::{self, LegendRow, in_sentence};
use super::{HistoryData, ViewChange};
use crate::ui::format::{DisplayScale, FormatProfile, display_scale};
use crate::ui::model::{Live, SeriesInfo};
use crate::ui::palette::{self, Dash};
use crate::ui::widgets;
use eframe::egui;
use egui_plot::{
    AxisHints, FilledArea, HPlacement, Line, Plot, PlotPoint, PlotPoints, PlotTransform, PlotUi,
};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_wire::ui::SeriesEnvelope;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The narrowest a value axis is drawn, in points.
const AXIS_MIN: f32 = 64.0;

/// The widths of the value axes of the charts of the page (BC-601). The widest of the page is kept in egui memory
/// for the next frame and used by every chart, so that all plots start and end at the same x: the left axis, and the
/// right axis of a chart with two scales, whose room the others leave empty. A wider axis than used asks for the
/// frame to be drawn again.
mod edges {
    use eframe::egui;

    #[derive(Debug, Clone, Copy, Default)]
    struct Axes {
        frame: u64,
        current: (f32, f32),
        previous: (f32, f32),
    }

    fn key() -> egui::Id {
        egui::Id::new("history-plot-edges")
    }

    /// The left and right axis widths every chart uses in this frame: the widest of the last frame and of the charts
    /// drawn so far in this one.
    pub(super) fn used(ctx: &egui::Context) -> (f32, f32) {
        let frame = ctx.cumulative_frame_nr();
        let s = ctx.data(|d| d.get_temp::<Axes>(key())).unwrap_or_default();
        if s.frame == frame {
            (s.previous.0.max(s.current.0), s.previous.1.max(s.current.1))
        } else {
            s.current
        }
    }

    /// Records the axes a chart took (a chart that drew with narrower ones than it needed asks for a new pass).
    pub(super) fn note(ctx: &egui::Context, left: f32, right: f32, drawn_with: (f32, f32)) {
        let finite = |v: f32| {
            if v.is_finite() {
                v.max(0.0).ceil()
            } else {
                0.0
            }
        };
        let (left, right) = (finite(left), finite(right));
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|d| {
            let s = d.get_temp_mut_or_default::<Axes>(key());
            if s.frame != frame {
                s.previous = s.current;
                s.current = (0.0, 0.0);
                s.frame = frame;
            }
            s.current = (s.current.0.max(left), s.current.1.max(right));
        });
        if left > drawn_with.0 + 0.5 || right > drawn_with.1 + 0.5 {
            ctx.request_discard(
                "Measurements: a chart has a wider value axis than the others drew with",
            );
        }
    }
}

/// How a series is drawn: its colour, line width and dash. The legend row of the series uses the same colour and
/// dash.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Style {
    pub colour: egui::Color32,
    pub width: f32,
    pub dash: Dash,
}

/// The style of the `n`-th series of an ordinary chart (UIR-29): the theme's categorical colour by position in the
/// chart, repeating after six with another dash, so that no two series of one chart share both.
pub(super) fn series_style(n: usize, visuals: &egui::Visuals) -> Style {
    Style {
        colour: palette::categorical(n, visuals),
        width: 1.5,
        dash: palette::dash(n),
    }
}

/// The style of a limit drawn with its value (UIR-22): a dashed line in the neutral weak-text colour.
pub(super) fn limit_style(visuals: &egui::Visuals) -> Style {
    Style {
        colour: visuals.weak_text_color(),
        width: 1.5,
        dash: Dash::Dashed,
    }
}

/// How an axis reads a stored unit: as most series of the unit, network rates in bits (bit/s, apart from storage
/// rates in MB/s), or saturation scores from 0 to 1 (apart from the ratios read in percent, D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reading {
    Plain,
    Network,
    Score,
}

/// The unit of a series as a chart's axis shows it: the stored unit and how it is read.
pub(super) type UnitKey = (Unit, Reading);

/// The axis unit of a series.
pub(super) fn unit_key(info: &SeriesInfo) -> UnitKey {
    let metric = info.metric();
    let reading = if metric.starts_with("net.") {
        Reading::Network
    } else if crate::ui::format::is_score(metric) {
        Reading::Score
    } else {
        Reading::Plain
    };
    (info.desc.unit, reading)
}

/// The distinct axis units of a chart's series, in chart order: at most two (UIR-D14).
pub(super) fn units(infos: &[&SeriesInfo]) -> Vec<UnitKey> {
    let mut out: Vec<UnitKey> = Vec::new();
    for i in infos {
        let k = unit_key(i);
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

/// The most units a chart takes (UIR-D14 in DEC-112): its first unit on the left axis, its second on the right.
pub const MAX_UNITS: usize = 2;

/// The styles of an ordinary chart's series, in chart order: a limit ([`defaults::LIMITS`]) dashed and neutral, the
/// others by their position among the series that are not limits ([`series_style`]), so that a limit takes no
/// colour from its values. In a chart of reads and writes only (disk throughput, network) each entity (drive,
/// adapter) takes its own colour in chart order, its reads and receives solid and its writes and sends dashed
/// (UIR-29, PA-09: a second drive drawn dotted at one sample a second read as scattered dots). A series of the
/// chart's second unit is dashed (UIR-30).
pub(super) fn styles(infos: &[&SeriesInfo], visuals: &egui::Visuals) -> Vec<Style> {
    let second = units(infos).get(1).copied();
    styles_of_one_unit(infos, visuals)
        .into_iter()
        .zip(infos)
        .map(|(style, info)| {
            if second == Some(unit_key(info)) && style.dash == Dash::Solid {
                Style {
                    dash: Dash::Dashed,
                    ..style
                }
            } else {
                style
            }
        })
        .collect()
}

/// [`styles`] before a second unit dashes its series.
fn styles_of_one_unit(infos: &[&SeriesInfo], visuals: &egui::Visuals) -> Vec<Style> {
    let values: Vec<&&SeriesInfo> = infos
        .iter()
        .filter(|i| !defaults::is_limit(i.metric()))
        .collect();
    let by_role = !values.is_empty() && values.iter().all(|i| palette::role(i.metric()).is_some());
    let mut entities: Vec<&str> = Vec::new();
    let mut n = 0;
    infos
        .iter()
        .map(|info| {
            if defaults::is_limit(info.metric()) {
                return limit_style(visuals);
            }
            if by_role && let Some(role) = palette::role(info.metric()) {
                let entity = info.desc.key.entity.as_str();
                let e = match entities.iter().position(|x| *x == entity) {
                    Some(e) => e,
                    None => {
                        entities.push(entity);
                        entities.len() - 1
                    }
                };
                return Style {
                    colour: palette::categorical(e, visuals),
                    width: 1.5,
                    dash: if role == 0 { Dash::Solid } else { Dash::Dashed },
                };
            }
            n += 1;
            series_style(n - 1, visuals)
        })
        .collect()
}

/// The legend rows of an ordinary chart, in chart order, with the styles its lines are drawn with.
pub(super) fn legend_rows<'a>(
    infos: &[&'a SeriesInfo],
    visuals: &egui::Visuals,
) -> Vec<LegendRow<'a>> {
    infos
        .iter()
        .zip(styles(infos, visuals))
        .map(|(info, style)| LegendRow {
            info,
            colour: style.colour,
            dash: style.dash,
        })
        .collect()
}

/// A min-max band, or one part of it between gaps: x, min and max per column.
pub(super) type Band = (Vec<f64>, Vec<f64>, Vec<f64>);

/// The line segments of a series between its gaps, in plot coordinates.
pub(super) type Segments = Vec<Vec<PlotPoint>>;

/// What one series draws: its line segments between gaps and, when columns aggregate samples, the min-max band in
/// parts between the same gaps (each part one filled area, D2). Both are owned, or borrowed from what a chart keeps
/// per answer so that a frame copies none of them (UIR-38).
#[derive(Debug, Clone)]
pub(super) struct ChartSeries<'a> {
    /// The series drawn, `None` for a band computed across series; its live samples continue the line while the
    /// range follows live data.
    pub id: Option<SeriesId>,
    pub name: String,
    pub style: Style,
    pub segments: Cow<'a, [Vec<PlotPoint>]>,
    /// The band's parts; empty without a band.
    pub bands: Cow<'a, [Band]>,
}

impl ChartSeries<'_> {
    /// The name of the band's parts: never the line's own name, so that no item of the band carries the line's
    /// (BC-165); the parts share it, as the line's segments share the line's.
    pub fn band_name(&self) -> String {
        format!("{} (range in each column)", self.name)
    }
}

/// The plot x of the middle of column `c` of an answer.
pub(super) fn column_x(data: &HistoryData, c: u16) -> f64 {
    let span_us = data.to.micros_since(data.from) as f64;
    x_of(data.from) + (f64::from(c) + 0.5) * span_us / f64::from(data.px.max(1)) / 1e6
}

/// How a series' stored values become plot y: times its display factor, then, for a chart's second unit, mapped
/// linearly from the right axis onto the left one (UIR-30).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Map {
    pub factor: f64,
    /// The right axis's start, in display units.
    pub from: f64,
    /// The left axis's start.
    pub to: f64,
    /// Left units per right unit.
    pub scale: f64,
}

impl Map {
    /// Values times `factor`, unmapped.
    pub fn factor(factor: f64) -> Map {
        Map {
            factor,
            from: 0.0,
            to: 0.0,
            scale: 1.0,
        }
    }

    /// The plot y of stored value `v`, within [`PLOT_LIMIT`] (a NaN stays one: egui_plot breaks the line there).
    pub fn y(self, v: f64) -> f64 {
        let y = (v * self.factor - self.from) * self.scale + self.to;
        if y.is_nan() {
            y
        } else {
            y.clamp(-PLOT_LIMIT, PLOT_LIMIT)
        }
    }
}

/// The largest plot value, either way (BC-764): a reading is any `f32` and a unit's display factor can multiply it
/// past `f64`; egui_plot works in `f32` screen space and draws a dashed or dotted line one shape per dash along its
/// whole length, so a line to 1e300 never ends. Real readings stay far below it (1 PB is 1e15).
pub(super) const PLOT_LIMIT: f64 = 1e30;

/// The axes of a chart with two units (UIR-30): the left one of its first unit, the right one of its second, both
/// in display units, and the second unit's display scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DualAxis {
    pub left: SharedAxis,
    pub right: SharedAxis,
    pub right_scale: DisplayScale,
}

impl DualAxis {
    /// The map of a series of the second unit, whose display factor is `factor`.
    pub fn map(&self, factor: f64) -> Map {
        Map {
            factor,
            from: self.right.start,
            to: self.left.start,
            scale: self.left.step / self.right.step,
        }
    }
}

/// The least and greatest values of `infos` in `data`, times `factor`.
fn value_range(infos: &[&SeriesInfo], data: &HistoryData, factor: f64) -> (f64, f64) {
    infos
        .iter()
        .filter_map(|i| data.envelopes.get(&i.id))
        .flat_map(|e| e.columns.iter())
        .flat_map(|c| [f64::from(c.min), f64::from(c.max)])
        .filter(|v| v.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
            (a.min(v * factor), b.max(v * factor))
        })
}

/// The axes of a chart: its first unit's display scale, and the shared axes when it has a second unit.
pub(super) fn chart_axes(
    infos: &[&SeriesInfo],
    data: &HistoryData,
) -> (DisplayScale, Option<DualAxis>) {
    let all = units(infos);
    let of = |k: UnitKey| -> Vec<&SeriesInfo> {
        infos.iter().copied().filter(|i| unit_key(i) == k).collect()
    };
    let first = all.first().map_or_else(Vec::new, |k| of(*k));
    let scale = chart_scale(&first, data);
    let Some(&second) = all.get(1) else {
        return (scale, None);
    };
    let second = of(second);
    let right_scale = chart_scale(&second, data);
    let (Some(left_unit), Some(right_unit)) = (first.first(), second.first()) else {
        return (scale, None);
    };
    let (lo1, hi1) = value_range(&first, data, scale.factor);
    let (lo2, hi2) = value_range(&second, data, right_scale.factor);
    let dual = DualAxis {
        left: shared_axis(left_unit.desc.unit, scale.factor, lo1, hi1),
        right: shared_axis(right_unit.desc.unit, right_scale.factor, lo2, hi2),
        right_scale,
    };
    (scale, Some(dual))
}

/// The map of each series of a chart with these axes: the first unit's factor, or the second unit's mapping onto the
/// left axis.
pub(super) fn maps(
    infos: &[&SeriesInfo],
    scale: &DisplayScale,
    dual: Option<&DualAxis>,
) -> BTreeMap<SeriesId, Map> {
    let second = units(infos).get(1).copied();
    infos
        .iter()
        .map(|i| {
            let map = match dual {
                Some(d) if second == Some(unit_key(i)) => d.map(d.right_scale.factor),
                _ => Map::factor(scale.factor),
            };
            (i.id, map)
        })
        .collect()
}

/// The line segments of an envelope between its gaps, and, when a column aggregates samples, its min-max band in
/// parts that end and start at the same gaps as the segments (D2, BC-2960: one band over every column was drawn
/// across the time without data, where the line breaks); values through `map` (the display scale, and the second
/// unit's mapping).
pub(super) fn envelope_lines(
    env: &SeriesEnvelope,
    data: &HistoryData,
    map: Map,
) -> (Segments, Vec<Band>) {
    let mut segments: Segments = vec![Vec::new()];
    let mut bands: Vec<Band> = vec![(Vec::new(), Vec::new(), Vec::new())];
    let mut aggregated = false;
    for c in &env.columns {
        let x = column_x(data, c.index);
        let in_gap = env.gaps.iter().any(|g| {
            let (a, b) = (x_of(g.from), x_of(g.to));
            segments
                .last()
                .and_then(|s| s.last())
                .is_some_and(|p| p.x < a)
                && x >= b
        });
        if in_gap {
            segments.push(Vec::new());
            bands.push((Vec::new(), Vec::new(), Vec::new()));
        }
        if let Some(s) = segments.last_mut() {
            s.push(PlotPoint::new(x, map.y(f64::from(c.last))));
        }
        aggregated |= c.min < c.max;
        if let Some(b) = bands.last_mut() {
            b.0.push(x);
            b.1.push(map.y(f64::from(c.min)));
            b.2.push(map.y(f64::from(c.max)));
        }
    }
    segments.retain(|s| !s.is_empty());
    bands.retain(|b| !b.0.is_empty());
    if !aggregated {
        bands.clear();
    }
    (segments, bands)
}

/// The line segments and min-max band parts of every series of an answer, values times `factor`.
pub(super) type AnswerLines = BTreeMap<SeriesId, (Segments, Vec<Band>)>;

/// The lines of every series of `data`, values times `factor`.
pub(super) fn answer_lines(data: &HistoryData, factor: f64) -> AnswerLines {
    mapped_lines(data, &BTreeMap::new(), Map::factor(factor))
}

/// The lines of every series of `data`, each through its map in `maps` (else `default`).
fn mapped_lines(data: &HistoryData, maps: &BTreeMap<SeriesId, Map>, default: Map) -> AnswerLines {
    data.envelopes
        .iter()
        .map(|(id, env)| {
            let map = maps.get(id).copied().unwrap_or(default);
            (*id, envelope_lines(env, data, map))
        })
        .collect()
}

/// The lines of an answer at its display scale, kept per answer (UIR-38).
struct KeptLines {
    request: u64,
    lines: AnswerLines,
}

/// The lines of `data` through `maps`: kept in egui's memory under chart `index` and computed again only for
/// another answer (a new request id), so that a frame borrows them instead of copying every point (UIR-38). The
/// maps follow from the answer and the chart's series, which are the answer's key.
fn kept_lines(
    ctx: &egui::Context,
    index: usize,
    data: &HistoryData,
    maps: &BTreeMap<SeriesId, Map>,
) -> Arc<KeptLines> {
    let id = plot_id(index).with("lines");
    if let Some(kept) = ctx.data(|m| m.get_temp::<Arc<KeptLines>>(id))
        && kept.request == data.request
    {
        return kept;
    }
    let kept = Arc::new(KeptLines {
        request: data.request,
        lines: mapped_lines(data, maps, Map::factor(1.0)),
    });
    ctx.data_mut(|m| m.insert_temp(id, Arc::clone(&kept)));
    kept
}

/// The series of an ordinary chart, in chart order, styled by [`styles`] and borrowed from `lines`; hidden series
/// are left out but keep their position, so the colours stay.
pub(super) fn chart_series<'d>(
    infos: &[&SeriesInfo],
    lines: &'d AnswerLines,
    hidden: &BTreeSet<SeriesId>,
    visuals: &egui::Visuals,
) -> Vec<ChartSeries<'d>> {
    infos
        .iter()
        .zip(styles(infos, visuals))
        .filter(|(info, _)| !hidden.contains(&info.id))
        .filter_map(|(info, style)| {
            let (segments, bands) = lines.get(&info.id)?;
            Some(ChartSeries {
                id: Some(info.id),
                name: format!("{} {}", info.entity_label, in_sentence(&info.metric_label)),
                style,
                segments: Cow::Borrowed(segments),
                bands: Cow::Borrowed(bands),
            })
        })
        .collect()
}

/// The live samples of a series from `after` on, in plot coordinates with values through `map`, split where the
/// series missed more than two and a half of its periods (UIR-27): while the range follows live data, they continue
/// the line after the latest answer until the next query.
pub(super) fn live_tail(live: &Live, after: Timestamp, map: Map) -> Segments {
    let start = live.ring.partition_point(|(t, _)| *t < after.micros());
    let hole = live.period_us.map_or(i64::MAX, |p| p.saturating_mul(5) / 2);
    let mut segments: Segments = Vec::new();
    let mut previous: Option<i64> = None;
    for &(t, v) in live.ring.range(start..) {
        if previous.is_none_or(|p| t - p > hole) {
            segments.push(Vec::new());
        }
        if let Some(s) = segments.last_mut() {
            s.push(PlotPoint::new(t as f64 / 1e6, map.y(v)));
        }
        previous = Some(t);
    }
    segments
}

/// The display scale of a chart, from its largest value.
pub(super) fn chart_scale(infos: &[&SeriesInfo], data: &HistoryData) -> DisplayScale {
    let typical = infos
        .iter()
        .filter_map(|i| data.envelopes.get(&i.id))
        .flat_map(|e| e.columns.iter().map(|c| f64::from(c.max.abs())))
        .fold(0.0, f64::max);
    // A chart without a series has the scale of a plain count.
    let (unit, metric) = infos
        .first()
        .map_or((Unit::Count, ""), |f| (f.desc.unit, f.metric()));
    display_scale(unit, metric, typical)
}

/// The id of History chart `index`'s plot, under which egui_plot keeps its memory (bounds, transform).
pub fn plot_id(index: usize) -> egui::Id {
    egui::Id::new(("history-chart", index))
}

/// Where the pointer names a series to emphasise on a chart (UIR-29): its line on the plot, or its row in the legend
/// table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pointer {
    Plot,
    Legend,
}

/// The key under which chart `index` keeps the series under the pointer on its plot or in its legend table, for
/// the next frame.
fn emphasis_key(index: usize, from: Pointer) -> egui::Id {
    plot_id(index).with(("emphasis", from == Pointer::Plot))
}

/// The series chart `index` emphasises (UIR-29): the line under the pointer, else the legend row under it, as of
/// the previous frame.
pub(super) fn emphasis(ctx: &egui::Context, index: usize) -> Option<SeriesId> {
    ctx.data(|d| {
        d.get_temp(emphasis_key(index, Pointer::Plot))
            .or_else(|| d.get_temp(emphasis_key(index, Pointer::Legend)))
    })
}

/// Records the series under the pointer on chart `index`'s plot or legend table, asking for a frame when it
/// changed so that the emphasis shows.
pub(super) fn set_emphasis(ctx: &egui::Context, index: usize, from: Pointer, id: Option<SeriesId>) {
    let key = emphasis_key(index, from);
    let before = ctx.data(|d| d.get_temp::<SeriesId>(key));
    if before == id {
        return;
    }
    ctx.data_mut(|d| {
        if let Some(id) = id {
            d.insert_temp(key, id);
        } else {
            d.remove::<SeriesId>(key);
        }
    });
    ctx.request_repaint();
}

/// The id of a series' line items on a plot, by which the plot reports the line under the pointer.
fn line_id(id: SeriesId) -> egui::Id {
    egui::Id::new(("history-line", id.0))
}

/// The style of series `this` while `emphasis` is under the pointer (UIR-29): that series at
/// [`palette::HOVER_WIDTH`], the others dimmed to [`palette::DIM`]; unchanged while no series is.
pub(super) fn emphasised(
    style: Style,
    this: Option<SeriesId>,
    emphasis: Option<SeriesId>,
) -> Style {
    match emphasis {
        None => style,
        Some(e) if this == Some(e) => Style {
            width: palette::HOVER_WIDTH,
            ..style
        },
        Some(_) => Style {
            colour: palette::dimmed(style.colour),
            ..style
        },
    }
}

/// The fixed value bounds of a chart of `unit` whose drawn values span `min` to `max`, or `None` when the plot
/// fits its data: temperatures bounded out to multiples of 5 °C (UIR-16); ratios fixed from 0 to `full`, the display
/// value of a stored 1 (100 %, or 1 for a saturation score, D3), above it only when a value exceeds it, on a tenth
/// of it (UIR-15, in display units).
pub(super) fn y_bounds(unit: Unit, full: f64, min: f64, max: f64) -> Option<(f64, f64)> {
    if unit == Unit::Ratio {
        let full = if full.is_finite() && full > 0.0 {
            full
        } else {
            100.0
        };
        let tenth = full / 10.0;
        let top = if max.is_finite() && max > full {
            (max / tenth).ceil() * tenth
        } else {
            full
        };
        return Some((0.0, top));
    }
    if !(min.is_finite() && max.is_finite() && min <= max) {
        return None;
    }
    match unit {
        Unit::Celsius => Some(temperature_bounds(min, max)),
        _ => None,
    }
}

/// The least and greatest value the series draw (lines and bands).
fn drawn_range(series: &[ChartSeries<'_>]) -> (f64, f64) {
    let values = series.iter().flat_map(|s| {
        let line = s.segments.iter().flatten().map(|p| p.y);
        let band = s
            .bands
            .iter()
            .flat_map(|b| b.1.iter().chain(b.2.iter()).copied());
        line.chain(band)
    });
    values
        .filter(|v| v.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
            (a.min(v), b.max(v))
        })
}

/// The timestamp of plot x `x` (seconds since 1970), to the microsecond.
pub(super) fn timestamp_of(x: f64) -> Timestamp {
    Timestamp::from_micros((x * 1e6).round() as i64)
}

/// What a chart draws: chart `index` of the page, its series' answer and the page range it shows.
pub(super) struct ChartView<'a> {
    pub index: usize,
    /// The chart's title, which names its accessible node ("Measurements <title> chart").
    pub title: &'a str,
    /// The plot's height in points (the chart's size, UIR-30).
    pub height: f32,
    pub infos: &'a [&'a SeriesInfo],
    pub data: &'a HistoryData,
    /// Series hidden through the legend table: not drawn.
    pub hidden: &'a BTreeSet<SeriesId>,
    /// The page range: the plot's time bounds. While a new range loads, the former answer is drawn in it.
    pub range: (Timestamp, Timestamp),
    pub profile: &'a FormatProfile,
    /// The page's cursor (the time under the pointer on any chart), drawn across the CPU chart's heat strip.
    pub cursor: Option<Timestamp>,
    /// Whether `cursor` stays while the pointer is away, placed by a link (N25) or left by the pointer (LD-11), and is
    /// drawn on every plot, not only under the pointer.
    pub pinned: bool,
    /// While the range follows live data: the live samples, drawn after the answer's end ([`live_tail`]).
    pub live: Option<&'a BTreeMap<SeriesId, Live>>,
}

/// What the pointer did on a chart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ChartOutput {
    /// A selection, a wheel zoom or pan step, or "Back" (UIR-15).
    pub view: Option<ViewChange>,
    /// The time under the pointer while it is over the plot (UIR-14).
    pub hover: Option<Timestamp>,
    /// A series the chart asks to show again (a CPU line added from the heat strip while the legend hid it).
    pub show: Option<SeriesId>,
}

/// Above this many drawn lines, the hover tooltip lists the highest values at the cursor (UIR-14).
pub(super) const TOOLTIP_ABOVE: usize = 5;

/// Least width of a drag selection, in points: a shorter drag is a click.
const MIN_SELECTION: f32 = 4.0;

/// Draws an ordinary chart (series styled by [`series_style`]) and reports what the pointer did on it.
pub(super) fn draw_chart(ui: &mut egui::Ui, view: &ChartView<'_>) -> ChartOutput {
    let (scale, dual) = chart_axes(view.infos, view.data);
    let maps = maps(view.infos, &scale, dual.as_ref());
    let kept = kept_lines(ui.ctx(), view.index, view.data, &maps);
    // A chart takes two units (UIR-D14): series of a further unit, which the picker refuses, are not drawn.
    let drawable = units(view.infos);
    let drawable: Vec<UnitKey> = drawable.into_iter().take(MAX_UNITS).collect();
    let series: Vec<ChartSeries<'_>> =
        chart_series(view.infos, &kept.lines, view.hidden, ui.visuals())
            .into_iter()
            .filter(|s| {
                s.id.and_then(|id| view.infos.iter().find(|i| i.id == id))
                    .is_some_and(|i| drawable.contains(&unit_key(i)))
            })
            .collect();
    let lines: Vec<&SeriesInfo> = view
        .infos
        .iter()
        .copied()
        .filter(|i| !view.hidden.contains(&i.id) && drawable.contains(&unit_key(i)))
        .collect();
    let map_of = |id: SeriesId| maps.get(&id).copied().unwrap_or(Map::factor(scale.factor));
    // UIR-30: a chart with two units keys its axes in a strip above the plot, placed once the plot's frame is known.
    // The keys take the strip's first line; the half line under them keeps them apart from the top mark's label,
    // which egui_plot centres on the plot's top edge.
    let strip = dual.map(|_| {
        let line = key_line_height(ui);
        ui.allocate_space(egui::vec2(ui.available_width(), line * 1.5))
            .1
    });
    let (out, transform) = plot(ui, view, series, &scale, &lines, dual.as_ref(), &map_of);
    if let (Some(d), Some(strip), [first, second, ..]) = (dual, strip, drawable.as_slice()) {
        let keys = axis_keys(&scale, &d, [*first, *second]);
        draw_axis_keys(ui, view, strip, *transform.frame(), keys);
    }
    out
}

/// The key of one value axis of a chart with two units (UIR-30): the unit its marks are written in and how the
/// series it reads are drawn, the first unit's solid on the left, the second unit's dashed on the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AxisKey {
    /// "left" or "right".
    pub side: &'static str,
    /// The unit symbol of the axis's marks, as the value formatter writes it ("" for a plain count), or "score" for
    /// saturation scores, whose marks have no unit (D3).
    pub symbol: &'static str,
    pub dash: Dash,
}

impl AxisKey {
    /// The accessible value of the key: its unit and line style, "W (solid lines)".
    pub fn value(&self) -> String {
        let unit = if self.symbol.is_empty() {
            "no unit"
        } else {
            self.symbol
        };
        let lines = match self.dash {
            Dash::Solid => "solid lines",
            Dash::Dashed => "dashed lines",
            Dash::Dotted => "dotted lines",
        };
        format!("{unit} ({lines})")
    }
}

/// The keys of the left and right axes of a chart whose first unit is shown at `scale`, whose axes are `dual` and
/// whose units are `units`: the units the marks use ([`y_formatter`], [`right_formatter`]), "score" for an axis of
/// saturation scores (D3), and the dashes [`styles`] gives their series.
pub(super) fn axis_keys(
    scale: &DisplayScale,
    dual: &DualAxis,
    units: [UnitKey; 2],
) -> [AxisKey; 2] {
    let symbol = |symbol: &'static str, unit: UnitKey| {
        if unit.1 == Reading::Score {
            "score"
        } else {
            symbol
        }
    };
    [
        AxisKey {
            side: "left",
            symbol: symbol(scale.symbol, units[0]),
            dash: Dash::Solid,
        },
        AxisKey {
            side: "right",
            symbol: symbol(dual.right_scale.symbol, units[1]),
            dash: Dash::Dashed,
        },
    ]
}

/// Points between an axis's marks and the plot's frame (egui_plot's side margin of a value mark).
const MARK_MARGIN: f32 = 4.0;

/// Points between a key's unit and its line sample, and the least between the two keys.
const KEY_GAP: f32 = 4.0;

/// Where the axis keys of `widths` go in `strip`, above a plot whose frame is `frame`: the left key ends where the
/// left axis's marks end and the right key starts where the right axis's marks start, so that each stands over its
/// axis. A key wider than its axis reaches over the plot's top edge, never past the strip; the right key always
/// starts after the left one (on a strip too narrow for both, it is cut at the strip's end). A frame that is not
/// finite puts the keys at the strip's ends.
pub(super) fn key_rects(
    strip: egui::Rect,
    frame: egui::Rect,
    widths: (f32, f32),
) -> (egui::Rect, egui::Rect) {
    let finite = |w: f32| if w.is_finite() { w.max(0.0) } else { 0.0 };
    let (w0, w1) = (finite(widths.0), finite(widths.1));
    let known = frame.is_finite();
    let left = if known {
        frame.left() - MARK_MARGIN - w0
    } else {
        strip.left()
    };
    let left = left.min(strip.right() - w0).max(strip.left());
    let right = if known {
        frame.right() + MARK_MARGIN
    } else {
        strip.right() - w1
    };
    let right = right.min(strip.right() - w1).max(left + w0 + KEY_GAP);
    let rect = |x: f32, w: f32| {
        egui::Rect::from_min_size(egui::pos2(x, strip.top()), egui::vec2(w, strip.height()))
    };
    (rect(left, w0), rect(right, w1))
}

/// Draws the axis keys of chart `view` in `strip` (UIR-30): over each value axis, its unit in the axis's mark colour
/// followed by a line sample as long and thick as a legend swatch, solid or dashed as the axis's series are drawn;
/// each key is an accessible node "Measurements <title>: left axis" or "...: right axis" whose value is its unit and
/// line style, and its tooltip says the same in words.
fn draw_axis_keys(
    ui: &mut egui::Ui,
    view: &ChartView<'_>,
    strip: egui::Rect,
    frame: egui::Rect,
    keys: [AxisKey; 2],
) {
    let colour = ui.visuals().text_color();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galleys = keys.map(|k| {
        ui.painter()
            .layout_no_wrap(k.symbol.to_owned(), font.clone(), colour)
    });
    let width = |g: &egui::Galley| {
        let text = g.size().x;
        if text > 0.0 {
            text + KEY_GAP + legend::SWATCH.x
        } else {
            legend::SWATCH.x
        }
    };
    let [g0, g1] = &galleys;
    let line = egui::Rect::from_min_size(
        strip.min,
        egui::vec2(strip.width(), key_line_height(ui).min(strip.height())),
    );
    let (l, r) = key_rects(line, frame, (width(g0), width(g1)));
    let painter = ui.painter_at(strip);
    for ((key, galley), rect) in keys.iter().zip(galleys).zip([l, r]) {
        let y = line.center().y;
        let text = galley.size();
        let sample_x = if text.x > 0.0 {
            rect.left() + text.x + KEY_GAP
        } else {
            rect.left()
        };
        painter.galley(egui::pos2(rect.left(), y - text.y / 2.0), galley, colour);
        let sample = egui::Rect::from_min_size(
            egui::pos2(sample_x, y - legend::SWATCH.y / 2.0),
            legend::SWATCH,
        );
        legend::paint_swatch(&painter, sample, colour, key.dash);
        let name = format!("Measurements {}: {} axis", view.title, key.side);
        let value = key.value();
        let response = ui
            .interact(
                rect.intersect(strip),
                plot_id(view.index).with(("axis key", key.side)),
                egui::Sense::hover(),
            )
            .on_hover_text(format!("{} axis: {value}", capitalised(key.side)));
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &name);
            info.current_text_value = Some(value.clone());
            info
        });
    }
}

/// The height of the line of the axis keys: a line of body text, or a swatch if taller.
fn key_line_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body)
        .max(legend::SWATCH.y)
}

/// `word` with its first letter in capitals.
fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Draws `series` in chart `view.index` over the page range, with the time axis the only axis that zooms or pans
/// (UIR-15): Ctrl + wheel zooms around the pointer, Shift + wheel pans, a primary drag selects a span, and a
/// double-click goes back. The plot's bounds are the page range at every frame, so a view change shows once the
/// page applies it. While the pointer is over the plot, the time under it is reported, written at the top of the
/// cursor line and given as the value of the plot's accessible node; with more than [`TOOLTIP_ABOVE`] `lines`, a
/// tooltip lists the five highest of their values at the cursor. Returns what the pointer did and the plot's
/// transform.
pub(super) fn plot(
    ui: &mut egui::Ui,
    view: &ChartView<'_>,
    series: Vec<ChartSeries<'_>>,
    scale: &DisplayScale,
    lines: &[&SeriesInfo],
    dual: Option<&DualAxis>,
    map_of: &dyn Fn(SeriesId) -> Map,
) -> (ChartOutput, PlotTransform) {
    let (infos, data, profile) = (view.infos, view.data, view.profile);
    let gaps = super::gaps::chart_gaps(infos, data);
    let first_unit = infos.first().map_or(Unit::Count, |f| f.desc.unit);
    let (x0, x1) = (x_of(view.range.0), x_of(view.range.1));
    let long = x1 - x0 > 86_400.0;
    let (min, max) = drawn_range(&series);
    // With two units both axes are fixed to their shared grid (UIR-30).
    let fixed_y = dual.map_or_else(
        || y_bounds(first_unit, scale.factor, min, max),
        |d| Some((d.left.start, d.left.end())),
    );
    // UIR-29: the series under the pointer at the previous frame is drawn wider and the others dimmed.
    let drawn: Vec<SeriesId> = series.iter().filter_map(|s| s.id).collect();
    let emphasis = emphasis(ui.ctx(), view.index).filter(|e| drawn.contains(e));
    let series: Vec<ChartSeries<'_>> = series
        .into_iter()
        .map(|mut s| {
            s.style = emphasised(s.style, s.id, emphasis);
            s
        })
        .collect();
    // While following live data, each line continues with its live samples after the answer's end.
    let tails: Vec<(Style, String, SeriesId, Segments)> = view.live.map_or_else(Vec::new, |live| {
        series
            .iter()
            .filter_map(|s| {
                let id = s.id?;
                let tail = live_tail(live.get(&id)?, data.to, map_of(id));
                (!tail.is_empty()).then(|| (s.style, s.name.clone(), id, tail))
            })
            .collect()
    });
    // LA-02: a chart with nothing to draw has a 0-based axis, not egui_plot's default symmetric one around 0
    // ("-250 fps" for a frame rate); its gap line says the range has no data.
    let empty = fixed_y.is_none() && !(min.is_finite() && max.is_finite()) && tails.is_empty();
    let mut plot = Plot::new(("history-chart", view.index)).id(plot_id(view.index));
    if empty {
        plot = plot.include_y(0.0).include_y(1.0);
    }
    if from_zero(first_unit) && dual.is_none() {
        plot = plot.include_y(0.0);
    }
    // BC-601: every chart of the page has the axis widths of the widest one, so that the plots share their edges.
    let (axis_left, axis_right) = edges::used(ui.ctx());
    plot = plot
        .y_grid_spacer(value_spacer())
        .y_axis_formatter(y_formatter(profile.clone(), scale.decimals, scale.symbol))
        .y_axis_min_width(AXIS_MIN.max(axis_left));
    if let Some(d) = dual {
        plot = plot.y_grid_spacer(dual_spacer(d.left)).custom_y_axes(vec![
            AxisHints::new_y()
                .formatter(y_formatter(profile.clone(), scale.decimals, scale.symbol))
                .min_thickness(AXIS_MIN.max(axis_left)),
            AxisHints::new_y()
                .placement(HPlacement::Right)
                .formatter(right_formatter(
                    profile.clone(),
                    d.right_scale.decimals,
                    d.right_scale.symbol,
                    d.left,
                    d.right,
                ))
                .min_thickness(AXIS_MIN.max(axis_right)),
        ]);
    }
    // A chart without a right axis leaves the width of the right axis of the others empty.
    let available = ui.available_width();
    let leave = if dual.is_some() { 0.0 } else { axis_right };
    let (response, outer) = ui
        .scope(|ui| {
            if leave > 0.0 {
                ui.set_max_width((available - leave).max(0.0));
            }
            // The room the plot is offered, to read the widths of its axes from.
            let outer = (ui.cursor().left(), ui.max_rect().right());
            let response = plot
                .height(view.height)
                .link_axis("history-x", [true, false])
                .link_cursor("history-x", [true, false])
                .allow_zoom([true, false])
                .allow_drag(false)
                .allow_boxed_zoom(false)
                .allow_scroll(false)
                .allow_axis_zoom_drag(false)
                .allow_double_click_reset(false)
                .show_y(false)
                .x_grid_spacer(time_spacer(profile.zone.clone()))
                .x_axis_formatter(x_formatter(profile.clone(), long))
                .show(ui, move |plot| {
                    // BC-2955: egui_plot keeps the value bounds in the plot's memory, keyed by the chart's place, and
                    // fixing them turns its value auto-bounds off for good; a chart without fixed bounds turns them
                    // on again at every frame, so that it fits its own values after the place held a chart with
                    // fixed bounds (a view chosen, a chart removed or moved, a series removed).
                    match fixed_y {
                        Some((lo, hi)) => plot.set_plot_bounds_y(lo..=hi),
                        None => plot.set_auto_bounds([false, true]),
                    }
                    plot.set_plot_bounds_x(x0..=x1);
                    for s in series {
                        add_series(plot, s, (x0, x1), fixed_y);
                    }
                    for (style, name, id, tail) in tails {
                        for seg in tail {
                            let points = if style.dash == Dash::Solid {
                                seg
                            } else {
                                reachable(&seg, (x0, x1), fixed_y)
                            };
                            let mut line = Line::new(name.clone(), PlotPoints::Owned(points))
                                .id(line_id(id))
                                .color(style.colour)
                                .width(style.width);
                            if style.dash != Dash::Solid {
                                line = line.style(style.dash.line_style());
                            }
                            plot.line(line);
                        }
                    }
                });
            (response, outer)
        })
        .inner;
    let transform = response.transform;
    {
        let frame = *transform.frame();
        let right = if dual.is_some() {
            outer.1 - frame.right()
        } else {
            0.0
        };
        edges::note(
            ui.ctx(),
            frame.left() - outer.0,
            right,
            (axis_left, axis_right),
        );
    }
    // The line under the pointer is emphasised at the next frame; the legend table may name a row instead.
    let hovered = response
        .hovered_plot_item
        .and_then(|item| drawn.iter().copied().find(|id| line_id(*id) == item));
    set_emphasis(ui.ctx(), view.index, Pointer::Plot, hovered);
    // UIR-28: the intervals where all series lack data, by cause, over the plot.
    super::gaps::paint_all(ui, *transform.frame(), &gaps, |t| {
        transform
            .position_from_point(&PlotPoint::new(x_of(t), 0.0))
            .x
    });
    let r = &response.response;
    let hover = r
        .hover_pos()
        .map(|p| timestamp_of(transform.value_from_position(p).x));
    let label = hover.map(|t| cursor_label(profile, t, view.range));
    // LD-11: the cursor drawn where the pointer is not (`pinned`) is named by the chart's node as well.
    let pinned = view.cursor.filter(|_| view.pinned && hover.is_none());
    let named = label
        .clone()
        .or_else(|| pinned.map(|t| cursor_label(profile, t, view.range)));
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(
            egui::WidgetType::Other,
            true,
            format!("Measurements {} chart", view.title),
        );
        info.current_text_value = Some(
            named
                .clone()
                .map_or_else(String::new, |l| format!("cursor {l}")),
        );
        info
    });
    if let (Some(t), Some(text)) = (hover, &label) {
        paint_cursor_label(ui, &transform, t, text);
        if lines.len() > TOOLTIP_ABOVE {
            top_tooltip(r, data, lines, t, profile);
        }
    }
    // N25, LD-11: the cursor a link placed, or the one the pointer left, drawn where the pointer is not.
    if let Some(t) = pinned {
        let x = transform
            .position_from_point(&PlotPoint::new(x_of(t), 0.0))
            .x;
        if transform.frame().x_range().contains(x) {
            ui.painter().vline(
                x,
                transform.frame().y_range(),
                egui::Stroke::new(1.0, ui.visuals().strong_text_color()),
            );
            paint_cursor_label(ui, &transform, t, &cursor_label(profile, t, view.range));
        }
    }
    let output = ChartOutput {
        view: view_change(ui, r, &transform, view.index, (x0, x1)),
        hover,
        show: None,
    };
    (output, transform)
}

/// The text of the cursor time: `HH:mm:ss`, with the date when the range spans more than one local day.
pub(super) fn cursor_label(
    profile: &FormatProfile,
    t: Timestamp,
    (from, to): (Timestamp, Timestamp),
) -> String {
    const DAY_US: i64 = 86_400_000_000;
    let day = |t: Timestamp| profile.zone.to_local_us(t.micros()).div_euclid(DAY_US);
    if day(from) == day(to) {
        profile.time(t)
    } else {
        profile.date_time(t)
    }
}

/// The left edge of a label `width` points wide centred on `x`, kept 2 points inside the plot `(left, right)`; a
/// label wider than the plot starts at its left edge. BC-2857: the upper bound fell below the lower one when the
/// label was wider than the plot (a date and time in a 640 pt window), and `f32::clamp` panicked; with a NaN the
/// label starts at the left edge.
fn label_left(x: f32, width: f32, (left, right): (f32, f32)) -> f32 {
    let lo = left + 2.0;
    let hi = (right - width - 2.0).max(lo);
    if lo.is_finite() && hi.is_finite() && x.is_finite() && width.is_finite() {
        (x - width / 2.0).clamp(lo, hi)
    } else {
        left
    }
}

/// Writes `text` at the top of the cursor line at time `t`, kept inside the plot.
fn paint_cursor_label(ui: &egui::Ui, transform: &PlotTransform, t: Timestamp, text: &str) {
    let frame = *transform.frame();
    let x = transform
        .position_from_point(&egui_plot::PlotPoint::new(x_of(t), 0.0))
        .x;
    let painter = ui.painter().with_clip_rect(frame);
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        egui::TextStyle::Body.resolve(ui.style()),
        ui.visuals().strong_text_color(),
    );
    let size = galley.size();
    let left = label_left(x, size.x, (frame.left(), frame.right()));
    let rect = egui::Rect::from_min_size(egui::pos2(left, frame.top() + 2.0), size);
    painter.rect_filled(rect.expand(2.0), 2.0, ui.visuals().extreme_bg_color);
    painter.galley(rect.min, galley, ui.visuals().strong_text_color());
}

/// Most columns a sample stands for on either side of it ([`reach`]) when its series has no known period.
const MAX_REACH: u16 = 64;

/// How many columns a sample of `env` stands for on either side of it: the median distance between neighbouring
/// columns with samples, at least 1 and at most [`MAX_REACH`], or at most `period_us` in columns of `data` when that
/// is wider (the sampling period of a slow source, N4-UI-05: NVMe every 30 s, drive fill every 60 s, SATA SMART every
/// 10 min); 0 for a single column, whose period is not known. LE-12: a query asks one column per physical pixel, so a
/// 1 s series over 15 minutes leaves a quarter to 60 % of the columns without a sample between two that have one,
/// although every second has a sample.
pub(super) fn reach(env: &SeriesEnvelope, data: &HistoryData, period_us: Option<i64>) -> u16 {
    let mut steps: Vec<u16> = env
        .columns
        .windows(2)
        .filter_map(|w| match w {
            [a, b] => b.index.checked_sub(a.index),
            _ => None,
        })
        .collect();
    if steps.is_empty() {
        return 0;
    }
    let middle = steps.len() / 2;
    let (_, median, _) = steps.select_nth_unstable(middle);
    let most = period_us
        .and_then(|p| columns_in(data, p))
        .map_or(MAX_REACH, |c| c.max(MAX_REACH));
    (*median).clamp(1, most)
}

/// How many columns of `data` `us` microseconds span, rounded up; `None` for an empty range or a period that is not
/// positive.
fn columns_in(data: &HistoryData, us: i64) -> Option<u16> {
    let span = i128::from(data.to.micros_since(data.from));
    if span <= 0 || us <= 0 {
        return None;
    }
    let columns = (i128::from(us) * i128::from(data.px) + span - 1) / span;
    Some(u16::try_from(columns).unwrap_or(u16::MAX))
}

/// The column of `env` under time `t` of an answer, or, when that column has no sample, the nearest column with one
/// within one sample period ([`reach`], LE-12; `period_us`: the sampling period of the series' source when it samples
/// less often than once a second, N4-UI-05; the earlier one on a tie); `None` inside a gap, farther from any sample
/// and outside the range.
pub(super) fn column_at<'e>(
    env: &'e SeriesEnvelope,
    data: &HistoryData,
    t: Timestamp,
    period_us: Option<i64>,
) -> Option<&'e perfy_wire::ui::Column> {
    let span = i128::from(data.to.micros_since(data.from));
    if t < data.from || t >= data.to || span <= 0 {
        return None;
    }
    let col = i128::from(t.micros_since(data.from)) * i128::from(data.px) / span;
    let col = u16::try_from(col).ok()?;
    let i = env.columns.partition_point(|c| c.index < col);
    if let Some(c) = env.columns.get(i).filter(|c| c.index == col) {
        return Some(c);
    }
    if env.gaps.iter().any(|g| g.from <= t && t < g.to) {
        return None;
    }
    let reach = reach(env, data, period_us);
    let before = i
        .checked_sub(1)
        .and_then(|j| env.columns.get(j))
        .filter(|c| col.saturating_sub(c.index) <= reach);
    let after = env
        .columns
        .get(i)
        .filter(|c| c.index.saturating_sub(col) <= reach);
    match (before, after) {
        (Some(b), Some(a)) if a.index.saturating_sub(col) < col.saturating_sub(b.index) => Some(a),
        (Some(b), _) => Some(b),
        (None, a) => a,
    }
}

/// The five highest line values of `lines` at time `t`, highest first: (caption, value as shown).
pub(super) fn top_at(
    data: &HistoryData,
    lines: &[&SeriesInfo],
    t: Timestamp,
    profile: &FormatProfile,
) -> Vec<(String, String)> {
    let mut values: Vec<(f32, &SeriesInfo)> = lines
        .iter()
        .filter_map(|info| {
            let period = perfy_model::metrics::slow_period_us(info.desc.key.source.as_str());
            let c = column_at(data.envelopes.get(&info.id)?, data, t, period)?;
            c.last.is_finite().then_some((c.last, *info))
        })
        .collect();
    values.sort_by(|a, b| b.0.total_cmp(&a.0));
    values
        .into_iter()
        .take(5)
        .map(|(v, info)| {
            (
                info.caption(),
                profile.quantity(info.desc.unit, info.metric(), f64::from(v)),
            )
        })
        .collect()
}

/// The tooltip of a chart with many lines: the five highest values at the cursor, each a named value
/// "Measurements cursor top <n>" reading "<series>: <value>".
fn top_tooltip(
    r: &egui::Response,
    data: &HistoryData,
    lines: &[&SeriesInfo],
    t: Timestamp,
    profile: &FormatProfile,
) {
    let top = top_at(data, lines, t, profile);
    if top.is_empty() {
        return;
    }
    egui::Tooltip::always_open(
        r.ctx.clone(),
        r.layer_id,
        r.id.with("top"),
        egui::PopupAnchor::Pointer,
    )
    .gap(12.0)
    .show(|ui| {
        ui.label(format!("Highest at {}", profile.time(t)));
        for (n, (caption, value)) in top.iter().enumerate() {
            widgets::named_value(
                ui,
                &format!("Measurements cursor top {}", n + 1),
                &format!("{caption}: {value}"),
                false,
            );
        }
    });
}

/// The view change the pointer made on a plot showing `x0` to `x1`: a double-click goes back; a primary drag
/// selects a span, drawn while it lasts; Ctrl + wheel zoomed the plot's own bounds; a horizontal scroll (Shift +
/// wheel) pans.
fn view_change(
    ui: &egui::Ui,
    r: &egui::Response,
    transform: &PlotTransform,
    index: usize,
    (x0, x1): (f64, f64),
) -> Option<ViewChange> {
    if r.double_clicked() {
        return Some(ViewChange::Back);
    }
    let key = plot_id(index).with("selection");
    if r.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        ui.data_mut(|d| d.insert_temp(key, origin.x));
    }
    let start: Option<f32> = ui.data(|d| d.get_temp(key));
    let pointer = ui.input(|i| i.pointer.latest_pos());
    let frame = *transform.frame();
    if let (Some(a), Some(p)) = (start, pointer) {
        let (left, right) = (a.min(p.x).max(frame.left()), a.max(p.x).min(frame.right()));
        if r.drag_stopped_by(egui::PointerButton::Primary) {
            ui.data_mut(|d| d.remove::<f32>(key));
            if right - left >= MIN_SELECTION {
                let x = |sx: f32| {
                    transform
                        .value_from_position(egui::pos2(sx, frame.center().y))
                        .x
                };
                return Some(ViewChange::Select {
                    from: timestamp_of(x(left)),
                    to: timestamp_of(x(right)),
                });
            }
            return None;
        }
        if r.dragged_by(egui::PointerButton::Primary) && right > left {
            let fill = ui.visuals().selection.bg_fill.gamma_multiply(0.35);
            ui.painter().with_clip_rect(frame).rect_filled(
                egui::Rect::from_x_y_ranges(left..=right, frame.y_range()),
                0.0,
                fill,
            );
        }
    }
    // Ctrl + wheel: egui_plot zoomed the x bounds around the pointer after they were set to the page range.
    let bounds = transform.bounds();
    let (b0, b1) = (bounds.min()[0], bounds.max()[0]);
    let eps = ((x1 - x0) * 1e-6).max(1e-3);
    if (b0 - x0).abs() > eps || (b1 - x1).abs() > eps {
        return Some(ViewChange::Wheel {
            from: timestamp_of(b0),
            to: timestamp_of(b1),
        });
    }
    // Shift + wheel: egui turns the wheel into a horizontal scroll (spread over a few frames, after Shift may have
    // been released), which pans the time axis; so does a horizontal swipe.
    let dx = ui.input(|i| i.smooth_scroll_delta.x);
    if dx != 0.0 && r.contains_pointer() && frame.width() > 0.0 {
        let seconds = -f64::from(dx) * (x1 - x0) / f64::from(frame.width());
        return Some(ViewChange::Wheel {
            from: timestamp_of(x0 + seconds),
            to: timestamp_of(x1 + seconds),
        });
    }
    None
}

/// The points of a dashed or dotted line that can reach a plot showing `x0` to `x1` (BC-250): those inside the
/// range and one on each side, with y clamped to one span beyond the fixed value bounds `y`, if any. egui draws
/// such a line as one shape per dash or dot in screen space, so a line far outside the frame (a former answer drawn
/// in a much shorter range while the new one loads, a value far off a fixed axis) made millions of shapes.
pub(super) fn reachable(
    points: &[PlotPoint],
    (x0, x1): (f64, f64),
    y: Option<(f64, f64)>,
) -> Vec<PlotPoint> {
    let first = points.partition_point(|p| p.x < x0).saturating_sub(1);
    let end = (points.partition_point(|p| p.x <= x1) + 1).min(points.len());
    let clamp = |v: f64| match y {
        Some((lo, hi)) => {
            let margin = (hi - lo).abs().max(1e-9);
            v.clamp(lo - margin, hi + margin)
        }
        None => v.clamp(-PLOT_LIMIT, PLOT_LIMIT),
    };
    points
        .get(first..end)
        .unwrap_or_default()
        .iter()
        .map(|p| PlotPoint::new(p.x, clamp(p.y)))
        .collect()
}

/// Adds a series to a plot showing `window` with fixed value bounds `y`: its band first, one filled area per part
/// (D2: never one across a gap), then its line segments over it. Solid segments are drawn from the borrowed points,
/// without a copy; dashed and dotted ones from their [`reachable`] points.
pub(super) fn add_series<'a>(
    plot: &mut PlotUi<'a>,
    s: ChartSeries<'a>,
    window: (f64, f64),
    y: Option<(f64, f64)>,
) {
    let fill = s.style.colour.gamma_multiply(0.25);
    for (xs, lo, hi) in s.bands.iter() {
        plot.add(FilledArea::new(s.band_name(), xs, lo, hi).fill_color(fill));
    }
    let points: Vec<PlotPoints<'a>> = match s.segments {
        _ if s.style.dash != Dash::Solid => s
            .segments
            .iter()
            .map(|seg| PlotPoints::Owned(reachable(seg, window, y)))
            .collect(),
        Cow::Borrowed(segments) => segments
            .iter()
            .map(|seg| PlotPoints::Borrowed(seg.as_slice()))
            .collect(),
        Cow::Owned(segments) => segments.into_iter().map(PlotPoints::Owned).collect(),
    };
    for seg in points {
        let mut line = Line::new(s.name.clone(), seg)
            .color(s.style.colour)
            .width(s.style.width);
        if let Some(id) = s.id {
            line = line.id(line_id(id));
        }
        if s.style.dash != Dash::Solid {
            line = line.style(s.style.dash.line_style());
        }
        plot.line(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::identity::EntityKey;
    use perfy_wire::ui::{Column, Gap, GapReason, Tier};

    /// BC-2857 (found by the hostile campaign with the laptop overlay, LAP-06): a cursor label wider than its plot
    /// starts at the plot's left edge; `f32::clamp` panicked ("min > max, min = 486.0, max = 484.6875"). A label that
    /// fits is centred on the cursor and kept inside; absurd inputs give the left edge.
    #[test]
    fn a_cursor_label_wider_than_its_plot_starts_at_its_left_edge() {
        assert_eq!(label_left(500.0, 200.0, (484.0, 670.0)), 486.0);
        assert_eq!(label_left(600.0, 40.0, (400.0, 900.0)), 580.0);
        assert_eq!(label_left(890.0, 40.0, (400.0, 900.0)), 858.0);
        assert_eq!(label_left(0.0, 40.0, (400.0, 900.0)), 402.0);
        for (x, w) in [
            (f32::NAN, 10.0),
            (10.0, f32::INFINITY),
            (f32::NEG_INFINITY, 1.0),
        ] {
            assert_eq!(label_left(x, w, (400.0, 900.0)), 400.0);
        }
    }

    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom))
    }

    /// UIR-30: the axis keys name the units the marks are written in, the first unit's lines solid and the second's
    /// dashed; a plain count, whose marks have no unit, says so.
    #[test]
    fn the_axis_keys_name_the_units_of_the_marks_and_the_line_styles() {
        let scale = |symbol: &'static str| DisplayScale {
            factor: 1.0,
            decimals: 0,
            symbol,
        };
        let shared = SharedAxis {
            start: 0.0,
            step: 25.0,
        };
        let dual = DualAxis {
            left: shared,
            right: shared,
            right_scale: scale("°C"),
        };
        let units = [
            (Unit::Watt, Reading::Plain),
            (Unit::Celsius, Reading::Plain),
        ];
        let [left, right] = axis_keys(&scale("W"), &dual, units);
        assert_eq!(
            (left.side, left.value()),
            ("left", "W (solid lines)".to_owned())
        );
        assert_eq!(
            (right.side, right.value()),
            ("right", "°C (dashed lines)".to_owned())
        );
        let counts = [(Unit::Count, Reading::Plain), units[1]];
        let [count, _] = axis_keys(&scale(""), &dual, counts);
        assert_eq!(count.value(), "no unit (solid lines)");
    }

    /// UIR-30: each key stands over its axis, the left one ending where the left marks end (4 points left of the
    /// frame) and the right one starting where the right marks start.
    #[test]
    fn the_axis_keys_stand_over_their_axes() {
        let strip = rect(10.0, 0.0, 610.0, 16.0);
        let frame = rect(84.0, 20.0, 536.0, 200.0);
        let (l, r) = key_rects(strip, frame, (40.0, 50.0));
        assert_eq!(l, rect(40.0, 0.0, 80.0, 16.0));
        assert_eq!(r, rect(540.0, 0.0, 590.0, 16.0));
    }

    /// A key wider than its axis reaches over the plot's top edge instead of past the strip, and the keys never
    /// overlap; a frame that is not finite (a plot not laid out) puts them at the strip's ends.
    #[test]
    fn the_axis_keys_stay_in_their_strip_without_overlapping() {
        let strip = rect(0.0, 0.0, 300.0, 16.0);
        let (l, r) = key_rects(strip, rect(30.0, 20.0, 270.0, 100.0), (60.0, 80.0));
        assert_eq!((l.left(), l.right()), (0.0, 60.0));
        assert_eq!((r.left(), r.right()), (220.0, 300.0));
        // A strip narrower than both keys: the right key starts after the left one and is cut at the strip's end.
        let narrow = rect(0.0, 0.0, 100.0, 16.0);
        let (l, r) = key_rects(narrow, rect(30.0, 20.0, 70.0, 100.0), (60.0, 80.0));
        assert!(r.left() >= l.right(), "{l:?} {r:?}");
        for frame in [
            rect(f32::NAN, 0.0, 10.0, 10.0),
            egui::Rect::EVERYTHING,
            egui::Rect::NOTHING,
        ] {
            let (l, r) = key_rects(strip, frame, (60.0, 80.0));
            assert_eq!((l.left(), r.right()), (0.0, 300.0), "{frame:?}");
        }
        for widths in [(f32::NAN, 1.0), (f32::INFINITY, -5.0)] {
            let (l, r) = key_rects(strip, rect(30.0, 20.0, 270.0, 100.0), widths);
            assert!(l.is_finite() && r.is_finite(), "{widths:?}: {l:?} {r:?}");
        }
    }

    /// UIR-30, AGENTS.md section 15: a chart of load (%) and power (W) keys both axes, with no data in the range and
    /// with absurd values (NaN, infinities, `f32::MAX`, negatives), without a panic.
    #[test]
    fn a_two_unit_chart_keys_its_axes_with_no_data_and_absurd_values() {
        let ppt = SeriesInfo {
            id: SeriesId(2),
            desc: perfy_model::metrics::desc("cpu.ppt", EntityKey::cpu_package(0), "rmsdk")
                .expect("catalogued"),
            domain: crate::ui::model::Domain::Cpu,
            metric_label: "PPT".to_owned(),
            entity_label: "CPU package 0".to_owned(),
        };
        let infos = vec![info(1), ppt];
        let absurd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, -1e30];
        let mut wild = answer(&[1, 2]);
        for env in wild.envelopes.values_mut() {
            for (c, v) in env.columns.iter_mut().zip(absurd.iter().cycle()) {
                (c.first, c.min, c.max, c.last) = (*v, -v.abs(), *v, *v);
            }
        }
        for data in [answer(&[]), wild] {
            let infos = infos.clone();
            let profile = FormatProfile::day_first();
            let hidden = BTreeSet::new();
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(800.0, 400.0))
                .with_pixels_per_point(1.0)
                .build_ui(move |ui| {
                    let refs: Vec<&SeriesInfo> = infos.iter().collect();
                    let view = ChartView {
                        index: 0,
                        title: "Power",
                        height: 170.0,
                        infos: &refs,
                        data: &data,
                        hidden: &hidden,
                        range: (data.from, data.to),
                        profile: &profile,
                        cursor: None,
                        pinned: false,
                        live: None,
                    };
                    draw_chart(ui, &view);
                });
            h.step();
            h.step();
            use egui_kittest::kittest::Queryable;
            assert_eq!(
                h.get_by_label("Measurements Power: left axis")
                    .value()
                    .as_deref(),
                Some("% (solid lines)")
            );
            assert_eq!(
                h.get_by_label("Measurements Power: right axis")
                    .value()
                    .as_deref(),
                Some("W (dashed lines)")
            );
        }
    }

    fn info(id: u32) -> SeriesInfo {
        let desc = perfy_model::metrics::desc("cpu.busy", EntityKey::cpu_package(0), "pdh-cpu")
            .expect("catalogued");
        SeriesInfo {
            id: SeriesId(id),
            desc,
            domain: crate::ui::model::Domain::Cpu,
            metric_label: "Load".to_owned(),
            entity_label: format!("Series {id}"),
        }
    }

    /// LINT-1: a chart without a series has axes and a scale, with no panic.
    #[test]
    fn a_chart_without_series_has_a_plain_scale_and_one_axis() {
        let data = answer(&[]);
        let (scale, dual) = chart_axes(&[], &data);
        assert_eq!(scale, display_scale(Unit::Count, "", 0.0));
        assert!(dual.is_none());
        assert_eq!(chart_scale(&[], &data), scale);
    }

    /// Series over 10 columns; the even ids aggregate samples (a band).
    fn answer(ids: &[u32]) -> HistoryData {
        let col = |index: u16, min: f32, max: f32| Column {
            index,
            first: min,
            min,
            max,
            last: max,
        };
        HistoryData {
            request: 1,
            from: Timestamp::from_micros(0),
            to: Timestamp::from_micros(10_000_000),
            px: 10,
            tier: Tier::Raw,
            envelopes: ids
                .iter()
                .map(|&id| {
                    let spread = if id % 2 == 0 { 0.1 } else { 0.0 };
                    (
                        SeriesId(id),
                        SeriesEnvelope {
                            id: SeriesId(id),
                            columns: (0..10).map(|c| col(c, 0.4, 0.4 + spread)).collect(),
                            gaps: Vec::new(),
                        },
                    )
                })
                .collect(),
        }
    }

    /// 20 columns of 1 s, each aggregating samples (0.2 to 0.6, line 0.4), none in the gap of 5 s to 15 s that the
    /// store reports for the series; and the gap.
    fn gapped() -> (HistoryData, SeriesEnvelope, Gap) {
        let s = |k: i64| Timestamp::from_micros(k * 1_000_000);
        let gap = Gap {
            from: s(5),
            to: s(15),
            reason: GapReason::Suspend,
        };
        let env = SeriesEnvelope {
            id: SeriesId(1),
            columns: (0..20u16)
                .filter(|c| !(5..15).contains(c))
                .map(|index| Column {
                    index,
                    first: 0.4,
                    min: 0.2,
                    max: 0.6,
                    last: 0.4,
                })
                .collect(),
            gaps: vec![gap],
        };
        let data = HistoryData {
            request: 1,
            from: s(0),
            to: s(20),
            px: 20,
            tier: Tier::Raw,
            envelopes: [(SeriesId(1), env.clone())].into_iter().collect(),
        };
        (data, env, gap)
    }

    /// Whether a band part has a column before `gap` and one after it.
    fn spans(part: &Band, gap: &Gap) -> bool {
        let (a, b) = (x_of(gap.from), x_of(gap.to));
        part.0.first().is_some_and(|x| *x < a) && part.0.last().is_some_and(|x| *x >= b)
    }

    /// D2 (BC-2960): a series' min-max band splits at the gaps where its line splits, one part per line segment over
    /// the same columns, so that no part spans the time without data. Before, `envelope_lines` built one band over
    /// every column, drawn as one filled area across the gap (Frame rate at 7 days: across 6 d 11 h without data).
    #[test]
    fn a_band_splits_at_the_gaps_of_its_line() {
        let (data, env, gap) = gapped();
        let (segments, bands) = envelope_lines(&env, &data, Map::factor(100.0));
        assert_eq!(segments.len(), 2, "the line splits at the gap");
        assert_eq!(bands.len(), segments.len(), "{bands:?}");
        for (part, segment) in bands.iter().zip(&segments) {
            let xs: Vec<f64> = segment.iter().map(|p| p.x).collect();
            assert_eq!(part.0, xs);
            assert!(!spans(part, &gap), "{part:?}");
        }
    }

    /// The x ranges of the meshes in `shapes` (the bands' filled areas), nested shapes included.
    fn mesh_spans(shapes: &[egui::Shape], out: &mut Vec<(f32, f32)>) {
        for shape in shapes {
            match shape {
                egui::Shape::Mesh(m) if !m.vertices.is_empty() => {
                    let xs = m.vertices.iter().map(|v| v.pos.x);
                    let left = xs.clone().fold(f32::INFINITY, f32::min);
                    out.push((left, xs.fold(f32::NEG_INFINITY, f32::max)));
                }
                egui::Shape::Vec(inner) => mesh_spans(inner, out),
                _ => {}
            }
        }
    }

    /// D2 (BC-2960): drawn, the band of a series with a gap is two filled areas, one on each side of the gap, in both
    /// themes; none reaches across it. Before, one area spanned the gap.
    #[test]
    fn no_band_is_drawn_across_a_gap_in_both_themes() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let (data, _, gap) = gapped();
            let infos = [info(1)];
            let profile = FormatProfile::day_first();
            let hidden = BTreeSet::new();
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(800.0, 400.0))
                .with_pixels_per_point(1.0)
                .with_theme(theme)
                .build_ui(move |ui| {
                    let refs: Vec<&SeriesInfo> = infos.iter().collect();
                    let view = ChartView {
                        index: 0,
                        title: "Load",
                        height: 170.0,
                        infos: &refs,
                        data: &data,
                        hidden: &hidden,
                        range: (data.from, data.to),
                        profile: &profile,
                        cursor: None,
                        pinned: false,
                        live: None,
                    };
                    draw_chart(ui, &view);
                });
            h.step();
            h.step();
            let t = egui_plot::PlotMemory::load(&h.ctx, plot_id(0))
                .expect("plot memory")
                .transform();
            let x = |at: Timestamp| t.position_from_point(&PlotPoint::new(x_of(at), 0.0)).x;
            let (a, b) = (x(gap.from), x(gap.to));
            let shapes: Vec<egui::Shape> =
                h.output().shapes.iter().map(|c| c.shape.clone()).collect();
            let mut meshes = Vec::new();
            mesh_spans(&shapes, &mut meshes);
            assert_eq!(meshes.len(), 2, "{theme:?}: {meshes:?}");
            for (left, right) in meshes {
                assert!(
                    right <= a + 0.5 || left >= b - 0.5,
                    "{theme:?}: a band from {left} to {right} across the gap from {a} to {b}"
                );
            }
        }
    }

    /// D2 (BC-2960): for any columns and gaps, the band's parts are the line's segments: as many, over the same
    /// columns, every column in one part, and no two neighbouring columns of a part on both sides of a gap.
    #[test]
    fn band_parts_follow_the_line_segments_for_any_gaps() {
        perfy_testkit::check("history-band-gaps", 300, |rng, _| {
            let s = Timestamp::from_micros;
            let px = 48u16;
            let mut columns = Vec::new();
            for index in 0..px {
                if rng.chance(0.7) {
                    let (a, b) = (rng.unit_f64() as f32, rng.unit_f64() as f32);
                    columns.push(Column {
                        index,
                        first: a,
                        min: a.min(b),
                        max: a.max(b),
                        last: b,
                    });
                }
            }
            let gaps: Vec<Gap> = (0..rng.below(4))
                .map(|_| {
                    let start = rng.below(48) as i64 * 1_000_000 + rng.below(1_000_000) as i64;
                    let len = 1 + rng.below(8_000_000) as i64;
                    Gap {
                        from: s(start),
                        to: s(start + len),
                        reason: GapReason::Unknown,
                    }
                })
                .collect();
            let env = SeriesEnvelope {
                id: SeriesId(1),
                columns,
                gaps: gaps.clone(),
            };
            let data = HistoryData {
                request: 1,
                from: s(0),
                to: s(i64::from(px) * 1_000_000),
                px,
                tier: Tier::Raw,
                envelopes: BTreeMap::new(),
            };
            let (segments, bands) = envelope_lines(&env, &data, Map::factor(1.0));
            if !env.columns.iter().any(|c| c.min < c.max) {
                return if bands.is_empty() {
                    Ok(())
                } else {
                    Err("a band without a column of several samples".to_owned())
                };
            }
            if bands.len() != segments.len() {
                return Err(format!(
                    "{} parts for {} segments",
                    bands.len(),
                    segments.len()
                ));
            }
            for (part, segment) in bands.iter().zip(&segments) {
                let xs: Vec<f64> = segment.iter().map(|p| p.x).collect();
                if part.0 != xs || part.1.len() != xs.len() || part.2.len() != xs.len() {
                    return Err(format!("part {part:?} for segment {xs:?}"));
                }
                for g in &gaps {
                    let (a, b) = (x_of(g.from), x_of(g.to));
                    if part.0.windows(2).any(|w| w[0] < a && w[1] >= b) {
                        return Err(format!("part {:?} across {g:?}", part.0));
                    }
                }
            }
            let all: Vec<f64> = env
                .columns
                .iter()
                .map(|c| column_x(&data, c.index))
                .collect();
            let flat: Vec<f64> = bands.iter().flat_map(|b| b.0.iter().copied()).collect();
            if flat != all {
                return Err(format!("columns {flat:?} != {all:?}"));
            }
            Ok(())
        });
    }

    /// UIR-03 (UIF-04, BC-165): the legend row of a banded series has the colour of its line and band, the colour
    /// is opaque, and the band's name differs from the line's.
    #[test]
    fn a_banded_series_has_the_colour_of_its_legend_row() {
        let infos = [info(1), info(2)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let data = answer(&[1, 2]);
        let lines = answer_lines(&data, 100.0);
        let visuals = egui::Visuals::dark();
        let series = chart_series(&refs, &lines, &BTreeSet::new(), &visuals);
        let rows = legend_rows(&refs, &visuals);
        assert_eq!(series.len(), 2);
        assert!(series[0].bands.is_empty() && !series[1].bands.is_empty());
        for (s, row) in series.iter().zip(&rows) {
            assert_eq!(s.style.colour, row.colour);
            assert_eq!(s.style.dash, row.dash);
            assert_eq!(s.style.colour.a(), 255, "{:?}", s.style.colour);
            assert_ne!(s.band_name(), s.name);
        }
        assert_ne!(rows[0].colour, rows[1].colour);
    }

    /// UIR-29, PA-09: in a chart of reads and writes each drive takes its own colour, its reads solid and its writes
    /// dashed; no line is dotted (before, the second drive's lines were dotted in the read and write colours).
    #[test]
    fn each_drive_takes_its_own_colour_with_dashed_writes() {
        let disk = |id: u32, metric: &str, serial: &str| {
            let entity = EntityKey::disk("Model", serial).expect("a disk key");
            SeriesInfo {
                id: SeriesId(id),
                desc: perfy_model::metrics::desc(metric, entity, "pdh").expect("catalogued"),
                domain: crate::ui::model::Domain::Disk,
                metric_label: metric.to_owned(),
                entity_label: format!("Disk {serial}"),
            }
        };
        let infos = [
            disk(1, "disk.read.bytes", "A"),
            disk(2, "disk.write.bytes", "A"),
            disk(3, "disk.read.bytes", "B"),
            disk(4, "disk.write.bytes", "B"),
        ];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
            let s = styles(&refs, &visuals);
            let a = palette::categorical(0, &visuals);
            let b = palette::categorical(1, &visuals);
            assert_eq!(
                s.iter().map(|s| (s.colour, s.dash)).collect::<Vec<_>>(),
                [
                    (a, Dash::Solid),
                    (a, Dash::Dashed),
                    (b, Dash::Solid),
                    (b, Dash::Dashed)
                ]
            );
        }
    }

    /// BC-250: a dotted or dashed line keeps only the points that can reach the plot, with y clamped near fixed bounds.
    #[test]
    fn a_styled_line_keeps_the_points_that_reach_the_plot() {
        let points: Vec<PlotPoint> = (0..100)
            .map(|i| PlotPoint::new(f64::from(i), 1e9))
            .collect();
        let kept = reachable(&points, (40.5, 42.5), Some((0.0, 100.0)));
        let xs: Vec<f64> = kept.iter().map(|p| p.x).collect();
        assert_eq!(xs, [40.0, 41.0, 42.0, 43.0]);
        assert!(kept.iter().all(|p| p.y == 200.0));
        assert_eq!(reachable(&points, (-10.0, -5.0), None).len(), 1);
        assert_eq!(reachable(&points, (0.0, 99.0), None).len(), 100);
        assert!(reachable(&[], (0.0, 1.0), None).is_empty());
    }

    /// BC-764: an absurd reading (f32::MAX, times a display factor) reaches the plot within the limit, so that a
    /// dashed or dotted line to it has a length egui can draw; the property test of tests/ui_faults.rs hung on one.
    #[test]
    fn absurd_readings_reach_the_plot_within_the_limit() {
        let map = Map::factor(1e9);
        for v in [f64::from(f32::MAX), f64::from(f32::MIN), 1e300, -1e300, 5.0] {
            assert!(map.y(v).abs() <= PLOT_LIMIT, "{v}");
        }
        assert!(map.y(f64::NAN).is_nan());
        assert_eq!(map.y(5.0), 5e9);
        let far = [PlotPoint::new(0.0, 1e300), PlotPoint::new(1.0, -1e300)];
        for p in reachable(&far, (0.0, 1.0), None) {
            assert!(p.y.abs() <= PLOT_LIMIT, "{}", p.y);
        }
    }

    /// BC-250: a dotted line of a long answer drawn in a range 2 000 times shorter (while the new range loads) makes
    /// a bounded number of shapes. Before, egui drew one dot per 5 points along 2 000 times the plot's width.
    #[test]
    fn a_dotted_line_far_outside_the_range_makes_few_shapes() {
        const COLUMNS: u16 = 2000;
        let infos: Vec<SeriesInfo> = (1..=7).map(info).collect();
        let mut data = answer(&[]);
        data.px = COLUMNS;
        data.to = Timestamp::from_micros(i64::from(COLUMNS) * 1_000_000);
        for i in &infos {
            let columns = (0..COLUMNS)
                .map(|index| {
                    let v = if index % 2 == 0 { 0.0 } else { 1.0 };
                    Column {
                        index,
                        first: v,
                        min: v,
                        max: v,
                        last: v,
                    }
                })
                .collect();
            data.envelopes.insert(
                i.id,
                SeriesEnvelope {
                    id: i.id,
                    columns,
                    gaps: Vec::new(),
                },
            );
        }
        let profile = FormatProfile::day_first();
        let hidden = BTreeSet::new();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1200.0, 400.0))
            .with_pixels_per_point(1.0)
            .build_ui(move |ui| {
                let refs: Vec<&SeriesInfo> = infos.iter().collect();
                let mid = Timestamp::from_micros(1_000_000_000);
                let view = ChartView {
                    index: 0,
                    title: "Load",
                    height: 170.0,
                    infos: &refs,
                    data: &data,
                    hidden: &hidden,
                    range: (mid, Timestamp::from_micros(1_001_000_000)),
                    profile: &profile,
                    cursor: None,
                    pinned: false,
                    live: None,
                };
                draw_chart(ui, &view);
            });
        h.step();
        h.step();
        let shapes = h.output().shapes.len();
        assert!(shapes < 2_000, "{shapes} shapes");
    }

    /// UIR-22: a limit is drawn dashed in the neutral colour and takes no colour from its values: the series after
    /// it keep the colours of their position among the values.
    #[test]
    fn a_limit_is_dashed_and_neutral_and_takes_no_colour() {
        let limit_of = |id: u32| {
            let desc =
                perfy_model::metrics::desc("cpu.ppt.limit", EntityKey::cpu_package(0), "rmsdk")
                    .expect("catalogued");
            SeriesInfo {
                id: SeriesId(id),
                desc,
                domain: crate::ui::model::Domain::Cpu,
                metric_label: "PPT limit".to_owned(),
                entity_label: "CPU package 0".to_owned(),
            }
        };
        let infos = [info(1), limit_of(2), info(3)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
            let s = styles(&refs, &visuals);
            assert_eq!(s[1], limit_style(&visuals));
            assert_eq!(s[1].dash, Dash::Dashed);
            assert_eq!(s[1].colour, visuals.weak_text_color());
            assert_eq!(s[0], series_style(0, &visuals));
            assert_eq!(s[2], series_style(1, &visuals));
        }
    }

    /// UIR-29: while a series is under the pointer it is drawn at 2.5 points and the others at 40 % opacity.
    #[test]
    fn the_series_under_the_pointer_is_wider_and_the_others_dimmed() {
        let base = series_style(0, &egui::Visuals::dark());
        assert_eq!(emphasised(base, Some(SeriesId(1)), None), base);
        let wide = emphasised(base, Some(SeriesId(1)), Some(SeriesId(1)));
        assert_eq!((wide.width, wide.colour), (2.5, base.colour));
        let dim = emphasised(base, Some(SeriesId(2)), Some(SeriesId(1)));
        assert_eq!(dim.width, base.width);
        assert_eq!(dim.colour, base.colour.gamma_multiply(0.4));
        // A band across series (no id) dims too.
        assert_eq!(emphasised(base, None, Some(SeriesId(1))).colour, dim.colour);
    }

    /// UIR-16: temperature charts are bounded out to multiples of 5 °C; other units fit their data.
    #[test]
    fn temperature_bounds_are_multiples_of_5() {
        assert_eq!(y_bounds(Unit::Celsius, 1.0, 58.2, 73.9), Some((55.0, 75.0)));
        assert_eq!(y_bounds(Unit::Celsius, 1.0, 60.0, 60.0), Some((60.0, 65.0)));
        assert_eq!(
            y_bounds(Unit::Celsius, 1.0, f64::INFINITY, f64::NEG_INFINITY),
            None
        );
        assert_eq!(y_bounds(Unit::Watt, 1.0, 3.0, 90.0), None);
        // UIR-15: ratios stay at 0-100 % unless a value exceeds 100 %, even without data.
        assert_eq!(y_bounds(Unit::Ratio, 100.0, 2.0, 95.0), Some((0.0, 100.0)));
        assert_eq!(y_bounds(Unit::Ratio, 100.0, 2.0, 104.0), Some((0.0, 110.0)));
        assert_eq!(
            y_bounds(Unit::Ratio, 100.0, f64::INFINITY, f64::NEG_INFINITY),
            Some((0.0, 100.0))
        );
    }

    /// D3 (BC-2961): a chart of saturation scores is bounded from 0 to 1, above it only when a value exceeds it, on a
    /// tenth; a score is a unit of its own beside a load in percent, so that a chart of both reads each on its axis.
    #[test]
    fn saturation_scores_are_bounded_from_0_to_1_on_an_axis_of_their_own() {
        assert_eq!(y_bounds(Unit::Ratio, 1.0, 0.1, 0.62), Some((0.0, 1.0)));
        let (lo, hi) = y_bounds(Unit::Ratio, 1.0, 0.0, 1.24).expect("bounds");
        assert_eq!(lo, 0.0);
        assert!((hi - 1.3).abs() < 1e-9, "{hi}");
        assert_eq!(
            y_bounds(Unit::Ratio, 1.0, f64::NAN, f64::INFINITY),
            Some((0.0, 1.0))
        );
        let score = SeriesInfo {
            id: SeriesId(9),
            desc: perfy_model::metrics::desc(
                "label.score.cpu_all",
                EntityKey::cpu_package(0),
                perfy_model::metrics::rows("label.score.cpu_all")
                    .next()
                    .expect("catalogued")
                    .source,
            )
            .expect("catalogued"),
            domain: crate::ui::model::Domain::Cpu,
            metric_label: "CPU (all cores) score".to_owned(),
            entity_label: "CPU package 0".to_owned(),
        };
        let load = info(1);
        assert_eq!(
            units(&[&load, &score]),
            [(Unit::Ratio, Reading::Plain), (Unit::Ratio, Reading::Score)]
        );
        let mut data = answer(&[1]);
        data.envelopes.insert(
            SeriesId(9),
            SeriesEnvelope {
                id: SeriesId(9),
                columns: answer(&[1]).envelopes[&SeriesId(1)].columns.clone(),
                gaps: Vec::new(),
            },
        );
        let (scale, dual) = chart_axes(&[&load, &score], &data);
        let dual = dual.expect("two axes");
        assert_eq!(scale.symbol, "%");
        assert_eq!(
            (dual.right_scale.factor, dual.right_scale.symbol),
            (1.0, "")
        );
        assert_eq!((dual.right.start, dual.right.end()), (0.0, 1.0));
        let [left, right] = axis_keys(&scale, &dual, [unit_key(&load), unit_key(&score)]);
        assert_eq!(left.value(), "% (solid lines)");
        assert_eq!(right.value(), "score (dashed lines)");
    }

    /// BC-261: the CPU temperatures chart with its HTC limit of 95 °C: the limit lies inside the plot, under its
    /// top, not on the frame; on a chart with two units too.
    #[test]
    fn a_limit_on_a_multiple_of_5_lies_inside_the_temperature_bounds() {
        let (lo, hi) = y_bounds(Unit::Celsius, 1.0, 56.2, 95.0).expect("bounds");
        assert!(lo < 56.2 && 95.0 < hi, "{lo} to {hi}");
        for max in [90.0, 95.0, 100.0] {
            let axis = shared_axis(Unit::Celsius, 1.0, 50.0, max);
            assert!(max < axis.end(), "{max}: {axis:?}");
        }
    }

    /// UIR-27: the live tail starts at the answer's end and breaks where samples are missing.
    #[test]
    fn the_live_tail_starts_after_the_answer_and_breaks_at_holes() {
        let s = |s: i64| s * 1_000_000;
        let live = Live {
            last: None,
            ring: [(s(0), 0.1), (s(1), 0.2), (s(2), 0.3), (s(10), 0.4)]
                .into_iter()
                .collect(),
            period_us: Some(s(1)),
        };
        let tail = live_tail(&live, Timestamp::from_micros(s(1)), Map::factor(100.0));
        let points: Vec<Vec<(f64, f64)>> = tail
            .iter()
            .map(|seg| {
                seg.iter()
                    .map(|p| (p.x, (p.y * 10.0).round() / 10.0))
                    .collect()
            })
            .collect();
        assert_eq!(points, [vec![(1.0, 20.0), (2.0, 30.0)], vec![(10.0, 40.0)]]);
        assert!(live_tail(&live, Timestamp::from_micros(s(11)), Map::factor(100.0)).is_empty());
    }

    /// A hidden series is left out and the others keep the colour of their position.
    #[test]
    fn hiding_a_series_keeps_the_colours_of_the_others() {
        let infos = [info(1), info(2)];
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let data = answer(&[1, 2]);
        let hidden: BTreeSet<SeriesId> = [SeriesId(1)].into_iter().collect();
        let lines = answer_lines(&data, 100.0);
        let visuals = egui::Visuals::light();
        let series = chart_series(&refs, &lines, &hidden, &visuals);
        assert_eq!(series.len(), 1);
        assert_eq!(
            series[0].style.colour,
            legend_rows(&refs, &visuals)[1].colour
        );
    }

    /// Series `ids` over 10 columns of 1 s, each with the value `10 * id` % in column 4.
    fn ranked(ids: &[u32]) -> HistoryData {
        let mut data = answer(&[]);
        for &id in ids {
            let v = 0.1 * id as f32;
            data.envelopes.insert(
                SeriesId(id),
                SeriesEnvelope {
                    id: SeriesId(id),
                    columns: vec![Column {
                        index: 4,
                        first: v,
                        min: v,
                        max: v,
                        last: v,
                    }],
                    gaps: Vec::new(),
                },
            );
        }
        data
    }

    /// UIR-14: the tooltip lists the five highest values at the cursor, highest first; columns without samples
    /// are left out.
    #[test]
    fn the_tooltip_lists_the_five_highest_values_at_the_cursor() {
        let infos: Vec<SeriesInfo> = (1..=7).map(info).collect();
        let refs: Vec<&SeriesInfo> = infos.iter().collect();
        let data = ranked(&[1, 2, 3, 4, 5, 6, 7]);
        let p = FormatProfile::day_first();
        let top = top_at(&data, &refs, Timestamp::from_micros(4_500_000), &p);
        let captions: Vec<&str> = top.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(
            captions,
            [
                "Series 7: Load",
                "Series 6: Load",
                "Series 5: Load",
                "Series 4: Load",
                "Series 3: Load"
            ]
        );
        assert_eq!(top[0].1, "70,0\u{a0}%");
        assert!(top_at(&data, &refs, Timestamp::from_micros(5_500_000), &p).is_empty());
    }

    /// UIR-14: the cursor time has the date only when the range spans more than one local day.
    #[test]
    fn the_cursor_time_has_the_date_when_the_range_spans_days() {
        let p = FormatProfile::day_first();
        let t = Timestamp::from_micros(1_790_000_000_000_000);
        let hour = |h: i64| t.checked_add_micros(h * 3_600_000_000).expect("in range");
        assert_eq!(cursor_label(&p, t, (t, t)), p.time(t));
        assert_eq!(cursor_label(&p, t, (hour(-48), t)), p.date_time(t));
    }

    /// UIR-14: on a chart of more than five lines, the hover tooltip lists the five highest values at the cursor
    /// as named values; a chart of five lines or fewer has no such tooltip.
    #[test]
    fn a_chart_of_more_than_five_lines_shows_the_highest_at_the_cursor() {
        use crate::ui::app::{App, AppConfig};
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let trace =
            perfy_replay::trace::Trace::read(
                &include_bytes!(
                    "../../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace"
                )[..],
            )
            .expect("the trace reads");
        let trace = crate::ui::fixture::overlay(trace).expect("the fixture overlays the trace");
        let end = trace.frames.last().expect("frames").tick;
        let mut app = App::new(AppConfig {
            feed: Box::new(crate::ui::source::session::InlineFeed::new(
                crate::ui::source::trace::TraceSource::new(trace),
            )),
            clock: std::sync::Arc::new(perfy_model::time::ManualClock::new(end)),
            zone: crate::ui::tz::TimeZone::by_windows_name("W. Europe Standard Time"),
            prefs_store: None,
            prefs: crate::ui::prefs::Prefs::default(),
            local: Box::new(crate::ui::local::FixedLocal::default()),
            endpoint: None,
            reconnector: None,
        });
        app.poll();
        // The fixture's temperatures: about ten series sampled every second or two.
        let hot: Vec<SeriesId> = app
            .model
            .series
            .values()
            .filter(|s| s.desc.unit == Unit::Celsius)
            .map(|s| s.id)
            .collect();
        assert!(hot.len() > TOOLTIP_ABOVE + 1, "{}", hot.len());
        app.history.charts = vec![
            super::super::Chart::of(hot),
            super::super::Chart::of(vec![
                app.model.series_of("cpu.busy").next().expect("cpu.busy").id,
            ]),
        ];
        app.history.defaults_set = true;
        app.page = crate::ui::app::Page::History;
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280.0, 900.0))
            .with_pixels_per_point(1.0)
            .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
        h.run();
        // The last 80 s of the trace, so that the data fills the plot; then the pointer moves 1 point at a time
        // from x = 600 (inside the window), until the cursor meets a column with samples.
        let from = end.checked_add_micros(-80_000_000).expect("in range");
        h.state_mut()
            .history
            .apply_view(ViewChange::Select { from, to: end }, 1.0);
        h.run();
        h.run();
        let hover = |h: &mut Harness<'_, App>, index: usize| {
            let t = egui_plot::PlotMemory::load(&h.ctx, plot_id(index))
                .expect("plot memory")
                .transform();
            for dx in 0..40u8 {
                let p = egui::pos2(600.0 + f32::from(dx), t.frame().center().y);
                h.event(egui::Event::PointerMoved(p));
                h.run_steps(2);
                if h.query_by_label("Measurements cursor top 1").is_some() {
                    return Some(
                        h.query_all_by_label_contains("Measurements cursor top ")
                            .count(),
                    );
                }
            }
            None
        };
        let count = hover(&mut h, 0).expect("a tooltip on the temperature chart");
        assert!((1..=5).contains(&count), "{count}");
        // The CPU load chart has one line: no tooltip anywhere on it.
        assert_eq!(hover(&mut h, 1), None);
    }
}
