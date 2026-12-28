//! A summary tile of Now's summary strip (UIR-12): a title, one main value (26 points semibold, DEC-177 (2), a smaller
//! step when it does not fit, never cut: TILE-2), secondary values and, where a limit applies, a 4-point bar of the share of the limit,
//! spanning the tile's inner width (TILE-SPARK-WIDTH). The main value
//! is an AccessKit node named `Summary: <title>`, each secondary value a node named `Summary: <title>: <name>`.
//! The whole tile is a button named `Show the <title> card` (or the tile's `open` text); its click is reported
//! through the returned response (Now scrolls to the tile's card, or opens the page `open` names).
//!
//! The last 5 minutes of the tile's series are its chart (UIR-25, TILE-AREA): one filled area through every sample of
//! the window at its own time (no mean or maximum over a span of time: a value drawn never changes, it only moves to
//! the left), drawn in pixel columns, each filled up to the line's highest point over its pixel, so that every sample's
//! extreme and every one-sample peak is drawn at its height at every scale (item 509, BC-3341), over the whole tile
//! inside its stroke and behind its texts, with no line along its top, so that
//! the tile's height is the scale (a ratio's 100 % is the top of the tile; DEC-250, which replaces the band of 36
//! points under the texts of DEC-177 (2)), in a low-contrast fill ([`fill_colour`], [`ALPHA_NEUTRAL`]) over which
//! every text keeps 4.5:1. A gap in the samples breaks the area. The scale moves only in steps
//! (TILE-SCALE, [`sparkline_range`]): ratios 0-100 %, a limit 0 to the limit, temperatures between multiples of
//! 10 °C, other values from 0 to the 1, 2, 5 x 10^n step above the window's maximum, so that the area already drawn
//! keeps its height when time passes; the tiles without a known maximum get a top of their own
//! (`pages::now::tops`, DEC-251), written discreetly in the tile's corner ([`Tile::corner`]): top right, on the
//! title's first line when the title's longest word still fits beside it, else on a line of its own under the title,
//! so that it never overlaps the title or the number; it is smaller and greyer than every other text of the tile
//! ([`CORNER_SIZE`], [`corner_colour`]), so that it does not read as a value. A tile with a limit (memory against its
//! total) fills in the warning and error colours what passes 80 % and 95 % of it. The chart has no text and no hover: its description ("last 5 minutes,
//! scale 0 to 20 kbit/s") is an AccessKit node named `Summary: <title>: chart` and its statistics ("15 min: min x,
//! max y, mean z, last at HH:mm:ss", over the whole 15-minute ring, as the cards' columns) are in the tile's hover text and a node named
//! `Summary: <title>: 15 min`.

use crate::ui::widgets::{self, Level, Thresholds};
use eframe::egui::{
    self, Color32, Pos2, Rect, Response, RichText, Role, Sense, Shape, Ui, WidgetInfo, vec2,
};
use perfy_model::units::Unit;

/// One secondary value of a tile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Secondary {
    /// The accessible name, after `Summary: <title>: `.
    pub name: String,
    /// The text shown.
    pub text: String,
    /// A sentence that changes with the state, not with every reading (a reason, a device name): it wraps. Every
    /// other text is one line, cut with an ellipsis, so that a value gaining a digit never adds a line (BC-766).
    pub wrap: bool,
    /// The rows reserved for a text that is not a sentence: one, or more for a line that can be long (a drive's name,
    /// both directions of a network rate). The box has these rows whether the text takes one or all.
    pub lines: usize,
    /// The value is not current (an input is stale or estimated, UIR-07): drawn in the weak colour, its age in the
    /// text.
    pub weak: bool,
}

impl Secondary {
    /// A text on one line (a live value).
    pub fn new(name: &str, text: impl Into<String>) -> Secondary {
        Secondary {
            name: name.to_owned(),
            text: text.into(),
            wrap: false,
            lines: 1,
            weak: false,
        }
    }

    /// A value on one line as [`crate::ui::pages::now::aged`] gives it: its text, with the age of a stale input, and
    /// whether it is drawn weak.
    pub fn aged(name: &str, (text, weak): (String, bool)) -> Secondary {
        Secondary {
            weak,
            ..Secondary::new(name, text)
        }
    }

    /// The same text in a box of `lines` rows.
    pub fn lines(mut self, lines: usize) -> Secondary {
        self.lines = lines.max(1);
        self
    }

    /// A sentence that wraps (it changes with the state, not with every reading).
    pub fn sentence(name: &str, text: impl Into<String>) -> Secondary {
        Secondary {
            wrap: true,
            ..Secondary::new(name, text)
        }
    }
}

/// The content of one tile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tile {
    pub title: String,
    pub value: String,
    /// The headline value is not current (an input is stale or estimated, UIR-07): drawn in the weak colour, its age
    /// in the text ("68.9 %, 21 s old").
    pub value_weak: bool,
    pub secondary: Vec<Secondary>,
    /// `(tick µs, value)` points of the chart, oldest first: every usable sample of the window.
    pub sparkline: Vec<(i64, f64)>,
    /// The time window of the chart (tick µs): the last [`CHART_SPAN_US`] up to the latest tick.
    pub window: Option<(i64, i64)>,
    /// The value range of the chart (`sparkline_range`).
    pub range: Option<(f64, f64)>,
    /// The whole range in words ("0 to 20 kbit/s"), in the chart's accessible description.
    pub scale_range: Option<String>,
    /// The values from which the chart takes the warning and error colours (a tile with a limit).
    pub thresholds: Option<Thresholds>,
    /// The chart's statistics in words: "15 min: min x, max y, mean z, last at HH:mm:ss".
    pub trend: Option<String>,
    /// The share of the limit (0-1), when a limit applies.
    pub bar: Option<f32>,
    /// The values are not current (the collector is not connected): drawn in the weak colour (UIR-07).
    pub stale: bool,
    /// More about the value, after the trend in the tile's hover text (the Memory tile's installed modules).
    pub hover: Option<String>,
    /// What a click does, when it is not to show the tile's card: the click target's accessible name and the first
    /// line of its hover text ("Open Settings, Power supply"). `None`: `Show the <title> card`.
    pub open: Option<String>,
    /// The top of the chart written in the tile's corner ("120 Hz", "280 MB/s"; DEC-251), in [`corner_colour`] at
    /// [`CORNER_SIZE`] ("max 120 Hz"); `None` for a tile whose top needs no words (a ratio's 100 %, a limit). An AccessKit node
    /// named `Summary: <title>: top` ([`corner_name`]).
    pub corner: Option<String>,
    /// What the chart's top is ("Chart scale: 0 to 120 Hz, the highest refresh rate ..."; DEC-251): a line of the hover
    /// text after the statistics, and a sentence of the chart's accessible description.
    pub scale_note: Option<String>,
    /// What the chart's top is, without the top ("the highest refresh rate ..."): the brackets after the scale in the
    /// chart's accessible description (item 623, A-14: the description gave the scale twice, Frames' in two units).
    pub scale_what: Option<String>,
}

/// The span a tile's chart covers, µs (TILE-SPAN): the last 5 minutes up to the latest tick, 300 one-second samples at
/// the tile's full width; nothing older is drawn and the scale is computed on this span only. The window's live ring
/// stays 15 minutes for the cards' columns, History's live tail and the tile's statistics.
pub const CHART_SPAN_US: i64 = 300 * 1_000_000;

/// The most rows a line of a tile takes before its text is cut with an ellipsis (LC-09): beyond what any value of
/// the tiles needs at the narrowest layout.
pub const MAX_LINE_ROWS: usize = 4;

/// The accessible name of a tile: `Summary: CPU`.
pub fn accessible_name(title: &str) -> String {
    format!("Summary: {title}")
}

/// The accessible name of a tile's chart statistics: `Summary: CPU: 15 min`.
pub fn trend_name(title: &str) -> String {
    format!("{}: 15 min", accessible_name(title))
}

/// The accessible name of a tile's chart: `Summary: CPU: chart`; its value is "last 5 minutes, scale 0 to 20 kbit/s".
pub fn chart_name(title: &str) -> String {
    format!("{}: chart", accessible_name(title))
}

/// The accessible name of a tile's corner, the top of its chart: `Summary: Network: top`.
pub fn corner_name(title: &str) -> String {
    format!("{}: top", accessible_name(title))
}

/// The room between the title and the corner, points.
pub const CORNER_GAP: f32 = 6.0;

/// The widest top a corner writes, whose width the corner keeps whatever its text (a 1, 2, 5 step or a record has at
/// most three digits and one decimal before its unit steps up; `kbit/s` and `Mbit/s` are the longest units).
pub const CORNER_TEMPLATE: &str = "max 888.8\u{a0}Mbit/s";

/// The size of a tile's corner, points: a step below the look's caption (12.5), so that the top reads as a scale
/// and not as a value, and still legible at 100 %.
pub const CORNER_SIZE: f32 = 11.0;

/// Grey level of a tile's corner in the dark theme: the lowest-contrast grey that keeps 4.5:1 over the chart's fill at
/// its densest in every level and over the tile (171 does not: `the_corner_has_the_least_contrast_that_stays_readable`).
pub const CORNER_GREY_DARK: u8 = 172;

/// Grey level of a tile's corner in the light theme, by the same rule (87 does not keep 4.5:1).
pub const CORNER_GREY_LIGHT: u8 = 86;

/// The colour of a tile's corner: less contrast than the tile's weak text, as little as keeps 4.5:1 over the chart's
/// fill (`the_chart_keeps_every_text_readable`), so that the top does not read as the tile's value.
pub fn corner_colour(visuals: &egui::Visuals) -> Color32 {
    Color32::from_gray(if visuals.dark_mode {
        CORNER_GREY_DARK
    } else {
        CORNER_GREY_LIGHT
    })
}

