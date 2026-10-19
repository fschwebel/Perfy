//! The option row (UIR-36): a caption and mutually exclusive options drawn as selectable labels. The row is one Tab
//! stop; while it has the keyboard focus, Left and Right choose the previous and next option, wrapping (Home and End
//! stay with the page: History's End is "Now"). AccessKit sees a `RadioGroup` named by the caption with one
//! `RadioButton` per option and its checked state.

use eframe::egui::{
    self, EventFilter, Id, Key, Modifiers, Response, Sense, StrokeKind, Ui, UiBuilder, WidgetInfo,
    WidgetType,
};

/// The id of the option row captioned `caption` in `ui` (one row per caption in a parent).
fn row_id(ui: &Ui, caption: &str) -> Id {
    ui.make_persistent_id(("perfy-option-row", caption))
}

/// The option the keys pressed this frame choose, from `selected` among `n` options, if any.
fn key_choice(ui: &Ui, n: usize, selected: Option<usize>) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let (left, right) = ui.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowLeft),
            i.consume_key(Modifiers::NONE, Key::ArrowRight),
        )
    });
    if right {
        Some(selected.map_or(0, |s| (s + 1) % n))
    } else if left {
        Some(selected.map_or(n - 1, |s| (s + n - 1) % n))
    } else {
        None
    }
}

/// What an option row returns: the option picked this frame (a click, or a key while the row has the focus), and
/// the row's response (the `RadioGroup` node).
pub struct OptionRowResponse {
    pub picked: Option<usize>,
    pub response: Response,
}

/// Draws `caption` and `options` in the current layout (callers wrap it in `horizontal_wrapped`), `selected` drawn
/// as chosen (`None`: no option is, for example while a span replaces the presets). Returns the option picked this
/// frame; picking the selected option again is reported too, so that a caller can make a default explicit.
pub fn option_row<S: AsRef<str>>(
    ui: &mut Ui,
    caption: &str,
    options: &[S],
    selected: Option<usize>,
) -> OptionRowResponse {
    let label = ui.label(caption);
    let id = row_id(ui, caption);
    let enabled = ui.is_enabled();
    let focused = enabled && ui.memory(|m| m.has_focus(id));
    let mut picked = None;
    if focused {
        // Left and Right act on the row instead of moving the focus; Tab still leaves it.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    horizontal_arrows: true,
                    ..EventFilter::default()
                },
            );
        });
        picked = key_choice(ui, options.len(), selected);
    }
    let shown = picked.or(selected);
    let row = ui.scope_builder(
        UiBuilder::new()
            .id(id)
            .sense(Sense::focusable_noninteractive()),
        |ui| {
            // The group's node exists before its options', so that AccessKit lists them as its children, also
            // when the row is disabled and so not focusable.
            ui.ctx().accesskit_node_builder(id, |_| {});
            for (i, text) in options.iter().enumerate() {
                let text = text.as_ref();
                let on = shown == Some(i);
                // CLICK without FOCUSABLE: the options are no Tab stops of their own.
                let r = ui.add(egui::Button::selectable(on, text).sense(Sense::CLICK));
                r.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, enabled, on, text));
                if r.clicked() {
                    picked = Some(i);
                }
            }
        },
    );
    let response = row.response.labelled_by(label.id);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::RadioGroup, enabled, caption));
    if focused {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            3.0,
            ui.visuals().selection.stroke,
            StrokeKind::Outside,
        );
    }
    if picked.is_some() {
        ui.ctx().request_repaint();
    }
    OptionRowResponse { picked, response }
}
