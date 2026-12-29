//! Components (docs/design/ui.md section 3.6; DEC-212, DEC-134 P6 B, UIR-44): the one page about the hardware. A
//! summary line on top ("9 components · Perfy reads 7 fully · BIOS and board partial"), then one compact row per
//! component in the order of the inventory groups (BIOS and board, CPU, Memory, GPU, Display, Frame timing, Storage,
//! Network, Battery, Cooling, OS, Other), closed by default (layout L1, the Advice page's pattern, DEC-210): its icon,
//! name, the device the inventory names, two or three key live values (the rules of Now, LC-02) and its support chip
//! (Supported, Partial, Not supported, Off, Not checked; `ui::support`, DEC-151); a component with a limitation shows
//! its one-line reason under the row. A row opens in place to three sections: Details (the inventory facts of its
//! group), Live values (the latest value and the 15-minute minimum and maximum, LV-05, LV-09, LC-10, with the drives'
//! health) and What Perfy reads (`reads`: the support lines, the sources, the vendor runtimes and drivers, the sources
//! that differ). Which rows are open is kept in ui.toml (`[sections] component_<key>`). The Hardware support card's
//! "Copy the report", invitation and "Save the report" close the page (`pages::support::report_card`).
//!
//! Frame timing (PresentMon) is a row of its own, after Display: it is not an inventory group, but the support
//! assessment judges it as a component with its own state and limitation, and Now's Hardware support line names it
//! ("Frame timing partial"), so its row is where that line leads.
//!
//! Everything is on the wire already (the inventory, the status and the live series): no collector or wire change.
//! The page draws with no connection, no inventory, no status, no series, unknown source codes and any value (a dash
//! for a value that is not a finite number).

mod reads;
mod row;
mod values;

pub use reads::{
    SHOW_IN_SOURCES, check_again_name, checking_name, link_name, off_prefix, reason_name,
    status_name,
};
pub use row::{button_name, limitation_name, values_name, why_name};

use crate::ui::app::{App, Page};
use crate::ui::device_names::DeviceNames;
use crate::ui::format::FormatProfile;
use crate::ui::icons;
use crate::ui::kit;
use crate::ui::model::{Domain, Model, SeriesInfo};
use crate::ui::pages::now;
use crate::ui::pages::sensors::{self, InventoryRow};
use crate::ui::support::{self, Component, State};
use crate::ui::tone::Tone;
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use std::borrow::Cow;
use std::collections::BTreeMap;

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

/// The frame rate and frame times of the game in the foreground (PresentMon).
fn frames(s: &SeriesInfo) -> bool {
    s.domain == Domain::Frames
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

/// One component of the page.
pub struct Section {
    /// Its name: an inventory group, "Frame timing" or "Cooling".
    pub title: &'static str,
    /// Its key in ui.toml's `[sections]` (`component_<key>`).
    pub key: &'static str,
    glyph: char,
    pick: Pick,
    /// The component of the support assessment it shows; `None` for Display, OS and Other.
    pub support: Option<Component>,
}

const fn section(
    title: &'static str,
    key: &'static str,
    glyph: char,
    pick: Pick,
    support: Option<Component>,
) -> Section {
    Section {
        title,
        key,
        glyph,
        pick,
        support,
    }
}

/// The components, in page order. Battery has facts only (DEC-168: its series stay in Measurements, its charge is
/// the row's key value), and only on a computer with a battery ([`sensors::has_battery`]); without one its facts
/// stay in Other.
pub const SECTIONS: [Section; 12] = [
    section(
        "BIOS and board",
        "bios_and_board",
        icons::CIRCUIT_BOARD,
        board,
        Some(Component::Board),
    ),
    section("CPU", "cpu", icons::CPU, cpu, Some(Component::Cpu)),
    section(
        "Memory",
        "memory",
        icons::MEMORY_STICK,
        memory,
        Some(Component::Memory),
    ),
    section("GPU", "gpu", icons::MICROCHIP, gpu, Some(Component::Gpu)),
    section("Display", "display", icons::MONITOR, facts_only, None),
    section(
        "Frame timing",
        "frame_timing",
        icons::TIMER,
        frames,
        Some(Component::Frames),
    ),
    section(
        "Storage",
        "storage",
        icons::HARD_DRIVE,
        storage,
        Some(Component::Storage),
    ),
    section(
        "Network",
        "network",
        icons::NETWORK,
        network,
        Some(Component::Network),
    ),
    section(
        sensors::BATTERY_GROUP,
        "battery",
        icons::BATTERY,
        facts_only,
        Some(Component::Battery),
    ),
    section(
        "Cooling",
        "cooling",
        icons::FAN,
        cooling,
        Some(Component::Cooler),
    ),
    section("OS", "os", icons::APP_WINDOW, facts_only, None),
    section("Other", "other", icons::BOXES, facts_only, None),
];

/// The section of the support component `c`.
pub fn section_of(c: Component) -> Option<&'static Section> {
    SECTIONS.iter().find(|s| s.support == Some(c))
}

