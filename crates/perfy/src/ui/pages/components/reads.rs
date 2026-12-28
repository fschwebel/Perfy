//! "What Perfy reads", the third section of an open Components row (DEC-212): the component's Hardware support lines
//! with their reasons (`ui::support`, DEC-151) and its "Why?" lesson; the sources its rule asks, each with its status
//! and reason in words (a safety stop with how to turn it back on, DEC-166) and a link to its row in About's Sources
//! table; the vendor runtimes and the driver it depends on (the GPU: AMD's runtimes and NVIDIA's nvml.dll; the board
//! sensors: the PawnIO device), as this window checks them; and any lasting gap between two of its sources (DEC-127).

use crate::ui::app::{App, Page};
use crate::ui::model::Domain;
use crate::ui::pages::sensors;
use crate::ui::pages::support as card;
use crate::ui::source_names;
use crate::ui::support::{Component, LineKind, Row};
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use std::collections::BTreeMap;

/// The text of a link from a source of Components to its row in About's Sources table.
pub const SHOW_IN_SOURCES: &str = "Show in Sources";

/// The accessible name of a source's status under a component: `BIOS and board: pawnio status`.
pub fn status_name(c: Component, id: &str) -> String {
    format!("{}: {id} status", c.title())
}

/// The accessible name of a source's reason under a component: `BIOS and board: pawnio reason`.
pub fn reason_name(c: Component, id: &str) -> String {
    format!("{}: {id} reason", c.title())
}

/// The accessible name of a source's link to About: `BIOS and board: pawnio in Sources`.
pub fn link_name(c: Component, id: &str) -> String {
    format!("{}: {id} in Sources", c.title())
}

/// The prefix of the accessible names of a safety stop's lines under a component (`sensors::off_lines`):
/// `BIOS and board: pawnio`, so that "BIOS and board: pawnio command" names the command.
pub fn off_prefix(c: Component, id: &str) -> String {
    format!("{}: {id}", c.title())
}

/// The accessible name of the line said while the local checks run: `GPU: Local checks`.
pub fn checking_name(c: Component) -> String {
    format!("{}: Local checks", c.title())
}

/// The accessible name of a component's "Check again" button: `GPU: Check again`.
pub fn check_again_name(c: Component) -> String {
    format!("{}: Check again", c.title())
}

/// The text of a component whose rule found nothing to say: everything Perfy has for it delivers.
pub const ALL_READ: &str = "Perfy reads everything it has for this component.";

/// The text of a component without a support rule (Display, OS, Other): the inventory only.
pub const INVENTORY_ONLY: &str =
    "Perfy reads what Windows reports of this component in the inventory; it has no sensor for it.";

/// The component a lasting gap between two sources belongs to, by its quantity's domain.
pub fn component_of(domain: Domain) -> Option<Component> {
    match domain {
        Domain::Cpu => Some(Component::Cpu),
        Domain::Gpu => Some(Component::Gpu),
        Domain::Memory => Some(Component::Memory),
        Domain::Board => Some(Component::Board),
        Domain::Cooling => Some(Component::Cooler),
        Domain::Disk => Some(Component::Storage),
        Domain::Network => Some(Component::Network),
        Domain::Frames => Some(Component::Frames),
        Domain::Power | Domain::Process | Domain::Session | Domain::Other => None,
    }
}

/// What a click in the section asks of the page, applied after the row is drawn.
#[derive(Debug, Default)]
pub struct Asked {
    /// The source whose row About shows.
    pub source: Option<String>,
    /// The lesson of Know your PC to open.
    pub lesson: Option<String>,
    /// The local checks to run again.
    pub check_again: bool,
}

/// A small strong heading of an open row's section, named `<title>: <heading>`.
pub fn heading(ui: &mut egui::Ui, title: &str, text: &str) -> egui::Response {
    let r = ui.label(RichText::new(text).strong());
    let name = format!("{title}: {text}");
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
        info.current_text_value = Some(text.to_owned());
        info
    });
    r
}

/// A wrapped label named `name` with `text` as its value.
fn named(ui: &mut egui::Ui, name: &str, text: RichText, value: &str) -> egui::Response {
    let r = ui.add(egui::Label::new(text).wrap());
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    r
}

/// The section's body for the support row `row` (`None`: a component without a support rule). `lesson`: the lesson
/// of Know your PC behind a row with something to explain. `checking`: the local checks run now.
pub fn body(
    ui: &mut egui::Ui,
    app: &App,
    row: Option<&Row>,
    lesson: Option<&str>,
    checking: bool,
) -> Asked {
    let mut asked = Asked::default();
    let Some(row) = row else {
        ui.label(RichText::new(INVENTORY_ONLY).weak());
        return asked;
    };
    let c = row.component;
    let live = app.model.is_connected();
    // The support lines, as the Hardware support card showed them: a limitation in the text colour, the rest weak.
    if row.lines.is_empty() && row.state == crate::ui::support::State::Supported {
        ui.label(RichText::new(ALL_READ).weak());
    }
    for (i, line) in row.lines.iter().enumerate() {
        let text = RichText::new(&line.text);
        let text = match line.kind {
            LineKind::Missing | LineKind::Unchecked => text,
            LineKind::NotNow | LineKind::Note | LineKind::Off => text.weak(),
        };
        named(ui, &card::line_name(c, i), text, &line.text);
    }
    if let Some(lesson) = lesson {
        let r = ui
            .small_button(crate::ui::pages::advice::WHY)
            .on_hover_text(
                "Opens the topic of Know your PC that explains what Perfy reads and why",
            );
        let name = card::why_name(c);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if r.clicked() {
            asked.lesson = Some(lesson.to_owned());
        }
    }
    sources(ui, app, row, live, &mut asked);
    vendor(ui, app, c, checking, &mut asked);
    differ(ui, app, c);
    asked
}

