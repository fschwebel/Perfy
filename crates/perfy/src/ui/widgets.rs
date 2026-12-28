//! Small shared widgets: a value with an accessible name (ui.md §6: every displayed value has an accessible label),
//! threshold levels (UIR-25), section frames and the fixed resource colours
//! of both themes (ui.md §4); the CPU heat strip ([`heat_strip`]), the summary tile ([`tile`]) and the option row
//! ([`option_row`]).

pub mod heat_strip;
pub mod live;
pub mod option_row;
pub mod range_bar;
pub mod tile;

use eframe::egui::{self, Color32, Response, RichText, Role, Sense, Ui, WidgetInfo};

/// Shows `value` and exposes it to AccessKit as a node named `name` whose value is `value`, so that screen readers
/// and tests read "name: value" rather than a bare number.
pub fn named_value(ui: &mut Ui, name: &str, value: &str, strong: bool) -> Response {
    let text = if strong {
        RichText::new(value).strong()
    } else {
        RichText::new(value)
    };
    let response = ui.label(text);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    response
}

/// [`named_value`] on one line: a text wider than the room it has is cut with an ellipsis (egui shows the full text on
/// hover; the node's value holds it too), so that the height of what it sits in never depends on the text (BC-766).
pub fn named_value_truncated(ui: &mut Ui, name: &str, value: &str, strong: bool) -> Response {
    let text = if strong {
        RichText::new(value).strong()
    } else {
        RichText::new(value)
    };
    let response = ui.add(egui::Label::new(text).truncate());
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    response
}

/// [`named_value`] in `colour`.
pub fn named_value_coloured(ui: &mut Ui, name: &str, value: &str, colour: Color32) -> Response {
    let response = ui.label(RichText::new(value).color(colour));
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    response
}

/// A link named by `text` that AccessKit sees as a link: egui's text selection of a selectable label gives a link's
/// node the role of a label, so the link is drawn without text selection.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    ui.scope(|ui| {
        ui.style_mut().interaction.selectable_labels = false;
        ui.link(text)
    })
    .inner
}

/// The fold of an event list's minor changes (H2-15): "Minor changes (n)", closed, its lines named
/// "<name> <n>"; nothing for an empty list. `salt` identifies the fold among the page's others.
pub fn minor_changes(ui: &mut Ui, salt: &str, name: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(format!("Minor changes ({})", lines.len()))
        .id_salt(salt)
        .show(ui, |ui| {
            for (n, line) in lines.iter().enumerate() {
                named_value(ui, &format!("{name} {}", n + 1), line, false);
            }
        });
}

/// The live limiter line in labelled fields (DEC-128): "Workload: Gaming   Limited by: GPU ...   High confidence".
/// The fields are separate labels (the hover text of "Limited by" says what it means; the others carry the
/// classifier's codes); one zero-size node named `name` holds the whole line for AccessKit.
pub fn limiter_fields(
    ui: &mut Ui,
    name: &str,
    fields: &[crate::ui::glossary::LimiterField],
    full: &str,
    hover: &str,
) {
    // LV-04 (BC-2850): the line keeps to the room it is given: the optional fields (the confidence) are left out
    // when the whole line does not fit, and the last value is cut with an ellipsis when the rest still does not
    // (the accessible value and the hover text keep everything).
    let room = ui.available_width();
    let shown: Vec<&crate::ui::glossary::LimiterField> = if limiter_width(ui, fields.iter()) <= room
    {
        fields.iter().collect()
    } else {
        fields.iter().filter(|f| !f.optional).collect()
    };
    ui.horizontal(|ui| {
        for (i, f) in shown.iter().enumerate() {
            if i > 0 {
                ui.add_space(FIELD_GAP);
            }
            if let Some(n) = f.name {
                let label = ui.label(RichText::new(format!("{n}:")).weak());
                if n == "Limited by" {
                    label.on_hover_text(crate::ui::glossary::LIMITED_BY_HOVER);
                } else {
                    label.on_hover_text(hover);
                }
            }
            if i + 1 == shown.len() {
                ui.add(egui::Label::new(&f.value).truncate())
                    .on_hover_text(hover);
            } else {
                ui.label(&f.value).on_hover_text(hover);
            }
        }
        let node = ui.allocate_response(egui::Vec2::ZERO, Sense::hover());
        node.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
            info.current_text_value = Some(full.to_owned());
            info
        });
    });
}

/// The space between two fields of the live limiter line, in points.
const FIELD_GAP: f32 = 8.0;

/// The width the limiter line's `fields` take in one row: each name ("Workload:") and value, with the item spacing
/// between them and [`FIELD_GAP`] between fields.
fn limiter_width<'f>(
    ui: &Ui,
    fields: impl Iterator<Item = &'f crate::ui::glossary::LimiterField>,
) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let spacing = ui.spacing().item_spacing.x;
    ui.ctx().fonts_mut(|f| {
        let mut width = |t: String| f.layout_no_wrap(t, font.clone(), Color32::WHITE).size().x;
        let mut total = 0.0;
        for (i, field) in fields.enumerate() {
            if i > 0 {
                total += FIELD_GAP + spacing;
            }
            if let Some(n) = field.name {
                total += width(format!("{n}:")) + spacing;
            }
            total += width(field.value.clone());
        }
        total
    })
}

/// The text of a collapsing header in `ui`'s width (LV-05, BC-2851): `text` when it fits on its line, else cut
/// with an ellipsis. egui lays a header's text out on one line whatever its width, so a long heading ran past the
/// page; the caller keeps the whole text in the header's accessible name and hover text.
pub fn header_text(ui: &Ui, text: &str) -> String {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let room = ui.available_width() - ui.spacing().indent - ui.spacing().button_padding.x;
    if !room.is_finite() || room <= 0.0 {
        return text.to_owned();
    }
    ui.ctx()
        .fonts_mut(|f| crate::ui::lanes::elide(f, text, room, &font))
}

/// Gives a collapsing header drawn with a cut text ([`header_text`]) its whole text as accessible name and hover
/// text.
pub fn whole_header_name(header: &Response, whole: &str) {
    header.widget_info(|| WidgetInfo::labeled(Role::DisclosureTriangle, true, whole));
    header.clone().on_hover_text(whole);
}

/// Age in seconds after which a width measured as too small (BC-305) is first measured again at the same width
/// (BC-2900): a part that was wider for a moment (values still arriving, a long name gone since) gets its wide
/// form or its columns back without a resize of the window.
pub const REMEASURE_AFTER_S: f64 = 2.0;

/// The longest a width measured as too small is kept before it is measured again. A measure that gives the same
/// result as the one before it is kept twice as long ([`keep_measure`]): measuring again draws the part in the
/// form that does not fit, discards that pass, and the tables that changed form ask for two more passes. Every
/// [`REMEASURE_AFTER_S`], a card of Now that stays in its narrow form cost three passes out of five (P-F05 of the
/// 0.2.4 audit, measured on a window 1280 points wide at 150 %); doubled up to this, about one pass a minute.
pub const REMEASURE_AT_MOST_S: f64 = 64.0;

