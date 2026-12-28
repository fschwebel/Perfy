//! The series picker of History (UIR-31): a window opened by "Add series" above the charts, or by "+ Series" in a
//! chart's header with that chart as the target.
//!
//! - A search field (named after its label) matches words in any order, ignoring case, in each series' section,
//!   caption, unit, source and metric: "gpu hot" finds the GPU's hotspot temperature. A word also finds its
//!   synonyms as whole words (285, [`SYNONYMS`]): "processor" finds the CPU's series, "storage" the drives'.
//! - The series are listed by section (CPU, GPU, ...), then by entity, each with a check box named after the series
//!   and its unit ("CPU package 0: PPT (W)"). A metric measured on many logical processors or cores is one row
//!   ("Logical processors: Load") with "aggregate" (the package's series) and "all N". A board input that is not
//!   connected is not listed (item 300, BC-286), as on Now and Components.
//! - A series without data in the page range is greyed and its name ends with ", no data in range": when the
//!   picker opens or the range changes, it queries every series over the range at one column, at most 64 per query.
//! - "Add n series" adds the checked series, with their limits, to the target ("New chart" or an existing chart);
//!   a selection that would give a chart a third unit is refused with the reason (UIR-D14), and the picker stays
//!   open with it.
//! - DEC-214: "Power and battery" starts with the estimated wall power of the whole PC, an entry that is no
//!   catalogue series: checked, it is added as a chart of its own after the charts, whatever the target; while the
//!   page has that chart, the entry is checked and greyed.
//! - Item 298: the list starts with a "Bottlenecks" section holding the lanes item's entry, added at the top of the
//!   page whatever the target, and checked and greyed while the page has it, as the power chart's.

use super::{Chart, HistoryState, MAX_CHARTS, context, power};
use crate::ui::app::App;
use crate::ui::cpu_view::{self, CpuEntity};
use crate::ui::format::display_scale;
use crate::ui::model::{Domain, Model, SeriesInfo};
use crate::ui::source::{Command, SourceError};
use crate::ui::widgets;
use eframe::egui::{self, RichText, Role, WidgetInfo};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{MAX_QUERY_IDS, SeriesData, SeriesQuery};
use std::collections::{BTreeMap, BTreeSet};

/// The height of the series list inside the window, points: what the window leaves above the buttons and the note
/// (H2-08; it was a fixed 380, so a larger window gained nothing), never below [`MIN_LIST_HEIGHT`].
pub fn list_height(available: f32) -> f32 {
    if available.is_finite() {
        (available - FOOTER_HEIGHT).max(MIN_LIST_HEIGHT)
    } else {
        MIN_LIST_HEIGHT
    }
}

/// The room kept under the list for the "Add n series" row and the note, points.
const FOOTER_HEIGHT: f32 = 64.0;
/// The least height of the series list, points.
pub const MIN_LIST_HEIGHT: f32 = 200.0;
/// The window's first height, points; the list takes what is left of it.
const WINDOW_HEIGHT: f32 = 600.0;

/// The least number of logical processors or cores of one metric listed as one row.
pub const FAMILY_MIN: usize = 4;

/// What the picker shows and what is checked.
#[derive(Debug, Clone, Default)]
pub(super) struct Picker {
    pub open: bool,
    pub search: String,
    /// The chart the checked series go to; `None` for a new chart.
    pub target: Option<usize>,
    /// The checked series, in the order checked.
    pub checked: Vec<SeriesId>,
    /// The estimated wall power chart is checked (DEC-214).
    pub power: bool,
    /// The lanes item is checked (item 298).
    pub lanes: bool,
    /// Why the latest "Add" was refused.
    pub note: Option<String>,
    presence: Presence,
}

/// Which series have data in the page range, from one-column queries.
#[derive(Debug, Clone, Default)]
struct Presence {
    range: Option<(Timestamp, Timestamp)>,
    pending: BTreeMap<u64, Vec<SeriesId>>,
    answered: BTreeSet<SeriesId>,
    with_data: BTreeSet<SeriesId>,
}

