//! The series names, gap causes and legend tables of History charts. Under each chart a legend table (UIR-14) lists
//! its series with their colour and the value at the cursor, the minimum, mean and maximum over the range, and
//! shows, hides or isolates them; every cell is an accessible named value, because AccessKit does not expose plot
//! contents (ui.md §6). One line per chart counts its gaps per cause (UIR-02).

use super::HistoryData;
use super::gaps::Interval;
use crate::ui::format::{FormatProfile, display_scale, resolution_decimals, state_text, with_unit};
use crate::ui::model::SeriesInfo;
use crate::ui::palette::Dash;
use crate::ui::widgets;
use eframe::egui::{self, RichText, Role, WidgetInfo};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{GapReason, SeriesEnvelope, Tier};
use std::collections::{BTreeMap, BTreeSet};

/// The cause of a gap as shown.
pub fn gap_label(reason: GapReason) -> &'static str {
    match reason {
        GapReason::Unknown => "no data",
        GapReason::Suspend => "sleep",
        GapReason::ServiceStopped => "service stopped",
        GapReason::Crash => "crash",
        GapReason::DiskFull => "disk full",
        GapReason::TimeStep => "clock change",
        GapReason::RecordingStopped => "recording stopped",
    }
}

/// A label inside a sentence: its first letter in lower case, unless its first word is an acronym or a name
/// (`CPU`, `PPT`, `SoC`, `VRAM`, `Tctl`).
pub fn in_sentence(label: &str) -> String {
    let first = label.split(' ').next().unwrap_or_default();
    let capitals = first.chars().filter(char::is_ascii_uppercase).count();
    if capitals > 1 || first == "Tctl" || first.chars().any(|c| c.is_ascii_digit()) {
        return label.to_owned();
    }
    let mut chars = label.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_lowercase().collect::<String>() + chars.as_str()
    })
}

/// The text summary of one series over the range: last, min and max (the gaps are counted per chart,
/// [`gap_summary`]).
pub fn summary(
    info: &SeriesInfo,
    env: &SeriesEnvelope,
    profile: &FormatProfile,
) -> (String, String) {
    let q = |v: f32| profile.quantity(info.desc.unit, info.metric(), f64::from(v));
    let caption = format!("Measurements {}", info.caption());
    if env.columns.is_empty() {
        return (caption, "no data in this range".to_owned());
    }
    let last = env.columns.last().map_or(0.0, |c| c.last);
    let min = env
        .columns
        .iter()
        .map(|c| c.min)
        .fold(f32::INFINITY, f32::min);
    let max = env
        .columns
        .iter()
        .map(|c| c.max)
        .fold(f32::NEG_INFINITY, f32::max);
    let text = format!("last {}, min {}, max {}", q(last), q(min), q(max));
    (caption, text)
}

/// The gap intervals `gaps` (merged, from `gaps::chart_lacking` or `gaps::page_lacking`) between `from` and `to`,
/// counted per cause in the order of the causes, with the time each cause covers: "Gaps in range: 2 no data (40 s),
/// 1 sleep (2 s)". The page's line and each chart's are counted here from one kind of set over the page range, so
/// that they agree for the same gap (PA-10). `None` without gaps.
///
/// The causes are counted in a map, not deduplicated in a list: `dedup` on the unsorted list of gap causes merged
/// only neighbours ("no data, sleep, no data", UIF-35, BC-140).
pub fn gap_summary(
    gaps: &[Interval],
    from: Timestamp,
    to: Timestamp,
    profile: &FormatProfile,
) -> Option<String> {
    let parts = gap_parts(gaps, from, to, profile);
    (!parts.is_empty()).then(|| format!("Gaps in range: {}", parts.join(", ")))
}

/// The parts of [`gap_summary`]: "2 no data (40 s)", "1 sleep (2 s)", in the order of the causes.
fn gap_parts(
    gaps: &[Interval],
    from: Timestamp,
    to: Timestamp,
    profile: &FormatProfile,
) -> Vec<String> {
    let mut causes: BTreeMap<u8, (GapReason, usize, i64)> = BTreeMap::new();
    for &(start, end, reason) in gaps {
        let (a, b) = (start.max(from.micros()), end.min(to.micros()));
        // Outside the range; a clock change is an instant.
        if b < a || (b == a && start < end) {
            continue;
        }
        let entry = causes.entry(reason as u8).or_insert((reason, 0, 0));
        entry.1 += 1;
        entry.2 += b - a;
    }
    causes
        .values()
        .map(|(reason, count, us)| {
            format!(
                "{count} {} ({})",
                gap_label(*reason),
                profile.duration(*us as f64 / 1e6)
            )
        })
        .collect()
}