/// Whether a record measured at input time `at` and kept for `wait` seconds is measured again now (BC-2900): it
/// is that old or more (or the time went backwards), and a pass discarded for it cannot be noticed. The pass after
/// a discard hit-tests the pointer against the discarded layout, so no pointer button may be pressed, held or
/// released, no popup may be open, and the pointer is outside the window or moving (a pointer at rest may show a
/// tooltip).
pub fn remeasure(ctx: &egui::Context, at: f64, wait: f64) -> bool {
    let now = ctx.input(|i| i.time);
    let age = now - at;
    let old = !(0.0..wait).contains(&age);
    old && !ctx.any_popup_open()
        && ctx.input(|i| {
            let p = &i.pointer;
            !p.any_down()
                && !p.any_pressed()
                && !p.any_released()
                && (p.hover_pos().is_none() || p.time_since_last_movement() < 0.1)
        })
}

/// A width measured as too small for a part (BC-305), kept in egui memory under the part's id.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measure {
    /// The width that did not fit, or that the part needs, in points.
    pub width: f32,
    /// The input time of the measure, seconds.
    at: f64,
    /// How long the measure is kept before the part is measured again, seconds.
    wait: f64,
}

/// A [`Measure`] dropped to be measured again, kept for the pass that measures: [`keep_measure`] reads from it
/// whether the new measure repeats it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Dropped {
    width: f32,
    wait: f64,
    /// The input time of the pass that dropped it.
    at: f64,
}

/// The measure kept under `id`; `None` without one, and when it is due to be measured again ([`remeasure`]): it
/// is then dropped, so that the part is drawn as if it had never been measured, and [`keep_measure`] records it
/// again if it still does not fit.
pub fn kept_measure(ctx: &egui::Context, id: egui::Id) -> Option<Measure> {
    let measure = ctx.data(|d| d.get_temp::<Measure>(id))?;
    if remeasure(ctx, measure.at, measure.wait) {
        let at = ctx.input(|i| i.time);
        ctx.data_mut(|d| {
            d.remove::<Measure>(id);
            d.insert_temp(
                id,
                Dropped {
                    width: measure.width,
                    wait: measure.wait,
                    at,
                },
            );
        });
        return None;
    }
    Some(measure)
}

/// Keeps `width` under `id` as measured now. It is measured again after [`REMEASURE_AFTER_S`]; when it repeats the
/// measure that was dropped for this very pass (the same width within half a point), after twice the time that one
/// was kept, at most [`REMEASURE_AT_MOST_S`]: a part that was wider for a moment is back within seconds, and one
/// that stays wider is measured less and less often.
pub fn keep_measure(ctx: &egui::Context, id: egui::Id, width: f32) {
    let now = ctx.input(|i| i.time);
    let wait = match ctx.data(|d| d.get_temp::<Dropped>(id)) {
        Some(dropped) if dropped.at == now && (dropped.width - width).abs() <= 0.5 => {
            (dropped.wait * 2.0).clamp(REMEASURE_AFTER_S, REMEASURE_AT_MOST_S)
        }
        _ => REMEASURE_AFTER_S,
    };
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            Measure {
                width,
                at: now,
                wait,
            },
        );
    });
}

/// A part of a page with a wide and a narrow form (BC-305): the wide form is drawn while it fits the width it is
/// offered; once it was measured wider, the pass is discarded and the narrow form is drawn at that width and below,
/// until the width grows again or the record is measured again ([`kept_measure`]). Kept in egui memory under its
/// id.
#[derive(Debug, Clone, Copy)]
pub struct WideForm(egui::Id);

impl WideForm {
    /// The form kept under `key`.
    pub fn new(key: impl std::hash::Hash + std::fmt::Debug) -> WideForm {
        WideForm(egui::Id::unique(key))
    }

    /// Whether the wide form is drawn at the width `ui` offers. A record due to be measured again is dropped: the
    /// wide form is tried, and [`WideForm::measured`] records it again if it still does not fit.
    pub fn fits(self, ui: &Ui) -> bool {
        let width = ui.available_width();
        match kept_measure(ui.ctx(), self.0) {
            Some(narrow) => width > narrow.width + 0.5,
            None => true,
        }
    }

    /// Records that the wide form took `taken` points of `offered`; when it did not fit, the narrow form is used
    /// from that width down and the pass is discarded.
    pub fn measured(self, ui: &Ui, offered: f32, taken: f32) {
        if taken > offered + 0.5 {
            keep_measure(ui.ctx(), self.0, offered);
            ui.ctx()
                .request_discard("A part is wider than the width it is offered");
        }
    }
}

/// An empty grid cell: takes the cell's place without a widget, so that no empty label node reaches AccessKit
/// (`ui.label("")` added one, read out as a blank by screen readers; BC-176).
pub fn empty_cell(ui: &mut Ui) {
    ui.allocate_space(egui::Vec2::ZERO);
}

/// The narrowest a column of [`fit_columns`] is made, in points, unless its texts are narrower.
pub const MIN_COLUMN: f32 = 48.0;

/// The widths of a table's columns within `budget` points (LD-01, BC-305): `firm[i]` is the widest text of column
/// `i` that should keep one line (a value), `loose[i]` the widest that may wrap (a heading, a list of shares). The
/// firm texts are served first, then the loose ones, each as water fills vessels: a column that asks less than the
/// common level gets what it asks, the others share the rest equally. No column is narrower than [`MIN_COLUMN`] or
/// its widest text, whichever is less; the sum exceeds `budget` only when these minimums do. Non-finite or negative
/// widths count as 0.
pub fn fit_columns(firm: &[f32], loose: &[f32], budget: f32) -> Vec<f32> {
    let clean = |w: f32| if w.is_finite() { w.max(0.0) } else { 0.0 };
    let firm: Vec<f32> = firm.iter().map(|w| clean(*w)).collect();
    let loose: Vec<f32> = (0..firm.len())
        .map(|i| clean(loose.get(i).copied().unwrap_or(0.0)))
        .collect();
    let floor: Vec<f32> = firm
        .iter()
        .zip(&loose)
        .map(|(f, l)| MIN_COLUMN.min(f.max(*l)))
        .collect();
    let mut widths = floor.clone();
    let mut left = clean(budget) - floor.iter().sum::<f32>();
    for wanted in [&firm, &loose] {
        let demand: Vec<f32> = wanted
            .iter()
            .zip(&widths)
            .map(|(w, has)| (w - has).max(0.0))
            .collect();
        let given = water_fill(&demand, left.max(0.0));
        left -= given.iter().sum::<f32>();
        for (w, g) in widths.iter_mut().zip(given) {
            *w += g;
        }
    }
    widths
}

/// What each of `demand` gets from `budget`: all of it when the sum fits, else the smaller of its demand and the
/// level at which the sum is `budget`.
fn water_fill(demand: &[f32], budget: f32) -> Vec<f32> {
    if demand.iter().sum::<f32>() <= budget {
        return demand.to_vec();
    }
    let mut sorted = demand.to_vec();
    sorted.sort_by(f32::total_cmp);
    let mut left = budget;
    let mut level = 0.0_f32;
    for (i, d) in sorted.iter().enumerate() {
        let share = left / (sorted.len() - i) as f32;
        if *d > share {
            level = share;
            break;
        }
        left -= d;
        level = *d;
    }
    demand.iter().map(|d| d.min(level)).collect()
}