impl Picker {
    /// Opens the picker with `target` (`None`: a new chart), keeping what is checked.
    pub fn open_for(&mut self, target: Option<usize>) {
        self.open = true;
        self.target = target;
        self.note = None;
    }

    /// Takes the answer of a presence query; `false` if the request is not one.
    pub fn accept(&mut self, request: u64, result: &Result<SeriesData, SourceError>) -> bool {
        let Some(ids) = self.presence.pending.remove(&request) else {
            return false;
        };
        if let Ok(data) = result {
            self.presence.answered.extend(ids);
            self.presence.with_data.extend(
                data.series
                    .iter()
                    .filter(|e| !e.columns.is_empty())
                    .map(|e| e.id),
            );
        }
        true
    }

    /// Whether `id` is known to have no data in the page range.
    pub fn no_data(&self, id: SeriesId) -> bool {
        self.presence.answered.contains(&id) && !self.presence.with_data.contains(&id)
    }
}

/// 285: words that name the same thing, so that a search finds a series whatever word the user picks ("processor"
/// finds the CPU's series, "bottleneck" the saturation scores). Single words, lower case; each group is one meaning.
/// A query word stands for its whole group when it is a member, or the start (3 characters or more) of one, so a
/// word being typed ("proce") already finds them. A synonym matches a whole word of the series' text only ("ram"
/// is not in "frame", "drive" not in "driver"); the word typed keeps matching anywhere ("hot" finds "Hotspot"). "hot"
/// is not a temperature synonym: it names the hotspot sensor.
const SYNONYMS: &[&[&str]] = &[
    &["cpu", "processor"],
    &["gpu", "graphics"],
    &["memory", "ram"],
    &["disk", "drive", "storage", "ssd", "hdd", "nvme"],
    &[
        "network", "net", "wifi", "wi-fi", "ethernet", "lan", "internet",
    ],
    &["temperature", "temp", "heat", "thermal", "celsius", "°c"],
    &["power", "watt", "watts", "wattage", "consumption"],
    &["fan", "rpm", "cooling", "cooler"],
    &["score", "saturation", "bottleneck", "limiter", "pressure"],
    &[
        "load",
        "usage",
        "utilisation",
        "utilization",
        "busy",
        "util",
    ],
    &["clock", "frequency", "freq", "mhz", "ghz"],
    &["frame", "fps", "framerate"],
    &["voltage", "volt", "volts", "vcore"],
    &["battery", "charge"],
    &["commit", "pagefile", "swap"],
];

/// The words of the synonym groups `word` (lower case) stands for: the groups it is a member of, or the start of a
/// member of (3 characters or more).
fn synonyms(word: &str) -> impl Iterator<Item = &'static str> + '_ {
    let prefix = word.chars().count() >= 3;
    SYNONYMS
        .iter()
        .filter(move |group| {
            group
                .iter()
                .any(|m| *m == word || (prefix && m.starts_with(word)))
        })
        .flat_map(|group| group.iter().copied())
}

/// Whether every word of `query` is in `haystack`, ignoring case: anywhere as typed, or as a whole word through one
/// of its synonyms (285); an empty query matches everything.
pub fn matches(query: &str, haystack: &str) -> bool {
    let haystack = haystack.to_lowercase();
    // Words of the text: runs of letters, digits, '°' and '-' ("°c", "wi-fi"); "gpu.temp.hotspot" gives three.
    let words: std::collections::BTreeSet<&str> = haystack
        .split(|c: char| !(c.is_alphanumeric() || c == '°' || c == '-'))
        .filter(|w| !w.is_empty())
        .collect();
    query.split_whitespace().all(|w| {
        let w = w.to_lowercase();
        // A synonym also matches its plural with "s" ("disk" finds the "Disks" section).
        haystack.contains(&w)
            || synonyms(&w).any(|s| words.contains(s) || words.contains(format!("{s}s").as_str()))
    })
}