/// Item 585: the cause of a not-read span as shown in a gap line and a cursor value.
pub const NOT_READ_LABEL: &str = "not read";

/// Item 585: why a span is not read, in a cursor value.
pub const NOT_READ_WHY: &str = "the stored data do not decode";

/// The gap line of a chart: a wrapped named value `Measurements <title>: gaps` counting the chart's gaps `gaps`
/// (`gaps::chart_lacking`), only when it says something the status line's count of the page's gaps `page` does not
/// (item 296: at 7 days, 3 of 6 charts repeated the page's line, E5); nothing when the chart has no gap.
///
/// Item 585 (BC-3546): the parts of no data inside the not-read spans `not_read` of the chart's series
/// (`gaps::chart_not_read`) are counted apart, as "not read", not as no data ([`chart_gap_text`]); `left_out`, the
/// count of older spans the service or the window left out among its value series (`gaps::chart_left_out`), is said
/// after them. The page's line counts the not-read spans of its witness series `page_not_read` and their count left
/// out `page_left_out` alike (review 585-window-3).
pub(super) fn gap_line(
    ui: &mut egui::Ui,
    title: &str,
    (gaps, not_read, left_out): (&[Interval], &[(i64, i64)], u32),
    (page, (page_not_read, page_left_out)): (&[Interval], super::gaps::Unread<'_>),
    (from, to): (Timestamp, Timestamp),
    profile: &FormatProfile,
) {
    let Some(text) = chart_gap_text(gaps, (not_read, left_out), (from, to), profile) else {
        return;
    };
    if chart_gap_text(page, (page_not_read, page_left_out), (from, to), profile).as_deref()
        != Some(text.as_str())
    {
        widgets::named_value(ui, &format!("Measurements {title}: gaps"), &text, false);
    }
}

/// Item 585 (BC-3546): the text of a chart's gap line: [`gap_summary`] of `gaps` with their parts of no data inside
/// `not_read` counted as "not read" ("Gaps in range: 1 no data (40 s), 1 not read (1 h 00 min)"), and, when `left_out`
/// is above 0, "N older spans not read are counted as no data: choose a shorter range to see them". `None` without
/// a gap.
pub fn chart_gap_text(
    gaps: &[Interval],
    (not_read, left_out): (&[(i64, i64)], u32),
    (from, to): (Timestamp, Timestamp),
    profile: &FormatProfile,
) -> Option<String> {
    if not_read.is_empty() && left_out == 0 {
        return gap_summary(gaps, from, to, profile);
    }
    let (gaps, unread) = super::gaps::split_not_read(gaps, not_read);
    let mut parts: Vec<String> = gap_parts(&gaps, from, to, profile);
    let (count, us) = unread
        .iter()
        .map(|&(a, b)| (a.max(from.micros()), b.min(to.micros())))
        .filter(|(a, b)| a < b)
        .fold((0usize, 0i64), |(n, t), (a, b)| {
            (n.saturating_add(1), t.saturating_add(b - a))
        });
    if count > 0 {
        parts.push(format!(
            "{count} {NOT_READ_LABEL} ({})",
            profile.duration(us as f64 / 1e6)
        ));
    }
    if parts.is_empty() {
        return None;
    }
    let mut text = format!("Gaps in range: {}", parts.join(", "));
    if left_out > 0 {
        text.push_str(&format!(
            ". {left_out} older {} not read {} counted as no data: choose a shorter range to see them",
            if left_out == 1 { "span" } else { "spans" },
            if left_out == 1 { "is" } else { "are" }
        ));
    }
    Some(text)
}

/// One row of a chart's legend table: a series with the colour and dash it is drawn with.
#[derive(Debug, Clone, Copy)]
pub struct LegendRow<'a> {
    pub info: &'a SeriesInfo,
    pub colour: egui::Color32,
    pub dash: Dash,
}

/// What a click in a legend table asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegendAction {
    /// Show or hide one series.
    Toggle(SeriesId),
    /// Show this series alone among the series of its chart (Ctrl + click).
    Isolate(SeriesId),
}