/// The least space between two labels of an axis, in points (item 295, BC-2967).
pub const LABEL_SPACE: f32 = 6.0;

/// The labels of an axis that fit (item 295, BC-2967): for labels wanted at `wanted` (each its left edge and its
/// width, in points, in the order of their marks), the left edge of each label kept, moved within `(lo, hi)` where it
/// would cross an end, or `None` for a label that would come closer than `space` points to the label kept before it,
/// or whose position or width is not a size: its mark stays, without text. Before, the overview of Measurements and
/// the lanes of Bottlenecks wrote every label, so that marks closer than their labels, and a label moved in from an
/// end, put text over text.
pub fn spaced_labels(wanted: &[(f32, f32)], (lo, hi): (f32, f32), space: f32) -> Vec<Option<f32>> {
    let mut end = f32::NEG_INFINITY;
    wanted
        .iter()
        .map(|&(left, width)| {
            if !(left.is_finite() && width.is_finite() && width >= 0.0) {
                return None;
            }
            let left = left.min(hi - width).max(lo);
            if left < end + space {
                return None;
            }
            end = left + width;
            Some(left)
        })
        .collect()
}

/// The room a separator takes in a row of items, in points: egui's default `SeparatorStyle` spacing (0.36.2, 0.37.0).
const SEPARATOR_SPACING: f32 = 6.0;

/// The padding around the text of a [`text_field`], points: egui 0.36's text-edit margin. egui 0.37 pads a text edit
/// like a button (the look's `button_padding`), which made each field 3 points taller and wider inside and moved the
/// rows under it; the window keeps the fields it had (item 352).
pub const TEXT_FIELD_MARGIN: egui::Margin = egui::Margin::symmetric(4, 2);

/// A one-line text field with the window's padding ([`TEXT_FIELD_MARGIN`]); every text field of the window is made
/// here (test `every_text_field_is_made_by_text_field`).
pub fn text_field(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text).margin(TEXT_FIELD_MARGIN)
}

/// The width of an item showing `text` in the body font (a label, or the text of a button or check box: the look
/// gives the button text the body's font), with `extra` points of its own, in points ([`separate`]).
pub fn item_width(ui: &Ui, text: &str, extra: f32) -> f32 {
    (live::texts_width(ui, [text]) + extra).ceil()
}

/// The width of a button showing `text`: its text and its padding on both sides ([`separate`]).
pub fn button_width(ui: &Ui, text: &str) -> f32 {
    item_width(ui, text, 2.0 * ui.spacing().button_padding.x)
}

/// The width of a check box showing `text`: its box, the gap after it and its text ([`separate`]).
pub fn checkbox_width(ui: &Ui, text: &str) -> f32 {
    let spacing = ui.spacing();
    item_width(ui, text, spacing.icon_width + spacing.icon_spacing)
}

/// In a wrapped row (`horizontal_wrapped`), a separator before the next item, `next` points wide, when both fit in
/// what is left of the row; else the row ends there, so that the next item starts the next row without a separator
/// before it (item 295, BC-2994: "| Follow live" started the last row of the range bar on narrow pages). A separator
/// thus never starts a row; it ends one only when the next item is wider than measured.
pub fn separate(ui: &mut Ui, next: f32) {
    let spacing = ui.spacing().item_spacing.x;
    if ui.available_size_before_wrap().x >= SEPARATOR_SPACING + spacing + next {
        ui.separator();
    } else {
        ui.end_row();
    }
}

/// A grid cell `width` points wide whose texts wrap within it (LD-01, BC-305): a long text makes its row taller,
/// never its column wider. Its content starts at the top of the row.
pub fn wrapped_cell<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(
        egui::UiBuilder::new().layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.set_width(width);
            add(ui)
        },
    )
    .inner
}

/// How far a value is into its limit or threshold (UIR-22, UIR-D4): below the warning level, from it, or from the
/// error level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Normal,
    Warn,
    Error,
}

/// The share of a limit from which a bar or tile chart turns to the warning colour (UIR-22).
pub const WARN_SHARE: f64 = 0.80;

/// The share of a limit from which a bar or tile chart turns to the error colour (UIR-22).
pub const ERROR_SHARE: f64 = 0.95;

/// The value levels of a tile chart's threshold colours, in the series' own units: warning from `warn`, error from
/// `error`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    pub warn: f64,
    pub error: f64,
}

impl Thresholds {
    /// The thresholds at [`WARN_SHARE`] and [`ERROR_SHARE`] of `limit`.
    pub fn of_limit(limit: f64) -> Thresholds {
        Thresholds {
            warn: limit * WARN_SHARE,
            error: limit * ERROR_SHARE,
        }
    }

    pub fn level(&self, v: f64) -> Level {
        if v >= self.error {
            Level::Error
        } else if v >= self.warn {
            Level::Warn
        } else {
            Level::Normal
        }
    }
}

/// The level of a share of a limit (0-1): warning from 80 %, error from 95 % (UIR-22).
pub fn share_level(share: f64) -> Level {
    Thresholds {
        warn: WARN_SHARE,
        error: ERROR_SHARE,
    }
    .level(share)
}

/// The colour of `level`: the text colour (neutral) below the warning level.
pub fn level_colour(ui: &Ui, level: Level) -> Color32 {
    match level {
        Level::Normal => ui.visuals().text_color(),
        Level::Warn => warn_colour(ui),
        Level::Error => error_colour(ui),
    }
}

/// `count` rows of one line each, in the page's own scroll (TL-RUNS-SCROLL): the section takes the height of all its
/// rows and only the rows in the visible part of the page are built, `add(ui, i)` for row `i`. Unlike a
/// `ScrollArea::show_rows` of its own, the rows are reached by the page scroll alone. Rows are one line high
/// (`add` adds one label); a row outside the clip is not in the tree.
pub fn rows_in_page(ui: &mut Ui, count: usize, mut add: impl FnMut(&mut Ui, usize)) {
    let spacing = ui.spacing().item_spacing.y;
    let row = ui.text_style_height(&egui::TextStyle::Body) + spacing;
    let total = (row * count as f32 - spacing).max(0.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), total), Sense::hover());
    let clip = ui.clip_rect();
    // The rows whose pitch intersects the clip, one more at each end; infinite or NaN edges give none or all.
    let index = |y: f32| {
        let at = ((y - rect.top()) / row).clamp(0.0, count as f32);
        if at.is_nan() { 0 } else { at as usize }
    };
    let first = index(clip.top()).saturating_sub(1);
    let last = index(clip.bottom()).saturating_add(1).min(count);
    if first >= last {
        return;
    }
    let top = rect.top() + first as f32 * row;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                egui::pos2(rect.left(), top),
                egui::pos2(rect.right(), rect.bottom().max(top)),
            ))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    for i in first..last {
        add(&mut child, i);
    }
}

/// Height of a headroom bar, in points (UIR-22).
pub const BAR_HEIGHT: f32 = 4.0;