/// The chart's description for screen readers.
pub fn chart_description(scale_range: &str) -> String {
    format!("last 5 minutes, scale {scale_range}")
}

/// Where a tile's chart and bar were drawn in the last frame, in screen points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drawn {
    /// The rectangle the chart is confined to: the band at the bottom of the tile's frame, inside its stroke.
    pub area: Rect,
    pub bar: Option<Rect>,
}

fn drawn_id(title: &str) -> egui::Id {
    egui::Id::unique(("perfy-tile-drawn", title))
}

/// Where the chart and the bar of the tile titled `title` were drawn in the last frame; `None` before it was drawn.
pub fn drawn_state(ctx: &egui::Context, title: &str) -> Option<Drawn> {
    ctx.data(|d| d.get_temp(drawn_id(title)))
}

/// Opacity of the chart's neutral fill: low, so that the texts of the tile keep at least the WCAG contrast of 4.5:1
/// over the fill at its highest, in both themes (test `the_chart_keeps_every_text_readable`).
pub const ALPHA_NEUTRAL: f32 = 0.25;

/// Opacity of the warning and error fills of a tile with a limit.
pub const ALPHA_LEVEL: f32 = 0.22;

/// Grey level of the weak text of a tile in the dark theme: brighter than the window's (136, which is at the contrast
/// floor on the panel and has nothing to spare over a fill).
pub const TILE_WEAK_DARK: u8 = 176;

/// Grey level of the weak text of a tile in the light theme (the window's is 108).
pub const TILE_WEAK_LIGHT: u8 = 70;

/// The body and weak text colours inside a tile, one step stronger than elsewhere in the window so that they keep
/// 4.5:1 over the chart: the strong text colour of the theme, and a grey.
pub fn tile_text_colours(visuals: &egui::Visuals) -> (Color32, Color32) {
    let weak = if visuals.dark_mode {
        TILE_WEAK_DARK
    } else {
        TILE_WEAK_LIGHT
    };
    (visuals.strong_text_color(), Color32::from_gray(weak))
}

/// The fill of the chart at `level`: egui's text grey of the theme at [`ALPHA_NEUTRAL`] below the warning level (not
/// the look's brighter text colour, DEC-174, which lifted the fill under the tile's weak text below 4.5:1), the
/// warning or error colour at [`ALPHA_LEVEL`] from it; `weak` (values that are not current) halves the opacity.
pub fn fill_colour(visuals: &egui::Visuals, level: Level, weak: bool) -> Color32 {
    let neutral = if visuals.dark_mode {
        egui::Visuals::dark().text_color()
    } else {
        egui::Visuals::light().text_color()
    };
    let (base, alpha) = match level {
        Level::Normal => (neutral, ALPHA_NEUTRAL),
        Level::Warn => (widgets::warn_colour_in(visuals), ALPHA_LEVEL),
        Level::Error => (widgets::error_colour_in(visuals), ALPHA_LEVEL),
    };
    base.gamma_multiply(if weak { alpha / 2.0 } else { alpha })
}

/// The most the gap between two samples may be, as a multiple of the usual gap (the median), before the area breaks.
const GAP_FACTOR: f64 = 2.5;

/// The top edge of the chart: one polyline per run of samples, from the chart's rectangle `rect`, the window
/// `(t0, t1)` (the x of a sample is its place in the window) and the value `range` (the y of a sample is its place in
/// the range, from the bottom of `rect`). Every finite sample in the window is a point; a gap longer than
/// [`GAP_FACTOR`] times the usual gap between samples starts a new polyline. Empty for an empty window or range.
pub fn chart_runs(
    points: &[(i64, f64)],
    (t0, t1): (i64, i64),
    (lo, hi): (f64, f64),
    rect: Rect,
) -> Vec<Vec<Pos2>> {
    let valid = |p: &&(i64, f64)| p.0 >= t0 && p.0 <= t1 && p.1.is_finite();
    let kept: Vec<(i64, f64)> = points.iter().filter(valid).copied().collect();
    if kept.is_empty() || t1 <= t0 || !(lo.is_finite() && hi.is_finite()) || hi <= lo {
        return Vec::new();
    }
    let mut gaps: Vec<i64> = kept
        .windows(2)
        .filter_map(|w| match w {
            [a, b] => Some(b.0.saturating_sub(a.0)),
            _ => None,
        })
        .collect();
    gaps.sort_unstable();
    let usual = gaps.get(gaps.len() / 2).copied().unwrap_or(0).max(1);
    let limit = (usual as f64 * GAP_FACTOR) as i64;
    let span = t1.saturating_sub(t0) as f64;
    let at = |(t, v): (i64, f64)| {
        let x = rect.left() + rect.width() * (t.saturating_sub(t0) as f64 / span) as f32;
        let share = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
        let share = if share.is_finite() { share as f32 } else { 0.0 };
        Pos2::new(x, rect.bottom() - rect.height() * share)
    };
    let mut runs: Vec<Vec<Pos2>> = Vec::new();
    let mut previous: Option<i64> = None;
    for p in kept {
        match (runs.last_mut(), previous) {
            (Some(run), Some(t)) if p.0.saturating_sub(t) <= limit => run.push(at(p)),
            _ => runs.push(vec![at(p)]),
        }
        previous = Some(p.0);
    }
    runs
}

/// One column of a chart's area, one pixel wide (in points): from `x0` to `x1`, filled up to `top`, the highest point
/// of the area over the column (the smallest y).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    pub x0: f32,
    pub x1: f32,
    pub top: f32,
}

/// The most pixels a chart may span to be drawn in columns ([`chart_columns`]): far above any window, so that absurd
/// coordinates give no column rather than a loop over them.
const MAX_COLUMNS: i64 = 1 << 20;

/// The pixel `x` (in points) lies in, for pixels `pixel` points wide: its index on the pixel grid; `None` for a
/// coordinate or width that gives no index.
fn pixel_of(x: f32, pixel: f32) -> Option<i64> {
    let index = (f64::from(x) / f64::from(pixel)).floor();
    (index.is_finite() && index.abs() < 1e15).then_some(index as i64)
}

/// The first and last pixel, `pixel` points wide, whose centres lie in `left..right` (points): the pixels a chart
/// spanning `left..right` fills; `None` when no centre does, or for bounds that give no pixel index.
fn pixels_inside(pixel: f32, (left, right): (f32, f32)) -> Option<(i64, i64)> {
    if !(pixel.is_finite() && pixel > 0.0) {
        return None;
    }
    let index = |x: f32| {
        let i = (f64::from(x) / f64::from(pixel) - 0.5).ceil();
        (i.is_finite() && i.abs() < 1e15).then_some(i as i64)
    };
    let (first, end) = (index(left)?, index(right)?);
    let last = end.checked_sub(1)?;
    (first <= last && last.saturating_sub(first) < MAX_COLUMNS).then_some((first, last))
}

/// The left edge of pixel `index`, points.
fn pixel_edge(index: i64, pixel: f32) -> f32 {
    (index as f64 * f64::from(pixel)) as f32
}

/// The area under `run` (the points of [`chart_runs`], left to right) as one column per pixel (`pixel` points wide:
/// 1 / pixels per point) from the pixel of its first point to that of its last, over a chart spanning `area` (left and
/// right, points): each column spans its whole pixel within the chart and is filled up to the line's highest point
/// over the pixel, among the samples in it and where the line crosses the pixel's edges, so that every sample's extreme
/// and every spike is drawn in its own pixel, wherever it falls in it (item 509, BC-3341). Only the pixels whose
/// centres lie in the chart are filled; a sample in a pixel that the chart's edge cuts before its centre counts for
/// the next pixel inside. A point that is not finite is left out (the line joins its neighbours). Empty for fewer
/// than two finite points, points not left to right, a `pixel` that is not a positive finite width, or a chart over
/// more than [`MAX_COLUMNS`] pixels.
pub fn chart_columns(run: &[Pos2], pixel: f32, area: (f32, f32)) -> Vec<Column> {
    let mut columns = Vec::new();
    if let Some((first, last)) = pixels_inside(pixel, area) {
        for_each_column(run, pixel, (first, last), |index, top| {
            columns.push(Column {
                x0: pixel_edge(index, pixel).max(area.0),
                x1: pixel_edge(index.saturating_add(1), pixel).min(area.1),
                top,
            });
        });
    }
    columns
}

