//! The History views (D10, DEC-134, proposals P1 B): a "View" row above the charts with "Overview" (the default
//! charts) and six views, each named by the question it answers. Choosing a view replaces the charts with the view's;
//! the editing tools stay as they are, and any edit makes the charts "Custom" (no option is chosen) until they match
//! a view again. A view uses stored metrics only, at most two units per chart; a chart of metrics the machine has no
//! series for is left out, as the default charts are.
//!
//! The view is derived from the charts, which the window stores by series key: a stored layout that equals a view's
//! charts shows that view as chosen when the window starts. A layout is compared by the kind and the series of each
//! item, so that the power chart and the lanes item, which have no series, are told apart (BC-2964).
//!
//! Item 298: the Overview starts with the Bottlenecks lanes item ([`LANES`], a chart definition without metrics,
//! which stands for the item); a view may hold it too, so that views stay static (stored metrics or chart kinds).

use super::{Chart, ChartKind, HistoryState, defaults};
use crate::ui::app::App;
use crate::ui::model::{Model, THERMAL_ZONE};
use crate::ui::widgets;
use eframe::egui;
use perfy_model::identity::SeriesId;

/// The items of the chart list as a view is recognised from them: the kind and the series of each, in page order.
pub(super) type Layout = Vec<(ChartKind, Vec<SeriesId>)>;

/// The Bottlenecks lanes item in a view's charts (item 298): the one definition without metrics.
pub const LANES: ChartDef = (super::context::TITLE, &[]);

/// The caption of the option row.
pub const CAPTION: &str = "View";

/// The first option: the default charts.
pub const OVERVIEW: &str = "Overview";