/// The display unit of a series for the picker (`°C`, `W`, `GiB`, ...); a saturation score's scale, "0 to 1"; empty
/// for counts and states.
pub fn unit_hint(info: &SeriesInfo) -> &'static str {
    use perfy_model::units::Unit;
    match info.desc.unit {
        // D3: a score has no unit; its scale, as Bottlenecks words it, tells it from a utilisation.
        Unit::Ratio if crate::ui::format::is_score(info.metric()) => "0 to 1",
        // Memory switches between MiB and GiB with the value; network rates between kbit/s and Gbit/s.
        Unit::Byte => "MiB, GiB",
        Unit::BytePerSecond if info.metric().starts_with("net.") => "bit/s",
        unit => display_scale(unit, info.metric(), 0.0).symbol,
    }
}

/// The text the search reads for a series: section, caption, unit, source and metric.
fn haystack(info: &SeriesInfo) -> String {
    format!(
        "{} {} {} {} {}",
        info.domain.title(),
        info.caption(),
        unit_hint(info),
        info.desc.key.source.as_str(),
        info.metric()
    )
}

/// A series' name in the picker: "CPU package 0: PPT (W)".
pub fn series_name(info: &SeriesInfo) -> String {
    let unit = unit_hint(info);
    if unit.is_empty() {
        info.caption()
    } else {
        format!("{} ({unit})", info.caption())
    }
}

/// One row of the list.
#[derive(Debug, Clone)]
enum Row<'a> {
    Series(&'a SeriesInfo),
    /// One metric on many logical processors or cores: its name ("Logical processors: Load"), its members and the
    /// package's series of the metric, if any.
    Family {
        name: String,
        members: Vec<&'a SeriesInfo>,
        aggregate: Option<&'a SeriesInfo>,
    },
}

/// The kind of a CPU entity listed as a family.
fn family_kind(info: &SeriesInfo) -> Option<&'static str> {
    match cpu_view::parse_entity(info.desc.key.entity.as_str()) {
        Some(CpuEntity::Logical { .. }) => Some("Logical processors"),
        Some(CpuEntity::Core { .. }) => Some("Cores"),
        _ => None,
    }
}

/// The rows of one section matching `query`, grouped under their entity (or family) heading, in catalogue order. A
/// board input that is not connected (`Model::is_unconnected`: no name in the board's profile and exactly 0 over the 15
/// minutes, temp4 to temp15 of an NCT6687D-R) is left out, as Now and Components leave it out (item 300, BC-286).
fn rows<'a>(model: &'a Model, domain: Domain, query: &str) -> Vec<(String, Vec<Row<'a>>)> {
    let infos: Vec<&SeriesInfo> = model
        .series
        .values()
        .filter(|s| s.domain == domain && !model.is_unconnected(s))
        .collect();
    // Families: one metric and source on at least FAMILY_MIN logical processors or cores.
    let mut families: BTreeMap<(&str, &str, &str), Vec<&SeriesInfo>> = BTreeMap::new();
    for i in &infos {
        if let Some(kind) = family_kind(i) {
            families
                .entry((kind, i.metric(), i.desc.key.source.as_str()))
                .or_default()
                .push(i);
        }
    }
    families.retain(|_, members| members.len() >= FAMILY_MIN);
    let in_family = |i: &SeriesInfo| {
        family_kind(i)
            .is_some_and(|k| families.contains_key(&(k, i.metric(), i.desc.key.source.as_str())))
    };
    let mut groups: Vec<(String, Vec<Row<'a>>)> = Vec::new();
    let mut push =
        |heading: String, row: Row<'a>| match groups.iter_mut().find(|(h, _)| *h == heading) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((heading, vec![row])),
        };
    for i in &infos {
        if in_family(i) || !matches(query, &haystack(i)) {
            continue;
        }
        push(i.entity_label.clone(), Row::Series(i));
    }
    for ((kind, metric, source), members) in families {
        let Some(&first) = members.first() else {
            continue;
        };
        let name = format!("{kind}: {}", first.metric_label);
        let text = format!(
            "{name} {} {source} {metric} {}",
            unit_hint(first),
            domain.title()
        );
        if !matches(query, &text) {
            continue;
        }
        let aggregate = infos.iter().copied().find(|s| {
            s.metric() == metric
                && s.desc.key.source.as_str() == source
                && matches!(
                    cpu_view::parse_entity(s.desc.key.entity.as_str()),
                    Some(CpuEntity::Package { .. })
                )
        });
        push(
            kind.to_owned(),
            Row::Family {
                name,
                members,
                aggregate,
            },
        );
    }
    groups
}