/// Gives the pixel and the top of each column of [`chart_columns`] to `emit`, left to right, for the pixels `inside`
/// the chart (the first and last whose centres lie in it); `false`, having given none, when the run is not drawn in
/// columns.
fn for_each_column(
    run: &[Pos2],
    pixel: f32,
    (first, last): (i64, i64),
    mut emit: impl FnMut(i64, f32),
) -> bool {
    let finite = |p: &&Pos2| p.x.is_finite() && p.y.is_finite();
    // The checks first, so that a run drawn otherwise gives no column.
    let mut points = 0usize;
    let mut previous_x = f32::NEG_INFINITY;
    for p in run.iter().filter(finite) {
        if pixel_of(p.x, pixel).is_none() || p.x < previous_x {
            return false;
        }
        previous_x = p.x;
        points += 1;
    }
    if points < 2 {
        return false;
    }
    // The pixel a part of the line is drawn in: its own while its centre is inside the chart, else the nearest inside.
    let inside = |index: i64| index.clamp(first, last);
    // The span of the line a column takes: its pixel, and beyond the chart's edge for the first and last pixel.
    let span = |index: i64| {
        let lo = if index <= first {
            f32::NEG_INFINITY
        } else {
            pixel_edge(index, pixel)
        };
        let hi = if index >= last {
            f32::INFINITY
        } else {
            pixel_edge(index.saturating_add(1), pixel)
        };
        (lo, hi)
    };
    let mut current: Option<(i64, f32)> = None;
    let mut add = |index: i64, top: f32| match current.as_mut() {
        Some((i, t)) if *i == index => *t = t.min(top),
        _ => {
            if let Some((i, t)) = current.replace((index, top)) {
                emit(i, t);
            }
        }
    };
    let mut previous: Option<Pos2> = None;
    for p in run.iter().filter(finite) {
        if let Some(a) = previous {
            let (Some(from), Some(to)) = (pixel_of(a.x, pixel), pixel_of(p.x, pixel)) else {
                continue;
            };
            let width = p.x - a.x;
            // The line's height at `x` on this segment (its highest end's when the segment is vertical).
            let y_at = |x: f32| {
                if width > 0.0 {
                    a.y + (p.y - a.y) * ((x - a.x) / width).clamp(0.0, 1.0)
                } else {
                    a.y.min(p.y)
                }
            };
            for index in inside(from)..=inside(to) {
                let (lo, hi) = span(index);
                let (x0, x1) = (lo.max(a.x), hi.min(p.x));
                if x0 <= x1 {
                    // A linear segment is highest at one end of its part in the column.
                    add(index, y_at(x0).min(y_at(x1)));
                }
            }
        }
        previous = Some(*p);
    }
    if let Some((i, t)) = current {
        emit(i, t);
    }
    true
}

/// The filled area under `runs` (see [`chart_runs`]) down to the bottom of `rect`, in pixels `pixel` points wide: one
/// triangle pair per pixel column of the chart ([`chart_columns`], item 509), filled with `colour(value share)` of the
/// column's top, so that a threshold colours what passes it; a pixel that two runs share (a gap narrower than a pixel)
/// is one column. A run of one sample is a bar one point wide; a run whose points give no pixel (absurd coordinates)
/// is drawn by its segments.
fn chart_mesh(
    runs: &[Vec<Pos2>],
    rect: Rect,
    pixel: f32,
    colour_at: impl Fn(f32) -> Color32,
) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let share = |y: f32| (rect.bottom() - y) / rect.height().max(f32::MIN_POSITIVE);
    let mut quad = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let colour = colour_at(share(y0.min(y1)));
        let base = mesh.vertices.len() as u32;
        for pos in [
            Pos2::new(x0, rect.bottom()),
            Pos2::new(x0, y0),
            Pos2::new(x1, y1),
            Pos2::new(x1, rect.bottom()),
        ] {
            mesh.colored_vertex(pos, colour);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    };
    let inside = pixels_inside(pixel, (rect.left(), rect.right()));
    // The columns of every run, a pixel two runs share once.
    let mut columns: Vec<(i64, f32)> = Vec::new();
    for run in runs {
        match run.as_slice() {
            [] => {}
            [only] => quad(only.x - 0.5, only.y, only.x + 0.5, only.y),
            run => {
                let in_columns = inside.is_some_and(|inside| {
                    for_each_column(run, pixel, inside, |index, top| match columns.last_mut() {
                        Some((i, t)) if *i == index => *t = t.min(top),
                        _ => columns.push((index, top)),
                    })
                });
                if !in_columns && inside.is_some() {
                    for pair in run.windows(2) {
                        if let [a, b] = pair {
                            quad(a.x, a.y, b.x, b.y);
                        }
                    }
                }
            }
        }
    }
    for (index, top) in columns {
        let x0 = pixel_edge(index, pixel).max(rect.left());
        let x1 = pixel_edge(index.saturating_add(1), pixel).min(rect.right());
        quad(x0, top, x1, top);
    }
    mesh
}

/// The smallest step of the sequence 1, 2, 5 x 10^n at or above `x` (19 gives 20, 20 gives 20, 20.1 gives 50);
/// `None` for a value that is not finite or not positive, and above the largest finite step (5e307).
pub fn nice_step_ceil(x: f64) -> Option<f64> {
    if !x.is_finite() || x <= 0.0 {
        return None;
    }
    // log10 may be off by one at the edge of a decade: start one decade lower. Parsing is correctly rounded (so
    // 1e300 is the f64 nearest to it, as `x` is); `powi` is not.
    let n0 = x.log10().floor() as i32;
    (n0.saturating_sub(1)..=n0.saturating_add(1))
        .flat_map(|n| [1, 2, 5].map(|m| format!("{m}e{n}")))
        .filter_map(|text| text.parse::<f64>().ok())
        .find(|step| step.is_finite() && *step >= x)
}

/// How much a value may exceed a step and still be taken for it: absorbs the rounding of a conversion to a display
/// unit (125 000 byte/s times 8e-6 is 1.0000000000000002 Mbit/s, not a value above the 1 Mbit/s step).
const STEP_TOLERANCE: f64 = 1e-12;

/// The top of a zero-based sparkline whose largest value is `max` (stored units): the smallest 1, 2, 5 x 10^n step
/// of the display unit at or above it ("19 kbit/s" gives 20 kbit/s, 410 W gives 500 W), and at least one unit of the
/// last decimal its scale is written with (`format::least_top`, item 314: 0.1 MB/s for an idle drive, whose 0.005
/// MB/s read "0 to 0.0 MB/s"); one display unit for no value above zero. A function of `max` alone: the top moves
/// only when the maximum crosses a step.
fn stepped_top(unit: Unit, metric: &str, max: f64) -> f64 {
    let max = max.max(0.0);
    let step = |typical: f64| {
        let factor = crate::ui::format::shown_scale(unit, metric, typical).factor;
        let shown = typical * factor;
        let top = if shown > 0.0 {
            nice_step_ceil(shown * (1.0 - STEP_TOLERANCE))
                .unwrap_or(shown)
                .max(crate::ui::format::least_top(unit, metric, typical))
        } else {
            1.0
        };
        (top / factor, factor)
    };
    let (top, factor) = step(max);
    // A top that reaches the next display unit (1 000 kbit/s) is written in it (1 Mbit/s).
    let (again, next) = step(top);
    let top = if next == factor { top } else { again };
    if top.is_finite() { top } else { max }
}

/// The fixed value range of a sparkline of `metric` in `unit` whose values are `values` (UIR-12, UIR-25), which
/// does not follow the extremes of the window, so that the lines already drawn keep their height when time passes:
/// - `limit`, when given, is the top (memory used against the installed total), the bottom is 0;
/// - ratios 0-1 (0-100 %);
/// - temperatures from the window's minimum floored to 10 °C to its maximum ceiled to 10 °C, at least 10 °C apart;
/// - other values from 0 to the smallest 1, 2, 5 x 10^n step of the display unit at or above the maximum, at least one
///   unit of the last decimal the scale is written with ([`stepped_top`]); a series with a negative value gets the
///   symmetric range around 0.
///
/// `None` without a finite value.
pub fn sparkline_range(
    unit: Unit,
    metric: &str,
    values: &[f64],
    limit: Option<f64>,
) -> Option<(f64, f64)> {
    if let Some(top) = limit.filter(|l| l.is_finite() && *l > 0.0) {
        return Some((0.0, top));
    }
    if unit == Unit::Ratio {
        return Some((0.0, 1.0));
    }
    let (lo, hi) = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
    if lo > hi {
        return None;
    }
    if unit == Unit::Celsius {
        let bottom = ((lo / 10.0).floor() * 10.0).clamp(f64::MIN, f64::MAX);
        let mut top = ((hi / 10.0).ceil() * 10.0).clamp(f64::MIN, f64::MAX);
        if top - bottom < 10.0 {
            top = (bottom + 10.0).min(f64::MAX);
        }
        if top <= bottom {
            // Beyond the precision of a float: the smallest range that exists.
            let up = bottom.next_up();
            return Some(if up.is_finite() {
                (bottom, up)
            } else {
                (bottom.next_down(), bottom)
            });
        }
        return Some((bottom, top));
    }
    if lo >= 0.0 {
        return Some((0.0, stepped_top(unit, metric, hi)));
    }
    let top = stepped_top(unit, metric, hi.max(-lo));
    Some((-top, top))
}

/// The steps of the headline font, in points: the first at which the headline fits the tile is used (TILE-2). The
/// first is the look's title size (DEC-177 (2)).
pub const HEADLINE_SIZES: [f32; 5] = [26.0, 22.0, 19.0, 16.0, 14.0];

/// How a tile's headline was drawn: the font size, and whether it still had to be cut to fit (only at the smallest
/// step, for a text no tile can hold).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Headline {
    pub size: f32,
    pub cut: bool,
}

fn headline_id(title: &str) -> egui::Id {
    egui::Id::unique(("perfy-tile-headline", title))
}

/// How the headline of the tile titled `title` was drawn in the last frame; `None` before it was drawn.
pub fn headline_state(ctx: &egui::Context, title: &str) -> Option<Headline> {
    ctx.data(|d| d.get_temp(headline_id(title)))
}

/// The step of the headline font at which `text` is at most `width` points wide, with `cut` set when not even the
/// smallest step holds it.
pub fn fit_headline(ui: &Ui, text: &str, width: f32) -> Headline {
    let family = crate::ui::fonts::semibold_in(ui.ctx());
    let fits = |size: f32| {
        let font = egui::FontId::new(size, family.clone());
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
            .size()
            .x
            <= width
    };
    match HEADLINE_SIZES.iter().copied().find(|s| fits(*s)) {
        Some(size) => Headline { size, cut: false },
        None => Headline {
            size: HEADLINE_SIZES.last().copied().unwrap_or(12.0),
            cut: true,
        },
    }
}

