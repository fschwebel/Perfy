//! History (docs/design/ui.md §3.2): stacked egui_plot charts with linked time axes and cursor over a range preset
//! (15 min to all), from `QuerySeries` M4 envelopes: a min/max band where a column aggregates several samples, the
//! last value of each column as the line, and shaded gaps labelled with their cause. Every chart also carries a text
//! summary (last, min, max) per series and one line counting its gaps per cause, because AccessKit does not expose
//! plot contents (ui.md §6). The series picker (`picker`, UIR-31) searches every catalogue series by section (CPU,
//! GPU, board and fans, cooler, frame timing, ...) with its display unit and adds the checked ones to a new or an
//! existing chart; the default charts add the CPU and GPU temperatures and the frame rate when those series exist,
//! each quantity from one source (`defaults`, UIR-21).
//!
//! Modules (ui-review-2026-10-06.md §6): this one holds the page state and the page layout; `range` the page range,
//! its presets and the range bar; `navigator` the overview of the whole history that the range bar opens under it
//! (item 295); `query` the request and its answer, `chart` one plot, `column` the time column every plot stands in
//! (item 293), `gaps` the gaps drawn by cause, `axis` the time and value axes, `legend` the series names, gap causes
//! and summaries, `cpu` the CPU chart of section 3.1, `power` the estimated wall power chart (DEC-214), and
//! `defaults` what the default charts take.

mod axis;
mod chart;
mod column;
mod compose;
mod context;
mod cpu;
mod defaults;
mod gaps;
mod legend;
mod limiters;
mod navigator;
mod picker;
mod power;
mod query;
mod range;
mod readout;
mod views;

pub use axis::{temperature_bounds, time_spacer, time_ticks, value_spacer};
pub use chart::plot_id;
pub use compose::{Chart, ChartKind, ChartSize};
pub use context::{
    BEYOND_NOTE as LANES_BEYOND_NOTE, BEYOND_TEXT as LANES_BEYOND_TEXT, MAX_SHARES as LANES_SHARES,
    NAMES as LANE_NAMES, NODE as LANES_NODE, NOT_ASKED_TEXT as LANES_NOT_ASKED_TEXT,
    PENDING_TEXT as LANES_PENDING_TEXT, PICKER_NAME as LANES_PICKER_NAME, TITLE as LANES_TITLE,
    node as lanes_node, percents, session_zoom, share_node as lanes_share_node,
};
pub use defaults::DEFAULT_CHARTS;
pub use gaps::{NotRead, not_read_fill};
pub use legend::{
    LegendAction, LegendRow, RowValues, at_cursor, gap_label, in_sentence, row_values, summary,
};
pub use navigator::{
    HEIGHT as OVERVIEW_HEIGHT, INSET as OVERVIEW_INSET, NAME as OVERVIEW_NAME, NAV_PX,
    REFRESH_S as OVERVIEW_REFRESH_S,
};
pub use power::{
    CHOOSE_LINK as POWER_CHOOSE_LINK, DAYS as POWER_DAYS, MAX_COLUMNS as POWER_COLUMNS,
    PICKER_NAME as POWER_PICKER_NAME, ROW as POWER_ROW, TITLE as POWER_TITLE, cell as power_cell,
    node as power_node,
};
pub use query::{FIT_PX, QUERY_PX};
pub(crate) use range::shared_bar;
pub use range::{
    BACK_DEPTH, CUSTOM_HINT, CUSTOM_PATTERN, PageRange, RangePreset, ViewChange, WHEEL_SETTLE,
    custom_range, custom_text, live_interval_us, parse_custom,
};
pub use readout::{NO_CURSOR, NO_GAPS, OUTSIDE_BOTTLENECKS, WHAT_LIMITED};
pub use views::{VIEWS, names as view_names};

use crate::ui::app::App;
use crate::ui::model::{Connection, Model, SeriesInfo};
use crate::ui::source::SourceError;
use crate::ui::widgets;
use eframe::egui;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{SeriesEnvelope, Tier};
use std::collections::{BTreeMap, BTreeSet};

/// The data of one answered query: one chart's series over the queried range.
#[derive(Debug, Clone)]
pub struct HistoryData {
    /// The id of the query this answers. A new answer has a new id, so a chart keeps what it derives from an
    /// answer (bands, segments, heat strip) under it and derives it again only for a new answer (UIR-38).
    pub request: u64,
    pub from: Timestamp,
    pub to: Timestamp,
    pub px: u16,
    pub tier: Tier,
    pub envelopes: BTreeMap<SeriesId, SeriesEnvelope>,
    /// Item 585: the spans of each series whose stored data the service did not read (protocol 11), none from an
    /// older service.
    pub not_read: NotRead,
}

/// The History page's state.
#[derive(Debug, Clone)]
pub struct HistoryState {
    /// The preset, the page range while no span is chosen.
    pub range: RangePreset,
    /// A span chosen on a chart (UIR-15): it replaces the preset until a preset is chosen again.
    view: Option<(Timestamp, Timestamp)>,
    /// Previous page ranges, the latest last, at most [`BACK_DEPTH`].
    back: Vec<PageRange>,
    /// While wheel steps arrive: the egui time after which the page queries the range they reached.
    wheel_until: Option<f64>,
    /// The page range ends at the clock and moves with it (UIR-27, UIR-D20).
    follow: bool,
    /// While following: the clock reading at which the charts are queried again.
    live_due: Option<Timestamp>,
    /// The latest round was sent because following live data was due, not because the range changed.
    live_refresh: bool,
    /// How many times "Refresh" or F5 asked for the charts again (`query::Round::refresh`).
    refresh: u64,
    /// While "Custom" is open: the texts of its "From" and "To" fields (UIR-27).
    custom: Option<(String, String)>,
    /// Why the custom range was refused, until it is accepted or closed.
    custom_error: Option<String>,
    /// The navigator's queries and answer (UIR-27).
    nav: navigator::Navigator,
    /// The charts, in page order (UIR-30).
    pub charts: Vec<Chart>,
    /// The series picker (UIR-31).
    picker: picker::Picker,
    /// The cursor of the charts, shared by all of them (UIR-14): the time under the pointer on any chart, else the
    /// second the readout holds (`cursor_held`, LD-11); `None` before any.
    pub cursor_x: Option<Timestamp>,
    /// Whether `cursor_x` stays while no chart is under the pointer: placed by a link from Bottlenecks, or left by
    /// the pointer (LD-11); drawn on every plot.
    cursor_pinned: bool,
    /// The latest second the cursor was on, kept while the pointer is away so that the readout's button can be
    /// reached (`readout`).
    cursor_held: Option<Timestamp>,
    /// The cursor was placed from Bottlenecks (a link, a second selected there; SD10) and holds while the pointer
    /// rests: a pointer left where a button of the other page was may stand on a plot. It goes once the pointer moves,
    /// or a pointer button is pressed, on a chart (BC-2968); a press elsewhere leaves it.
    cursor_placed: bool,
    /// The selected second of both pages (item 297, SD6, SD10): set only by a selection (a click or a key on
    /// Bottlenecks' lanes, "What limited this?", "Show in Measurements") and dropped by "Now"; Bottlenecks explains it
    /// and Measurements' cursor is placed on it. The pointer on Measurements' charts moves the cursor and leaves it
    /// (E2 of the item's review, BC-2969).
    selected: Option<Timestamp>,
    /// Series hidden through the legend tables (UIR-14).
    hidden: BTreeSet<SeriesId>,
    /// The range, width and kind of the latest round of queries (one query per chart, UIR-04).
    round: Option<query::Round>,
    /// The requests awaiting their answer: request id, the chart's series and the round.
    pending: BTreeMap<u64, (Vec<SeriesId>, query::Round)>,
    /// The latest answer per chart, keyed by the chart's series, with the round it answers.
    answers: BTreeMap<Vec<SeriesId>, (query::Round, Result<HistoryData, SourceError>)>,
    /// The range to query next: the narrowed range of "All" (and whether it is another fitting pass), or the same
    /// range at a new width.
    narrow: Option<(Timestamp, Timestamp, bool)>,
    /// The plot width in pixels, measured at each frame.
    px: u16,
    /// Once no query is pending: answered, or the first error of a chart (`App::history_answered`).
    pub data: Option<Result<(), SourceError>>,
    /// A new round of queries must be sent (range changed, refresh).
    dirty: bool,
    defaults_set: bool,
    /// The default charts were built in the first seconds of the connection, before `Model::not_collected` can tell
    /// a removed device: they are built again once, if still unchanged, when it can (LE-11).
    defaults_provisional: bool,
    /// The option of the View row chosen in this session or recognised from the charts (`views`); `None`: custom.
    chosen_view: Option<usize>,
    /// The kinds and series of the charts when the view was chosen or recognised: the view holds while they are
    /// unchanged.
    view_snapshot: views::Layout,
    /// The list of charts last examined for a view, so that a custom layout is examined once.
    view_checked: Option<views::Layout>,
    /// The Timeline runs of the page range, which the lanes item reads (`limiters`, H2-18, item 298).
    limiters: limiters::Limiters,
    /// The estimated wall power chart's query, answer and plot data (DEC-144, DEC-214).
    pub(crate) power: power::PowerView,
    /// The concrete range of the shared range, once taken (item 297, `range::Pinned`): of a preset that does not
    /// follow live data, the range both pages show (`HistoryState::fixed`); while following, the range both pages ask
    /// the Timeline for (`HistoryState::timeline_range`).
    pinned: Option<range::Pinned>,
    /// The lanes item's lanes, built once per answer (item 298).
    context: context::LanesView,
}