/// A check box named `name` that shows `text`, greyed when `weak`; returns whether it was toggled.
fn check(ui: &mut egui::Ui, on: bool, text: &str, name: &str, weak: bool) -> bool {
    let mut value = on;
    let text = if weak {
        RichText::new(text).weak()
    } else {
        RichText::new(text)
    };
    let r = ui.checkbox(&mut value, text);
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, name));
    r.clicked()
}

/// Checks `id` if unchecked, unchecks it otherwise.
fn toggle(checked: &mut Vec<SeriesId>, id: SeriesId) {
    if let Some(i) = checked.iter().position(|c| *c == id) {
        checked.remove(i);
    } else {
        checked.push(id);
    }
}

/// The label of the button that opens the picker for a new chart.
pub(super) const ADD_SERIES: &str = "Add series";

/// The "Add series" button, at the end of the View row (`views::row`, item 296).
pub(super) fn opener(ui: &mut egui::Ui, app: &mut App) {
    if ui.button(ADD_SERIES).clicked() {
        app.history.picker.open_for(None);
    }
}

/// Sends the presence queries for the page range when the picker is open and the range changed.
pub(super) fn request(app: &mut App) {
    if !app.history.picker.open || !app.model.is_connected() {
        return;
    }
    let Some(round) = app.history.round else {
        return;
    };
    let range = (round.from, round.to);
    if app.history.picker.presence.range == Some(range) {
        return;
    }
    app.history.picker.presence = Presence {
        range: Some(range),
        ..Presence::default()
    };
    let ids: Vec<SeriesId> = app.model.series.keys().copied().collect();
    for chunk in ids.chunks(MAX_QUERY_IDS) {
        let request = app.request_id();
        let query = SeriesQuery {
            ids: chunk.to_vec(),
            from: round.from,
            to: round.to,
            px: 1,
        };
        app.history
            .picker
            .presence
            .pending
            .insert(request, chunk.to_vec());
        app.send(Command::Query { request, query });
    }
}

/// The name of target `t` in the target list.
fn target_text(state: &HistoryState, model: &Model, t: Option<usize>) -> String {
    match t.and_then(|i| state.charts.get(i).map(|c| (i, c))) {
        Some((i, chart)) => {
            let infos: Vec<&SeriesInfo> = chart
                .series
                .iter()
                .filter_map(|id| model.series.get(id))
                .collect();
            let n = super::compose::number(&state.charts, i);
            format!("Add to {} (chart {n})", chart.title(&infos))
        }
        None => "New chart".to_owned(),
    }
}