/// The ui.toml key of a row's open state in `[sections]`: `component_cpu`.
pub fn open_key(section: &Section) -> String {
    format!("component_{}", section.key)
}

/// The accessible name of the summary line.
pub const SUMMARY: &str = "Components summary";

/// Where a request to show the page asks it to scroll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The row itself.
    Row,
    /// Its What Perfy reads section.
    Reads,
}

/// The key of a request to scroll to a row or its What Perfy reads section.
fn scroll_id() -> egui::Id {
    egui::Id::unique("perfy-components-scroll")
}

/// Shows Components with the rows of `open` open, scrolled to `focus` at `part` (Now's Hardware support line, the
/// off notice). The rows are stored open, as a click on them would.
pub fn reveal(
    ctx: &egui::Context,
    app: &mut App,
    open: &[Component],
    focus: Component,
    part: Part,
) {
    for c in open.iter().chain(std::iter::once(&focus)) {
        if let Some(s) = section_of(*c) {
            app.section_record(&open_key(s), true);
        }
    }
    app.save_prefs();
    app.page = Page::Components;
    ctx.data_mut(|d| d.insert_temp(scroll_id(), Some((focus, part))));
}

/// Shows Components at the component(s) Perfy reads through source `id`, with What Perfy reads open on its home
/// component (DEC-166, DEC-212: Now's off notice): PawnIO opens BIOS and board and every component whose rule asks it
/// (the CPU and the memory where it reads them), the Ryzen Master SDK the CPU.
pub fn reveal_source(ctx: &egui::Context, app: &mut App, id: &str) {
    let assessed = app.model.support();
    let users: Vec<Component> = assessed
        .rows
        .iter()
        .filter(|r| r.sources.iter().any(|s| s == id))
        .map(|r| r.component)
        .collect();
    let focus = support::home(id)
        .or_else(|| users.first().copied())
        .unwrap_or(Component::Cpu);
    reveal(ctx, app, &users, focus, Part::Reads);
}

/// The summary line: "9 components · Perfy reads 7 fully · BIOS and board partial · off: Cooling"; the count is of the
/// rows with a support state other than None (no such device); "Not checked now: CPU, ..." when nothing could be
/// checked.
pub fn summary(rows: &[(&Section, Option<&support::Row>)]) -> String {
    let judged: Vec<(&Section, &support::Row)> = rows
        .iter()
        .filter_map(|(s, r)| r.map(|r| (*s, r)))
        .filter(|(_, r)| r.state != State::Absent)
        .collect();
    let named = |state: State| -> Vec<&str> {
        judged
            .iter()
            .filter(|(_, r)| r.state == state)
            .map(|(s, _)| s.title)
            .collect()
    };
    if !judged.is_empty() && judged.iter().all(|(_, r)| r.state == State::NotChecked) {
        return format!("Not checked now: {}", named(State::NotChecked).join(", "));
    }
    let mut parts = vec![
        format!(
            "{} {}",
            judged.len(),
            if judged.len() == 1 {
                "component"
            } else {
                "components"
            }
        ),
        format!(
            "Perfy reads {} fully",
            judged
                .iter()
                .filter(|(_, r)| r.state == State::Supported)
                .count()
        ),
    ];
    for (s, r) in &judged {
        if r.state.is_limit() {
            parts.push(format!(
                "{} {}",
                s.title,
                r.state.word().to_ascii_lowercase()
            ));
        }
    }
    for (state, label) in [(State::Off, "off"), (State::NotChecked, "not checked now")] {
        let names = named(state);
        if !names.is_empty() {
            parts.push(format!("{label}: {}", names.join(", ")));
        }
    }
    parts.join(" \u{b7} ")
}

/// The chip of a support state: Partial and Not supported in the warning tone (only they draw attention), the others
/// neutral; none for None (no such device).
pub fn chip(state: State) -> Option<(&'static str, kit::Tone)> {
    match state {
        State::Absent => None,
        State::Partial | State::NotSupported => Some((state.word(), kit::Tone::Warn)),
        State::Supported | State::Off | State::NotChecked => {
            Some((state.word(), kit::Tone::Neutral))
        }
    }
}

