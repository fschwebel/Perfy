//! The shared components of the visual system (DEC-174, docs/design/ui.md section 4.1): page header, section
//! header, card, list row, chip, callout, empty state and icon. Each reads the tokens of `ui::look` from the
//! context, so a page built from them takes the window's look without colours or sizes of its own.
//!
//! Accessibility: an icon is decoration and is left out of every accessible name (a private-use character would be
//! read as noise); each component that is a control names itself with its text only.

use crate::ui::fonts;
use crate::ui::look::{self, Look};
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Frame, Margin, Response, RichText, Sense, Stroke, Ui,
    WidgetInfo, WidgetType,
};

/// The tone of a chip or a callout. `Accent` is the look's accent (a pointer, not a status); the others take the
/// status colours of `widgets` (BC-480).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Warn,
}

fn tokens(ui: &Ui) -> (Look, bool) {
    (look::current(ui.ctx()), ui.visuals().dark_mode)
}

/// An icon glyph at `size` points in `colour`; not an accessible node.
pub fn icon(ui: &mut Ui, glyph: char, size: f32, colour: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(
        glyph.to_string(),
        FontId::new(size, egui::FontFamily::Proportional),
        colour,
    );
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, colour);
    response
}

/// A page's header: an icon, the title at the title size, and an intro line under it, named `intro_name`.
pub fn page_header(ui: &mut Ui, glyph: char, title: &str, intro_name: &str, intro: &str) {
    let (look, dark) = tokens(ui);
    let s = look.surfaces(dark);
    ui.add_space(look.space.s);
    ui.horizontal(|ui| {
        icon(ui, glyph, look.scale.title * 0.9, s.accent);
        ui.add_space(look.space.s);
        ui.label(
            RichText::new(title)
                .size(look.scale.title)
                .family(fonts::semibold_in(ui.ctx()))
                .color(s.text),
        );
    });
    ui.add_space(look.space.xs);
    let r = ui.label(RichText::new(intro).size(look.scale.body).color(s.weak));
    r.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::Other, true, intro_name);
        info.current_text_value = Some(intro.to_owned());
        info
    });
    ui.add_space(look.space.l);
}

/// A section's heading, with an optional count in the caption style after it.
pub fn section_header(ui: &mut Ui, title: &str, count: Option<usize>) -> Response {
    let (look, dark) = tokens(ui);
    let s = look.surfaces(dark);
    let r = ui
        .horizontal(|ui| {
            let r = ui.label(
                RichText::new(title)
                    .size(look.scale.subheading)
                    .family(fonts::semibold_in(ui.ctx()))
                    .color(s.text),
            );
            if let Some(n) = count {
                ui.label(
                    RichText::new(n.to_string())
                        .size(look.scale.caption)
                        .color(s.weak),
                );
            }
            r
        })
        .inner;
    ui.add_space(look.space.s);
    r
}

/// The frame of a card in the current look.
pub fn card_frame(ui: &Ui) -> Frame {
    let (look, dark) = tokens(ui);
    let s = look.surfaces(dark);
    Frame::new()
        .fill(s.card)
        .stroke(Stroke::new(1.0, s.card_stroke))
        .corner_radius(CornerRadius::same(look.radius))
        .inner_margin(Margin::same(look.space.m as i8))
}

/// A card of `width` points (the whole width with `None`): its frame and `add` inside.
pub fn card<R>(
    ui: &mut Ui,
    width: Option<f32>,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    card_frame(ui).show(ui, |ui| {
        let inner = width.map_or(ui.available_width(), |w| {
            (w - 2.0 * look::current(ui.ctx()).space.m).max(0.0)
        });
        ui.set_width(inner);
        add(ui)
    })
}

/// The fill and text colour of a chip of `tone`.
fn chip_colours(ui: &Ui, tone: Tone) -> (Color32, Color32) {
    let (look, dark) = tokens(ui);
    let s = look.surfaces(dark);
    match tone {
        Tone::Neutral => (s.hover, s.weak),
        Tone::Accent => (s.accent_fill, s.on_accent_fill),
        Tone::Warn => {
            let w = crate::ui::widgets::warn_colour(ui);
            (w.gamma_multiply(0.16), w)
        }
    }
}

