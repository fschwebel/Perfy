//! Know your PC (docs/design/ui.md section 3.10, DEC-157): what the parts of this PC are and how they work, with
//! this PC's own values. "For your PC" lists the lessons that apply, those behind an Advice item to act on first;
//! "All topics" lists them by module, and the session-only "Show all topics" switch adds the lessons for other
//! hardware in their general form. A lesson shows its essentials, a collapsed "More detail", what it relies on, and
//! a link to Advice when Advice checks its subject. Nothing is stored: no read state, no preference.
//!
//! The page reads only what the window already holds (the inventory facts and the source states); with no
//! connection or no inventory the lessons that need no fact still show, with one line saying so. Lesson texts are
//! compiled in and every value from the facts goes through `perfy_model::sanitize` (`learn::slots`).

use crate::ui::app::{App, Page};
use crate::ui::learn::{self, Lesson, Machine, Shown};
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use std::collections::{BTreeMap, BTreeSet};

/// The page's title, in the side bar and as its heading.
pub const TITLE: &str = "Know your PC";

/// The accessible name of the line under the heading.
pub const INTRO_NAME: &str = "Know your PC intro";
/// The line under the heading.
pub const INTRO: &str =
    "How the parts of this PC work, with its own values as examples. Advice says what to change.";

/// The accessible name of the line shown without facts.
pub const STATUS_NAME: &str = "Know your PC status";

/// The heading of the ranked list.
pub const FOR_YOU: &str = "For your PC";
/// The heading of the lists by module.
pub const ALL_TOPICS: &str = "All topics";
/// The switch that adds the lessons for other hardware.
pub const SHOW_ALL: &str = "Show all topics";
/// The accessible name of the line that counts them.
pub const OTHER_NAME: &str = "Other hardware topics";
/// The button that leaves a lesson.
pub const BACK: &str = "Back to the topics";
/// The collapsed part of a lesson.
pub const MORE: &str = "More detail";
/// The link from a lesson to Advice.
pub const ADVICE_LINK: &str = "Advice checks this on your PC";
/// The accessible name of a lesson's sources line.
pub const SOURCES_NAME: &str = "Lesson sources";
/// The accessible name of the lesson heading.
pub const LESSON_NAME: &str = "Lesson";
/// The mark of a lesson behind an Advice item to act on.
pub const FROM_ADVICE: &str = "Advice points here";
/// The mark of a lesson for other hardware.
pub const OTHER_HARDWARE: &str = "For other hardware";
/// The accessible name of the line under the title of a lesson for other hardware.
pub const SCOPE_NAME: &str = "Lesson scope";
/// That line.
pub const SCOPE_OTHER_HARDWARE: &str =
    "This topic is about hardware this PC does not have, so it is written for any PC.";
/// The widest text column of a lesson, points: about 90 characters of the body font, a comfortable line to read.
pub const READING_WIDTH: f32 = 740.0;

/// The accessible name of a shown piece of a lesson: `Lesson paragraph 3`, `More detail item 2`.
pub fn piece_name(more: bool, kind: &str, n: usize) -> String {
    let part = if more { "More detail" } else { "Lesson" };
    format!("{part} {kind} {n}")
}

/// What the page keeps for this session only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearnState {
    /// The id of the lesson shown; `None` for the lists.
    pub open: Option<String>,
    /// "Show all topics".
    pub show_all: bool,
}

impl LearnState {
    /// Shows lesson `id` the next time the page is drawn (a "Why?" link).
    pub fn open(&mut self, id: &str) {
        self.open = Some(id.to_owned());
    }
}

/// The facts and merged source states the conditions read; `None` while the service has sent none.
pub struct Inputs {
    pub facts: Option<BTreeMap<String, String>>,
    pub sources: Option<BTreeMap<String, perfy_model::status::SourceStatus>>,
}

impl Inputs {
    pub fn of(app: &App) -> Inputs {
        Inputs {
            facts: crate::ui::facts::from_model(&app.model),
            sources: app.model.status.as_ref().map(|s| {
                crate::ui::pages::sensors::merged_sources(&s.sources)
                    .into_iter()
                    .map(|e| (e.source.as_str().to_owned(), e.status))
                    .collect()
            }),
        }
    }

    pub fn machine(&self) -> Machine<'_> {
        Machine {
            facts: self.facts.as_ref(),
            sources: self.sources.as_ref(),
        }
    }
}

/// The rule ids of the Advice items to act on (Alert, Advised, Early signal) of the current answer.
pub fn active_rules(app: &App) -> BTreeSet<String> {
    let Some(Ok(reply)) = &app.advice.data else {
        return BTreeSet::new();
    };
    crate::ui::pages::advice::all_items(reply)
        .filter(|i| crate::ui::pages::advice::to_act_on(i))
        .map(|i| learn::rule_of(i.id.as_str()).to_owned())
        .collect()
}

