//! The estimated wall power chart of Measurements (DEC-144, SD2 of DEC-214, sensors.md §17), "Estimated wall power
//! (whole PC)": a chart kind of the chart list (`compose::ChartKind::Power`), added from the series picker's "Power and
//! battery" section, stored with the charts, and sized, collapsed, moved and removed as they are; at most one per page.
//! It is derived in the window from the column means of the stored CPU and graphics card power (`QuerySeriesMeans`, or
//! `QuerySeriesCoverage` from protocol 6; `power::Grid`, the N6 rules), asked only while such a chart is drawn.
//!
//! Its plot is the charts' own (`chart::draw_chart`), so it shares their linked time axis, their cursor and their axis
//! widths: the estimate of each column is the line of one series no catalogue holds ([`WALL`]), and the runs of
//! columns without an estimate are its gaps. A legend table "Wall power (estimated)" gives the value at the cursor and
//! the minimum, mean (the energy over the covered time, N6 F5) and maximum; under it stand the energy of the range with
//! its cost and covered time, the notes (an input without a value, a processor left out, an assumed power supply with
//! a link to Settings), the gap line and, over several local days, the energy of each day in a fold.

use super::column::TimeColumn;
use super::compose::{self, HeaderAction};
use super::gaps::{self, Interval};
use super::legend::{self, RowValues};
use super::{Chart, HistoryData, HistoryState, MAX_CHARTS, chart};
use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::model::{Domain, SeriesInfo};
use crate::ui::palette::Dash;
use crate::ui::power::{self, Derived, Grid, Sources};
use crate::ui::source::{Command, SourceError};
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::power::{Input, Missing, Psu};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_wire::ui::{Column, Gap, GapReason, SeriesData, SeriesEnvelope};
use std::collections::BTreeSet;
use std::sync::Arc;

/// The chart's title.
pub const TITLE: &str = "Estimated wall power (whole PC)";

/// The row of its legend table, which names the row's values ("Measurements Wall power (estimated) mean").
pub const ROW: &str = "Wall power (estimated)";

/// The fold of the energy of each local day.
pub const DAYS: &str = "Energy per day";

/// The link to Settings beside the assumed power supply.
pub const CHOOSE_LINK: &str = "Choose your power supply in Settings";

/// The picker's entry (DEC-214), first in "Power and battery": the heading [`ENTITY`] and a check box showing
/// [`PICKER_TEXT`], named [`PICKER_NAME`] as the series are ("<caption> (<unit>)").
pub const ENTITY: &str = "Whole PC";
pub const PICKER_TEXT: &str = "Estimated wall power (W)";
pub const PICKER_NAME: &str = "Whole PC: Estimated wall power (W)";

/// What the picker's search reads for the entry (its section, name, unit and what it gives).
pub const PICKER_WORDS: &str =
    "Power and battery Whole PC: Estimated wall power (W) estimate energy kWh cost";

/// The key of the former "Power (estimated)" section's open state in the preferences (`[sections]`): an open section
/// becomes one chart, once ([`settle`]), and the key is no longer written.
const SECTION: &str = "history_power";

/// Most columns asked: the plot's width is never above it, and a 31-day range still splits into whole days.
pub const MAX_COLUMNS: u16 = 1024;

/// The id the estimate is drawn under, as the line of one series: no series of the catalogue has it.
pub const WALL: SeriesId = SeriesId(u32::MAX);

/// The accessible name of the chart's line `part` ("energy", "missing", "left out", "estimate", "power supply",
/// "state", "error", "gaps", "cursor row", "day 1"): "Measurements Estimated wall power (whole PC): energy".
pub fn node(part: &str) -> String {
    format!("Measurements {TITLE}: {part}")
}

/// The accessible name of the legend table's cell `cell` ("at cursor", "min", "mean", "max").
pub fn cell(cell: &str) -> String {
    format!("Measurements {ROW} {cell}")
}

/// "Energy over the range: 3.21 kWh, about 0.99 EUR (estimated, covers 6 h 10 min)", with
/// [`power::APPROXIMATE`] when the service sent no sample counts for minute or hour columns.
pub fn energy_line(
    p: &FormatProfile,
    d: &Derived,
    setting: &crate::ui::prefs::PowerSetting,
) -> String {
    format!(
        "Energy over the range: {} ({}, covers {}{})",
        power::energy_and_cost(p, &d.total, setting),
        power::ESTIMATED,
        p.duration(d.total.covered_us as f64 / 1e6),
        if d.approximate {
            format!("; {}", power::APPROXIMATE)
        } else {
            String::new()
        }
    )
}

/// The chart's query, its answer and what its plot draws, and the power chart wanted at the end of the page.
#[derive(Debug, Clone, Default)]
pub struct PowerView {
    /// The `QuerySeriesMeans` of the estimate's inputs, and its answer.
    asked: power::Asked,
    /// How many answers the chart took: a new one derives the plot's data again.
    replies: u64,
    /// The page's refresh count when the chart last asked: "Refresh" (and F5) asks it again on an unchanged range, as
    /// it queries the series charts again (BC-221).
    refreshed: u64,
    /// The estimate of the latest answer and what it was derived from, derived again only when one of them changes
    /// (BC-175: derived at every frame, a year of hourly columns took 9 ms per frame in a release build).
    derived: Option<(Basis, Arc<Derived>)>,
    /// The plot's data and what it was derived from.
    drawn: Option<Drawn>,
    /// A power chart is to be added at the end once the charts are set ([`HistoryState::want_power_chart`]).
    wanted: bool,
    /// The page scrolls to the power chart when it next draws it.
    scroll: bool,
}

impl PowerView {
    /// Takes the answer of the chart's query; `false` if the request is not its own.
    pub fn accept(&mut self, request: u64, result: &power::Answer) -> bool {
        let ours = self.asked.accept(request, result);
        if ours {
            self.replies = self.replies.wrapping_add(1);
        }
        ours
    }
}

/// What an estimate was derived from ([`PowerView::derived`]): the answer, counted by the chart's replies, the range,
/// the power supply, the inputs and the format of its days.
#[derive(Debug, Clone, PartialEq)]
struct Basis {
    replies: u64,
    range: (Timestamp, Timestamp),
    psu: Psu,
    sources: Sources,
    profile: FormatProfile,
}

/// The plot's data of one answer and power supply ([`plot_data`]); its request id is new for each, so that the plot
/// derives its lines again only then (UIR-38).
#[derive(Debug, Clone)]
struct Drawn {
    replies: u64,
    psu: Psu,
    data: HistoryData,
}

