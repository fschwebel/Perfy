//! The status line of Measurements (item 296 STATUS-LINE, DEC-214; docs/design/ui.md §3.2): one weak line between the
//! View row and the charts, in cells of a fixed width (BC-600), so that a text changing with the clock, the data or
//! the pointer never moves another part of the line or the charts under it:
//!
//! - the range: "<date> <time> to <time> (<length>), UTC+02:00, raw samples" (`range::line_text`), with ", updating"
//!   while the charts show another range; on hover, what the line and the band of a chart are (`range::line_hint`);
//! - the page's gaps: "Gaps in range: 1 no data (5 s), 1 sleep (10 s)", or "No gaps in range";
//! - the cursor: "Cursor: 14:03:22" (the second under the pointer, with the date when the range spans days) or
//!   "Cursor: point at a chart", and at its end the button "What limited this?", which opens Bottlenecks on that
//!   second with its Explain panel open (N25).
//!
//! Each cell is as wide as the longest ordinary text of its part, measured in the font in use (a range of weeks in
//! minute rollups while updating, two gap causes with long durations, a cursor with its date), at most the page's
//! width; the line wraps whole cells, so that its shape depends on the page's width only. A text longer than its
//! cell is cut with an ellipsis, and the cell's node and hover text hold the whole text. Before, the range line, the
//! page's gap line and the cursor's row were three lines whose widths followed their texts.
//!
//! The readout keeps the latest second the pointer was on, so that the pointer can leave the charts and reach the
//! button. Before any second, the button is disabled and says why.

use super::chart::cursor_label;
use super::gaps::Interval;
use super::{GAPS_NAME, HistoryState, legend, range};
use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::pages::timeline;
use crate::ui::widgets::live::texts_width;
use eframe::egui;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{GapReason, Tier};

/// The label of the button that opens Bottlenecks on the cursor's second.
pub const WHAT_LIMITED: &str = "What limited this?";

/// The readout's text before the pointer was on a chart.
pub const NO_CURSOR: &str = "Cursor: point at a chart";

/// Why "What limited this?" is disabled on a second before the last 31 days of the range (SD9).
pub const OUTSIDE_BOTTLENECKS: &str =
    "Bottlenecks shows the last 31 days of this range: point at a second within them";

/// The text of the gaps cell when the page range has none.
pub const NO_GAPS: &str = "No gaps in range";

/// The name of the range cell.
pub const RANGE_NAME: &str = "Measurements range";

/// The name of the cursor cell.
pub const CURSOR_NAME: &str = "Measurements cursor";

/// The room between two cells, in points.
const CELL_GAP: f32 = 14.0;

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