/// The line shown while the lessons about this PC's hardware cannot be chosen: no connection or no inventory.
fn status_line(app: &App, has_facts: bool) -> Option<String> {
    if has_facts {
        return None;
    }
    use crate::ui::model::Connection;
    Some(
        match &app.model.connection {
            Connection::Disconnected { .. } => {
                "Not connected: Know your PC needs the service for the topics about this PC's hardware; the \
                 general topics show below."
            }
            Connection::Connecting => {
                "Connecting to the service: the topics about this PC's hardware show once it has sent the \
                 inventory."
            }
            Connection::Connected { .. } => {
                "The service has not sent the inventory of this PC yet: only the general topics show."
            }
        }
        .to_owned(),
    )
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    ui.heading(TITLE);
    widgets::named_value(ui, INTRO_NAME, INTRO, false);
    let inputs = Inputs::of(app);
    let machine = inputs.machine();
    if let Some(line) = status_line(app, inputs.facts.is_some()) {
        widgets::named_value(ui, STATUS_NAME, &line, false);
    }
    ui.add_space(6.0);
    let catalogue = learn::catalogue();
    if let Some(id) = app.learn.open.clone() {
        match catalogue.get(&id) {
            Some(lesson) => {
                lesson_view(ui, app, lesson, &machine);
                return;
            }
            None => app.learn.open = None,
        }
    }
    let active = active_rules(app);
    let selection = catalogue.select(&machine, &active, app.learn.show_all);
    let mut chosen: Option<String> = None;
    ui.label(RichText::new(FOR_YOU).heading());
    for (lesson, linked) in &selection.for_you {
        ui.horizontal_wrapped(|ui| {
            if ui.link(&lesson.title).clicked() {
                chosen = Some(lesson.id.clone());
            }
            if *linked {
                ui.label(RichText::new(FROM_ADVICE).weak());
            }
        });
    }
    ui.add_space(8.0);
    ui.label(RichText::new(ALL_TOPICS).heading());
    if selection.other > 0 {
        ui.horizontal_wrapped(|ui| {
            let n = selection.other;
            let text = if n == 1 {
                "1 topic is for other hardware".to_owned()
            } else {
                format!("{n} topics are for other hardware")
            };
            widgets::named_value(ui, OTHER_NAME, &text, false);
            ui.checkbox(&mut app.learn.show_all, SHOW_ALL);
        });
    }
    for (module, list) in &selection.modules {
        ui.add_space(4.0);
        ui.label(RichText::new(learn::lessons::module_title(*module)).strong());
        for (lesson, applies) in list {
            ui.horizontal_wrapped(|ui| {
                if ui.link(&lesson.title).clicked() {
                    chosen = Some(lesson.id.clone());
                }
                if !applies {
                    ui.label(RichText::new(OTHER_HARDWARE).weak());
                }
            });
        }
    }
    if let Some(id) = chosen {
        app.learn.open = Some(id);
        ui.ctx().request_repaint();
    }
}

fn lesson_view(ui: &mut egui::Ui, app: &mut App, lesson: &Lesson, machine: &Machine<'_>) {
    // A lesson is read as running text: its column stops at a reading width and shrinks with a narrow window.
    let width = ui.available_width().min(READING_WIDTH);
    ui.vertical(|ui| {
        ui.set_max_width(width);
        lesson_column(ui, app, lesson, machine);
    });
}

fn lesson_column(ui: &mut egui::Ui, app: &mut App, lesson: &Lesson, machine: &Machine<'_>) {
    if ui.button(BACK).clicked() {
        app.learn.open = None;
        ui.ctx().request_repaint();
    }
    ui.add_space(4.0);
    let applies = lesson.applies.eval(machine) == learn::Truth::True;
    let title = ui.label(RichText::new(&lesson.title).heading());
    title.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, LESSON_NAME);
        info.current_text_value = Some(lesson.title.clone());
        info
    });
    if !applies {
        widgets::named_value(ui, SCOPE_NAME, SCOPE_OTHER_HARDWARE, false);
    }
    // DEC-157: the general form for a lesson for other hardware, and for every lesson without an inventory.
    let general = !applies || machine.facts.is_none();
    let rendered = learn::render(lesson, machine, &app.profile, general);
    pieces(ui, &rendered.essentials, false);
    if !rendered.more.is_empty() {
        egui::CollapsingHeader::new(MORE)
            .id_salt(("learn-more", lesson.id.as_str()))
            .default_open(false)
            .show(ui, |ui| pieces(ui, &rendered.more, true));
    }
    ui.add_space(6.0);
    widgets::named_value(ui, SOURCES_NAME, &sources_line(lesson, general), false);
    // A lesson for other hardware has nothing for Advice to check on this PC.
    if applies && !lesson.links.is_empty() && ui.link(ADVICE_LINK).clicked() {
        app.page = Page::Advice;
    }
}

/// "Based on this PC's facts as Perfy reads them and general knowledge."; the general form reads no fact of this
/// PC, so it does not name them.
pub fn sources_line(lesson: &Lesson, general: bool) -> String {
    let words: Vec<&str> = lesson
        .sources
        .iter()
        .filter(|b| !(general && **b == learn::Basis::Measured))
        .map(|b| b.words())
        .collect();
    let text = match words.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => "general knowledge".to_owned(),
    };
    format!("Based on {text}.")
}

fn pieces(ui: &mut egui::Ui, list: &[Shown], more: bool) {
    let mut counts = [0usize; 3];
    for s in list {
        let (kind, slot) = match s {
            Shown::Heading(_) => ("heading", 0),
            Shown::Paragraph(_) => ("paragraph", 1),
            Shown::Item(_) => ("item", 2),
        };
        let n = counts.get(slot).copied().unwrap_or(0).saturating_add(1);
        if let Some(c) = counts.get_mut(slot) {
            *c = n;
        }
        let name = piece_name(more, kind, n);
        match s {
            Shown::Heading(t) => {
                ui.add_space(4.0);
                widgets::named_value(ui, &name, t, true);
            }
            Shown::Paragraph(t) => {
                ui.add_space(2.0);
                widgets::named_value(ui, &name, t, false);
            }
            Shown::Item(t) => {
                widgets::named_value(ui, &name, &format!("\u{2022} {t}"), false);
            }
        }
    }
}