impl HistoryState {
    /// Adds the estimated wall power chart at the end (DEC-214), or says why not: the page has it already (it is one
    /// chart, of no series), or holds [`MAX_CHARTS`] charts.
    pub(super) fn add_power_chart(&mut self) -> Result<(), String> {
        if self.charts.iter().any(Chart::is_power) {
            return Err(format!("The page shows {TITLE} already"));
        }
        if self.chart_count() >= MAX_CHARTS {
            return Err(format!("The page takes at most {MAX_CHARTS} charts"));
        }
        self.charts.push(Chart::power());
        Ok(())
    }

    /// Asks for the estimated wall power chart (a click on Now's Power (estimated) tile): it is added at the end once
    /// the charts are set, if the page has none and room ([`settle`]), and the page scrolls to it.
    pub(crate) fn want_power_chart(&mut self) {
        self.power.wanted = true;
        self.power.scroll = true;
    }

    /// BC-2964: "All" on a page of power charts only narrows to the span of the estimate, as `narrow_to_data` narrows
    /// a page with series charts to their data (a power chart has no series answer to read; nor has the lanes item,
    /// item 298, which may stand beside it). Once the answer to the columns of the fitting round's range is in
    /// (`answered`, whose estimate is `d`), the next round is the span of its columns with an estimate, within the
    /// round: another fitting pass while that span is under a quarter of the round's, the last one otherwise. Nothing
    /// without an estimate, or for an answer to another range.
    fn narrow_to_power(&mut self, answered: &Grid, d: &Derived) {
        let Some(round) = self.round.filter(|r| r.fitting) else {
            return;
        };
        if !self.charts.iter().any(Chart::is_power) || self.charts.iter().any(Chart::of_series) {
            return;
        }
        if grids((round.from, round.to), &self.power.asked).1 != *answered {
            return;
        }
        let (Some((first, _)), Some((last, _))) = (d.points.first(), d.points.last()) else {
            return;
        };
        let from = (*first).max(round.from.micros());
        let to = last
            .saturating_add(answered.width_us)
            .min(round.to.micros());
        if from >= to {
            return;
        }
        let span = i128::from(round.to.micros()) - i128::from(round.from.micros());
        let again = (i128::from(to) - i128::from(from)) * 4 < span;
        self.narrow = Some((
            Timestamp::from_micros(from),
            Timestamp::from_micros(to),
            again,
        ));
        self.dirty = true;
    }
}

/// DEC-214: once the charts are set (stored, or the default charts), the power chart asked for
/// ([`HistoryState::want_power_chart`]) and an open "Power (estimated)" section stored by an earlier version
/// (`[sections] history_power = true`) become one power chart at the end, if the page has none and room. The section's
/// key is dropped then, so that it applies once and is no longer written. As any change of the charts, it keeps
/// default charts built in the first seconds of a connection as they are (LE-11, `settle_defaults`).
pub(super) fn settle(app: &mut App) {
    if !app.history.defaults_set {
        return;
    }
    let stored = app.view.sections.remove(SECTION) == Some(true);
    let h = &mut app.history;
    if stored || h.power.wanted {
        h.power.wanted = false;
        // A page that has the chart keeps it; a full page stays as it is.
        h.add_power_chart().ok();
        if !h.charts.iter().any(Chart::is_power) {
            h.power.scroll = false;
        }
    }
}

/// DEC-214: the answer a page without a chart of series (the power chart, the lanes item of item 298) takes its range
/// line and range from, as it has no series answer: the latest round's range, at the tier of the power chart's answer
/// (raw samples before one, or without a power chart). `None` on a page with a series chart, or before a round.
pub(super) fn page_data(app: &App) -> Option<HistoryData> {
    let h = &app.history;
    if h.charts.is_empty() || h.charts.iter().any(Chart::of_series) {
        return None;
    }
    let round = h.round?;
    let tier = match h.power.asked.answer() {
        Some((_, Ok((data, _)))) => data.tier,
        _ => perfy_wire::ui::Tier::Raw,
    };
    Some(HistoryData {
        request: 0,
        from: round.from,
        to: round.to,
        px: round.px,
        tier,
        envelopes: std::collections::BTreeMap::new(),
        not_read: Default::default(),
    })
}

/// What the page gives a power chart: the range it shows, its cursor, whether the cursor is held (drawn where the
/// pointer is not, LD-11), whether it was placed from Bottlenecks and holds under a pointer at rest (SD10), the
/// page's gaps (PA-10) and the page's time column (item 293).
pub(super) struct PageView<'a> {
    pub range: (Timestamp, Timestamp),
    pub cursor: Option<Timestamp>,
    pub pinned: bool,
    pub held: bool,
    pub gaps: &'a [Interval],
    /// Item 585: the not-read spans of the page's witness series, counted apart in the page's gaps, and the count of
    /// older spans they left out (review 585-window-3).
    pub not_read: (&'a [(i64, i64)], u32),
    pub column: TimeColumn,
}

/// What the header and the pointer did on a power chart.
#[derive(Debug, Default)]
pub(super) struct Output {
    pub header: Option<HeaderAction>,
    pub chart: chart::ChartOutput,
}

/// What the chart has to draw this frame.
enum Got {
    /// No CPU power series: no estimate, and why.
    NoCpu(String),
    /// Nothing answered yet.
    Loading,
    /// The query failed.
    Failed(SourceError),
    /// The estimate of the range, kept by the page's power view, which holds the plot's data too.
    Ready(Arc<Derived>),
}

/// The columns the chart asks `range` in: the base grid of the range ([`Grid::of`], at most [`MAX_COLUMNS`]) and the
/// grid asked, in columns at least one bucket wide once the store answered the range from a tier coarser than its
/// columns (N6 F3, [`power::Asked::floor_us`]).
fn grids(range: (Timestamp, Timestamp), asked: &power::Asked) -> (Grid, Grid) {
    let (from, to) = range;
    let base = Grid::of(from, to, MAX_COLUMNS);
    let grid = Grid::at_least(from, to, MAX_COLUMNS, asked.floor_us(&base));
    (base, grid)
}

