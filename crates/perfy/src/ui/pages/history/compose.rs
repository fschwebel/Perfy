//! The composition of History's charts (UIR-30): each chart's series, title, size and state, and the header that
//! changes them: the title, "+ Series" (the picker with this chart as the target, UIR-31), the size S, M or L (120,
//! 170 or 260 points), "Remove chart n", and a menu with rename,
//! duplicate, show all sources, collapse to the title and cursor row, and move up or down. Every control is named
//! after the chart's number ("Chart 2 size M", "Rename chart 2"), because charts may share a title.
//!
//! Default charts are titled "CPU load", "CPU temperatures", "GPU temperatures", "Frame rate", "Memory", "Disk
//! throughput" and "Network" (`defaults::DEFAULT_CHARTS`); a chart the user adds takes the name of its first
//! quantity ("PPT"), until it is renamed.
//!
//! DEC-214: a chart is of series, or the estimated wall power of the whole PC ([`ChartKind::Power`], `power`), which
//! has no series: its header has the size, the collapse, the moves and "Remove chart n", and no "+ Series", rename,
//! duplicate or sources item. The list also holds the Bottlenecks lanes ([`ChartKind::Lanes`], `context`, item 298),
//! an item that is no chart: the charts are numbered without it ("Remove chart 1" is the first chart under it), and
//! it has a header of its own.

use super::{HistoryState, MAX_CHARTS, chart, defaults};
use crate::ui::model::{Model, SeriesInfo, metric_label};
use eframe::egui::{self, RichText, Role, WidgetInfo};
use perfy_model::identity::SeriesId;

/// The height of a chart's plot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl ChartSize {
    pub const ALL: [ChartSize; 3] = [ChartSize::Small, ChartSize::Medium, ChartSize::Large];

    /// The plot's height in points.
    pub fn height(self) -> f32 {
        match self {
            ChartSize::Small => 120.0,
            ChartSize::Medium => 170.0,
            ChartSize::Large => 260.0,
        }
    }

    /// The size as written on its button.
    pub fn letter(self) -> &'static str {
        match self {
            ChartSize::Small => "S",
            ChartSize::Medium => "M",
            ChartSize::Large => "L",
        }
    }
}

/// What a chart draws (DEC-214).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartKind {
    /// Series of the catalogue ([`Chart::series`]).
    #[default]
    Series,
    /// The estimated wall power of the whole PC (DEC-144, SD2 of DEC-214), derived in the window from the stored CPU
    /// and graphics card power (`power`): no series of its own, at most one per page.
    Power,
    /// The Workload, Limited by and Not recorded lanes of Bottlenecks (UIR-46, item 298), from the Timeline's runs
    /// of the page range (`context`): no series of its own, at most one per page, and no chart number.
    Lanes,
}

/// One chart of the page.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chart {
    /// What it draws: series, or the estimated wall power.
    pub kind: ChartKind,
    /// Its series in legend order: the key of its answer. Empty for the estimated wall power.
    pub series: Vec<SeriesId>,
    /// A default chart's name or the user's; `None` takes the name of the first quantity.
    pub title: Option<String>,
    pub size: ChartSize,
    /// Only the title and the cursor row are shown.
    pub collapsed: bool,
    /// Every source of the chart's quantities is drawn, not only the preferred one (UIR-21).
    pub all_sources: bool,
    /// A CPU chart shows one small chart per core (UIR-30).
    pub per_core: bool,
}

impl Chart {
    /// A chart of `series` with the default title and size.
    pub fn of(series: Vec<SeriesId>) -> Chart {
        Chart {
            series,
            ..Chart::default()
        }
    }

    /// A chart of `series` titled `title`.
    pub fn titled(title: &str, series: Vec<SeriesId>) -> Chart {
        Chart {
            title: Some(title.to_owned()),
            ..Chart::of(series)
        }
    }

    /// The estimated wall power chart (DEC-214), at the default size.
    pub fn power() -> Chart {
        Chart {
            kind: ChartKind::Power,
            ..Chart::default()
        }
    }

    /// Whether it is the estimated wall power chart.
    pub fn is_power(&self) -> bool {
        self.kind == ChartKind::Power
    }

    /// The Bottlenecks lanes item (item 298), collapsed or not.
    pub fn lanes() -> Chart {
        Chart {
            kind: ChartKind::Lanes,
            ..Chart::default()
        }
    }