/// The values of one legend row: at the cursor, and minimum, mean and maximum over the range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowValues {
    pub at_cursor: String,
    pub min: String,
    pub mean: String,
    pub max: String,
}

const NONE: &str = "\u{2013}";

/// The value of a column: "61,0 %" for one sample, "61,0 % (52,0\u{2013}74,0)" for several (the line value, then
/// the column's minimum and maximum in one display unit); state series as words.
fn column_text(
    info: &SeriesInfo,
    profile: &FormatProfile,
    last: f32,
    min: f32,
    max: f32,
) -> String {
    let (unit, metric) = (info.desc.unit, info.metric());
    if min >= max || !crate::ui::format::has_range(metric, f64::from(last)) {
        return profile.quantity(unit, metric, f64::from(last));
    }
    let scale = display_scale(unit, metric, f64::from(min.abs().max(max.abs())));
    // BC-337: no decimal finer than the metric's resolution ("100 %" for a whole-percent duty, not "100,0 %").
    let decimals =
        resolution_decimals(metric, scale.factor).map_or(scale.decimals, |d| d.min(scale.decimals));
    let n = |v: f32| profile.number(f64::from(v) * scale.factor, decimals);
    let line = if scale.symbol.is_empty() {
        n(last)
    } else {
        with_unit(&n(last), scale.symbol)
    };
    format!("{line} ({}\u{2013}{})", n(min), n(max))
}

/// The value of a series at time `x` of a chart's answer: the value of its pixel column, or of the nearest column with
/// a sample within one sample period (`chart::column_at`, LE-12), "no data (<cause> <from>\u{2013}<to>, <duration>)"
/// inside a gap (UIR-28), "no data" farther from any sample, "\u{2013}" outside the range. Item 585 (BC-3546): inside a
/// span whose stored data the service did not read, unless a gap of a known cause (a sleep, a stop) holds `x`,
/// "not read (the stored data do not decode, <from>\u{2013}<to>, <duration>)".
pub fn at_cursor(
    info: &SeriesInfo,
    env: &SeriesEnvelope,
    data: &HistoryData,
    x: Timestamp,
    profile: &FormatProfile,
) -> String {
    let span = i128::from(data.to.micros_since(data.from));
    if x < data.from || x >= data.to || span <= 0 {
        return NONE.to_owned();
    }
    let period = perfy_model::metrics::slow_period_us(info.desc.key.source.as_str());
    if let Some(c) = super::chart::column_at(env, data, x, period) {
        return column_text(info, profile, c.last, c.min, c.max);
    }
    let gap = super::gaps::at(&env.gaps, x);
    if let Some(text) = not_read_at(data, info.id, gap, x, profile) {
        return text;
    }
    match gap {
        Some(g) => format!(
            "no data ({} {}\u{2013}{}, {})",
            gap_label(g.reason),
            // Item 447 (BC-3254): with its date when the range covers more than one local day, as the cursor label.
            super::chart::cursor_label(profile, g.from, (data.from, data.to)),
            super::chart::cursor_label(profile, g.to, (data.from, data.to)),
            profile.duration(g.to.micros_since(g.from) as f64 / 1e6)
        ),
        None => "no data".to_owned(),
    }
}

/// Item 585 (BC-3546): the value of the series `id` at time `x` of a chart's answer inside a span whose stored data the
/// service did not read, unless `gap`, the series' gap that holds `x`, has a known cause (a sleep, recording stopped):
/// "not read (the stored data do not decode, <from>\u{2013}<to>, <duration>)"; `None` outside such a span. Reviews
/// 585-window-1 and 585-window-2: shared by every value read at a cursor (the legend rows, the power chart's row, the
/// CPU chart's heat strip), so that a span drawn as not read is never worded as no data.
pub fn not_read_at(
    data: &HistoryData,
    id: SeriesId,
    gap: Option<&perfy_wire::ui::Gap>,
    x: Timestamp,
    profile: &FormatProfile,
) -> Option<String> {
    if gap.is_some_and(|g| g.reason != GapReason::Unknown) {
        return None;
    }
    let (a, b) = data.not_read.at(id, x.micros())?;
    let (a, b) = (Timestamp::from_micros(a), Timestamp::from_micros(b));
    Some(format!(
        "{NOT_READ_LABEL} ({NOT_READ_WHY}, {}\u{2013}{}, {})",
        super::chart::cursor_label(profile, a, (data.from, data.to)),
        super::chart::cursor_label(profile, b, (data.from, data.to)),
        profile.duration(b.micros_since(a) as f64 / 1e6)
    ))
}

