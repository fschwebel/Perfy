//! One History chart: the series' line segments between gaps, their min-max bands and the shaded gaps. The legend
//! table under the chart (`legend::table`, UIR-14) names the series; the plot has no legend of its own (UIR-03).
//!
//! A series' line and band are drawn in the colour of its legend row: both come from [`series_style`], so a swatch
//! always matches its line. The plot's former in-plot legend merged the line and the band of one series, which
//! shared one name, into one entry and dropped its colour (UIF-04, BC-165).
//!
//! The plot stands in the page's time column (item 293, `column`): after the left gutter, before the right one, so
//! that one time stands at one x on every chart. The chart labels its value axes in the gutters itself, as egui_plot
//! labels them ([`paint_axes`]); the marks it will label are also given to the column ([`marks_of`]).

use super::axis::{
    SharedAxis, VALUE_LABEL_SHOWN, dual_spacer, from_zero, least_marks, least_reach,
    right_formatter, shared_axis, temperature_bounds, time_spacer, value_spacer, x_formatter, x_of,
    y_formatter,
};
use super::column::{ChartMarks, TimeColumn};
use super::defaults;
use super::legend::{self, LegendRow, in_sentence};
use super::{HistoryData, ViewChange};
use crate::ui::format::{DisplayScale, FormatProfile, display_scale};
use crate::ui::model::{Live, SeriesInfo};
use crate::ui::palette::{self, Dash};
use crate::ui::widgets;
use eframe::egui;
use egui_plot::{
    FilledArea, GridInput, GridMark, Line, Plot, PlotPoint, PlotPoints, PlotTransform, PlotUi,
};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_wire::ui::{Gap, SeriesEnvelope};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The narrowest a value axis is drawn, in points.
pub(super) const AXIS_MIN: f32 = 64.0;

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

/// The column of an answer that holds time `t`, as the store places a sample in its envelope (`m4::M4Builder`,
/// `floor((t - from) * px / span)`); -1 before the range, `px` at or after its end.
fn time_column(data: &HistoryData, t: Timestamp) -> i64 {
    let span = i128::from(data.to.micros()) - i128::from(data.from.micros());
    let offset = i128::from(t.micros()) - i128::from(data.from.micros());
    if offset < 0 {
        -1
    } else if offset >= span || span <= 0 {
        i64::from(data.px)
    } else {
        i64::try_from(offset * i128::from(data.px) / span).unwrap_or(i64::from(data.px))
    }
}

/// Whether one of `gaps` lies between the columns `previous` and `here` of an answer, so that the line and the band
/// break between them: the gap starts in `previous` or after it, ends in `here` or before it, and its two ends lie in
/// different columns (a gap inside one column lies between that column's own samples). A gap holds no sample, so the
/// samples of `previous` lie before it and those of `here` after it. BC-3500: the test compared the middle of
/// `previous` with the gap's exact start, so a column whose sample lay in the left half of it (a lone tick between two
/// raw gaps, BC-3499) kept its line to the next column across the gap after it.
pub(super) fn gap_between<'a>(
    data: &HistoryData,
    gaps: impl IntoIterator<Item = &'a Gap>,
    previous: u16,
    here: u16,
) -> bool {
    let (p, h) = (i64::from(previous), i64::from(here));
    gaps.into_iter().any(|g| {
        let (a, b) = (time_column(data, g.from), time_column(data, g.to));
        p <= a && a < b && b <= h
    })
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

    /// The plot y of stored value `v`, within [`PLOT_LIMIT`] (a NaN stays one: the line breaks there,
    /// [`push_point`]).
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
    /// One of the units is a saturation score (D3), whose axis ends at 1: the plot keeps room above it
    /// ([`SCORE_ROOM`]).
    pub score: bool,
}

/// The room a chart of saturation scores keeps above its axis's top, as a share of its height (item 291, BC-261): a
/// score of exactly 1.00 is drawn under the plot's top frame, not on it.
pub(super) const SCORE_ROOM: f64 = 0.05;