/// Draws the headline of `tile` in a row whose height is that of the largest step, whatever the step used, so
/// that the tile keeps its height when a value changes its font step (TILE-2).
fn headline(ui: &mut Ui, tile: &Tile, name: &str, width: f32) {
    let step = fit_headline(ui, &tile.value, width);
    ui.ctx()
        .data_mut(|d| d.insert_temp(headline_id(&tile.title), step));
    let family = crate::ui::fonts::semibold_in(ui.ctx());
    let row = ui
        .painter()
        .layout_no_wrap(
            "Ag".to_owned(),
            egui::FontId::new(HEADLINE_SIZES[0], family.clone()),
            egui::Color32::WHITE,
        )
        .size()
        .y;
    let text = RichText::new(&tile.value).size(step.size).family(family);
    let label = egui::Label::new(if tile.stale || tile.value_weak {
        text.weak()
    } else {
        text
    });
    let label = if step.cut {
        label.truncate()
    } else {
        label.wrap_mode(egui::TextWrapMode::Extend)
    };
    let value = ui
        .allocate_ui_with_layout(
            vec2(width, row),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_height(row);
                ui.add(label)
            },
        )
        .inner;
    value.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
        info.current_text_value = Some(tile.value.clone());
        info
    });
}

/// A tile whose content is drawn but whose frame is not yet closed: its height can still grow to that of the tallest
/// tile of its row.
pub struct Pending {
    prepared: egui::containers::frame::Prepared,
    /// Where the chart's fill goes: after the frame's own background, before the texts.
    chart_slot: egui::layers::ShapeIdx,
    chart: Chart,
    title: String,
    bar: Option<Rect>,
    hover: String,
    open: String,
    top: f32,
    natural: f32,
}

/// What the chart of a tile is drawn from.
struct Chart {
    points: Vec<(i64, f64)>,
    window: Option<(i64, i64)>,
    range: Option<(f64, f64)>,
    thresholds: Option<Thresholds>,
    stale: bool,
    description: Option<String>,
    trend: Option<String>,
}

impl Pending {
    /// The height of the content as drawn, margins excluded.
    pub fn natural_height(&self) -> f32 {
        self.natural
    }

    /// Closes the frame at `height` points of content (at least the natural height) and returns the response, which
    /// senses clicks.
    pub fn finish(mut self, ui: &mut Ui, height: f32) -> Response {
        // Not `allocate_space` of the difference (it adds the spacing between widgets on top), nor `set_min_height`
        // (it counts from the cursor): the bottom edge is set from the top of the content.
        let bottom = self.top + height;
        self.prepared.content_ui.expand_to_include_y(bottom);
        let frame = self
            .prepared
            .frame
            .widget_rect(self.prepared.content_ui.min_rect());
        // DEC-250: the chart fills the whole frame inside its stroke, behind the texts, so that the tile's height is
        // the scale.
        let area = frame.shrink(1.0);
        self.draw_chart(ui, area);
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                drawn_id(&self.title),
                Drawn {
                    area,
                    bar: self.bar,
                },
            );
        });
        // The chart's nodes sense nothing, and come before the click target of the tile (which is the topmost).
        let nodes = [
            (chart_name(&self.title), self.chart.description.clone()),
            (trend_name(&self.title), self.chart.trend.clone()),
        ];
        for (name, value) in nodes {
            if let Some(value) = value {
                ui.interact(area, egui::Id::unique((&name, "node")), Sense::hover())
                    .widget_info(|| {
                        let mut info = WidgetInfo::labeled(Role::Unknown, true, &name);
                        info.current_text_value = Some(value.clone());
                        info
                    });
            }
        }
        let response = self
            .prepared
            .end(ui)
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(self.hover);
        let open = self.open;
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &open));
        response
    }

    /// Fills the chart's slot: the area through every sample of the window, at its own time, over `area`.
    fn draw_chart(&self, ui: &Ui, area: Rect) {
        let chart = &self.chart;
        let (Some(window), Some(range)) = (chart.window, chart.range) else {
            return;
        };
        if !ui.is_rect_visible(area) || area.width() < 1.0 || area.height() < 1.0 {
            return;
        }
        let runs = chart_runs(&chart.points, window, range, area);
        let visuals = ui.visuals();
        let (lo, hi) = range;
        let colour_at = |share: f32| {
            let level = chart.thresholds.map_or(Level::Normal, |t| {
                t.level(lo + f64::from(share) * (hi - lo))
            });
            fill_colour(visuals, level, chart.stale)
        };
        let pixel = 1.0 / ui.ctx().pixels_per_point();
        let shapes = vec![Shape::mesh(chart_mesh(&runs, area, pixel, colour_at))];
        // DEC-250: no line along the top of the fill: behind the texts it crossed them where the values jump (the
        // network's, the drives'); the fill alone keeps every text at 4.5:1.
        ui.painter().set(self.chart_slot, Shape::Vec(shapes));
    }
}

/// Draws the content of `tile` in a frame `width` points wide, in `ui`: a column laid out top-down and left-aligned
/// (BC-400: a horizontally justified column wraps a text across the tile, "2 3 . 1  G i B").
pub fn begin(ui: &mut Ui, tile: &Tile, width: f32) -> Pending {
    let name = accessible_name(&tile.title);
    let mut prepared = crate::ui::kit::card_frame(ui)
        .inner_margin(egui::Margin::same(8))
        .begin(ui);
    // After the frame's background, before everything the texts draw.
    let chart_slot = ui.painter().add(Shape::Noop);
    let content = &mut prepared.content_ui;
    content.set_width(width);
    // Texts do not take the click: the whole tile is the button.
    content.style_mut().interaction.selectable_labels = false;
    // The texts sit on the chart: one step stronger than elsewhere, so that they stay readable over its fill.
    let (body, weak) = tile_text_colours(content.visuals());
    content.style_mut().visuals.override_text_color = Some(body);
    content.style_mut().visuals.weak_text_color = Some(weak);
    // LC-09: no text of a tile is cut for want of room, because a cut removes data ("CCD 1 ...", "VRAM 4.1 / 1...",
    // "Power (estim..."): the title and the lines wrap to the rows they need (the rows of a row of tiles are made
    // even); the lines that are long by nature reserve their rows (`Secondary::lines`), so that a value gaining a
    // digit changes the height only where the text no longer fits them (BC-766). The headline is never cut: it takes
    // a smaller step of the headline font (TILE-2).
    // DEC-177 (2): the title in the medium weight and the weak colour, the number above everything else.
    title_and_corner(content, tile, width, weak);
    headline(content, tile, &name, width);
    for s in &tile.secondary {
        let named = format!("{name}: {}", s.name);
        // UIR-07: a value that is not current is drawn in the tile's weak colour.
        content.style_mut().visuals.override_text_color = Some(if s.weak { weak } else { body });
        if s.wrap {
            crate::ui::widgets::named_value(content, &named, &s.text, false);
        } else {
            crate::ui::widgets::live::block_growing(
                content,
                &named,
                &s.text,
                s.lines,
                MAX_LINE_ROWS,
            );
        }
    }
    content.style_mut().visuals.override_text_color = Some(body);
    let bar = tile.bar.map(|share| {
        // UIR-22: neutral below 80 % of the limit, then the warning and error colours.
        widgets::bar(content, f64::from(share), width).rect
    });
    let top = content.min_rect().top();
    let natural = content.min_rect().height();
    let open = tile.open.clone().unwrap_or_else(|| open_name(&tile.title));
    Pending {
        prepared,
        chart_slot,
        chart: Chart {
            points: tile.sparkline.clone(),
            window: tile.window,
            range: tile.range,
            thresholds: tile.thresholds,
            stale: tile.stale,
            description: tile.range.and(tile.scale_range.as_deref()).map(|r| {
                match &tile.scale_what {
                    Some(what) => format!("{} ({what})", chart_description(r)),
                    None => chart_description(r),
                }
            }),
            trend: tile.trend.clone(),
        },
        title: tile.title.clone(),
        bar,
        hover: std::iter::once(open.clone())
            .chain(tile.trend.clone())
            .chain(tile.scale_note.clone())
            .chain(tile.hover.clone())
            .collect::<Vec<_>>()
            .join("\n"),
        open,
        top,
        natural,
    }
}

/// The title of `tile` and, with a [`Tile::corner`], the top of its chart in the corner (DEC-251): on the title's first
/// line, right-aligned, when the title's longest word fits in the width the corner leaves (the title then wraps in
/// that width), else on a line of its own under the title, right-aligned. Either way the two never overlap, and the
/// number below is never reached.
fn title_and_corner(content: &mut Ui, tile: &Tile, width: f32, weak: Color32) {
    let medium = crate::ui::fonts::medium_in(content.ctx());
    let title = egui::Label::new(
        RichText::new(&tile.title)
            .family(medium.clone())
            .color(weak),
    )
    .wrap();
    let Some(text) = &tile.corner else {
        content.add(title);
        return;
    };
    let size = CORNER_SIZE;
    let colour = corner_colour(content.visuals());
    let corner =
        content
            .painter()
            .layout_no_wrap(text.clone(), egui::FontId::proportional(size), colour);
    let body = egui::TextStyle::Body.resolve(content.style()).size;
    let title_font = egui::FontId::new(body, medium);
    let measure = |s: &str| {
        content
            .painter()
            .layout_no_wrap(s.to_owned(), title_font.clone(), weak)
            .size()
    };
    let longest = tile
        .title
        .split_whitespace()
        .map(|w| measure(w).x)
        .fold(0.0, f32::max);
    let row = measure("Ag").y;
    // BC-766: the corner's room is that of the widest top it writes, so that a top that changes with the values never
    // moves the title's wrapping, the tile's height or the corner's place; a wider text (an absurd value) takes its
    // own width.
    let reserved = content
        .painter()
        .layout_no_wrap(
            CORNER_TEMPLATE.to_owned(),
            egui::FontId::proportional(size),
            weak,
        )
        .size()
        .x
        .max(corner.size().x);
    let beside = (width - reserved - CORNER_GAP).max(0.0);
    let left = content.cursor().left();
    let room = if longest <= beside {
        let title_rect = content
            .scope(|ui| {
                ui.set_max_width(beside);
                ui.add(title).rect
            })
            .inner;
        // The corner's line sits on the title's first: its bottom on that line's bottom.
        Rect::from_min_size(
            Pos2::new(
                left + width - reserved,
                title_rect.top() + (row - corner.size().y).max(0.0),
            ),
            vec2(reserved, corner.size().y),
        )
    } else {
        content.add(title);
        let (rect, _) = content.allocate_exact_size(vec2(width, corner.size().y), Sense::hover());
        Rect::from_min_size(
            Pos2::new(rect.right() - reserved, rect.top()),
            vec2(reserved, corner.size().y),
        )
    };
    // The text right-aligned in its room.
    let pos = Pos2::new(room.right() - corner.size().x, room.top());
    content.painter().galley(pos, corner, colour);
    let name = corner_name(&tile.title);
    content
        .interact(room, egui::Id::unique((&name, "node")), Sense::hover())
        .widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Unknown, true, &name);
            info.current_text_value = Some(text.clone());
            info
        });
}