/// The values of a legend row. The mean is the mean of the columns' line values: on rollup tiers those are bucket
/// means; it is marked "\u{2248}" when a column holds several samples (raw: the line is their last) or several
/// buckets (a rollup tier: its first and last differ, and the line is the last bucket's mean; item 468: a 7-day
/// range is drawn from 1-minute buckets, about ten in each column of a 1 000-pixel chart, and lacked the mark).
pub fn row_values(
    info: &SeriesInfo,
    env: Option<&SeriesEnvelope>,
    data: &HistoryData,
    cursor: Option<Timestamp>,
    profile: &FormatProfile,
) -> RowValues {
    let Some(env) = env.filter(|e| !e.columns.is_empty()) else {
        return RowValues {
            at_cursor: if cursor.is_some() { "no data" } else { NONE }.to_owned(),
            min: NONE.to_owned(),
            mean: NONE.to_owned(),
            max: NONE.to_owned(),
        };
    };
    let (unit, metric) = (info.desc.unit, info.metric());
    let q = |v: f64| profile.quantity(unit, metric, v);
    let min = env
        .columns
        .iter()
        .map(|c| c.min)
        .fold(f32::INFINITY, f32::min);
    let max = env
        .columns
        .iter()
        .map(|c| c.max)
        .fold(f32::NEG_INFINITY, f32::max);
    let sum: f64 = env.columns.iter().map(|c| f64::from(c.last)).sum();
    let mean = sum / env.columns.len() as f64;
    let approximate = if data.tier == Tier::Raw {
        env.columns.iter().any(|c| c.min < c.max)
    } else {
        env.columns.iter().any(|c| c.first != c.last)
    };
    let mean = if state_text(metric, mean.round()).is_some() {
        NONE.to_owned()
    } else if approximate {
        format!("\u{2248} {}", q(mean))
    } else {
        q(mean)
    };
    // LV-09 (BC-2853): a process id has no minimum, mean or maximum.
    let ranged = !crate::ui::format::is_identifier(metric);
    let range = |v: f32| {
        if ranged {
            q(f64::from(v))
        } else {
            NONE.to_owned()
        }
    };
    RowValues {
        at_cursor: cursor.map_or_else(
            || NONE.to_owned(),
            |x| at_cursor(info, env, data, x, profile),
        ),
        min: range(min),
        mean: if ranged { mean } else { NONE.to_owned() },
        max: range(max),
    }
}

/// The room a swatch takes, in points: 16 wide, 10 high (the line is 3 points thick).
pub(super) const SWATCH: egui::Vec2 = egui::vec2(16.0, 10.0);

/// A 16 x 3-point swatch of a line's colour, dashed or dotted as the line is.
fn swatch(ui: &mut egui::Ui, colour: egui::Color32, dash: Dash) {
    let (rect, _) = ui.allocate_exact_size(SWATCH, egui::Sense::hover());
    paint_swatch(ui.painter(), rect, colour, dash);
}

/// Paints a swatch ([`SWATCH`]) from the left of `rect`, across its middle: the legend rows and the axis keys of a
/// chart with two units (UIR-30) draw their line samples alike.
pub(super) fn paint_swatch(
    painter: &egui::Painter,
    rect: egui::Rect,
    colour: egui::Color32,
    dash: Dash,
) {
    let y = rect.center().y;
    let stroke = egui::Stroke::new(3.0, colour);
    if dash == Dash::Dashed {
        for k in 0..3 {
            let x = rect.left() + 6.0 * k as f32;
            painter.line_segment([egui::pos2(x, y), egui::pos2(x + 4.0, y)], stroke);
        }
    } else if dash == Dash::Dotted {
        for k in 0..4 {
            let x = rect.left() + 1.5 + 4.5 * k as f32;
            painter.circle_filled(egui::pos2(x, y), 1.5, colour);
        }
    } else {
        painter.line_segment(
            [
                egui::pos2(rect.left(), y),
                egui::pos2(rect.left() + SWATCH.x, y),
            ],
            stroke,
        );
    }
}

