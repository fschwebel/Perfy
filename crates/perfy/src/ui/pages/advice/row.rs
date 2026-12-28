//! A compact row of the Advice page (DEC-210, ui.md §3.7): the state marker, the title, a one-line finding and the
//! cost, each line cut with an ellipsis to the row's width (the whole text in the hover text and the accessible
//! value), so that a row's height never depends on its texts. The row is one button that opens and closes it; its
//! texts are drawn after the button, so that their hover texts show over it.
//!
//! Accessible names: the button is named by the item's title (expanded or collapsed; [`UNTITLED`] for a blank one),
//! the marker "<title>: state", the finding "<title>: finding", the cost and section "<title>: cost", a third line
//! "<title>: <part>" ([`ItemNames`]). Item 623 (R-B-07): the names carried the rule id ("D15 state"), which the page
//! never shows; the id is each node's AutomationId (AccessKit's `author_id`, "D15 state"), which tests use.

use crate::ui::glossary;
use crate::ui::look;
use crate::ui::widgets;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Rect, Response, RichText, Role, Sense, Ui,
    UiBuilder, WidgetInfo,
};
use perfy_wire::advice::{ItemSeverity, ItemState};

/// The accessible name of a row button whose item has a blank title.
pub const UNTITLED: &str = "Advice item without a title";

/// The accessible names of an item's nodes, "<title>: <part>", and their AutomationIds, "<id> <part>" (item 623,
/// R-B-07). `id` and `title` are escaped.
#[derive(Debug, Clone, Copy)]
pub struct ItemNames<'a> {
    pub id: &'a str,
    pub title: &'a str,
}

impl ItemNames<'_> {
    /// The accessible name of the node `part` of the item: "Crashes and restarts: state".
    pub fn name(&self, part: &str) -> String {
        let title = if self.title.trim().is_empty() {
            UNTITLED
        } else {
            self.title
        };
        format!("{title}: {part}")
    }

    /// The AutomationId of the node `part`: "D15 state".
    pub fn author(&self, part: &str) -> String {
        format!("{} {part}", self.id)
    }

    /// Gives `r`'s node the AutomationId of `part`.
    pub fn tag(&self, r: &Response, part: &str) {
        let author = self.author(part);
        r.ctx
            .accesskit_node_builder(r.id, |node| node.set_author_id(author));
    }
}

/// What a row shows.
pub struct Row<'a> {
    /// The item's id, escaped: the prefix of the accessible names.
    pub id: &'a str,
    pub title: &'a str,
    pub state: ItemState,
    pub severity: Option<ItemSeverity>,
    /// The one-line finding of a closed row ("<id> finding"), or the summary of an open one ("<id> summary").
    pub finding: &'a str,
    /// The cost and, when the list mixes sections, the section: "Gaming · free".
    pub meta: &'a str,
    /// A third line: its accessible part name and its text (an early signal's data period).
    pub extra: Option<(&'a str, &'a str)>,
    /// The row is in "For information": an Ok item there found something and has no step (or another content), so
    /// its marker is named [`FOR_INFORMATION`], not "Ok" (T5-11).
    pub information: bool,
}

/// The name of the marker of an Ok item shown for information (T5-11).
pub const FOR_INFORMATION: &str = "For information";

/// The name of a state's marker: the state's name ([`glossary::advice_state`]), "For information" for an Ok item
/// shown in that group.
pub fn marker_word(state: ItemState, information: bool) -> &'static str {
    if information && state == ItemState::Ok {
        FOR_INFORMATION
    } else {
        glossary::advice_state(state)
    }
}

/// The status marker's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Triangle,
    Diamond,
    HollowDiamond,
    HollowCircle,
    HollowSquare,
    Disc,
    Dash,
}

/// The shape of a state's marker (the state's name is its hover text and accessible value).
fn shape(state: ItemState) -> Shape {
    match state {
        ItemState::Alert => Shape::Triangle,
        ItemState::Advised => Shape::Diamond,
        ItemState::EarlySignal => Shape::HollowDiamond,
        ItemState::Watching => Shape::HollowCircle,
        ItemState::InsufficientEvidence => Shape::HollowSquare,
        ItemState::Ok => Shape::Disc,
        ItemState::NotApplicable => Shape::Dash,
    }
}