/// Draws the picker window while it is open.
pub(super) fn show(ui: &mut egui::Ui, app: &mut App) {
    if !app.history.picker.open {
        return;
    }
    let mut open = true;
    let mut add = false;
    let model = &app.model;
    let state = &mut app.history;
    // The estimated wall power chart and the lanes item take no series: they are no target (DEC-214, item 298).
    if state
        .picker
        .target
        .is_some_and(|t| state.charts.get(t).is_none_or(|c| !c.of_series()))
    {
        state.picker.target = None;
    }
    let power_shown = state.charts.iter().any(Chart::is_power);
    // The entry is checked only for a page without the chart, and listed only once the catalogue is known.
    if power_shown || model.series.is_empty() {
        state.picker.power = false;
    }
    let lanes_shown = state.charts.iter().any(Chart::is_lanes);
    if lanes_shown || model.series.is_empty() {
        state.picker.lanes = false;
    }
    // 284: a dialog, closed by its X; no collapse toggle (a collapsed picker left a bare title bar over the charts).
    egui::Window::new("Add series")
        .id(egui::Id::unique("history-picker"))
        .collapsible(false)
        .open(&mut open)
        .default_width(520.0)
        .default_height(WINDOW_HEIGHT)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                let label = ui.label("Search:");
                ui.add(
                    crate::ui::widgets::text_field(&mut state.picker.search)
                        .hint_text("words in any order")
                        .desired_width(320.0),
                )
                .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Target:");
                let selected = target_text(state, model, state.picker.target);
                let mut target = state.picker.target;
                egui::ComboBox::from_id_salt("history-picker-target")
                    .selected_text(selected)
                    .width(320.0)
                    .show_ui(ui, |ui| {
                        let new = target_text(state, model, None);
                        ui.selectable_value(&mut target, None, new);
                        for (i, _) in state
                            .charts
                            .iter()
                            .enumerate()
                            .filter(|(_, c)| c.of_series())
                        {
                            let text = target_text(state, model, Some(i));
                            ui.selectable_value(&mut target, Some(i), text);
                        }
                    })
                    .response
                    .labelled_by(label.id);
                state.picker.target = target;
            });
            // H2-08: the list takes the height the window has, so that a larger window shows more series.
            let list = egui::ScrollArea::vertical()
                .id_salt("history-picker-list")
                .auto_shrink([false, false])
                .max_height(list_height(ui.available_height()))
                .show(ui, |ui| {
                    let query = state.picker.search.clone();
                    let mut any = false;
                    // Item 298: the lanes item, first.
                    if !model.series.is_empty() && matches(&query, context::PICKER_WORDS) {
                        any = true;
                        ui.label(RichText::new(context::PICKER_SECTION).strong());
                        ui.indent(("history-picker", "lanes"), |ui| {
                            lanes_row(ui, &mut state.picker, lanes_shown);
                        });
                    }
                    for domain in Domain::ALL {
                        let groups = rows(model, domain, &query);
                        // DEC-214: the estimated wall power chart, first in "Power and battery".
                        let wall = domain == Domain::Power
                            && !model.series.is_empty()
                            && matches(&query, power::PICKER_WORDS);
                        if groups.is_empty() && !wall {
                            continue;
                        }
                        any = true;
                        ui.label(RichText::new(domain.title()).strong());
                        if wall {
                            ui.label(RichText::new(power::ENTITY).weak());
                            ui.indent(("history-picker", "wall power"), |ui| {
                                wall_row(ui, &mut state.picker, power_shown);
                            });
                        }
                        for (heading, rows) in groups {
                            ui.label(RichText::new(heading).weak());
                            ui.indent(("history-picker", domain.title()), |ui| {
                                for row in rows {
                                    show_row(ui, &mut state.picker, row);
                                }
                            });
                        }
                    }
                    if !any {
                        widgets::named_value(
                            ui,
                            "Measurements picker list",
                            "No series matches",
                            false,
                        );
                    }
                });
            crate::ui::widgets::name_scroll_bars(ui.ctx(), list.id, "Series list");
            ui.horizontal(|ui| {
                let n = state.picker.checked.len()
                    + usize::from(state.picker.power)
                    + usize::from(state.picker.lanes);
                let text = if n == 1 {
                    "Add 1 series".to_owned()
                } else {
                    format!("Add {n} series")
                };
                add = ui.add_enabled(n > 0, egui::Button::new(text)).clicked();
                if ui.add_enabled(n > 0, egui::Button::new("Clear")).clicked() {
                    state.picker.checked.clear();
                    state.picker.power = false;
                    state.picker.lanes = false;
                }
            });
            if let Some(note) = &state.picker.note {
                widgets::named_value(ui, "Measurements picker note", note, true);
            }
        });
    if add {
        let ids = app.history.picker.checked.clone();
        let h = &mut app.history;
        // DEC-214: the estimated wall power is a chart of its own, after the charts, whatever the target; item 298:
        // the lanes item goes to the top of the page.
        let wall = h.picker.power && !h.charts.iter().any(Chart::is_power);
        let lanes = h.picker.lanes && !h.charts.iter().any(Chart::is_lanes);
        // Item 458 (i): the lanes item is no chart of the limit.
        let new = usize::from(wall) + usize::from(h.picker.target.is_none() && !ids.is_empty());
        let result = if h.chart_count() + new > MAX_CHARTS {
            Err(format!("The page takes at most {MAX_CHARTS} charts"))
        } else {
            let series = match h.picker.target {
                _ if ids.is_empty() => Ok(()),
                Some(i) => h.add_series(i, &ids, &app.model),
                None => h.new_chart(&ids, &app.model),
            };
            series
                .and_then(|()| if wall { h.add_power_chart() } else { Ok(()) })
                .and_then(|()| if lanes { h.add_lanes() } else { Ok(()) })
        };
        match result {
            Ok(()) => {
                h.picker.checked.clear();
                h.picker.power = false;
                h.picker.lanes = false;
                h.picker.note = None;
                open = false;
            }
            Err(why) => h.picker.note = Some(why),
        }
    }
    app.history.picker.open = open;
}