/// Asks the store for the estimate's inputs over the columns of `range` ([`grids`]) when they or the inputs changed,
/// or "Refresh" was used since the last request (BC-221), and derives the estimate of `range` from the latest answer
/// with `psu`, again only when the answer, the range, the supply, the inputs or the format changed (BC-175). A new
/// answer or another power supply derives the plot's data again ([`plot_data`]); a new answer to the fitting round of
/// "All" narrows a page of power charts only (`HistoryState::narrow_to_power`).
fn ask(app: &mut App, range: (Timestamp, Timestamp), psu: &Psu, s: &Sources) -> Got {
    if s.cpu.is_empty() {
        return Got::NoCpu(power::missing_text(Missing::NoValue(Input::Cpu), s));
    }
    let (base, grid) = grids(range, &app.history.power.asked);
    let key: power::Key = (grid, s.all_ids());
    let refresh = app.history.refresh;
    let view = &app.history.power;
    if app.model.is_connected() && (view.asked.wants(&key) || view.refreshed != refresh) {
        let request = app.request_id();
        let query = grid.query(&key.1);
        let view = &mut app.history.power;
        view.asked.sent(request, key, base);
        view.refreshed = refresh;
        app.send(Command::QueryMeans { request, query });
    }
    let view = &app.history.power;
    let stale = view
        .drawn
        .as_ref()
        .is_none_or(|d| d.replies != view.replies || d.psu != *psu);
    let fresh = stale.then(|| app.request_id());
    let basis = Basis {
        replies: app.history.power.replies,
        range,
        psu: *psu,
        sources: s.clone(),
        profile: app.profile.clone(),
    };
    let view = &mut app.history.power;
    let Some(((answered, _), answer)) = view.asked.answer() else {
        return Got::Loading;
    };
    let answered = *answered;
    match answer {
        Err(e) => Got::Failed(e.clone()),
        Ok((data, means)) => {
            let d = match view.derived.as_ref().filter(|(b, _)| *b == basis) {
                Some((_, kept)) => Arc::clone(kept),
                None => {
                    let d = power::derive(psu, s, &answered, range, data, means, &basis.profile);
                    let d = Arc::new(d);
                    view.derived = Some((basis, Arc::clone(&d)));
                    d
                }
            };
            if let Some(request) = fresh {
                view.drawn = Some(Drawn {
                    replies: view.replies,
                    psu: *psu,
                    data: plot_data(request, &answered, (data, &means.not_read), &d, s),
                });
                app.history.narrow_to_power(&answered, &d);
            }
            Got::Ready(d)
        }
    }
}

/// The plot's data of `data`, the answer to the query of `grid`, whose estimate is `d`: the estimate of each column
/// with one as the line of [`WALL`] (one value per column, so no band), and each run of columns without an estimate
/// before the last one with an estimate as a gap, named by the gap of a power input of `s` the store reported at the
/// column's middle (sleep, the service stopped), else "no data". The line breaks at those gaps and the plot shades them
/// as on the other charts; after the last estimate nothing is shaded (the newest column may not be answered yet). Item
/// 585 (BC-3546): a column of no data whose middle lies in a span of a power input whose stored data the service did
/// not read (`not_read`, per series of `data` in its order) is a not-read span of the estimate, drawn and counted as on
/// the other charts.
fn plot_data(
    request: u64,
    grid: &Grid,
    (data, not_read): (&SeriesData, &[perfy_wire::ui::SeriesNotRead]),
    d: &Derived,
    s: &Sources,
) -> HistoryData {
    let start_of = |c: u16| {
        grid.from
            .micros()
            .saturating_add(grid.width_us.saturating_mul(i64::from(c)))
    };
    // The column of a start; none before the grid, past it, or on a grid without width.
    let index = |start: i64| -> Option<u16> {
        let offset = start.checked_sub(grid.from.micros())?;
        u16::try_from(offset.checked_div_euclid(grid.width_us)?)
            .ok()
            .filter(|c| *c < grid.px)
    };
    let columns: Vec<Column> = d
        .points
        .iter()
        .filter_map(|(start, w)| {
            let v = *w as f32;
            let index = index(*start).filter(|_| v.is_finite())?;
            Some(Column {
                index,
                first: v,
                min: v,
                max: v,
                last: v,
            })
        })
        .collect();
    let estimated: BTreeSet<u16> = columns.iter().map(|c| c.index).collect();
    let inputs = s.power_ids();
    let reported: Vec<&Gap> = data
        .series
        .iter()
        .filter(|e| inputs.contains(&e.id))
        .flat_map(|e| e.gaps.iter())
        .collect();
    let inputs_not_read = super::NotRead::of(
        (grid.from, grid.to()),
        data.series.iter().map(|e| e.id),
        not_read,
    );
    let mut unread: Vec<(i64, i64)> = Vec::new();
    let mut gaps: Vec<Gap> = Vec::new();
    let last = columns.last().map_or(0, |c| c.index);
    for c in (0..last).filter(|c| !estimated.contains(c)) {
        let start = start_of(c);
        let end = start.saturating_add(grid.width_us);
        let middle = start.saturating_add(grid.width_us / 2);
        let reason = gaps::at(reported.iter().copied(), Timestamp::from_micros(middle))
            .map_or(GapReason::Unknown, |g| g.reason);
        if reason == GapReason::Unknown
            && inputs
                .iter()
                .any(|id| inputs_not_read.at(*id, middle).is_some())
        {
            unread.push((start, end));
        }
        match gaps.last_mut() {
            Some(g) if g.to.micros() == start && g.reason == reason => {
                g.to = Timestamp::from_micros(end);
            }
            _ => gaps.push(Gap {
                from: Timestamp::from_micros(start),
                to: Timestamp::from_micros(end),
                reason,
            }),
        }
    }
    HistoryData {
        request,
        from: grid.from,
        to: grid.to(),
        px: grid.px,
        tier: data.tier,
        envelopes: [(
            WALL,
            SeriesEnvelope {
                id: WALL,
                columns,
                gaps,
            },
        )]
        .into_iter()
        .collect(),
        // Review 585-tests-5: with the count of older spans its inputs left out.
        not_read: super::NotRead::one(
            WALL,
            (
                unread,
                inputs_not_read.left_out_among(inputs.iter().copied()),
            ),
            (grid.from, grid.to()),
        ),
    }
}

/// The series the plot draws the estimate as ([`WALL`]): watts, on the whole PC, named [`ROW`]; `None` only if the
/// fixed names were refused.
fn wall_info() -> Option<SeriesInfo> {
    let desc = SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new("power.wall").ok()?,
            entity: EntityKey::system(),
            source: SourceName::new("estimate").ok()?,
        },
        unit: Unit::Watt,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0)?,
        counter_bits: None,
    };
    Some(SeriesInfo {
        id: WALL,
        desc,
        domain: Domain::Power,
        metric_label: ROW.to_owned(),
        entity_label: ENTITY.to_owned(),
    })
}

/// The power chart's plot as the charts draw it: the series the estimate is drawn as ([`wall_info`]) and the plot's
/// data of the latest answer; `None` before an answer. The chart draws from it, and so does a pass over the page's
/// plots that reads the charts' answers, the power chart having no series answer (BC-2964).
pub(super) fn plot_view(app: &App) -> Option<(SeriesInfo, &HistoryData)> {
    let drawn = app.history.power.drawn.as_ref()?;
    Some((wall_info()?, &drawn.data))
}