    /// Whether it is the Bottlenecks lanes item.
    pub fn is_lanes(&self) -> bool {
        self.kind == ChartKind::Lanes
    }

    /// Whether it is a chart of series, which has a series answer (BC-2964: the power chart and the lanes item have
    /// none).
    pub fn of_series(&self) -> bool {
        self.kind == ChartKind::Series
    }

    /// The chart's title: the estimated wall power's or the lanes'; its own; else the title of the default chart
    /// whose metrics hold all of its series apart from limits (a default chart restored from the stored series keys,
    /// UIR-37); else the name of its first quantity without the source ("Tctl", "PPT").
    pub fn title(&self, infos: &[&SeriesInfo]) -> String {
        if self.is_power() {
            return super::power::TITLE.to_owned();
        }
        if self.is_lanes() {
            return super::context::TITLE.to_owned();
        }
        if let Some(t) = &self.title {
            return t.clone();
        }
        let values: Vec<&&SeriesInfo> = infos
            .iter()
            .filter(|i| !defaults::is_limit(i.metric()))
            .collect();
        let default = defaults::DEFAULT_CHARTS.iter().find(|(_, metrics)| {
            !values.is_empty() && values.iter().all(|i| metrics.contains(&i.metric()))
        });
        if let Some((title, _)) = default {
            return (*title).to_owned();
        }
        infos.first().map_or_else(String::new, |first| {
            metric_label(first.metric(), first.desc.key.source.as_str())
        })
    }

    /// The chart's series, in legend order (the shell stores them by series key, UIR-37).
    pub fn iter(&self) -> std::slice::Iter<'_, SeriesId> {
        self.series.iter()
    }
}

/// What a chart's header asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HeaderAction {
    /// Open the series picker with this chart as the target.
    AddSeries,
    /// Show a CPU chart as one small chart per core, or as one chart.
    PerCore(bool),
    Size(ChartSize),
    Remove,
    /// A new title; an empty one restores the default title.
    Rename(String),
    Duplicate,
    /// Draw every source of the chart's quantities, or one per quantity (UIR-21).
    AllSources(bool),
    Collapse(bool),
    MoveUp,
    MoveDown,
}

/// The memory key of chart `index`'s title while it is being renamed.
fn rename_key(index: usize) -> egui::Id {
    egui::Id::unique(("history-rename", index))
}

/// The number the item at `index` of `charts` is named by ("Remove chart 2"): its place among the charts, the lanes
/// item left out (item 298: it is no chart, and named by its own name).
pub(super) fn number(charts: &[Chart], index: usize) -> usize {
    charts.iter().take(index).filter(|c| !c.is_lanes()).count() + 1
}

/// Gives a widget the accessible name `name` instead of its visible text.
fn named(response: &egui::Response, kind: Role, name: &str) {
    response.widget_info(|| WidgetInfo::labeled(kind, true, name));
}