/// The entry of the estimated wall power chart (DEC-214): a check box showing [`power::PICKER_TEXT`], named
/// [`power::PICKER_NAME`], whose hover text says that it is a chart of its own; checked and greyed, its name ending
/// with ", on the page", while the page shows the chart (`shown`).
fn wall_row(ui: &mut egui::Ui, picker: &mut Picker, shown: bool) {
    let hover = format!(
        "{}: the estimated power of the whole PC at the wall, from the CPU and graphics card power and the power \
         supply's efficiency. A chart of its own, added after the charts.",
        power::TITLE
    );
    let (text, name) = if shown {
        (
            format!("{} \u{2014} on the page", power::PICKER_TEXT),
            format!("{}, on the page", power::PICKER_NAME),
        )
    } else {
        (power::PICKER_TEXT.to_owned(), power::PICKER_NAME.to_owned())
    };
    let on = shown || picker.power;
    let mut value = on;
    let r = ui.add_enabled(!shown, egui::Checkbox::new(&mut value, text));
    let r = if shown {
        r.on_disabled_hover_text(hover)
    } else {
        r.on_hover_text(hover)
    };
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, !shown, on, &name));
    if r.clicked() && !shown {
        picker.power = !picker.power;
    }
}

/// The entry of the lanes item (item 298): a check box showing [`context::PICKER_TEXT`], named
/// [`context::PICKER_NAME`], whose hover text says what the lanes are; checked and greyed, its name ending with ", on
/// the page", while the page shows them (`shown`).
fn lanes_row(ui: &mut egui::Ui, picker: &mut Picker, shown: bool) {
    let hover = format!(
        "{}: the workload, the dominant limiter and the time not recorded, from Bottlenecks, over the page range. \
         Added at the top of the page.",
        context::TITLE
    );
    let (text, name) = if shown {
        (
            format!("{} \u{2014} on the page", context::PICKER_TEXT),
            format!("{}, on the page", context::PICKER_NAME),
        )
    } else {
        (
            context::PICKER_TEXT.to_owned(),
            context::PICKER_NAME.to_owned(),
        )
    };
    let on = shown || picker.lanes;
    let mut value = on;
    let r = ui.add_enabled(!shown, egui::Checkbox::new(&mut value, text));
    let r = if shown {
        r.on_disabled_hover_text(hover)
    } else {
        r.on_hover_text(hover)
    };
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, !shown, on, &name));
    if r.clicked() && !shown {
        picker.lanes = !picker.lanes;
    }
}