/// The one-line reason under a row: the first limitation line of a Partial or Not supported component, the first
/// off line of an Off one, why a Not checked one cannot be judged now, beside what the row shows (`shows_a_value`:
/// whether that holds a current value; item 623, R-B-15; `None` when nothing says why, and while the row is `open`,
/// whose first line says it); `None` otherwise.
pub fn reason(
    row: &support::Row,
    open: bool,
    shows_a_value: impl FnOnce() -> bool,
) -> Option<row::Reason<'_>> {
    let title = row.component.title();
    let line = |kept: fn(support::LineKind) -> bool| {
        row.lines
            .iter()
            .find(|l| kept(l.kind))
            .map(|l| Cow::Borrowed(l.text.as_str()))
    };
    match row.state {
        State::Partial | State::NotSupported => {
            line(support::LineKind::is_limit).map(|text| row::Reason {
                text,
                limit: true,
                name: limitation_name(title),
            })
        }
        State::Off => line(|k| k == support::LineKind::Off).map(|text| row::Reason {
            text,
            limit: false,
            name: limitation_name(title),
        }),
        State::NotChecked if !open => row.why_not_checked.as_ref().map(|why| row::Reason {
            text: Cow::Owned(why.text(shows_a_value())),
            limit: false,
            name: why_name(title),
        }),
        State::NotChecked | State::Supported | State::Absent => None,
    }
}

/// The device a row names: the support assessment's, else the inventory's display or Windows edition.
fn device(
    section: &Section,
    srow: Option<&support::Row>,
    facts: Option<&BTreeMap<String, String>>,
) -> String {
    if let Some(r) = srow.filter(|r| !r.device.is_empty()) {
        return r.device.clone();
    }
    let fact = |key: &str| crate::ui::facts::fact(facts, key).map(str::to_owned);
    let text = match section.title {
        "Display" => fact("display.0.name"),
        "OS" => os_name(
            fact("os.edition").as_deref(),
            fact("os.version").as_deref(),
            fact("os.build").as_deref(),
        ),
        _ => None,
    };
    text.map(|t| perfy_model::sanitize::text(&t, 120))
        .unwrap_or_default()
}

/// The name Windows shows for the registry's edition id (`EditionID`, inventory `os.edition`): "Pro" for
/// `Professional`, "Home" for `Core`; an id not listed is shown as it is.
fn edition_name(id: &str) -> &str {
    match id {
        "Core" => "Home",
        "CoreSingleLanguage" => "Home Single Language",
        "CoreCountrySpecific" => "Home China",
        "Professional" => "Pro",
        "ProfessionalEducation" => "Pro Education",
        "ProfessionalWorkstation" => "Pro for Workstations",
        "Education" => "Education",
        "Enterprise" => "Enterprise",
        "EnterpriseS" => "Enterprise LTSC",
        "IoTEnterprise" => "IoT Enterprise",
        "IoTEnterpriseS" => "IoT Enterprise LTSC",
        other => other,
    }
}

/// The name of a Windows Server edition from its edition id after `Server`: "Datacenter" for `ServerDatacenter`,
/// "Standard Evaluation" for `ServerStandardEval`; another id is shown as it is.
fn server_edition_name(rest: &str) -> &str {
    match rest {
        "DatacenterEval" => "Datacenter Evaluation",
        "StandardEval" => "Standard Evaluation",
        "DatacenterCor" => "Datacenter (Server Core)",
        "StandardCor" => "Standard (Server Core)",
        "Azure" | "AzureEdition" => "Datacenter: Azure Edition",
        other => other,
    }
}

/// The OS row's device as Windows names it (item 623, R-B-16): "Windows 11 Pro, version 26H2", from the edition id,
/// the display version and the build (Windows 11 from build 22000; the registry's `ProductName` says "Windows 10" on
/// Windows 11, so it is not read). Before, the row showed the registry's id, "Professional 26H2". Review 623: an
/// edition id that starts with `Server` is Windows Server, whatever its build ("Windows Server Datacenter, version
/// 24H2"; Windows Server 2025 shares build 26100 with Windows 11); its year is not named, since the build alone does
/// not say it. `None` without an edition and a version.
pub fn os_name(
    edition: Option<&str>,
    version: Option<&str>,
    build: Option<&str>,
) -> Option<String> {
    let major = build
        .and_then(|b| b.split('.').next())
        .and_then(|b| b.parse::<u32>().ok());
    let server = edition.and_then(|e| e.strip_prefix("Server"));
    let product = match (server, major) {
        (Some(_), _) => "Windows Server",
        (None, Some(b)) if b >= 22_000 => "Windows 11",
        (None, Some(_)) => "Windows 10",
        (None, None) => "Windows",
    };
    let edition = match server {
        Some(rest) => Some(server_edition_name(rest)).filter(|e| !e.is_empty()),
        None => edition.map(edition_name),
    };
    match (edition, version) {
        (Some(e), Some(v)) => Some(format!("{product} {e}, version {v}")),
        (Some(e), None) => Some(format!("{product} {e}")),
        (None, Some(v)) => Some(format!("{product}, version {v}")),
        (None, None) => None,
    }
}