/// Draws power chart `index` of `count` items, chart `number` (`spec`): its header, then, unless it is collapsed, its
/// plot and legend table (beside the plot on a wide page, as the other charts' tables), its notes, its gap line and
/// the energy per day; collapsed, the header and the cursor row. Without a CPU power series, before an answer and
/// after an error, a line in the chart's place says so (AGENTS.md section 15: the other charts keep drawing).
pub(super) fn chart(
    ui: &mut egui::Ui,
    app: &mut App,
    (index, count, number, charts): (usize, usize, usize, usize),
    spec: &Chart,
    page: &PageView<'_>,
) -> Output {
    let mut out = Output::default();
    if std::mem::take(&mut app.history.power.scroll) {
        ui.scroll_to_cursor(Some(egui::Align::Min));
    }
    out.header = compose::header(ui, (index, count, number, charts), spec, TITLE, false);
    // Item 220: without a power supply chosen the estimate assumes one, says so, and links to Settings.
    let supply = power::supply(&app.view.power.psu, &app.model);
    let s = power::sources(&app.model);
    let got = ask(app, page.range, &supply.psu, &s);
    let line = |ui: &mut egui::Ui, part: &str, text: &str| {
        if !spec.collapsed {
            widgets::named_value(ui, &node(part), text, false);
        }
    };
    let d = match got {
        Got::Ready(d) => d,
        Got::NoCpu(text) => {
            line(ui, "state", &text);
            return out;
        }
        Got::Loading => {
            line(ui, "state", "Loading");
            return out;
        }
        Got::Failed(e) => {
            line(ui, "error", &e.page_text("This chart could not be loaded"));
            return out;
        }
    };
    let profile = app.profile.clone();
    if spec.collapsed {
        if let Some(drawn) = &app.history.power.drawn {
            cursor_row(ui, &drawn.data, page.cursor, &profile);
        }
        return out;
    }
    let assumed = supply.assumed.then_some(supply.psu);
    // Item 298: the plot is named by the chart's number, as the other charts' are.
    let plot = number.saturating_sub(1);
    let (shown, clicks) = draw(ui, app, (plot, spec), page, (&d, &s), assumed, &profile);
    out.chart = shown;
    if clicks.choose {
        app.page = crate::ui::app::Page::Settings;
    }
    // The line is shown or hidden as the series of the other legend tables are.
    if clicks.toggle && !app.history.hidden.remove(&WALL) {
        app.history.hidden.insert(WALL);
    }
    out
}

/// What was clicked under the plot: the link to Settings, the legend table's check box.
#[derive(Debug, Default)]
struct Clicks {
    choose: bool,
    toggle: bool,
}

