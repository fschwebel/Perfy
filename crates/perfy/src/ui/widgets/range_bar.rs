//! The range bar of History and the Timeline (UIR-27, LUI-40): one component, so that both pages offer the same
//! controls with the same labels, step sizes and keys.
//!
//! - The presets in one Tab stop (`option_row`), then "Custom", which opens the "From" and "To" fields.
//! - On a page that has one (Measurements, item 295), "Whole history overview", a toggle that opens the overview of the whole
//!   stored history under the row ([`Bar::overview`]); Bottlenecks has none.
//! - "Earlier" and "Later" move the range by half its length (keys `[` and `]`), "Zoom out" doubles it (key `-`),
//!   "Back" returns to the previous range, "Now" keeps the length and ends the range now (key End).
//! - "Follow live" keeps a range that ends now moving with the clock; "Refresh" (F5) asks again.
//!
//! The row wraps on narrow pages between its groups without a separator at the start of a row
//! (`widgets::separate`, item 295, BC-2994).
//!
//! The pages own the range (one range for Measurements and Bottlenecks, item 297) and Measurements draws the overview;
//! this module draws the bar, reads its keys and says what was asked ([`Action`]). [`stepped`] is the arithmetic of
//! the steps.

use crate::ui::widgets::{self, option_row::option_row};
use eframe::egui;
use perfy_model::time::Timestamp;

/// A step of the range bar or of its keys (UIR-27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Half the range earlier (`[`).
    Earlier,
    /// Half the range later (`]`), not beyond now.
    Later,
    /// Twice the range around its middle (`-`).
    ZoomOut,
    /// The same length ending now, following live data (End).
    Now,
}

/// The earliest start of a range: the collector refuses queries from before 2000-01-01 UTC
/// (`perfy_store::query::QUERY_MIN`).
pub const OLDEST: Timestamp = Timestamp::from_secs(946_684_800);

/// The range `(from, to)` after `step` at `now`: "Earlier" and "Later" move it by half its length, "Zoom out"
/// doubles it around its middle, "Now" keeps its length and ends it at `now`. A range never ends after `now` nor
/// starts before [`OLDEST`]; it is moved, keeping its length, to stay within them.
pub fn stepped(
    (from, to): (Timestamp, Timestamp),
    step: Step,
    now: Timestamp,
) -> (Timestamp, Timestamp) {
    let len = to.micros_since(from).max(1);
    let half = len / 2;
    let (mut a, mut b) = (from.micros(), to.micros());
    match step {
        Step::Earlier => (a, b) = (a.saturating_sub(half), b.saturating_sub(half)),
        Step::Later => (a, b) = (a.saturating_add(half), b.saturating_add(half)),
        Step::ZoomOut => (a, b) = (a.saturating_sub(half), b.saturating_add(len - half)),
        Step::Now => (a, b) = (now.micros().saturating_sub(len), now.micros()),
    }
    if b > now.micros() {
        a = a.saturating_sub(b - now.micros());
        b = now.micros();
    }
    if a < OLDEST.micros() {
        b = b
            .saturating_add(OLDEST.micros() - a)
            .min(now.micros().max(OLDEST.micros() + 1));
        a = OLDEST.micros();
    }
    (Timestamp::from_micros(a), Timestamp::from_micros(b))
}

/// The steps asked with the keys `[`, `]`, `-` and End this frame, unless a text field has the keyboard. The bracket
/// and minus keys are read as typed characters, so that they work on every keyboard layout.
pub fn key_steps(ui: &egui::Ui) -> Vec<Step> {
    if ui.ctx().egui_wants_keyboard_input() {
        return Vec::new();
    }
    ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Text(t) if t == "[" => Some(Step::Earlier),
                egui::Event::Text(t) if t == "]" => Some(Step::Later),
                egui::Event::Text(t) if t == "-" => Some(Step::ZoomOut),
                egui::Event::Key {
                    key: egui::Key::End,
                    pressed: true,
                    ..
                } => Some(Step::Now),
                _ => None,
            })
            .collect()
    })
}

/// What the bar shows: the page's presets and which one is chosen, and which controls can act.
#[derive(Debug, Clone)]
pub struct Bar<'a> {
    pub presets: &'a [&'a str],
    /// The chosen preset; `None` while a span replaces it.
    pub current: Option<usize>,
    pub custom_open: bool,
    /// Whether a range is known (the steps need one).
    pub known: bool,
    pub can_later: bool,
    pub can_back: bool,
    pub follow: bool,
    /// The hover text of "Custom".
    pub custom_hint: &'a str,
    /// The overview toggle ([`OVERVIEW`]) and whether the overview is open; `None` on a page without one.
    pub overview: Option<bool>,
}

