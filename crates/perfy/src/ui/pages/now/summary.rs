//! The lines at the top of Now: the time of the last sample and its age, the live limiter line (the same line as
//! the top bar's, UIR-08) and the session line (foreground application, Game Mode, input). The summary strip is
//! in `strip`.

use super::cards::{NEEDS_AGENT, absence_reason, processes_unsupported};
use crate::ui::app::NO_LIVE_VALUE;
use crate::ui::format::FormatProfile;
use crate::ui::glossary;
use crate::ui::model::Model;
use crate::ui::widgets;
use eframe::egui::{self, RichText};

/// Page width from which the status lines are one line, in points.
pub const ONE_STATUS_LINE: f32 = 1400.0;

/// The status line under the title (DEC-177 (1)): the time of the last sample in the weak colour, the limiter's
/// fields and the session's, in one line on a page of [`ONE_STATUS_LINE`] points or more, else the session on a
/// second line. The arrangement follows the page width, never the text (BC-766: the tiles under it must not move
/// when a value grows).
pub(super) fn show(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    if ui.available_width() >= ONE_STATUS_LINE {
        ui.horizontal_wrapped(|ui| {
            age_and_limiter(ui, model, profile);
            // BC-2994: no separator starts a row when the line wraps.
            let next = widgets::item_width(ui, "Session:", 0.0);
            widgets::separate(ui, next);
            session_line(ui, model, profile);
        });
    } else {
        ui.horizontal_wrapped(|ui| age_and_limiter(ui, model, profile));
        ui.horizontal_wrapped(|ui| session_line(ui, model, profile));
    }
}

/// The age of the data, then the limiter's fields.
fn age_and_limiter(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    {
        let weak = ui.visuals().weak_text_color();
        // The line shows the time of day and the age; the node's value and the hover text keep the whole "As of"
        // text with the date and the offset.
        let whole = as_of(model, profile);
        let shown = short_as_of(model, profile).unwrap_or_else(|| whole.clone());
        let r = ui.label(egui::RichText::new(shown).color(weak));
        r.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, "As of");
            info.current_text_value = Some(whole.clone());
            info
        });
        r.on_hover_text(whole.as_str());
        if model.has_label_series() {
            let next = widgets::item_width(ui, "Workload:", 0.0);
            widgets::separate(ui, next);
            limiter_line(ui, model);
        }
    }
}

/// The live limiter line (UIR-08): "Workload: Gaming   Limited by: GPU   High confidence" (the top bar's fields) with the dominant resource's swatch and
/// the classifier's codes in the hover text; "label stale (n s)" in the warning colour beyond 5 s; nothing when
/// the catalogue has no label series.
fn limiter_line(ui: &mut egui::Ui, model: &Model) {
    if !model.has_label_series() {
        return;
    }
    {
        // DEC-119: no live label while disconnected.
        if !model.live_values_shown() {
            widgets::named_value(ui, crate::ui::app::NOW_LIMITER_LINE, NO_LIVE_VALUE, false);
            return;
        }
        let label = model.now().and_then(|now| model.current_label(now));
        let Some(label) = label else {
            widgets::named_value(
                ui,
                crate::ui::app::NOW_LIMITER_LINE,
                "Waiting for the classifier",
                false,
            );
            return;
        };
        let hover = glossary::label_hover(&label);
        // LA-26: the top bar's rule, the label's age alone.
        if let Some(text) = glossary::stale_label(&label) {
            widgets::dot(ui, widgets::warn_colour(ui));
            widgets::named_value(ui, crate::ui::app::NOW_LIMITER_LINE, &text, false)
                .on_hover_text(hover);
            return;
        }
        // LUI-31: in the text colour, as the top bar's dot and the Timeline's neutral limiter lane.
        if label.dominant.is_some() {
            widgets::dot(ui, ui.visuals().text_color());
        }
        let devices = model.device_names();
        let fps = model.current_fps();
        widgets::limiter_fields(
            ui,
            crate::ui::app::NOW_LIMITER_LINE,
            &glossary::limiter_fields(&label, &devices, fps),
            &glossary::label_line_with(&label, &devices, fps),
            &glossary::label_hover_with(&label, &devices),
        );
    }
}