/// Draws one row of the list and applies its check boxes.
fn show_row(ui: &mut egui::Ui, picker: &mut Picker, row: Row<'_>) {
    match row {
        Row::Series(info) => {
            let empty = picker.no_data(info.id);
            let mut name = series_name(info);
            let mut text = match unit_hint(info) {
                "" => info.metric_label.clone(),
                unit => format!("{} ({unit})", info.metric_label),
            };
            if empty {
                name.push_str(", no data in range");
                text.push_str(" \u{2014} no data in range");
            }
            let on = picker.checked.contains(&info.id);
            if check(ui, on, &text, &name, empty) {
                toggle(&mut picker.checked, info.id);
            }
        }
        Row::Family {
            name,
            members,
            aggregate,
        } => {
            ui.horizontal_wrapped(|ui| {
                let unit = members.first().map_or("", |m| unit_hint(m));
                if unit.is_empty() {
                    ui.label(&name);
                } else {
                    ui.label(format!("{name} ({unit})"));
                }
                if let Some(a) = aggregate {
                    let on = picker.checked.contains(&a.id);
                    if check(ui, on, "aggregate", &format!("{name}: aggregate"), false) {
                        toggle(&mut picker.checked, a.id);
                    }
                }
                let all = members.iter().all(|m| picker.checked.contains(&m.id));
                let text = format!("all {}", members.len());
                if check(ui, all, &text, &format!("{name}: {text}"), false) {
                    for m in &members {
                        let has = picker.checked.contains(&m.id);
                        if all == has {
                            toggle(&mut picker.checked, m.id);
                        }
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_takes_the_height_the_window_leaves_with_a_floor() {
        assert_eq!(list_height(500.0), 500.0 - FOOTER_HEIGHT);
        assert!(
            list_height(2000.0) > 1900.0,
            "a larger window gives a longer list"
        );
        assert_eq!(list_height(100.0), MIN_LIST_HEIGHT);
        assert_eq!(list_height(f32::NAN), MIN_LIST_HEIGHT);
        assert_eq!(list_height(f32::INFINITY), MIN_LIST_HEIGHT);
    }

    #[test]
    fn words_match_in_any_order_ignoring_case() {
        let h = "GPU Radeon RX: Hotspot temperature °C adlx gpu.temp.hotspot";
        assert!(matches("gpu hot", h));
        assert!(matches("HOT gpu", h));
        assert!(matches("", h));
        assert!(!matches("gpu cold", h));
    }

    /// 285: a word finds its synonyms' series, also while it is being typed, and the other words still apply.
    #[test]
    fn a_word_finds_the_series_named_with_its_synonyms() {
        let cpu = "CPU CPU package 0: Tctl °C pawnio cpu.tctl";
        let score = "Other GPU score  analytics label.score.gpu";
        let gpu = "GPU Radeon RX: Hotspot temperature °C adlx gpu.temp.hotspot";
        assert!(matches("processor", cpu));
        assert!(matches("Proce", cpu), "a word being typed");
        assert!(matches("saturation", score));
        assert!(matches("bottleneck graphics", score));
        assert!(matches("graphics heat", gpu));
        assert!(
            !matches("processor", gpu),
            "a synonym never widens to another meaning"
        );
        assert!(
            !matches("graphics cold", gpu),
            "every word must still match"
        );
    }

    /// 285: a synonym matches whole words only: "memory" does not find a frame series through "ram" in "frame", nor
    /// "disk" a driver series through "drive" in "driver"; "hot" keeps finding the hotspot only.
    #[test]
    fn synonyms_match_whole_words_only() {
        let frames = "Frame timing Frame time ms presentmon frame.time";
        let driver = "GPU Radeon RX: driver version adlx gpu.driver";
        let edge = "GPU Radeon RX: Edge temperature °C adlx gpu.temp.edge";
        assert!(!matches("memory", frames));
        assert!(matches("fps", frames), "frame is a whole word");
        assert!(!matches("disk", driver));
        assert!(!matches("gpu hot", edge));
        assert!(matches("gpu heat", edge));
        // The plural of a synonym is a whole word too: "storage" finds the "Disks" section.
        assert!(matches(
            "storage",
            "Disks Fixture HDD: Read MB/s ata io.read"
        ));
    }

    /// 285: a short word is matched as typed, not as the start of a synonym ("pr" is not "processor"), and every
    /// synonym is one lower-case word, so that a group can match a single query word.
    #[test]
    fn short_words_are_not_widened_and_synonyms_are_single_lower_case_words() {
        assert_eq!(synonyms("pr").count(), 0);
        assert!(!matches("pr", "GPU score analytics label.score.gpu"));
        for group in SYNONYMS {
            for word in *group {
                assert!(!word.is_empty() && !word.contains(' '), "{word:?}");
                assert_eq!(*word, word.to_lowercase(), "{word:?}");
            }
        }
    }
}