/// The accessible name of a row's device: the support card's (`CPU hardware`), else `<name> device`.
fn device_name(section: &Section) -> String {
    match section.support {
        Some(c) => crate::ui::pages::support::device_name(c),
        None => format!("{} device", section.title),
    }
}

/// The text of a row's open Details without inventory facts.
pub const NO_FACTS: &str = "The inventory lists nothing for this component.";

/// The accessible name of the Storage details' line on drives of one model ([`unmatched_text`]).
pub const UNMATCHED_NAME: &str = "Storage drives of one model";

/// The line under the Storage details for drives of one model that the inventory lists with their letters while
/// every other page numbers them by the catalogue (BC-3041, review m1): "Which of Fixture SSD 2TB #1 and #2 holds
/// which drive letters is not known: the inventory reads no serial number." The Details' "Disk 1" and "Disk 2" are
/// the inventory's own rows, ordered by their letters, and cannot be matched to the numbers; the line says so rather
/// than giving the rows the numbers by guess. `None` without such a model.
pub fn unmatched_text(devices: &DeviceNames) -> Option<String> {
    let lines: Vec<String> = devices
        .unmatched_drives()
        .into_iter()
        .map(|(model, numbers)| {
            let marks: Vec<String> = numbers.iter().map(|n| format!("#{n}")).collect();
            let listed = match marks.split_last() {
                Some((last, rest)) if !rest.is_empty() => {
                    format!("{} and {last}", rest.join(", "))
                }
                _ => marks.join(""),
            };
            format!(
                "Which of {model} {listed} holds which drive letters is not known: the inventory reads no serial \
                 number."
            )
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// The text of a row's open Live values without any.
pub const NO_VALUES: &str = "No live values.";

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    ui.heading("Components");
    // The vendor runtimes and the PawnIO device under What Perfy reads (DEC-212).
    let checking = sensors::local_checks(ui.ctx(), app);
    let scroll: Option<(Component, Part)> = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<Option<(Component, Part)>>(scroll_id()))
        .flatten();
    let (toggled, asked) = list(ui, app, checking, scroll);
    ui.add_space(8.0);
    crate::ui::pages::support::report_card(ui, app);
    for key in toggled {
        let open = app.view.sections.get(&key).copied().unwrap_or(false);
        app.section_record(&key, !open);
        app.save_prefs();
    }
    reads::apply(ui, app, asked);
}

/// The inventory line, the summary and the rows; returns the keys of the rows clicked and what a click in an open
/// row asked.
fn list(
    ui: &mut egui::Ui,
    app: &App,
    checking: bool,
    scroll: Option<(Component, Part)>,
) -> (Vec<String>, reads::Asked) {
    let model = &app.model;
    let assessed = model.support();
    let groups = inventory_line(ui, model, &app.profile);
    if !model.is_connected() {
        ui.label(
            RichText::new(crate::ui::pages::support::disconnected_line(
                model.status.is_some(),
            ))
            .weak(),
        );
    }
    // The rows drawn: a component with facts, values or a support state other than None. The battery is the
    // exception: without its facts (DEC-168: `battery.count` above 0) a battery Perfy could not check is no row,
    // since a desktop has none.
    let devices = model.device_names();
    let mut drawn: Vec<Drawn<'_>> = Vec::new();
    for section in &SECTIONS {
        let facts: Vec<InventoryRow> = groups
            .iter()
            .find(|(g, _)| *g == section.title)
            .map_or_else(Vec::new, |(_, rows)| rows.clone());
        let series = live_series(model, &devices, section.pick);
        let srow = section.support.and_then(|c| assessed.row(c));
        let present = srow.is_some_and(|r| {
            r.state != State::Absent
                && !(r.component == Component::Battery && r.state == State::NotChecked)
        });
        if facts.is_empty() && series.is_empty() && !present {
            continue;
        }
        drawn.push(Drawn {
            section,
            facts,
            series,
            srow,
        });
    }
    let rows: Vec<(&Section, Option<&support::Row>)> =
        drawn.iter().map(|d| (d.section, d.srow)).collect();
    widgets::named_value(ui, SUMMARY, &summary(&rows), false);
    ui.add_space(8.0);
    // DEC-157: the lesson of Know your PC behind each component with something to explain.
    let inputs = crate::ui::pages::learn::Inputs::of(app);
    let machine = inputs.machine();
    let lessons = crate::ui::learn::catalogue();
    let why: BTreeMap<Component, String> = assessed
        .rows
        .iter()
        .filter(|r| support::explains(r))
        .filter_map(|r| {
            let lesson = lessons.for_support(&machine, r.component.key())?;
            Some((r.component, lesson.id.clone()))
        })
        .collect();
    let facts = model
        .inventory
        .as_ref()
        .and_then(Option::as_ref)
        .map(crate::ui::facts::from_snapshot);
    // Item 515: the key values read the tiles of Now's strip, kept from one pass to the next (`now::KeptStrip`) and
    // taken once for all the rows: built again when what they read changes, not at each pass for each row with live
    // values. While the window shows no live values every values line is a dash, read from no tile.
    let strip = model.live_values_shown().then(|| {
        app.now_strip
            .get(model, &app.profile, &app.view.power, &app.now_power)
    });
    let tiles: &[(Domain, widgets::tile::Tile)] = strip.as_ref().map_or(&[], |s| &s.tiles);
    let mut toggled: Vec<String> = Vec::new();
    let mut asked = reads::Asked::default();
    kit::card(ui, None, |ui| {
        for d in &drawn {
            let key = open_key(d.section);
            let open = app.view.sections.get(&key).copied().unwrap_or(false);
            let device = device(d.section, d.srow, facts.as_ref());
            let values = values::key_values(model, &app.profile, d.section.title, tiles);
            let chip = d.srow.and_then(|r| {
                chip(r.state).map(|(word, tone)| row::Chip {
                    word,
                    tone,
                    name: crate::ui::pages::support::state_name(r.component),
                })
            });
            let top = ui.cursor().top();
            let response = row::row(
                ui,
                &row::Row {
                    title: d.section.title,
                    glyph: d.section.glyph,
                    device: (&device, device_name(d.section)),
                    values: values.as_deref(),
                    chip,
                    reason: d.srow.and_then(|r| {
                        reason(r, open, || {
                            values::shows_a_value(model, d.section.title, &d.series)
                        })
                    }),
                },
                open,
            );
            if response.clicked() {
                toggled.push(key.clone());
            }
            let focus = scroll
                .filter(|(c, _)| d.section.support == Some(*c))
                .map(|(_, part)| part);
            if open {
                let lesson = d
                    .srow
                    .and_then(|r| why.get(&r.component))
                    .map(String::as_str);
                let reads_top = content(ui, app, d, lesson, checking, &mut asked);
                if focus == Some(Part::Reads) {
                    let rect = egui::Rect::from_x_y_ranges(
                        ui.max_rect().x_range(),
                        reads_top..=ui.cursor().top().min(reads_top + 200.0),
                    );
                    ui.scroll_to_rect(rect, Some(egui::Align::TOP));
                }
            }
            if focus == Some(Part::Row) {
                let rect = egui::Rect::from_x_y_ranges(
                    ui.max_rect().x_range(),
                    top..=ui.cursor().top().min(top + 200.0),
                );
                ui.scroll_to_rect(rect, Some(egui::Align::TOP));
            }
        }
    });
    (toggled, asked)
}

/// A row to draw and what it shows.
struct Drawn<'a> {
    section: &'a Section,
    facts: Vec<InventoryRow>,
    series: Vec<&'a SeriesInfo>,
    srow: Option<&'a support::Row>,
}

