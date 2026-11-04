//! Components (docs/design/ui.md section 3.6, UIR-44; DEC-134 P6 B): what is in this PC. One card per component, in the
//! order of the inventory groups (BIOS and board, CPU, Memory, GPU, Display, Storage, Network, Battery, Cooling, OS,
//! Other), each headed by the inventory facts of its group, which moved here from Sensors & coverage, and followed by the
//! component's live values (the latest value and the 15-minute minimum and maximum) and, for the drives, their
//! health. Sensors & coverage keeps the sources, the coverage and Perfy's own health.
//!
//! Everything is on the wire already (the inventory and the live series): no collector or wire change. The page draws
//! with no connection, no inventory, no series and any value (a dash for a value that is not a finite number).

use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::FormatProfile;
use crate::ui::model::{Domain, Model, SeriesInfo};
use crate::ui::pages::now;
use crate::ui::pages::sensors::{self, InventoryRow};
use crate::ui::tone::Tone;
use crate::ui::widgets;
use eframe::egui::{self, RichText};

/// Which live series a component shows.
type Pick = fn(&SeriesInfo) -> bool;

/// A series of a CPU package or CCD (the cores and logical processors are the CPU card's and the heat strip's).
fn cpu(s: &SeriesInfo) -> bool {
    s.domain == Domain::Cpu && s.desc.key.entity.as_str().matches('/').count() <= 2
}

fn board(s: &SeriesInfo) -> bool {
    s.domain == Domain::Board && !s.metric().starts_with("board.fan.")
}

fn memory(s: &SeriesInfo) -> bool {
    s.domain == Domain::Memory
}

/// The GPU's values; the two largest holders of GPU memory (`gpu.proc.*`) are the AI card's.
fn gpu(s: &SeriesInfo) -> bool {
    s.domain == Domain::Gpu && !s.metric().starts_with("gpu.proc.")
}

fn storage(s: &SeriesInfo) -> bool {
    s.domain == Domain::Disk
}

fn network(s: &SeriesInfo) -> bool {
    s.domain == Domain::Network
}

/// The board's fans and the cooler.
fn cooling(s: &SeriesInfo) -> bool {
    s.domain == Domain::Cooling || s.metric().starts_with("board.fan.")
}

fn facts_only(_: &SeriesInfo) -> bool {
    false
}

