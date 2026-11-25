//! Hardware support (ui.md §3.8.1, DEC-151) on Components and its line on Now. Each component's state, device and
//! lines from [`crate::ui::support::assess`] are drawn by its row of Components (DEC-212: the chip, the reason under
//! the row, What Perfy reads); this module keeps their accessible names, the card that closes Components (DEC-248,
//! HRS-1: the button that copies the whole hardware report for the body of an issue, redacted and escaped, as
//! `perfy report --hardware` writes it, the button that asks Windows to open the "Hardware support" issue form in
//! the browser (item 439: Perfy makes no connection and shows no link), the invitation to copy, open the form and
//! paste, with the button that saves the same report to the Documents folder, [`crate::ui::report_save`]) and the
//! line on Now.

use crate::ui::app::App;
use crate::ui::support::{Component, State};
use crate::ui::tone::Tone;
use crate::ui::widgets;
use eframe::egui::{self, RichText};

/// The card's title.
pub const TITLE: &str = "Hardware support";

/// The accessible name of the card's summary line.
pub const SUMMARY: &str = "Hardware support summary";

/// The accessible name of the invitation.
pub const INVITATION_NAME: &str = "Hardware support invitation";

/// The button that copies the hardware report to the clipboard (DEC-248, HRS-1).
pub const COPY_REPORT: &str = "Copy the report";

/// The accessible name of the line under it, which says what was copied.
pub const COPY_STATUS: &str = "Copy status";

/// The line under "Copy the report" after a copy of `chars` characters.
pub fn copied(chars: usize) -> String {
    format!("Copied the hardware report to the clipboard, redacted ({chars} characters).")
}

/// The line under "Copy the report" when the report has `chars` characters, more than an issue's text takes
/// ([`crate::ui::report_save::COPY_LIMIT`]): nothing was copied.
pub fn too_long(chars: usize) -> String {
    format!(
        "Not copied: the hardware report has {chars} characters, too long for an issue's text. Save the report and \
         attach the file."
    )
}

/// The button that asks Windows to open the "Hardware support" issue form in the default browser (item 439); its
/// hover text is the address.
pub const OPEN_FORM: &str = "Open the issue form";

/// The accessible name of the line under it, which says what happened.
pub const FORM_STATUS: &str = "Issue form status";

/// The address that the button opens, the only one the window ever asks Windows to open.
pub use perfy_win::helper::HARDWARE_SUPPORT_FORM as FORM_URL;

/// The line under "Open the issue form" once Windows took the address.
pub const FORM_OPENED: &str = "Opened the issue form in your browser.";

/// The line under "Open the issue form" when it was not opened: `why`, then where the form is in words.
pub fn form_not_opened(why: &str) -> String {
    format!(
        "The issue form was not opened: {}. On Perfy's GitHub project page, choose Issues, New issue, then \
         \"Hardware support\".",
        why.trim_end_matches('.')
    )
}

/// The invitation, last in the card: three steps (copy the report, open the form with the button, paste it; it does
/// not ask for a reading of the redacted report, too long for that), then what the report holds and what it leaves
/// out. The leaves-out list names what the report
/// removes (`cli::redact::CLASSES` and the inventory scope, `cli::hwreport::HARDWARE_ONLY`); the report holds no
/// program names and no record of what the user did; its readings are the sensors' of the last 10 minutes.
pub const INVITATION: &str = "If Perfy does not support a component of this computer, or only in part, press \
                              \"Copy the report\", press \"Open the issue form\" to open the \"Hardware support\" \
                              form on Perfy's GitHub project page in your browser, and paste the report in the \
                              form. If the report is too long to paste, attach \
                              the file that \"Save the report\" writes to your Documents folder instead. The report \
                              holds the hardware, the state of each source, the sensors' readings of the last 10 \
                              minutes and the versions of the vendor files, with no program names and no record of \
                              what you did. It leaves \
                              out user and computer names, profile paths, e-mail addresses, SIDs, UUIDs, MAC \
                              addresses, network adapter names and every part of the inventory that is not \
                              hardware.";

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
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    r
}

/// The card that closes Components: the button that copies the hardware report for an issue, the invitation to
/// report, and the button that saves the same redacted report.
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

/// The button that copies the whole hardware report for the body of an issue, and under it, on a line of its own
/// (BC-305), what it copied (DEC-248, HRS-1): the text `perfy report --hardware` writes for the window's answers
/// ([`crate::ui::report_save::copy`]), redacted and escaped, so no link, image or HTML can come from a device
/// string. A report over [`crate::ui::report_save::COPY_LIMIT`] characters is not copied, and the line says so.
fn copy_row(ui: &mut egui::Ui, app: &mut App) {
    use crate::ui::report_save::Copied;
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        if ui
            .button(COPY_REPORT)
            .on_hover_text("Copies the whole hardware report, redacted, for the body of an issue")
            .clicked()
        {
            app.support_copied = Some(crate::ui::report_save::copy(app, ui.ctx()));
        }
        // Windows opens the address in the browser: Perfy itself makes no connection. The address is the hover text.
        if ui.button(OPEN_FORM).on_hover_text(FORM_URL).clicked() {
            app.support_form = Some(app.local.open_url(FORM_URL));
        }
    });
    if let Some(form) = app.support_form.clone() {
        let (text, ok) = match form {
            Ok(()) => (FORM_OPENED.to_owned(), true),
            Err(why) => (form_not_opened(&why), false),
        };
        ui.horizontal_top(|ui| {
            if !ok {
                widgets::dot(ui, Tone::Attention.colour(ui));
            }
            named(ui, FORM_STATUS, RichText::new(&text), &text);
        });
    }
    if let Some(copied_state) = app.support_copied {
        let text = match copied_state {
            Copied::Done(chars) => copied(chars),
            Copied::TooLong(chars) => too_long(chars),
        };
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
        .on_hover_text("Writes the redacted hardware report to a new file in your Documents folder")
        .clicked()
    {
        report_save::start(app, ui.ctx());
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
    let assessed = app.model.support();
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
