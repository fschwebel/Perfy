//! Hardware support (ui.md §3.8.1, DEC-151) on Components and its line on Now. Each component's state, device and
//! lines from [`crate::ui::support::assess`] are drawn by its row of Components (DEC-212: the chip, the reason under
//! the row, What Perfy reads); this module keeps their accessible names, the card that closes Components (the
//! button that copies the rows for an issue, HR-2: redacted and escaped as the hardware report's "Hardware support"
//! section, `cli::hwreport::copy_text`, then the invitation to report on Perfy's GitHub project page, named in words:
//! the window has no network and shows no link, with the button that saves the redacted report to the Documents
//! folder, HW-REPORT-BUTTON, [`crate::ui::report_save`]) and the line on Now.

use crate::ui::app::App;
use crate::ui::support::{self, Component, State};
use crate::ui::tone::Tone;
use crate::ui::widgets;
use eframe::egui::{self, RichText};

/// The card's title.
pub const TITLE: &str = "Hardware support";

/// The accessible name of the card's summary line.
pub const SUMMARY: &str = "Hardware support summary";

/// The accessible name of the invitation.
pub const INVITATION_NAME: &str = "Hardware support invitation";

/// The button that copies the card's rows to the clipboard (HR-2).
pub const COPY_LINES: &str = "Copy these lines";

/// The accessible name of the line under it, which says what was copied.
pub const COPY_STATUS: &str = "Copy status";

/// The line under "Copy these lines" after a copy of `rows` rows.
pub fn copied(rows: usize) -> String {
    format!("Copied the {rows} rows to the clipboard, redacted.")
}

/// The invitation, last in the card: it names both buttons and what their redaction removes.
pub const INVITATION: &str = "If Perfy does not support a component of this computer, or only in part, please open \
                              an issue on Perfy's GitHub project page: paste the lines that \"Copy these lines\" \
                              copies, then attach the report that \"Save the report\" writes to your Documents \
                              folder. Both are redacted: they hold no user or computer names, profile paths, e-mail \
                              addresses, SIDs, UUIDs, MAC addresses or network adapter names. Read them before you \
                              send them.";

pub use crate::ui::report_save::{OPEN_FOLDER, SAVE_REPORT, STATUS_NAME as REPORT_STATUS};

/// The line of a card drawn while the service is not connected, from the last status it sent.
pub const DISCONNECTED: &str =
    "Not connected: these states come from the last status the service sent.";

/// The line of a card drawn while the service is not connected and sent no status yet (LV-13, BC-2855: the card
/// said its states came from a last status that was never received).
pub const DISCONNECTED_NO_STATUS: &str = "Not connected: no status received from the service yet.";

/// The "Not connected" line of the card, the copied lines and the hardware report: [`DISCONNECTED`] when a status
/// was received, else [`DISCONNECTED_NO_STATUS`].
pub fn disconnected_line(has_status: bool) -> &'static str {
    if has_status {
        DISCONNECTED
    } else {
        DISCONNECTED_NO_STATUS
    }
}

/// The accessible name of the Now line.
pub const NOTICE: &str = "Hardware support notice";

/// The Now line's button that opens Components at the limited components.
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
        State::Absent | State::NotChecked | State::Off => Tone::Weak,
    }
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

/// The card that closes Components: the button that copies the components' support rows for an issue, the
/// invitation to report, and the button that saves the redacted report.
pub fn report_card(ui: &mut egui::Ui, app: &mut App) {
    crate::ui::pages::sensors::page_card(ui, TITLE, |ui| {
        copy_row(ui, app);
        ui.separator();
        widgets::named_value(ui, INVITATION_NAME, INVITATION, false);
        report_row(ui, app);
    });
}

/// The accessible name of a row's "Why?": `CPU why`.
pub fn why_name(c: Component) -> String {
    format!("{} why", c.title())
}

/// The button that copies the card's rows for the body of an issue, and under it, on a line of its own (BC-305),
/// what it copied (HR-2). The rows are assessed again with the facts redacted (`Redactor::inventory_value`: an
/// adapter's alias is the user's free text) and written as the hardware report's "Hardware support" section
/// (`cli::hwreport::copy_text`): redacted and escaped, so no link, image or HTML can come from a device string.
fn copy_row(ui: &mut egui::Ui, app: &mut App) {
    ui.add_space(2.0);
    if ui
        .button(COPY_LINES)
        .on_hover_text("Copies the rows above, redacted, for the body of an issue")
        .clicked()
    {
        let redactor = crate::cli::redact::Redactor::from_env();
        let assessed = support::assess(
            &support::Input::from_model(&app.model)
                .map_facts(|k, v| redactor.inventory_value(k, v)),
        );
        let text = crate::cli::hwreport::copy_text(
            &assessed,
            &perfy_model::build::version_text(),
            app.clock.now_utc(),
            (app.model.is_connected(), app.model.status.is_some()),
            Some(&redactor),
        );
        ui.ctx().copy_text(text);
        app.support_copied = Some(assessed.rows.len());
    }
    if let Some(rows) = app.support_copied {
        let text = copied(rows);
        named(ui, COPY_STATUS, RichText::new(&text).weak(), &text);
    }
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

/// The line on Now while a component is Partial or Not supported and the user did not dismiss its limitations:
/// the components and their states, a button that opens Components with those components' rows open (DEC-212),
/// scrolled to the first, and Dismiss (kept in `ui.toml`). Nothing while the service is not connected.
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
    // DEC-177 (1): one row, the buttons at its right end; the text wraps beside the dot in the room left of them,
    // never under the buttons (BC-305: a wrapping label in a flowing row runs under the widgets after it).
    ui.horizontal_top(|ui| {
        widgets::dot(ui, Tone::Attention.colour(ui));
        let buttons =
            button_width(ui, SHOW) + button_width(ui, DISMISS) + 2.0 * ui.spacing().item_spacing.x;
        let room = (ui.available_width() - buttons - widgets::scroll_bar_overlap(ui)).max(120.0);
        ui.allocate_ui_with_layout(
            egui::vec2(room, 0.0),
            egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
            |ui| {
                ui.set_max_width(room);
                widgets::named_value(ui, NOTICE, &text, false);
            },
        );
        if ui.button(SHOW).clicked() {
            let limited: Vec<Component> = assessed
                .rows
                .iter()
                .filter(|r| r.state.is_limit())
                .map(|r| r.component)
                .collect();
            if let Some(first) = limited.first().copied() {
                crate::ui::pages::components::reveal(
                    ui.ctx(),
                    app,
                    &limited,
                    first,
                    crate::ui::pages::components::Part::Row,
                );
            }
        }
        if ui.button(DISMISS).clicked() {
            app.dismiss_support(keys);
        }
    });
}

/// The width of a button showing `text` in the body font, with its padding.
fn button_width(ui: &egui::Ui, text: &str) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        egui::TextStyle::Button.resolve(ui.style()),
        egui::Color32::PLACEHOLDER,
    );
    galley.size().x + 2.0 * ui.spacing().button_padding.x
}