/// The sections, in page order: the title (an inventory group, or "Cooling" which has no facts) and its live series.
/// Battery has facts only (DEC-168: its series stay in Measurements), and only on a computer with a battery
/// ([`sensors::has_battery`]); without one its facts stay in Other.
const SECTIONS: [(&str, Pick); 11] = [
    ("BIOS and board", board),
    ("CPU", cpu),
    ("Memory", memory),
    ("GPU", gpu),
    ("Display", facts_only),
    ("Storage", storage),
    ("Network", network),
    (sensors::BATTERY_GROUP, facts_only),
    ("Cooling", cooling),
    ("OS", facts_only),
    ("Other", facts_only),
];

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    let (model, profile) = (&app.model, &app.profile);
    ui.heading("Components");
    let groups = match &model.inventory {
        None => {
            // LE-28: while not connected, the wording of every page.
            let text = if model.is_connected() {
                "Waiting for the inventory".to_owned()
            } else {
                crate::ui::app::not_connected_text(&model.connection, "Components")
                    .unwrap_or_else(|| crate::ui::app::CONNECTING.to_owned())
            };
            widgets::named_value(ui, "Inventory", &text, false);
            Vec::new()
        }
        Some(None) => {
            widgets::named_value(
                ui,
                "Inventory",
                "No inventory snapshot yet (the service takes one at start and then hourly)",
                false,
            );
            Vec::new()
        }
        Some(Some(snapshot)) => {
            widgets::named_value(
                ui,
                "Inventory taken",
                &format!("Inventory taken {}", profile.date_time(snapshot.taken_at)),
                false,
            );
            let items: Vec<(String, String)> = snapshot
                .items
                .iter()
                .map(|i| (i.key.as_str().to_owned(), i.value.clone()))
                .collect();
            sensors::inventory_groups(profile, &items)
        }
    };
    ui.add_space(8.0);
    let devices = DeviceNames::from_snapshot(model.inventory.as_ref().and_then(Option::as_ref));
    for (title, pick) in SECTIONS {
        let facts: &[InventoryRow] = groups
            .iter()
            .find(|(g, _)| *g == title)
            .map_or(&[], |(_, rows)| rows.as_slice());
        let mut live: Vec<&SeriesInfo> = model
            .series
            .values()
            .filter(|s| pick(s) && shown(model, s))
            .collect();
        // H2-02: the discrete GPU's values come before the integrated GPU's, whatever their names sort to.
        let rank = |s: &SeriesInfo| {
            now::pci_id(s.desc.key.entity.as_str())
                .filter(|_| s.domain == Domain::Gpu)
                .map_or(0, |pci| devices.gpu_rank(&pci))
        };
        // LC-02: numbers in labels in their order ("temp2" before "temp10").
        live.sort_by(|a, b| {
            rank(a)
                .cmp(&rank(b))
                .then_with(|| natural_cmp(&a.entity_label, &b.entity_label))
                .then_with(|| natural_cmp(&a.metric_label, &b.metric_label))
        });
        // DEC-166 (BC-2750): the rows of an off source without a recent value are one weak line per source, not a
        // dash per row.
        let (off_rows, live): (Vec<&SeriesInfo>, Vec<&SeriesInfo>) =
            live.into_iter().partition(|s| {
                !model.recently_valid(s.id)
                    && crate::ui::off::is_off(model, s.desc.key.source.as_str())
            });
        let mut off_ids: Vec<&str> = Vec::new();
        for s in &off_rows {
            let id = s.desc.key.source.as_str();
            if !off_ids.contains(&id) {
                off_ids.push(id);
            }
        }
        if facts.is_empty() && live.is_empty() && off_ids.is_empty() {
            continue;
        }
        // LC-02 (LUI-20, as on Now): the board inputs without a name in the board's profile are not checked; they
        // wait, collapsed, under their own heading.
        let (unnamed, live): (Vec<&SeriesInfo>, Vec<&SeriesInfo>) = live
            .into_iter()
            .partition(|s| s.domain == Domain::Board && s.is_unnamed_board_input());
        widgets::card(ui, title, |ui| {
            sensors::inventory_rows(ui, facts);
            if title == "Storage" {
                drive_health(ui, model, profile, &live);
            }
            if !live.is_empty() || !unnamed.is_empty() || !off_ids.is_empty() {
                if !facts.is_empty() {
                    ui.add_space(6.0);
                }
                ui.label(RichText::new("Live values").strong());
            }
            for id in &off_ids {
                let text = crate::ui::off::short_sentence(id);
                let name = format!("{title}: {id} off");
                let r = ui.add(egui::Label::new(RichText::new(&text).weak()).wrap());
                r.widget_info(|| {
                    let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &name);
                    info.current_text_value = Some(text.clone());
                    info
                });
            }
            if !live.is_empty() {
                live_table(ui, model, profile, title, &live);
            }
            if !unnamed.is_empty() {
                egui::CollapsingHeader::new(now::UNIDENTIFIED_INPUTS)
                    .id_salt(("components-unidentified", title))
                    .default_open(false)
                    .show(ui, |ui| {
                        live_table(
                            ui,
                            model,
                            profile,
                            &format!("{title}-unidentified"),
                            &unnamed,
                        );
                    });
            }
        });
        ui.add_space(8.0);
    }
}

/// Whether a live series has a row, by the rules of Now: not a board input that read exactly 0 over its 15 minutes
/// (BC-286: unconnected, LC-02), and not a series the service collects nothing for now (BC-2000: a drive removed
/// since, whose rows were dashes).
fn shown(model: &Model, s: &SeriesInfo) -> bool {
    !model.is_unconnected(s) && !model.not_collected(s)
}

/// `a` against `b` with their runs of digits compared as numbers, so that "Board temp2" comes before "Board temp10";
/// the rest compares as text.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let digits = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut run = String::new();
                    while let Some(c) = it.next_if(char::is_ascii_digit) {
                        run.push(c);
                    }
                    run
                };
                let (x, y) = (digits(&mut a), digits(&mut b));
                let (tx, ty) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                let order = tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