/// The text of a chip laid out, and its size with the padding.
fn chip_layout(ui: &Ui, text: &str, tone: Tone) -> (std::sync::Arc<egui::Galley>, egui::Vec2) {
    let look = look::current(ui.ctx());
    let (_, fg) = chip_colours(ui, tone);
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::new(look.scale.caption, fonts::medium_in(ui.ctx())),
        fg,
    );
    let size = galley.size() + egui::vec2(2.0 * look.space.s, 4.0);
    (galley, size)
}

/// Paints a chip whose top-left corner is `at`, and adds a label node named `text` over it (so a test or a screen
/// reader finds the mark inside a painted row). Returns its rectangle.
fn paint_chip(ui: &mut Ui, at: egui::Pos2, text: &str, tone: Tone) -> egui::Rect {
    let (rect, node) = paint_chip_node(ui, at, text, tone);
    node.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    rect
}

/// Paints a chip as [`paint_chip`] does and returns its rectangle and its hover response, without naming it.
fn paint_chip_node(ui: &mut Ui, at: egui::Pos2, text: &str, tone: Tone) -> (egui::Rect, Response) {
    let look = look::current(ui.ctx());
    let (fill, fg) = chip_colours(ui, tone);
    let (galley, size) = chip_layout(ui, text, tone);
    let rect = egui::Rect::from_min_size(at, size);
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(look.radius_small.saturating_mul(2)),
        fill,
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    let id = ui.id().with(("chip", text, at.x as i32, at.y as i32));
    (rect, ui.interact(rect, id, Sense::hover()))
}

/// The size of a chip showing `text`, its padding included.
pub fn chip_size(ui: &Ui, text: &str, tone: Tone) -> egui::Vec2 {
    chip_layout(ui, text, tone).1
}

/// Paints a chip showing `text` whose top-left corner is `at`, as a node named `name` whose value is `text` (a
/// painted row with several chips of one word names each by what it marks: "CPU support").
pub fn paint_named_chip(
    ui: &mut Ui,
    at: egui::Pos2,
    text: &str,
    tone: Tone,
    name: &str,
) -> egui::Rect {
    let (rect, node) = paint_chip_node(ui, at, text, tone);
    node.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::Other, true, name);
        info.current_text_value = Some(text.to_owned());
        info
    });
    rect
}

/// A chip: a short word on a rounded tinted fill, in the medium weight; a label node named `text`.
pub fn chip(ui: &mut Ui, text: &str, tone: Tone) -> Response {
    let (_, size) = chip_layout(ui, text, tone);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    paint_chip(ui, rect.min, text, tone);
    response
}

/// A callout: an accent-tinted block with an icon and a title, then `add`.
pub fn callout<R>(ui: &mut Ui, glyph: char, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let (look, dark) = tokens(ui);
    let s = look.surfaces(dark);
    Frame::new()
        .fill(s.accent_fill)
        .corner_radius(CornerRadius::same(look.radius))
        .inner_margin(Margin::same(look.space.m as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon(ui, glyph, look.scale.subheading, s.on_accent_fill);
                ui.label(
                    RichText::new(title)
                        .size(look.scale.body)
                        .family(fonts::semibold_in(ui.ctx()))
                        .color(s.on_accent_fill),
                );
            });
            ui.add_space(look.space.xs);
            add(ui)
        })
        .inner
}

/// What a clickable [`list_row`] or [`tile`] shows.
pub struct Entry<'a> {
    /// An icon before the text (rows) or above the title (tiles).
    pub glyph: Option<char>,
    /// A line above the title (tiles), in the caption style.
    pub overline: Option<&'a str>,
    pub title: &'a str,
    /// A line under the title, in the caption style.
    pub caption: Option<&'a str>,
    pub chips: &'a [(&'a str, Tone)],
}