/// A headroom bar `width` points wide (UIR-22): a track at 20 % opacity filled to `share` of a limit (clamped to
/// 0-1; nothing for a value that is not finite), neutral below 80 %, in the warning colour from 80 % and the error
/// colour from 95 % ([`share_level`]). Purely visual: the share is written next to it.
pub fn bar(ui: &mut Ui, share: f64, width: f32) -> Response {
    bar_with(ui, share, width, true)
}

/// [`bar`] without the warning and error colours, for a limit that a machine at work is meant to reach (DEC-134,
/// Y-10): the CPU's PPT, TDC, EDC and HTC limits and the VRAM, where a full bar is the normal state and the user has
/// no action; the classifier reports the real cases.
pub fn neutral_bar(ui: &mut Ui, share: f64, width: f32) -> Response {
    bar_with(ui, share, width, false)
}

fn bar_with(ui: &mut Ui, share: f64, width: f32, levels: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, BAR_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let colour = if levels {
        level_colour(ui, share_level(share))
    } else {
        ui.visuals().text_color()
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 1.0, ui.visuals().text_color().gamma_multiply(0.2));
    let share = if share.is_finite() {
        share.clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let mut filled = rect;
    filled.set_width(rect.width() * share);
    painter.rect_filled(filled, 1.0, colour);
    response
}

/// How far a floating scroll bar of `ui`'s style draws over the content of its scroll area, in points: egui's
/// floating bars allocate [`egui::style::ScrollStyle::floating_allocated_width`] and draw up to their full width
/// (inner margin, bar, outer margin) when the pointer is near; a solid bar allocates its width.
pub fn scroll_bar_overlap(ui: &Ui) -> f32 {
    let s = &ui.spacing().scroll;
    if s.floating {
        (s.bar_inner_margin + s.bar_width + s.bar_outer_margin - s.floating_allocated_width)
            .max(0.0)
    } else {
        0.0
    }
}

/// Names the scroll bars of the scroll area `area` (its `ScrollAreaOutput::id`) `name` for screen readers (item
/// 623, A-18): egui gives them the role ScrollBar and no name. egui 0.37 registers each bar as `area.with(d)`, `d`
/// 0 for the horizontal bar and 1 for the vertical one, and only while the bar is shown; a bar not shown has no
/// node, and none is created here.
pub fn name_scroll_bars(ctx: &egui::Context, area: egui::Id, name: &str) {
    for d in 0..2usize {
        let id = area.with(d);
        if ctx.has_accesskit_node(id) {
            ctx.accesskit_node_builder(id, |node| node.set_label(name.to_owned()));
        }
    }
}

/// Keeps the rest of a page clear of the page's floating scroll bar (LUI-38): the widgets that take the full width
/// (lanes, charts) and the text that wraps to it end where the bar starts.
pub fn clear_of_scroll_bar(ui: &mut Ui) {
    let width = ui.available_width() - scroll_bar_overlap(ui);
    ui.set_max_width(width);
}

/// A filled status dot (the bundled fonts have no U+25CF glyph); the state is always written next to it.
pub fn dot(ui: &mut Ui, colour: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, colour);
    response
}

/// The room a [`dot`] takes, left empty: a line whose dot comes and goes keeps its text where it is (BC-571).
pub fn dot_space(ui: &mut Ui) {
    ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
}

/// A line led by a [`dot`] of `colour` (none for `None`), its content in a wrapped row of its own: when the text
/// wraps, the next line starts under the text, not under the dot (a hanging indent, BC-2903). The dot sits on the
/// first line, centred on its text.
pub fn with_dot<R>(ui: &mut Ui, colour: Option<Color32>, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        if let Some(c) = colour {
            let line = ui.text_style_height(&egui::TextStyle::Body);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, line), Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.5, c);
        }
        ui.horizontal_wrapped(add).inner
    })
    .inner
}

/// Status colours (meaning is also written as text next to them).
pub fn ok_colour(ui: &Ui) -> Color32 {
    ok_colour_in(ui.visuals())
}

pub fn warn_colour(ui: &Ui) -> Color32 {
    warn_colour_in(ui.visuals())
}

pub fn error_colour(ui: &Ui) -> Color32 {
    error_colour_in(ui.visuals())
}

/// [`ok_colour`] for the theme of `visuals`.
pub fn ok_colour_in(visuals: &egui::Visuals) -> Color32 {
    if visuals.dark_mode {
        Color32::from_rgb(0x5c, 0xc8, 0x7a)
    } else {
        Color32::from_rgb(0x1e, 0x7a, 0x3a)
    }
}

/// [`warn_colour`] for the theme of `visuals`.
pub fn warn_colour_in(visuals: &egui::Visuals) -> Color32 {
    if visuals.dark_mode {
        Color32::from_rgb(0xe8, 0xb8, 0x4c)
    } else {
        Color32::from_rgb(0x9a, 0x62, 0x00)
    }
}

/// [`error_colour`] for the theme of `visuals`.
pub fn error_colour_in(visuals: &egui::Visuals) -> Color32 {
    if visuals.dark_mode {
        Color32::from_rgb(0xf0, 0x70, 0x6a)
    } else {
        Color32::from_rgb(0xb0, 0x20, 0x20)
    }
}

/// The text colour on [`alert_fill`] (DEC-119).
pub const ALERT_TEXT: Color32 = Color32::WHITE;

/// The fill of the disconnected banner and of the top bar's service badge (DEC-119): a deep red under
/// [`ALERT_TEXT`], at least 4.5:1 in both themes. The error colour of the dark theme is too light for white text.
pub fn alert_fill(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(0x9c, 0x1c, 0x1c)
    } else {
        Color32::from_rgb(0xb0, 0x20, 0x20)
    }
}

/// Makes the text and the widget strokes of `visuals` [`ALERT_TEXT`], and its hovered and pressed widgets a darker
/// red, for content drawn on [`alert_fill`] (DEC-119).
pub fn alert_visuals(visuals: &mut egui::Visuals) {
    let fill = alert_fill(visuals.dark_mode);
    let darker = Color32::from_rgb(
        (f32::from(fill.r()) * 0.75) as u8,
        (f32::from(fill.g()) * 0.75) as u8,
        (f32::from(fill.b()) * 0.75) as u8,
    );
    visuals.override_text_color = Some(ALERT_TEXT);
    visuals.weak_text_color = Some(ALERT_TEXT);
    for (w, bg) in [
        (&mut visuals.widgets.noninteractive, fill),
        (&mut visuals.widgets.inactive, fill),
        (&mut visuals.widgets.hovered, darker),
        (&mut visuals.widgets.active, darker),
        (&mut visuals.widgets.open, darker),
    ] {
        w.fg_stroke.color = ALERT_TEXT;
        w.bg_fill = bg;
        w.weak_bg_fill = bg;
    }
}

/// A framed card with a heading.
pub fn card<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    crate::ui::kit::card_frame(ui)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            // BC-400: in a horizontally justified layout (a column of `ui.columns`, as Now's paired cards) egui
            // justifies a wrapped label across the card ("2 3 . 1  G i B"); the content is laid out left-aligned,
            // and the card still fills its column.
            let fill = ui.layout().horizontal_justify();
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                if fill {
                    ui.set_min_width(ui.available_width());
                }
                card_heading(ui, title);
                add(ui)
            })
            .inner
        })
        .inner
}

