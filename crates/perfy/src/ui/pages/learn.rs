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
use crate::ui::{fonts, icons, kit, look};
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
    /// The view drawn last (`open` as it was); when it changes the page starts at its top (BC-373: a lesson
    /// opened from the bottom of the lists, or by "Next topic", opened scrolled down).
    pub drawn: Option<Option<String>>,
}

impl LearnState {
    /// Shows lesson `id` the next time the page is drawn (a "Why?" link).
    pub fn open(&mut self, id: &str) {
        self.open = Some(id.to_owned());
    }
}

/// The facts and source states the conditions read; `None` while the service has sent none. The source states are
/// those About's Sources table shows (`sensors::shown_sources`): one per source name, and each of the agent's GPU
/// sources by its own state, not the agent's merged GPU status (item 338).
pub struct Inputs {
    pub facts: Option<BTreeMap<String, String>>,
    pub sources: Option<BTreeMap<String, perfy_model::status::SourceStatus>>,
}

impl Inputs {
    pub fn of(app: &App) -> Inputs {
        Inputs {
            facts: crate::ui::facts::from_model(&app.model),
            sources: app.model.status.as_ref().map(|s| {
                crate::ui::pages::sensors::shown_sources(&s.sources)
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

/// The rule ids of the Advice items to act on of the current answer: Alert and Advised (DEC-203), not declined
/// (DEC-208), as the Advice page lists them.
pub fn active_rules(app: &App) -> BTreeSet<String> {
    let Some(Ok(reply)) = &app.advice.data else {
        return BTreeSet::new();
    };
    crate::ui::pages::advice::acting(reply, &app.view.advice_declined)
        .iter()
        .map(|e| learn::rule_of(e.item.id.as_str()).to_owned())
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

/// The icon and one-line summary of each module's card, by module number (DEC-174).
pub const MODULE_CARDS: [(char, &str); 10] = [
    (
        icons::GAUGE,
        "How Perfy measures, and what its lines and frame numbers mean.",
    ),
    (
        icons::CPU,
        "Cores and threads, clock limits, caches and core types.",
    ),
    (
        icons::MEMORY_STICK,
        "Capacity and the page file, speed, channels and bandwidth.",
    ),
    (
        icons::MONITOR,
        "GPU-bound or CPU-bound, graphics memory and power, and how frames reach the screen.",
    ),
    (
        icons::HARD_DRIVE,
        "Drive types, what active time means, wear and health.",
    ),
    (
        icons::FAN,
        "Power use, cooling, power plans and the board's power delivery.",
    ),
    (
        icons::LAYERS,
        "How Perfy tells your workloads apart, and what limits each of them.",
    ),
    (
        icons::CIRCUIT_BOARD,
        "What BIOS and graphics driver updates change.",
    ),
    (
        icons::LAPTOP,
        "Battery wear, battery and mains, and switchable graphics.",
    ),
    (
        icons::APP_WINDOW,
        "Background work, Game Mode, Perfy's own cost, and sleep.",
    ),
];

/// The icon and summary of module `m`; a book and no summary for a module without a card.
pub fn module_card(m: u8) -> (char, &'static str) {
    MODULE_CARDS
        .get(usize::from(m))
        .copied()
        .unwrap_or((icons::BOOK_OPEN, ""))
}

/// The accessible name of a module card's summary: `Module summary: Processor`.
pub fn summary_name(module_title: &str) -> String {
    format!("Module summary: {module_title}")
}

/// The heading of the block that gathers the paragraphs quoting this PC's values.
pub const ON_YOUR_PC: &str = "On your PC";
/// The buttons that open the topic before and after the one shown, in the order of "All topics".
pub const PREVIOUS: &str = "Previous topic";
pub const NEXT: &str = "Next topic";

/// Columns of a grid of items at least `min` points wide, at most `max`.
fn columns(ui: &egui::Ui, min: f32, max: usize) -> usize {
    let gap = look::current(ui.ctx()).space.l;
    let w = ui.available_width();
    let n = ((w + gap) / (min + gap)).floor();
    if n.is_finite() && n >= 1.0 {
        (n as usize).min(max.max(1))
    } else {
        1
    }
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    let look = look::current(ui.ctx());
    // A new view (a lesson opened, another lesson, back to the lists) starts at the top of the page.
    if app.learn.drawn.as_ref() != Some(&app.learn.open) {
        ui.scroll_to_cursor_animation(Some(egui::Align::TOP), egui::style::ScrollAnimation::none());
        app.learn.drawn = Some(app.learn.open.clone());
    }
    kit::page_header(ui, icons::GRADUATION_CAP, TITLE, INTRO_NAME, INTRO);
    let inputs = Inputs::of(app);
    let machine = inputs.machine();
    if let Some(line) = status_line(app, inputs.facts.is_some()) {
        ui.horizontal_wrapped(|ui| {
            kit::icon(
                ui,
                icons::INFO,
                look.scale.body,
                ui.visuals().weak_text_color(),
            );
            widgets::named_value(ui, STATUS_NAME, &line, false);
        });
        ui.add_space(look.space.m);
    }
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
    let chosen = topics(ui, app, &selection);
    if let Some(id) = chosen {
        app.learn.open = Some(id);
        ui.ctx().request_repaint();
    }
}

/// The two lists: "For your PC" as tiles, "All topics" as one card per module. Returns the lesson clicked.
fn topics(ui: &mut egui::Ui, app: &mut App, selection: &learn::Selection<'_>) -> Option<String> {
    let look = look::current(ui.ctx());
    let mut chosen = None;
    if !selection.for_you.is_empty() {
        kit::section_header(ui, FOR_YOU, None);
        let n = columns(ui, 230.0, 3);
        let gap = look.space.m;
        let width = ((ui.available_width() - gap * (n as f32 - 1.0)) / n as f32).max(40.0);
        for row in selection.for_you.chunks(n) {
            let entries: Vec<(String, kit::Entry<'_>)> = row
                .iter()
                .map(|(lesson, linked)| {
                    let (glyph, _) = module_card(lesson.module);
                    let chips: &[(&str, kit::Tone)] = if *linked {
                        &[(FROM_ADVICE, kit::Tone::Warn)]
                    } else {
                        &[]
                    };
                    (
                        lesson.id.clone(),
                        kit::Entry {
                            glyph: Some(glyph),
                            overline: Some(learn::lessons::module_title(lesson.module)),
                            title: &lesson.title,
                            caption: None,
                            chips,
                        },
                    )
                })
                .collect();
            let height = entries
                .iter()
                .map(|(_, e)| kit::tile_height(ui, e, width))
                .fold(0.0, f32::max);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (id, entry) in &entries {
                    if kit::tile(ui, entry, width, height).clicked() {
                        chosen = Some(id.clone());
                    }
                }
            });
            ui.add_space(gap);
        }
        ui.add_space(look.space.l);
    }
    kit::section_header(ui, ALL_TOPICS, None);
    if selection.other > 0 {
        ui.horizontal_wrapped(|ui| {
            let k = selection.other;
            let text = if k == 1 {
                "1 topic is for other hardware".to_owned()
            } else {
                format!("{k} topics are for other hardware")
            };
            widgets::named_value(ui, OTHER_NAME, &text, false);
            ui.checkbox(&mut app.learn.show_all, SHOW_ALL);
        });
        ui.add_space(look.space.s);
    }
    // One card per module, in two columns when the page is wide; each module goes to the column with fewer rows so
    // far, so that the columns end near each other.
    let n = columns(ui, 360.0, 2);
    let mut rows = vec![0usize; n];
    let mut placed: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, (_, list)) in selection.modules.iter().enumerate() {
        let col = (0..n)
            .min_by_key(|c| rows.get(*c).copied().unwrap_or(0))
            .unwrap_or(0);
        if let (Some(r), Some(p)) = (rows.get_mut(col), placed.get_mut(col)) {
            *r += list.len() + 2;
            p.push(i);
        }
    }
    let gap = look.space.m;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let width = ((ui.available_width() - gap * (n as f32 - 1.0)) / n as f32).max(40.0);
        for column in &placed {
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(width);
                    for &i in column {
                        let Some((m, list)) = selection.modules.get(i) else {
                            continue;
                        };
                        if let Some(id) = module_block(ui, *m, list) {
                            chosen = Some(id);
                        }
                        ui.add_space(gap);
                    }
                },
            );
        }
    });
    chosen
}