/// The time of the latest sample and its age on the wall clock (UIR-07): "As of 2026-10-04 13:59:59 (UTC+02:00),
/// 10 s ago"; while disconnected, "No live values; last sample at ..." (DEC-119: the values read as a dash).
pub fn as_of(model: &Model, profile: &FormatProfile) -> String {
    let Some(t) = model.latest_tick else {
        return "Waiting for the first sample".to_owned();
    };
    let when = format!("{} ({})", profile.date_time(t), profile.offset_label(t));
    if !model.live_values_shown() {
        return format!("No live values; last sample at {when}");
    }
    // BC-1210: the latest sample is one of the replayed ring (or of the previous connection), not a delay.
    if model.waiting_for_data() {
        return "Waiting for current data".to_owned();
    }
    match model.data_age() {
        Some(age) => format!("As of {when}, {} ago", profile.duration(age as f64 / 1e6)),
        None => format!("As of {when}"),
    }
}

/// The short form of [`as_of`] for the status line: "As of 13:59:59, 1 s ago" while live values are shown and the
/// sample is current; `None` otherwise (the whole text is shown then).
pub fn short_as_of(model: &Model, profile: &FormatProfile) -> Option<String> {
    let t = model.latest_tick?;
    if !model.live_values_shown() || model.waiting_for_data() {
        return None;
    }
    let age = model.data_age()?;
    Some(format!(
        "As of {}, {} ago",
        profile.time(t),
        profile.duration(age as f64 / 1e6)
    ))
}

/// The session line: foreground application (image name only), Game Mode and input, from the agent.
fn session_line(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    {
        ui.label(RichText::new("Session:").color(ui.visuals().weak_text_color()));
        // Without a process message there is no foreground application to name (UIR-D8).
        let named = !processes_unsupported(model);
        if named {
            ui.label(RichText::new("foreground").color(ui.visuals().weak_text_color()));
            widgets::named_value(ui, "Foreground application", &foreground(model), true);
        }
        for (i, (metric, name)) in [
            ("session.game_mode", "Game Mode"),
            ("session.interactive", "Interactive"),
        ]
        .into_iter()
        .enumerate()
        {
            if named || i > 0 {
                let next = widgets::item_width(ui, name, 0.0);
                widgets::separate(ui, next);
            }
            ui.label(RichText::new(name).color(ui.visuals().weak_text_color()));
            // BC-331: a value within 2.5 periods, so that one missed sample does not read as an absence.
            let value = model
                .series_of(metric)
                .find_map(|s| {
                    model
                        .recent_value(s.id)
                        .map(|v| profile.quantity(s.desc.unit, metric, v))
                })
                .unwrap_or_else(|| {
                    // LC-15: a dash while the first current data is awaited (as the limiter and the tiles), so
                    // that "waiting for data" twice does not wrap the line and move the tiles down.
                    if model.waiting_for_data() {
                        NO_LIVE_VALUE.to_owned()
                    } else {
                        absence_reason(model, "agent")
                    }
                });
            widgets::named_value(ui, name, &value, false);
        }
        // The Processes card is hidden without a process message; its count of processes moves here.
        if !named {
            for info in model.series_of("proc.count") {
                if let Some(v) = model.last_value(info.id) {
                    let next = widgets::item_width(ui, "Process count", 0.0);
                    widgets::separate(ui, next);
                    ui.label(RichText::new("Process count").color(ui.visuals().weak_text_color()));
                    // UIR-07: a count that is not current has its age and is drawn weak.
                    let (shown, weak) = super::cards::aged(
                        model,
                        profile,
                        &[info.id],
                        profile.quantity(info.desc.unit, info.metric(), v),
                    );
                    if weak {
                        super::cards::weak_value(ui, &info.caption(), &shown);
                    } else {
                        widgets::named_value(ui, &info.caption(), &shown, false);
                    }
                }
            }
        }
    }
}

/// The foreground application of the latest process rows; without an agent in the console session, whose
/// reports name it, "Needs the Perfy agent" (BC-401).
fn foreground(model: &Model) -> String {
    // DEC-119: the last rows received are not current.
    if !model.live_values_shown() {
        return NO_LIVE_VALUE.to_owned();
    }
    let no_agent = model.status.as_ref().is_some_and(|s| s.no_agent_in_session);
    match &model.processes {
        None => "waiting for process data".to_owned(),
        Some(Err(e)) => e.headline().to_owned(),
        Some(Ok(None)) => "no process list received yet".to_owned(),
        Some(Ok(Some(top))) => {
            let data = &top.section.data;
            data.foreground
                .and_then(|key| data.rows.iter().find(|r| r.key() == key))
                .map(|r| perfy_model::sanitize::text(&r.image, 64))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| {
                    if no_agent {
                        NEEDS_AGENT.to_owned()
                    } else {
                        "none named (the desktop, a system process or another session)".to_owned()
                    }
                })
        }
    }
}