/// The heading of a card and the space under it.
fn card_heading(ui: &mut Ui, title: &str) {
    // DEC-174: the look's subheading size, in the semibold weight.
    let look = crate::ui::look::current(ui.ctx());
    ui.label(
        RichText::new(title)
            .size(look.scale.subheading)
            .family(crate::ui::fonts::semibold_in(ui.ctx())),
    );
    ui.add_space(look.space.xs);
}

/// The accessible name of a card of a [`card_row`]: `Card: CPU`.
pub fn card_name(title: &str) -> String {
    format!("Card: {title}")
}

/// Draws one card for each of `titles` side by side, in the first of `columns` equal columns of `ui`'s width and the
/// ones after it, every frame as high as the tallest of the row (NOW-CARD-HEIGHT, BC-880). `add(i, ui)` draws the
/// content of card `i` under its heading. The height comes from the content laid out in the same frame, not from a
/// value of the previous one, so it is the same in every pass of a multi-pass layout (BC-305: a pass drawn again
/// with fewer columns measures its own cards) and follows the content as values change. Returns what `add` gave and
/// the response of each card's frame, whose rectangle is the whole card; each frame is also a node named
/// [`card_name`].
pub fn card_row<R>(
    ui: &mut Ui,
    titles: &[&str],
    columns: usize,
    mut add: impl FnMut(usize, &mut Ui) -> R,
) -> Vec<(R, Response)> {
    let columns = columns.max(titles.len()).max(1);
    let gap = ui.spacing().item_spacing.x;
    let total = ui.available_width();
    let column = ((total - gap * (columns - 1) as f32) / columns as f32).max(0.0);
    let origin = ui.available_rect_before_wrap().min;
    let mut pending = Vec::with_capacity(titles.len());
    for (i, title) in titles.iter().enumerate() {
        let left = origin.x + i as f32 * (column + gap);
        let rect = egui::Rect::from_min_size(
            egui::pos2(left, origin.y),
            egui::vec2(column, ui.available_height()),
        );
        // A column laid out top-down and left-aligned (BC-400: a horizontally justified column wraps a text across
        // the card, "2 3 . 1  G i B"); the card still fills its column.
        let mut col = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        let mut prepared = crate::ui::kit::card_frame(&col)
            .inner_margin(egui::Margin::same(10))
            .begin(&mut col);
        let content = &mut prepared.content_ui;
        content.set_min_width(content.available_width());
        card_heading(content, title);
        let top = content.min_rect().top();
        let result = add(i, content);
        let natural = content.min_rect().bottom() - top;
        pending.push((col, prepared, result, top, natural, *title));
    }
    let height = pending.iter().map(|p| p.4).fold(0.0, f32::max);
    let mut bottom = origin.y;
    let mut done = Vec::with_capacity(pending.len());
    for (mut col, mut prepared, result, top, _, title) in pending {
        // The bottom edge is set from the top of the content, as in `tile::Pending::finish`.
        prepared.content_ui.expand_to_include_y(top + height);
        let response = prepared.end(&mut col).interact(Sense::hover());
        let name = card_name(title);
        response.widget_info(|| WidgetInfo::labeled(Role::Unknown, true, &name));
        bottom = bottom.max(response.rect.bottom());
        done.push((result, response));
    }
    ui.advance_cursor_after_rect(egui::Rect::from_min_max(
        origin,
        egui::pos2(origin.x + total, bottom),
    ));
    done
}

/// Whether a page may draw a card outside the view as its place only ([`card_columns`], [`card_or_place`]; item
/// 509): while AccessKit is off and no widget has the keyboard focus (Tab moves it through the widgets laid out,
/// those of cards outside the view included). AccessKit is on once an accessibility client (a screen reader,
/// Accessibility Insights) asked for the tree, which egui then builds from every widget laid out; on Windows it stays
/// on until the window closes (accesskit_winit 0.34 drops the deactivation), so every card is laid out from then on.
/// Never in a pass egui will discard (`Context::will_discard`): every rectangle reads as hidden in it.
pub fn may_place_hidden_cards(ui: &Ui) -> bool {
    let accesskit = ui
        .ctx()
        .accesskit_node_builder(ui.unique_id(), |_| ())
        .is_some();
    !accesskit && !ui.ctx().will_discard() && ui.ctx().memory(|m| m.focused().is_none())
}

/// Where the width and height of a card laid out last are kept, by its title.
fn card_extent_id(title: &str) -> egui::Id {
    egui::Id::unique(("perfy-card-extent", title))
}

/// A card of a page's last pass ([`drawn_cards`]): its title, its rectangle and whether it was drawn as its place only.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnCard {
    pub title: String,
    pub rect: egui::Rect,
    pub placed: bool,
}

/// The cards of a page's last pass, in the order drawn, and the view they were drawn in (item 509).
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnCards {
    pub view: egui::Rect,
    pub cards: Vec<DrawnCard>,
}

impl Default for DrawnCards {
    fn default() -> Self {
        DrawnCards {
            view: egui::Rect::NOTHING,
            cards: Vec::new(),
        }
    }
}

impl DrawnCards {
    /// The titles of the cards drawn as their place only.
    pub fn placed(&self) -> Vec<&str> {
        self.cards
            .iter()
            .filter(|c| c.placed)
            .map(|c| c.title.as_str())
            .collect()
    }

    /// The rectangle of the card titled `title`.
    pub fn rect(&self, title: &str) -> Option<egui::Rect> {
        self.cards.iter().find(|c| c.title == title).map(|c| c.rect)
    }
}

/// Where [`drawn_cards`] are kept.
fn drawn_id() -> egui::Id {
    egui::Id::unique("perfy-drawn-cards")
}

/// The cards that the last pass of the page that places cards drew, with their rectangles (item 509).
pub fn drawn_cards(ctx: &egui::Context) -> DrawnCards {
    ctx.data(|d| d.get_temp::<DrawnCards>(drawn_id()))
        .unwrap_or_default()
}

/// Starts the record of [`drawn_cards`] of a pass in the view of `ui`: called once per pass by the page that places
/// cards.
pub fn begin_cards(ui: &Ui) {
    let view = ui.clip_rect();
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            drawn_id(),
            DrawnCards {
                view,
                cards: Vec::new(),
            },
        );
    });
}

/// Records the card titled `title` at `rect`, drawn as its place only when `placed`.
fn note_card(ctx: &egui::Context, title: &str, rect: egui::Rect, placed: bool) {
    ctx.data_mut(|d| {
        let drawn: &mut DrawnCards = d.get_temp_mut_or_default(drawn_id());
        drawn.cards.push(DrawnCard {
            title: title.to_owned(),
            rect,
            placed,
        });
    });
}

/// The rectangle the card titled `title` takes at `origin`, `width` points wide, when `place` allows a card outside the
/// view to be drawn as its place only and that rectangle, with the height it had when laid out last at this width,
/// lies wholly outside `ui`'s clip rectangle (the view); `None` when the card must be laid out, also in a pass egui
/// will discard.
fn hidden_card_rect(
    ui: &Ui,
    title: &str,
    origin: egui::Pos2,
    width: f32,
    place: bool,
) -> Option<egui::Rect> {
    if !place || ui.ctx().will_discard() {
        return None;
    }
    let (w, h) = ui
        .ctx()
        .data(|d| d.get_temp::<(f32, f32)>(card_extent_id(title)))?;
    let rect = egui::Rect::from_min_size(origin, egui::vec2(width, h));
    (w == width && h.is_finite() && h >= 0.0 && !ui.clip_rect().intersects(rect)).then_some(rect)
}