/// The card of module `m`: its icon, title, summary and one row per lesson. Returns the lesson clicked.
fn module_block(ui: &mut egui::Ui, m: u8, list: &[(&Lesson, bool)]) -> Option<String> {
    let look = look::current(ui.ctx());
    let s = *look.surfaces(ui.visuals().dark_mode);
    let title = learn::lessons::module_title(m);
    let (glyph, summary) = module_card(m);
    let mut chosen = None;
    kit::card(ui, None, |ui| {
        ui.horizontal(|ui| {
            kit::icon(ui, glyph, look.scale.subheading + 2.0, s.accent);
            ui.add_space(look.space.xs);
            ui.label(
                RichText::new(title)
                    .size(look.scale.subheading)
                    .family(fonts::semibold_in(ui.ctx()))
                    .color(s.text),
            );
        });
        if !summary.is_empty() {
            let r = ui.label(
                RichText::new(summary)
                    .size(look.scale.caption)
                    .color(s.weak),
            );
            r.widget_info(|| {
                let mut info =
                    egui::WidgetInfo::labeled(egui::WidgetType::Other, true, summary_name(title));
                info.current_text_value = Some(summary.to_owned());
                info
            });
        }
        ui.add_space(look.space.s);
        for (lesson, applies) in list {
            let chips: &[(&str, kit::Tone)] = if *applies {
                &[]
            } else {
                &[(OTHER_HARDWARE, kit::Tone::Neutral)]
            };
            let entry = kit::Entry {
                glyph: None,
                overline: None,
                title: &lesson.title,
                caption: None,
                chips,
            };
            if kit::list_row(ui, &entry).clicked() {
                chosen = Some(lesson.id.clone());
            }
        }
    });
    chosen
}