/// A clickable row of a list: an optional icon, the title (wrapped), an optional caption under it, the chips under
/// the text, and a chevron at the right. Painted, so that the row is one button named by its title (its texts are
/// not separate nodes); each chip is a label node of its own. Hovering tints the row.
pub fn list_row(ui: &mut Ui, entry: &Entry<'_>) -> Response {
    let (look, dark) = tokens(ui);
    let s = *look.surfaces(dark);
    let pad = egui::vec2(look.space.s, look.space.xs + 2.0);
    let width = ui.available_width();
    let icon_w = if entry.glyph.is_some() {
        look.scale.subheading + look.space.s
    } else {
        0.0
    };
    let chevron_w = look.scale.body + look.space.xs;
    let text_w = (width - 2.0 * pad.x - icon_w - chevron_w).max(40.0);
    let painter = ui.painter().clone();
    let title = painter.layout(
        entry.title.to_owned(),
        FontId::new(look.scale.body, egui::FontFamily::Proportional),
        s.text,
        text_w,
    );
    let caption = entry.caption.map(|c| {
        painter.layout(
            c.to_owned(),
            FontId::new(look.scale.caption, egui::FontFamily::Proportional),
            s.weak,
            text_w,
        )
    });
    let chips: Vec<(egui::Vec2, &str, Tone)> = entry
        .chips
        .iter()
        .map(|(t, tone)| (chip_layout(ui, t, *tone).1, *t, *tone))
        .collect();
    let chip_h = chips.iter().map(|c| c.0.y).fold(0.0, f32::max);
    let mut height = title.size().y;
    if let Some(c) = &caption {
        height += 2.0 + c.size().y;
    }
    if !chips.is_empty() {
        height += look.space.xs + chip_h;
    }
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height + 2.0 * pad.y), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, entry.title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let radius = CornerRadius::same(look.radius_small);
    if response.hovered() {
        painter.rect_filled(rect, radius, s.hover);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.5, s.accent),
            egui::StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + pad.x;
    let top = rect.top() + pad.y;
    if let Some(g) = entry.glyph {
        let galley = painter.layout_no_wrap(
            g.to_string(),
            FontId::new(look.scale.subheading, egui::FontFamily::Proportional),
            s.weak,
        );
        painter.galley(egui::pos2(x, top), galley, s.weak);
        x += icon_w;
    }
    let mut y = top;
    let title_h = title.size().y;
    painter.galley(egui::pos2(x, y), title, s.text);
    y += title_h;
    if let Some(c) = caption {
        y += 2.0;
        let h = c.size().y;
        painter.galley(egui::pos2(x, y), c, s.weak);
        y += h;
    }
    if !chips.is_empty() {
        y += look.space.xs;
        let mut cx = x;
        for (size, text, tone) in chips {
            paint_chip(ui, egui::pos2(cx, y), text, tone);
            cx += size.x + look.space.xs;
        }
    }
    let chevron = painter.layout_no_wrap(
        crate::ui::icons::CHEVRON_RIGHT.to_string(),
        FontId::new(look.scale.body, egui::FontFamily::Proportional),
        s.weak,
    );
    let at = egui::pos2(
        rect.right() - pad.x - chevron.size().x,
        rect.center().y - chevron.size().y / 2.0,
    );
    painter.galley(at, chevron, s.weak);
    response
}