/// The inventory's state under the heading ("Inventory taken ...", or what the page waits for), and its groups.
fn inventory_line(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
) -> Vec<(&'static str, Vec<InventoryRow>)> {
    match &*model.inventory {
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
            // BC-3041: the adapters numbered as the live values below and every other page number them.
            sensors::inventory_groups_with(profile, &items, model.adapter_order())
        }
    }
}

/// The live series of a component that have a row, in order: the discrete GPU's before the integrated GPU's
/// (H2-02), then by their labels with numbers compared as numbers (LC-02).
fn live_series<'a>(model: &'a Model, devices: &DeviceNames, pick: Pick) -> Vec<&'a SeriesInfo> {
    let mut live: Vec<&SeriesInfo> = model
        .series
        .values()
        .filter(|s| pick(s) && shown(model, s))
        .collect();
    let rank = |s: &SeriesInfo| {
        now::pci_id(s.desc.key.entity.as_str())
            .filter(|_| s.domain == Domain::Gpu)
            .map_or(0, |pci| devices.gpu_rank(&pci))
    };
    live.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| natural_cmp(&a.entity_label, &b.entity_label))
            .then_with(|| natural_cmp(&a.metric_label, &b.metric_label))
    });
    live
}

/// The open content of a row, indented under its name: Details, Live values, What Perfy reads, in this order.
/// Returns the top of the What Perfy reads heading.
fn content(
    ui: &mut egui::Ui,
    app: &App,
    d: &Drawn<'_>,
    lesson: Option<&str>,
    checking: bool,
    asked: &mut reads::Asked,
) -> f32 {
    let (model, profile) = (&app.model, &app.profile);
    let title = d.section.title;
    let indent = row::content_indent(ui);
    let mut reads_top = ui.cursor().top();
    ui.horizontal_top(|ui| {
        ui.add_space(indent);
        ui.vertical(|ui| {
            reads::heading(ui, title, "Details");
            if d.facts.is_empty() {
                ui.label(RichText::new(NO_FACTS).weak());
            } else {
                sensors::inventory_rows(ui, &d.facts);
            }
            // BC-3041 (review m1): the inventory's disks of one model cannot be matched to their numbers.
            if title == "Storage"
                && let Some(text) = unmatched_text(&model.device_names())
            {
                let weak = ui.visuals().weak_text_color();
                widgets::named_value_coloured(ui, UNMATCHED_NAME, &text, weak);
            }
            ui.add_space(6.0);
            reads::heading(ui, title, "Live values");
            live_values(ui, model, profile, title, &d.series);
            ui.add_space(6.0);
            reads_top = ui.cursor().top();
            reads::heading(ui, title, "What Perfy reads");
            let more = reads::body(ui, app, d.srow, lesson, checking);
            asked.source = asked.source.take().or(more.source);
            asked.lesson = asked.lesson.take().or(more.lesson);
            asked.check_again |= more.check_again;
        });
    });
    // The end of the open row: the next row starts under a line.
    ui.add_space(4.0);
    ui.separator();
    reads_top
}