/// Draws the header of chart `index` (0-based) of the `count` items of the list, named by its `number` ([`number`]),
/// titled `title`, with "Per core" when it is a CPU chart (`cpu`); returns what was asked for. The estimated wall
/// power chart (DEC-214) has no "+ Series", rename, duplicate or sources item: it has no series and is one per page.
pub(super) fn header(
    ui: &mut egui::Ui,
    (index, count, number, charts): (usize, usize, usize, usize),
    chart: &Chart,
    title: &str,
    cpu: bool,
) -> Option<HeaderAction> {
    let n = number;
    let mut action = None;
    let key = rename_key(index);
    let series = chart.of_series();
    // A title being renamed belongs to the chart at that place; the power chart taking the place is not renamed.
    let renaming: Option<String> = ui.data(|d| d.get_temp(key)).filter(|_| series);
    ui.horizontal_wrapped(|ui| {
        if let Some(mut text) = renaming {
            let label = ui.label(format!("Title of chart {n}:"));
            let edit = ui.add(crate::ui::widgets::text_field(&mut text).desired_width(240.0));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            edit.labelled_by(label.id);
            let done = ui.button("Done");
            named(&done, Role::Button, &format!("Done renaming chart {n}"));
            if done.clicked() || enter {
                action = Some(HeaderAction::Rename(text.trim().to_owned()));
                ui.data_mut(|d| d.remove::<String>(key));
            } else {
                ui.data_mut(|d| d.insert_temp(key, text));
            }
        } else {
            ui.label(RichText::new(title).strong());
        }
        if series {
            let add = ui.button("+ Series");
            named(&add, Role::Button, &format!("Add series to chart {n}"));
            if add.clicked() {
                action = Some(HeaderAction::AddSeries);
            }
        }
        if cpu {
            let r = ui.selectable_label(chart.per_core, "Per core");
            r.widget_info(|| {
                WidgetInfo::selected(
                    Role::Button,
                    true,
                    chart.per_core,
                    format!("Chart {n} per core"),
                )
            });
            if r.clicked() {
                action = Some(HeaderAction::PerCore(!chart.per_core));
            }
        }
        for size in ChartSize::ALL {
            let selected = chart.size == size;
            let r = ui.selectable_label(selected, size.letter());
            r.widget_info(|| {
                WidgetInfo::selected(
                    Role::Button,
                    true,
                    selected,
                    format!("Chart {n} size {}", size.letter()),
                )
            });
            if r.clicked() && !selected {
                action = Some(HeaderAction::Size(size));
            }
        }
        let menu = ui.menu_button("\u{2026}", |ui| {
            // "Rename" opens the title field with the current title.
            if series && ui.button(format!("Rename chart {n}")).clicked() {
                ui.data_mut(|d| d.insert_temp(key, title.to_owned()));
            }
            let mut item = |ui: &mut egui::Ui, text: String, enabled: bool, a: HeaderAction| {
                if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                    action = Some(a);
                }
            };
            if series {
                item(
                    ui,
                    format!("Duplicate chart {n}"),
                    charts < MAX_CHARTS,
                    HeaderAction::Duplicate,
                );
                let sources = if chart.all_sources {
                    format!("One source per quantity in chart {n}")
                } else {
                    format!("Show all sources in chart {n}")
                };
                item(
                    ui,
                    sources,
                    true,
                    HeaderAction::AllSources(!chart.all_sources),
                );
            }
            let collapse = if chart.collapsed {
                format!("Expand chart {n}")
            } else {
                format!("Collapse chart {n}")
            };
            item(ui, collapse, true, HeaderAction::Collapse(!chart.collapsed));
            item(
                ui,
                format!("Move chart {n} up"),
                index > 0,
                HeaderAction::MoveUp,
            );
            item(
                ui,
                format!("Move chart {n} down"),
                index + 1 < count,
                HeaderAction::MoveDown,
            );
        });
        named(&menu.response, Role::Button, &format!("Chart {n} menu"));
        if ui.button(format!("Remove chart {n}")).clicked() {
            action = Some(HeaderAction::Remove);
        }
    });
    action
}

/// The unit of a series as a refusal names it ("W", "°C", "count", "score").
fn unit_text(info: &SeriesInfo) -> String {
    let symbol = crate::ui::format::display_scale(info.desc.unit, info.metric(), 0.0).symbol;
    if crate::ui::format::is_score(info.metric()) {
        "score".to_owned()
    } else if symbol.is_empty() {
        "count".to_owned()
    } else {
        symbol.to_owned()
    }
}

/// The units of `infos` past the [`chart::MAX_UNITS`] a chart takes (UIR-D14), in chart order: the units it takes, as
/// their first series' unit reads ("W and °C"), and the series of the other units ("<caption> (<unit>)", joined by
/// commas); `None` within the limit.
fn units_past(infos: &[&SeriesInfo]) -> Option<(String, String)> {
    let all = chart::units(infos);
    if all.len() <= chart::MAX_UNITS {
        return None;
    }
    let first_of = |k: chart::UnitKey| infos.iter().find(|i| chart::unit_key(i) == k);
    let taken: Vec<chart::UnitKey> = all.iter().take(chart::MAX_UNITS).copied().collect();
    let kept: Vec<String> = taken
        .iter()
        .filter_map(|k| first_of(*k).map(|i| unit_text(i)))
        .collect();
    let past: Vec<String> = infos
        .iter()
        .filter(|i| !taken.contains(&chart::unit_key(i)))
        .map(|i| format!("{} ({})", i.caption(), unit_text(i)))
        .collect();
    Some((kept.join(" and "), past.join(", ")))
}

/// Why `series` cannot be one chart titled `title`: more than [`chart::MAX_UNITS`] units (UIR-D14).
fn unit_refusal(model: &Model, title: &str, series: &[SeriesId]) -> Option<String> {
    let infos: Vec<&SeriesInfo> = series
        .iter()
        .filter_map(|id| model.series.get(id))
        .collect();
    let (kept, past) = units_past(&infos)?;
    Some(format!(
        "A chart takes at most two units: {title} has {kept}; not added: {past}"
    ))
}

