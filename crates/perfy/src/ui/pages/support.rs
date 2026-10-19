//! The Hardware support card, first on Sensors & coverage, and its line on Now (ui.md §3.8.1, DEC-151): one row
//! per component from [`crate::ui::support::assess`] with its state, the device it names and one line per missing
//! or unchecked part, then the invitation to report on Perfy's GitHub project page (named in words: the window has
//! no network and shows no link) with the button that saves the redacted report to the Documents folder
//! (HW-REPORT-BUTTON, [`crate::ui::report_save`]).

use crate::ui::app::App;
use crate::ui::support::{self, Component, LineKind, Row, State, Support};
use crate::ui::tone::Tone;
use crate::ui::widgets;
use eframe::egui::{self, RichText};

/// The card's title.
pub const TITLE: &str = "Hardware support";

/// The accessible name of the card's summary line.
pub const SUMMARY: &str = "Hardware support summary";

/// The accessible name of the invitation.
pub const INVITATION_NAME: &str = "Hardware support invitation";

/// The invitation, last in the card.
pub const INVITATION: &str = "If Perfy does not support a component of this computer, or only in part, please open \
                              an issue on Perfy's GitHub project page: name the component and copy its lines \
                              above, then attach the report that \"Save the report\" writes to your Documents \
                              folder. The report is redacted: it holds no user or computer names, profile paths, \
                              e-mail addresses, SIDs, UUIDs or MAC addresses. Read it before you send it.";

pub use crate::ui::report_save::{OPEN_FOLDER, SAVE_REPORT, STATUS_NAME as REPORT_STATUS};

/// The line of a card drawn while the service is not connected.
pub const DISCONNECTED: &str =
    "Not connected: these states come from the last status the service sent.";

/// The accessible name of the Now line.
pub const NOTICE: &str = "Hardware support notice";

/// The Now line's button that opens the card.
pub const SHOW: &str = "Show hardware support";

/// The Now line's button that hides it until a new limitation appears.
pub const DISMISS: &str = "Dismiss";

/// The accessible name of a component's state: `CPU support`.
pub fn state_name(c: Component) -> String {
    format!("{} support", c.title())
}

/// The accessible name of the device a component names: `CPU hardware`.
pub fn device_name(c: Component) -> String {
    format!("{} hardware", c.title())
}

/// The accessible name of a component's line `i` (from 0): `CPU support, line 1`.
pub fn line_name(c: Component, i: usize) -> String {
    format!("{} support, line {}", c.title(), i.saturating_add(1))
}

/// The tone of a state (ui.md §4): a good dot while Supported, the attention dot for a limitation, weak otherwise.
pub fn state_tone(state: State) -> Tone {
    match state {
        State::Supported => Tone::Good,
        State::Partial | State::NotSupported => Tone::Attention,
        State::Absent | State::NotChecked => Tone::Weak,
    }
}

/// The key of the request to scroll to the card (set by the Now line's button).
fn scroll_id() -> egui::Id {
    egui::Id::new("perfy-hardware-support-scroll")
}

/// Asks Sensors & coverage to scroll to the card when it is next drawn.
pub fn request_scroll(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(scroll_id(), true));
}

/// A label with an accessible name and its text as value.
fn named(ui: &mut egui::Ui, name: &str, text: RichText, value: &str) -> egui::Response {
    let r = ui.add(egui::Label::new(text).wrap());
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    r
}

/// One cell of `width` points whose content wraps.
fn cell<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            add(ui)
        },
    )
    .inner
}

/// The card, first on Sensors & coverage; scrolled to when the Now line asked for it.
pub fn card(ui: &mut egui::Ui, app: &mut App) {
    let assessed = support::assess(&support::Input::from_model(&app.model));
    let live = app.model.is_connected();
    let rect = ui
        .scope(|ui| {
            crate::ui::pages::sensors::page_card(ui, TITLE, |ui| {
                body(ui, &assessed, live);
                report_row(ui, app);
            })
        })
        .response
        .rect;
    let asked = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<bool>(scroll_id()))
        .unwrap_or(false);
    if asked {
        ui.scroll_to_rect(rect, Some(egui::Align::TOP));
    }
}