/// Keeps the width and height of the card titled `title` as laid out in this pass, unless egui will discard the pass
/// (its layout is done again in the next one).
fn remember_card(ctx: &egui::Context, title: &str, rect: egui::Rect) {
    if !ctx.will_discard() {
        ctx.data_mut(|d| d.insert_temp(card_extent_id(title), (rect.width(), rect.height())));
    }
}

/// A card ([`card`]) or, outside the view while `place` allows it ([`may_place_hidden_cards`]), only its place: a
/// space as high as the card was when laid out last at this width, so that the page's height, the scroll bar and the
/// scroll position are those of that layout (item 509; a card whose content changed while it was outside the view
/// takes its new height when it comes into view). Returns what `add` gave (`None` for a card not laid out) and the
/// card's rectangle.
pub fn card_or_place<R>(
    ui: &mut Ui,
    title: &str,
    place: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> (Option<R>, egui::Rect) {
    let origin = ui.available_rect_before_wrap().min;
    let width = ui.available_width();
    if let Some(rect) = hidden_card_rect(ui, title, origin, width, place) {
        // One automatic id, as `ui.scope` takes: every widget after the card keeps its id whether it is laid out or not.
        let (rect, _) = ui.allocate_exact_size(rect.size(), Sense::hover());
        note_card(ui.ctx(), title, rect, true);
        return (None, rect);
    }
    let response = ui.scope(|ui| card(ui, title, add));
    let rect =
        egui::Rect::from_min_size(origin, egui::vec2(width, response.response.rect.height()));
    remember_card(ui.ctx(), title, rect);
    note_card(ui.ctx(), title, response.response.rect, false);
    (Some(response.inner), response.response.rect)
}

/// Draws one card for each of `titles` in `columns` equal columns of `ui`'s width (DEC-177 (3)): card `i` goes to
/// column `i % columns`, so a card's column follows its place in the list, never the heights (a card does not move
/// to the other column when a value changes its height); each column stacks its cards, every card as high as its
/// content, with the item spacing between them, so that no gap opens beside a short card. `add(i, ui)` draws the
/// content of card `i` under its heading. Card `i` outside the view, while `place(i)` allows it
/// ([`may_place_hidden_cards`]), is only its place, as high as when it was laid out last (item 509). Returns what
/// `add` gave (`None` for a card not laid out) and the response of each card's frame, a node named [`card_name`].
pub fn card_columns<R>(
    ui: &mut Ui,
    titles: &[&str],
    columns: usize,
    place: impl Fn(usize) -> bool,
    mut add: impl FnMut(usize, &mut Ui) -> R,
) -> Vec<(Option<R>, Response)> {
    let columns = columns.max(1);
    let gap = ui.spacing().item_spacing.x;
    let total = ui.available_width();
    let column = ((total - gap * (columns - 1) as f32) / columns as f32).max(0.0);
    let origin = ui.available_rect_before_wrap().min;
    let mut bottoms = vec![origin.y; columns];
    let mut done = Vec::with_capacity(titles.len());
    for (i, title) in titles.iter().enumerate() {
        let c = i % columns;
        let top = bottoms.get(c).copied().unwrap_or(origin.y);
        let left = origin.x + c as f32 * (column + gap);
        let at = egui::pos2(left, top);
        if let Some(rect) = hidden_card_rect(ui, title, at, column, place(i)) {
            // The automatic id a laid-out card's column takes (`new_child`), so that every widget after the card keeps
            // its id whether it is laid out or not (focus, presses and hovers follow widgets by id).
            ui.skip_ahead_auto_ids(1);
            let id = egui::Id::unique(("perfy-card-place", *title));
            let response = ui.interact(rect, id, Sense::hover());
            note_card(ui.ctx(), title, rect, true);
            if let Some(b) = bottoms.get_mut(c) {
                *b = rect.bottom() + ui.spacing().item_spacing.y.max(gap);
            }
            done.push((None, response));
            continue;
        }
        let rect =
            egui::Rect::from_min_size(at, egui::vec2(column, ui.available_height().max(0.0)));
        // BC-400: a column laid out top-down and left-aligned; the card still fills its column.
        let mut col = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        // NOW-COLUMNS (BC-2912): a card wider than its column is cut at the middle of the gap, never drawn over
        // the next column; the number of columns does not change for it.
        let clip = col.clip_rect();
        col.set_clip_rect(egui::Rect::from_min_max(
            egui::pos2(clip.left().max(left - gap / 2.0), clip.top()),
            egui::pos2(clip.right().min(left + column + gap / 2.0), clip.bottom()),
        ));
        let mut prepared = crate::ui::kit::card_frame(&col)
            .inner_margin(egui::Margin::same(10))
            .begin(&mut col);
        let content = &mut prepared.content_ui;
        content.set_min_width(content.available_width());
        card_heading(content, title);
        let result = add(i, content);
        let response = prepared.end(&mut col).interact(Sense::hover());
        let name = card_name(title);
        response.widget_info(|| WidgetInfo::labeled(Role::Unknown, true, &name));
        remember_card(
            ui.ctx(),
            title,
            egui::Rect::from_min_size(at, egui::vec2(column, response.rect.height())),
        );
        note_card(ui.ctx(), title, response.rect, false);
        if let Some(b) = bottoms.get_mut(c) {
            *b = response.rect.bottom() + ui.spacing().item_spacing.y.max(gap);
        }
        done.push((Some(result), response));
    }
    let bottom = bottoms.iter().copied().fold(origin.y, f32::max);
    ui.advance_cursor_after_rect(egui::Rect::from_min_max(
        origin,
        egui::pos2(origin.x + total, bottom),
    ));
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 352: under the window's look a text field is as tall as a button row (`interact_size.y`), as egui 0.36
    /// drew it; a bare egui 0.37 text edit, padded like a button, is taller.
    #[test]
    fn a_text_field_keeps_the_height_of_a_button_row() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(400.0, 200.0))
            .build_ui_state(
                |ui, heights: &mut (f32, f32, f32)| {
                    crate::ui::look::install(ui.ctx(), crate::ui::look::Look::default());
                    let (mut a, mut b) = (String::from("0.25"), String::from("0.25"));
                    heights.0 = ui.add(text_field(&mut a).hint_text("field")).rect.height();
                    let bare = egui::TextEdit::singleline(&mut b).hint_text("bare");
                    heights.1 = ui.add(bare).rect.height();
                    heights.2 = ui.spacing().interact_size.y;
                },
                (0.0, 0.0, 0.0),
            );
        harness.run();
        let (field, bare, row) = *harness.state();
        assert_eq!(field, row, "a text field {field} points high, a row {row}");
        assert!(bare > field, "a bare text edit {bare} points high");
    }

    /// DEC-119: the banner's and the badge's text, and the "Reconnect now" button (the fill as text on white),
    /// reach 4.5:1 on the alert fill in both themes, also where a widget is hovered.
    #[test]
    fn text_on_the_alert_fill_meets_the_contrast_floor() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let mut v = crate::ui::visuals(theme);
            let fill = alert_fill(v.dark_mode);
            alert_visuals(&mut v);
            for (what, text, bg) in [
                ("text", v.text_color(), fill),
                ("weak", v.weak_text_color(), fill),
                ("strong", v.strong_text_color(), fill),
                (
                    "inactive",
                    v.widgets.inactive.text_color(),
                    v.widgets.inactive.weak_bg_fill,
                ),
                (
                    "hovered",
                    v.widgets.hovered.text_color(),
                    v.widgets.hovered.weak_bg_fill,
                ),
                ("button", fill, ALERT_TEXT),
            ] {
                let ratio = crate::ui::contrast(text, bg);
                assert!(
                    ratio >= crate::ui::MIN_CONTRAST,
                    "{theme:?} {what}: {ratio:.2}:1"
                );
            }
        }
    }

    /// The width of the named value `Note` in a card 200 points wide in `theme`, in a column of `ui.columns` (a
    /// horizontally justified layout) when `in_columns`, else in a plain top-down layout.
    fn note_width(theme: egui::Theme, in_columns: bool) -> f32 {
        use egui_kittest::kittest::{NodeT, Queryable};
        let note =
            "Needs the Perfy agent: the agent reads GPU temperatures, power, clocks and fan speed";
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(200.0, 300.0))
            .build_ui(|ui| {
                ui.ctx().set_theme(theme);
                let body = |ui: &mut Ui| {
                    card(ui, "GPU", |ui| {
                        named_value(ui, "Note", note, false);
                    });
                };
                if in_columns {
                    ui.columns(1, |cols| body(&mut cols[0]));
                } else {
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), body);
                }
            });
        harness.run();
        let r = harness
            .get_by_label("Note")
            .accesskit_node()
            .bounding_box()
            .expect("bounds");
        (r.x1 - r.x0) as f32
    }

    /// BC-400: a wrapped label in a card in a column of `ui.columns` is as wide as in a plain layout, not
    /// justified across the card.
    #[test]
    fn a_card_in_a_column_keeps_its_texts_left_aligned_in_both_themes() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            assert_eq!(
                note_width(theme, true),
                note_width(theme, false),
                "{theme:?}"
            );
        }
    }

    /// LD-01: columns that fit keep their widths; otherwise the narrow ones keep theirs and the wide ones share
    /// the rest, values before lists.
    #[test]
    fn columns_share_the_width_by_what_their_texts_ask() {
        let sum = |w: &[f32]| w.iter().sum::<f32>();
        // Everything fits: each column as wide as its widest text.
        assert_eq!(
            fit_columns(&[100.0, 200.0], &[50.0, 300.0], 1000.0),
            vec![100.0, 300.0]
        );
        // The values fit, the lists do not: the lists share what the values leave.
        let w = fit_columns(&[100.0, 150.0, 150.0], &[0.0, 900.0, 900.0], 600.0);
        assert_eq!(w, vec![100.0, 250.0, 250.0]);
        // The values do not fit: the narrow ones keep their width, the wide ones share the rest equally.
        let w = fit_columns(&[50.0, 110.0, 250.0, 250.0, 220.0], &[0.0; 5], 760.0);
        assert!((sum(&w) - 760.0).abs() < 0.01, "{w:?}");
        assert_eq!(&w[..2], &[50.0, 110.0]);
        assert!(
            (w[2] - 200.0).abs() < 0.01 && (w[4] - 200.0).abs() < 0.01,
            "{w:?}"
        );
        // Too narrow for anything: no column under the minimum, unless its texts are narrower.
        let w = fit_columns(&[20.0, 300.0, 300.0], &[0.0; 3], 50.0);
        assert_eq!(w, vec![20.0, MIN_COLUMN, MIN_COLUMN]);
        // Absurd widths count as nothing.
        let w = fit_columns(&[f32::NAN, f32::INFINITY, -5.0], &[], f32::NAN);
        assert_eq!(w, vec![0.0, 0.0, 0.0]);
    }

    /// Item 295 (BC-2967): a label stays within its axis, and a label that would come within the space of the one
    /// kept before it is left out, also one moved in from an end; a label without a usable position or width is left
    /// out, and labels that fit stay where they are wanted.
    #[test]
    fn labels_that_would_touch_the_one_before_are_left_out() {
        // Labels 50 points wide centred on marks at 0, 40, 100, 230 and 290 of a 300-point axis: the first moves in
        // from the start, the second would touch it, the last moves in from the end onto the fourth.
        let wanted = [
            (-25.0, 50.0),
            (15.0, 50.0),
            (75.0, 50.0),
            (205.0, 50.0),
            (265.0, 50.0),
        ];
        assert_eq!(
            spaced_labels(&wanted, (0.0, 300.0), 6.0),
            [Some(0.0), None, Some(75.0), Some(205.0), None]
        );
        let apart = [(10.0, 50.0), (100.0, 50.0), (190.0, 50.0)];
        assert_eq!(
            spaced_labels(&apart, (0.0, 300.0), 6.0),
            [Some(10.0), Some(100.0), Some(190.0)]
        );
        let absurd = [
            (f32::NAN, 10.0),
            (20.0, f32::INFINITY),
            (40.0, f32::NAN),
            (60.0, -5.0),
            (80.0, 10.0),
        ];
        assert_eq!(
            spaced_labels(&absurd, (0.0, 300.0), 6.0),
            [None, None, None, None, Some(80.0)]
        );
        assert_eq!(
            spaced_labels(&[(10.0, 50.0)], (f32::NAN, f32::NAN), 6.0),
            [Some(10.0)]
        );
    }

    /// The seconds at which a part 100 points wide tried its wide form and found it too wide (the pass is then
    /// discarded and drawn again in the narrow form), with one pass a second for `seconds`: `taken(second)` is the
    /// width the wide form takes, `offered(second)` the width the part is offered.
    fn discarded_tries(
        seconds: u32,
        offered: impl Fn(u32) -> f32,
        taken: impl Fn(u32) -> f32,
    ) -> Vec<u32> {
        let ctx = egui::Context::default();
        let form = WideForm::new("a part with two forms");
        let mut tries = Vec::new();
        for second in 0..seconds {
            let input = egui::RawInput {
                time: Some(f64::from(second)),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let offered = offered(second);
                ui.allocate_ui(egui::vec2(offered, 20.0), |ui| {
                    ui.set_max_width(offered);
                    if form.fits(ui) {
                        let taken = taken(second);
                        if taken > offered + 0.5 && tries.last() != Some(&second) {
                            tries.push(second);
                        }
                        form.measured(ui, offered, taken);
                    }
                });
            });
            output.textures_delta.clear();
        }
        tries
    }

    /// P-F05: a part that keeps not fitting is measured again after 2 s, then after twice as long each time, at
    /// most every 64 s. Measured again every 2 s, each try drew the wide form, discarded the pass, and the tables
    /// that changed form asked for two more passes: three passes out of five on Now.
    #[test]
    fn a_part_that_keeps_not_fitting_is_measured_again_less_and_less_often() {
        let tries = discarded_tries(200, |_| 100.0, |_| 120.0);
        assert_eq!(tries, [0, 2, 6, 14, 30, 62, 126, 190]);
    }

    /// BC-2900 holds: a part that fits when it is measured again has its wide form back, and the next time it does
    /// not fit it is measured again after 2 s, not after the wait it had reached.
    #[test]
    fn a_part_that_fitted_again_starts_over_at_two_seconds() {
        let tries = discarded_tries(
            60,
            |_| 100.0,
            |second| {
                if (20..40).contains(&second) {
                    90.0
                } else {
                    120.0
                }
            },
        );
        assert_eq!(tries, [0, 2, 6, 14, 40, 42, 46, 54]);
    }

    /// A part offered another width is measured at once, and that measure is kept for 2 s: the wait reached at the
    /// width before does not carry over.
    #[test]
    fn another_width_is_measured_at_once_and_again_after_two_seconds() {
        let tries = discarded_tries(
            40,
            |second| if second < 20 { 100.0 } else { 150.0 },
            |second| if second < 20 { 120.0 } else { 170.0 },
        );
        assert_eq!(tries, [0, 2, 6, 14, 20, 22, 26, 34]);
    }

    #[test]
    fn shares_of_a_limit_take_the_warning_and_error_levels() {
        assert_eq!(share_level(0.79), Level::Normal);
        assert_eq!(share_level(0.80), Level::Warn);
        assert_eq!(share_level(0.949), Level::Warn);
        assert_eq!(share_level(0.95), Level::Error);
        assert_eq!(Thresholds::of_limit(64.0).level(52.0), Level::Warn);
    }

    /// What the passes of [`card_columns`] over six cards in two columns gave.
    #[derive(Default)]
    struct Columns {
        /// Whether a card outside the view may be only its place, and the content height of each card.
        place: bool,
        heights: [f32; 6],
        /// Asks egui to discard the next pass before the cards, whose content is then `discarded_extra` taller.
        discard_next: bool,
        discarded_extra: f32,
        /// Per pass: whether it was to be discarded, the cards laid out, each card's rectangle, the bottom of the
        /// columns and the automatic id that follows them.
        passes: Vec<ColumnsPass>,
    }

    struct ColumnsPass {
        discarding: bool,
        laid_out: Vec<usize>,
        rects: Vec<egui::Rect>,
        bottom: f32,
        next_id: egui::Id,
    }

    /// A harness drawing six cards in two columns in a view 600 x 300 points.
    fn columns_harness() -> egui_kittest::Harness<'static, Columns> {
        egui_kittest::Harness::builder()
            .with_size(egui::vec2(600.0, 300.0))
            .build_ui_state(
                |ui, s: &mut Columns| {
                    let discarding = std::mem::take(&mut s.discard_next);
                    if discarding {
                        ui.ctx().request_discard("test");
                    }
                    let titles = ["A", "B", "C", "D", "E", "F"];
                    let extra = if discarding { s.discarded_extra } else { 0.0 };
                    let (place, heights) = (s.place, s.heights);
                    let mut laid_out = Vec::new();
                    let done = card_columns(
                        ui,
                        &titles,
                        2,
                        |_| place,
                        |i, ui| {
                            laid_out.push(i);
                            ui.add_space(heights.get(i).copied().unwrap_or(0.0) + extra);
                        },
                    );
                    s.passes.push(ColumnsPass {
                        discarding,
                        laid_out,
                        rects: done.iter().map(|(_, r)| r.rect).collect(),
                        bottom: ui.min_rect().bottom(),
                        next_id: ui.next_auto_id(),
                    });
                },
                Columns {
                    heights: [120.0, 80.0, 150.0, 90.0, 200.0, 60.0],
                    ..Columns::default()
                },
            )
    }

    /// The last pass a harness of [`columns_harness`] ran.
    fn last_pass<'a>(h: &'a egui_kittest::Harness<'static, Columns>) -> &'a ColumnsPass {
        h.state().passes.last().unwrap_or_else(|| panic!("a pass"))
    }

    /// Item 509: in a view 300 points high, the cards below it are only their place when `place` allows it, each as
    /// high as when it was laid out last, so that every card keeps its rectangle and the columns their height; a card
    /// whose column changes width, or one coming into view, is laid out again. Every widget after the cards keeps its
    /// automatic id whether they are placed or not (BC-3342).
    #[test]
    fn a_card_outside_the_view_keeps_its_place() {
        let mut h = columns_harness();
        h.run();
        let (rects, bottom, next_id) = {
            let p = last_pass(&h);
            assert_eq!(p.laid_out, [0, 1, 2, 3, 4, 5]);
            (p.rects.clone(), p.bottom, p.next_id)
        };
        let in_view: Vec<usize> = (0..6).filter(|i| rects[*i].top() < 300.0).collect();
        assert!(in_view.len() < 6, "a card below the view: {rects:?}");
        h.state_mut().place = true;
        h.run();
        let p = last_pass(&h);
        assert_eq!(p.laid_out, in_view);
        assert_eq!(p.rects, rects);
        assert_eq!(p.bottom, bottom);
        assert_eq!(p.next_id, next_id, "the ids after the cards");
        // Another height of a card while it is out of view: its place keeps the height it had when laid out.
        let hidden = (0..6).find(|i| !in_view.contains(i)).unwrap_or(5);
        h.state_mut().heights[hidden] = 400.0;
        h.run();
        assert_eq!(last_pass(&h).rects, rects);
        // A narrower window: every card is laid out again at its new width.
        h.set_size(egui::vec2(500.0, 300.0));
        h.run();
        assert_eq!(last_pass(&h).laid_out, [0, 1, 2, 3, 4, 5]);
    }

    /// Item 509: in a pass egui will discard, every rectangle reads as hidden: no card is placed in it, and the heights
    /// laid out in it are not kept, so that the cards placed in the next pass keep the heights of the last pass
    /// drawn.
    #[test]
    fn a_pass_to_be_discarded_places_no_card_and_keeps_no_height() {
        let mut h = columns_harness();
        h.run();
        let rects = last_pass(&h).rects.clone();
        h.state_mut().place = true;
        h.run();
        let in_view = last_pass(&h).laid_out.clone();
        assert!(in_view.len() < 6, "{in_view:?}");
        let state = h.state_mut();
        state.passes.clear();
        state.discard_next = true;
        state.discarded_extra = 100.0;
        h.step();
        let passes = &h.state().passes;
        let discarded = passes
            .iter()
            .find(|p| p.discarding)
            .unwrap_or_else(|| panic!("a discarded pass"));
        assert_eq!(
            discarded.laid_out,
            [0, 1, 2, 3, 4, 5],
            "nothing placed in it"
        );
        let drawn = passes
            .iter()
            .rfind(|p| !p.discarding)
            .unwrap_or_else(|| panic!("the pass drawn"));
        assert_eq!(drawn.laid_out, in_view);
        assert_eq!(
            drawn.rects, rects,
            "the heights laid out in the discarded pass were not kept"
        );
    }
}