/// The note of chart `title` whose series `infos` have more units than a chart takes: the picker refuses a third unit,
/// but a chart stored before a unit was split holds one (a load in percent, a saturation score and a power were two
/// units until the scores became a unit of their own, D3). The chart draws the series of its first two units
/// (`chart::drawable`); the note names the others in the words of the refusal, so that no line is left out without a
/// word (BC-135). `None` within the limit.
pub(super) fn unit_note(title: &str, infos: &[&SeriesInfo]) -> Option<String> {
    let (kept, past) = units_past(infos)?;
    Some(format!(
        "A chart takes at most two units: {title} has {kept}; not drawn: {past}"
    ))
}

impl HistoryState {
    /// Adds `ids` and their limits to chart `index`, or refuses with the reason when the chart would take a third
    /// unit (UIR-D14); the chart keeps its series then.
    pub(super) fn add_series(
        &mut self,
        index: usize,
        ids: &[SeriesId],
        model: &Model,
    ) -> Result<(), String> {
        let Some(chart) = self.charts.get(index) else {
            return Err("No such chart".to_owned());
        };
        if !chart.of_series() {
            return Err(format!("{} takes no series", chart.title(&[])));
        }
        let mut series = chart.series.clone();
        for id in ids {
            if !series.contains(id) {
                series.push(*id);
            }
        }
        let series = defaults::with_limits(model, &series);
        let infos: Vec<&SeriesInfo> = chart
            .series
            .iter()
            .filter_map(|id| model.series.get(id))
            .collect();
        if let Some(why) = unit_refusal(model, &chart.title(&infos), &series) {
            return Err(why);
        }
        if let Some(chart) = self.charts.get_mut(index) {
            chart.series = series;
        }
        Ok(())
    }

    /// The charts of the page, without the Bottlenecks lanes item, which is no chart of [`MAX_CHARTS`] (item 458 (i):
    /// "at most 10 charts" counted it).
    pub(super) fn chart_count(&self) -> usize {
        self.charts.iter().filter(|c| !c.is_lanes()).count()
    }

    /// Adds a chart of `ids` and their limits, or refuses with the reason (more than two units, or the page's
    /// [`MAX_CHARTS`]).
    pub(super) fn new_chart(&mut self, ids: &[SeriesId], model: &Model) -> Result<(), String> {
        if self.chart_count() >= MAX_CHARTS {
            return Err(format!("The page takes at most {MAX_CHARTS} charts"));
        }
        let series = defaults::with_limits(model, ids);
        if let Some(why) = unit_refusal(model, "the new chart", &series) {
            return Err(why);
        }
        self.charts.push(Chart::of(series));
        Ok(())
    }

