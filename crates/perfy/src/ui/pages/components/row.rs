//! A compact row of Components (DEC-212, ui.md §3.6), the pattern of the Advice page's rows (DEC-210): the
//! component's icon, its name and the device the inventory names, the support chip at the right before the chevron;
//! under them the key live values, and for a component with a limitation, switched off or not checked its one-line
//! reason. Each line is cut with an ellipsis to the row's width (the whole text in the hover text and the accessible
//! value), so that a row's height never depends on its texts or its values (BC-600). The row is one button that opens
//! and closes it.
//!
//! Accessible names: the button `Component: <name>` (expanded or collapsed), the device `<support name> hardware`
//! (`<name> device` for a component without a support rule), the chip `<support name> support`, the key values
//! `<name> values`, the reason `<name> limitation` (`<name> reason` for a component not checked).

use crate::ui::kit;
use crate::ui::look;
use crate::ui::pages::advice::row::{Fit, place};
use eframe::egui::{
    self, CornerRadius, FontId, Rect, Response, RichText, Role, Sense, Ui, WidgetInfo,
};

use std::borrow::Cow;

/// The accessible name of a row's button: `Component: CPU`.
pub fn button_name(title: &str) -> String {
    format!("Component: {title}")
}

/// The accessible name of a row's key values: `CPU values`.
pub fn values_name(title: &str) -> String {
    format!("{title} values")
}

/// The accessible name of a row's limitation line: `CPU limitation`.
pub fn limitation_name(title: &str) -> String {
    format!("{title} limitation")
}

/// The accessible name of the line that says why a component is not checked, which is no limitation: `GPU reason`.
pub fn why_name(title: &str) -> String {
    format!("{title} reason")
}

/// The one-line reason under a row.
pub struct Reason<'a> {
    pub text: Cow<'a, str>,
    /// A limitation is in the text colour, any other reason weak.
    pub limit: bool,
    /// `CPU limitation`, `GPU reason`.
    pub name: String,
}

/// The support chip of a row.
pub struct Chip<'a> {
    pub word: &'a str,
    pub tone: kit::Tone,
    /// `CPU support`.
    pub name: String,
}

/// What a row shows.
pub struct Row<'a> {
    pub title: &'a str,
    pub glyph: char,
    /// The device and its accessible name; an empty device draws nothing.
    pub device: (&'a str, String),
    /// The key live values, each with whether it is drawn weak (not current, UIR-07); `None` for a component without
    /// live values (no line).
    pub values: Option<&'a [super::values::KeyValue]>,
    pub chip: Option<Chip<'a>>,
    /// The one-line reason under the row.
    pub reason: Option<Reason<'a>>,
}