fn lesson_view(ui: &mut egui::Ui, app: &mut App, lesson: &Lesson, machine: &Machine<'_>) {
    // A lesson is read as running text: its column stops at a reading width and shrinks with a narrow window.
    let width = ui.available_width().min(READING_WIDTH);
    ui.vertical(|ui| {
        ui.set_max_width(width);
        lesson_column(ui, app, lesson, machine);
    });
}

/// A button with an icon before its text, named by its text only.
fn icon_button(ui: &mut egui::Ui, glyph: char, text: &str) -> egui::Response {
    let look = look::current(ui.ctx());
    let response = ui.add(egui::Button::new((
        RichText::new(glyph.to_string()).size(look.scale.body),
        RichText::new(text),
    )));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    response
}

fn lesson_column(ui: &mut egui::Ui, app: &mut App, lesson: &Lesson, machine: &Machine<'_>) {
    let look = look::current(ui.ctx());
    let s = *look.surfaces(ui.visuals().dark_mode);
    if icon_button(ui, icons::ARROW_LEFT, BACK).clicked() {
        app.learn.open = None;
        ui.ctx().request_repaint();
    }
    ui.add_space(look.space.l);
    let (glyph, _) = module_card(lesson.module);
    ui.horizontal(|ui| {
        kit::icon(ui, glyph, look.scale.body, s.accent);
        ui.label(
            RichText::new(learn::lessons::module_title(lesson.module))
                .size(look.scale.caption)
                .family(fonts::medium_in(ui.ctx()))
                .color(s.accent),
        );
    });
    ui.add_space(look.space.xs);
    let applies = lesson.applies.eval(machine) == learn::Truth::True;
    let title = ui.label(
        RichText::new(&lesson.title)
            .size(look.scale.title)
            .family(fonts::semibold_in(ui.ctx()))
            .color(s.text),
    );
    title.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, LESSON_NAME);
        info.current_text_value = Some(lesson.title.clone());
        info
    });
    ui.add_space(look.space.s);
    if !applies {
        ui.horizontal_wrapped(|ui| {
            kit::chip(ui, OTHER_HARDWARE, kit::Tone::Neutral);
            widgets::named_value(ui, SCOPE_NAME, SCOPE_OTHER_HARDWARE, false);
        });
        ui.add_space(look.space.s);
    }
    // DEC-157: the general form for a lesson for other hardware, and for every lesson without an inventory.
    let general = !applies || machine.facts.is_none();
    let rendered = learn::render(lesson, machine, &app.profile, general);
    pieces(
        ui,
        &rendered.essentials,
        false,
        module_card(lesson.module).0,
    );
    if !rendered.more.is_empty() {
        ui.add_space(look.space.s);
        egui::CollapsingHeader::new(
            RichText::new(MORE)
                .size(look.scale.body)
                .family(fonts::semibold_in(ui.ctx())),
        )
        .id_salt(("learn-more", lesson.id.as_str()))
        .default_open(false)
        .show(ui, |ui| {
            pieces(ui, &rendered.more, true, module_card(lesson.module).0)
        });
    }
    ui.add_space(look.space.l);
    ui.horizontal_wrapped(|ui| {
        kit::icon(ui, icons::INFO, look.scale.caption + 1.0, s.weak);
        let r = ui.label(
            RichText::new(sources_line(lesson, general))
                .size(look.scale.caption)
                .color(s.weak),
        );
        r.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, SOURCES_NAME);
            info.current_text_value = Some(sources_line(lesson, general));
            info
        });
    });
    // A lesson for other hardware has nothing for Advice to check on this PC.
    if applies && !lesson.links.is_empty() {
        ui.add_space(look.space.s);
        if icon_button(ui, icons::LIGHTBULB, ADVICE_LINK).clicked() {
            app.page = Page::Advice;
        }
    }
    neighbours(ui, app, lesson, machine);
}