fn body(ui: &mut egui::Ui, assessed: &Support, live: bool) {
    if !live {
        ui.label(RichText::new(DISCONNECTED).weak());
    }
    widgets::named_value(ui, SUMMARY, &assessed.summary(), false);
    ui.add_space(4.0);
    // BC-406: columns of fixed width, so a long device name or line wraps instead of widening the page.
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let key_width = (width * 0.25).clamp(90.0, 180.0);
    for row in &assessed.rows {
        component(ui, row, live, key_width - gap, width - key_width - gap);
        ui.add_space(2.0);
    }
    ui.separator();
    widgets::named_value(ui, INVITATION_NAME, INVITATION, false);
}

/// The button that saves the redacted report, and under it what happened: the file it wrote with "Open the folder",
/// or why it did not (HW-REPORT-BUTTON). The state is on a line of its own, so that it wraps (BC-305).
fn report_row(ui: &mut egui::Ui, app: &mut App) {
    use crate::ui::report_save::{self, ReportSave};
    let waiting = matches!(app.report, ReportSave::Waiting { .. });
    if ui
        .add_enabled(!waiting, egui::Button::new(SAVE_REPORT))
        .on_hover_text("Writes the redacted report to a new file in your Documents folder")
        .clicked()
    {
        report_save::start(app);
    }
    match app.report.clone() {
        ReportSave::Idle => {}
        ReportSave::Waiting { .. } => {
            named(
                ui,
                REPORT_STATUS,
                RichText::new(report_save::WRITING).weak(),
                report_save::WRITING,
            );
        }
        ReportSave::Saved(saved) => {
            let text = format!("Saved to {}", saved.shown);
            named(ui, REPORT_STATUS, RichText::new(&text), &text);
            if ui.button(OPEN_FOLDER).clicked() {
                report_save::show(app, &saved);
            }
        }
        ReportSave::Failed(why) => {
            ui.horizontal_top(|ui| {
                widgets::dot(ui, Tone::Attention.colour(ui));
                named(ui, REPORT_STATUS, RichText::new(&why), &why);
            });
        }
    }
}

fn component(ui: &mut egui::Ui, row: &Row, live: bool, key_width: f32, value_width: f32) {
    let c = row.component;
    ui.horizontal_top(|ui| {
        cell(ui, key_width, |ui| {
            ui.horizontal(|ui| {
                let tone = state_tone(row.state);
                if tone == Tone::Weak {
                    widgets::dot_space(ui);
                } else if live {
                    widgets::dot(ui, tone.colour(ui));
                } else {
                    widgets::dot(ui, Tone::Weak.colour(ui));
                }
                ui.label(RichText::new(c.title()).strong());
            });
        });
        cell(ui, value_width, |ui| {
            ui.horizontal_wrapped(|ui| {
                let word = row.state.word();
                let text = if row.state.is_limit() {
                    RichText::new(word).strong()
                } else {
                    RichText::new(word)
                };
                named(ui, &state_name(c), text, word);
                if !row.device.is_empty() {
                    named(
                        ui,
                        &device_name(c),
                        RichText::new(&row.device).weak(),
                        &row.device,
                    );
                }
            });
            for (i, line) in row.lines.iter().enumerate() {
                let text = RichText::new(&line.text);
                let text = match line.kind {
                    LineKind::Missing | LineKind::Unchecked => text,
                    LineKind::NotNow | LineKind::Note => text.weak(),
                };
                named(ui, &line_name(c, i), text, &line.text);
            }
        });
    });
}

/// The line on Now while a component is Partial or Not supported and the user did not dismiss its limitations:
/// the components and their states, a button that opens the card, and Dismiss (kept in `ui.toml`). Nothing while
/// the service is not connected.
pub fn now_line(ui: &mut egui::Ui, app: &mut App) {
    if !app.model.is_connected() {
        return;
    }
    let assessed = support::assess(&support::Input::from_model(&app.model));
    let Some(text) = assessed.notice() else {
        return;
    };
    let keys = assessed.limit_keys();
    if keys.is_subset(&app.view.support_dismissed) {
        return;
    }
    ui.add_space(4.0);
    // The text wraps beside the dot, not under it, and the buttons stand under the text (BC-305: a wrapping label
    // in a flowing row runs under the widgets after it).
    ui.horizontal_top(|ui| {
        widgets::dot(ui, Tone::Attention.colour(ui));
        ui.vertical(|ui| {
            widgets::named_value(ui, NOTICE, &text, false);
            ui.horizontal(|ui| {
                if ui.button(SHOW).clicked() {
                    app.page = crate::ui::app::Page::Sensors;
                    request_scroll(ui.ctx());
                }
                if ui.button(DISMISS).clicked() {
                    app.dismiss_support(keys);
                }
            });
        });
    });
}