/// The colour of an item's state (BC-480, Y-12): the error colour for an alert and a critical item to act on, the
/// warning colour for Advised and a critical early signal, green for Ok; an early signal (information, DEC-203)
/// and Watching in the text colour (their hollow shapes tell them apart); the rest weak.
pub fn state_colour(ui: &Ui, state: ItemState, severity: Option<ItemSeverity>) -> Color32 {
    let critical = severity == Some(ItemSeverity::Critical);
    match state {
        ItemState::Alert => widgets::error_colour(ui),
        ItemState::Advised if critical => widgets::error_colour(ui),
        ItemState::Advised => widgets::warn_colour(ui),
        ItemState::EarlySignal if critical => widgets::warn_colour(ui),
        ItemState::Ok => widgets::ok_colour(ui),
        ItemState::EarlySignal | ItemState::Watching => ui.visuals().text_color(),
        _ => ui.visuals().weak_text_color(),
    }
}

/// The marker's side, points.
pub const MARKER: f32 = 12.0;

/// Paints the marker of `state` centred in `rect` in the state's colour ([`state_colour`]) and adds its accessible
/// node "<id> state" (the state's name as value and hover text).
pub fn marker(
    ui: &mut Ui,
    rect: Rect,
    names: ItemNames<'_>,
    state: ItemState,
    severity: Option<ItemSeverity>,
) {
    let colour = state_colour(ui, state, severity);
    marker_in(
        ui,
        rect,
        names,
        state,
        colour,
        glossary::advice_state(state),
    );
}

/// [`marker`] in `colour`, named `word`.
fn marker_in(
    ui: &mut Ui,
    rect: Rect,
    names: ItemNames<'_>,
    state: ItemState,
    colour: Color32,
    word: &str,
) {
    let id = names.id;
    let p = ui.painter();
    let c = rect.center();
    let stroke = egui::Stroke::new(1.5, colour);
    let r = 5.0;
    let diamond = || {
        vec![
            c + egui::vec2(0.0, -r),
            c + egui::vec2(r, 0.0),
            c + egui::vec2(0.0, r),
            c + egui::vec2(-r, 0.0),
        ]
    };
    match shape(state) {
        Shape::Triangle => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + egui::vec2(0.0, -r),
                    c + egui::vec2(r, r),
                    c + egui::vec2(-r, r),
                ],
                colour,
                egui::Stroke::NONE,
            ));
        }
        Shape::Diamond => {
            p.add(egui::Shape::convex_polygon(
                diamond(),
                colour,
                egui::Stroke::NONE,
            ));
        }
        Shape::HollowDiamond => {
            p.add(egui::Shape::closed_line(diamond(), stroke));
        }
        Shape::HollowCircle => {
            p.circle_stroke(c, r - 0.5, stroke);
        }
        Shape::HollowSquare => {
            p.rect_stroke(
                Rect::from_center_size(c, egui::vec2(2.0 * r - 1.0, 2.0 * r - 1.0)),
                0.0,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Shape::Disc => {
            p.circle_filled(c, r - 0.5, colour);
        }
        Shape::Dash => {
            p.line_segment([c - egui::vec2(r, 0.0), c + egui::vec2(r, 0.0)], stroke);
        }
    }
    let name = names.name("state");
    let node = ui.interact(
        rect,
        ui.scope_id()
            .with(("advice-marker", id, rect.min.x as i32, rect.min.y as i32)),
        Sense::hover(),
    );
    node.widget_info(|| {
        let mut w = WidgetInfo::labeled(Role::Unknown, true, &name);
        w.current_text_value = Some(word.to_owned());
        w
    });
    names.tag(&node, "state");
    node.on_hover_text(word);
}

/// How [`place`] fits a text to its rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    /// One line from the left, cut with an ellipsis.
    Cut,
    /// One line from the right, cut with an ellipsis.
    CutRight,
    /// Wrapped to the rectangle's width, from its top.
    Wrap,
}