/// The drives' health, one line each (UIR-44): a non-zero NVMe critical warning, and any lifetime error counter that
/// grew over the 15 minutes; a drive that reports health and shows none of them says so, in neutral.
fn drive_health(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile, live: &[&SeriesInfo]) {
    let mut entities: Vec<(&str, &str)> = Vec::new();
    for s in live {
        let entity = s.desc.key.entity.as_str();
        if !entities.iter().any(|(e, _)| *e == entity) {
            entities.push((entity, s.entity_label.as_str()));
        }
    }
    for (entity, label) in entities {
        let of_drive = || live.iter().filter(|s| s.desc.key.entity.as_str() == entity);
        let mut problems: Vec<String> = Vec::new();
        let mut tone: Option<Tone> = None;
        let mut reports = false;
        for s in of_drive() {
            if let Some(t) = now::health_tone(model, s) {
                tone = Some(tone.map_or(t, |old| if t == Tone::Failure { t } else { old }));
                let value = model.last_value(s.id).unwrap_or(0.0);
                let problem = health_problem(profile, s, value, t);
                // The warning itself first, then the values it explains.
                if s.metric() == "disk.critical_warning" {
                    problems.insert(0, problem);
                } else {
                    problems.push(problem);
                }
            }
            if matches!(
                s.metric(),
                "disk.critical_warning" | "disk.wear" | "disk.spare"
            ) {
                reports = true;
            }
            if let Some(fault) = now::lifetime_count(s) {
                reports = true;
                let grew = now::count_growth(model, s).filter(|g| g.is_finite() && *g > 0.0);
                if let (true, Some(g)) = (fault, grew) {
                    tone.get_or_insert(Tone::Attention);
                    problems.push(format!(
                        "{} grew by {} {}",
                        s.metric_label,
                        value_text(g),
                        now::ring_span_words(model, profile)
                    ));
                }
            }
        }
        if !reports {
            continue;
        }
        // LE-23: the visible text starts with the drive; two drives read the same line, named in the accessible
        // name only.
        let text = if problems.is_empty() {
            format!(
                "{label}: no warning, and no growth of the error counters {}",
                now::ring_span_words(model, profile)
            )
        } else {
            format!("{label}: {}", problems.join("; "))
        };
        ui.horizontal_wrapped(|ui| {
            if let Some(t) = tone {
                widgets::dot(ui, t.colour(ui));
            }
            widgets::named_value(ui, &format!("Health of {label}"), &text, false);
        });
    }
}

/// One health finding in words (H2-01): the critical warning as the warnings it names, with the advice to back up
/// the drive when its reliability is lost; any other value (the available spare) through the unit's own format, so
/// that 5 % does not read "0".
fn health_problem(profile: &FormatProfile, s: &SeriesInfo, value: f64, tone: Tone) -> String {
    let text = profile.quantity(s.desc.unit, s.metric(), value);
    if s.metric() == "disk.critical_warning" && tone == Tone::Failure {
        format!("{}: {text}; back up the drive now", s.metric_label)
    } else {
        format!("{}: {text}", s.metric_label)
    }
}

/// A count in words, without a fraction.
fn value_text(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.0}")
    } else {
        "\u{2013}".to_owned()
    }
}

/// The most characters a value column of the live tables is sized for (LC-10): "1 533 790 /s" fits; a longer text
/// (an absurd reading) is cut with an ellipsis, in full in the cell's accessible value.
const VALUE_CHARS: usize = 16;

/// The width of the value columns of a live table (LC-10, BC-2001): the widest ordinary text of their units
/// (BC-600), the headings, and the widest value, minimum and maximum the table shows, up to [`VALUE_CHARS`]
/// characters; never narrower than in an earlier frame, so that the columns grow to a large reading once and do
/// not move with every value.
fn value_column_width(
    ui: &egui::Ui,
    profile: &FormatProfile,
    section: &str,
    series: &[&SeriesInfo],
    texts: &[[String; 3]],
) -> f32 {
    let cap = widgets::live::texts_width(ui, ["0".repeat(VALUE_CHARS)]);
    let measured = series
        .iter()
        .map(|s| widgets::live::unit_width(ui, profile, s.desc.unit, s.metric()))
        .fold(0.0, f32::max)
        .max(widgets::live::texts_width(
            ui,
            ["Value", now::RING_HEADINGS[0], now::RING_HEADINGS[1]],
        ))
        .max(widgets::live::texts_width(ui, texts.iter().flatten()).min(cap));
    let id = egui::Id::new(("components-live-width", section));
    ui.data_mut(|d| {
        let width = d.get_temp::<f32>(id).unwrap_or(0.0).max(measured);
        d.insert_temp(id, width);
        width
    })
}

/// The space between two columns of a live table, in points.
const COLUMN_GAP: f32 = 12.0;

/// The most of a name the live tables keep the Min and Max columns for (LV-05): a longer name is cut rather than
/// dropping the ranges at a width where the ordinary names fit (about 40 characters).
const NAME_ROOM: f32 = 280.0;