/// Rows a legend table shows before it scrolls (PA-09: a fixed 150-point table hid the rows after its seventh, the
/// busiest thread's and the active drive's among them).
pub const TABLE_ROWS: usize = 8;

/// The height of a legend table showing its heading and [`TABLE_ROWS`] rows of one line, in points: a row is a
/// checkbox high, with the grid's two points between rows.
fn table_height(ui: &egui::Ui) -> f32 {
    let row = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Body))
        + 2.0;
    (TABLE_ROWS + 1) as f32 * row + 1.0
}

/// Whether `info` has a non-zero value in `data` (an idle drive reads 0 in every column; a series without data in
/// the range is not active).
fn active(info: &SeriesInfo, data: &HistoryData) -> bool {
    data.envelopes
        .get(&info.id)
        .is_some_and(|e| e.columns.iter().any(|c| c.min != 0.0 || c.max != 0.0))
}

/// The rows of a legend table in the order shown (PA-09): the rows of the entities (drives, adapters, sensors) with
/// a non-zero value in the range first, then the others, each in chart order; an entity's rows stay together.
pub(super) fn active_first<'r, 'a>(
    rows: &'r [LegendRow<'a>],
    data: &HistoryData,
) -> Vec<&'r LegendRow<'a>> {
    let busy: BTreeSet<&str> = rows
        .iter()
        .filter(|r| active(r.info, data))
        .map(|r| r.info.desc.key.entity.as_str())
        .collect();
    let (mut first, rest): (Vec<_>, Vec<_>) = rows
        .iter()
        .partition(|r| busy.contains(r.info.desc.key.entity.as_str()));
    first.extend(rest);
    first
}

/// The widest a series name is shown, as a share of the table's available width and in points: a longer name is
/// cut with an ellipsis and shows in full on hover (BC-137).
const NAME_SHARE: f32 = 0.35;
const NAME_MIN: f32 = 120.0;
const NAME_MAX: f32 = 360.0;

/// The widest the "At cursor" value is shown before it wraps (a gap's cause and span is long), as a share of the
/// table's available width, at least [`CURSOR_MIN`] points.
const CURSOR_SHARE: f32 = 0.25;
const CURSOR_MIN: f32 = 140.0;

/// The narrowest the series name and the "At cursor" value are shown in the compact form, in points.
const COMPACT_NAME_MIN: f32 = 90.0;
const COMPACT_CURSOR_MIN: f32 = 100.0;

/// The widths of the series name and of the "At cursor" value in a table `available` points wide, in the compact
/// form (without the minimum and mean columns) or not.
pub(super) fn column_widths(available: f32, compact: bool) -> (f32, f32) {
    if compact {
        let name = (available * 0.30).clamp(COMPACT_NAME_MIN, NAME_MAX);
        let cursor = (available * CURSOR_SHARE).max(COMPACT_CURSOR_MIN);
        return (name, cursor);
    }
    let name = (available * NAME_SHARE).clamp(NAME_MIN, NAME_MAX);
    let cursor = (available * CURSOR_SHARE).max(CURSOR_MIN);
    (name, cursor)
}

/// The form of chart `index`'s table under its chart (BC-305): all columns while they fit the page, else the
/// compact form, whose minimum and mean are in the series name's hover text.
pub(super) fn form(index: usize) -> widgets::WideForm {
    widgets::WideForm::new(("perfy-history-legend-form", index))
}

/// The width the series name and the "At cursor" value are sized from while the table stands beside its chart:
/// the table's former fixed width, so that a wider kept width does not widen its columns in turn.
pub(super) const BESIDE_BASIS: f32 = 560.0;

fn kept_key() -> egui::Id {
    egui::Id::unique("history-legend-width")
}

/// The width kept for the tables beside their charts: the widest any of them was measured at, at least `least`. One
/// width for the whole page (BC-601), so that every chart is as wide as the others whatever its own table needs. A
/// record due to be measured again (BC-2900, `widgets::kept_measure`) is dropped, so that the charts widen again
/// once the widest table is gone or narrower; a table still wider records it again.
pub(super) fn kept_width(ctx: &egui::Context, least: f32) -> f32 {
    match widgets::kept_measure(ctx, kept_key()) {
        Some(kept) => kept.width.max(least),
        None => least,
    }
}