/// Adds `text` (a rich text, or a layout job of several colours) in a child of `ui` over `rect`, fitted by `fit`, as
/// a node named `name` (an unnamed label with `None`).
pub(crate) fn place(
    ui: &mut Ui,
    rect: Rect,
    text: impl Into<egui::WidgetText>,
    name: Option<&str>,
    fit: Fit,
) -> Response {
    let layout = match fit {
        Fit::Cut => Layout::left_to_right(Align::Center),
        Fit::CutRight => Layout::right_to_left(Align::Center),
        Fit::Wrap => Layout::top_down(Align::Min),
    };
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
    child.style_mut().interaction.selectable_labels = false;
    let text: egui::WidgetText = text.into();
    let value = text.text().to_owned();
    let label = egui::Label::new(text);
    let r = child.add(if fit == Fit::Wrap {
        label.wrap()
    } else {
        label.truncate()
    });
    if let Some(name) = name {
        r.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
            info.current_text_value = Some(value.clone());
            info
        });
    }
    r
}

/// [`place`] for the node `part` of an item: named "<title>: <part>", with the AutomationId "<id> <part>".
fn place_part(
    ui: &mut Ui,
    rect: Rect,
    text: impl Into<egui::WidgetText>,
    (names, part): (ItemNames<'_>, &str),
    fit: Fit,
) -> Response {
    let r = place(ui, rect, text, Some(&names.name(part)), fit);
    names.tag(&r, part);
    r
}

/// Draws `row` across the width of `ui`. `open`: `Some(open)` for a row that expands (a button with a chevron),
/// `None` for a line that does not. A closed row has its finding on one line, cut to the width; an open row wraps
/// it, so that the whole finding is read there. `salt` makes the button's id unique among the page's rows. Returns
/// the button's response (a hover-only response for a row that does not expand).
pub fn row(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    row: &Row<'_>,
    open: Option<bool>,
) -> Response {
    let look = look::current(ui.ctx());
    let s = *look.surfaces(ui.visuals().dark_mode);
    let width = ui.available_width().max(0.0);
    let sense = if open.is_some() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let pad = egui::vec2(look.space.s, look.space.xs + 2.0);
    let gap = look.space.s;
    let body = ui.text_style_height(&egui::TextStyle::Body);
    let wrap = open == Some(true);
    let finding_w = (width - 2.0 * pad.x - MARKER - gap).max(1.0);
    let finding_h = if wrap {
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter()
            .layout(row.finding.to_owned(), font, s.weak, finding_w)
            .size()
            .y
            .max(body)
    } else {
        body
    };
    let extra_h = if row.extra.is_some() { 2.0 + body } else { 0.0 };
    let height = 2.0 * pad.y + body + 2.0 + finding_h + extra_h;
    let (_, rect) = ui.allocate_space(egui::vec2(width, height));
    let response = ui.interact(rect, ui.scope_id().with(("advice-row", salt)), sense);
    if let Some(open) = open {
        // A button is reached by its name: an item without a title (none comes from Perfy's own analysis) still
        // gets one, which egui_kittest 0.37 checks for every input widget.
        let title = if row.title.trim().is_empty() {
            UNTITLED.to_owned()
        } else {
            row.title.to_owned()
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &title));
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_expanded(open));
    }
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let radius = CornerRadius::same(look.radius_small);
    if open.is_some() && response.hovered() {
        ui.painter().rect_filled(rect, radius, s.hover);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.5, s.accent),
            egui::StrokeKind::Inside,
        );
    }
    let inner = rect.shrink2(pad);
    let first = Rect::from_min_size(inner.left_top(), egui::vec2(inner.width(), body));
    let second = Rect::from_min_size(
        egui::pos2(inner.left(), first.bottom() + 2.0),
        egui::vec2(inner.width(), finding_h),
    );
    let third = Rect::from_min_size(
        egui::pos2(inner.left(), second.bottom() + 2.0),
        egui::vec2(inner.width(), body),
    );
    let marker_rect = Rect::from_min_size(first.left_top(), egui::vec2(MARKER, body));
    let colour = state_colour(ui, row.state, row.severity);
    let names = ItemNames {
        id: row.id,
        title: row.title,
    };
    marker_in(
        ui,
        marker_rect,
        names,
        row.state,
        colour,
        marker_word(row.state, row.information),
    );
    let text_left = first.left() + MARKER + gap;
    // The chevron at the right of an expanding row, the cost and section before it.
    let mut right = first.right();
    if let Some(open) = open {
        let glyph = if open {
            crate::ui::icons::CHEVRON_DOWN
        } else {
            crate::ui::icons::CHEVRON_RIGHT
        };
        let galley = ui.painter().layout_no_wrap(
            glyph.to_string(),
            FontId::new(look.scale.body, egui::FontFamily::Proportional),
            s.weak,
        );
        let at = egui::pos2(
            right - galley.size().x,
            first.center().y - galley.size().y / 2.0,
        );
        right -= galley.size().x + gap;
        ui.painter().galley(at, galley, s.weak);
    }
    let caption = FontId::new(look.scale.caption, egui::FontFamily::Proportional);
    // The cost keeps at most half the line, the title the rest; drawn after the finding, so that a screen reader
    // reads the title, the state, the finding, then the cost.
    let meta_rect = (!row.meta.is_empty()).then(|| {
        let meta_w = ui
            .painter()
            .layout_no_wrap(row.meta.to_owned(), caption.clone(), s.weak)
            .size()
            .x;
        let room = (right - text_left) / 2.0;
        Rect::from_min_max(
            egui::pos2((right - meta_w.min(room)).max(text_left), first.top()),
            egui::pos2(right, first.bottom()),
        )
    });
    if let Some(r) = meta_rect {
        right = r.left() - gap;
    }
    let title_rect = Rect::from_min_max(
        egui::pos2(text_left, first.top()),
        egui::pos2(right.max(text_left), first.bottom()),
    );
    place(
        ui,
        title_rect,
        RichText::new(row.title)
            .family(crate::ui::fonts::semibold_in(ui.ctx()))
            .color(s.text),
        None,
        Fit::Cut,
    );
    let finding_rect =
        Rect::from_min_max(egui::pos2(text_left, second.top()), second.right_bottom());
    place_part(
        ui,
        finding_rect,
        RichText::new(row.finding).color(if wrap { s.text } else { s.weak }),
        (names, if wrap { "summary" } else { "finding" }),
        if wrap { Fit::Wrap } else { Fit::Cut },
    );
    if let Some(r) = meta_rect {
        place_part(
            ui,
            r,
            RichText::new(row.meta).font(caption.clone()).color(s.weak),
            (names, "cost"),
            Fit::CutRight,
        );
    }
    if let Some((part, text)) = row.extra {
        let extra_rect =
            Rect::from_min_max(egui::pos2(text_left, third.top()), third.right_bottom());
        place_part(
            ui,
            extra_rect,
            RichText::new(text).font(caption).color(s.weak),
            (names, part),
            Fit::Cut,
        );
    }
    response
}