impl Default for HistoryState {
    fn default() -> Self {
        HistoryState {
            range: RangePreset::Min15,
            view: None,
            back: Vec::new(),
            wheel_until: None,
            follow: RangePreset::Min15.follows(),
            live_due: None,
            live_refresh: false,
            refresh: 0,
            custom: None,
            custom_error: None,
            nav: navigator::Navigator::default(),
            charts: Vec::new(),
            picker: picker::Picker::default(),
            cursor_x: None,
            cursor_pinned: false,
            cursor_held: None,
            cursor_placed: false,
            selected: None,
            hidden: BTreeSet::new(),
            round: None,
            pending: BTreeMap::new(),
            answers: BTreeMap::new(),
            narrow: None,
            px: QUERY_PX,
            data: None,
            dirty: true,
            defaults_set: false,
            defaults_provisional: false,
            chosen_view: None,
            view_snapshot: Vec::new(),
            view_checked: None,
            limiters: limiters::Limiters::default(),
            power: power::PowerView::default(),
            pinned: None,
            context: context::LanesView::default(),
        }
    }
}

/// The name of the page's gap line: the page's gaps per cause over the page range (PA-10).
pub const GAPS_NAME: &str = "Measurements gaps";

/// Most charts on the page; the Bottlenecks lanes item is no chart and does not count (item 458 (i)).
pub const MAX_CHARTS: usize = 10;

/// Above this width, in points, the legend table stands to the right of its chart (UIR-14).
const TABLE_RIGHT_ABOVE: f32 = 1500.0;

/// The width kept for a legend table on the right of its chart, at least (BC-305: the table measured about 575
/// points with the gallery's network series, more with values at the cursor; a wider table is measured and kept).
const TABLE_WIDTH: f32 = 640.0;

/// The narrowest a chart is drawn beside its legend table; below it the table goes under the chart.
const CHART_BESIDE_MIN: f32 = 760.0;

/// Whether the legend table of a chart stands to the right of the chart in `available` points, with `gap` points
/// between them and `table` points kept for the table.
pub fn table_beside(available: f32, gap: f32, table: f32) -> bool {
    available > TABLE_RIGHT_ABOVE && available - table - gap >= CHART_BESIDE_MIN
}

impl HistoryState {
    /// A fresh state showing `range`.
    pub fn with_range(range: RangePreset) -> HistoryState {
        HistoryState {
            range,
            follow: range.follows(),
            ..HistoryState::default()
        }
    }

    /// The span chosen on the page, if any.
    pub fn span(&self) -> Option<(Timestamp, Timestamp)> {
        self.view
    }

    /// Selects the second `at` and holds the cursor there, on the range the page shares with Bottlenecks: the link
    /// from Bottlenecks' Explain panel (N25, DEC-214 SD10). Before item 297, the link showed the 10 minutes around
    /// the second instead.
    pub fn show_second(&mut self, at: Timestamp) {
        let at =
            Timestamp::from_micros(at.micros().div_euclid(1_000_000).saturating_mul(1_000_000));
        self.select_second(at);
    }

    /// Applies a click in the legend table of `chart`: a click shows or hides a series, Ctrl + click shows it
    /// alone among the chart's series.
    pub fn legend_click(&mut self, action: legend::LegendAction, chart: &[SeriesId]) {
        match action {
            legend::LegendAction::Toggle(id) => {
                if !self.hidden.remove(&id) {
                    self.hidden.insert(id);
                }
            }
            legend::LegendAction::Isolate(id) => {
                for other in chart {
                    if *other == id {
                        self.hidden.remove(other);
                    } else {
                        self.hidden.insert(*other);
                    }
                }
            }
        }
    }

    /// Whether a series is hidden through a legend table.
    pub fn is_hidden(&self, id: SeriesId) -> bool {
        self.hidden.contains(&id)
    }

    fn set_defaults(&mut self, model: &Model) {
        if self.defaults_set || model.series.is_empty() {
            return;
        }
        self.defaults_set = true;
        // One source per quantity (UIR-21): the one Now shows; and the limits of PPT, TDC, EDC and Tctl (UIR-22).
        self.charts.extend(views::charts(model, 0));
        self.chosen_view = Some(0);
        self.view_snapshot = self.chart_series();
        self.view_checked = None;
        self.dirty = true;
        self.defaults_provisional = !judged(model);
    }

    /// LE-11: default charts built before `Model::not_collected` could judge are built again once it can, while the
    /// user has not changed them, so that a removed device's series leave them as they leave Now.
    fn settle_defaults(&mut self, model: &Model) {
        if !self.defaults_provisional || !judged(model) {
            return;
        }
        self.defaults_provisional = false;
        if self.chosen_view != Some(0) || self.view_snapshot != self.chart_series() {
            return;
        }
        let charts = views::charts(model, 0);
        if charts.is_empty() || views::layout_of(&charts) == self.chart_series() {
            return;
        }
        self.charts = charts;
        self.view_snapshot = self.chart_series();
        self.view_checked = None;
        self.dirty = true;
    }

    /// The kinds and series of the charts, in page order.
    fn chart_series(&self) -> views::Layout {
        views::layout_of(&self.charts)
    }

    /// Shows `charts` instead of the default charts (UIR-37: the shell resolves the charts stored by series key
    /// against the catalogue, the estimated wall power chart included); "Restore default charts" still brings the
    /// defaults back. An empty list keeps the default charts (BC-325, LUI-15): a stored empty list is no choice of the
    /// user's (a window closed while the catalogue was empty stored one), and removing the last chart in this session
    /// does not go through here.
    pub(crate) fn restore_charts(&mut self, charts: Vec<Chart>) {
        if charts.is_empty() {
            return;
        }
        // Stored charts keep their series; a default chart's title follows from them (`Chart::title`).
        self.charts = charts;
        self.defaults_set = true;
        self.dirty = true;
        // The View row recognises the layout once the catalogue is there.
        self.chosen_view = None;
        self.view_checked = None;
    }

    /// Settles the one-time offer of the lanes item to a chart list stored before it (item 298,
    /// [`HistoryState::offer_lanes`]) against the catalogue of `model`. `App::poll` calls it at every pass, whatever
    /// the page shown (BC-2971).
    pub(crate) fn settle_stored(&mut self, model: &Model) {
        self.settle_lanes(model, judged(model));
    }
}