/// A chart of a view: its title and metrics (at most two units).
pub type ChartDef = (&'static str, &'static [&'static str]);

/// A view: the question it answers and its charts.
pub type View = (&'static str, &'static [ChartDef]);

/// The views: the question, then its charts as title and metrics (one chart each; a chart has at most two units).
pub const VIEWS: [View; 6] = [
    (
        "What limited my machine?",
        &[(
            "Saturation scores",
            &[
                "label.score.cpu_all",
                "label.score.cpu_1t",
                "label.score.mem",
                "label.score.commit",
                "label.score.mem_bw",
                "label.score.gpu",
                "label.score.vram",
                "label.score.disk",
                "label.score.net",
            ],
        )],
    ),
    (
        "Is it running hot?",
        &[(
            "Temperatures",
            &[
                "cpu.tctl",
                "cpu.temp.ccd",
                "gpu.temp",
                "gpu.temp.hotspot",
                "gpu.temp.memory",
                "mem.dimm.temp",
                "disk.temp",
            ],
        )],
    ),
    (
        "Is the cooling keeping up?",
        &[
            (
                "Coolant, pump and fans",
                &[
                    "cooler.temp.coolant",
                    "cooler.pump.speed",
                    "cooler.fan.speed",
                    "board.fan.speed",
                ],
            ),
            ("Heat load", &["cpu.power.package", "gpu.power.board"]),
        ],
    ),
    (
        "Is the CPU held back by its limits?",
        &[
            ("Package power", &["cpu.ppt"]),
            ("Current", &["cpu.tdc", "cpu.edc"]),
            ("Clock and load", &["cpu.freq.actual", "cpu.busy"]),
        ],
    ),
    (
        "Is memory running out?",
        &[
            (
                "Memory and commit",
                &[
                    "mem.used",
                    "mem.commit",
                    "mem.commit.limit",
                    "mem.pages_input",
                ],
            ),
            ("Standby and compressed", &["mem.standby", "mem.compressed"]),
        ],
    ),
    (
        "Do my games run smoothly?",
        &[
            (
                "Frame rate and 99th percentile",
                &["frame.fps", "frame.time.p99"],
            ),
            ("Frame build time", &["frame.cpu.busy", "frame.gpu.busy"]),
            ("GPU load and VRAM", &["gpu.util", "gpu.vram.used"]),
        ],
    ),
];

/// The options of the row: [`OVERVIEW`], then the six questions.
pub fn names() -> Vec<&'static str> {
    std::iter::once(OVERVIEW)
        .chain(VIEWS.iter().map(|(question, _)| *question))
        .collect()
}

/// The charts of option `index` (0: the Overview, the lanes item then the default charts) for the series of `model`,
/// one source per quantity and the limits of PPT, TDC, EDC and Tctl, as the default charts are built; a chart without
/// series is left out, the lanes item ([`LANES`]) never. A series the service no longer collects
/// (`Model::not_collected`: a drive removed, a GPU turned off; the catalogue keeps its series) is left out too, as on
/// Now (LE-11, BC-2000); its earlier data stays in the picker.
pub fn charts(model: &Model, index: usize) -> Vec<Chart> {
    let table: Vec<(&str, &[&str])> = match index.checked_sub(1) {
        None => std::iter::once(LANES)
            .chain(defaults::DEFAULT_CHARTS)
            .collect(),
        Some(i) => VIEWS
            .get(i)
            .map_or_else(Vec::new, |(_, charts)| charts.to_vec()),
    };
    table
        .into_iter()
        .filter_map(|(title, metrics)| {
            if metrics.is_empty() {
                return Some(Chart::lanes());
            }
            let ids: Vec<SeriesId> = model
                .series
                .values()
                .filter(|s| metrics.contains(&s.metric()) && !model.not_collected(s))
                // DEC-202: no thermal-zone chart while a CPU temperature is collected.
                .filter(|s| s.metric() != THERMAL_ZONE || !model.has_cpu_temperature())
                .map(|s| s.id)
                .collect();
            // BC-2924: in the first seconds, a series waiting for a current reading while another of the chart has
            // one (a device removed since) is left out; when none has one (old data as a whole), all stay.
            let waiting = |id: &SeriesId| {
                model
                    .series
                    .get(id)
                    .is_some_and(|s| model.awaiting_first_reading(s))
            };
            let ids: Vec<SeriesId> = if ids.iter().any(|id| !waiting(id)) {
                ids.into_iter().filter(|id| !waiting(id)).collect()
            } else {
                ids
            };
            // One source per quantity (UIR-21), and the limits of PPT, TDC, EDC and Tctl (UIR-22).
            let ids = defaults::with_limits(model, &defaults::preferred(model, &ids));
            (!ids.is_empty()).then(|| Chart::titled(title, ids))
        })
        .collect()
}

/// The layout of `charts`: the kind and the series of each, in page order.
pub(super) fn layout_of(charts: &[Chart]) -> Layout {
    charts.iter().map(|c| (c.kind, c.series.clone())).collect()
}

impl HistoryState {
    /// The layout of the charts, in page order.
    fn series_lists(&self) -> Layout {
        layout_of(&self.charts)
    }

    /// Shows option `index` of the row: replaces the charts with its charts.
    pub(super) fn choose_view(&mut self, model: &Model, index: usize) {
        self.charts = charts(model, index);
        self.defaults_set = true;
        self.dirty = true;
        self.chosen_view = Some(index);
        self.view_snapshot = self.series_lists();
        self.view_checked = None;
    }

    /// The chosen option while the charts are still its charts; `None` is "Custom". A layout that was not chosen in
    /// this session (stored, or edited back to a view) is recognised once per distinct list of charts.
    pub(super) fn current_view(&mut self, model: &Model) -> Option<usize> {
        let now = self.series_lists();
        if self.chosen_view.is_some() && self.view_snapshot == now {
            return self.chosen_view;
        }
        if self.view_checked.as_ref() != Some(&now) {
            let recognised = (0..=VIEWS.len()).find_map(|i| {
                let view = charts(model, i);
                let same = !view.is_empty() && layout_of(&view) == now;
                same.then_some((i, view))
            });
            self.chosen_view = recognised.as_ref().map(|(i, _)| *i);
            if let Some((_, view)) = recognised {
                self.view_snapshot = now.clone();
                // The stored layout has no titles; the view's are shown, as when it was chosen.
                for (chart, shown) in self.charts.iter_mut().zip(view) {
                    if chart.title.is_none() {
                        chart.title = shown.title;
                    }
                }
            }
            self.view_checked = Some(now);
        }
        self.chosen_view
            .filter(|_| self.view_snapshot == self.series_lists())
    }
}

/// The View row above the charts: an option row named "View" with [`names`]; no option is chosen while the charts are
/// custom, which a trailing note says; "Add series" (`picker::opener`) ends the row (item 296: it was a line of its
/// own): the options wrap in the room left of it, and it stands after them on their first row. Nothing before the
/// catalogue arrives.
pub(super) fn row(ui: &mut egui::Ui, app: &mut App) {
    if app.model.series.is_empty() {
        return;
    }
    let current = app.history.current_view(&app.model);
    let names = names();
    let mut picked = None;
    let button = ui
        .painter()
        .layout_no_wrap(
            super::picker::ADD_SERIES.to_owned(),
            egui::TextStyle::Button.resolve(ui.style()),
            ui.visuals().text_color(),
        )
        .size()
        .x
        + 2.0 * ui.spacing().button_padding.x;
    ui.horizontal_top(|ui| {
        let room = (ui.available_width() - button - ui.spacing().item_spacing.x).max(0.0);
        ui.allocate_ui_with_layout(
            egui::vec2(room, 0.0),
            egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
            |ui| {
                let out = widgets::option_row::option_row(ui, CAPTION, &names, current);
                picked = out.picked;
                if current.is_none() {
                    widgets::named_value(ui, "Measurements view", "Custom charts", false);
                }
            },
        );
        super::picker::opener(ui, app);
    });
    if let Some(i) = picked.filter(|i| Some(*i) != current) {
        app.history.choose_view(&app.model, i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every metric of every view is a catalogued metric, and a chart has at most two units (ui.md section 3.2:
    /// a third unit is refused).
    #[test]
    fn the_views_use_catalogue_metrics_and_at_most_two_units_per_chart() {
        for (question, charts) in VIEWS {
            assert!(!charts.is_empty() && charts.len() <= 3, "{question}");
            for (title, metrics) in charts {
                let mut units = Vec::new();
                for metric in *metrics {
                    let spec = perfy_model::metrics::rows(metric)
                        .next()
                        .unwrap_or_else(|| panic!("{question}: {metric} is not catalogued"));
                    if !units.contains(&spec.unit) {
                        units.push(spec.unit);
                    }
                }
                assert!(
                    units.len() <= 2,
                    "{question}: {title} has {} units",
                    units.len()
                );
            }
        }
    }

    #[test]
    fn the_row_names_overview_and_the_six_questions() {
        let names = names();
        assert_eq!(names.len(), 7);
        assert_eq!(names[0], OVERVIEW);
        assert!(names[1..].iter().all(|n| n.ends_with('?')));
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 7, "the names differ");
    }
}