/// One line of a group ("All good", "Not enough data", "Declined"): the state marker, then `text` cut to the width
/// (the whole text in the hover text when cut), named "<title>: <part>" ([`ItemNames`]), with `hover`, when not
/// empty, added to the hover text. A `muted` marker is in the weak colour whatever the state (a declined item is not
/// to act on, BC-480).
#[allow(clippy::too_many_arguments)]
pub fn line(
    ui: &mut Ui,
    names: ItemNames<'_>,
    part: &str,
    state: ItemState,
    severity: Option<ItemSeverity>,
    muted: bool,
    text: &str,
    hover: &str,
) -> Response {
    let look = look::current(ui.ctx());
    let body = ui.text_style_height(&egui::TextStyle::Body);
    let width = ui.available_width().max(0.0);
    let (_, rect) = ui.allocate_space(egui::vec2(width, body + 4.0));
    let inner = rect.shrink2(egui::vec2(look.space.s, 2.0));
    let marker_rect = Rect::from_min_size(inner.left_top(), egui::vec2(MARKER, body));
    if muted {
        let weak = ui.visuals().weak_text_color();
        // A declined item was a row: an Ok one was shown for information.
        marker_in(
            ui,
            marker_rect,
            names,
            state,
            weak,
            marker_word(state, true),
        );
    } else {
        marker(ui, marker_rect, names, state, severity);
    }
    let text_rect = Rect::from_min_max(
        egui::pos2(marker_rect.right() + look.space.s, inner.top()),
        inner.right_bottom(),
    );
    let r = place_part(ui, text_rect, RichText::new(text), (names, part), Fit::Cut);
    if hover.is_empty() {
        r
    } else {
        r.on_hover_text(hover)
    }
}

/// The left indent of a row's expanded content, so that it lines up with the title.
pub fn content_indent(ui: &Ui) -> f32 {
    let look = look::current(ui.ctx());
    look.space.s + MARKER + look.space.s
}