/// Whether `Model::not_collected` can tell a series the service no longer collects: connected, past the first seconds
/// of the connection and not waiting for data (LE-11).
fn judged(model: &Model) -> bool {
    model.is_connected() && !crate::ui::tone::starting(model) && !model.waiting_for_data()
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    app.history.set_defaults(&app.model);
    app.history.settle_defaults(&app.model);
    power::settle(app);
    ui.heading("Measurements");
    // Without a chart the range has nothing to act on (LUI-15): the bar is shown disabled, with the reason.
    let charted = !app.history.charts.is_empty();
    ui.add_enabled_ui(charted, |ui| range::bar(ui, app, charted))
        .response
        .on_disabled_hover_text("The range applies to the charts: add a chart first");
    range::custom_row(ui, app);
    // The View row, "Add series" at its end (item 296).
    views::row(ui, app);
    navigator::request(app);
    picker::show(ui, app);
    if let Some(wait) = app.history.settle(ui.input(|i| i.time)) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(wait));
    }
    query::request(
        app,
        query::plot_px(
            chart_width(ui.available_width()),
            ui.ctx().pixels_per_point(),
        ),
    );
    picker::request(app);
    // Item 296: the collector's own gaps over the round's range, for the status line.
    navigator::request_page(app);
    ui.add_space(6.0);
    let profile = app.profile.clone();
    // The range line follows the first chart that has data; a page of power charts only, the round (DEC-214).
    let power_only = power::page_data(app);
    let shown = app
        .history
        .charts
        .iter()
        .filter_map(|c| app.history.answer(&c.series))
        .find_map(|a| a.as_ref().ok())
        .or(power_only.as_ref());
    let first_error = app
        .history
        .charts
        .iter()
        .filter_map(|c| app.history.answer(&c.series))
        .find_map(|a| a.as_ref().err());
    match (shown, first_error) {
        (None, None) => {
            if page_state(ui, app) {
                app.history.defaults_set = false;
                app.history.set_defaults(&app.model);
            }
        }
        (None, Some(e)) => {
            widgets::named_value(
                ui,
                "Measurements error",
                &e.page_text("The measurements could not be loaded"),
                false,
            );
        }
        (Some(data), _) => {
            // The page range: a chosen span at once, a preset as answered, ending at the clock while it follows
            // live data; "updating" until the charts show it.
            let now = app.range_end();
            let (from, to) = app.history.shown(now, (data.from, data.to));
            let tier = data.tier;
            // Item 296: the page's gaps are the collector's own over the page range (the processors' Load,
            // `navigator::page_gaps`), whatever the charts shown; without them (not answered yet, an older service),
            // those every charted series reports (PA-10). Each chart's gap line counts them too.
            let page_gaps = navigator::page_gaps(&app.history).unwrap_or_else(|| {
                gaps::page_lacking(
                    app.history
                        .charts
                        .iter()
                        .filter_map(|c| app.history.answer(&c.series))
                        .filter_map(|a| a.as_ref().ok()),
                    from,
                )
            });
            // Item 296: one status line for the range, the page's gaps and the cursor.
            // Item 585: the not-read spans of the same series, counted apart in the page's gaps.
            let page_not_read = navigator::page_not_read(&app.history).unwrap_or_else(|| {
                gaps::all_not_read(
                    app.history
                        .charts
                        .iter()
                        .filter_map(|c| app.history.answer(&c.series))
                        .filter_map(|a| a.as_ref().ok()),
                )
            });
            readout::show(
                ui,
                app,
                ((from, to), tier),
                (&page_gaps, (&page_not_read.0, page_not_read.1)),
                &profile,
            );
            // The charts keep the last answers while the collector is away (UIR-07, DEC-119).
            if let Some(note) = crate::ui::app::disconnected_note(&app.model.connection) {
                widgets::named_value(ui, "Measurements note", &note, false);
            }
            // DEC-166: a charted source that is off, once for the page (the legend keeps "no data" per series).
            let charted: Vec<SeriesId> = app
                .history
                .charts
                .iter()
                .flat_map(|c| c.series.iter().copied())
                .collect();
            crate::ui::off::history_lines(ui, &app.model, &charted);
            // Item 298: the runs of the lanes item, and their request (the range asked, and whether the shared range is
            // clipped to it).
            let asked = limiters::request(app);
            ui.add_space(4.0);
            // Item 293: one time column for every chart, from the value marks of all of them, in view or not; the charts'
            // CPU charts are built once for the column and the charts.
            let mut cpus = column::cpu_charts(ui, app);
            let column = column::of(ui, app, &cpus, now);
            let mut header = None;
            let mut action = None;
            let mut change = None;
            let mut show = None;
            // The page's cursor while the items are drawn: the time under the pointer on an item, shown by every legend
            // table from that item on (UIR-14); every item's hover goes through it (SD10, BC-2968).
            let moved =
                ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_pressed());
            let mut pointer = Pointer::start(&app.history, moved);
            // Item 298 (SD6): the pointer on the lanes moves the cursor, drawn by every chart; a click holds a second.
            let mut hold = None;
            let count = app.history.charts.len();
            let charts = app.history.chart_count();
            for (i, spec) in app.history.charts.clone().iter().enumerate() {
                ui.add_space(6.0);
                if spec.is_lanes() {
                    if let Some(a) = context::header(ui, (i, count), spec) {
                        header = Some((i, a));
                    }
                    let page = context::PageView {
                        range: (from, to),
                        asked,
                        cursor: pointer.cursor,
                        held: pointer.placed,
                        column,
                        follow: app.history.follow,
                        now,
                    };
                    let part = (
                        crate::ui::guard::Part::HistoryLanes,
                        context::TITLE,
                        context::REST,
                    );
                    let out = app.draw_part(ui, part, |ui, app| {
                        context::body(ui, app, spec.collapsed, &page)
                    });
                    if let Some(out) = out {
                        pointer.lanes(out.hover);
                        hold = hold.or(out.hold);
                        change = change.or(out.view);
                    }
                    continue;
                }
                let number = compose::number(&app.history.charts, i);
                // Item 298: a chart's plot, kept lines and legend are named by its number among the charts, not by its
                // place in the list, so that adding, moving or removing the lanes item leaves every chart's state.
                let plot = number.saturating_sub(1);
                // DEC-214: the estimated wall power chart on the page's time axis, with its own legend and notes.
                if spec.is_power() {
                    let page = power::PageView {
                        range: (from, to),
                        cursor: pointer.cursor,
                        pinned: pointer.pinned(&app.history),
                        held: pointer.placed,
                        gaps: &page_gaps,
                        not_read: (&page_not_read.0, page_not_read.1),
                        column,
                    };
                    let out = power::chart(ui, app, (i, count, number, charts), spec, &page);
                    if let Some(a) = out.header {
                        header = Some((i, a));
                    }
                    pointer.hover(out.chart.hover);
                    change = change.or(out.chart.view);
                    continue;
                }
                let chart = &spec.series;
                let infos: Vec<&SeriesInfo> = chart
                    .iter()
                    .filter_map(|id| app.model.series.get(id))
                    .collect();
                if infos.is_empty() {
                    continue;
                }
                // The CPU chart (UIR-13) draws its own lines, band, heat strip and legend rows.
                let cpu = cpus.get_mut(i).and_then(Option::take);
                let title = match (&spec.title, &cpu) {
                    (None, Some(c)) => c.title(),
                    _ => spec.title(&infos),
                };
                if let Some(a) =
                    compose::header(ui, (i, count, number, charts), spec, &title, cpu.is_some())
                {
                    header = Some((i, a));
                }
                if spec.collapsed {
                    // Collapsed (UIR-30): the title and one row of the values at the cursor.
                    if let Some(Ok(data)) = app.history.answer(chart) {
                        let rows = cpu.as_ref().map_or_else(
                            || chart::legend_rows(&infos, ui.visuals()),
                            cpu::CpuChart::legend_rows,
                        );
                        legend::cursor_row(
                            ui,
                            &title,
                            &rows,
                            data,
                            pointer.cursor,
                            &app.history.hidden,
                            &profile,
                        );
                    }
                    continue;
                }
                if let Some(note) = query::shown_note(chart) {
                    widgets::named_value(
                        ui,
                        &format!("Measurements {title}: series"),
                        &note,
                        false,
                    );
                }
                // BC-135: a chart stored with a third unit draws two and names the series it leaves out.
                if let Some(note) = compose::unit_note(&title, &infos) {
                    widgets::named_value(ui, &format!("Measurements {title}: units"), &note, false);
                }
                match app.history.answer(chart) {
                    None => {
                        widgets::named_value(
                            ui,
                            &format!("Measurements {title}: state"),
                            "Loading",
                            false,
                        );
                    }
                    Some(Err(e)) => {
                        widgets::named_value(
                            ui,
                            &format!("Measurements {title}: error"),
                            &e.page_text("This chart could not be loaded"),
                            false,
                        );
                    }
                    Some(Ok(data)) => {
                        // Hidden series are left out of the plot; colours stay by position in the chart, and the
                        // legend rows take the styles of the lines (UIR-03).
                        let rows = cpu.as_ref().map_or_else(
                            || chart::legend_rows(&infos, ui.visuals()),
                            cpu::CpuChart::legend_rows,
                        );
                        let view = chart::ChartView {
                            index: plot,
                            title: &title,
                            height: spec.size.height(),
                            infos: &infos,
                            data,
                            hidden: &app.history.hidden,
                            range: app.history.shown(now, (data.from, data.to)),
                            profile: &profile,
                            cursor: pointer.cursor,
                            pinned: pointer.pinned(&app.history),
                            held: pointer.placed,
                            live: app.history.follow.then_some(&app.model.live),
                            column,
                        };
                        let draw = |ui: &mut egui::Ui| match &cpu {
                            Some(c) if spec.per_core => c.draw_per_core(ui, &view),
                            Some(c) => c.draw(ui, &view),
                            None => chart::draw_chart(ui, &view),
                        };
                        let band_row = |ui: &mut egui::Ui| {
                            if let Some(c) = &cpu {
                                c.band_row(ui, &view);
                            }
                        };
                        // BC-305: the table keeps the width it was measured at, and the chart takes the rest
                        // after the gap between them; a table wider than kept is measured, and that pass is
                        // discarded, so that it never runs past the window.
                        let gap = ui.spacing().item_spacing.x;
                        let table = legend::kept_width(ui.ctx(), TABLE_WIDTH);
                        let wide = table_beside(ui.available_width(), gap, table);
                        let mut clicked = None;
                        let mut out = chart::ChartOutput::default();
                        if wide {
                            ui.horizontal_top(|ui| {
                                let w = ui.available_width() - table - gap;
                                out = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(w, 0.0),
                                        egui::Layout::top_down(egui::Align::Min),
                                        draw,
                                    )
                                    .inner;
                                let taken = ui
                                    .vertical(|ui| {
                                        clicked = legend::table(
                                            ui,
                                            plot,
                                            &rows,
                                            data,
                                            out.hover.or(pointer.cursor),
                                            &app.history.hidden,
                                            &profile,
                                            (legend::BESIDE_BASIS, false),
                                            &app.model,
                                        );
                                        band_row(ui);
                                    })
                                    .response
                                    .rect
                                    .width();
                                legend::keep_width(ui.ctx(), table, taken);
                            });
                        } else {
                            out = draw(ui);
                            // BC-305: on a narrow page the table drops its min and mean columns, measured as
                            // Now's tables.
                            let form = legend::form(plot);
                            let compact = !form.fits(ui);
                            let basis = ui.available_width();
                            let taken = ui
                                .scope(|ui| {
                                    clicked = legend::table(
                                        ui,
                                        plot,
                                        &rows,
                                        data,
                                        out.hover.or(pointer.cursor),
                                        &app.history.hidden,
                                        &profile,
                                        (basis, compact),
                                        &app.model,
                                    );
                                })
                                .response
                                .rect
                                .width();
                            if !compact {
                                form.measured(ui, basis, taken);
                            }
                            band_row(ui);
                        }
                        pointer.hover(out.hover);
                        legend::gap_line(
                            ui,
                            &title,
                            (
                                &gaps::chart_lacking(&infos, data, &page_gaps),
                                &gaps::chart_not_read(&infos, data),
                                gaps::chart_left_out(&infos, data),
                            ),
                            (&page_gaps, (&page_not_read.0, page_not_read.1)),
                            (from, to),
                            &profile,
                        );
                        if let Some(a) = clicked {
                            action = Some((a, chart.clone()));
                        }
                        change = change.or(out.view);
                        if let Some(id) = out.show {
                            show = Some((id, chart.clone()));
                        }
                    }
                }
            }
            // LD-11: the cursor follows the pointer on a chart; when the pointer leaves the charts, the cursor stays on
            // the second the readout names (the latest the pointer was on, or the one a link placed), drawn and with
            // its values in the legend tables, as long as the page range holds it. Before, the readout kept the
            // second while the line went and "At cursor" read "-". A placed cursor goes once the pointer, moved or
            // pressed, is on a chart (SD10).
            // Item 298 (SD6): the pointer on the lanes moves the cursor, which every chart draws, without changing the
            // held second; a click on a lane selects its second on both pages (item 297): the readout holds it and
            // Bottlenecks explains it; in a part the lanes do not show, the readout only holds it (BC-2969). A placed
            // cursor goes once the pointer, moved or pressed, is on the lanes too.
            if pointer.hovered {
                app.history.cursor_held = pointer.cursor;
                app.history.cursor_placed = false;
            }
            if pointer.on_lanes {
                app.history.cursor_placed = false;
            }
            match hold {
                Some(context::Hold::Select(at)) => app.history.select_clicked_second(at),
                Some(context::Hold::Readout(at)) => app.history.hold_second(at),
                None => {}
            }
            let held = app.history.cursor_held.filter(|t| *t >= from && *t <= to);
            app.history.cursor_pinned = !pointer.hovered && (pointer.on_lanes || held.is_some());
            app.history.cursor_x = if pointer.hovered || pointer.on_lanes {
                pointer.cursor
            } else {
                held
            };
            if let Some((i, a)) = header {
                app.history.apply_header(i, a, &app.model);
            }
            if let Some((a, chart)) = action {
                app.history.legend_click(a, &chart);
            }
            // A CPU line added from the heat strip shows even if the legend table hid it.
            if let Some((id, chart)) = show
                && app.history.is_hidden(id)
            {
                app.history
                    .legend_click(legend::LegendAction::Toggle(id), &chart);
            }
            // UIR-15: a selection, wheel step or "Back" made on a chart becomes the page range.
            if let Some(c) = change {
                app.history.apply_view(c, ui.input(|i| i.time));
                ui.ctx().request_repaint();
            }
        }
    }
}