/// Records that a table took `taken` points where `kept` were kept; a wider table is kept from now on, for every
/// chart, and the pass is discarded (drawn again with the charts narrowed), so that the overflow is never shown.
/// A table that is as wide again each time the record is measured again is measured less and less often
/// (`widgets::keep_measure`).
pub(super) fn keep_width(ctx: &egui::Context, kept: f32, taken: f32) {
    if taken > kept + 0.5 {
        widgets::keep_measure(ctx, kept_key(), taken.ceil());
        ctx.request_discard("Measurements: a legend table is wider than the width kept for it");
    }
}

/// The widths of the live cells of one legend row, in points (BC-766).
#[derive(Debug, Clone, Copy, Default)]
struct RowWidths {
    /// The "At cursor" cell: a value with its column's range, "61,0 % (52,0-74,0)", at most the cap.
    cursor: f32,
    /// The "Min" and "Max" cells: the widest ordinary value of the series' unit.
    value: f32,
    /// The "Mean" cell: that, and the "≈ " of an approximate mean.
    mean: f32,
}

impl RowWidths {
    /// The widest of each cell: every row of a column takes the column's width, so that the values of rows of
    /// different units end at the same right edge, under the heading.
    fn widest(self, other: RowWidths) -> RowWidths {
        RowWidths {
            cursor: self.cursor.max(other.cursor),
            value: self.value.max(other.value),
            mean: self.mean.max(other.mean),
        }
    }
}

/// The widths of the live cells of the row of `info`; the "At cursor" cell is at most `cursor_cap` wide (BC-766).
fn row_widths(
    ui: &egui::Ui,
    profile: &FormatProfile,
    info: &SeriesInfo,
    cursor_cap: f32,
) -> RowWidths {
    let value = widgets::live::unit_width(ui, profile, info.desc.unit, info.metric());
    let approximate =
        widgets::live::texts_width(ui, ["\u{2248} 0"]) - widgets::live::texts_width(ui, ["0"]);
    let n = profile.number(999.9, 1);
    let range = widgets::live::texts_width(ui, [format!(" ({n}\u{2013}{n})")]);
    let no_data = widgets::live::texts_width(ui, ["no data"]);
    RowWidths {
        cursor: (value + range).max(no_data).min(cursor_cap),
        value,
        mean: value + approximate,
    }
}