/// The Live values of an open row: the drives' health (Storage), one weak line per source that is off (DEC-166), the
/// table of the named values, and the board's unidentified inputs collapsed under their heading (LC-02).
fn live_values(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    title: &str,
    series: &[&SeriesInfo],
) {
    // DEC-166 (BC-2750): the rows of an off source without a recent value are one weak line per source, not a dash
    // per row.
    let (off_rows, live): (Vec<&SeriesInfo>, Vec<&SeriesInfo>) = series.iter().partition(|s| {
        !model.recently_valid(s.id) && crate::ui::off::is_off(model, s.desc.key.source.as_str())
    });
    let mut off_ids: Vec<&str> = Vec::new();
    for s in &off_rows {
        let id = s.desc.key.source.as_str();
        if !off_ids.contains(&id) {
            off_ids.push(id);
        }
    }
    // LC-02 (LUI-20, as on Now): the board inputs without a name in the board's profile are not checked; they wait,
    // collapsed, under their own heading.
    let (unnamed, live): (Vec<&SeriesInfo>, Vec<&SeriesInfo>) = live
        .into_iter()
        .partition(|s| s.domain == Domain::Board && s.is_unnamed_board_input());
    if title == "Storage" {
        drive_health(ui, model, profile, &live);
    }
    if live.is_empty() && unnamed.is_empty() && off_ids.is_empty() {
        ui.label(RichText::new(NO_VALUES).weak());
        return;
    }
    for id in &off_ids {
        let text = crate::ui::off::short_sentence(id);
        let name = format!("{title}: {id} off");
        let r = ui.add(egui::Label::new(RichText::new(&text).weak()).wrap());
        r.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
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
}

/// Whether a live series has a row, by the rules of Now: not a board input that read exactly 0 over its 15 minutes
/// (BC-286: unconnected, LC-02), and not a series the service collects nothing for now (BC-2000: a drive removed
/// since, whose rows were dashes).
fn shown(model: &Model, s: &SeriesInfo) -> bool {
    !model.is_unconnected(s) && !model.not_collected(s)
}

/// Whether a row shows a current value of `s`: a series that has a row ([`shown`]) with a recent value. The one test of
/// a row's key values, of its "Partly read now" and of the lines of a Degraded source (`support::degraded_values`).
pub(crate) fn current(model: &Model, s: &SeriesInfo) -> bool {
    shown(model, s) && model.recent_value(s.id).is_some_and(f64::is_finite)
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
        widgets::with_dot(ui, tone.map(|t| t.colour(ui)), |ui| {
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
/// characters and the room for the age of a value that is not current (UIR-07, BC-3074); never narrower than in an
/// earlier frame, so that the columns grow to a large reading once and do not move with every value.
fn value_column_width(
    ui: &egui::Ui,
    (model, profile): (&Model, &FormatProfile),
    section: &str,
    series: &[&SeriesInfo],
    texts: &[[String; 3]],
) -> f32 {
    let cap = widgets::live::texts_width(ui, ["0".repeat(VALUE_CHARS)])
        + now::table_age_room(ui, model, profile, series.iter().copied());
    let measured = series
        .iter()
        .map(|s| widgets::live::unit_width(ui, profile, s.desc.unit, s.metric()))
        .fold(0.0, f32::max)
        .max(widgets::live::texts_width(
            ui,
            ["Value", now::RING_HEADINGS[0], now::RING_HEADINGS[1]],
        ))
        .max(widgets::live::texts_width(ui, texts.iter().flatten()).min(cap));
    let id = egui::Id::unique(("components-live-width", section));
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
    // The latest value, the minimum and the maximum of each row, as shown, and whether the value is drawn weak.
    let mut weak: Vec<bool> = Vec::with_capacity(series.len());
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
            // Item 433, as on Now: a value flagged IMPLAUSIBLE reads "implausible reading" (a dash with no reason
            // before) and its range of the valid readings before it is not shown beside it.
            let implausible = now::implausible_text(model, s);
            let ranged = |v: Option<f64>| {
                v.filter(|v| crate::ui::format::has_range(s.metric(), *v))
                    .filter(|_| implausible.is_none())
            };
            let stats = model.ring_stats(s.id);
            // UIR-07, as on Now: a value that is not current has its age and is drawn weak.
            let (value, not_current) = now::aged(
                model,
                profile,
                &[s.id],
                implausible
                    .clone()
                    .unwrap_or_else(|| text(model.last_value(s.id))),
            );
            weak.push(not_current);
            [
                value,
                text(ranged(stats.map(|r| r.min))),
                text(ranged(stats.map(|r| r.max))),
            ]
        })
        .collect();
    let width = value_column_width(ui, (model, profile), section, series, &texts);
    // LV-05 (option B, BC-2851): the Min and Max columns are kept while the names fit beside them (up to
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
            for ((s, [value, min, max]), weak) in series.iter().zip(&texts).zip(&weak) {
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
                // As on Now's rows: a value that is not current is weak before any health colour.
                let tone = now::health_tone(model, s).filter(|_| !*weak);
                widgets::live::cell(ui, width, |ui| match tone {
                    Some(tone) => {
                        let r = ui.label(RichText::new(value).color(tone.colour(ui)));
                        r.widget_info(|| {
                            let mut info =
                                egui::WidgetInfo::labeled(egui::Role::Unknown, true, &caption);
                            info.current_text_value = Some(value.clone());
                            info
                        });
                    }
                    None if *weak => {
                        let colour = ui.visuals().weak_text_color();
                        widgets::named_value_coloured(ui, &caption, value, colour);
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
    /// Item 623 (R-B-16): the OS row names Windows as Windows does, not by the registry's edition id; an id not
    /// listed is kept, and a missing build says only "Windows".
    #[test]
    fn the_os_row_names_windows_as_windows_does() {
        use super::os_name;
        assert_eq!(
            os_name(Some("Professional"), Some("26H2"), Some("26300.1000")).as_deref(),
            Some("Windows 11 Pro, version 26H2")
        );
        assert_eq!(
            os_name(Some("Core"), Some("22H2"), Some("19045")).as_deref(),
            Some("Windows 10 Home, version 22H2")
        );
        assert_eq!(
            os_name(Some("SomethingNew"), None, None).as_deref(),
            Some("Windows SomethingNew")
        );
        assert_eq!(os_name(None, None, Some("26300")), None);
    }

    /// Review 623 (R-B-16): Windows Server shares its builds with Windows 10 and 11 (Windows Server 2025 is build
    /// 26100); its edition id names it. Before, it read "Windows 11 ServerDatacenter, version 24H2".
    #[test]
    fn a_windows_server_edition_is_named_windows_server() {
        use super::os_name;
        assert_eq!(
            [
                os_name(Some("ServerDatacenter"), Some("24H2"), Some("26100.1742")),
                os_name(Some("ServerStandard"), None, Some("20348")),
                os_name(Some("ServerStandardEval"), Some("21H2"), Some("20348")),
                os_name(Some("Server"), Some("24H2"), Some("26100")),
            ],
            [
                Some("Windows Server Datacenter, version 24H2".to_owned()),
                Some("Windows Server Standard".to_owned()),
                Some("Windows Server Standard Evaluation, version 21H2".to_owned()),
                Some("Windows Server, version 24H2".to_owned()),
            ]
        );
    }

    use super::natural_cmp;
    use std::cmp::Ordering;

    /// DEC-168: every group the inventory rows can fall in has a row, so that no fact disappears from the page (a
    /// group without a section was not drawn at all); DEC-212: every component of the support assessment has one
    /// too, and the rows' keys in ui.toml are distinct bare keys.
    #[test]
    fn every_inventory_group_and_support_component_has_a_row() {
        use crate::ui::pages::sensors::{BATTERY_GROUP, GROUPS};
        let titles: Vec<&str> = super::SECTIONS.iter().map(|s| s.title).collect();
        for group in GROUPS.iter().map(|g| g.0).chain([BATTERY_GROUP, "Other"]) {
            assert!(titles.contains(&group), "{group} has no row");
        }
        for c in crate::ui::support::Component::ALL {
            assert!(super::section_of(c).is_some(), "{c:?} has no row");
        }
        let mut keys: Vec<String> = super::SECTIONS.iter().map(super::open_key).collect();
        assert!(
            keys.iter()
                .all(|k| perfy_model::toml_subset::is_bare_key(k))
        );
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), super::SECTIONS.len());
    }

    /// Item 623 (A-10, R-B-06): a component has one name, its row's title: Now's Hardware support notice, the summary
    /// and the accessible names use `Component::title`, which read "Board sensors" and "Cooler" beside the rows
    /// "BIOS and board" and "Cooling".
    #[test]
    fn each_component_is_named_by_its_row_title() {
        for c in crate::ui::support::Component::ALL {
            assert_eq!(
                super::section_of(c).map(|s| s.title),
                Some(c.title()),
                "{c:?}"
            );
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

#[cfg(test)]
mod unmatched_tests {
    use super::{DeviceNames, unmatched_text};
    use perfy_model::identity::EntityKey;

    fn key(model: &str, serial: &str) -> String {
        EntityKey::disk(model, serial)
            .expect("disk")
            .as_str()
            .to_owned()
    }

    /// BC-3041 (review m1): the Storage details' disks of one model ("Disk 1", "Disk 2", by their letters) cannot be
    /// matched to the numbers every other page gives the drives ("#1", "#2", by the catalogue): a line says so, once
    /// per model, and nothing is said for a model listed once or numbered once.
    #[test]
    fn drives_of_one_model_listed_with_letters_get_one_line() {
        let catalogue = [
            key("Twin SSD", "A"),
            key("Twin SSD", "B"),
            key("Twin SSD", "C"),
            key("Solo HDD", "D"),
        ]
        .to_vec();
        let inventory = DeviceNames::from_items([
            ("disk.0.model", "Twin SSD"),
            ("disk.0.volumes", "C:"),
            ("disk.1.model", "Twin  SSD"),
            ("disk.1.volumes", "D:"),
            ("disk.2.model", "Solo HDD"),
        ]);
        let numbers = crate::ui::device_names::drive_numbers(&catalogue, &inventory, |_| false);
        let names = inventory.clone().with_drive_numbers(numbers);
        assert_eq!(
            unmatched_text(&names).as_deref(),
            Some(
                "Which of Twin SSD #1, #2 and #3 holds which drive letters is not known: the inventory reads no \
                 serial number."
            )
        );
        // One disk of the model listed: its collected key has its letters, nothing to say.
        let one = DeviceNames::from_items([("disk.0.model", "Twin SSD")]);
        let numbers =
            crate::ui::device_names::drive_numbers(&catalogue, &one, |k| !k.ends_with("/A"));
        assert_eq!(unmatched_text(&one.with_drive_numbers(numbers)), None);
        assert_eq!(unmatched_text(&inventory), None, "no catalogue, no numbers");
    }
}