/// "Previous topic" and "Next topic", in the order of "All topics" as shown (the lessons that apply, and the others
/// while "Show all topics" is on); each names the topic it opens in its hover text.
fn neighbours(ui: &mut egui::Ui, app: &mut App, lesson: &Lesson, machine: &Machine<'_>) {
    let look = look::current(ui.ctx());
    let selection = learn::catalogue().select(machine, &BTreeSet::new(), app.learn.show_all);
    let order: Vec<&Lesson> = selection
        .modules
        .iter()
        .flat_map(|(_, list)| list.iter().map(|(l, _)| *l))
        .collect();
    let Some(at) = order.iter().position(|l| l.id == lesson.id) else {
        return;
    };
    let previous = at.checked_sub(1).and_then(|i| order.get(i));
    let next = order.get(at.saturating_add(1));
    if previous.is_none() && next.is_none() {
        return;
    }
    ui.add_space(look.space.l);
    ui.separator();
    ui.add_space(look.space.s);
    let mut open = None;
    ui.horizontal(|ui| {
        if let Some(p) = previous
            && icon_button(ui, icons::CHEVRON_LEFT, PREVIOUS)
                .on_hover_text(&p.title)
                .clicked()
        {
            open = Some(p.id.clone());
        }
        if let Some(n) = next {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let response = ui.add(egui::Button::new((
                    RichText::new(NEXT),
                    RichText::new(icons::CHEVRON_RIGHT.to_string()).size(look.scale.body),
                )));
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, NEXT)
                });
                if response.on_hover_text(&n.title).clicked() {
                    open = Some(n.id.clone());
                }
            });
        }
    });
    if let Some(id) = open {
        app.learn.open = Some(id);
        ui.ctx().request_repaint();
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

/// One line of running text at the reading size, this PC's values in the semibold weight and `value_colour`; a
/// named value `name` whose value is the plain text.
fn running_text(
    ui: &mut egui::Ui,
    name: &str,
    line: &learn::Line,
    size: f32,
    text_colour: egui::Color32,
    value_colour: egui::Color32,
) {
    let mut job = egui::text::LayoutJob::default();
    let regular = egui::FontId::proportional(size);
    let semibold = egui::FontId::new(size, fonts::semibold_in(ui.ctx()));
    for (piece, value) in line.pieces() {
        let format = egui::TextFormat {
            font_id: if value {
                semibold.clone()
            } else {
                regular.clone()
            },
            color: if value { value_colour } else { text_colour },
            line_height: Some(size * 1.5),
            ..Default::default()
        };
        job.append(piece, 0.0, format);
    }
    job.wrap.max_width = ui.available_width();
    let r = ui.add(egui::Label::new(job).wrap());
    let text = line.text.clone();
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, name);
        info.current_text_value = Some(text.clone());
        info
    });
}