/// The legend table of chart `index`: show checkbox | swatch | series | at cursor | min | mean | max, striped,
/// as high as its rows up to [`TABLE_ROWS`], then scrolling, the active entities first ([`active_first`]). Each cell is a named value "Measurements <series> at cursor", "... min", "... mean",
/// "... max"; each checkbox is named "Show <series>". A long series name is cut and shows in full on hover, and the
/// value at the cursor wraps, so that the table stays inside its panel (BC-137); their widths are shares of
/// `basis` points. The `compact` form (a narrow page, BC-305) has no min and mean columns: they are in the series
/// name's hover text. Returns the click on a checkbox, if any.
#[allow(clippy::too_many_arguments)]
pub(super) fn table(
    ui: &mut egui::Ui,
    index: usize,
    rows: &[LegendRow<'_>],
    data: &HistoryData,
    cursor: Option<Timestamp>,
    hidden: &BTreeSet<SeriesId>,
    profile: &FormatProfile,
    (basis, compact): (f32, bool),
    model: &crate::ui::model::Model,
) -> Option<LegendAction> {
    let mut action = None;
    // UIR-29: the row under the pointer emphasises its line at the next frame.
    let mut under = None;
    let (name_width, cursor_width) = column_widths(basis, compact);
    let heads: &[&str] = if compact {
        &["Series", "At cursor", "Max"]
    } else {
        &["Series", "At cursor", "Min", "Mean", "Max"]
    };
    // BC-766: one width per value column, the widest of its rows and of its heading, and the headings are right-aligned
    // over the values.
    let head_width = |head: &str| widgets::live::texts_width(ui, [head]);
    let widths = rows
        .iter()
        .map(|r| row_widths(ui, profile, r.info, cursor_width))
        .fold(
            RowWidths {
                cursor: head_width("At cursor"),
                value: head_width("Max"),
                mean: head_width("Mean"),
            },
            RowWidths::widest,
        );
    // BC-2856 (LE-17): the table keeps its height wherever the page is scrolled; without a minimum egui gave it
    // only the part of the view left below it, at least 64 points.
    let height = table_height(ui);
    // BC-2955: the scroll position belongs to the chart's series, not only to its place: a chart that takes other
    // series (a view chosen, a chart removed or moved) opens its table at the first row, the active entities.
    let content: Vec<u32> = rows.iter().map(|r| r.info.id.0).collect();
    let table = egui::ScrollArea::vertical()
        .id_salt(("history-legend", index, &content))
        .max_height(height)
        .min_scrolled_height(height)
        .show(ui, |ui| {
            egui::Grid::new(("history-legend-grid", index, &content))
                .striped(true)
                .num_columns(heads.len() + 2)
                .spacing([12.0, 2.0])
                .show(ui, |ui| {
                    widgets::empty_cell(ui);
                    widgets::empty_cell(ui);
                    for &head in heads {
                        let width = match head {
                            "Series" => None,
                            "At cursor" => Some(widths.cursor),
                            "Mean" => Some(widths.mean),
                            _ => Some(widths.value),
                        };
                        match width {
                            Some(width) => {
                                widgets::live::cell(ui, width, |ui| {
                                    ui.label(RichText::new(head).strong())
                                });
                            }
                            None => {
                                ui.label(RichText::new(head).strong());
                            }
                        }
                    }
                    ui.end_row();
                    for row in active_first(rows, data) {
                        let id = row.info.id;
                        let caption = row.info.caption();
                        // BC-332: a per-tick amount names its interval, as on Now ("Written in the last 30 s").
                        let shown_name =
                            crate::ui::pages::now::amount_label(model, row.info, &caption);
                        let shown = !hidden.contains(&id);
                        let mut checked = shown;
                        let r = ui.add(egui::Checkbox::without_text(&mut checked));
                        r.widget_info(|| {
                            WidgetInfo::selected(
                                Role::CheckBox,
                                true,
                                shown,
                                format!("Show {caption}"),
                            )
                        });
                        if r.clicked() {
                            let m = ui.input(|i| i.modifiers);
                            action = Some(if m.ctrl || m.command {
                                LegendAction::Isolate(id)
                            } else {
                                LegendAction::Toggle(id)
                            });
                        }
                        swatch(ui, row.colour, row.dash);
                        let v =
                            row_values(row.info, data.envelopes.get(&id), data, cursor, profile);
                        let hover = if compact {
                            format!(
                                "{shown_name}\nMin {}, mean {}, max {}",
                                v.min, v.mean, v.max
                            )
                        } else {
                            shown_name.clone()
                        };
                        ui.scope(|ui| {
                            ui.set_max_width(name_width);
                            let name = ui
                                .add(egui::Label::new(&shown_name).truncate())
                                .on_hover_text(hover);
                            if name.hovered() {
                                under = Some(id);
                            }
                        });
                        // BC-766: the values are live cells of a fixed width (the widest ordinary text of the
                        // series' unit), so that a value gaining a digit or the cursor moving never moves a column or
                        // a row; a longer text (a gap's cause and span) is cut, in full in the node and the hover.
                        let w = widths;
                        widgets::live::cell(ui, w.cursor, |ui| {
                            widgets::named_value(
                                ui,
                                &format!("Measurements {caption} at cursor"),
                                &v.at_cursor,
                                false,
                            )
                            .on_hover_text(&v.at_cursor)
                        });
                        let cells = [
                            ("min", &v.min, w.value),
                            ("mean", &v.mean, w.mean),
                            ("max", &v.max, w.value),
                        ];
                        for (cell, text, width) in cells.iter().skip(if compact { 2 } else { 0 }) {
                            widgets::live::cell(ui, *width, |ui| {
                                widgets::named_value(
                                    ui,
                                    &format!("Measurements {caption} {cell}"),
                                    text,
                                    false,
                                )
                            });
                        }
                        ui.end_row();
                    }
                });
        });
    widgets::name_scroll_bars(ui.ctx(), table.id, "Legend table");
    super::chart::set_emphasis(ui.ctx(), index, super::chart::Pointer::Legend, under);
    action
}

/// The cursor row of a collapsed chart (UIR-30), the named value "Measurements <title>: cursor row": each shown series
/// with its value at the cursor ("At 13:42:10: CPU package 0: Tctl 72.1 °C; ..."), or with the last value of the
/// range while the page has no cursor (LD-11: before the pointer was on a chart, or held outside the range)
/// ("Last: ...").
pub(super) fn cursor_row(
    ui: &mut egui::Ui,
    title: &str,
    rows: &[LegendRow<'_>],
    data: &HistoryData,
    cursor: Option<Timestamp>,
    hidden: &BTreeSet<SeriesId>,
    profile: &FormatProfile,
) {
    let values: Vec<String> = rows
        .iter()
        .filter(|r| !hidden.contains(&r.info.id))
        .map(|r| {
            let env = data.envelopes.get(&r.info.id);
            let value = match (env, cursor) {
                (Some(env), Some(t)) => at_cursor(r.info, env, data, t, profile),
                (Some(env), None) => env.columns.last().map_or_else(
                    || "no data".to_owned(),
                    |c| profile.quantity(r.info.desc.unit, r.info.metric(), f64::from(c.last)),
                ),
                (None, _) => "no data".to_owned(),
            };
            format!("{} {value}", r.info.caption())
        })
        .collect();
    let when = cursor.map_or_else(
        || "Last".to_owned(),
        |t| {
            format!(
                "At {}",
                super::chart::cursor_label(profile, t, (data.from, data.to))
            )
        },
    );
    widgets::named_value(
        ui,
        &format!("Measurements {title}: cursor row"),
        &format!("{when}: {}", values.join("; ")),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gap(from_s: i64, to_s: i64, reason: GapReason) -> Interval {
        (from_s * 1_000_000, to_s * 1_000_000, reason)
    }

    /// BC-140 (UIF-35): causes that are not neighbours are counted together.
    #[test]
    fn gap_causes_are_counted_per_cause_in_cause_order() {
        let gaps = [
            gap(0, 10, GapReason::Suspend),
            gap(20, 30, GapReason::Unknown),
            gap(40, 42, GapReason::Suspend),
            gap(50, 80, GapReason::Unknown),
        ];
        let text = gap_summary(
            &gaps,
            Timestamp::from_micros(0),
            Timestamp::from_micros(100_000_000),
            &FormatProfile::day_first(),
        );
        assert_eq!(
            text.as_deref(),
            Some("Gaps in range: 2 no data (40\u{a0}s), 2 sleep (12\u{a0}s)")
        );
    }

    /// BC-337: a column's value and range take no decimal finer than the metric's resolution: an NVMe temperature
    /// (whole kelvin) reads "48 °C (47–49)", not "47,9 °C (46,9–48,9)".
    #[test]
    fn column_values_show_no_decimal_finer_than_the_resolution() {
        let desc = perfy_model::metrics::desc(
            "disk.temp",
            perfy_model::identity::EntityKey::disk("Test SSD", "0001").expect("key"),
            "nvme",
        )
        .expect("catalogued");
        let info = SeriesInfo {
            id: SeriesId(1),
            desc,
            domain: crate::ui::model::Domain::Disk,
            metric_label: "Temperature".to_owned(),
            entity_label: "Test SSD".to_owned(),
        };
        assert_eq!(
            column_text(&info, &FormatProfile::day_first(), 47.85, 46.85, 48.85),
            "48\u{a0}°C (47\u{2013}49)"
        );
    }

    #[test]
    fn a_gap_is_clipped_to_the_range() {
        let text = gap_summary(
            &[
                gap(-30, 30, GapReason::ServiceStopped),
                gap(120, 130, GapReason::Suspend),
            ],
            Timestamp::from_micros(0),
            Timestamp::from_micros(100_000_000),
            &FormatProfile::day_first(),
        );
        assert_eq!(
            text.as_deref(),
            Some("Gaps in range: 1 service stopped (30\u{a0}s)")
        );
    }

    #[test]
    fn no_gap_has_no_line() {
        let none: [Interval; 0] = [];
        assert!(
            gap_summary(
                &none,
                Timestamp::from_micros(0),
                Timestamp::from_micros(1),
                &FormatProfile::day_first()
            )
            .is_none()
        );
    }

    #[test]
    fn labels_in_sentences_keep_acronyms_and_names() {
        assert_eq!(in_sentence("Edge temperature"), "edge temperature");
        assert_eq!(in_sentence("Tctl (rmsdk)"), "Tctl (rmsdk)");
        assert_eq!(in_sentence("PPT"), "PPT");
        assert_eq!(in_sentence("SoC voltage"), "SoC voltage");
        assert_eq!(in_sentence("3D load"), "3D load");
    }
}