/// The width of a chart in a page `available` points wide: the legend table takes its right part above 1 500 points.
fn chart_width(available: f32) -> f32 {
    if available > TABLE_RIGHT_ABOVE {
        available - TABLE_WIDTH
    } else {
        available
    }
}

/// The page's cursor while the items of the page are drawn (UIR-14, LD-11, SD10): the cursor the items draw and the
/// legend tables read, and whether a cursor placed from Bottlenecks holds. Every item that reports the time under the
/// pointer gives it to the page, which takes none while the placed cursor holds (BC-2968), so that the rule is the
/// page's, not each item's (E3 of the review of item 297): a chart to [`Pointer::hover`], the lanes item of item 298 to
/// [`Pointer::lanes`], whose hover moves the cursor on every chart but not the second the readout holds (SD6). The
/// items still draw no crosshair, hover label or tooltip while it holds (`ChartView::held`, `power::PageView::held`,
/// `context::PageView::held`).
#[derive(Debug, Clone, Copy)]
struct Pointer {
    /// The time under the pointer on an item, else the page's cursor (`HistoryState::cursor_x`).
    cursor: Option<Timestamp>,
    /// A chart took the time under the pointer in this frame.
    hovered: bool,
    /// The lanes item took the time under the pointer in this frame (item 298, SD6).
    on_lanes: bool,
    /// A cursor placed from Bottlenecks holds: the pointer has neither moved nor pressed in this frame.
    placed: bool,
}

impl Pointer {
    /// The page's cursor at the start of a frame of `h`; `moved` when the pointer moved, or a pointer button was
    /// pressed, in the frame.
    fn start(h: &HistoryState, moved: bool) -> Pointer {
        Pointer {
            cursor: h.cursor_x,
            hovered: false,
            on_lanes: false,
            placed: h.cursor_placed && !moved,
        }
    }

    /// Takes `hover`, the time an item reports under the pointer, as the cursor, unless a placed cursor holds.
    fn hover(&mut self, hover: Option<Timestamp>) {
        if let Some(t) = hover.filter(|_| !self.placed) {
            self.cursor = Some(t);
            self.hovered = true;
        }
    }

    /// Takes `hover`, the time the lanes item reports under the pointer (item 298, SD6), as the cursor every chart
    /// draws, without making it the second the readout holds; none while a placed cursor holds (BC-2968: before, a
    /// pointer resting on the lanes after "Show in Measurements" moved the placed cursor).
    fn lanes(&mut self, hover: Option<Timestamp>) {
        if let Some(t) = hover.filter(|_| !self.placed) {
            self.cursor = Some(t);
            self.on_lanes = true;
        }
    }

    /// Whether the items draw the cursor of `h` where the pointer is not (LD-11): it stays while no chart has the
    /// pointer, and follows the pointer on the lanes item (item 298).
    fn pinned(&self, h: &HistoryState) -> bool {
        (h.cursor_pinned || self.on_lanes) && !self.hovered
    }
}

/// The empty state of a page without a chart (LUI-15): what to do, and what the default charts are, under the
/// Bottlenecks lanes (item 298).
pub fn no_chart_text() -> String {
    let titles: Vec<String> = DEFAULT_CHARTS
        .iter()
        .enumerate()
        .map(|(i, (title, _))| {
            if i == 0 {
                (*title).to_owned()
            } else {
                // "CPU load, CPU temperatures, frame rate": lower case unless the title starts with an acronym.
                let acronym = title
                    .split(' ')
                    .next()
                    .is_some_and(|w| w.len() > 1 && w.chars().all(|c| c.is_ascii_uppercase()));
                if acronym {
                    (*title).to_owned()
                } else {
                    title.to_lowercase()
                }
            }
        })
        .collect();
    format!(
        "No chart: choose \"Add series\", or restore the default charts ({}) under the {}",
        titles.join(", "),
        context::TITLE
    )
}