/// Draws one tile in `ui` and returns its response; `min_height` is the least height of its content.
pub fn tile(ui: &mut Ui, tile: &Tile, width: f32, min_height: f32) -> Response {
    let layout = egui::Layout::top_down(egui::Align::Min);
    ui.with_layout(layout, |ui| {
        let pending = begin(ui, tile, width);
        let height = pending.natural_height().max(min_height);
        pending.finish(ui, height)
    })
    .inner
}

/// Draws `tiles` side by side in `columns` equal columns of `ui`'s width, every frame as high as the tallest of the
/// row (at least `floor` points of content), so that the row is even (TILE-2). The height comes from the content
/// laid out in the same frame, not from a value of the previous one. Returns the response of each tile.
pub fn row(ui: &mut Ui, tiles: &[&Tile], columns: usize, floor: f32) -> Vec<Response> {
    let columns = columns.max(tiles.len()).max(1);
    let gap = ui.spacing().item_spacing.x;
    let total = ui.available_width();
    let column = ((total - gap * (columns - 1) as f32) / columns as f32).max(0.0);
    let origin = ui.available_rect_before_wrap().min;
    let mut pending = Vec::with_capacity(tiles.len());
    for (i, t) in tiles.iter().enumerate() {
        let left = origin.x + i as f32 * (column + gap);
        let rect = egui::Rect::from_min_size(
            egui::pos2(left, origin.y),
            vec2(column, ui.available_height()),
        );
        let mut col = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        // The frame adds its margins (2 x 8) and stroke on both sides.
        let width = (column - 18.0).max(40.0);
        let p = begin(&mut col, t, width);
        pending.push((col, p));
    }
    let height = pending
        .iter()
        .map(|(_, p)| p.natural_height())
        .fold(floor, f32::max);
    let mut bottom = origin.y;
    let mut responses = Vec::with_capacity(pending.len());
    for (mut col, p) in pending {
        let r = p.finish(&mut col, height);
        bottom = bottom.max(r.rect.bottom());
        responses.push(r);
    }
    ui.advance_cursor_after_rect(egui::Rect::from_min_max(
        origin,
        egui::pos2(origin.x + total, bottom),
    ));
    responses
}