/// A clickable tile: a card with an icon and an overline, the title in the subheading style (wrapped), an optional
/// caption and the chips at the bottom, `width` wide and at least `min_height` high. Painted like [`list_row`]: one
/// button named by its title; each chip a label node.
pub fn tile(ui: &mut Ui, entry: &Entry<'_>, width: f32, min_height: f32) -> Response {
    let (look, dark) = tokens(ui);
    let s = *look.surfaces(dark);
    let pad = look.space.m;
    let inner = (width - 2.0 * pad).max(40.0);
    let painter = ui.painter().clone();
    let head = entry.overline.map(|o| {
        painter.layout(
            o.to_owned(),
            FontId::new(look.scale.caption, fonts::medium_in(ui.ctx())),
            s.weak,
            inner - look.scale.subheading - look.space.s,
        )
    });
    let title = painter.layout(
        entry.title.to_owned(),
        FontId::new(look.scale.subheading, fonts::semibold_in(ui.ctx())),
        s.text,
        inner,
    );
    let caption = entry.caption.map(|c| {
        painter.layout(
            c.to_owned(),
            FontId::new(look.scale.caption, egui::FontFamily::Proportional),
            s.weak,
            inner,
        )
    });
    let chips: Vec<(egui::Vec2, &str, Tone)> = entry
        .chips
        .iter()
        .map(|(t, tone)| (chip_layout(ui, t, *tone).1, *t, *tone))
        .collect();
    let chip_h = chips.iter().map(|c| c.0.y).fold(0.0, f32::max);
    let head_h = look
        .scale
        .subheading
        .max(head.as_ref().map_or(0.0, |h| h.size().y));
    let mut height = head_h + look.space.s + title.size().y;
    if let Some(c) = &caption {
        height += look.space.xs + c.size().y;
    }
    if !chips.is_empty() {
        height += look.space.s + chip_h;
    }
    let height = (height + 2.0 * pad).max(min_height);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, entry.title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let radius = CornerRadius::same(look.radius);
    let fill = if response.hovered() { s.hover } else { s.card };
    painter.rect_filled(rect, radius, fill);
    let edge = if response.hovered() || response.has_focus() {
        s.accent
    } else {
        s.card_stroke
    };
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, edge),
        egui::StrokeKind::Inside,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let left = rect.left() + pad;
    let mut y = rect.top() + pad;
    let mut x = left;
    if let Some(g) = entry.glyph {
        let galley = painter.layout_no_wrap(
            g.to_string(),
            FontId::new(look.scale.subheading, egui::FontFamily::Proportional),
            s.accent,
        );
        painter.galley(egui::pos2(x, y), galley, s.accent);
        x += look.scale.subheading + look.space.s;
    }
    if let Some(h) = head {
        let hy = y + (head_h - h.size().y) / 2.0;
        painter.galley(egui::pos2(x, hy), h, s.weak);
    }
    y += head_h + look.space.s;
    let title_h = title.size().y;
    painter.galley(egui::pos2(left, y), title, s.text);
    y += title_h;
    if let Some(c) = caption {
        y += look.space.xs;
        let h = c.size().y;
        painter.galley(egui::pos2(left, y), c, s.weak);
        y += h;
    }
    if !chips.is_empty() {
        // At the bottom of the tile, so that the chips of a row of tiles line up.
        let cy = (rect.bottom() - pad - chip_h).max(y + look.space.s);
        let mut cx = left;
        for (size, text, tone) in chips {
            paint_chip(ui, egui::pos2(cx, cy), text, tone);
            cx += size.x + look.space.xs;
        }
    }
    response
}

/// The height a [`tile`] of `width` needs for `entry`, without drawing it (to give a row of tiles one height).
pub fn tile_height(ui: &Ui, entry: &Entry<'_>, width: f32) -> f32 {
    let look = look::current(ui.ctx());
    let pad = look.space.m;
    let inner = (width - 2.0 * pad).max(40.0);
    let painter = ui.painter();
    let measure = |text: &str, size: f32, family: egui::FontFamily, w: f32| {
        painter
            .layout(
                text.to_owned(),
                FontId::new(size, family),
                Color32::WHITE,
                w,
            )
            .size()
            .y
    };
    let head_h = look.scale.subheading.max(entry.overline.map_or(0.0, |o| {
        measure(o, look.scale.caption, fonts::medium_in(ui.ctx()), inner)
    }));
    let mut h = head_h
        + look.space.s
        + measure(
            entry.title,
            look.scale.subheading,
            fonts::semibold_in(ui.ctx()),
            inner,
        );
    if let Some(c) = entry.caption {
        h += look.space.xs + measure(c, look.scale.caption, egui::FontFamily::Proportional, inner);
    }
    if !entry.chips.is_empty() {
        h += look.space.s + look.scale.caption + 6.0;
    }
    h + 2.0 * pad
}