/// What the page shows instead of charts (UIR-18): why there is nothing to draw and what happens next, as the named
/// value "Measurements state". Returns whether "Restore default charts" was clicked.
fn page_state(ui: &mut egui::Ui, app: &App) -> bool {
    let h = &app.history;
    let (text, restore) = match &app.model.connection {
        Connection::Disconnected { .. } | Connection::Connecting => (
            crate::ui::app::not_connected_text(&app.model.connection, "Measurements")
                .unwrap_or_default(),
            false,
        ),
        Connection::Connected { .. } if app.model.series.is_empty() => (
            "No series recorded yet: the service writes its first samples within a few seconds of starting"
                .to_owned(),
            false,
        ),
        Connection::Connected { .. } if h.charts.is_empty() => (no_chart_text(), true),
        Connection::Connected { .. } => match h.round {
            Some(r) if h.is_pending() => (
                // Item 447: the end with its date when the range covers more than one local day.
                format!(
                    "Loading {} to {}",
                    app.profile.date_time(r.from),
                    chart::cursor_label(&app.profile, r.to, (r.from, r.to))
                ),
                false,
            ),
            _ => ("No data for these charts".to_owned(), false),
        },
    };
    widgets::named_value(ui, "Measurements state", &text, false);
    restore && ui.button("Restore default charts").clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::AppConfig;
    use crate::ui::format::FormatProfile;
    use crate::ui::source::session::InlineFeed;
    use crate::ui::source::trace::TraceSource;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use perfy_model::time::ManualClock;
    use perfy_replay::trace::Trace;
    use std::sync::Arc;

    /// BC-305: the table stands beside its chart only while the chart keeps at least 760 points after the gap.
    #[test]
    fn the_table_stands_beside_its_chart_only_with_room_for_both() {
        assert!(!table_beside(1500.0, 8.0, TABLE_WIDTH));
        assert!(table_beside(1520.0, 8.0, TABLE_WIDTH));
        assert!(!table_beside(1520.0, 8.0, 760.0));
    }

    const TRACE: &[u8] =
        include_bytes!("../../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");

    /// The committed trace with the vendor-source fixture: about 120 series.
    fn fixture() -> Trace {
        let trace = Trace::read(TRACE).expect("the trace reads");
        crate::ui::fixture::overlay(trace).expect("the fixture overlays the trace")
    }

    /// An app over `trace`, connected, with the clock at its last tick.
    fn app(trace: Trace) -> App {
        app_and_clock(trace).0
    }

    /// An app over `trace`, connected, and its clock, at the trace's last tick.
    fn app_and_clock(trace: Trace) -> (App, Arc<ManualClock>) {
        let end = trace.frames.last().expect("frames").tick;
        let clock = Arc::new(ManualClock::new(end));
        let mut app = App::new(AppConfig {
            feed: Box::new(InlineFeed::new(TraceSource::new(trace))),
            clock: Arc::clone(&clock) as Arc<dyn perfy_model::time::Clock>,
            zone: crate::ui::tz::TimeZone::by_windows_name("W. Europe Standard Time"),
            prefs_store: None,
            prefs: crate::ui::prefs::Prefs::default(),
            local: Box::new(crate::ui::local::FixedLocal::default()),
            endpoint: None,
            reconnector: None,
        });
        app.poll();
        assert!(app.model.is_connected());
        (app, clock)
    }

    /// Sets `clock` to `t`.
    fn set_clock(clock: &ManualClock, t: Timestamp) {
        use perfy_model::time::Clock;
        clock.advance_micros(t.micros_since(clock.now_utc()));
    }

    /// The number of queries one call of `query::request` sends.
    fn queries(app: &mut App) -> u64 {
        let before = app.request_id();
        query::request(app, 1088);
        app.request_id() - before - 1
    }

    /// The number of charts of series, each queried once per round (item 298: the Overview starts with the lanes
    /// item, which asks the Timeline instead).
    fn series_charts(state: &HistoryState) -> u64 {
        state.charts.iter().filter(|c| c.of_series()).count() as u64
    }

    /// The series of the first chart of series.
    fn first_chart(state: &HistoryState) -> Vec<SeriesId> {
        state
            .charts
            .iter()
            .find(|c| c.of_series())
            .map(|c| c.series.clone())
            .expect("a chart of series")
    }

    /// UIR-27 (UIR-D20): the 15-minute preset follows live data and queries again every 15 s on the clock (span /
    /// 60), one query per chart, with a range moved to the clock; the 1-hour preset every 60 s. These periodic
    /// queries do not mark the range line as updating.
    #[test]
    fn follow_live_queries_again_every_sixtieth_of_the_span() {
        let (mut app, clock) = app_and_clock(fixture());
        app.history.set_defaults(&app.model);
        let charts = series_charts(&app.history);
        assert_eq!(queries(&mut app), charts);
        app.poll();
        assert!(app.history.follows());
        let first = app.history.round.expect("a round");
        let at = |s: i64| {
            first
                .to
                .checked_add_micros(s * 1_000_000)
                .expect("in range")
        };
        set_clock(&clock, at(14));
        assert_eq!(queries(&mut app), 0, "before 15 s");
        set_clock(&clock, at(15));
        assert_eq!(queries(&mut app), charts, "at 15 s");
        assert!(!app.history.is_updating());
        let round = app.history.round.expect("a round");
        // Item 238: the span ends on the column grid at or just after the clock.
        assert_eq!(
            (round.from, round.to),
            query::on_grid(at(15), first.to.micros_since(first.from), round.px)
        );
        app.poll();
        assert_eq!(app.history.data, Some(Ok(())));
        // The 1-hour preset: 60 s.
        app.history
            .set_range(PageRange::Preset(RangePreset::Hour1), true);
        app.history.dirty = true;
        assert_eq!(queries(&mut app), charts);
        app.poll();
        set_clock(&clock, at(15 + 59));
        assert_eq!(queries(&mut app), 0, "before 60 s");
        set_clock(&clock, at(15 + 60));
        assert_eq!(queries(&mut app), charts, "at 60 s");
    }

    /// UIR-D20: after a selection the range no longer follows: no query however late the clock; turned on again, the
    /// span keeps its length and ends at the clock.
    #[test]
    fn a_selection_stops_following_until_follow_live_is_turned_on() {
        let (mut app, clock) = app_and_clock(fixture());
        app.history.set_defaults(&app.model);
        queries(&mut app);
        app.poll();
        let end = app.history.round.expect("a round").to;
        let at = |s: i64| end.checked_add_micros(s * 1_000_000).expect("in range");
        app.history.apply_view(
            ViewChange::Select {
                from: at(-300),
                to: at(-60),
            },
            1.0,
        );
        assert!(!app.history.follows());
        queries(&mut app);
        app.poll();
        set_clock(&clock, at(600));
        assert_eq!(queries(&mut app), 0);
        let now = app.range_end();
        app.history.set_follow(true, now);
        assert!(queries(&mut app) > 0);
        let round = app.history.round.expect("a round");
        assert_eq!(
            (round.from, round.to),
            query::on_grid(at(600), 240_000_000, round.px)
        );
    }

    /// E5 of the review of item 297: a further query of the same range (a change of the charts, `views`) keeps the
    /// range shown: the overview's brush, "Custom" and the steps start from the range "All" was narrowed to, not from
    /// the year it first looks over, also on Bottlenecks, where Measurements' query is not sent. Before, the range
    /// shown was the preset ending now until the query was sent.
    #[test]
    fn a_query_of_the_same_range_keeps_the_range_shown() {
        let mut app = app(fixture());
        app.history.set_defaults(&app.model);
        app.history
            .set_range(PageRange::Preset(RangePreset::All), true);
        app.history.dirty = true;
        for _ in 0..8 {
            queries(&mut app);
            app.poll();
        }
        let round = app.history.round.expect("a round");
        assert!(!round.fitting && !app.history.dirty, "narrowed: {round:?}");
        let now = app.range_end();
        assert_eq!(app.history.current(now), (round.from, round.to));
        // A change of the charts asks the same range again at the next frame.
        app.history.dirty = true;
        assert_eq!(app.history.current(now), (round.from, round.to));
        let half = round.to.micros_since(round.from) / 2;
        app.history.step(range::Step::Earlier, now);
        assert_eq!(
            app.history.page_range(),
            PageRange::Span {
                from: Timestamp::from_micros(round.from.micros() - half),
                to: Timestamp::from_micros(round.to.micros() - half)
            }
        );
    }

    /// SD10, BC-2968 (E3 of the review of item 297): the page's cursor takes the time any item reports under the
    /// pointer, except while a cursor placed from Bottlenecks holds (the pointer has neither moved nor pressed in the
    /// frame); a frame that reports no time leaves the placed cursor.
    #[test]
    fn no_item_moves_a_placed_cursor_under_a_resting_pointer() {
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let mut h = HistoryState::default();
        h.select_second(t(10));
        let mut resting = Pointer::start(&h, false);
        assert!(resting.placed);
        resting.hover(Some(t(50)));
        assert_eq!((resting.cursor, resting.hovered), (Some(t(10)), false));
        let mut moved = Pointer::start(&h, true);
        moved.hover(None);
        assert_eq!((moved.cursor, moved.hovered), (Some(t(10)), false));
        moved.hover(Some(t(50)));
        assert_eq!((moved.cursor, moved.hovered), (Some(t(50)), true));
        // Without a placed cursor, a resting pointer is the cursor (UIR-14).
        let mut plain = Pointer::start(&HistoryState::default(), false);
        plain.hover(Some(t(20)));
        assert_eq!((plain.cursor, plain.hovered), (Some(t(20)), true));
        // The lanes item of item 298 goes through the same rule: no hover of it at rest under a placed cursor; moved,
        // its hover is the cursor, not a chart's (the readout's held second stays, SD6).
        let mut lanes = Pointer::start(&h, false);
        lanes.lanes(Some(t(50)));
        assert_eq!((lanes.cursor, lanes.on_lanes), (Some(t(10)), false));
        let mut lanes = Pointer::start(&h, true);
        lanes.lanes(Some(t(50)));
        assert_eq!(
            (lanes.cursor, lanes.on_lanes, lanes.hovered),
            (Some(t(50)), true, false)
        );
    }

    /// The first `n` series of the app's catalogue.
    fn first_series(app: &App, n: usize) -> Vec<SeriesId> {
        let ids: Vec<SeriesId> = app.model.series.keys().copied().take(n).collect();
        assert_eq!(ids.len(), n, "the fixture has {n} series");
        ids
    }

    /// UIR-04 (UIF-18, BC-135): 8 charts totalling 90 series (78 distinct; the fixture has 78) get every series,
    /// one query per chart. The former single query kept the 64 lowest ids.
    #[test]
    fn eight_charts_of_90_series_get_every_series_in_one_query_each() {
        let mut app = app(fixture());
        let ids = first_series(&app, 78);
        let mut charts: Vec<Vec<SeriesId>> = ids.chunks(10).map(<[_]>::to_vec).collect();
        charts[7].extend_from_slice(&ids[..12]);
        assert_eq!(charts.len(), 8);
        assert_eq!(charts.iter().map(Vec::len).sum::<usize>(), 90);
        app.history.charts = charts.into_iter().map(Chart::of).collect();
        app.history.defaults_set = true;
        let before = app.request_id();
        query::request(&mut app, 1088);
        assert_eq!(app.request_id() - before, 9, "8 queries");
        app.poll();
        assert_eq!(app.history.data, Some(Ok(())));
        for chart in &app.history.charts {
            let Some(Ok(data)) = app.history.answer(&chart.series) else {
                panic!("chart {chart:?} has no answer");
            };
            assert_eq!(data.px, 1088);
            for id in &chart.series {
                assert!(data.envelopes.contains_key(id), "{id:?}");
            }
        }
    }

    /// UIR-04: a chart of 70 series draws 64 of them and says so.
    #[test]
    fn a_chart_of_70_series_says_64_are_shown() {
        let mut app = app(fixture());
        app.history.charts = vec![Chart::of(first_series(&app, 70))];
        app.history.defaults_set = true;
        app.page = crate::ui::app::Page::History;
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280.0, 900.0))
            .with_pixels_per_point(1.0)
            .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
        h.run();
        let note = h.get_by_label_contains(": series");
        assert_eq!(note.value().as_deref(), Some("64 of 70 series shown"));
        let chart = h.state().history.charts[0].series.clone();
        let Some(Ok(data)) = h.state().history.answer(&chart) else {
            panic!("no answer");
        };
        assert_eq!(data.envelopes.len(), 64);
    }

    /// A chart answer of `cpu.busy` over 100 s in 100 columns: column 10 one sample of 61 %, column 20 several
    /// samples (52 to 74 %, line 61 %), a sleep gap from 40 to 60 s.
    fn busy_answer(app: &App) -> (SeriesInfo, HistoryData) {
        use perfy_wire::ui::{Column, Gap, GapReason};
        let info = app
            .model
            .series_of("cpu.busy")
            .next()
            .expect("cpu.busy")
            .clone();
        let t0 = Timestamp::from_micros(1_790_000_000_000_000);
        let at = |s: i64| t0.checked_add_micros(s * 1_000_000).expect("in range");
        let col = |index: u16, min: f32, max: f32, last: f32| Column {
            index,
            first: last,
            min,
            max,
            last,
        };
        let env = SeriesEnvelope {
            id: info.id,
            columns: vec![col(10, 0.61, 0.61, 0.61), col(20, 0.52, 0.74, 0.61)],
            gaps: vec![Gap {
                from: at(40),
                to: at(60),
                reason: GapReason::Suspend,
            }],
        };
        let data = HistoryData {
            request: 1,
            from: t0,
            to: at(100),
            px: 100,
            tier: Tier::Raw,
            envelopes: [(info.id, env)].into_iter().collect(),
            not_read: Default::default(),
        };
        (info, data)
    }

    /// UIR-14: the value at the cursor is the column under it; inside a gap, its cause and span.
    #[test]
    fn the_value_at_the_cursor_reads_the_column_or_the_gap() {
        let app = app(fixture());
        let (info, data) = busy_answer(&app);
        let env = &data.envelopes[&info.id];
        let p = FormatProfile::day_first();
        let at = |s: f64| {
            let x = data
                .from
                .checked_add_micros((s * 1e6) as i64)
                .expect("in range");
            at_cursor(&info, env, &data, x, &p)
        };
        assert_eq!(at(10.5), "61,0\u{a0}%");
        assert_eq!(at(20.2), "61,0\u{a0}% (52,0\u{2013}74,0)");
        let (g0, g1) = (
            p.time(data.from.checked_add_micros(40_000_000).expect("in range")),
            p.time(data.from.checked_add_micros(60_000_000).expect("in range")),
        );
        assert_eq!(
            at(50.0),
            format!("no data (sleep {g0}\u{2013}{g1}, 20\u{a0}s)")
        );
        assert_eq!(at(70.0), "no data");
        assert_eq!(at(-1.0), "\u{2013}");
        assert_eq!(at(100.0), "\u{2013}");
    }

    /// Item 585 (BC-3546): inside a span whose stored data the service did not read, the value at the cursor says
    /// "not read" with the span, unless a gap of a known cause holds the time (the sleep keeps its words); outside it,
    /// the gap's words stay.
    #[test]
    fn the_value_at_the_cursor_reads_not_read_inside_a_not_read_span() {
        let app = app(fixture());
        let (info, mut data) = busy_answer(&app);
        let s = |x: i64| data.from.micros() + x * 1_000_000;
        data.not_read = NotRead::one(
            info.id,
            (vec![(s(30), s(55)), (s(65), s(80))], 0),
            (data.from, data.to),
        );
        let env = data.envelopes[&info.id].clone();
        let p = FormatProfile::day_first();
        let at = |x: i64| {
            let t = Timestamp::from_micros(data.from.micros() + x * 1_000_000);
            at_cursor(&info, &env, &data, t, &p)
        };
        let time = |x: i64| p.time(Timestamp::from_micros(data.from.micros() + x * 1_000_000));
        assert_eq!(
            at(70),
            format!(
                "not read (the stored data do not decode, {}\u{2013}{}, 15\u{a0}s)",
                time(65),
                time(80)
            )
        );
        assert_eq!(
            at(50),
            format!(
                "no data (sleep {}\u{2013}{}, 20\u{a0}s)",
                time(40),
                time(60)
            )
        );
        assert_eq!(at(85), "no data");
    }

    /// Item 585 (BC-3546): a chart's gap line counts the no data inside its not-read spans as "not read", apart from
    /// the no data outside them and from the gaps of known causes, and names the spans the service left out.
    #[test]
    fn the_gap_line_counts_not_read_apart_from_no_data() {
        let p = FormatProfile::day_first();
        let t = |x: i64| Timestamp::from_micros(x * 1_000_000);
        let gaps = [
            (
                t(10).micros(),
                t(20).micros(),
                perfy_wire::ui::GapReason::Unknown,
            ),
            (
                t(30).micros(),
                t(90).micros(),
                perfy_wire::ui::GapReason::Unknown,
            ),
            (
                t(90).micros(),
                t(95).micros(),
                perfy_wire::ui::GapReason::Suspend,
            ),
        ];
        let unread = [(t(30).micros(), t(95).micros())];
        assert_eq!(
            legend::chart_gap_text(&gaps, (&unread, 0), (t(0), t(100)), &p).as_deref(),
            Some(
                "Gaps in range: 1 no data (10\u{a0}s), 1 sleep (5\u{a0}s), 1 not read (1\u{a0}min\u{a0}00\u{a0}s)"
            )
        );
        assert_eq!(
            legend::chart_gap_text(&gaps, (&[], 0), (t(0), t(100)), &p),
            legend::gap_summary(&gaps, t(0), t(100), &p)
        );
        let text =
            legend::chart_gap_text(&gaps, (&unread, 3), (t(0), t(100)), &p).unwrap_or_default();
        assert!(
            text.ends_with(". 3 older spans not read are counted as no data: choose a shorter range to see them"),
            "{text}"
        );
        assert_eq!(
            legend::chart_gap_text(&[], (&unread, 0), (t(0), t(100)), &p),
            None
        );
    }

    /// LE-12: a query asks one column per physical pixel, so a 1 s series leaves columns without a sample between two
    /// that have one (a quarter at 1600 px, 60 % at 2 400 px), and "At cursor" read "no data" there. The
    /// value at the cursor is the nearest column with a sample within one sample period; "no data" only inside a gap
    /// or farther from any sample.
    #[test]
    fn the_value_at_the_cursor_takes_the_nearest_sample_within_its_period() {
        use perfy_wire::ui::Column;
        let app = app(fixture());
        let (info, mut data) = busy_answer(&app);
        let col = |index: u16| {
            let v = f32::from(index) / 1000.0;
            Column {
                index,
                first: v,
                min: v,
                max: v,
                last: v,
            }
        };
        // 300 columns over 100 s, one sample per second (every third column), none in columns 120 to 179.
        data.px = 300;
        let env = SeriesEnvelope {
            id: info.id,
            columns: (0..300u16)
                .step_by(3)
                .filter(|i| !(120..180).contains(i))
                .map(col)
                .collect(),
            gaps: Vec::new(),
        };
        let p = FormatProfile::day_first();
        let x = |column: u16| {
            data.from
                .checked_add_micros(i64::from(column) * 1_000_000 / 3 + 1)
                .expect("in range")
        };
        let at = |column: u16| at_cursor(&info, &env, &data, x(column), &p);
        assert_eq!(at(3), "0,3\u{a0}%");
        assert_eq!(at(4), at(3), "the nearer sample is the one before");
        assert_eq!(at(5), at(6), "the nearer sample is the one after");
        assert_eq!(
            at(118),
            at(117),
            "one column after the last sample before the hole"
        );
        assert_eq!(at(150), "no data", "30 columns from any sample");
        // The chart's cursor values read through the same lookup.
        let line = chart::column_at(&env, &data, x(5), None);
        assert_eq!(line.map(|c| c.index), Some(6));
        assert!(chart::column_at(&env, &data, x(150), None).is_none());
    }

    /// N4-UI-05 (BC-2670): over 15 minutes at 2 400 columns, a series of a slow source without a missing sample
    /// (NVMe every 30 s, drive fill every 60 s, SATA SMART every 10 min) has a value at every cursor column; with the
    /// reach capped at 64 columns, 15, 529 and 2 206 of the 2 400 columns read "no data" (review probe P8).
    #[test]
    fn a_slow_series_without_a_gap_has_a_value_at_every_column() {
        use perfy_wire::ui::Column;
        let span_us = 900_000_000i64;
        let data = HistoryData {
            request: 1,
            from: Timestamp::from_micros(0),
            to: Timestamp::from_micros(span_us),
            px: 2400,
            tier: Tier::Raw,
            envelopes: std::collections::BTreeMap::new(),
            not_read: Default::default(),
        };
        let mut empty = Vec::new();
        for source in ["nvme", "volume", "ata"] {
            let period = perfy_model::metrics::slow_period_us(source).expect("a slow source");
            let columns: Vec<Column> = (0..span_us)
                .step_by(usize::try_from(period).expect("a period"))
                .map(|us| Column {
                    index: u16::try_from(us * 2400 / span_us).expect("a column"),
                    first: 1.0,
                    min: 1.0,
                    max: 1.0,
                    last: 1.0,
                })
                .collect();
            let env = SeriesEnvelope {
                id: SeriesId(1),
                columns,
                gaps: Vec::new(),
            };
            let without = (0..2400i64)
                .filter(|c| {
                    let t = Timestamp::from_micros(c * span_us / 2400 + 1);
                    chart::column_at(&env, &data, t, Some(period)).is_none()
                })
                .count();
            empty.push((source, without));
        }
        assert_eq!(empty, [("nvme", 0), ("volume", 0), ("ata", 0)]);
    }

    /// UIR-14: minimum, maximum and the mean of the line values, marked approximate on aggregated raw columns.
    #[test]
    fn a_legend_row_has_min_mean_and_max_over_the_range() {
        let app = app(fixture());
        let (info, mut data) = busy_answer(&app);
        let p = FormatProfile::day_first();
        let v = row_values(&info, data.envelopes.get(&info.id), &data, None, &p);
        assert_eq!(
            v,
            RowValues {
                at_cursor: "\u{2013}".to_owned(),
                min: "52,0\u{a0}%".to_owned(),
                mean: "\u{2248} 61,0\u{a0}%".to_owned(),
                max: "74,0\u{a0}%".to_owned(),
            }
        );
        // Item 468: on a rollup tier a column of one bucket (first = last) gives an exact mean of the buckets, a
        // column of several (first != last) only its last bucket's: marked approximate.
        data.tier = Tier::Minute;
        let one_bucket = |data: &mut HistoryData| {
            if let Some(env) = data.envelopes.get_mut(&info.id) {
                for c in &mut env.columns {
                    c.first = c.last;
                }
            }
        };
        one_bucket(&mut data);
        let v = row_values(&info, data.envelopes.get(&info.id), &data, None, &p);
        assert_eq!(v.mean, "61,0\u{a0}%");
        if let Some(c) = data
            .envelopes
            .get_mut(&info.id)
            .and_then(|e| e.columns.first_mut())
        {
            c.first = c.last + 1.0;
        }
        let v = row_values(&info, data.envelopes.get(&info.id), &data, None, &p);
        assert_eq!(v.mean, "\u{2248} 61,0\u{a0}%");
        let none = row_values(&info, None, &data, Some(data.from), &p);
        assert_eq!(none.at_cursor, "no data");
        assert_eq!(none.min, "\u{2013}");
    }

    /// A harness on the History page of `app`.
    fn history_harness(mut app: App) -> Harness<'static, App> {
        app.page = crate::ui::app::Page::History;
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280.0, 900.0))
            .with_pixels_per_point(1.0)
            .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
        h.run();
        h
    }

    fn range_line(h: &Harness<'static, App>) -> String {
        h.get_by_label("Measurements range")
            .value()
            .expect("a range")
    }

    /// The trace's last tick minus `s` seconds.
    fn before_end(h: &Harness<'static, App>, s: i64) -> Timestamp {
        let end = h.state().model.latest_tick.expect("frames");
        end.checked_add_micros(-s * 1_000_000).expect("in range")
    }

    /// UIR-15: a selection on a chart becomes the page range at once, and is queried.
    #[test]
    fn a_selection_sets_the_range_line_and_the_query() {
        let mut h = history_harness(app(fixture()));
        let (from, to) = (before_end(&h, 300), before_end(&h, 60));
        h.state_mut()
            .history
            .apply_view(ViewChange::Select { from, to }, 1.0);
        h.run();
        h.run();
        let p = h.state().profile.clone();
        assert_eq!(
            range_line(&h),
            format!(
                "{} to {} (4\u{a0}min\u{a0}00\u{a0}s), UTC+02:00, raw samples",
                p.date_time(from),
                p.time(to)
            )
        );
        let chart = first_chart(&h.state().history);
        let Some(Ok(data)) = h.state().history.answer(&chart) else {
            panic!("no answer");
        };
        assert_eq!((data.from, data.to), (from, to));
    }

    /// UIR-15: "Back" (double-click) restores the previous ranges in turn, down to the preset.
    #[test]
    fn back_restores_the_previous_ranges_in_turn() {
        let mut h = history_harness(app(fixture()));
        let preset = range_line(&h);
        let a = (before_end(&h, 600), before_end(&h, 300));
        let b = (before_end(&h, 200), before_end(&h, 100));
        for (from, to) in [a, b] {
            h.state_mut()
                .history
                .apply_view(ViewChange::Select { from, to }, 1.0);
            h.run();
            h.run();
        }
        let p = h.state().profile.clone();
        h.state_mut().history.apply_view(ViewChange::Back, 2.0);
        h.run();
        h.run();
        assert!(
            range_line(&h).starts_with(&format!("{} to {} ", p.date_time(a.0), p.time(a.1))),
            "{}",
            range_line(&h)
        );
        h.state_mut().history.apply_view(ViewChange::Back, 3.0);
        h.run();
        h.run();
        assert_eq!(range_line(&h), preset);
        assert_eq!(
            h.state().history.page_range(),
            PageRange::Preset(RangePreset::Min15)
        );
        // Nothing further back: the range stays.
        h.state_mut().history.apply_view(ViewChange::Back, 4.0);
        h.run();
        assert_eq!(range_line(&h), preset);
    }

    /// UIR-15: a burst of wheel steps queries once, 250 ms after the last step, and is one step back.
    #[test]
    fn wheel_steps_query_once_after_they_settle() {
        let mut app = app(fixture());
        app.history.set_defaults(&app.model);
        let charts = series_charts(&app.history);
        query::request(&mut app, 1088);
        app.poll();
        let end = app.model.latest_tick.expect("frames");
        let at = |s: i64| end.checked_add_micros(-s * 1_000_000).expect("in range");
        for (i, s) in [600, 500, 400].into_iter().enumerate() {
            app.history.apply_view(
                ViewChange::Wheel {
                    from: at(s),
                    to: at(s - 300),
                },
                10.0 + 0.1 * i as f64,
            );
            assert!(app.history.settle(10.0 + 0.1 * i as f64).is_some());
            let before = app.request_id();
            query::request(&mut app, 1088);
            assert_eq!(
                app.request_id(),
                before + 1,
                "no query while the wheel turns"
            );
            assert!(app.history.is_updating());
        }
        assert!(app.history.settle(10.44).is_some());
        assert_eq!(app.history.settle(10.45), None);
        let before = app.request_id();
        query::request(&mut app, 1088);
        assert_eq!(app.request_id() - before, charts + 1, "one query per chart");
        app.poll();
        let Some(Ok(data)) = app.history.answer(&first_chart(&app.history)) else {
            panic!("no answer");
        };
        assert_eq!((data.from, data.to), (at(400), at(100)));
        assert_eq!(app.history.back, [PageRange::Preset(RangePreset::Min15)]);
    }

    /// UIR-15: at most 20 previous ranges are kept.
    #[test]
    fn back_keeps_the_last_20_ranges() {
        let mut state = HistoryState::default();
        for s in 1..=30 {
            state.apply_view(
                ViewChange::Select {
                    from: Timestamp::from_micros(s),
                    to: Timestamp::from_micros(s + 10),
                },
                0.0,
            );
        }
        assert_eq!(state.back.len(), BACK_DEPTH);
        assert_eq!(
            state.back.last(),
            Some(&PageRange::Span {
                from: Timestamp::from_micros(29),
                to: Timestamp::from_micros(39),
            })
        );
    }

    /// The value bounds of chart `index`'s plot, from egui_plot's memory.
    fn y_range(h: &Harness<'static, App>, index: usize) -> (f64, f64) {
        let t = egui_plot::PlotMemory::load(&h.ctx, plot_id(index))
            .expect("plot memory")
            .transform();
        (t.bounds().min()[1], t.bounds().max()[1])
    }

    /// BC-2955: a chart whose place held a chart with fixed value bounds (a temperature chart, on multiples of
    /// 5 °C) and that takes other series (a view chosen, a series removed) fits its own values, as on a page opened
    /// on it. Before, egui_plot kept the former bounds in the plot's memory, keyed by the chart's place, and the
    /// lines of a frame-time chart that took the place of the CPU temperatures were drawn off the plot.
    #[test]
    fn a_chart_that_takes_other_series_fits_their_values() {
        let id = |app: &App, metric: &str| {
            app.model
                .series_of(metric)
                .next()
                .unwrap_or_else(|| panic!("{metric}"))
                .id
        };
        let mut before = app(fixture());
        let (tctl, ppt) = (id(&before, "cpu.tctl"), id(&before, "cpu.ppt"));
        before.history.charts = vec![Chart::titled("Chart", vec![tctl])];
        before.history.defaults_set = true;
        let mut h = history_harness(before);
        let temperatures = y_range(&h, 0);
        h.state_mut().history.charts = vec![Chart::titled("Chart", vec![ppt])];
        h.state_mut().history.dirty = true;
        h.run();
        h.run();
        let mut fresh = app(fixture());
        fresh.history.charts = vec![Chart::titled("Chart", vec![ppt])];
        fresh.history.defaults_set = true;
        let opened = y_range(&history_harness(fresh), 0);
        assert_ne!(temperatures, opened, "the test needs other bounds");
        assert_eq!(y_range(&h, 0), opened);
    }

    /// Six drives, each with its read and write rates, over 100 s: drives 4 and 5 busy, the others idle.
    fn six_drives() -> Trace {
        use perfy_model::identity::EntityKey;
        use perfy_model::metrics::desc;
        use perfy_replay::scenario::{ScenarioBuilder, Signal};
        let group = perfy_model::frame::GroupId(7);
        let start = Timestamp::from_micros(1_700_000_000_000_000);
        let mut b = ScenarioBuilder::new(
            "six_drives",
            "four idle drives and two busy ones",
            start,
            100,
        )
        .expect("scenario");
        b.group(group, 1_000_000).expect("group");
        for n in 0..6 {
            let entity = EntityKey::disk(&format!("Drive {n}"), &format!("S{n}")).expect("key");
            for metric in ["disk.read.bytes", "disk.write.bytes"] {
                let signal = if n >= 4 {
                    Signal::square(1e6, 2e8, 3.0, 2.0, 0.0)
                } else {
                    Signal::constant(0.0)
                };
                b.series(
                    group,
                    desc(metric, entity.clone(), "pdh").expect("catalogued"),
                    signal,
                )
                .expect("series");
            }
        }
        b.build().expect("trace")
    }

    /// The series of `drives` in `app`, in chart order (by drive, reads before writes).
    fn drives_of(app: &App, drives: std::ops::Range<u32>) -> Vec<SeriesId> {
        let names: Vec<String> = drives.map(|n| format!("Drive {n}")).collect();
        let mut ids: Vec<(String, SeriesId)> = app
            .model
            .series
            .values()
            .filter(|s| names.contains(&s.entity_label))
            .map(|s| (format!("{} {}", s.entity_label, s.metric()), s.id))
            .collect();
        ids.sort();
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// The legend rows of the page (its "Show ..." checkboxes), in order, with their rectangles.
    fn legend_rows(h: &Harness<'static, App>) -> Vec<(String, egui::Rect)> {
        use egui_kittest::kittest::NodeT;
        h.query_all_by_role(egui::accesskit::Role::CheckBox)
            .filter_map(|n| Some((n.accesskit_node().label()?, n.rect())))
            .filter(|(l, _)| l.starts_with("Show "))
            .collect()
    }

    /// The top of the viewport of the legend table whose first row is at `first`: its vertical scroll bar's.
    fn legend_top(h: &Harness<'static, App>, first: egui::Rect) -> f32 {
        h.query_all_by_role(egui::accesskit::Role::ScrollBar)
            .map(|n| n.rect())
            .find(|r| {
                r.height() > r.width() && r.bottom() > first.bottom() && r.left() > first.left()
            })
            .expect("the table scrolls")
            .top()
    }

    /// BC-2955: a legend table that takes other series opens at its first row, the active drive first (PA-09), as on
    /// a page opened on them. Before, the table's scroll position was kept under the chart's place: a table scrolled
    /// to its last rows kept the active drive of its new series out of view.
    #[test]
    fn a_legend_table_that_takes_other_series_opens_at_its_first_row() {
        let mut app = app(six_drives());
        let (before, after) = (drives_of(&app, 0..5), drives_of(&app, 1..6));
        app.history.charts = vec![Chart::titled("Disks", before)];
        app.history.defaults_set = true;
        let mut h = history_harness(app);
        let rows = legend_rows(&h);
        assert_eq!(rows.len(), 10, "{rows:?}");
        let last = rows.last().map(|r| r.0.clone()).expect("rows");
        h.get_by_label(&last).scroll_to_me();
        h.run();
        let first = legend_rows(&h)[0].1;
        assert!(
            first.top() < legend_top(&h, first) - 0.5,
            "scrolled: {first:?}"
        );
        // The chart takes ten other series: drives 1 to 5 instead of 0 to 4.
        h.state_mut().history.charts[0].series = after;
        h.state_mut().history.dirty = true;
        h.run();
        h.run();
        let rows = legend_rows(&h);
        assert_eq!(rows.len(), 10, "{rows:?}");
        assert_eq!(rows[0].0, "Show Drive 4: Read", "{rows:?}");
        let first = rows[0].1;
        let top = legend_top(&h, first);
        assert!(
            first.top() >= top - 0.5,
            "the first row {first:?} is above {top}"
        );
    }

    /// UIR-30 (UIR-D14): adding a °C series to a W chart gives it a right axis with the °C series dashed; a third
    /// unit is refused with a message, and the chart keeps its series.
    #[test]
    fn a_second_unit_takes_the_right_axis_and_a_third_is_refused() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let mut app = app(fixture());
            let id = |app: &App, metric: &str| {
                app.model
                    .series_of(metric)
                    .next()
                    .unwrap_or_else(|| panic!("{metric}"))
                    .id
            };
            let (ppt, tctl) = (id(&app, "cpu.ppt"), id(&app, "cpu.tctl"));
            let volts = app
                .model
                .series
                .values()
                .find(|s| s.desc.unit == perfy_model::units::Unit::Volt)
                .expect("a voltage")
                .id;
            app.history.charts = vec![Chart::titled("Power", vec![ppt])];
            app.history.defaults_set = true;
            let model = app.model.clone();
            app.history
                .add_series(0, &[tctl], &model)
                .expect("a second unit");
            let before = app.history.charts[0].series.clone();
            let refused = app
                .history
                .add_series(0, &[volts], &model)
                .expect_err("a third unit");
            assert!(
                refused.starts_with(
                    "A chart takes at most two units: Power has W and °C; not added: "
                ),
                "{refused}"
            );
            assert!(refused.ends_with("(V)"), "{refused}");
            assert_eq!(app.history.charts[0].series, before);
            app.page = crate::ui::app::Page::History;
            let mut h = Harness::builder()
                .with_size(egui::vec2(1280.0, 900.0))
                .with_pixels_per_point(1.0)
                .with_theme(theme)
                .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
            h.run();
            assert_eq!(
                h.get_by_label("Measurements Power: right axis")
                    .value()
                    .as_deref(),
                Some("°C (dashed lines)")
            );
            assert_eq!(
                h.get_by_label("Measurements Power: left axis")
                    .value()
                    .as_deref(),
                Some("W (solid lines)")
            );
            // The left axis is W from zero; the right axis's °C marks sit on the same grid lines.
            let t = egui_plot::PlotMemory::load(&h.ctx, plot_id(0))
                .expect("plot memory")
                .transform();
            assert_eq!(t.bounds().min()[1], 0.0);
        }
    }

    /// UIR-29: hovering a legend row emphasises its line: the chart keeps the series for its next frame.
    #[test]
    fn hovering_a_legend_row_emphasises_its_line() {
        let mut h = history_harness(app(fixture()));
        let package = h
            .state()
            .model
            .series_of("cpu.busy")
            .find(|s| s.entity_label == "CPU package 0")
            .expect("package load")
            .id;
        assert_eq!(chart::emphasis(&h.ctx, 0), None);
        h.get_by_label("CPU package 0: Load").hover();
        h.run();
        assert_eq!(chart::emphasis(&h.ctx, 0), Some(package));
    }

    /// UIR-04: the query width is the plot width in pixels (1 280-point window, 1 pixel per point).
    #[test]
    fn the_query_width_follows_the_window() {
        let mut app = app(fixture());
        app.page = crate::ui::app::Page::History;
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280.0, 900.0))
            .with_pixels_per_point(1.0)
            .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
        h.run();
        let chart = first_chart(&h.state().history);
        let Some(Ok(data)) = h.state().history.answer(&chart) else {
            panic!("no answer");
        };
        let px = data.px;
        assert_eq!(px % 64, 0);
        assert!((1024..=1152).contains(&px), "{px}");
        h.set_size(egui::vec2(1400.0, 900.0));
        // One frame sends the query at the new width, the next takes the answer.
        h.run();
        h.run();
        let Some(Ok(wide)) = h.state().history.answer(&chart) else {
            panic!("no answer");
        };
        let wide = wide.px;
        assert_eq!(wide, px + 128, "{wide}");
        // Above 1 500 points the legend tables take 560 points on the right of the charts.
        h.set_size(egui::vec2(1800.0, 900.0));
        h.run();
        h.run();
        let Some(Ok(wider)) = h.state().history.answer(&chart) else {
            panic!("no answer");
        };
        assert!(wider.px < wide, "{}", wider.px);
    }

    /// A trace of 100 s ending with the fixture's: one ACPI thermal zone, and Tctl when `with_cpu`.
    fn zone_trace(with_cpu: bool) -> Trace {
        use perfy_model::identity::EntityKey;
        use perfy_replay::scenario::{ScenarioBuilder, Signal};
        let end = fixture().frames.last().expect("frames").tick;
        let start = perfy_model::time::Timestamp::from_micros(end.micros() - 100_000_000);
        let group = perfy_model::frame::GroupId(7);
        let mut b = ScenarioBuilder::new("zones", "test case", start, 100).expect("scenario");
        b.group(group, 1_000_000).expect("group");
        let zone = EntityKey::chip(r"acpitz:\_TZ.THM0").expect("key");
        let mut series = vec![("board.temp.zone", zone, "pdh-tz", 55.0)];
        if with_cpu {
            series.push(("cpu.tctl", EntityKey::cpu_package(0), "pawnio", 61.0));
        }
        for (metric, entity, source, value) in series {
            let desc = perfy_model::metrics::desc(metric, entity, source).expect("catalogued");
            b.series(group, desc, Signal::constant(value))
                .expect("series");
        }
        b.build().expect("trace")
    }

    /// DEC-202 (item 241): the default charts hold a thermal-zone chart only while no CPU temperature is collected.
    #[test]
    fn the_default_thermal_zone_chart_needs_no_cpu_temperature() {
        for (with_cpu, expected) in [(false, true), (true, false)] {
            let mut app = app(zone_trace(with_cpu));
            app.history.set_defaults(&app.model);
            let titles: Vec<&str> = app
                .history
                .charts
                .iter()
                .filter_map(|c| c.title.as_deref())
                .collect();
            assert_eq!(titles.contains(&"Thermal zones"), expected, "{titles:?}");
        }
    }

    /// UIR-21 (UIR-D11): the default charts take one source per quantity, the one Now shows: Tctl from the Ryzen
    /// Master SDK, not also from PawnIO; GPU temperature from ADLX only. Other series stay.
    #[test]
    fn default_charts_take_one_source_per_quantity() {
        let mut app = app(fixture());
        app.history.set_defaults(&app.model);
        let charted: Vec<(&str, &str)> = app
            .history
            .charts
            .iter()
            .flat_map(|c| &c.series)
            .filter_map(|id| app.model.series.get(id))
            .map(|s| (s.metric(), s.desc.key.source.as_str()))
            .collect();
        assert!(charted.contains(&("cpu.tctl", "rmsdk")), "{charted:?}");
        assert!(!charted.contains(&("cpu.tctl", "pawnio")), "{charted:?}");
        let gpu_temp: Vec<&str> = charted
            .iter()
            .filter(|(m, _)| *m == "gpu.temp")
            .map(|(_, s)| *s)
            .collect();
        assert_eq!(gpu_temp, ["adlx"]);
        assert!(
            charted.iter().any(|(m, _)| *m == "cpu.temp.ccd"),
            "{charted:?}"
        );
        // Each quantity of the preference table is charted from one source on one entity.
        for q in crate::ui::sources::QUANTITIES {
            let ids: Vec<&SeriesInfo> = app
                .history
                .charts
                .iter()
                .flat_map(|c| &c.series)
                .filter_map(|id| app.model.series.get(id))
                .filter(|s| {
                    q.candidates
                        .iter()
                        .any(|(m, src)| s.metric() == *m && s.desc.key.source.as_str() == *src)
                })
                .collect();
            let mut entities: Vec<&str> = ids.iter().map(|s| s.desc.key.entity.as_str()).collect();
            entities.dedup();
            assert_eq!(ids.len(), entities.len(), "{:?}", q.candidates);
        }
    }

    /// Bug class of `model::tests::labels_name_catalogue_metrics`: a default chart of a metric no provider writes
    /// never shows; the metrics of one chart share one unit.
    #[test]
    fn default_charts_are_catalogue_metrics_of_one_unit() {
        for (_, chart) in DEFAULT_CHARTS {
            let units: Vec<_> = chart
                .iter()
                .map(|m| {
                    perfy_model::metrics::rows(m)
                        .next()
                        .unwrap_or_else(|| panic!("{m} is not in the catalogue"))
                        .unit
                })
                .collect();
            assert!(units.windows(2).all(|w| w[0] == w[1]), "{chart:?}");
        }
    }
}
