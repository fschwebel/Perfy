//! The cursor's readout of Measurements (docs/design/ui.md §3.2, N25): the second the cursor is on, and the button
//! "What limited this?" that opens Bottlenecks on that second with its Explain panel open.
//!
//! The readout keeps the latest second the pointer was on, so that the pointer can leave the charts and reach the
//! button. Before any second, the button is disabled and says why.

use super::HistoryState;
use super::chart::cursor_label;
use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::pages::timeline;
use crate::ui::widgets;
use eframe::egui;
use perfy_model::time::Timestamp;

/// The label of the button that opens Bottlenecks on the cursor's second.
pub const WHAT_LIMITED: &str = "What limited this?";

/// The readout's text before the pointer was on a chart.
pub const NO_CURSOR: &str = "Cursor: point at a chart";

impl HistoryState {
    /// The second the readout names: the cursor, else the latest one the pointer was on, when the page range still
    /// holds it.
    pub(super) fn readout_second(&self, (from, to): (Timestamp, Timestamp)) -> Option<Timestamp> {
        self.cursor_x
            .or(self.cursor_held)
            .filter(|t| *t >= from && *t <= to)
    }
}

/// The text of the readout for `at` in the page range `range`.
fn text(profile: &FormatProfile, at: Option<Timestamp>, range: (Timestamp, Timestamp)) -> String {
    at.map_or_else(
        || NO_CURSOR.to_owned(),
        |t| format!("Cursor: {}", cursor_label(profile, t, range)),
    )
}

/// Draws the readout above the charts; a click on the button opens Bottlenecks on the second.
pub(super) fn show(
    ui: &mut egui::Ui,
    app: &mut App,
    range: (Timestamp, Timestamp),
    profile: &FormatProfile,
) {
    let at = app.history.readout_second(range);
    ui.horizontal_wrapped(|ui| {
        widgets::named_value(ui, "Measurements cursor", &text(profile, at, range), false);
        let button = ui
            .add_enabled(at.is_some(), egui::Button::new(WHAT_LIMITED))
            .on_hover_text("Open Bottlenecks on this second, with its explanation")
            .on_disabled_hover_text("Point at a chart to choose a second");
        if button.clicked()
            && let Some(at) = at
        {
            timeline::open_second(app, at);
        }
    });
}