/// The sources the component's rule asks: name, status word with its dot, the reason, and the link to About.
fn sources(ui: &mut egui::Ui, app: &App, row: &Row, live: bool, asked: &mut Asked) {
    if row.sources.is_empty() {
        return;
    }
    let c = row.component;
    let statuses: BTreeMap<String, perfy_model::status::SourceStatus> = app
        .model
        .status
        .as_ref()
        .map(|s| {
            sensors::merged_sources(&s.sources)
                .into_iter()
                .map(|e| (e.source.as_str().to_owned(), e.status))
                .collect()
        })
        .unwrap_or_default();
    let fed = sensors::fed_sources(&app.model);
    // A source the status does not list has nothing to show here: the support lines say why when it matters (not
    // installed, no agent), and About's table has no row for it.
    let listed: Vec<(&String, &perfy_model::status::SourceStatus)> = row
        .sources
        .iter()
        .filter_map(|id| statuses.get(id.as_str()).map(|s| (id, s)))
        .collect();
    if listed.is_empty() {
        return;
    }
    ui.add_space(4.0);
    ui.label(RichText::new("Sources").weak());
    for (id, received) in listed {
        // Decided 2026-11-18: each of the agent's GPU sources shows its own state; the reason line reads the
        // received status, whose detail holds every vendor's part.
        let shown = sensors::shown_status(id, received);
        let status: &perfy_model::status::SourceStatus = &shown;
        ui.horizontal_wrapped(|ui| {
            widgets::dot(ui, sensors::source_colour(ui, live, id, status, &fed));
            ui.label(source_names::display_name(id));
            ui.label(RichText::new(format!("\u{b7} {id}")).weak());
            let word = sensors::status_word(status);
            named(ui, &status_name(c, id), RichText::new(word), word);
            let r = ui
                .small_button(SHOW_IN_SOURCES)
                .on_hover_text("Opens About at this source's row of the Sources table");
            let name = link_name(c, id);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
            if r.clicked() {
                asked.source = Some(id.clone());
            }
        });
        if crate::ui::tone::safety_stop(status) {
            ui.horizontal_top(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| sensors::off_lines(ui, &off_prefix(c, id), id, status));
            });
        } else if let Some(reason) = sensors::reason_line(
            id,
            received,
            &|n| app.model.adlx_gpu_words(n),
            app.model.agent_session,
        )
        .or_else(|| {
            sensors::silent(id, status, &fed).then(|| sensors::OK_WITHOUT_SERIES.to_owned())
        }) {
            ui.horizontal_top(|ui| {
                ui.add_space(16.0);
                named(
                    ui,
                    &reason_name(c, id),
                    RichText::new(&reason).weak(),
                    &reason,
                );
            });
        }
    }
}

/// The vendor runtimes and the driver the component depends on, as this window checks them.
fn vendor(ui: &mut egui::Ui, app: &App, c: Component, checking: bool, asked: &mut Asked) {
    let which = match c {
        Component::Gpu => sensors::Runtimes::Gpu,
        Component::Board => sensors::Runtimes::PawnIo,
        _ => return,
    };
    ui.add_space(4.0);
    ui.label(RichText::new(sensors::RUNTIMES_TITLE).weak())
        .on_hover_text(sensors::RUNTIMES_HOVER);
    if checking {
        widgets::named_value(ui, &checking_name(c), sensors::CHECKING, false);
    }
    if let Some(facts) = &app.local_facts {
        sensors::runtime_rows(ui, facts, which);
    }
    let r = ui.add_enabled(!checking, egui::Button::new("Check again"));
    let name = check_again_name(c);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if r.clicked() {
        asked.check_again = true;
    }
}

/// The lasting gaps between two sources of one of the component's quantities (DEC-127).
fn differ(ui: &mut egui::Ui, app: &App, c: Component) {
    let found: Vec<_> = crate::ui::sources::disagreements(&app.model)
        .into_iter()
        .filter(|d| component_of(d.first.0.domain) == Some(c))
        .collect();
    if found.is_empty() {
        return;
    }
    ui.add_space(4.0);
    ui.label(RichText::new(sensors::SOURCES_DIFFER).weak());
    for d in &found {
        sensors::disagreement_line(ui, app, d);
    }
}

/// Applies what a click asked: About at the source's row, the lesson, or the checks again.
pub fn apply(ui: &egui::Ui, app: &mut App, asked: Asked) {
    if let Some(id) = asked.source {
        app.page = Page::About;
        sensors::request_row_scroll(ui.ctx(), &id);
    }
    if let Some(lesson) = asked.lesson {
        app.learn.open(&lesson);
        app.page = Page::Learn;
    }
    if asked.check_again {
        sensors::check_again(ui.ctx(), app);
    }
}