/// The pieces of a lesson. Headings take the subheading style; paragraphs and items the reading size. A run of
/// paragraphs and items that quote this PC's values is drawn in one "On your PC" callout, its values set apart, so
/// that what is about this PC stands out from the general text; in "More detail" the values are only set apart.
fn pieces(ui: &mut egui::Ui, list: &[Shown], more: bool, glyph: char) {
    let look = look::current(ui.ctx());
    let s = *look.surfaces(ui.visuals().dark_mode);
    let mut counts = [0usize; 3];
    let mut name_of = |s: &Shown| {
        let (kind, slot) = match s {
            Shown::Heading(_) => ("heading", 0),
            Shown::Paragraph(_) => ("paragraph", 1),
            Shown::Item(_) => ("item", 2),
        };
        let n = counts.get(slot).copied().unwrap_or(0).saturating_add(1);
        if let Some(c) = counts.get_mut(slot) {
            *c = n;
        }
        piece_name(more, kind, n)
    };
    let quotes =
        |s: &Shown| !more && !matches!(s, Shown::Heading(_)) && !s.line().values.is_empty();
    let mut i = 0;
    while let Some(first) = list.get(i) {
        if quotes(first) {
            let run: Vec<&Shown> = list.iter().skip(i).take_while(|s| quotes(s)).collect();
            i += run.len();
            ui.add_space(look.space.s);
            kit::callout(ui, glyph, ON_YOUR_PC, |ui| {
                for piece in run {
                    let name = name_of(piece);
                    let line = piece.line();
                    match piece {
                        Shown::Item(_) => bullet(ui, |ui| {
                            running_text(
                                ui,
                                &name,
                                line,
                                look.scale.reading,
                                s.on_accent_fill,
                                s.on_accent_fill,
                            )
                        }),
                        _ => running_text(
                            ui,
                            &name,
                            line,
                            look.scale.reading,
                            s.on_accent_fill,
                            s.on_accent_fill,
                        ),
                    }
                }
            });
            ui.add_space(look.space.s);
            continue;
        }
        i += 1;
        let name = name_of(first);
        match first {
            Shown::Heading(t) => {
                ui.add_space(look.space.m);
                let r = ui.label(
                    RichText::new(t.text.as_str())
                        .size(look.scale.subheading)
                        .family(fonts::semibold_in(ui.ctx()))
                        .color(s.text),
                );
                let text = t.text.clone();
                r.widget_info(|| {
                    let mut info =
                        egui::WidgetInfo::labeled(egui::WidgetType::Other, true, name.as_str());
                    info.current_text_value = Some(text.clone());
                    info
                });
                ui.add_space(look.space.xs);
            }
            Shown::Paragraph(t) => {
                ui.add_space(look.space.xs);
                running_text(ui, &name, t, look.scale.reading, s.text, s.accent);
                ui.add_space(look.space.xs);
            }
            Shown::Item(t) => bullet(ui, |ui| {
                running_text(ui, &name, t, look.scale.reading, s.text, s.accent)
            }),
        }
    }
}

/// An item of a list: a bullet, then `add` in the rest of the width.
fn bullet(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let look = look::current(ui.ctx());
    ui.horizontal_top(|ui| {
        ui.add_space(look.space.s);
        ui.label(RichText::new("\u{2022}").size(look.scale.reading));
        ui.vertical(|ui| add(ui));
    });
}