/// The text of the gaps cell: the page's gaps per cause over `(from, to)` (`legend::gap_summary`), their parts of no
/// data inside the not-read spans `not_read` of the same series counted as "not read" (item 585,
/// `legend::chart_gap_text`), with the count of older spans those series left out, `left_out` (review
/// 585-window-3), else [`NO_GAPS`].
pub(super) fn gaps_text(
    profile: &FormatProfile,
    (page, (not_read, left_out)): (&[Interval], super::gaps::Unread<'_>),
    (from, to): (Timestamp, Timestamp),
) -> String {
    legend::chart_gap_text(page, (not_read, left_out), (from, to), profile)
        .unwrap_or_else(|| NO_GAPS.to_owned())
}

/// The widths of the range, gaps and cursor texts of the status line: those of their longest ordinary texts in the
/// body font of `ui`, so that the cells never depend on the data.
fn widths(ui: &egui::Ui, profile: &FormatProfile) -> [f32; 3] {
    // 2026-12-28 18:58:58 UTC and four weeks and eight hours later: a date on both ends, across the turn of a year.
    let from = Timestamp::from_secs(1_798_484_338);
    let to = Timestamp::from_secs(1_798_484_338 + 28 * 86_400 + 8 * 3_600 + 8 * 60 + 8);
    let range = format!(
        "{}, updating",
        range::line_text(profile, (from, to), Tier::Minute)
    );
    // Two causes, one of the longest name, with long durations: a week with nightly sleeps and a stop.
    let gaps = format!(
        "Gaps in range: 7 {} ({}), 1 {} ({})",
        legend::gap_label(GapReason::Suspend),
        profile.duration(138_840.0),
        legend::gap_label(GapReason::RecordingStopped),
        profile.duration(1_494.0)
    );
    let cursor = text(profile, Some(from), (from, to));
    [
        texts_width(ui, [range.as_str()]),
        texts_width(ui, [gaps.as_str(), NO_GAPS]),
        texts_width(ui, [cursor.as_str(), NO_CURSOR]),
    ]
}

/// A cell of the status line at `rect`: the named value `name` with `value` in the weak text colour, cut with an
/// ellipsis to the cell's width; its hover text is `hint`, after the whole value when it was cut.
fn cell(ui: &egui::Ui, rect: egui::Rect, name: &str, value: &str, hint: Option<&str>) {
    let response = ui.interact(rect, ui.scope_id().with(name), egui::Sense::hover());
    let colour = ui.visuals().weak_text_color();
    let mut job = egui::text::LayoutJob::single_section(
        value.to_owned(),
        egui::TextFormat::simple(egui::TextStyle::Body.resolve(ui.style()), colour),
    );
    job.wrap.max_width = rect.width().max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    let galley = ui.painter().layout_job(job);
    let cut = galley.elided;
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter()
        .with_clip_rect(rect)
        .galley(egui::pos2(rect.left(), top), galley, colour);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    let hover = match (cut, hint) {
        (true, Some(h)) => Some(format!("{value}\n{h}")),
        (true, None) => Some(value.to_owned()),
        (false, h) => h.map(str::to_owned),
    };
    if let Some(hover) = hover {
        response.on_hover_text(hover);
    }
}

/// Draws the status line of the page range `range` answered from `tier`, with the page's gaps `page_gaps`; a click
/// on "What limited this?" opens Bottlenecks on the cursor's second.
pub(super) fn show(
    ui: &mut egui::Ui,
    app: &mut App,
    (range, tier): ((Timestamp, Timestamp), Tier),
    page_gaps: (&[Interval], super::gaps::Unread<'_>),
    profile: &FormatProfile,
) {
    let at = app.history.readout_second(range);
    let updating = if app.history.is_updating() {
        ", updating"
    } else {
        ""
    };
    let range_text = format!("{}{updating}", range::line_text(profile, range, tier));
    let gaps_text = gaps_text(profile, page_gaps, range);
    let cursor_text = text(profile, at, range);
    let full = ui.available_width().max(1.0);
    let [range_w, gaps_w, cursor_w] = widths(ui, profile);
    let padding = ui.spacing().button_padding;
    let button_w = (ui
        .painter()
        .layout_no_wrap(
            WHAT_LIMITED.to_owned(),
            egui::TextStyle::Button.resolve(ui.style()),
            ui.visuals().text_color(),
        )
        .size()
        .x
        + 2.0 * padding.x)
        .max(ui.spacing().interact_size.x)
        .ceil();
    // One row's height: a button's, which is the tallest part.
    let height = (ui.text_style_height(&egui::TextStyle::Button) + 2.0 * padding.y)
        .max(ui.spacing().interact_size.y)
        .ceil();
    let spacing = ui.spacing().item_spacing.x;
    let cursor_cell = (cursor_w + spacing + button_w).min(full);
    let mut clicked = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = CELL_GAP;
        let (_, rect) = ui.allocate_space(egui::vec2(range_w.min(full), height));
        cell(
            ui,
            rect,
            RANGE_NAME,
            &range_text,
            Some(range::line_hint(tier)),
        );
        let (_, rect) = ui.allocate_space(egui::vec2(gaps_w.min(full), height));
        cell(ui, rect, GAPS_NAME, &gaps_text, None);
        let (_, rect) = ui.allocate_space(egui::vec2(cursor_cell, height));
        let text_width = (rect.width() - button_w - spacing).max(0.0);
        cell(
            ui,
            egui::Rect::from_min_size(rect.min, egui::vec2(text_width, height)),
            CURSOR_NAME,
            &cursor_text,
            None,
        );
        // The button at the cell's end, placed without moving the line's layout.
        let place = egui::Rect::from_min_max(
            egui::pos2((rect.right() - button_w).max(rect.left()), rect.top()),
            rect.max,
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(place)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        // SD9: Bottlenecks shows the last 31 days of a longer range.
        let shown = at.is_some_and(|t| t >= timeline::asked_part(range).0.0);
        clicked = child
            .add_enabled(shown, egui::Button::new(WHAT_LIMITED))
            .on_hover_text("Open Bottlenecks on this second, with its explanation")
            .on_disabled_hover_text(if at.is_some() {
                OUTSIDE_BOTTLENECKS
            } else {
                "Point at a chart to choose a second"
            })
            .clicked();
    });
    if clicked && let Some(at) = at {
        timeline::open_second(app, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 296: the gaps cell says when the range has none, and counts the page's gaps per cause otherwise.
    #[test]
    fn the_gaps_cell_counts_the_page_gaps_or_says_there_are_none() {
        let p = FormatProfile::day_first();
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let range = (t(0), t(100));
        assert_eq!(gaps_text(&p, (&[], (&[], 0)), range), NO_GAPS);
        let sleep = (t(10).micros(), t(20).micros(), GapReason::Suspend);
        assert_eq!(
            gaps_text(&p, (&[sleep], (&[], 0)), range),
            "Gaps in range: 1 sleep (10\u{a0}s)"
        );
        let outside = (t(200).micros(), t(300).micros(), GapReason::Suspend);
        assert_eq!(gaps_text(&p, (&[outside], (&[], 0)), range), NO_GAPS);
        // Item 585: the no data of the page's witnesses inside their not-read spans is counted as not read.
        let hole = (t(30).micros(), t(40).micros(), GapReason::Unknown);
        assert_eq!(
            gaps_text(
                &p,
                (&[hole], (&[(t(30).micros(), t(40).micros())], 0)),
                range
            ),
            "Gaps in range: 1 not read (10\u{a0}s)"
        );
    }

    /// Review 585-window-3: the gaps cell says how many older spans not read the page's witnesses left out past the
    /// bound, so that the no data they are counted as is not taken for time without data; before, the status line
    /// passed none on.
    #[test]
    fn the_gaps_cell_names_the_spans_not_read_left_out() {
        let p = FormatProfile::day_first();
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let hole = (t(30).micros(), t(40).micros(), GapReason::Unknown);
        assert_eq!(
            gaps_text(&p, (&[hole], (&[], 3)), (t(0), t(100))),
            "Gaps in range: 1 no data (10\u{a0}s). 3 older spans not read are counted as no data: choose a shorter \
             range to see them"
        );
    }
}