/// The accessible name of a tile's click target: `Show the CPU card`.
pub fn open_name(title: &str) -> String {
    format!("Show the {title} card")
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn the_tile_exposes_its_main_and_secondary_values() {
        let t = Tile {
            title: "CPU".to_owned(),
            value: "37.5 %".to_owned(),
            value_weak: false,
            secondary: vec![Secondary::new("CCD load", "CCD 0 41.0 %, CCD 1 34.0 %")],
            sparkline: vec![(0, 0.1), (1_000_000, 0.2)],
            window: Some((0, 1_000_000)),
            range: Some((0.0, 1.0)),
            scale_range: None,
            thresholds: None,
            trend: Some("15 min: min 10.0 %, max 20.0 %, mean 15.0 %, last at 00:00:01".to_owned()),
            bar: Some(0.4),
            stale: false,
            hover: None,
            open: None,
            corner: None,
            scale_note: None,
            scale_what: None,
        };
        let harness = Harness::new_ui(|ui| {
            tile(ui, &t, 170.0, 100.0);
        });
        assert_eq!(
            harness.get_by_label("Summary: CPU").value().as_deref(),
            Some("37.5 %")
        );
        assert_eq!(
            harness
                .get_by_label("Summary: CPU: CCD load")
                .value()
                .as_deref(),
            Some("CCD 0 41.0 %, CCD 1 34.0 %")
        );
        assert_eq!(
            harness
                .get_by_label("Summary: CPU: 15 min")
                .value()
                .as_deref(),
            Some("15 min: min 10.0 %, max 20.0 %, mean 15.0 %, last at 00:00:01")
        );
    }

    /// The widths of `t`'s main and secondary values drawn 100 points wide in `theme`, in a column of a
    /// `ui.columns` row as on Now's strip (a horizontally justified layout) when `in_columns`, else in a plain
    /// top-down layout.
    fn value_widths(t: &Tile, theme: egui::Theme, in_columns: bool) -> Vec<(String, f32)> {
        use egui_kittest::kittest::NodeT;
        let mut harness = Harness::builder()
            .with_size(vec2(130.0, 300.0))
            .build_ui(|ui| {
                ui.ctx().set_theme(theme);
                if in_columns {
                    ui.columns(1, |cols| {
                        tile(&mut cols[0], t, 100.0, 60.0);
                    });
                } else {
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        tile(ui, t, 100.0, 60.0);
                    });
                }
            });
        harness.run();
        let name = accessible_name(&t.title);
        harness
            .query_all_by_label_contains(&name)
            .filter(|n| n.value().is_some())
            .map(|n| {
                let r = n.accesskit_node().bounding_box().expect("bounds");
                (n.value().unwrap_or_default(), (r.x1 - r.x0) as f32)
            })
            .collect()
    }

    /// BC-400: a tile in a column of Now's strip (`ui.columns`, a horizontally justified layout) wraps its texts
    /// left-aligned, as wide as in a plain layout, not justified across the tile ("2 3 . 1  G i B").
    #[test]
    fn wrapped_tile_texts_are_not_justified_in_both_themes() {
        let t = Tile {
            title: "Storage".to_owned(),
            value: "23.1 GiB / 31.6 GiB".to_owned(),
            secondary: vec![Secondary::new(
                "Active time",
                "Active time \u{b7} WD_BLACK SN850X 2000GB 12.0 %",
            )],
            ..Tile::default()
        };
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let plain = value_widths(&t, theme, false);
            assert_eq!(plain.len(), 2, "{plain:?}");
            assert_eq!(value_widths(&t, theme, true), plain, "{theme:?}");
        }
    }

    #[test]
    fn nice_steps_are_one_two_and_five_times_a_power_of_ten() {
        // Exact steps stay, just above goes to the next.
        for (x, step) in [
            (1.0, 1.0),
            (2.0, 2.0),
            (5.0, 5.0),
            (10.0, 10.0),
            (20.0, 20.0),
            (0.5, 0.5),
            (0.2, 0.2),
            (1e-3, 1e-3),
            (1.000_000_1, 2.0),
            (2.000_1, 5.0),
            (5.01, 10.0),
            (19.0, 20.0),
            (4.3, 5.0),
            (60.1, 100.0),
            (410.0, 500.0),
            (0.0031, 0.005),
            (1e300, 1e300),
            (3e300, 5e300),
            (6e307, 1e308),
            (5e-324, 5e-324),
        ] {
            assert_eq!(nice_step_ceil(x), Some(step), "{x}");
        }
        // Nothing for what is not a positive finite amount, nor above the largest finite step.
        for x in [
            0.0,
            -0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1.5e308,
        ] {
            assert_eq!(nice_step_ceil(x), None, "{x}");
        }
    }

    /// `sparkline_range` of `values` for a non-network metric, as (bottom, top).
    fn range(unit: Unit, metric: &str, values: &[f64]) -> (f64, f64) {
        sparkline_range(unit, metric, values, None).expect("range")
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1e-12)
    }

    #[test]
    fn ratios_use_the_whole_percent_scale_and_a_limit_the_whole_limit() {
        assert_eq!(
            sparkline_range(Unit::Ratio, "cpu.busy", &[0.2, 0.21], None),
            Some((0.0, 1.0))
        );
        assert_eq!(
            sparkline_range(Unit::Byte, "mem.used", &[1.0, 2.0], Some(64.0)),
            Some((0.0, 64.0))
        );
    }

    /// The tops of the worked examples, in the unit the tile writes.
    #[test]
    fn rates_power_and_frame_rate_are_zero_based_with_a_stepped_top() {
        // 19 kbit/s -> 20 kbit/s, 4.3 Mbit/s -> 5 Mbit/s (a network rate is stored in byte/s, written in bit/s).
        let kbit = 1000.0 / 8.0;
        let (lo, hi) = range(Unit::BytePerSecond, "net.rx", &[0.0, 19.0 * kbit]);
        assert!(lo == 0.0 && close(hi, 20.0 * kbit), "{lo} {hi}");
        let (lo, hi) = range(Unit::BytePerSecond, "net.rx", &[4.3e6 / 8.0]);
        assert!(lo == 0.0 && close(hi, 5e6 / 8.0), "{lo} {hi}");
        // 900 kbit/s goes to 1 Mbit/s, not to 1 000 kbit/s; exactly 1 Mbit/s stays 1 Mbit/s.
        assert!(close(
            range(Unit::BytePerSecond, "net.rx", &[900.0 * kbit]).1,
            1e6 / 8.0
        ));
        assert!(close(
            range(Unit::BytePerSecond, "net.rx", &[1e6 / 8.0]).1,
            1e6 / 8.0
        ));
        // Storage rates step in MB/s.
        assert!(close(
            range(Unit::BytePerSecond, "disk.read.bytes", &[4.2e6]).1,
            5e6
        ));
        assert_eq!(range(Unit::Watt, "power.wall", &[3.0, 410.0]), (0.0, 500.0));
        assert_eq!(
            range(Unit::PerSecond, "frame.fps", &[59.9, 60.1]),
            (0.0, 100.0)
        );
        // The bottom is 0 whatever the minimum.
        assert_eq!(
            range(Unit::Watt, "power.wall", &[300.0, 310.0]),
            (0.0, 500.0)
        );
    }

    #[test]
    fn no_value_above_zero_gives_one_display_unit() {
        assert_eq!(range(Unit::Watt, "power.wall", &[0.0, 0.0]), (0.0, 1.0));
        assert_eq!(range(Unit::PerSecond, "frame.fps", &[0.0]), (0.0, 1.0));
        let (lo, hi) = range(Unit::BytePerSecond, "net.rx", &[0.0]);
        assert!(lo == 0.0 && close(hi, 1.0 / 8.0), "one bit/s: {lo} {hi}");
        assert_eq!(sparkline_range(Unit::Watt, "power.wall", &[], None), None);
        assert_eq!(
            sparkline_range(Unit::Byte, "mem.used", &[f64::NAN, f64::INFINITY], None),
            None
        );
    }

    /// Item 314 (BC-2957): a stepped top is at least one unit of the last decimal its scale is written with, so that the
    /// scale reads its top exactly and above its bottom: an idle drive at 1 to 90 KiB/s scales to 0.1 MB/s, "0 to 0.1
    /// MB/s"; 150 kB/s to 0.2 MB/s; 0.03 W to 0.1 W; a network rate of 0.4 bit/s to 1 bit/s. Before, 4 KiB/s scaled
    /// to 0.005 MB/s, "0 to 0.0 MB/s", and 40 KiB/s to 0.05 MB/s, "0 to 0.1 MB/s".
    #[test]
    fn a_stepped_top_is_one_unit_of_its_scales_last_decimal_or_more() {
        let p = crate::ui::format::FormatProfile::en_us();
        let disk = "disk.read.bytes";
        for (unit, metric, max, top, text) in [
            (Unit::BytePerSecond, disk, 1024.0, 1e5, "0 to 0.1\u{a0}MB/s"),
            (Unit::BytePerSecond, disk, 4096.0, 1e5, "0 to 0.1\u{a0}MB/s"),
            (
                Unit::BytePerSecond,
                disk,
                40_960.0,
                1e5,
                "0 to 0.1\u{a0}MB/s",
            ),
            (
                Unit::BytePerSecond,
                disk,
                92_160.0,
                1e5,
                "0 to 0.1\u{a0}MB/s",
            ),
            (
                Unit::BytePerSecond,
                disk,
                150_000.0,
                2e5,
                "0 to 0.2\u{a0}MB/s",
            ),
            (Unit::Watt, "cpu.ppt", 0.03, 0.1, "0 to 0.1\u{a0}W"),
            (Unit::PerSecond, "frame.fps", 0.04, 0.1, "0 to 0.1\u{a0}fps"),
            (
                Unit::BytePerSecond,
                "net.rx",
                0.05,
                0.125,
                "0 to 1\u{a0}bit/s",
            ),
        ] {
            let (lo, hi) = range(unit, metric, &[max]);
            assert!(lo == 0.0 && close(hi, top), "{metric} {max}: {hi}");
            assert_eq!(
                p.range_compact(unit, metric, lo, hi),
                text,
                "{metric} {max}"
            );
        }
    }

    /// Item 314 (BC-2957): for any maximum from a billionth to ten billion of a rate, a power, a frame rate or an amount
    /// of memory, the stepped top is at or above it and its scale writes it exactly, above zero.
    #[test]
    fn every_stepped_top_is_written_exactly() {
        let p = crate::ui::format::FormatProfile::en_us();
        let read = |text: &str| -> Option<f64> {
            text.split('\u{a0}').next()?.replace(',', "").parse().ok()
        };
        for (unit, metric) in [
            (Unit::BytePerSecond, "disk.read.bytes"),
            (Unit::BytePerSecond, "net.rx"),
            (Unit::Watt, "cpu.ppt"),
            (Unit::PerSecond, "frame.fps"),
            (Unit::Byte, "gpu.vram.used"),
        ] {
            for max in [1e-9, 3e-4, 0.004, 0.05, 0.3, 4.2, 77.0, 1234.0, 4.5e6, 7e9] {
                let (_, top) = range(unit, metric, &[max]);
                let shown = top * crate::ui::format::shown_scale(unit, metric, top).factor;
                let text = p.top_compact(unit, metric, top);
                let written = read(&text).unwrap_or(f64::NAN);
                assert!(top >= max, "{metric} {max}: {top}");
                assert!(
                    written > 0.0 && close(written, shown),
                    "{metric} {max}: {text} for {shown}"
                );
            }
        }
    }

    /// A function of the window's maximum alone: a spike that leaves the window, or any value under the top, changes
    /// nothing; the top moves exactly when the maximum crosses a step.
    #[test]
    fn the_top_moves_only_when_the_maximum_crosses_a_step() {
        let top = |values: &[f64]| range(Unit::Watt, "power.wall", values).1;
        assert_eq!(top(&[3.0, 40.0, 41.0]), 50.0);
        // The spike (41) leaves the window: the top drops to the step above the new maximum, no further.
        assert_eq!(top(&[3.0, 12.0, 18.0]), 20.0);
        assert_eq!(top(&[3.0, 12.0, 20.0]), 20.0);
        assert_eq!(top(&[3.0, 12.0, 20.1]), 50.0);
        // Every maximum inside one step gives the same top.
        let tops: Vec<f64> = (201..=500).map(|w| top(&[f64::from(w) / 10.0])).collect();
        assert!(tops.iter().all(|t| *t == 50.0), "{tops:?}");
    }

    /// Past values keep their height: a new value under the current top leaves the range alone, so the position of
    /// every older value (`(v - bottom) / (top - bottom)`) does not change.
    #[test]
    fn past_values_keep_their_height_when_a_new_value_stays_under_the_top() {
        let before = [4.0, 9.0, 2.5, 12.0, 0.4];
        let (lo, hi) = range(Unit::BytePerSecond, "disk.read.bytes", &before);
        let height = |v: f64, (lo, hi): (f64, f64)| (v - lo) / (hi - lo);
        let drawn: Vec<f64> = before.iter().map(|v| height(*v, (lo, hi))).collect();
        for new in [0.0, 7.0, hi * 0.999, hi] {
            let mut after = before.to_vec();
            after.push(new);
            let range_after = range(Unit::BytePerSecond, "disk.read.bytes", &after);
            assert_eq!(range_after, (lo, hi), "new value {new}");
            let again: Vec<f64> = before.iter().map(|v| height(*v, range_after)).collect();
            assert_eq!(again, drawn);
        }
        // A new peak above the top grows the range at once, to the next step.
        let mut peak = before.to_vec();
        peak.push(hi * 1.5);
        assert!(range(Unit::BytePerSecond, "disk.read.bytes", &peak).1 > hi);
    }

    #[test]
    fn a_series_with_negative_values_gets_a_symmetric_stepped_range() {
        assert_eq!(
            range(Unit::DecibelMilliwatt, "wifi.rssi", &[-70.0, -55.0]),
            (-100.0, 100.0)
        );
        assert_eq!(
            range(Unit::Watt, "power.wall", &[-30.0, 10.0]),
            (-50.0, 50.0)
        );
        assert_eq!(
            range(Unit::Watt, "power.wall", &[-3.0, 40.0]),
            (-50.0, 50.0)
        );
    }

    #[test]
    fn temperatures_step_between_multiples_of_ten_degrees() {
        let t = |values: &[f64]| range(Unit::Celsius, "cpu.temp", values);
        assert_eq!(t(&[61.0, 64.0]), (60.0, 70.0));
        assert_eq!(t(&[60.0, 60.0]), (60.0, 70.0), "at least 10 apart");
        assert_eq!(t(&[40.1, 69.9]), (40.0, 70.0));
        assert_eq!(t(&[40.0, 70.0]), (40.0, 70.0));
        assert_eq!(t(&[-5.0, 3.0]), (-10.0, 10.0));
        // Moves only on crossing a multiple of 10: one degree up or down inside the step leaves it alone.
        assert_eq!(t(&[61.0, 64.0]), t(&[62.0, 69.0]));
        assert_eq!(t(&[61.0, 64.0]), t(&[60.5, 63.0]));
        assert_eq!(t(&[61.0, 70.1]), (60.0, 80.0));
        assert_eq!(t(&[59.9, 64.0]), (50.0, 70.0));
    }

    /// Absurd values never make a range that cannot be drawn, nor panic (AGENTS.md section 15).
    #[test]
    fn absurd_values_give_a_range_or_none() {
        for unit in [
            Unit::Watt,
            Unit::Celsius,
            Unit::BytePerSecond,
            Unit::Byte,
            Unit::Hertz,
        ] {
            for v in [1e300, -1e300, f64::MAX, f64::MIN, 5e-324, -5e-324, 1e-320] {
                let (lo, hi) = range(unit, "net.rx", &[v]);
                assert!(
                    lo.is_finite() && hi.is_finite() && lo < hi,
                    "{unit:?} {v}: {lo} {hi}"
                );
            }
        }
    }

    const SECOND: i64 = 1_000_000;

    fn area() -> Rect {
        Rect::from_min_size(Pos2::new(10.0, 20.0), vec2(300.0, 90.0))
    }

    /// A bursty series, one sample a second from `from` to `to` (seconds), deterministic.
    fn bursty(from: i64, to: i64) -> Vec<(i64, f64)> {
        (from..=to)
            .map(|s| (s * SECOND, if s % 7 < 2 { 90.0 } else { (s % 13) as f64 }))
            .collect()
    }

    /// Nothing is aggregated: a sample drawn at `t` has the height it had a second ago, and only moves to the left,
    /// by one second of the window, whichever the sample.
    #[test]
    fn a_sample_keeps_its_height_and_only_moves_left_as_time_passes() {
        let (end, span) = (2_000_i64, 900_i64);
        let range = (0.0, 100.0);
        let drawn = |t1: i64| {
            let points = bursty(t1 - span, t1);
            let runs = chart_runs(&points, ((t1 - span) * SECOND, t1 * SECOND), range, area());
            assert_eq!(runs.len(), 1, "one run, every sample a point");
            assert_eq!(runs[0].len(), points.len(), "no sample is left out");
            runs.into_iter().next().unwrap_or_default()
        };
        let one_second = area().width() / span as f32;
        for later in [1, 5, 14, 15, 16] {
            let (a, b) = (drawn(end), drawn(end + later));
            for (i, p) in a.iter().enumerate().skip(later as usize) {
                let q = b[i - later as usize];
                assert_eq!(p.y, q.y, "height of sample {i} after {later} s");
                let moved = p.x - q.x;
                assert!(
                    (moved - later as f32 * one_second).abs() < 1e-2,
                    "sample {i} moved {moved} after {later} s"
                );
            }
        }
        // The newest sample is at the right edge, the value 0 on the bottom edge and the top at the top edge.
        let a = drawn(end);
        assert!((a[a.len() - 1].x - area().right()).abs() < 1e-3);
        let runs = chart_runs(&[(0, 0.0), (SECOND, 100.0)], (0, SECOND), range, area());
        assert_eq!(runs[0][0].y, area().bottom());
        assert_eq!(runs[0][1].y, area().top());
    }

    /// A gap of more than the usual spacing breaks the area, a missing sample does not; samples that are not finite
    /// or are outside the window are not points.
    #[test]
    fn a_gap_breaks_the_area() {
        let range = (0.0, 10.0);
        let window = (0, 100 * SECOND);
        let runs = |points: &[(i64, f64)]| chart_runs(points, window, range, area());
        let second = |s: i64, v: f64| (s * SECOND, v);
        // 20 s without a sample.
        let mut points: Vec<_> = (0..40).map(|s| second(s, 5.0)).collect();
        points.extend((60..100).map(|s| second(s, 5.0)));
        let r = runs(&points);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].len(), r[1].len()), (40, 40));
        // One missing second: the series' own jitter, no break.
        let mut points: Vec<_> = (0..40).map(|s| second(s, 5.0)).collect();
        points.extend((41..60).map(|s| second(s, 5.0)));
        assert_eq!(runs(&points).len(), 1);
        // Two missing seconds break it.
        let mut points: Vec<_> = (0..40).map(|s| second(s, 5.0)).collect();
        points.extend((43..60).map(|s| second(s, 5.0)));
        assert_eq!(runs(&points).len(), 2);
        // Not finite values leave a gap too; the points outside the window are dropped.
        let mut points: Vec<_> = (0..30).map(|s| second(s, 5.0)).collect();
        points.extend((30..40).map(|s| second(s, f64::NAN)));
        points.extend((40..60).map(|s| second(s, f64::INFINITY)));
        points.extend((60..70).map(|s| second(s, 5.0)));
        points.push(second(-5, 5.0));
        points.push(second(500, 5.0));
        let r = runs(&points);
        assert_eq!(r.len(), 2, "{r:?}");
        assert_eq!((r[0].len(), r[1].len()), (30, 10));
        // A lone sample is a run of one; nothing without a window, a range or a sample.
        assert_eq!(runs(&[second(10, 1.0)]).len(), 1);
        assert!(runs(&[]).is_empty());
        assert!(chart_runs(&points, (5, 5), range, area()).is_empty());
        assert!(chart_runs(&points, window, (1.0, 1.0), area()).is_empty());
        assert!(chart_runs(&points, window, (0.0, f64::NAN), area()).is_empty());
    }

    /// Values outside the range are drawn at its edges; huge values do not break the geometry.
    #[test]
    fn values_outside_the_range_sit_on_its_edges() {
        let points = [(0, -5.0), (SECOND, 1e300), (2 * SECOND, 3.0)];
        let runs = chart_runs(&points, (0, 2 * SECOND), (0.0, 10.0), area());
        let ys: Vec<f32> = runs[0].iter().map(|p| p.y).collect();
        assert_eq!(ys[0], area().bottom());
        assert_eq!(ys[1], area().top());
        assert!(ys[2] > area().top() && ys[2] < area().bottom());
        assert!(chart_runs(&points, (0, 2 * SECOND), (-1e300, 1e300), area()).len() == 1);
    }

    /// The area, as a mesh: two triangles under each pixel column, inside the rectangle given, never more columns than
    /// the chart has pixels, and an area with nothing in it has no triangle.
    #[test]
    fn the_mesh_stays_inside_its_rectangle() {
        let points = bursty(0, 600);
        let runs = chart_runs(&points, (0, 900 * SECOND), (0.0, 100.0), area());
        let inside = area().expand(1e-3);
        for pixel in [0.1, 0.5, 1.0, 2.0] {
            let mesh = chart_mesh(&runs, area(), pixel, |_| Color32::WHITE);
            let pixels = (area().width() / pixel).ceil() as usize + 1;
            assert!(
                mesh.indices.len() <= 6 * pixels,
                "{pixel}: {}",
                mesh.indices.len()
            );
            assert!(
                mesh.vertices.iter().all(|v| inside.contains(v.pos)),
                "{pixel}"
            );
        }
        assert!(chart_mesh(&[], area(), 1.0, |_| Color32::WHITE).is_empty());
    }

    /// The highest point of the line through `run` over `[x0, x1]`: at a sample inside or where the line crosses an
    /// edge, found by walking every segment; infinity where the run does not reach.
    fn line_top(run: &[Pos2], x0: f32, x1: f32) -> f32 {
        let mut top = f32::INFINITY;
        for pair in run.windows(2) {
            let [a, b] = pair else { continue };
            let (lo, hi) = (a.x.max(x0), b.x.min(x1));
            if lo > hi {
                continue;
            }
            let y = |x: f32| {
                if b.x > a.x {
                    a.y + (b.y - a.y) * ((x - a.x) / (b.x - a.x))
                } else {
                    a.y.min(b.y)
                }
            };
            top = top.min(y(lo)).min(y(hi));
        }
        top
    }

    /// A run of `n` points over `width` points from x = 10.3, deterministic, with a one-sample spike every 37 samples,
    /// most of them between two pixel centres.
    fn dense(n: usize, width: f32) -> Vec<Pos2> {
        (0..n)
            .map(|i| {
                let x = 10.3 + width * i as f32 / (n - 1) as f32;
                let y = if i % 37 == 5 {
                    25.0
                } else {
                    90.0 + ((i * 7919) % 13) as f32
                };
                Pos2::new(x, y)
            })
            .collect()
    }

    /// The y of the highest pixel centre of pixel column `n` (pixels `pixel` points wide) that `mesh` covers, as the
    /// window draws it (egui gives a mesh to the GPU as it is, without feathering, and the window has no
    /// multisampling: a pixel is filled when its centre lies in a triangle); `None` when it covers none.
    fn drawn_top(mesh: &egui::Mesh, n: i64, pixel: f32) -> Option<f32> {
        let cx = (n as f32 + 0.5) * pixel;
        let mut best: Option<f32> = None;
        for tri in mesh.indices.chunks(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| mesh.vertices[i as usize].pos);
            let (min_x, max_x) = (a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x));
            if !(min_x <= cx && cx < max_x) {
                continue;
            }
            // Where the vertical line through the centres crosses the triangle's edges.
            let mut ys: Vec<f32> = Vec::new();
            for (p, q) in [(a, b), (b, c), (c, a)] {
                let (lo, hi) = (p.x.min(q.x), p.x.max(q.x));
                if lo <= cx && cx <= hi {
                    if q.x == p.x {
                        ys.extend([p.y, q.y]);
                    } else {
                        ys.push(p.y + (q.y - p.y) * (cx - p.x) / (q.x - p.x));
                    }
                }
            }
            let (Some(lo), Some(hi)) = (
                ys.iter().copied().reduce(f32::min),
                ys.iter().copied().reduce(f32::max),
            ) else {
                continue;
            };
            // The highest row whose centre lies in `lo..=hi`.
            let row = (lo / pixel - 0.5).ceil();
            let y = (row + 0.5) * pixel;
            if y <= hi {
                best = Some(best.map_or(y, |b| b.min(y)));
            }
        }
        best
    }

    /// The pixel columns `pixel` points wide whose centres lie in `rect`'s width.
    fn pixel_columns(rect: Rect, pixel: f32) -> std::ops::RangeInclusive<i64> {
        let (first, last) = pixels_inside(pixel, (rect.left(), rect.right())).unwrap_or((1, 0));
        first..=last
    }

    /// A tile's 5 minutes (301 one-second samples) at 10 % with one sample at 100 %, in a chart of the default window's
    /// width (248 points, 160 high) whose left edge is `phase` of a pixel off the pixel grid: the drawn pixels.
    fn spike_chart(
        spike: usize,
        gap_after: bool,
        pixel: f32,
        phase: f32,
    ) -> (Vec<Vec<Pos2>>, Rect) {
        let rect = Rect::from_min_size(Pos2::new(225.0 + phase * pixel, 20.0), vec2(248.25, 160.0));
        let points: Vec<(i64, f64)> = (0..=300)
            .filter(|s| !(gap_after && (spike + 1..spike + 5).contains(s)))
            .map(|s| (s as i64 * SECOND, if s == spike { 100.0 } else { 10.0 }))
            .collect();
        let runs = chart_runs(&points, (0, 300 * SECOND), (0.0, 100.0), rect);
        (runs, rect)
    }

    /// Item 509, BC-3341: a one-sample peak fills its own pixel column up to its height, wherever it falls in the
    /// pixel, at 100, 125, 150 and 200 % (charts of 248 to 497 pixels for 300 segments, denser and sparser than the
    /// pixels), in the middle of the chart, as its newest sample at the right edge, and before a gap. Drawn by segments,
    /// the pixel showed the line at its centre, up to about 87 pixels below a 160-point peak.
    #[test]
    fn a_one_sample_peak_fills_its_pixel_up_to_its_height_at_every_scale() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let pixel = 1.0 / scale;
            for phase in [0.0, 0.13, 0.37, 0.5, 0.71, 0.93] {
                for (spike, gap) in [
                    (37, false),
                    (150, false),
                    (151, false),
                    (300, false),
                    (200, true),
                ] {
                    let (runs, rect) = spike_chart(spike, gap, pixel, phase);
                    let mesh = chart_mesh(&runs, rect, pixel, |_| Color32::WHITE);
                    let at = runs
                        .iter()
                        .flatten()
                        .copied()
                        .find(|p| (p.y - rect.top()).abs() < 1e-3)
                        .unwrap_or_else(|| panic!("the peak is a point of the runs"));
                    let columns = pixel_columns(rect, pixel);
                    let n = pixel_of(at.x, pixel)
                        .unwrap_or(0)
                        .clamp(*columns.start(), *columns.end());
                    let top = drawn_top(&mesh, n, pixel);
                    assert!(
                        top.is_some_and(|y| y <= at.y + pixel),
                        "{scale} phase {phase} spike {spike} gap {gap}: pixel {n} drawn from {top:?}, the peak at {}",
                        at.y
                    );
                }
            }
        }
    }

    /// Item 509: every pixel column of a run is filled, at pixel centres, up to the highest point of the line over its
    /// pixel, within a pixel, and none above it, for a run denser and one sparser than the pixels, at four scales; a
    /// column that drew nothing (no width) fails.
    #[test]
    fn every_pixel_of_a_run_is_filled_up_to_the_line_over_it() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), vec2(100.0, 90.0));
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let pixel = 1.0 / scale;
            for run in [dense(1200, 99.0), dense(45, 99.0)] {
                let mesh = chart_mesh(std::slice::from_ref(&run), rect, pixel, |_| Color32::WHITE);
                let (first, last) = (run[0].x, run[run.len() - 1].x);
                for n in pixel_columns(rect, pixel) {
                    let (x0, x1) = (n as f32 * pixel, (n + 1) as f32 * pixel);
                    if x1 <= first || x0 > last {
                        assert_eq!(
                            drawn_top(&mesh, n, pixel),
                            None,
                            "{scale}: pixel {n} outside the run"
                        );
                        continue;
                    }
                    let want = line_top(&run, x0, x1);
                    let top = drawn_top(&mesh, n, pixel);
                    assert!(
                        top.is_some_and(|y| y >= want - 1e-3 && y <= want + pixel),
                        "{scale}: pixel {n} drawn from {top:?}, the line's top over it {want}"
                    );
                }
            }
        }
    }

    /// Item 509: the columns of a run span whole pixels, contiguous from the pixel of its first point to that of its
    /// last, each as high as the line over its pixel; at most one per pixel of the chart.
    #[test]
    fn a_column_per_pixel_keeps_every_extreme_of_the_line() {
        for scale in [1.0_f32, 1.5] {
            let pixel = 1.0 / scale;
            let run = dense(1200, 99.0);
            let area = (10.0, 110.0);
            let columns = chart_columns(&run, pixel, area);
            assert!(
                columns.len() as f32 <= 100.0 * scale + 1.0,
                "{} columns",
                columns.len()
            );
            for c in &columns {
                assert!(c.x1 - c.x0 <= pixel + 1e-4, "{c:?} wider than a pixel");
                let want = line_top(&run, c.x0, c.x1);
                assert!(
                    (c.top - want).abs() < 1e-3,
                    "{c:?}: the line's top is {want}"
                );
            }
            assert!(columns.windows(2).all(|w| (w[0].x1 - w[1].x0).abs() < 1e-4));
            let edge = |x: f32| (x / pixel).floor() * pixel;
            assert!(
                (columns[0].x0 - edge(run[0].x)).abs() < 1e-4,
                "the first pixel whole"
            );
            let end = edge(run[run.len() - 1].x) + pixel;
            assert!(
                (columns[columns.len() - 1].x1 - end).abs() < 1e-4,
                "the last pixel whole"
            );
            for p in run.iter().filter(|p| p.y == 25.0) {
                let c = columns
                    .iter()
                    .find(|c| p.x >= c.x0 && p.x < c.x1)
                    .unwrap_or_else(|| panic!("{p:?} has no column"));
                assert_eq!(c.top, 25.0, "the spike at {p:?}");
            }
        }
    }

    /// Item 509: one sample is a bar one point wide; no sample, no area; a pixel two runs share is one column.
    #[test]
    fn one_sample_is_a_bar_and_two_runs_share_a_pixel_once() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), vec2(100.0, 90.0));
        let white = |_: f32| Color32::WHITE;
        let one = chart_mesh(&[vec![Pos2::new(40.0, 50.0)]], rect, 1.0, white);
        assert_eq!(one.indices.len(), 6);
        let xs: Vec<f32> = one.vertices.iter().map(|v| v.pos.x).collect();
        assert_eq!(xs.iter().copied().fold(f32::INFINITY, f32::min), 39.5);
        assert_eq!(xs.iter().copied().fold(f32::NEG_INFINITY, f32::max), 40.5);
        assert!(chart_mesh(&[Vec::new()], rect, 1.0, white).is_empty());
        assert!(chart_mesh(&[], rect, 1.0, white).is_empty());
        let runs = [
            vec![Pos2::new(20.2, 50.0), Pos2::new(30.3, 50.0)],
            vec![Pos2::new(30.6, 40.0), Pos2::new(35.0, 40.0)],
        ];
        let mesh = chart_mesh(&runs, rect, 1.0, white);
        // Pixels 20 to 35: 16 columns, pixel 30 once, as high as the second run.
        assert_eq!(mesh.indices.len(), 6 * 16);
        assert_eq!(drawn_top(&mesh, 30, 1.0), Some(40.5));
    }

    /// Item 509, AGENTS.md section 15: samples that are not finite, huge or out of the range give columns inside the
    /// chart (a huge value at its top edge, the others left out as gaps); absurd points or pixel widths give no column
    /// and no panic, and the mesh falls back to its segments.
    #[test]
    fn absurd_values_give_columns_inside_the_chart_or_none() {
        let range = (0.0, 100.0);
        let window = (0, 300 * SECOND);
        let mut points: Vec<(i64, f64)> = (0..300).map(|s| (s * SECOND, 40.0)).collect();
        for (i, v) in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e300,
            -1e300,
            f64::MAX,
            f64::MIN,
            5e-324,
        ]
        .into_iter()
        .enumerate()
        {
            points[20 + 30 * i].1 = v;
        }
        let runs = chart_runs(&points, window, range, area());
        let inside = area().expand(1e-3);
        for pixel in [1.5, 1.0, 0.5] {
            let mesh = chart_mesh(&runs, area(), pixel, |_| Color32::WHITE);
            assert!(
                mesh.vertices
                    .iter()
                    .all(|v| v.pos.is_finite() && inside.contains(v.pos)),
                "{pixel}"
            );
            let top = mesh
                .vertices
                .iter()
                .map(|v| v.pos.y)
                .fold(f32::INFINITY, f32::min);
            assert_eq!(
                top,
                area().top(),
                "{pixel}: 1e300 and f64::MAX are drawn at the top"
            );
            for run in &runs {
                for c in chart_columns(run, pixel, (area().left(), area().right())) {
                    assert!(c.top.is_finite() && c.top >= area().top() && c.top <= area().bottom());
                }
            }
        }
        let wide = (0.0, 10.0);
        let nan = [
            Pos2::new(1.0, 5.0),
            Pos2::new(f32::NAN, 1.0),
            Pos2::new(3.0, 5.0),
        ];
        assert!(chart_columns(&nan, 1.0, wide).iter().all(|c| c.top == 5.0));
        for pixel in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(
                chart_columns(&dense(100, 10.0), pixel, wide).is_empty(),
                "{pixel}"
            );
        }
        let far = [Pos2::new(0.0, 5.0), Pos2::new(1e30, 5.0)];
        assert!(chart_columns(&far, 1.0, wide).is_empty());
        assert!(
            chart_columns(&far, 1.0, (0.0, 1e30)).is_empty(),
            "a chart of 1e30 pixels"
        );
        let backwards = [Pos2::new(5.0, 5.0), Pos2::new(1.0, 5.0)];
        assert!(chart_columns(&backwards, 1.0, wide).is_empty());
        let mesh = chart_mesh(&[far.to_vec()], area(), 1.0, |_| Color32::WHITE);
        assert_eq!(mesh.indices.len(), 6, "drawn by its segment");
    }
}