/// Whether `full`, the display value of a stored 1 of a ratio, is a saturation score's (D3: 1, where a load reads
/// 100 %).
fn is_score_full(full: f64) -> bool {
    (full - 1.0).abs() < 1e-12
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
        left: shared_axis(left_unit.desc.unit, scale.factor, scale.decimals, lo1, hi1),
        right: shared_axis(
            right_unit.desc.unit,
            right_scale.factor,
            right_scale.decimals,
            lo2,
            hi2,
        ),
        right_scale,
        score: [left_unit, right_unit]
            .iter()
            .any(|u| crate::ui::format::is_score(u.metric())),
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
    // The previous column: a gap lies between it and this column (also when its value is NaN).
    let mut previous: Option<u16> = None;
    for c in &env.columns {
        let x = column_x(data, c.index);
        let in_gap = previous.is_some_and(|p| gap_between(data, &env.gaps, p, c.index));
        previous = Some(c.index);
        if in_gap {
            segments.push(Vec::new());
            bands.push((Vec::new(), Vec::new(), Vec::new()));
        }
        push_point(&mut segments, x, map.y(f64::from(c.last)));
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

/// Adds the point (`x`, `y`) to the last of `segments`, or, when either is not finite, breaks the line there: the
/// next point starts a new segment. egui_plot 0.38 compares the screen positions of a line's points, which a debug
/// assertion of emath refuses for a NaN, and a NaN point drew nothing anyway (a NaN reading, or a value `Map::y`
/// cannot map).
fn push_point(segments: &mut Segments, x: f64, y: f64) {
    if x.is_finite() && y.is_finite() {
        if let Some(s) = segments.last_mut() {
            s.push(PlotPoint::new(x, y));
        } else {
            segments.push(vec![PlotPoint::new(x, y)]);
        }
    } else if segments.last().is_none_or(|s| !s.is_empty()) {
        segments.push(Vec::new());
    }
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

/// What an ordinary chart derives from an answer, kept per answer (UIR-38): its axes ([`chart_axes`]), the map of
/// each series onto them and the lines through those maps.
struct KeptLines {
    request: u64,
    scale: DisplayScale,
    dual: Option<DualAxis>,
    maps: BTreeMap<SeriesId, Map>,
    lines: AnswerLines,
}

impl KeptLines {
    /// The map of series `id` onto the chart's axes; the first unit's factor for a series without one.
    fn map_of(&self, id: SeriesId) -> Map {
        self.maps
            .get(&id)
            .copied()
            .unwrap_or(Map::factor(self.scale.factor))
    }
}

/// What chart `index` derives from `data` for its series `infos`: kept in egui's memory under the chart and derived
/// again only for another answer (a new request id), so that a frame borrows the lines instead of copying every
/// point and does not go through every column for the axes (UIR-38). The axes and maps follow from the answer and the
/// chart's series, which are the answer's key; the page's time column reads them too (item 293).
fn kept_lines(
    ctx: &egui::Context,
    index: usize,
    infos: &[&SeriesInfo],
    data: &HistoryData,
) -> Arc<KeptLines> {
    let id = plot_id(index).with("lines");
    if let Some(kept) = ctx.data(|m| m.get_temp::<Arc<KeptLines>>(id))
        && kept.request == data.request
    {
        return kept;
    }
    let (scale, dual) = chart_axes(infos, data);
    let maps = maps(infos, &scale, dual.as_ref());
    let kept = Arc::new(KeptLines {
        request: data.request,
        lines: mapped_lines(data, &maps, Map::factor(1.0)),
        scale,
        dual,
        maps,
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
        push_point(&mut segments, t as f64 / 1e6, map.y(v));
        previous = Some(t);
    }
    segments.retain(|s| !s.is_empty());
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
    egui::Id::unique(("history-chart", index))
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

/// The id source of a series' line items on a plot, by which the plot reports the line under the pointer:
/// `Line::id` hashes it into the item's [`egui_plot::ItemId`], and [`line_item`] gives the same id.
fn line_id(id: SeriesId) -> (&'static str, u32) {
    ("history-line", id.0)
}

/// The [`egui_plot::ItemId`] of a series' line items (see [`line_id`]).
fn line_item(id: SeriesId) -> egui_plot::ItemId {
    egui_plot::ItemId::new(line_id(id))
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
/// of it (UIR-15, in display units); a chart of saturation scores keeps [`SCORE_ROOM`] of its height above that top,
/// so that a score of exactly 1.00 is not drawn on the plot's frame (item 291, BC-261).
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
        let room = if is_score_full(full) {
            top * SCORE_ROOM
        } else {
            0.0
        };
        return Some((0.0, top + room));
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

/// The least and greatest value `series` draw for chart `index`'s answer `request` ([`drawn_range`]), kept in egui's
/// memory while the answer and the series drawn stay (a legend click hides one, the CPU band is hidden), so that
/// neither [`plot`] nor the page's time column goes through every point at each frame (UIR-38).
fn kept_drawn_range(
    ctx: &egui::Context,
    index: usize,
    request: u64,
    series: &[ChartSeries<'_>],
) -> (f64, f64) {
    type Shape = Vec<(Option<u32>, usize, usize)>;
    let shape: Shape = series
        .iter()
        .map(|s| (s.id.map(|id| id.0), s.segments.len(), s.bands.len()))
        .collect();
    let id = plot_id(index).with("drawn range");
    if let Some(kept) = ctx.data(|d| d.get_temp::<Arc<(u64, Shape, (f64, f64))>>(id))
        && kept.0 == request
        && kept.1 == shape
    {
        return kept.2;
    }
    let range = drawn_range(series);
    ctx.data_mut(|d| d.insert_temp(id, Arc::new((request, shape, range))));
    range
}

/// The live samples of `series` after the answer's end while the range follows live data ([`live_tail`]), with the
/// style, name and id of their series.
fn live_tails(
    view: &ChartView<'_>,
    series: &[ChartSeries<'_>],
    map_of: &dyn Fn(SeriesId) -> Map,
) -> Vec<(Style, String, SeriesId, Segments)> {
    view.live.map_or_else(Vec::new, |live| {
        series
            .iter()
            .filter_map(|s| {
                let id = s.id?;
                let tail = live_tail(live.get(&id)?, view.data.to, map_of(id));
                (!tail.is_empty()).then(|| (s.style, s.name.clone(), id, tail))
            })
            .collect()
    })
}

/// The least and greatest value of live `tails`; `None` without a tail.
fn tails_range(tails: &[(Style, String, SeriesId, Segments)]) -> Option<(f64, f64)> {
    (!tails.is_empty()).then(|| {
        tails
            .iter()
            .flat_map(|t| t.3.iter().flatten())
            .map(|p| p.y)
            .filter(|v| v.is_finite())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                (a.min(v), b.max(v))
            })
    })
}

/// egui_plot's spacing of a value axis's labelled marks, in points (`AxisHints::label_spacing` of a y axis): marks
/// closer than the first have no label, a label between the two is faded. The first is the one `axis::value_grid`
/// steps down to for a second mark ([`VALUE_LABEL_SHOWN`]).
const LABEL_SPACING: (f32, f32) = (VALUE_LABEL_SHOWN as f32, 30.0);

/// egui_plot's least grid spacing (`Plot::grid_spacing`), in points: the value span it gives a spacer is this many
/// points' worth.
const GRID_SPACING: f64 = 8.0;

/// egui_plot's least height of the time axis under a plot (`AxisHints::min_thickness` of an x axis), in points.
const TIME_AXIS_MIN: f32 = 14.0;

/// egui_plot's margin around automatic bounds, as a share of their height (`Plot::set_margin_fraction`).
const AUTO_MARGIN: f32 = 0.05;

/// A labelled mark of a value axis: its value, its text, and how far apart its marks stand, in points.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct AxisMark {
    pub value: f64,
    pub text: String,
    pub spacing: f32,
}

/// The labelled marks of a value axis showing `lo` to `hi` on a plot `height` points high, as egui_plot 0.38.0 labels
/// them (`AxisWidget::add_tick_labels`): the marks `grid` gives for the bounds and the value span of 8 points, those
/// standing more than 20 points apart, written by `format` (an empty text is no label). None without a finite span
/// or a positive height.
pub(super) fn labelled_marks(
    (lo, hi): (f64, f64),
    height: f32,
    grid: &dyn Fn(GridInput) -> Vec<GridMark>,
    format: &dyn Fn(GridMark) -> String,
) -> Vec<AxisMark> {
    let span = hi - lo;
    if !(span.is_finite() && span > 0.0 && height.is_finite() && height > 0.0) {
        return Vec::new();
    }
    // As `PlotTransform::dpos_dvalue_y` and `dvalue_dpos` give them.
    let dpos = -f64::from(height) / span;
    let input = GridInput {
        bounds: (lo, hi),
        base_step_size: (1.0 / dpos).abs() * GRID_SPACING,
    };
    grid(input)
        .into_iter()
        .filter_map(|mark| {
            let spacing = (dpos * mark.step_size).abs() as f32;
            if spacing.is_nan() || spacing <= LABEL_SPACING.0 {
                return None;
            }
            let text = format(mark);
            (!text.is_empty()).then_some(AxisMark {
                value: mark.value,
                text,
                spacing,
            })
        })
        .collect()
}

/// How a chart's value axis is bounded (UIR-15, UIR-16, UIR-30, LA-02): fixed bounds, or egui_plot's automatic ones
/// around what the chart draws, with the values they include.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ValueBounds {
    pub fixed: Option<(f64, f64)>,
    /// What automatic bounds include: 0 for a unit that starts at zero and for an empty chart, 1 for an empty chart,
    /// and, when the bounds would otherwise hold fewer than two marks of the axis's least step, its multiples around
    /// the drawn values (item 314, [`value_bounds`]): around values that move by less than the step, and by up to
    /// almost two of it (1.1001 to 1.1019 V reach 1.100 and 1.102 V).
    pub include: [Option<f64>; 4],
}

/// The value bounds of a chart whose first unit is `unit`, a stored 1 of it shown as `full`, its marks written with
/// `decimals` (its display scale's), whose axes are `dual`, whose series draw from `min` to `max` (lines and bands) and
/// whose live samples span `tails`, on a plot spanning `span` seconds: a chart with two units has both axes fixed to
/// their shared grid (UIR-30), with [`SCORE_ROOM`] above it when one of them reads saturation scores; ratios and
/// temperatures are fixed ([`y_bounds`]); a chart with nothing to draw has a 0-based axis (LA-02), not egui_plot's
/// default symmetric one around 0 ("-250 fps" for a frame rate). Automatic bounds that would hold fewer than two marks
/// of the axis's least step reach the step's multiples around the drawn values (`axis::least_reach`, item 314): the
/// axis marks no step finer than its unit's last decimal (`axis::value_grid`), and a voltage that moves by 0.4 mV is
/// drawn between "1,100 V" and "1,101 V", not over the whole plot with no mark. A flat line on an axis that does not
/// start at zero reaches a step either side of its value (a flat 1.2 V between 1.199 and 1.201 V, item 525), where
/// egui_plot widens it by the time span (about -449 to 451 V over 15 minutes). Bounds of no height at their magnitude
/// (an absurd reading of 1e30 in every column, where egui_plot's widening by the time span is lost) are fixed a
/// millionth of their magnitude either side instead: egui_plot takes them for invalid and its debug build asserts
/// (BC-2962).
pub(super) fn value_bounds(
    unit: Unit,
    full: f64,
    decimals: usize,
    dual: Option<&DualAxis>,
    (min, max): (f64, f64),
    tails: Option<(f64, f64)>,
    span: f64,
) -> ValueBounds {
    let fixed = dual.map_or_else(
        || y_bounds(unit, full, min, max),
        |d| {
            // Item 291: room above the shared top when one of the axes reads saturation scores.
            let room = if d.score {
                (d.left.end() - d.left.start) * SCORE_ROOM
            } else {
                0.0
            };
            Some((d.left.start, d.left.end() + room))
        },
    );
    let empty = fixed.is_none() && !(min.is_finite() && max.is_finite()) && tails.is_none();
    let zero = (empty || from_zero(unit)) && dual.is_none();
    let mut bounds = ValueBounds {
        fixed,
        include: [zero.then_some(0.0), empty.then_some(1.0), None, None],
    };
    let drawn = tails.map_or((min, max), |(a, b)| (min.min(a), max.max(b)));
    if fixed.is_none() {
        let (lo, hi) = shown_bounds(&bounds, drawn, span);
        // A flat line on an axis that does not start at zero is widened by egui_plot to the time span, far from its
        // value: it reaches a step either side instead (item 525).
        let flat = !zero && drawn.0 == drawn.1;
        if (flat || least_marks(lo, hi, decimals) < 2)
            && let Some((below, above)) = least_reach(drawn.0, drawn.1, decimals)
        {
            bounds.include[2] = Some(below);
            bounds.include[3] = Some(above);
        }
    }
    let (lo, hi) = shown_bounds(&bounds, drawn, span);
    if hi > lo {
        return bounds;
    }
    let middle = finite_bound(lo / 2.0 + hi / 2.0);
    let pad = (middle.abs() * 1e-6).max(1.0);
    ValueBounds {
        fixed: Some((finite_bound(middle - pad), finite_bound(middle + pad))),
        include: [None; 4],
    }
}

/// A bound kept finite as egui_plot keeps it (`PlotBounds::clamp_to_finite`): within the finite floats, NaN as 0.
fn finite_bound(v: f64) -> f64 {
    let v = v.clamp(f64::MIN, f64::MAX);
    if v.is_nan() { 0.0 } else { v }
}

/// The value bounds egui_plot 0.38.0 shows for `bounds` around drawn values from `min` to `max` (lines, bands and
/// live samples) on a plot spanning `span` seconds: fixed bounds as set; automatic ones as `Plot::compute_bounds`
/// makes them (the included values and the drawn ones, 5 % of their height added on each side, kept finite); then
/// as `PlotTransform::new` takes them (not finite: -1 to 1; no height: as high as the time span is wide, around
/// their middle).
pub(super) fn shown_bounds(bounds: &ValueBounds, (min, max): (f64, f64), span: f64) -> (f64, f64) {
    let (lo, hi) = match bounds.fixed {
        Some(fixed) => fixed,
        None => {
            let (mut lo, mut hi) = bounds
                .include
                .iter()
                .flatten()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                    (a.min(*v), b.max(*v))
                });
            lo = lo.min(min);
            hi = hi.max(max);
            let pad = f64::from(AUTO_MARGIN) * (hi - lo).max(0.0);
            if pad.is_finite() {
                lo = finite_bound(lo - pad);
                hi = finite_bound(hi + pad);
            }
            (lo, hi)
        }
    };
    if !(lo.is_finite() && hi.is_finite()) {
        return (-1.0, 1.0);
    }
    if hi - lo <= 0.0 {
        let middle = (lo + hi) / 2.0;
        let height = if span.is_finite() && span > 0.0 {
            span
        } else {
            1.0
        };
        return (middle - height / 2.0, middle + height / 2.0);
    }
    (lo, hi)
}

/// The heights egui_plot can give the plot of a chart `height` points high, under its time axis: the axis takes 14
/// points until its labels (`label` points high) are measured in a frame where the plot is in view, then their
/// height; outside the visible area it measures nothing, so that a chart scrolled into view starts at the first.
pub(super) fn plot_heights(height: f32, label: f32) -> [f32; 2] {
    [height - TIME_AXIS_MIN, height - TIME_AXIS_MIN.max(label)]
}

/// The height of a label of a time or value axis (the body font), in points.
pub(super) fn label_height(ui: &egui::Ui) -> f32 {
    ui.painter()
        .layout_no_wrap(
            "0".to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            egui::Color32::WHITE,
        )
        .size()
        .y
}

/// The grid of a chart's value axis: its two units' shared grid (UIR-30), else the 1-2-2.5-5 marks of its bounds on
/// steps its unit's `decimals` write (`axis::value_grid`, item 314).
fn value_grid_of(
    dual: Option<&DualAxis>,
    decimals: usize,
) -> Box<dyn Fn(GridInput) -> Vec<GridMark>> {
    match dual {
        Some(d) => Box::new(dual_spacer(d.left)),
        None => Box::new(value_spacer(decimals)),
    }
}

/// The value marks chart `view`'s axes will label, left and (with two units) right, for the page's time column (item
/// 293): as [`plot`] bounds its value axis ([`value_bounds`], [`shown_bounds`]) around the values `series` draw and
/// their live samples, and as [`paint_axes`] labels it, at each height egui_plot can give its plot ([`plot_heights`];
/// `label` is the height of an axis label).
pub(super) fn marks_of(
    ctx: &egui::Context,
    view: &ChartView<'_>,
    series: &[ChartSeries<'_>],
    scale: &DisplayScale,
    dual: Option<&DualAxis>,
    map_of: &dyn Fn(SeriesId) -> Map,
    label: f32,
) -> ChartMarks {
    let first_unit = view.infos.first().map_or(Unit::Count, |f| f.desc.unit);
    let drawn = kept_drawn_range(ctx, view.index, view.data.request, series);
    let tails = tails_range(&live_tails(view, series, map_of));
    let span = x_of(view.range.1) - x_of(view.range.0);
    let bounds = value_bounds(
        first_unit,
        scale.factor,
        scale.decimals,
        dual,
        drawn,
        tails,
        span,
    );
    let all = tails.map_or(drawn, |(a, b)| (drawn.0.min(a), drawn.1.max(b)));
    let range = shown_bounds(&bounds, all, span);
    let grid = value_grid_of(dual, scale.decimals);
    let left = y_formatter(view.profile.clone(), scale.symbol, scale.decimals);
    let right = dual.map(|d| {
        let right = &d.right_scale;
        right_formatter(
            view.profile.clone(),
            right.symbol,
            right.decimals,
            d.left,
            d.right,
        )
    });
    let mut marks = ChartMarks {
        left: Vec::new(),
        right: right.as_ref().map(|_| Vec::new()),
    };
    for height in plot_heights(view.height, label) {
        let shown = range.0..=range.1;
        marks
            .left
            .extend(labelled_marks(range, height, &grid, &|m| left(m, &shown)));
        if let (Some(format), Some(out)) = (&right, marks.right.as_mut()) {
            out.extend(labelled_marks(range, height, &grid, &|m| format(m, &shown)));
        }
    }
    marks
}

/// Paints the labelled `marks` of a value axis beside the plot of `transform` (item 293) as egui_plot labels them: in
/// the body font and the text colour, faded while their marks stand 20 to 30 points apart, centred on their mark, 4
/// points from the frame, right-aligned before it (`right` false) or after it; a mark whose label is higher than the
/// spacing of the marks has none; nothing is painted outside `gutter`.
fn paint_marks(
    ui: &egui::Ui,
    transform: &PlotTransform,
    marks: &[AxisMark],
    right: bool,
    gutter: egui::Rect,
) {
    let frame = *transform.frame();
    let painter = ui
        .painter()
        .with_clip_rect(gutter.intersect(ui.clip_rect()));
    let font = egui::TextStyle::Body.resolve(ui.style());
    for mark in marks {
        let strength =
            egui::emath::remap_clamp(mark.spacing, LABEL_SPACING.0..=LABEL_SPACING.1, 0.0..=1.0);
        let colour = ui.visuals().text_color().gamma_multiply(strength.sqrt());
        let galley = painter.layout_no_wrap(mark.text.clone(), font.clone(), colour);
        let size = galley.size();
        if mark.spacing < size.y {
            continue;
        }
        let y = transform
            .position_from_point(&PlotPoint::new(0.0, mark.value))
            .y;
        let x = if right {
            frame.right() + MARK_MARGIN
        } else {
            frame.left() - MARK_MARGIN - size.x
        };
        painter.galley(egui::pos2(x, y - size.y / 2.0), galley, colour);
    }
}

/// Paints chart `view`'s value marks in the gutters of its row (item 293), from the bounds and height of the plot of
/// `transform`: the left axis between `left` (the row's start) and the frame, the right axis of a chart with two
/// units after it.
fn paint_axes(
    ui: &egui::Ui,
    view: &ChartView<'_>,
    transform: &PlotTransform,
    scale: &DisplayScale,
    dual: Option<&DualAxis>,
    left: f32,
) {
    let frame = *transform.frame();
    let bounds = transform.bounds();
    let range = (bounds.min()[1], bounds.max()[1]);
    let shown = range.0..=range.1;
    let grid = value_grid_of(dual, scale.decimals);
    let rows = frame
        .y_range()
        .expand(ui.text_style_height(&egui::TextStyle::Body));
    let format = y_formatter(view.profile.clone(), scale.symbol, scale.decimals);
    let marks = labelled_marks(range, frame.height(), &grid, &|m| format(m, &shown));
    let gutter = egui::Rect::from_x_y_ranges(left..=frame.left(), rows);
    paint_marks(ui, transform, &marks, false, gutter);
    if let Some(d) = dual {
        let right = &d.right_scale;
        let format = right_formatter(
            view.profile.clone(),
            right.symbol,
            right.decimals,
            d.left,
            d.right,
        );
        let marks = labelled_marks(range, frame.height(), &grid, &|m| format(m, &shown));
        let gutter =
            egui::Rect::from_x_y_ranges(frame.right()..=frame.right() + view.column.right, rows);
        paint_marks(ui, transform, &marks, true, gutter);
    }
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
    /// Whether `cursor` was placed from Bottlenecks and holds while the pointer rests (SD10, BC-2968): the pointer is
    /// no cursor, so that a pointer left where a button of the other page was does not move it; no crosshair, hover
    /// label or tooltip is drawn under it.
    pub held: bool,
    /// While the range follows live data: the live samples, drawn after the answer's end ([`live_tail`]).
    pub live: Option<&'a BTreeMap<SeriesId, Live>>,
    /// The page's time column (item 293): the gutters before and after the plot, the same on every chart.
    pub column: TimeColumn,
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
    let kept = kept_lines(ui.ctx(), view.index, view.infos, view.data);
    let (series, lines, units) = drawable(view, &kept, ui.visuals());
    let map_of = |id: SeriesId| kept.map_of(id);
    // UIR-30: a chart with two units keys its axes in a strip above the plot, placed once the plot's frame is known.
    // The keys take the strip's first line; the half line under them keeps them apart from the top mark's label,
    // which is centred on the plot's top edge.
    let strip = kept.dual.map(|_| {
        let line = key_line_height(ui);
        ui.allocate_space(egui::vec2(ui.available_width(), line * 1.5))
            .1
    });
    let (out, transform) = plot(
        ui,
        view,
        series,
        &kept.scale,
        &lines,
        kept.dual.as_ref(),
        &map_of,
    );
    if let (Some(d), Some(strip), [first, second, ..]) = (kept.dual, strip, units.as_slice()) {
        let keys = axis_keys(&kept.scale, &d, [*first, *second]);
        draw_axis_keys(ui, view, strip, *transform.frame(), keys);
    }
    out
}

/// What an ordinary chart draws from `kept`: the series of the units it takes, styled by [`styles`] (UIR-D14: a
/// further unit, which the picker refuses, is not drawn), the infos of its visible lines, and the units it takes.
fn drawable<'k, 'v>(
    view: &ChartView<'v>,
    kept: &'k KeptLines,
    visuals: &egui::Visuals,
) -> (Vec<ChartSeries<'k>>, Vec<&'v SeriesInfo>, Vec<UnitKey>) {
    let taken: Vec<UnitKey> = units(view.infos).into_iter().take(MAX_UNITS).collect();
    let series = chart_series(view.infos, &kept.lines, view.hidden, visuals)
        .into_iter()
        .filter(|s| {
            s.id.and_then(|id| view.infos.iter().find(|i| i.id == id))
                .is_some_and(|i| taken.contains(&unit_key(i)))
        })
        .collect();
    let lines = view
        .infos
        .iter()
        .copied()
        .filter(|i| !view.hidden.contains(&i.id) && taken.contains(&unit_key(i)))
        .collect();
    (series, lines, taken)
}

/// The value marks an ordinary chart's axes will label ([`marks_of`]), for the page's time column (item 293); `label`
/// is the height of an axis label ([`label_height`]).
pub(super) fn axis_marks(ui: &egui::Ui, view: &ChartView<'_>, label: f32) -> ChartMarks {
    let kept = kept_lines(ui.ctx(), view.index, view.infos, view.data);
    let (series, _, _) = drawable(view, &kept, ui.visuals());
    marks_of(
        ui.ctx(),
        view,
        &series,
        &kept.scale,
        kept.dual.as_ref(),
        &|id| kept.map_of(id),
        label,
    )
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
pub(super) const MARK_MARGIN: f32 = 4.0;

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
            let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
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
    // Item 585: the parts of no data inside the not-read spans of the chart's series are drawn as not read.
    let (gaps, not_read) = super::gaps::chart_shading(infos, data);
    let first_unit = infos.first().map_or(Unit::Count, |f| f.desc.unit);
    let (x0, x1) = (x_of(view.range.0), x_of(view.range.1));
    let long = x1 - x0 > 86_400.0;
    let drawn_values = kept_drawn_range(ui.ctx(), view.index, data.request, &series);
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
    let tails = live_tails(view, &series, map_of);
    // Fixed bounds (two units, ratios, temperatures) or egui_plot's automatic ones; LA-02: a chart with nothing to
    // draw has a 0-based axis, and its gap line says the range has no data.
    let bounds = value_bounds(
        first_unit,
        scale.factor,
        scale.decimals,
        dual,
        drawn_values,
        tails_range(&tails),
        x1 - x0,
    );
    let fixed_y = bounds.fixed;
    let mut plot = Plot::new(("history-chart", view.index)).id(plot_id(view.index));
    for v in bounds.include.into_iter().flatten() {
        plot = plot.include_y(v);
    }
    // Item 293: the plot stands in the page's time column, after the left gutter and before the right one (the room of
    // the right axis of the charts with two units, left empty by the others), and the chart labels its value axes in
    // the gutters itself (`paint_axes`): egui_plot sizes an axis from what it drew in view, so that a column shared
    // from it moved with scrolling (BC-601). The row takes the room offered, so that a table beside it starts after it.
    plot = plot
        .y_grid_spacer(value_grid_of(dual, scale.decimals))
        .show_axes([true, false]);
    let column = view.column;
    let row = egui::Rect::from_min_size(
        ui.available_rect_before_wrap().min,
        egui::vec2(ui.available_width().max(0.0), view.height),
    );
    let xs = column.plot_x(row.x_range());
    let width = xs.span().max(1.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(xs.min, row.top()),
        egui::vec2(width, view.height),
    );
    let response = ui
        .scope_builder(egui::UiBuilder::new().max_rect(row), |ui| {
            ui.expand_to_include_rect(row);
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                plot.width(width)
                    .height(view.height)
                    .link_axis(egui::Id::unique("history-x"), [true, false])
                    .link_cursor(egui::Id::unique("history-x"), [true, false])
                    .allow_zoom([true, false])
                    .allow_drag(false)
                    .allow_boxed_zoom(false)
                    .allow_scroll(false)
                    .allow_axis_zoom_drag(false)
                    .allow_double_click_reset(false)
                    .show_y(false)
                    .show_crosshair(!view.held)
                    .x_grid_spacer(time_spacer(profile.zone.clone()))
                    .x_axis_formatter(x_formatter(profile.clone(), long))
                    .show(ui, move |plot| {
                        // BC-2955: egui_plot keeps the value bounds in the plot's memory, keyed by the chart's place,
                        // and fixing them turns its value auto-bounds off for good; a chart without fixed bounds turns
                        // them on again at every frame, so that it fits its own values after the place held a chart
                        // with fixed bounds (a view chosen, a chart removed or moved, a series removed).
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
                    })
            })
            .inner
        })
        .inner;
    let transform = response.transform;
    paint_axes(ui, view, &transform, scale, dual, row.left());
    // The line under the pointer is emphasised at the next frame; the legend table may name a row instead. A pointer
    // at rest under a placed cursor is no pointer (SD10).
    let hovered = response
        .hovered_plot_item
        .filter(|_| !view.held)
        .and_then(|item| drawn.iter().copied().find(|id| line_item(*id) == item));
    set_emphasis(ui.ctx(), view.index, Pointer::Plot, hovered);
    // UIR-28: the intervals where all series lack data, by cause, over the plot.
    let x_on = |t: Timestamp| {
        transform
            .position_from_point(&PlotPoint::new(x_of(t), 0.0))
            .x
    };
    super::gaps::paint_all(ui, *transform.frame(), &gaps, x_on);
    super::gaps::paint_not_read(ui, *transform.frame(), &not_read, x_on);
    let r = &response.response;
    let hover = r
        .hover_pos()
        .filter(|_| !view.held)
        .map(|p| timestamp_of(transform.value_from_position(p).x));
    let label = hover.map(|t| cursor_label(profile, t, view.range));
    // LD-11: the cursor drawn where the pointer is not (`pinned`) is named by the chart's node as well.
    let pinned = view.cursor.filter(|_| view.pinned && hover.is_none());
    let named = label
        .clone()
        .or_else(|| pinned.map(|t| cursor_label(profile, t, view.range)));
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(
            egui::Role::Unknown,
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
        ui.label(format!(
            "Highest at {}",
            cursor_label(profile, t, (data.from, data.to))
        ));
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
    use super::super::axis::{honest, most_decimals};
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
            score: false,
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
                        held: false,
                        live: None,
                        column: TimeColumn::default(),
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
            not_read: Default::default(),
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
            not_read: Default::default(),
        };
        (data, env, gap)
    }

    /// Whether a band part has a column before `gap` and one after it.
    fn spans(part: &Band, gap: &Gap) -> bool {
        let (a, b) = (x_of(gap.from), x_of(gap.to));
        part.0.first().is_some_and(|x| *x < a) && part.0.last().is_some_and(|x| *x >= b)
    }

    /// Item 548 (BC-3499, BC-3500): a lone tick between two raw gaps that touch at it (the store keeps them apart)
    /// stands alone: the line breaks on both sides of its column, wherever the tick lies in that column. 20 columns
    /// of 1 s with ticks at 0.2 s, 1.2 s, the lone tick, and 15 s to 19 s. Before, the break test compared the middle of
    /// the previous column with the gap's start: a tick in the left half of its column (4.3 s) kept its line to 15 s,
    /// one in the right half (4.7 s) its line from 1 s.
    #[test]
    fn a_lone_column_between_two_touching_gaps_breaks_the_line_on_both_sides() {
        let us = |s: f64| Timestamp::from_micros((s * 1e6).round() as i64);
        for lone in [4.3, 4.7] {
            let gap = |from: f64, to: f64| Gap {
                from: us(from),
                to: us(to),
                reason: GapReason::Unknown,
            };
            let column = |index: u16| Column {
                index,
                first: 0.4,
                min: 0.4,
                max: 0.4,
                last: 0.4,
            };
            let env = SeriesEnvelope {
                id: SeriesId(1),
                columns: [0, 1, 4].into_iter().chain(15..20).map(column).collect(),
                gaps: vec![gap(1.2, lone), gap(lone, 15.0)],
            };
            let data = HistoryData {
                request: 1,
                from: us(0.0),
                to: us(20.0),
                px: 20,
                tier: Tier::Raw,
                envelopes: BTreeMap::new(),
                not_read: Default::default(),
            };
            let (segments, _) = envelope_lines(&env, &data, Map::factor(1.0));
            let xs: Vec<Vec<f64>> = segments
                .iter()
                .map(|s| s.iter().map(|p| p.x).collect())
                .collect();
            let x = |c: u16| column_x(&data, c);
            assert_eq!(
                xs,
                [
                    vec![x(0), x(1)],
                    vec![x(4)],
                    (15..20).map(x).collect::<Vec<_>>()
                ],
                "lone tick at {lone} s"
            );
        }
    }

    /// BC-3500: a gap inside one column (shorter than a column, between that column's own samples) does not break the
    /// line: the line from that column to the next crosses no time without data. 10 columns of 1 s, a gap from 4.6 s
    /// to 4.9 s; before, a gap in the right half of a column broke the line after it.
    #[test]
    fn a_gap_inside_one_column_does_not_break_the_line() {
        let us = |s: f64| Timestamp::from_micros((s * 1e6).round() as i64);
        let env = SeriesEnvelope {
            id: SeriesId(1),
            columns: (0..10u16)
                .map(|index| Column {
                    index,
                    first: 0.2,
                    min: 0.2,
                    max: 0.6,
                    last: 0.4,
                })
                .collect(),
            gaps: vec![Gap {
                from: us(4.6),
                to: us(4.9),
                reason: GapReason::Unknown,
            }],
        };
        let data = HistoryData {
            request: 1,
            from: us(0.0),
            to: us(10.0),
            px: 10,
            tier: Tier::Raw,
            envelopes: BTreeMap::new(),
            not_read: Default::default(),
        };
        let (segments, _) = envelope_lines(&env, &data, Map::factor(1.0));
        assert_eq!(segments.len(), 1, "{segments:?}");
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

    /// Item 352: a NaN value breaks the line where it stands and never reaches egui_plot as a point (egui_plot 0.38
    /// compares a line's point positions, which emath's debug assertion refuses for a NaN); the band still splits at
    /// the gap, also when the column before the gap is the NaN one.
    #[test]
    fn a_nan_value_breaks_the_line_without_a_nan_point() {
        let (data, mut env, gap) = gapped();
        for c in &mut env.columns {
            if c.index == 2 || c.index == 4 {
                c.last = f32::NAN;
            }
        }
        let (segments, bands) = envelope_lines(&env, &data, Map::factor(100.0));
        let xs: Vec<Vec<f64>> = segments
            .iter()
            .map(|s| s.iter().map(|p| p.x).collect())
            .collect();
        let x = |c: u16| column_x(&data, c);
        assert_eq!(
            xs,
            [
                vec![x(0), x(1)],
                vec![x(3)],
                (15..20).map(x).collect::<Vec<_>>()
            ]
        );
        assert!(segments.iter().flatten().all(|p| p.y.is_finite()));
        assert_eq!(bands.len(), 2, "{bands:?}");
        assert!(bands.iter().all(|part| !spans(part, &gap)), "{bands:?}");
    }

    /// Item 352: a NaN live sample breaks the live tail like a NaN column breaks the line.
    #[test]
    fn a_nan_live_sample_breaks_the_tail() {
        let s = |s: i64| s * 1_000_000;
        let live = Live {
            last: None,
            ring: [(s(0), 0.1), (s(1), f64::NAN), (s(2), 0.3), (s(3), 0.4)]
                .into_iter()
                .collect(),
            period_us: Some(s(1)),
            ..Default::default()
        };
        let tail = live_tail(&live, Timestamp::from_micros(s(0)), Map::factor(100.0));
        let xs: Vec<Vec<f64>> = tail
            .iter()
            .map(|seg| seg.iter().map(|p| p.x).collect())
            .collect();
        assert_eq!(xs, [vec![0.0], vec![2.0, 3.0]]);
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
                        held: false,
                        live: None,
                        column: TimeColumn::default(),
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
                not_read: Default::default(),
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
                // A gap lies between two neighbouring columns of a part when it starts in the first or after it,
                // and ends in the second or before it, in another column than its start (1 s per column here).
                for g in &gaps {
                    let column = |t: Timestamp| (t.micros() / 1_000_000).min(i64::from(px));
                    let (a, b) = (column(g.from), column(g.to));
                    let of_x = |x: f64| (x - 0.5).round() as i64;
                    if part
                        .0
                        .windows(2)
                        .any(|w| of_x(w[0]) <= a && a < b && b <= of_x(w[1]))
                    {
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
                    held: false,
                    live: None,
                    column: TimeColumn::default(),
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
    /// tenth, with 5 % of room above (item 291, BC-261: a score of exactly 1.00 lay on the plot's top frame); a score
    /// is a unit of its own beside a load in percent, so that a chart of both reads each on its axis, and keeps the
    /// room above their shared top.
    #[test]
    fn saturation_scores_are_bounded_from_0_to_1_on_an_axis_of_their_own() {
        assert_eq!(y_bounds(Unit::Ratio, 1.0, 0.1, 1.0), Some((0.0, 1.05)));
        let (lo, hi) = y_bounds(Unit::Ratio, 1.0, 0.0, 1.24).expect("bounds");
        assert_eq!(lo, 0.0);
        assert!((hi - 1.3 * 1.05).abs() < 1e-9, "{hi}");
        assert_eq!(
            y_bounds(Unit::Ratio, 1.0, f64::NAN, f64::INFINITY),
            Some((0.0, 1.05))
        );
        // A load in percent keeps 0-100 % (UIR-15).
        assert_eq!(y_bounds(Unit::Ratio, 100.0, 2.0, 100.0), Some((0.0, 100.0)));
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
        let bounds = value_bounds(
            Unit::Ratio,
            100.0,
            1,
            Some(&dual),
            (0.0, 100.0),
            None,
            900.0,
        );
        assert_eq!(bounds.fixed, Some((0.0, 105.0)));
        let plain = DualAxis {
            score: false,
            ..dual
        };
        let bounds = value_bounds(
            Unit::Ratio,
            100.0,
            1,
            Some(&plain),
            (0.0, 100.0),
            None,
            900.0,
        );
        assert_eq!(bounds.fixed, Some((0.0, 100.0)));
    }

    /// BC-261: the CPU temperatures chart with its HTC limit of 95 °C: the limit lies inside the plot, under its
    /// top, not on the frame; on a chart with two units too.
    #[test]
    fn a_limit_on_a_multiple_of_5_lies_inside_the_temperature_bounds() {
        let (lo, hi) = y_bounds(Unit::Celsius, 1.0, 56.2, 95.0).expect("bounds");
        assert!(lo < 56.2 && 95.0 < hi, "{lo} to {hi}");
        for max in [90.0, 95.0, 100.0] {
            let axis = shared_axis(Unit::Celsius, 1.0, 1, 50.0, max);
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
            ..Default::default()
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

    /// Item 293: the labelled marks of a value axis are those egui_plot labels: the marks of the grid more than 20
    /// points apart (0, 50 and 100 % on a plot of 153 points, not the lines every 10 %), with their spacing; none for
    /// bounds that are not finite or have no height, and a bounded number for absurd ones.
    #[test]
    fn the_labelled_marks_are_the_grid_marks_far_enough_apart() {
        let format = y_formatter(FormatProfile::en_us(), "%", 1);
        let grid = value_spacer(1);
        let marks = labelled_marks((0.0, 100.0), 153.0, &grid, &|m| format(m, &(0.0..=100.0)));
        let texts: Vec<&str> = marks.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["0\u{a0}%", "50\u{a0}%", "100\u{a0}%"]);
        assert!(
            marks.iter().all(|m| (m.spacing - 76.5).abs() < 1e-3),
            "{marks:?}"
        );
        for (bounds, height) in [
            ((f64::NAN, 1.0), 153.0),
            ((0.0, f64::INFINITY), 153.0),
            ((1.0, 1.0), 153.0),
            ((0.0, 1.0), 0.0),
            ((0.0, 1.0), f32::NAN),
        ] {
            assert!(
                labelled_marks(bounds, height, &grid, &|m| format(m, &(0.0..=1.0))).is_empty(),
                "{bounds:?} at {height}"
            );
        }
        let absurd = labelled_marks((-1e30, 1e30), 153.0, &grid, &|m| format(m, &(0.0..=1.0)));
        assert!(absurd.len() <= 5, "{absurd:?}");
    }

    /// Item 293: `shown_bounds` gives the value bounds egui_plot 0.38.0 shows. A plot drawn with the same line,
    /// included values and fixed bounds has them in its memory: automatic bounds with their 5 % margin, a line of no
    /// height widened by the time span, a line of NaN only, nothing drawn, fixed bounds, and (item 314) values that
    /// move by less than a millivolt with the least step's multiples around them.
    #[test]
    fn the_shown_bounds_are_those_egui_plot_shows() {
        let span = 900.0;
        let auto = |include: [Option<f64>; 4]| ValueBounds {
            fixed: None,
            include,
        };
        let cases: [(&str, ValueBounds, Vec<f64>); 8] = [
            (
                "watts from zero",
                auto([Some(0.0), None, None, None]),
                vec![3.0, 47.5, 90.0],
            ),
            ("volts", auto([None; 4]), vec![1.1, 1.25, 1.3]),
            (
                "flat at zero",
                auto([Some(0.0), None, None, None]),
                vec![0.0, 0.0],
            ),
            ("flat volts", auto([None; 4]), vec![1.2, 1.2]),
            (
                "nothing drawn",
                auto([Some(0.0), Some(1.0), None, None]),
                vec![],
            ),
            ("only NaN", auto([None; 4]), vec![f64::NAN, f64::NAN]),
            (
                "fixed",
                ValueBounds {
                    fixed: Some((55.0, 75.0)),
                    include: [None; 4],
                },
                vec![60.0, 70.0],
            ),
            (
                "volts within a millivolt",
                auto([None, None, Some(1.1), Some(1.101)]),
                vec![1.1004, 1.1006],
            ),
        ];
        for (name, bounds, values) in cases {
            let points: Vec<[f64; 2]> = values
                .iter()
                .enumerate()
                .map(|(i, v)| [i as f64 * 100.0, *v])
                .collect();
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(600.0, 300.0))
                .with_pixels_per_point(1.0)
                .build_ui(move |ui| {
                    let mut plot = Plot::new("bounds")
                        .id(egui::Id::unique("bounds"))
                        .height(170.0)
                        .show_axes([true, false]);
                    for v in bounds.include.into_iter().flatten() {
                        plot = plot.include_y(v);
                    }
                    let points = points.clone();
                    plot.show(ui, move |p| {
                        match bounds.fixed {
                            Some((lo, hi)) => p.set_plot_bounds_y(lo..=hi),
                            None => p.set_auto_bounds([false, true]),
                        }
                        p.set_plot_bounds_x(0.0..=span);
                        if !points.is_empty() {
                            p.line(Line::new("v", PlotPoints::from(points)));
                        }
                    });
                });
            h.step();
            h.step();
            let t = egui_plot::PlotMemory::load(&h.ctx, egui::Id::unique("bounds"))
                .expect("plot memory")
                .transform();
            let drawn = values
                .iter()
                .filter(|v| v.is_finite())
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                    (a.min(*v), b.max(*v))
                });
            assert_eq!(
                shown_bounds(&bounds, drawn, span),
                (t.bounds().min()[1], t.bounds().max()[1]),
                "{name}"
            );
        }
    }

    /// BC-2962 (item 293): values of no height at their magnitude (an absurd reading of 1e30 in every column, on a
    /// temperature chart's fixed bounds or on automatic ones) get bounds of a height, fixed a millionth of their
    /// magnitude either side, which egui_plot takes as valid; values with a height keep their bounds, and so does
    /// the flat 1e30 of item 525's rule. Before, egui_plot's debug build asserted on the bounds 1e30 to 1e30.
    #[test]
    fn bounds_of_no_height_at_their_magnitude_get_one() {
        let valid = |b: &ValueBounds, drawn: (f64, f64)| {
            let (lo, hi) = shown_bounds(b, drawn, 900.0);
            lo.is_finite() && hi.is_finite() && hi > lo
        };
        for (unit, drawn) in [
            (Unit::Celsius, (1e30, 1e30)),
            (Unit::Volt, (1e30, 1e30)),
            (Unit::Volt, (-1e30, -1e30)),
            (Unit::Watt, (1e30, 1e30)),
        ] {
            let b = value_bounds(unit, 1.0, 3, None, drawn, None, 900.0);
            assert!(valid(&b, drawn), "{unit:?} {drawn:?}: {b:?}");
            if unit != Unit::Watt {
                let (lo, hi) = b.fixed.expect("fixed");
                assert!(lo < drawn.0 && drawn.1 < hi, "{unit:?}: {lo} to {hi}");
            }
        }
        // A tail as absurd as the answer.
        let b = value_bounds(
            Unit::Volt,
            1.0,
            3,
            None,
            (1e30, 1e30),
            Some((1e30, 1e30)),
            900.0,
        );
        assert!(valid(&b, (1e30, 1e30)), "{b:?}");
        assert_eq!(
            value_bounds(Unit::Volt, 1.0, 3, None, (1.1, 1.3), None, 900.0),
            ValueBounds {
                fixed: None,
                include: [None; 4]
            }
        );
        assert_eq!(
            value_bounds(Unit::Volt, 1.0, 3, None, (1e30, 1e30), None, 900.0).include,
            [None; 4],
            "item 525: a step either side of 1e30 is lost in rounding: the fixed bounds above stand"
        );
        assert_eq!(
            value_bounds(
                Unit::Watt,
                1.0,
                1,
                None,
                (f64::INFINITY, f64::NEG_INFINITY),
                None,
                900.0
            ),
            ValueBounds {
                fixed: None,
                include: [Some(0.0), Some(1.0), None, None]
            },
            "LA-02: nothing to draw"
        );
    }

    /// Item 314 (BC-2957): automatic bounds around values that move by less than the axis's least step (one unit of
    /// its unit's last decimal, `axis::least_step`) reach the step's multiples around them, so that the axis, which
    /// marks no finer step, keeps two marks and draws the values at their true height against them: a SoC voltage
    /// between 1.1004 and 1.1006 V reaches 1.100 and 1.101 V; a clock between 4.601 and 4.604 GHz reaches 4.60 and
    /// 4.61 GHz; a fractional count near zero reaches 0.01, and so does a power of 1e-38 W (BC-3380: within a whole
    /// number's tolerance with an absolute floor, it was taken for zero and reached nothing); with live samples too.
    /// Bounds that hold two marks of the step already keep egui_plot's automatic bounds.
    #[test]
    fn automatic_bounds_reach_two_marks_of_the_least_step() {
        let reach = |unit: Unit, decimals: usize, drawn: (f64, f64), tails: Option<(f64, f64)>| {
            let b = value_bounds(unit, 1.0, decimals, None, drawn, tails, 900.0);
            assert_eq!(b.fixed, None, "{unit:?} {drawn:?}");
            (b.include[2], b.include[3])
        };
        let close = |got: (Option<f64>, Option<f64>), want: (f64, f64)| matches!(got, (Some(a), Some(b)) if (a - want.0).abs() < 1e-12 && (b - want.1).abs() < 1e-12);
        let volts = reach(Unit::Volt, 3, (1.1004, 1.1006), None);
        assert!(close(volts, (1.100, 1.101)), "{volts:?}");
        let clock = reach(Unit::Hertz, 2, (4.601, 4.604), None);
        assert!(close(clock, (4.60, 4.61)), "{clock:?}");
        let count = reach(Unit::Count, 0, (0.0, 0.003), None);
        assert!(close(count, (0.0, 0.01)), "{count:?}");
        // A value a billionth of the step or less above zero is not taken for zero.
        let tiny = reach(Unit::Watt, 1, (0.0, 1e-38), None);
        assert!(close(tiny, (0.0, 0.01)), "{tiny:?}");
        let live = reach(Unit::Volt, 3, (1.1004, 1.1006), Some((1.1006, 1.1013)));
        assert!(close(live, (1.100, 1.102)), "{live:?}");
        // Values that move by almost two steps: their bounds, 5 % added, hold one mark (1.101 V).
        let nearly_two = reach(Unit::Volt, 3, (1.1001, 1.1019), None);
        assert!(close(nearly_two, (1.100, 1.102)), "{nearly_two:?}");
        for (unit, decimals, drawn) in [
            (Unit::Volt, 3, (1.100, 1.101)),
            (Unit::Volt, 3, (1.1, 1.3)),
            (Unit::Hertz, 2, (4.61, 5.52)),
            (Unit::Watt, 1, (0.0, 0.0)),
        ] {
            assert_eq!(
                reach(unit, decimals, drawn, None),
                (None, None),
                "{unit:?} {drawn:?}"
            );
        }
    }

    /// Item 525: a flat line on a chart of one unit that does not start at zero, with automatic bounds, reaches the
    /// least step's multiples one step either side of a value on a multiple (a flat 1.2 V over 15 minutes, 1.199 to
    /// 1.201 V; a stored 1.1 V, 1.099 to 1.101 V; a flat 0 V, -0.001 to 0.001 V), and the two around a value off the
    /// multiples (1.1004 V), where egui_plot widens it by the time span (about -449 to 451 V). A 0-based unit's flat
    /// line keeps its bounds.
    #[test]
    fn a_flat_line_reaches_a_step_either_side_of_its_value() {
        let reach = |unit: Unit, drawn: (f64, f64)| {
            let b = value_bounds(unit, 1.0, 3, None, drawn, None, 900.0);
            assert_eq!(b.fixed, None, "{unit:?} {drawn:?}");
            b.include
        };
        let close = |got: [Option<f64>; 4], want: (f64, f64)| matches!(got, [None, None, Some(a), Some(b)] if (a - want.0).abs() < 1e-12 && (b - want.1).abs() < 1e-12);
        let flat = reach(Unit::Volt, (1.2, 1.2));
        assert!(close(flat, (1.199, 1.201)), "{flat:?}");
        let stored = f64::from(1.1f32);
        let on = reach(Unit::Volt, (stored, stored));
        assert!(close(on, (1.099, 1.101)), "{on:?}");
        let off = reach(Unit::Volt, (1.1004, 1.1004));
        assert!(close(off, (1.100, 1.101)), "{off:?}");
        let zero = reach(Unit::Volt, (0.0, 0.0));
        assert!(close(zero, (-0.001, 0.001)), "{zero:?}");
        let live = value_bounds(
            Unit::Volt,
            1.0,
            3,
            None,
            (1.2, 1.2),
            Some((1.2, 1.2)),
            900.0,
        );
        assert!(close(live.include, (1.199, 1.201)), "{live:?}");
        // A unit that starts at zero keeps its flat line's widening.
        assert_eq!(reach(Unit::Watt, (0.0, 0.0)), [Some(0.0), None, None, None]);
        assert_eq!(
            reach(Unit::Watt, (90.0, 90.0)),
            [Some(0.0), None, None, None]
        );
    }

    /// Item 525: a flat 1.2 V over 15 minutes on a chart of one voltage axis is marked "1.199", "1.200" and "1.201 V"
    /// on each plot height of the three chart sizes, between bounds a few millivolts wide. Before, egui_plot's
    /// widening drew it between about -449 and 451 V, with the marks -250, 0 and 250 V.
    #[test]
    fn a_flat_voltage_is_marked_at_its_own_value() {
        let volts = display_scale(Unit::Volt, "cpu.voltage.soc", 1.1);
        let heights: Vec<f32> = super::super::compose::ChartSize::ALL
            .iter()
            .flat_map(|size| [15.0, 17.0].map(|label| plot_heights(size.height(), label)))
            .flatten()
            .collect();
        for height in heights {
            let (marks, range) = left_marks(Unit::Volt, &volts, (1.2, 1.2), height);
            assert!(range.0 > 1.198 && range.1 < 1.202, "in {height}: {range:?}");
            let values: Vec<f64> = marks.iter().map(|m| m.0).collect();
            assert!(
                values.iter().any(|v| (v - 1.2).abs() < 1e-9),
                "in {height}: {marks:?}"
            );
            assert!(marks.len() >= 2, "in {height}: {marks:?}");
        }
    }

    /// Item 525: a flat voltage read from the store, an `f32` a little above or below its multiple (1.2 V is
    /// 1.200 000 047 7, 1.3 V is 1.299 999 952 3), is drawn in the middle third of the plot with a mark at its value.
    /// Before, the tolerance of a billionth took it for a value off the multiples: 1.2 V reached 1.200 to 1.201 V
    /// and was drawn on the plot's bottom edge, 1.3 V reached 1.299 to 1.300 V and was drawn on its top edge.
    #[test]
    fn a_stored_flat_voltage_is_drawn_in_the_middle_of_the_plot() {
        let volts = display_scale(Unit::Volt, "cpu.voltage.soc", 1.1);
        let height = plot_heights(super::super::compose::ChartSize::ALL[0].height(), 15.0)[0];
        let placed: Vec<(f32, bool, bool)> = [1.2f32, 1.3, 0.9]
            .into_iter()
            .map(|stored| {
                let v = f64::from(stored);
                let (marks, (lo, hi)) = left_marks(Unit::Volt, &volts, (v, v), height);
                let at = (v - lo) / (hi - lo);
                let marked = marks.iter().any(|m| (m.0 - v).abs() < 1e-6);
                (stored, (1.0 / 3.0..=2.0 / 3.0).contains(&at), marked)
            })
            .collect();
        assert_eq!(
            placed,
            [(1.2, true, true), (1.3, true, true), (0.9, true, true)]
        );
    }

    /// A catalogued series of package 0 with id `id`.
    fn package_series(id: u32, metric: &str) -> SeriesInfo {
        let source = perfy_model::metrics::rows(metric)
            .next()
            .expect("catalogued")
            .source;
        SeriesInfo {
            id: SeriesId(id),
            desc: perfy_model::metrics::desc(metric, EntityKey::cpu_package(0), source)
                .expect("catalogued"),
            domain: crate::ui::model::Domain::Cpu,
            metric_label: metric.to_owned(),
            entity_label: "CPU package 0".to_owned(),
        }
    }

    /// An answer of 10 columns of 1 s with, per series, one value per column (minimum and maximum the same).
    fn answer_of(series: &[(u32, Vec<f32>)]) -> HistoryData {
        let mut data = answer(&[]);
        for (id, values) in series {
            let columns = values
                .iter()
                .zip(0u16..)
                .map(|(v, index)| Column {
                    index,
                    first: *v,
                    min: *v,
                    max: *v,
                    last: *v,
                })
                .collect();
            data.envelopes.insert(
                SeriesId(*id),
                SeriesEnvelope {
                    id: SeriesId(*id),
                    columns,
                    gaps: Vec::new(),
                },
            );
        }
        data
    }

    /// The texts painted right-aligned 4 points before `frame` (its left value axis) and from 4 points after it (its
    /// right one), beside it.
    fn painted_marks(shapes: &[egui::Shape], frame: egui::Rect) -> (Vec<String>, Vec<String>) {
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for shape in shapes {
            if let egui::Shape::Text(t) = shape {
                let r = t.visual_bounding_rect();
                if !frame.y_range().expand(12.0).contains(r.center().y) {
                    continue;
                }
                let text = t.galley.text().to_owned();
                if (r.right() - (frame.left() - MARK_MARGIN)).abs() < 1.5 {
                    left.push(text);
                } else if (r.left() - (frame.right() + MARK_MARGIN)).abs() < 1.5 {
                    right.push(text);
                }
            }
        }
        (left, right)
    }

    /// Item 293: a chart labels in its gutters the marks the time column measured for it ([`axis_marks`]), the left
    /// ones ending 4 points before its plot and the right ones of a chart with two units starting 4 points after it,
    /// and its plot starts after the column's left gutter: automatic bounds (power from zero, a voltage), fixed ones
    /// (temperatures), two units, nothing drawn and an absurd flat value; in both themes.
    #[test]
    fn a_chart_labels_the_marks_the_column_measured_in_both_themes() {
        let ppt = || package_series(1, "cpu.ppt");
        let cases: Vec<(&str, Vec<SeriesInfo>, HistoryData)> = vec![
            (
                "power",
                vec![ppt()],
                answer_of(&[(1, vec![3.0, 40.0, 90.0, 12.0])]),
            ),
            (
                "voltage",
                vec![package_series(2, "cpu.voltage.soc")],
                answer_of(&[(2, vec![1.1, 1.25, 1.3])]),
            ),
            (
                "temperature",
                vec![package_series(3, "cpu.tctl")],
                answer_of(&[(3, vec![58.2, 66.0, 73.9])]),
            ),
            (
                "two units",
                vec![info(4), ppt()],
                answer_of(&[(4, vec![0.12, 0.8]), (1, vec![3.0, 90.0])]),
            ),
            ("nothing drawn", vec![ppt()], answer_of(&[])),
            (
                "absurd",
                vec![package_series(2, "cpu.voltage.soc")],
                answer_of(&[(2, vec![f32::MAX, f32::MAX])]),
            ),
        ];
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for (name, infos, data) in &cases {
                let (infos, data) = (infos.clone(), data.clone());
                let profile = FormatProfile::day_first();
                let hidden = BTreeSet::new();
                type Seen = Option<(ChartMarks, TimeColumn, f32)>;
                let mut h = egui_kittest::Harness::builder()
                    .with_size(egui::vec2(900.0, 400.0))
                    .with_pixels_per_point(1.0)
                    .with_theme(theme)
                    .build_ui_state(
                        move |ui, seen: &mut Seen| {
                            let refs: Vec<&SeriesInfo> = infos.iter().collect();
                            let view = ChartView {
                                index: 0,
                                title: "Chart",
                                height: 170.0,
                                infos: &refs,
                                data: &data,
                                hidden: &hidden,
                                range: (data.from, data.to),
                                profile: &profile,
                                cursor: None,
                                pinned: false,
                                held: false,
                                live: None,
                                column: TimeColumn::default(),
                            };
                            let marks = axis_marks(ui, &view, label_height(ui));
                            let column = super::super::column::measure(
                                ui,
                                std::slice::from_ref(&marks),
                                &[],
                            );
                            let left = ui.available_rect_before_wrap().left();
                            draw_chart(ui, &ChartView { column, ..view });
                            *seen = Some((marks, column, left));
                        },
                        None,
                    );
                h.run_steps(3);
                let (marks, column, row_left) = h.state().clone().expect("drawn");
                let frame = *egui_plot::PlotMemory::load(&h.ctx, plot_id(0))
                    .expect("plot memory")
                    .transform()
                    .frame();
                assert!(
                    (frame.left() - row_left - column.left).abs() < 0.5,
                    "{name}: the plot at {} after a gutter of {}",
                    frame.left() - row_left,
                    column.left
                );
                let shapes: Vec<egui::Shape> =
                    h.output().shapes.iter().map(|c| c.shape.clone()).collect();
                let (left, right) = painted_marks(&shapes, frame);
                let measured = |side: &[AxisMark]| -> Vec<String> {
                    side.iter().map(|m| m.text.clone()).collect()
                };
                assert!(
                    !left.is_empty() || *name == "absurd",
                    "{name} {theme:?}: no mark"
                );
                for text in &left {
                    assert!(
                        measured(&marks.left).contains(text),
                        "{name} {theme:?}: {text} not in {:?}",
                        marks.left
                    );
                }
                let expected_right = marks.right.as_deref().map(measured).unwrap_or_default();
                assert_eq!(right.is_empty(), expected_right.is_empty(), "{name}");
                for text in &right {
                    assert!(expected_right.contains(text), "{name}: {text}");
                }
            }
        }
    }

    /// The labelled marks (value, text) of the left axis of a chart of one unit at `scale` whose series draw from
    /// `drawn.0` to `drawn.1` (display units) on a plot `height` points high spanning 900 s, as the time column takes
    /// them (`marks_of`: `value_bounds`, `shown_bounds`, `labelled_marks`), and the bounds shown.
    fn left_marks(
        unit: Unit,
        scale: &DisplayScale,
        drawn: (f64, f64),
        height: f32,
    ) -> (Vec<(f64, String)>, (f64, f64)) {
        let span = 900.0;
        let bounds = value_bounds(unit, scale.factor, scale.decimals, None, drawn, None, span);
        let range = shown_bounds(&bounds, drawn, span);
        let grid = value_grid_of(None, scale.decimals);
        let format = y_formatter(FormatProfile::day_first(), scale.symbol, scale.decimals);
        let shown = range.0..=range.1;
        let marks = labelled_marks(range, height, &grid, &|m| format(m, &shown))
            .into_iter()
            .map(|m| (m.value, m.text))
            .collect();
        (marks, range)
    }

    /// Item 314 (BC-2957, BC-3381): a chart's value axis labels at least two marks that read apart and exactly, with
    /// one number of decimals at most its unit's, on each plot height of the three chart sizes ([`plot_heights`], with
    /// egui's label of 15 points and the window's of 17: 103 to 106, 153 to 156 and 243 to 246 points): a SoC voltage
    /// over 1 mV, within it (minute averages), over 1.2 mV, over 8 to 8.3 mV off the round values and over 10 mV; a
    /// clock over 1 and 3 MHz and over 80 to 83 MHz; power within 4 mW and over 87 W; a fractional count; a Wi-Fi
    /// signal over 1 dBm and over 0.08 dBm; flat series (item 525); a load and a
    /// temperature (fixed bounds); huge ranges. Before, a voltage over 1 mV read "1,100 V", "1,101 V", "1,101 V", a
    /// clock over 3 MHz "4,60 GHz" four times and the fractional count "0,00" four times; then, on a Small chart's
    /// plot (103 to 106 points), the voltage over 8.3 mV read "1,105 V" alone and the clock over 83 MHz "4,55 GHz"
    /// alone (BC-3381).
    #[test]
    fn a_value_axis_labels_two_marks_that_read_apart_and_exactly() {
        let volts = display_scale(Unit::Volt, "cpu.voltage.soc", 1.1);
        let ghz = display_scale(Unit::Hertz, "gpu.clock", 4.6e9);
        let watts = display_scale(Unit::Watt, "cpu.ppt", 1.0);
        let load = display_scale(Unit::Ratio, "cpu.busy", 1.0);
        let count = display_scale(Unit::Count, "", 0.0);
        let dbm = display_scale(Unit::DecibelMilliwatt, "net.wifi.rssi", 60.0);
        let celsius = display_scale(Unit::Celsius, "cpu.tctl", 60.0);
        let cases = [
            ("voltage over 1 mV", Unit::Volt, volts, (1.100, 1.101)),
            ("voltage within 1 mV", Unit::Volt, volts, (1.1004, 1.1006)),
            ("voltage over 1.2 mV", Unit::Volt, volts, (1.1004, 1.1016)),
            ("voltage over 8.3 mV", Unit::Volt, volts, (1.1012, 1.1095)),
            ("voltage over 8.1 mV", Unit::Volt, volts, (1.1012, 1.1093)),
            ("voltage over 8 mV", Unit::Volt, volts, (1.101, 1.109)),
            ("core voltage over 8 mV", Unit::Volt, volts, (1.201, 1.209)),
            ("voltage over 10 mV", Unit::Volt, volts, (1.100, 1.110)),
            ("flat voltage", Unit::Volt, volts, (1.2, 1.2)),
            ("clock over 1 MHz", Unit::Hertz, ghz, (2.5, 2.501)),
            ("clock over 3 MHz", Unit::Hertz, ghz, (4.601, 4.604)),
            ("clock over 83 MHz", Unit::Hertz, ghz, (4.512, 4.595)),
            ("clock over 82 MHz", Unit::Hertz, ghz, (4.611, 4.693)),
            ("clock over 80 MHz", Unit::Hertz, ghz, (4.51, 4.59)),
            ("flat clock", Unit::Hertz, ghz, (4.6, 4.6)),
            ("power within 4 mW", Unit::Watt, watts, (0.001, 0.004)),
            ("power", Unit::Watt, watts, (3.0, 90.0)),
            ("fractional count", Unit::Count, count, (0.0, 0.003)),
            ("flat zero count", Unit::Count, count, (0.0, 0.0)),
            (
                "Wi-Fi signal over 1 dBm",
                Unit::DecibelMilliwatt,
                dbm,
                (-61.0, -60.0),
            ),
            (
                "Wi-Fi signal over 0.08 dBm",
                Unit::DecibelMilliwatt,
                dbm,
                (-60.092, -60.009),
            ),
            ("load", Unit::Ratio, load, (12.0, 80.0)),
            (
                "temperature within 0.1 °C",
                Unit::Celsius,
                celsius,
                (45.02, 45.08),
            ),
            ("huge count", Unit::Count, count, (0.0, 1e15)),
            ("absurd count", Unit::Count, count, (-1e30, 1e30)),
        ];
        // Each height egui_plot gives the plot of a chart of each size, with egui's label (15 points) and the
        // window's (17 points): the first frame's and the settled one.
        let heights: Vec<f32> = super::super::compose::ChartSize::ALL
            .iter()
            .flat_map(|size| [15.0, 17.0].map(|label| plot_heights(size.height(), label)))
            .flatten()
            .collect();
        for (name, unit, scale, drawn) in cases {
            for &height in &heights {
                let (marks, range) = left_marks(unit, &scale, drawn, height);
                assert!(
                    marks.len() >= 2,
                    "{name} in {height}: {marks:?} over {range:?}"
                );
                if let Err(e) = honest(&marks, most_decimals(scale.decimals)) {
                    panic!("{name} in {height}: {e}");
                }
            }
        }
    }

    /// Item 314 (BC-2957): a chart of a SoC voltage that moves by less than a millivolt (1.1004 to 1.1006 V) and one of
    /// a clock that moves by 3 MHz (4.601 to 4.604 GHz) draw their values between two marks of their unit's last
    /// decimal, "1,100 V" and "1,101 V", "4,60 GHz" and "4,61 GHz": egui_plot's bounds reach them and the chart paints
    /// them; in both themes. Before, the voltage's bounds held no mark the unit writes apart (its marks by 0.05 mV
    /// read "1,100 V"), and the clock's marks read "4,60 GHz" four times.
    #[test]
    fn a_chart_of_values_within_their_last_decimal_draws_them_between_two_marks_in_both_themes() {
        /// A chart's one series, its values, the marks its axis paints and the values its bounds reach.
        struct Case {
            name: &'static str,
            info: SeriesInfo,
            values: Vec<f32>,
            texts: [&'static str; 2],
            reach: (f64, f64),
        }
        let cases = [
            Case {
                name: "voltage",
                info: package_series(2, "cpu.voltage.soc"),
                values: vec![1.1004, 1.1006, 1.1005, 1.1004],
                texts: ["1,100\u{a0}V", "1,101\u{a0}V"],
                reach: (1.100, 1.101),
            },
            Case {
                name: "clock",
                info: package_series(5, "cpu.freq.actual"),
                values: vec![4.601e9, 4.604e9, 4.602e9, 4.603e9],
                texts: ["4,60\u{a0}GHz", "4,61\u{a0}GHz"],
                reach: (4.60, 4.61),
            },
        ];
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for Case {
                name,
                info,
                values,
                texts,
                reach,
            } in &cases
            {
                let infos = [info.clone()];
                let data = answer_of(&[(info.id.0, values.clone())]);
                let profile = FormatProfile::day_first();
                let hidden = BTreeSet::new();
                let mut h = egui_kittest::Harness::builder()
                    .with_size(egui::vec2(900.0, 400.0))
                    .with_pixels_per_point(1.0)
                    .with_theme(theme)
                    .build_ui(move |ui| {
                        let refs: Vec<&SeriesInfo> = infos.iter().collect();
                        let view = ChartView {
                            index: 0,
                            title: "Chart",
                            height: 170.0,
                            infos: &refs,
                            data: &data,
                            hidden: &hidden,
                            range: (data.from, data.to),
                            profile: &profile,
                            cursor: None,
                            pinned: false,
                            held: false,
                            live: None,
                            column: TimeColumn::default(),
                        };
                        let marks = axis_marks(ui, &view, label_height(ui));
                        let column =
                            super::super::column::measure(ui, std::slice::from_ref(&marks), &[]);
                        draw_chart(ui, &ChartView { column, ..view });
                    });
                h.run_steps(3);
                let transform = egui_plot::PlotMemory::load(&h.ctx, plot_id(0))
                    .expect("plot memory")
                    .transform();
                let (lo, hi) = (transform.bounds().min()[1], transform.bounds().max()[1]);
                assert!(
                    lo < reach.0 && reach.1 < hi && hi - lo < 1.5 * (reach.1 - reach.0),
                    "{name} {theme:?}: bounds {lo} to {hi}"
                );
                let shapes: Vec<egui::Shape> =
                    h.output().shapes.iter().map(|c| c.shape.clone()).collect();
                let (left, _) = painted_marks(&shapes, *transform.frame());
                assert_eq!(left, texts, "{name} {theme:?}");
            }
        }
    }

    /// What a chart of `infos` over `data`, `height` points high, paints in `theme` once its plot has settled (four
    /// frames), as the page draws it (the time column measures its marks, [`axis_marks`], then the chart is drawn): the
    /// texts beside its plot ([`painted_marks`]: left, right), the height of the plot and the height of an axis label;
    /// with the window's fonts and look when `look` is set, else egui's.
    fn painted_chart(
        infos: &[SeriesInfo],
        data: &HistoryData,
        height: f32,
        theme: egui::Theme,
        look: bool,
    ) -> ((Vec<String>, Vec<String>), f32, f32) {
        let (infos, data) = (infos.to_vec(), data.clone());
        let profile = FormatProfile::day_first();
        let hidden = BTreeSet::new();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 400.0))
            .with_pixels_per_point(1.0)
            .with_theme(theme)
            .build_ui_state(
                move |ui, label: &mut f32| {
                    if look {
                        ui.ctx().set_fonts(crate::ui::fonts::embedded());
                        if crate::ui::fonts::embedded_in_effect(ui.ctx()) {
                            crate::ui::look::install(ui.ctx(), crate::ui::look::SLATE);
                        }
                    }
                    let refs: Vec<&SeriesInfo> = infos.iter().collect();
                    let view = ChartView {
                        index: 0,
                        title: "Chart",
                        height,
                        infos: &refs,
                        data: &data,
                        hidden: &hidden,
                        range: (data.from, data.to),
                        profile: &profile,
                        cursor: None,
                        pinned: false,
                        held: false,
                        live: None,
                        column: TimeColumn::default(),
                    };
                    *label = label_height(ui);
                    let marks = axis_marks(ui, &view, *label);
                    let column =
                        super::super::column::measure(ui, std::slice::from_ref(&marks), &[]);
                    draw_chart(ui, &ChartView { column, ..view });
                },
                0.0,
            );
        h.run_steps(4);
        let frame = *egui_plot::PlotMemory::load(&h.ctx, plot_id(0))
            .expect("plot memory")
            .transform()
            .frame();
        let shapes: Vec<egui::Shape> = h.output().shapes.iter().map(|c| c.shape.clone()).collect();
        (painted_marks(&shapes, frame), frame.height(), *h.state())
    }

    /// Item 314 (BC-3381): a Small chart (120 points) of values that span about nine units of their unit's last
    /// decimal paints two marks or more on its settled plot (105 points with egui's style, 103 with the window's look),
    /// on the 2 mV and 20 MHz steps, written exactly: a SoC voltage from 1.1012 to 1.1095 V reads "1,102 V" to
    /// "1,108 V", a clock from 4.512 to 4.595 GHz "4,52 GHz" to "4,58 GHz"; in both themes. Before, the 2.5 mV step
    /// was left out (not written exactly with three decimals), the 2 mV marks stood 22.6 to 23 points apart, under
    /// the 24 points asked for a third mark, and the axis took the 5 mV step, of which the range holds one mark: it
    /// painted "1,105 V" alone and "4,55 GHz" alone.
    #[test]
    fn a_small_chart_of_values_over_nine_least_steps_paints_two_marks_in_both_themes() {
        let cases = [
            (
                package_series(2, "cpu.voltage.soc"),
                vec![1.1012, 1.1095, 1.105, 1.1012],
                ["1,102", "1,104", "1,106", "1,108"].map(|n| format!("{n}\u{a0}V")),
            ),
            (
                package_series(5, "cpu.freq.actual"),
                vec![4.512e9, 4.595e9, 4.55e9, 4.53e9],
                ["4,52", "4,54", "4,56", "4,58"].map(|n| format!("{n}\u{a0}GHz")),
            ),
        ];
        let small = super::super::compose::ChartSize::Small.height();
        let mut plots: Vec<(bool, f32)> = Vec::new();
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for look in [false, true] {
                for (info, values, texts) in &cases {
                    let name = info.metric();
                    let data = answer_of(&[(info.id.0, values.clone())]);
                    let ((left, _), plot, label) =
                        painted_chart(std::slice::from_ref(info), &data, small, theme, look);
                    assert!(
                        (plot - plot_heights(small, label)[1]).abs() < 0.5,
                        "{name} {theme:?} look {look}: a plot of {plot} points, not settled"
                    );
                    assert_eq!(left, texts, "{name} {theme:?} look {look} on {plot} points");
                    plots.push((look, plot));
                }
            }
        }
        // The window's label is taller than egui's, so its plot is lower: both settled heights were drawn.
        let highest = |look: bool| {
            plots
                .iter()
                .filter(|p| p.0 == look)
                .map(|p| p.1)
                .fold(f32::NEG_INFINITY, f32::max)
        };
        assert!(highest(true) < highest(false), "{plots:?}");
    }

    /// Item 314 (BC-2957): each axis of a chart with two units takes its own unit's decimals, for its step and for its
    /// marks (`chart_axes`, `marks_of`, `paint_axes`): a SoC voltage over 0.4 mV (three decimals) and a power within
    /// 4 mW (one, so marks of two) read "1,100 V" to "1,104 V" by 1 mV and "0,00 W" to "0,04 W" by 0.01 W, the voltage
    /// on the left axis or on the right one; in both themes. With the first unit's decimals given to the right axis in
    /// `chart_axes`, the power on the right read "0,00 W" three times and "0,01 W" twice, the voltage on the right
    /// "1,10 V" to "1,14 V" by 10 mV, and this test was the only one of the package to fail.
    #[test]
    fn each_axis_of_a_two_unit_chart_takes_its_units_decimals_in_both_themes() {
        let (soc, ppt) = (
            package_series(2, "cpu.voltage.soc"),
            package_series(1, "cpu.ppt"),
        );
        let data = answer_of(&[
            (2, vec![1.1, 1.1002, 1.1004, 1.1001]),
            (1, vec![0.001, 0.004, 0.002, 0.003]),
        ]);
        let volts: Vec<String> = ["1,100", "1,101", "1,102", "1,103", "1,104"]
            .map(|n| format!("{n}\u{a0}V"))
            .to_vec();
        let watts: Vec<String> = ["0,00", "0,01", "0,02", "0,03", "0,04"]
            .map(|n| format!("{n}\u{a0}W"))
            .to_vec();
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for (infos, sides) in [
                ([soc.clone(), ppt.clone()], (&volts, &watts)),
                ([ppt.clone(), soc.clone()], (&watts, &volts)),
            ] {
                let first = infos[0].metric().to_owned();
                let (painted, _, _) = painted_chart(&infos, &data, 170.0, theme, false);
                assert_eq!(
                    (&painted.0, &painted.1),
                    sides,
                    "{first} on the left, {theme:?}"
                );
            }
        }
    }
}