/// Draws `row` across the width of `ui`, open or closed; returns the button's response.
pub fn row(ui: &mut Ui, row: &Row<'_>, open: bool) -> Response {
    let look = look::current(ui.ctx());
    let s = *look.surfaces(ui.visuals().dark_mode);
    let width = ui.available_width().max(0.0);
    let pad = egui::vec2(look.space.s, look.space.xs + 2.0);
    let gap = look.space.s;
    let body = ui.text_style_height(&egui::TextStyle::Body);
    let lines = 1 + usize::from(row.values.is_some()) + usize::from(row.reason.is_some());
    let height = 2.0 * pad.y + lines as f32 * body + (lines - 1) as f32 * 2.0;
    let (_, rect) = ui.allocate_space(egui::vec2(width, height));
    let response = ui.interact(
        rect,
        ui.scope_id().with(("component-row", row.title)),
        Sense::click(),
    );
    let name = button_name(row.title);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(open));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let radius = CornerRadius::same(look.radius_small);
    if response.hovered() {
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
    let line = |i: usize| {
        Rect::from_min_size(
            egui::pos2(inner.left(), inner.top() + i as f32 * (body + 2.0)),
            egui::vec2(inner.width(), body),
        )
    };
    let first = line(0);
    // The icon centred in a column of fixed width, so that every row's name starts at one place.
    let icon_font = FontId::new(look.scale.body, egui::FontFamily::Proportional);
    let icon = ui
        .painter()
        .layout_no_wrap(row.glyph.to_string(), icon_font, s.weak);
    let icon_w = icon_column(ui);
    ui.painter().galley(
        egui::pos2(
            first.left() + (icon_w - icon.size().x) / 2.0,
            first.center().y - icon.size().y / 2.0,
        ),
        icon,
        s.weak,
    );
    let text_left = first.left() + icon_w + gap;
    let mut right = first.right();
    let chevron = ui.painter().layout_no_wrap(
        if open {
            crate::ui::icons::CHEVRON_DOWN
        } else {
            crate::ui::icons::CHEVRON_RIGHT
        }
        .to_string(),
        FontId::new(look.scale.body, egui::FontFamily::Proportional),
        s.weak,
    );
    let at = egui::pos2(
        right - chevron.size().x,
        first.center().y - chevron.size().y / 2.0,
    );
    right -= chevron.size().x + gap;
    ui.painter().galley(at, chevron, s.weak);
    if let Some(chip) = &row.chip {
        let size = kit::chip_size(ui, chip.word, chip.tone);
        let at = egui::pos2(
            (right - size.x).max(text_left),
            first.center().y - size.y / 2.0,
        );
        kit::paint_named_chip(ui, at, chip.word, chip.tone, &chip.name);
        right = at.x - gap;
    }
    // The name keeps what it needs (it is short), the device the rest of the line, cut.
    // Measured in the weight it is drawn in (a regular measure cut "Frame timing" to "Frame timi...").
    let font = FontId::new(
        egui::TextStyle::Body.resolve(ui.style()).size,
        crate::ui::fonts::semibold_in(ui.ctx()),
    );
    let title_w = ui
        .painter()
        .layout_no_wrap(row.title.to_owned(), font, s.text)
        .size()
        .x
        .min((right - text_left).max(0.0));
    let title_rect = Rect::from_min_max(
        egui::pos2(text_left, first.top()),
        egui::pos2(text_left + title_w + 1.0, first.bottom()),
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
    let (device, device_name) = &row.device;
    let device_left = title_rect.right() + gap;
    if !device.is_empty() && device_left < right {
        let r = place(
            ui,
            Rect::from_min_max(
                egui::pos2(device_left, first.top()),
                egui::pos2(right, first.bottom()),
            ),
            RichText::new(*device).color(s.weak),
            Some(device_name),
            Fit::Cut,
        );
        r.on_hover_text(*device);
    }
    let mut next = 1;
    if let Some(values) = row.values {
        let l = line(next);
        next += 1;
        // UIR-07: a value that is not current in the weak colour, the others and the separators in the text colour.
        let mut job = egui::text::LayoutJob::default();
        for (i, (text, weak)) in values.iter().enumerate() {
            let append = |job: &mut egui::text::LayoutJob, text: &str, colour| {
                RichText::new(text).color(colour).append_to(
                    job,
                    ui.style(),
                    egui::FontSelection::Default,
                    egui::Align::Center,
                );
            };
            if i > 0 {
                append(&mut job, super::values::SEP, s.text);
            }
            append(&mut job, text, if *weak { s.weak } else { s.text });
        }
        place(
            ui,
            Rect::from_min_max(egui::pos2(text_left, l.top()), l.right_bottom()),
            job,
            Some(&values_name(row.title)),
            Fit::Cut,
        )
        .on_hover_text(super::values::joined(values));
    }
    if let Some(reason) = &row.reason {
        let l = line(next);
        let colour = if reason.limit { s.text } else { s.weak };
        place(
            ui,
            Rect::from_min_max(egui::pos2(text_left, l.top()), l.right_bottom()),
            RichText::new(reason.text.as_ref()).color(colour),
            Some(&reason.name),
            Fit::Cut,
        )
        .on_hover_text(reason.text.as_ref());
    }
    response
}

/// The width of the icon column, points.
fn icon_column(ui: &Ui) -> f32 {
    look::current(ui.ctx()).scale.body + 2.0
}

/// The left indent of a row's open content, so that it lines up with the name.
pub fn content_indent(ui: &Ui) -> f32 {
    let look = look::current(ui.ctx());
    look.space.s + icon_column(ui) + look.space.s
}