/// Draws the plot and the legend table of the estimate `d` of `s` (beside each other above 1 500 points, as the other
/// charts, with the width kept for their tables, BC-601), then the notes, the gap line and the energy per day.
/// Returns what the pointer did on the plot and what was clicked under it.
fn draw(
    ui: &mut egui::Ui,
    app: &App,
    (index, spec): (usize, &Chart),
    page: &PageView<'_>,
    (d, s): (&Derived, &Sources),
    assumed: Option<Psu>,
    p: &FormatProfile,
) -> (chart::ChartOutput, Clicks) {
    let mut out = chart::ChartOutput::default();
    let mut clicks = Clicks::default();
    let Some((info, data)) = plot_view(app) else {
        return (out, clicks);
    };
    let shown = !app.history.hidden.contains(&WALL);
    let infos = [&info];
    let view = chart::ChartView {
        index,
        title: TITLE,
        height: spec.size.height(),
        infos: &infos,
        data,
        hidden: &app.history.hidden,
        range: page.range,
        profile: p,
        cursor: page.cursor,
        pinned: page.pinned,
        held: page.held,
        live: None,
        column: page.column,
    };
    // The swatch takes the line's style, from the rule the plot draws it with.
    let swatch = chart::legend_rows(&infos, ui.visuals())
        .first()
        .map_or((ui.visuals().text_color(), Dash::Solid), |r| {
            (r.colour, r.dash)
        });
    let gap = ui.spacing().item_spacing.x;
    let kept = legend::kept_width(ui.ctx(), super::TABLE_WIDTH);
    if super::table_beside(ui.available_width(), gap, kept) {
        ui.horizontal_top(|ui| {
            let w = ui.available_width() - kept - gap;
            out = ui
                .allocate_ui_with_layout(
                    egui::vec2(w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| chart::draw_chart(ui, &view),
                )
                .inner;
            let v = row_values(data, d, out.hover.or(page.cursor), p);
            let row = (index, swatch, shown);
            let taken = ui
                .vertical(|ui| {
                    clicks.toggle = table(ui, row, &v, p, (legend::BESIDE_BASIS, false));
                })
                .response
                .rect
                .width();
            legend::keep_width(ui.ctx(), kept, taken);
        });
    } else {
        out = chart::draw_chart(ui, &view);
        let v = row_values(data, d, out.hover.or(page.cursor), p);
        // BC-305: on a narrow page the table drops its min and mean columns.
        let form = widgets::WideForm::new(("perfy-history-power-legend", index));
        let compact = !form.fits(ui);
        let basis = ui.available_width();
        let taken = ui
            .scope(|ui| {
                clicks.toggle = table(ui, (index, swatch, shown), &v, p, (basis, compact));
            })
            .response
            .rect
            .width();
        if !compact {
            form.measured(ui, basis, taken);
        }
    }
    clicks.choose = notes(ui, app, (d, s), assumed, p);
    // Item 296: the gap line counts the estimate's gaps (its one value series) and stands only where it says
    // something the status line's count of the page's gaps does not.
    legend::gap_line(
        ui,
        TITLE,
        (
            gaps::chart_lacking(&infos, data, page.gaps).as_slice(),
            &gaps::chart_not_read(&infos, data),
            gaps::chart_left_out(&infos, data),
        ),
        (page.gaps, page.not_read),
        page.range,
        p,
    );
    days(ui, app, d, p);
    (out, clicks)
}

/// The values of the legend row with the cursor at `at`: the column's estimate under it ([`at_cursor`]); the least
/// and greatest estimate of the columns; the mean wall power, the energy over the covered time (N6 F5). A dash
/// without a value.
fn row_values(
    data: &HistoryData,
    d: &Derived,
    at: Option<Timestamp>,
    p: &FormatProfile,
) -> RowValues {
    let none = || "\u{2013}".to_owned();
    let watts = |v: f64| power::watts(p, v);
    let estimates = || d.points.iter().map(|(_, w)| *w).filter(|w| w.is_finite());
    RowValues {
        at_cursor: at.map_or_else(none, |t| at_cursor(data, t, p)),
        min: estimates().reduce(f64::min).map_or_else(none, watts),
        mean: d.total.mean_w().map_or_else(none, watts),
        max: estimates().reduce(f64::max).map_or_else(none, watts),
    }
}

/// The estimate at time `t`: its column's, or the nearest column's within one column (`chart::column_at`); inside a
/// gap "no data (<cause> <from>-<to>, <duration>)" (UIR-28); "no data" farther from an estimate; a dash outside the
/// answer. Review 585-window-1: inside a not-read span of the estimate, "not read (...)" (`legend::not_read_at`).
fn at_cursor(data: &HistoryData, t: Timestamp, p: &FormatProfile) -> String {
    let Some(env) = data.envelopes.get(&WALL) else {
        return "no data".to_owned();
    };
    if t < data.from || t >= data.to {
        return "\u{2013}".to_owned();
    }
    if let Some(c) = chart::column_at(env, data, t, None) {
        return power::watts(p, f64::from(c.last));
    }
    let gap = gaps::at(&env.gaps, t);
    // Review 585-window-1: a column without an estimate inside a not-read span of an input, shaded and counted as not
    // read, is worded so here too.
    if let Some(text) = legend::not_read_at(data, WALL, gap, t, p) {
        return text;
    }
    match gap {
        Some(g) => format!(
            "no data ({} {}\u{2013}{}, {})",
            legend::gap_label(g.reason),
            p.time(g.from),
            p.time(g.to),
            p.duration(g.to.micros_since(g.from) as f64 / 1e6)
        ),
        None => "no data".to_owned(),
    }
}

/// The legend table, in the columns of the other charts' tables (UIR-14): the check box "Show Wall power
/// (estimated)" (`shown`), the swatch of the line, [`ROW`], the value at the cursor and the minimum, mean and maximum
/// over the range in cells of fixed width (BC-766), each a named value ([`cell`]); the heading of each value column
/// ends at the edge of its values. The `compact` form (a narrow page, BC-305) leaves the minimum and the mean to the
/// name's hover text. The name's width is a share of `basis` points. Returns whether the check box was clicked.
fn table(
    ui: &mut egui::Ui,
    (index, (colour, dash), shown): (usize, (egui::Color32, Dash), bool),
    v: &RowValues,
    p: &FormatProfile,
    (basis, compact): (f32, bool),
) -> bool {
    let mut clicked = false;
    let heads: &[&str] = if compact {
        &["Series", "At cursor", "Max"]
    } else {
        &["Series", "At cursor", "Min", "Mean", "Max"]
    };
    let (name_width, cursor_cap) = legend::column_widths(basis, compact);
    let widest = power::watts(p, 9_999.0);
    let value = widgets::live::texts_width(ui, [widest.as_str(), "Min", "Mean", "Max"]);
    let cursor =
        widgets::live::texts_width(ui, [widest.as_str(), "no data", "At cursor"]).min(cursor_cap);
    egui::Grid::new(("history-power-legend", index))
        .striped(true)
        .num_columns(heads.len() + 2)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            widgets::empty_cell(ui);
            widgets::empty_cell(ui);
            for &head in heads {
                match head {
                    "Series" => {
                        ui.label(RichText::new(head).strong());
                    }
                    "At cursor" => {
                        widgets::live::head(ui, head, cursor);
                    }
                    _ => {
                        widgets::live::head(ui, head, value);
                    }
                }
            }
            ui.end_row();
            let mut checked = shown;
            let r = ui.add(egui::Checkbox::without_text(&mut checked));
            r.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, true, shown, format!("Show {ROW}"))
            });
            clicked = r.clicked();
            let (rect, _) = ui.allocate_exact_size(legend::SWATCH, egui::Sense::hover());
            legend::paint_swatch(ui.painter(), rect, colour, dash);
            let hover = if compact {
                format!("{ROW}\nMin {}, mean {}, max {}", v.min, v.mean, v.max)
            } else {
                ROW.to_owned()
            };
            ui.scope(|ui| {
                ui.set_max_width(name_width);
                ui.add(egui::Label::new(ROW).truncate())
                    .on_hover_text(hover);
            });
            widgets::live::cell(ui, cursor, |ui| {
                widgets::named_value(ui, &cell("at cursor"), &v.at_cursor, false)
                    .on_hover_text(&v.at_cursor)
            });
            let cells = [("min", &v.min), ("mean", &v.mean), ("max", &v.max)];
            for (name, text) in cells.iter().skip(if compact { 2 } else { 0 }) {
                widgets::live::cell(ui, value, |ui| {
                    widgets::named_value(ui, &cell(name), text, false)
                });
            }
            ui.end_row();
        });
    clicked
}

/// The cursor row of the collapsed chart (UIR-30), the named value "Measurements <title>: cursor row": "At 13:42:10:
/// Wall power (estimated) 481 W", or the last column's estimate while the page has no cursor ("Last: ...").
fn cursor_row(ui: &mut egui::Ui, data: &HistoryData, cursor: Option<Timestamp>, p: &FormatProfile) {
    let value = match cursor {
        Some(t) => at_cursor(data, t, p),
        None => data
            .envelopes
            .get(&WALL)
            .and_then(|e| e.columns.last())
            .map_or_else(
                || "no data".to_owned(),
                |c| power::watts(p, f64::from(c.last)),
            ),
    };
    let when = cursor.map_or_else(
        || "Last".to_owned(),
        |t| {
            format!(
                "At {}",
                super::chart::cursor_label(p, t, (data.from, data.to))
            )
        },
    );
    widgets::named_value(
        ui,
        &node("cursor row"),
        &format!("{when}: {ROW} {value}"),
        false,
    );
}

/// The lines under the chart: the energy of the range ([`energy_line`]); the time without an estimate and the input
/// missing; the time a processor was left out (#185); "No estimate in this range" when no column has one; the power
/// supply the estimate assumes, with the link to Settings (item 220). Returns whether the link was clicked.
fn notes(
    ui: &mut egui::Ui,
    app: &App,
    (d, s): (&Derived, &Sources),
    assumed: Option<Psu>,
    p: &FormatProfile,
) -> bool {
    widgets::named_value(
        ui,
        &node("energy"),
        &energy_line(p, d, &app.view.power),
        true,
    );
    if let Some(m) = d.first_missing.filter(|_| d.missing_us > 0) {
        widgets::named_value(
            ui,
            &node("missing"),
            &format!(
                "No estimate for {} of it: {}",
                p.duration(d.missing_us as f64 / 1e6),
                power::missing_reason(m, s)
            ),
            false,
        );
    }
    // #185: time whose estimate left a processor's CPU power out, worded as a missing input.
    if let Some(reason) = power::left_out_reason(&d.left_out).filter(|_| d.left_out_us > 0) {
        widgets::named_value(
            ui,
            &node("left out"),
            &format!(
                "Left out for {} of it: {reason}",
                p.duration(d.left_out_us as f64 / 1e6)
            ),
            false,
        );
    }
    if d.points.is_empty() {
        widgets::named_value(ui, &node("estimate"), "No estimate in this range", false);
    }
    let mut choose = false;
    if let Some(psu) = assumed {
        ui.horizontal_wrapped(|ui| {
            let text = format!("{}.", power::assumed_text(p, &psu));
            widgets::named_value(ui, &node("power supply"), &text, false);
            choose = widgets::link(ui, CHOOSE_LINK).clicked();
        });
    }
    choose
}