/// The label of the toggle that opens the overview of the whole stored history under the row (item 295).
pub const OVERVIEW: &str = "Whole history overview";

/// The hover text of [`OVERVIEW`].
pub const OVERVIEW_HINT: &str = "Show the whole stored history under this row: the load, the gaps and the range \
                                 shown; drag on it to choose a range";

/// What the user asked on the bar this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Preset(usize),
    ToggleCustom,
    /// Open or close the overview ([`Bar::overview`]).
    ToggleOverview,
    Step(Step),
    Back,
    Follow(bool),
    Refresh,
}

/// Draws the range bar of `bar` and returns what was asked, the keys' steps first (read only when `keys`).
pub fn show(ui: &mut egui::Ui, bar: &Bar<'_>, keys: bool) -> Vec<Action> {
    let mut out: Vec<Action> = if keys {
        key_steps(ui).into_iter().map(Action::Step).collect()
    } else {
        Vec::new()
    };
    ui.horizontal_wrapped(|ui| {
        // One Tab stop, changed with Left and Right (UIR-36); no preset is chosen while a span replaces it.
        let picked = option_row(ui, "Range:", bar.presets, bar.current);
        if let Some(i) = picked.picked
            && Some(i) != bar.current
        {
            out.push(Action::Preset(i));
        }
        if ui
            .selectable_label(bar.custom_open, "Custom")
            .on_hover_text(bar.custom_hint)
            .clicked()
        {
            out.push(Action::ToggleCustom);
        }
        // Item 295: a toggle, reached with Tab like "Custom"; selected while the overview is open.
        if let Some(open) = bar.overview
            && ui
                .selectable_label(open, OVERVIEW)
                .on_hover_text(OVERVIEW_HINT)
                .clicked()
        {
            out.push(Action::ToggleOverview);
        }
        // Item 295 (BC-2994): no separator starts a row of a narrow page.
        let next = widgets::button_width(ui, "Earlier");
        widgets::separate(ui, next);
        let steps = [
            (
                Step::Earlier,
                "Earlier",
                "Half the range earlier ([)",
                bar.known,
            ),
            (
                Step::Later,
                "Later",
                "Half the range later (])",
                bar.can_later,
            ),
            (Step::ZoomOut, "Zoom out", "Twice the range (-)", bar.known),
        ];
        for (step, label, hint, enabled) in steps {
            if ui
                .add_enabled(enabled, egui::Button::new(label))
                .on_hover_text(hint)
                .clicked()
            {
                out.push(Action::Step(step));
            }
        }
        if ui
            .add_enabled(bar.can_back, egui::Button::new("Back"))
            .on_hover_text("The previous range")
            .clicked()
        {
            out.push(Action::Back);
        }
        if ui
            .add_enabled(bar.known, egui::Button::new("Now"))
            .on_hover_text("The same length ending now (End)")
            .clicked()
        {
            out.push(Action::Step(Step::Now));
        }
        let next = widgets::checkbox_width(ui, "Follow live");
        widgets::separate(ui, next);
        let mut follow = bar.follow;
        if ui.checkbox(&mut follow, "Follow live").changed() {
            out.push(Action::Follow(follow));
        }
        if ui
            .button("Refresh")
            .on_hover_text("Query again (F5)")
            .clicked()
        {
            out.push(Action::Refresh);
        }
    });
    out
}

/// The row of "Custom", while it is open: the "From" and "To" fields with the hint `pattern`, "Show" (or Enter in
/// a field). Returns whether the range was submitted.
pub fn custom_row(
    ui: &mut egui::Ui,
    (from, to): (&mut String, &mut String),
    pattern: &str,
) -> bool {
    let mut submit = false;
    ui.horizontal_wrapped(|ui| {
        for (name, text) in [("From", from), ("To", to)] {
            let label = ui.label(name);
            let r = ui.add(
                widgets::text_field(text)
                    .desired_width(130.0)
                    .hint_text(pattern),
            );
            r.clone().labelled_by(label.id);
            submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        }
        submit |= ui.button("Show").clicked();
        ui.label(format!("local time, {pattern}"));
    });
    submit
}