/// An empty state: an icon and one line, centred in the available width.
pub fn empty_state(ui: &mut Ui, glyph: char, name: &str, text: &str) {
    let (look, dark) = tokens(ui);
    let s = look.surfaces(dark);
    ui.vertical_centered(|ui| {
        ui.add_space(look.space.l);
        icon(ui, glyph, look.scale.title, s.weak);
        ui.add_space(look.space.s);
        crate::ui::widgets::named_value(ui, name, text, false);
        ui.add_space(look.space.l);
    });
}

/// A side-bar entry: the page's icon and title, an optional count at the right (in its colour, else drawn like the
/// title), and a pill of the accent fill behind the current page. In a `rail` (a narrow window) only the icon
/// shows, centred, with the count small at its top right; the title stays in the accessible name and the hover
/// text. One button named `title` with its selected state; the caller may name it again (the Advice count).
pub fn nav_item(
    ui: &mut Ui,
    glyph: char,
    title: &str,
    badge: Option<(&str, Option<Color32>)>,
    selected: bool,
    rail: bool,
) -> Response {
    let (look, dark) = tokens(ui);
    let s = look.surfaces(dark);
    let height = look.scale.body + 2.0 * (look.space.s - 1.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, selected, title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let radius = CornerRadius::same(look.radius_small);
    let painter = ui.painter();
    let fg = if selected {
        painter.rect_filled(rect, radius, s.accent_fill);
        s.on_accent_fill
    } else {
        if response.hovered() {
            painter.rect_filled(rect, radius, s.hover);
        }
        s.text
    };
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.5, s.accent),
            egui::StrokeKind::Inside,
        );
    }
    let icon_size = look.scale.body + 2.0;
    if rail {
        let icon = painter.layout_no_wrap(
            glyph.to_string(),
            FontId::new(icon_size, egui::FontFamily::Proportional),
            if selected { fg } else { s.weak },
        );
        let at = rect.center() - icon.size() / 2.0;
        let icon_rect = egui::Rect::from_min_size(at, icon.size());
        painter.galley(at, icon, fg);
        if let Some((count, colour)) = badge {
            let colour = colour.unwrap_or(fg);
            let digits = count.trim_matches(|c| c == '(' || c == ')');
            let galley = painter.layout_no_wrap(
                digits.to_owned(),
                FontId::new(look.scale.caption - 2.0, fonts::medium_in(ui.ctx())),
                colour,
            );
            let pos = egui::pos2(icon_rect.right() - 1.0, icon_rect.top() - 4.0);
            painter.galley(pos, galley, colour);
        }
    } else {
        let left = rect.left() + look.space.m * 0.75;
        let icon = painter.layout_no_wrap(
            glyph.to_string(),
            FontId::new(icon_size, egui::FontFamily::Proportional),
            if selected { fg } else { s.weak },
        );
        let icon_width = icon.size().x.max(icon_size);
        let icon_pos = egui::pos2(left, rect.center().y - icon.size().y / 2.0);
        painter.galley(icon_pos, icon, fg);
        let text = painter.layout_no_wrap(
            title.to_owned(),
            FontId::new(look.scale.body, fonts::medium_in(ui.ctx())),
            fg,
        );
        let text_pos = egui::pos2(
            left + icon_width + look.space.s,
            rect.center().y - text.size().y / 2.0,
        );
        painter.galley(text_pos, text, fg);
        if let Some((count, colour)) = badge {
            let colour = colour.unwrap_or(fg);
            let galley = painter.layout_no_wrap(
                count.to_owned(),
                FontId::new(look.scale.caption, fonts::medium_in(ui.ctx())),
                colour,
            );
            let pos = egui::pos2(
                rect.right() - look.space.m * 0.75 - galley.size().x,
                rect.center().y - galley.size().y / 2.0,
            );
            painter.galley(pos, galley, colour);
        }
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}
