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

/// The time of the last sample, the limiter line and the session line.
pub(super) fn show(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    widgets::named_value(ui, "As of", &as_of(model, profile), false);
    limiter_line(ui, model);
    session_line(ui, model, profile);
}

/// The live limiter line (UIR-08): "Workload: Gaming   Limited by: GPU   High confidence" (the top bar's fields) with the dominant resource's swatch and
/// the classifier's codes in the hover text; "label stale (n s)" in the warning colour beyond 3 s; nothing when
/// the catalogue has no label series.
fn limiter_line(ui: &mut egui::Ui, model: &Model) {
    if !model.has_label_series() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        // DEC-119: no live label while disconnected.
        if !model.live_values_shown() {
            widgets::named_value(ui, "Limiter", NO_LIVE_VALUE, false);
            return;
        }
        let label = model.now().and_then(|now| model.current_label(now));
        let Some(label) = label else {
            widgets::named_value(ui, "Limiter", "Waiting for the classifier", false);
            return;
        };
        let hover = glossary::label_hover(&label);
        // LA-26: the top bar's rule, the label's age alone.
        if let Some(text) = glossary::stale_label(&label) {
            widgets::dot(ui, widgets::warn_colour(ui));
            widgets::named_value(ui, "Limiter", &text, false).on_hover_text(hover);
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
            "Limiter",
            &glossary::limiter_fields(&label, &devices, fps),
            &glossary::label_line_with(&label, &devices, fps),
            &glossary::label_hover_with(&label, &devices),
        );
    });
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

/// The session line: foreground application (image name only), Game Mode and input, from the agent.
fn session_line(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Session:").strong());
        // Without a process message there is no foreground application to name (UIR-D8).
        let named = !processes_unsupported(model);
        if named {
            ui.label("foreground");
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
                ui.separator();
            }
            ui.label(name);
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
                    ui.separator();
                    ui.label("Process count");
                    let shown = profile.quantity(info.desc.unit, info.metric(), v);
                    widgets::named_value(ui, &info.caption(), &shown, false);
                }
            }
        }
    });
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
        Some(Ok(None)) => "no process rows yet".to_owned(),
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