    /// Applies a header's `action` to chart `index`. The estimated wall power chart takes only the size, the
    /// collapse, the moves and the removal (DEC-214); the lanes item (item 298) the collapse, the moves and the
    /// removal.
    pub(super) fn apply_header(&mut self, index: usize, action: HeaderAction, model: &Model) {
        let Some(chart) = self.charts.get(index) else {
            return;
        };
        let of_series = matches!(
            action,
            HeaderAction::AddSeries
                | HeaderAction::PerCore(_)
                | HeaderAction::Rename(_)
                | HeaderAction::Duplicate
                | HeaderAction::AllSources(_)
        );
        if of_series && !chart.of_series()
            || matches!(action, HeaderAction::Size(_)) && chart.is_lanes()
        {
            return;
        }
        match action {
            HeaderAction::AddSeries => self.picker.open_for(Some(index)),
            HeaderAction::PerCore(on) => {
                if let Some(chart) = self.charts.get_mut(index) {
                    chart.per_core = on;
                }
            }
            HeaderAction::Size(size) => {
                if let Some(chart) = self.charts.get_mut(index) {
                    chart.size = size;
                }
            }
            HeaderAction::Remove => {
                self.charts.remove(index);
                self.prune_answers();
            }
            HeaderAction::Rename(title) => {
                if let Some(chart) = self.charts.get_mut(index) {
                    chart.title = (!title.is_empty()).then_some(title);
                }
            }
            HeaderAction::Duplicate => {
                if self.chart_count() < MAX_CHARTS
                    && let Some(copy) = self.charts.get(index).cloned()
                {
                    self.charts.insert(index + 1, copy);
                }
            }
            HeaderAction::AllSources(all) => {
                let Some(chart) = self.charts.get_mut(index) else {
                    return;
                };
                chart.all_sources = all;
                chart.series = if all {
                    defaults::all_sources(model, &chart.series)
                } else {
                    defaults::with_limits(model, &defaults::preferred(model, &chart.series))
                };
            }
            HeaderAction::Collapse(collapsed) => {
                if let Some(chart) = self.charts.get_mut(index) {
                    chart.collapsed = collapsed;
                }
            }
            HeaderAction::MoveUp if index > 0 => self.charts.swap(index - 1, index),
            HeaderAction::MoveDown if index + 1 < self.charts.len() => {
                self.charts.swap(index, index + 1);
            }
            HeaderAction::MoveUp | HeaderAction::MoveDown => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(n: u32) -> HistoryState {
        HistoryState {
            charts: (0..n)
                .map(|i| Chart::titled(&format!("Chart {i}"), vec![SeriesId(i)]))
                .collect(),
            ..HistoryState::default()
        }
    }

    fn titles(s: &HistoryState) -> Vec<String> {
        s.charts
            .iter()
            .map(|c| c.title.clone().unwrap_or_default())
            .collect()
    }

    #[test]
    fn charts_move_duplicate_resize_rename_and_go() {
        let model = Model::default();
        let mut s = state(3);
        s.apply_header(2, HeaderAction::MoveUp, &model);
        assert_eq!(titles(&s), ["Chart 0", "Chart 2", "Chart 1"]);
        s.apply_header(2, HeaderAction::MoveDown, &model);
        s.apply_header(0, HeaderAction::MoveUp, &model);
        assert_eq!(titles(&s), ["Chart 0", "Chart 2", "Chart 1"]);
        s.apply_header(0, HeaderAction::Duplicate, &model);
        assert_eq!(titles(&s), ["Chart 0", "Chart 0", "Chart 2", "Chart 1"]);
        s.apply_header(1, HeaderAction::Size(ChartSize::Large), &model);
        assert_eq!(s.charts[1].size.height(), 260.0);
        assert_eq!(s.charts[0].size.height(), 170.0);
        s.apply_header(1, HeaderAction::Rename("Mine".to_owned()), &model);
        assert_eq!(s.charts[1].title.as_deref(), Some("Mine"));
        s.apply_header(1, HeaderAction::Rename(String::new()), &model);
        assert_eq!(s.charts[1].title, None);
        s.apply_header(1, HeaderAction::Collapse(true), &model);
        assert!(s.charts[1].collapsed);
        s.apply_header(0, HeaderAction::Remove, &model);
        assert_eq!(s.charts.len(), 3);
        s.apply_header(7, HeaderAction::Remove, &model);
        assert_eq!(s.charts.len(), 3);
    }

    /// UIR-37: a default chart restored from its stored series keeps its default title; a user chart takes its
    /// first quantity's name.
    #[test]
    fn a_restored_default_chart_keeps_its_title() {
        use perfy_model::identity::EntityKey;
        let info = |id: u32, metric: &str| SeriesInfo {
            id: SeriesId(id),
            desc: perfy_model::metrics::desc(metric, EntityKey::cpu_package(0), "rmsdk")
                .expect("catalogued"),
            domain: crate::ui::model::Domain::Cpu,
            metric_label: metric.to_owned(),
            entity_label: "CPU package 0".to_owned(),
        };
        let (tctl, htc, ppt) = (
            info(1, "cpu.tctl"),
            info(2, "cpu.htc.limit"),
            info(3, "cpu.ppt"),
        );
        let chart = Chart::of(vec![SeriesId(1), SeriesId(2)]);
        assert_eq!(chart.title(&[&tctl, &htc]), "CPU temperatures");
        assert_eq!(Chart::of(vec![SeriesId(3)]).title(&[&ppt]), "PPT");
        assert_eq!(
            chart.iter().copied().collect::<Vec<_>>(),
            [SeriesId(1), SeriesId(2)]
        );
    }

    /// A model of `series` (id and metric) of the CPU package, each from the catalogue's first source of its metric and
    /// labelled by its metric.
    fn package_model(series: &[(u32, &str)]) -> Model {
        use perfy_model::identity::EntityKey;
        let mut model = Model::default();
        for &(id, metric) in series {
            let source = perfy_model::metrics::rows(metric)
                .next()
                .expect("catalogued")
                .source;
            let info = SeriesInfo {
                id: SeriesId(id),
                desc: perfy_model::metrics::desc(metric, EntityKey::cpu_package(0), source)
                    .expect("catalogued"),
                domain: crate::ui::model::Domain::Cpu,
                metric_label: metric.to_owned(),
                entity_label: "CPU package 0".to_owned(),
            };
            model.series.insert(SeriesId(id), info);
        }
        model
    }

    /// UIR-D14, D3: a third unit refused is named by the unit its marks show; a saturation score, whose marks have no
    /// unit, is named "score", not "count".
    #[test]
    fn a_refused_score_is_named_a_score() {
        let model = package_model(&[(1, "cpu.ppt"), (2, "cpu.tctl"), (3, "label.score.cpu_all")]);
        let why = unit_refusal(&model, "Power", &[SeriesId(1), SeriesId(2), SeriesId(3)])
            .expect("a third unit");
        assert!(
            why.starts_with("A chart takes at most two units: Power has W and °C"),
            "{why}"
        );
        assert!(why.ends_with("(score)"), "{why}");
    }

    /// BC-135, D3: a chart of three units (a load in percent, a saturation score and PPT with its limit, as stored
    /// before the scores became a unit of their own) names the series past its first two units, which it does not
    /// draw, in the words of the picker's refusal; a chart within two units, or without series, has no note.
    #[test]
    fn a_chart_of_three_units_names_the_series_it_does_not_draw() {
        let model = package_model(&[
            (1, "cpu.busy"),
            (2, "label.score.cpu_all"),
            (3, "cpu.ppt"),
            (4, "cpu.ppt.limit"),
        ]);
        let infos = |ids: &[u32]| -> Vec<&SeriesInfo> {
            ids.iter()
                .filter_map(|id| model.series.get(&SeriesId(*id)))
                .collect()
        };
        assert_eq!(
            unit_note("Load", &infos(&[1, 2, 3, 4])).as_deref(),
            Some(
                "A chart takes at most two units: Load has % and score; not drawn: CPU package 0: cpu.ppt (W), \
                 CPU package 0: cpu.ppt.limit (W)"
            )
        );
        assert_eq!(unit_note("Load", &infos(&[1, 3, 4])), None);
        assert_eq!(unit_note("Load", &infos(&[])), None);
    }

    #[test]
    fn a_duplicate_never_passes_the_chart_limit() {
        let mut s = state(MAX_CHARTS as u32);
        s.apply_header(0, HeaderAction::Duplicate, &Model::default());
        assert_eq!(s.charts.len(), MAX_CHARTS);
    }

    /// DEC-214: the estimated wall power chart takes the size, the collapse, the moves and the removal; the items of
    /// series charts (add series, per core, rename, duplicate, sources) leave it as it is, and no series is added to
    /// it.
    #[test]
    fn the_power_chart_takes_only_the_items_of_a_chart_without_series() {
        let model = Model::default();
        let mut s = state(2);
        s.charts.insert(1, Chart::power());
        let power = Chart::power();
        for action in [
            HeaderAction::AddSeries,
            HeaderAction::PerCore(true),
            HeaderAction::Rename("Mine".to_owned()),
            HeaderAction::Duplicate,
            HeaderAction::AllSources(true),
        ] {
            s.apply_header(1, action.clone(), &model);
            assert_eq!(s.charts.len(), 3, "{action:?}");
            assert_eq!(s.charts[1], power, "{action:?}");
            assert!(!s.picker.open, "{action:?}");
        }
        assert!(s.add_series(1, &[SeriesId(7)], &model).is_err());
        assert!(s.charts[1].series.is_empty());
        assert_eq!(s.charts[1].title(&[]), super::super::power::TITLE);
        s.apply_header(1, HeaderAction::Size(ChartSize::Small), &model);
        s.apply_header(1, HeaderAction::Collapse(true), &model);
        assert_eq!(
            (s.charts[1].size, s.charts[1].collapsed),
            (ChartSize::Small, true)
        );
        s.apply_header(1, HeaderAction::MoveUp, &model);
        assert!(s.charts[0].is_power());
        s.apply_header(0, HeaderAction::MoveDown, &model);
        s.apply_header(1, HeaderAction::MoveDown, &model);
        assert!(s.charts[2].is_power());
        s.apply_header(2, HeaderAction::Remove, &model);
        assert_eq!(titles(&s), ["Chart 0", "Chart 1"]);
    }
}