/// The energy of each local day of the range in a fold, closed by default ([`DAYS`]), when the range spans more than
/// one: "16.11.2026: 1.21 kWh, about 0.36 EUR", each the named value "Measurements <title>: day <n>".
fn days(ui: &mut egui::Ui, app: &App, d: &Derived, p: &FormatProfile) {
    if d.days.len() < 2 {
        return;
    }
    egui::CollapsingHeader::new(DAYS)
        .id_salt("perfy-history-power-days")
        .default_open(false)
        .show(ui, |ui| {
            for (i, (day, e)) in d.days.iter().enumerate() {
                widgets::named_value(
                    ui,
                    &node(&format!("day {}", i + 1)),
                    &format!("{day}: {}", power::energy_and_cost(p, e, &app.view.power)),
                    false,
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::ui::Tier;

    /// 100 columns of 10 s from 0, the CPU power `cpu` (id 1) and a card's board power (id 2) in every column.
    fn grid() -> Grid {
        Grid {
            from: Timestamp::from_micros(0),
            width_us: 10_000_000,
            px: 100,
        }
    }

    fn sources() -> Sources {
        Sources {
            cpu: vec![SeriesId(1)],
            cards: vec![power::Card {
                entity: "gpu/X".to_owned(),
                name: "Card".to_owned(),
                power: Some(SeriesId(2)),
                load: None,
            }],
            ..Sources::default()
        }
    }

    fn answer(gaps: Vec<Gap>) -> SeriesData {
        SeriesData {
            tier: Tier::Raw,
            series: [1, 2]
                .map(|id| SeriesEnvelope {
                    id: SeriesId(id),
                    columns: Vec::new(),
                    gaps: if id == 2 { gaps.clone() } else { Vec::new() },
                })
                .to_vec(),
        }
    }

    fn at(s: i64) -> Timestamp {
        Timestamp::from_micros(s * 1_000_000)
    }

    /// DEC-214: each column with an estimate is one value of the line; the runs of columns without one before the
    /// last estimate are gaps, named by an input's gap at their middle (a sleep) or "no data"; none after the last
    /// estimate; values that are not finite are left out.
    #[test]
    fn the_plot_data_breaks_the_line_at_the_columns_without_an_estimate() {
        let mut d = Derived::default();
        for (c, w) in [
            (0, 300.0),
            (1, 310.0),
            (4, 320.0),
            (5, f64::NAN),
            (8, 330.0),
        ] {
            d.points.push((c * 10_000_000, w));
        }
        let sleep = Gap {
            from: at(20),
            to: at(40),
            reason: GapReason::Suspend,
        };
        let data = plot_data(7, &grid(), (&answer(vec![sleep]), &[]), &d, &sources());
        assert_eq!(
            (data.request, data.px, data.from, data.to),
            (7, 100, at(0), at(1000))
        );
        let env = &data.envelopes[&WALL];
        let columns: Vec<(u16, f32)> = env.columns.iter().map(|c| (c.index, c.last)).collect();
        assert_eq!(columns, [(0, 300.0), (1, 310.0), (4, 320.0), (8, 330.0)]);
        assert!(env.columns.iter().all(|c| c.min == c.max));
        let gaps: Vec<(Timestamp, Timestamp, GapReason)> =
            env.gaps.iter().map(|g| (g.from, g.to, g.reason)).collect();
        assert_eq!(
            gaps,
            [
                (at(20), at(40), GapReason::Suspend),
                (at(50), at(80), GapReason::Unknown)
            ]
        );
        // The line breaks at both gaps, and no band is drawn.
        let (segments, band) = chart::envelope_lines(env, &data, chart::Map::factor(1.0));
        assert_eq!(segments.len(), 3, "{segments:?}");
        assert!(no_band(band));
    }

    /// Item 311: a column without an estimate takes the most specific gap of the power inputs at its middle
    /// (`gaps::at`): with no data of the CPU power from 0 to 60 s and a sleep of the card's power from 20 to 40 s, the
    /// columns of the sleep read as the sleep, the others as no data. Before, the first gap in the list that held the
    /// middle named the column, so the whole run read as no data.
    #[test]
    fn a_missing_column_takes_the_most_specific_input_gap_at_its_middle() {
        let d = Derived {
            points: vec![(0, 300.0), (70_000_000, 310.0)],
            ..Derived::default()
        };
        let gap = |id: u32, from: i64, to: i64, reason| SeriesEnvelope {
            id: SeriesId(id),
            columns: Vec::new(),
            gaps: vec![Gap {
                from: at(from),
                to: at(to),
                reason,
            }],
        };
        let answer = SeriesData {
            tier: Tier::Raw,
            series: vec![
                gap(1, 0, 60, GapReason::Unknown),
                gap(2, 20, 40, GapReason::Suspend),
            ],
        };
        let data = plot_data(1, &grid(), (&answer, &[]), &d, &sources());
        let gaps: Vec<(Timestamp, Timestamp, GapReason)> = data.envelopes[&WALL]
            .gaps
            .iter()
            .map(|g| (g.from, g.to, g.reason))
            .collect();
        assert_eq!(
            gaps,
            [
                (at(10), at(20), GapReason::Unknown),
                (at(20), at(40), GapReason::Suspend),
                (at(40), at(70), GapReason::Unknown)
            ]
        );
    }

    /// Whether the band `chart::envelope_lines` gives for a series holds nothing to draw, whatever collection of
    /// bands it comes in (one optional band, or several split at the gaps).
    fn no_band<B>(band: impl IntoIterator<Item = B>) -> bool {
        band.into_iter().next().is_none()
    }

    /// AGENTS.md section 15: no estimate at all, a grid of one column and absurd column starts give empty data,
    /// without a panic.
    #[test]
    fn the_plot_data_of_no_estimate_or_absurd_columns_is_empty() {
        let mut d = Derived::default();
        let empty = plot_data(1, &grid(), (&answer(Vec::new()), &[]), &d, &sources());
        assert!(empty.envelopes[&WALL].columns.is_empty());
        assert!(empty.envelopes[&WALL].gaps.is_empty());
        d.points = vec![
            (i64::MIN, 1.0),
            (-5, 2.0),
            (i64::MAX, 3.0),
            (0, f64::INFINITY),
        ];
        let odd = Grid {
            width_us: 0,
            ..grid()
        };
        for g in [grid(), odd] {
            let data = plot_data(1, &g, (&answer(Vec::new()), &[]), &d, &sources());
            assert!(data.envelopes[&WALL].columns.is_empty(), "{g:?}");
        }
    }

    /// DEC-214: the legend row reads the column under the cursor, the cause and span of a gap, "no data" past the
    /// last estimate and a dash outside the answer; its mean is the energy over the covered time, not the mean of
    /// the columns.
    #[test]
    fn the_legend_row_reads_the_cursor_and_the_mean_of_the_energy() {
        let p = FormatProfile::day_first();
        let mut d = Derived::default();
        for (c, w) in [(0, 300.0), (1, 400.0), (4, 500.0)] {
            d.points.push((c * 10_000_000, w));
        }
        // 300 W for 10 s and 400 W for 30 s: 375 W, while the columns' mean is 400 W.
        d.total.add(300.0, 10_000_000);
        d.total.add(400.0, 30_000_000);
        let sleep = Gap {
            from: at(20),
            to: at(40),
            reason: GapReason::Suspend,
        };
        let data = plot_data(1, &grid(), (&answer(vec![sleep]), &[]), &d, &sources());
        let v = row_values(&data, &d, Some(at(15)), &p);
        assert_eq!(v.at_cursor, power::watts(&p, 400.0));
        assert_eq!(
            (v.min, v.mean, v.max),
            (
                power::watts(&p, 300.0),
                power::watts(&p, 375.0),
                power::watts(&p, 500.0)
            )
        );
        let in_gap = row_values(&data, &d, Some(at(25)), &p).at_cursor;
        assert!(in_gap.starts_with("no data (sleep "), "{in_gap}");
        assert_eq!(
            row_values(&data, &d, Some(at(200)), &p).at_cursor,
            "no data"
        );
        assert_eq!(
            row_values(&data, &d, Some(at(-5)), &p).at_cursor,
            "\u{2013}"
        );
        let none = row_values(&data, &Derived::default(), None, &p);
        assert_eq!(
            [none.at_cursor, none.min, none.mean, none.max],
            ["\u{2013}"; 4].map(str::to_owned)
        );
    }

    /// BC-2964: the fitting round of "All" on a page of the power chart alone narrows to its columns with an estimate,
    /// within the round, with another fitting pass while that span is under a quarter of the round's; not without an
    /// estimate, for an answer to another range, beside a series chart or after the last pass; absurd column starts
    /// stay within the round, without a panic.
    #[test]
    fn all_narrows_to_the_columns_with_an_estimate() {
        const HOUR: i64 = 3_600_000_000;
        let round = |hours: i64, fitting: bool| super::super::query::Round {
            from: Timestamp::from_micros(0),
            to: Timestamp::from_micros(hours * HOUR),
            px: perfy_wire::ui::MAX_QUERY_PX,
            fitting,
            refresh: 0,
        };
        let state = |charts: Vec<Chart>, round| HistoryState {
            charts,
            round: Some(round),
            dirty: false,
            ..HistoryState::default()
        };
        let estimate = |starts: &[i64]| Derived {
            points: starts.iter().map(|s| (*s, 300.0)).collect(),
            ..Derived::default()
        };
        let narrowed = |charts: Vec<Chart>, round: super::super::query::Round, answered, d| {
            let mut h = state(charts, round);
            h.narrow_to_power(answered, &d);
            (
                h.narrow
                    .map(|(a, b, again)| (a.micros(), b.micros(), again)),
                h.dirty,
            )
        };
        let year = round(366 * 24, true);
        // One hour columns over the year: two hours of estimate on its last day, then another pass over them.
        let hourly = Grid::of(year.from, year.to, MAX_COLUMNS);
        assert_eq!(hourly.width_us, HOUR);
        let last_day = 365 * 24 * HOUR;
        assert_eq!(
            narrowed(
                vec![Chart::power()],
                year,
                &hourly,
                estimate(&[last_day, last_day + HOUR])
            ),
            (Some((last_day, last_day + 2 * HOUR, true)), true)
        );
        // Ten-second columns over two hours, 90 minutes of estimate: the last pass.
        let two = round(2, true);
        let fine = Grid::of(two.from, two.to, MAX_COLUMNS);
        assert_eq!(
            narrowed(
                vec![Chart::power()],
                two,
                &fine,
                estimate(&[0, 90 * 60_000_000 - fine.width_us])
            ),
            (Some((0, 90 * 60_000_000, false)), true)
        );
        // Absurd column starts: the whole round, as the last pass.
        assert_eq!(
            narrowed(
                vec![Chart::power()],
                year,
                &hourly,
                estimate(&[i64::MIN, i64::MAX])
            ),
            (Some((0, year.to.micros(), false)), true)
        );
        let unchanged = (None, false);
        assert_eq!(
            narrowed(vec![Chart::power()], year, &hourly, estimate(&[])),
            unchanged
        );
        assert_eq!(
            narrowed(vec![Chart::power()], year, &fine, estimate(&[0])),
            unchanged
        );
        let series = Chart::of(vec![SeriesId(1)]);
        assert_eq!(
            narrowed(vec![series, Chart::power()], year, &hourly, estimate(&[0])),
            unchanged
        );
        assert_eq!(
            narrowed(
                vec![Chart::power()],
                round(366 * 24, false),
                &hourly,
                estimate(&[0])
            ),
            unchanged
        );
    }

    /// An app over the committed trace with the vendor-source fixture and the inventory of its two GPUs (the
    /// integrated one, which has no board power, is no card of the estimate), connected, with its clock at the
    /// trace's last tick, and the trace's span.
    fn connected() -> (App, (Timestamp, Timestamp)) {
        const TRACE: &[u8] =
            include_bytes!("../../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");
        let trace = perfy_replay::trace::Trace::read(TRACE).expect("the trace reads");
        let trace = crate::ui::fixture::overlay(trace).expect("the fixture overlays the trace");
        let first = trace.frames.first().expect("frames").tick;
        let end = trace.frames.last().expect("frames").tick;
        let items = [
            ("gpu.0.device", "1002:13c0"),
            ("gpu.0.kind", "integrated"),
            ("gpu.1.device", "1002:7550"),
            ("gpu.1.kind", "discrete"),
        ]
        .map(|(key, value)| perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new(key).expect("a key"),
            value: value.to_owned(),
        });
        let inventory = perfy_wire::ui::InventorySnapshot {
            taken_at: Timestamp::from_micros(0),
            items: items.to_vec(),
        };
        let feed = crate::ui::source::session::InlineFeed::new(
            crate::ui::source::trace::TraceSource::new(trace).with_inventory(inventory),
        );
        let mut app = App::new(crate::ui::app::AppConfig {
            feed: Box::new(feed),
            clock: Arc::new(perfy_model::time::ManualClock::new(end)),
            zone: crate::ui::tz::TimeZone::by_windows_name("W. Europe Standard Time"),
            prefs_store: None,
            prefs: crate::ui::prefs::Prefs::default(),
            local: Box::new(crate::ui::local::FixedLocal::default()),
            endpoint: None,
            reconnector: None,
        });
        app.poll();
        assert!(app.model.is_connected());
        (app, (first, end))
    }

    /// BC-175: the estimate of an answer is derived once while the answer, the range, the supply, the inputs and the
    /// format stay, not at every frame (a year of hourly columns took 9 ms per frame in a release build), and again
    /// over another range.
    #[test]
    fn the_estimate_is_kept_until_its_answer_or_range_changes() {
        let (mut app, range) = connected();
        let s = power::sources(&app.model);
        let titanium =
            perfy_model::power::Certification::Plus80(perfy_model::power::Tier::Titanium);
        let psu = Psu::new(titanium, 1000.0).expect("a supply");
        let ready = |app: &mut App, range| match ask(app, range, &psu, &s) {
            Got::Ready(d) => d,
            _ => panic!("no estimate"),
        };
        assert!(matches!(ask(&mut app, range, &psu, &s), Got::Loading));
        app.poll();
        let first = ready(&mut app, range);
        assert!(!first.points.is_empty());
        assert!(Arc::ptr_eq(&first, &ready(&mut app, range)), "kept");
        let shorter = (
            range.0,
            range.1.checked_add_micros(-30_000_000).expect("in range"),
        );
        let other = ready(&mut app, shorter);
        assert!(!Arc::ptr_eq(&first, &other), "another range");
        assert!(Arc::ptr_eq(&other, &ready(&mut app, shorter)), "kept");
    }

    /// The series the plot draws the estimate as is no catalogue series and is in watts.
    #[test]
    fn the_estimate_is_drawn_as_one_series_in_watts() {
        let info = wall_info().expect("the fixed names are valid");
        assert_eq!((info.id, info.desc.unit), (WALL, Unit::Watt));
        assert_eq!(info.caption(), format!("{ENTITY}: {ROW}"));
        assert_eq!(node("energy"), format!("Measurements {TITLE}: energy"));
    }

    /// Item 585 (BC-3546): a column without an estimate whose middle lies in a span of a power input whose stored data
    /// the service did not read is a not-read span of the estimate; a column of a known cause there (a sleep) is not,
    /// and neither is one outside the span. With a CPU power block not read from 0 to 30 s and a sleep of the card's
    /// power from 20 to 30 s, the estimate (columns of 10 s, estimates at 0 and 60 s) is not read from 10 to 20 s only.
    #[test]
    fn a_missing_column_in_a_not_read_span_of_an_input_is_not_read() {
        let d = Derived {
            points: vec![(0, 300.0), (60_000_000, 310.0)],
            ..Derived::default()
        };
        let answer = SeriesData {
            tier: Tier::Raw,
            series: vec![
                SeriesEnvelope {
                    id: SeriesId(1),
                    columns: Vec::new(),
                    gaps: vec![Gap {
                        from: at(0),
                        to: at(60),
                        reason: GapReason::Unknown,
                    }],
                },
                SeriesEnvelope {
                    id: SeriesId(2),
                    columns: Vec::new(),
                    gaps: vec![Gap {
                        from: at(20),
                        to: at(30),
                        reason: GapReason::Suspend,
                    }],
                },
            ],
        };
        let not_read = [
            perfy_wire::ui::SeriesNotRead {
                spans: vec![perfy_wire::timeline::NotReadSpan {
                    from: at(0),
                    to: at(30),
                    cause: perfy_wire::timeline::NotReadCause::Undecodable,
                }],
                left_out: 0,
            },
            perfy_wire::ui::SeriesNotRead::default(),
        ];
        let data = plot_data(1, &grid(), (&answer, &not_read), &d, &sources());
        assert_eq!(
            data.not_read.of_series(WALL),
            [(at(10).micros(), at(20).micros())]
        );
        let none = plot_data(1, &grid(), (&answer, &[]), &d, &sources());
        assert!(none.not_read.is_empty());
    }

    /// The answer of [`a_missing_column_in_a_not_read_span_of_an_input_is_not_read`]'s inputs: the CPU power with no
    /// sample from 0 to 60 s, `not_read` its spans, and the estimate's points at 0 and 60 s.
    fn estimate_with_unread_input(not_read: perfy_wire::ui::SeriesNotRead) -> HistoryData {
        let d = Derived {
            points: vec![(0, 300.0), (60_000_000, 310.0)],
            ..Derived::default()
        };
        let answer = SeriesData {
            tier: Tier::Raw,
            series: vec![SeriesEnvelope {
                id: SeriesId(1),
                columns: Vec::new(),
                gaps: vec![Gap {
                    from: at(0),
                    to: at(60),
                    reason: GapReason::Unknown,
                }],
            }],
        };
        plot_data(1, &grid(), (&answer, &[not_read]), &d, &sources())
    }

    /// Review 585-window-1: the power chart's value at the cursor inside a not-read span of the estimate reads "not
    /// read", as its shading and its gap line say; outside it, in the same gap, "no data". Before, it read "no data"
    /// in both.
    #[test]
    fn the_value_at_the_cursor_reads_not_read_inside_a_not_read_span_of_the_estimate() {
        let data = estimate_with_unread_input(perfy_wire::ui::SeriesNotRead {
            spans: vec![perfy_wire::timeline::NotReadSpan {
                from: at(0),
                to: at(30),
                cause: perfy_wire::timeline::NotReadCause::Undecodable,
            }],
            left_out: 0,
        });
        let p = FormatProfile::day_first();
        let (inside, outside) = (at_cursor(&data, at(15), &p), at_cursor(&data, at(45), &p));
        assert!(
            inside.starts_with("not read (the stored data do not decode, ")
                && outside.starts_with("no data ("),
            "{inside} / {outside}"
        );
    }

    /// Review 585-tests-5: the estimate carries the count of older spans its inputs left out, so that its gap line
    /// says it; before, the estimate's not-read part counted none.
    #[test]
    fn the_estimate_keeps_the_count_its_inputs_left_out() {
        let data = estimate_with_unread_input(perfy_wire::ui::SeriesNotRead {
            spans: Vec::new(),
            left_out: 7,
        });
        assert_eq!(data.not_read.left_out_among([WALL]), 7);
    }
}