/// The table of live values: name, latest value, 15-minute minimum and maximum, in fixed-width cells that end at one
/// edge with their headings (BC-600, CPU-UI-1), as wide as the values they show (LC-10). A value that is not a finite
/// number is a dash.
fn live_table(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    section: &str,
    series: &[&SeriesInfo],
) {
    // The latest value, the minimum and the maximum of each row, as shown.
    let texts: Vec<[String; 3]> = series
        .iter()
        .map(|s| {
            let text = |v: Option<f64>| {
                v.filter(|v| v.is_finite()).map_or_else(
                    || "\u{2013}".to_owned(),
                    |v| profile.quantity(s.desc.unit, s.metric(), v),
                )
            };
            // As on Now: a state code and a process id have no minimum or maximum (LV-09, BC-2853).
            let ranged =
                |v: Option<f64>| v.filter(|v| crate::ui::format::has_range(s.metric(), *v));
            let stats = model.ring_stats(s.id);
            [
                text(model.last_value(s.id)),
                text(ranged(stats.map(|r| r.min))),
                text(ranged(stats.map(|r| r.max))),
            ]
        })
        .collect();
    let width = value_column_width(ui, profile, section, series, &texts);
    // LV-05 (the user's pick B, BC-2851): the Min and Max columns are kept while the names fit beside them (up to
    // [`NAME_ROOM`] points of them); below that width they are dropped, the range moving to the name's hover text.
    // The name column takes what the value columns leave; a name that still does not fit is cut with an ellipsis
    // (in full in the hover text), so that the table never runs past the page.
    let room = ui.available_width();
    let widest = widgets::live::texts_width(ui, series.iter().map(|s| s.caption())).min(NAME_ROOM);
    let ranges = widest + 3.0 * (width + COLUMN_GAP) + 8.0 <= room;
    let values = if ranges { 3.0 } else { 1.0 };
    let name_width = (room - values * (width + COLUMN_GAP) - 8.0).max(40.0);
    egui::Grid::new(("components-live", section))
        .num_columns(if ranges { 4 } else { 2 })
        .striped(true)
        .spacing([COLUMN_GAP, 2.0])
        .show(ui, |ui| {
            ui.label(RichText::new("Name").strong());
            widgets::live::head(ui, "Value", width);
            for (i, heading) in now::RING_HEADINGS.iter().enumerate().filter(|_| ranges) {
                let hover = now::ring_hover(model, profile, i).unwrap_or_default();
                widgets::live::head(ui, heading, width)
                    .on_hover_text(hover.replace("value", "reading"));
            }
            ui.end_row();
            for (s, [value, min, max]) in series.iter().zip(&texts) {
                let caption = s.caption();
                let hover = match now::ring_text(model, profile, s).filter(|_| !ranges) {
                    Some(range) => format!("{caption}\n{range}"),
                    None => caption.clone(),
                };
                ui.scope(|ui| {
                    ui.set_max_width(name_width);
                    ui.add(egui::Label::new(&caption).truncate())
                        .on_hover_text(&hover);
                });
                widgets::live::cell(ui, width, |ui| match now::health_tone(model, s) {
                    Some(tone) => {
                        let r = ui.label(RichText::new(value).color(tone.colour(ui)));
                        r.widget_info(|| {
                            let mut info =
                                egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &caption);
                            info.current_text_value = Some(value.clone());
                            info
                        });
                    }
                    None => {
                        widgets::named_value(ui, &caption, value, false);
                    }
                });
                for (name, shown) in now::ring_names(&caption)
                    .into_iter()
                    .zip([min, max])
                    .filter(|_| ranges)
                {
                    widgets::live::cell(ui, width, |ui| {
                        widgets::named_value(ui, &name, shown, false)
                    });
                }
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::natural_cmp;
    use std::cmp::Ordering;

    /// DEC-168: every group the inventory rows can fall in has a card, so that no fact disappears from the page (a
    /// group without a section was not drawn at all).
    #[test]
    fn every_inventory_group_has_a_card() {
        use crate::ui::pages::sensors::{BATTERY_GROUP, GROUPS};
        let titles: Vec<&str> = super::SECTIONS.iter().map(|(t, _)| *t).collect();
        for group in GROUPS.iter().map(|g| g.0).chain([BATTERY_GROUP, "Other"]) {
            assert!(titles.contains(&group), "{group} has no card");
        }
    }

    /// LC-02: the board inputs read in their numbers' order.
    #[test]
    fn numbers_in_labels_compare_as_numbers() {
        let mut labels = vec![
            "Board vin10",
            "Board temp15",
            "Board temp2 (VRM MOS)",
            "Board vin2 (CPU SoC)",
            "Board temp0 (CPU)",
            "Board vin1 (+5 V)",
        ];
        labels.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            labels,
            [
                "Board temp0 (CPU)",
                "Board temp2 (VRM MOS)",
                "Board temp15",
                "Board vin1 (+5 V)",
                "Board vin2 (CPU SoC)",
                "Board vin10",
            ]
        );
        assert_eq!(natural_cmp("a07", "a7"), Ordering::Equal);
        assert_eq!(natural_cmp("", "a"), Ordering::Less);
        assert_eq!(
            natural_cmp("99999999999999999999999", "1"),
            Ordering::Greater
        );
    }
}
