//! The "Power (estimated)" section of History (DEC-144, sensors.md §17): the estimated wall power of the whole PC
//! over the page range, derived in the window from the column means of the stored CPU and graphics card power
//! (`QuerySeriesMeans`), with the energy of the range, of each local day and its cost. Closed by default, and asked
//! only while open with a power supply set; the charts and their queries are untouched.

use super::axis::{time_spacer, value_spacer, x_formatter, x_of, y_formatter};
use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::power::{self, Derived, Grid, Sources};
use crate::ui::source::Command;
use crate::ui::widgets;
use eframe::egui;
use egui_plot::{Line, Plot, PlotPoints};
use perfy_model::time::Timestamp;

/// The section's title.
pub const TITLE: &str = "Power (estimated)";

/// The key of its open state in the preferences (`[sections]`).
const SECTION: &str = "history_power";

/// Most columns asked: the plot's width is never above it, and a 31-day range still splits into whole days.
pub const MAX_COLUMNS: u16 = 1024;

/// What was asked: the columns and the series.
type Key = power::Key;

/// The section's queries and answer.
pub type PowerView = power::Asked;

/// "Energy over the range: 3.21 kWh, about 0.99 EUR (estimated, covers 6 h 10 min)", with
/// [`power::APPROXIMATE`] when the service sent no sample counts for minute or hour columns.
pub fn energy_line(
    p: &FormatProfile,
    d: &Derived,
    setting: &crate::ui::prefs::PowerSetting,
) -> String {
    format!(
        "Energy over the range: {} ({}, covers {}{})",
        power::energy_and_cost(p, &d.total, setting),
        power::ESTIMATED,
        p.duration(d.total.covered_us as f64 / 1e6),
        if d.approximate {
            format!("; {}", power::APPROXIMATE)
        } else {
            String::new()
        }
    )
}

/// The section, under the range line; `range` is the page range shown.
pub(super) fn show(ui: &mut egui::Ui, app: &mut App, range: (Timestamp, Timestamp)) {
    let initial = app.section_initial(SECTION);
    let shown = egui::CollapsingHeader::new(TITLE)
        .id_salt("perfy-history-power")
        .default_open(false)
        .open(initial)
        .show(ui, |ui| body(ui, app, range));
    app.section_record(SECTION, shown.openness > 0.5);
}

/// The node of the assumed power supply's line (item 220).
pub const ASSUMED_NAME: &str = "Measurements power supply";
/// The link to Settings beside it.
pub const CHOOSE_LINK: &str = "Choose your power supply in Settings";

fn body(ui: &mut egui::Ui, app: &mut App, (from, to): (Timestamp, Timestamp)) {
    // Item 220: without a power supply chosen the estimate assumes one, says so, and links to Settings.
    let supply = power::supply(&app.power_setting().psu, &app.model);
    let psu = supply.psu;
    if supply.assumed {
        ui.horizontal_wrapped(|ui| {
            let text = format!("{}.", power::assumed_text(&app.profile, &psu));
            widgets::named_value(ui, ASSUMED_NAME, &text, false);
            if widgets::link(ui, CHOOSE_LINK).clicked() {
                app.page = crate::ui::app::Page::Settings;
            }
        });
    }
    let s: Sources = power::sources(&app.model);
    if s.cpu.is_empty() {
        let text = power::missing_text(
            perfy_model::power::Missing::NoValue(perfy_model::power::Input::Cpu),
            &s,
        );
        widgets::named_value(ui, "Measurements power", &text, false);
        return;
    }
    // N6 F3: once the store answered this range from a tier coarser than its columns (its finer data deleted), it
    // is asked again in columns at least one bucket wide.
    let base = Grid::of(from, to, MAX_COLUMNS);
    let grid = Grid::at_least(from, to, MAX_COLUMNS, app.history.power.floor_us(&base));
    let key: Key = (grid, s.all_ids());
    if app.model.is_connected() && app.history.power.wants(&key) {
        let request = app.request_id();
        let query = grid.query(&key.1);
        app.history.power.sent(request, key.clone(), base);
        app.send(Command::QueryMeans { request, query });
    }
    let profile = app.profile.clone();
    let answer = app.history.power.answer().map(|(k, a)| (k.0, a.clone()));
    match answer {
        None => {
            widgets::named_value(ui, "Measurements power", "Loading", false);
        }
        Some((_, Err(e))) => {
            let text = format!("{}: {}", e.headline(), e.detail);
            widgets::named_value(ui, "Measurements power", &text, false);
        }
        Some((grid, Ok((data, means)))) => {
            let d = power::derive(&psu, &s, &grid, (from, to), &data, &means, &profile);
            draw(ui, app, &profile, &d, &s, (from, to), grid);
        }
    }
}

fn draw(
    ui: &mut egui::Ui,
    app: &App,
    p: &FormatProfile,
    d: &Derived,
    s: &Sources,
    (from, to): (Timestamp, Timestamp),
    grid: Grid,
) {
    let setting = app.power_setting();
    widgets::named_value(
        ui,
        "Measurements power: energy",
        &energy_line(p, d, setting),
        true,
    );
    if let Some(m) = d.first_missing.filter(|_| d.missing_us > 0) {
        widgets::named_value(
            ui,
            "Measurements power: missing",
            &format!(
                "No estimate for {} of it: {}",
                p.duration(d.missing_us as f64 / 1e6),
                power::missing_reason(m, s)
            ),
            false,
        );
    }
    // #185: time whose estimate left a processor's CPU power out, worded as a missing input.
    if let Some(reason) = power::left_out_reason(&d.left_out).filter(|_| d.left_out_us > 0) {
        widgets::named_value(
            ui,
            "Measurements power: left out",
            &format!(
                "Left out for {} of it: {reason}",
                p.duration(d.left_out_us as f64 / 1e6)
            ),
            false,
        );
    }
    let Some((mean, max)) = d.wall_stats() else {
        widgets::named_value(
            ui,
            "Measurements power: wall power",
            "No estimate in this range",
            false,
        );
        return;
    };
    widgets::named_value(
        ui,
        "Measurements power: wall power",
        &format!(
            "Wall power ({}): mean {}, max {}",
            power::ESTIMATED,
            mean.map_or_else(|| "\u{2013}".to_owned(), |m| power::watts(p, m)),
            power::watts(p, max)
        ),
        false,
    );
    // Each column's estimate at its middle; a missing column breaks the line.
    let half = grid.width_us as f64 / 2e6;
    let mut segments: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut last: Option<i64> = None;
    for (start, w) in &d.points {
        let x = *start as f64 / 1e6 + half;
        match (segments.last_mut(), last) {
            (Some(seg), Some(l)) if start.saturating_sub(l) <= grid.width_us => seg.push([x, *w]),
            _ => segments.push(vec![[x, *w]]),
        }
        last = Some(*start);
    }
    let (x0, x1) = (x_of(from), x_of(to));
    let long = x1 - x0 > 86_400.0;
    let colour = ui.visuals().text_color();
    Plot::new("perfy-history-power-plot")
        .height(140.0)
        .include_y(0.0)
        .allow_zoom(false)
        .allow_drag(false)
        .allow_boxed_zoom(false)
        .allow_scroll(false)
        .allow_axis_zoom_drag(false)
        .allow_double_click_reset(false)
        .show_y(false)
        .x_grid_spacer(time_spacer(p.zone.clone()))
        .x_axis_formatter(x_formatter(p.clone(), long))
        .y_grid_spacer(value_spacer())
        .y_axis_formatter(y_formatter(p.clone(), 0, "W"))
        .show(ui, |plot| {
            plot.set_plot_bounds_x(x0..=x1);
            for seg in segments {
                plot.line(Line::new(TITLE, PlotPoints::from(seg)).color(colour));
            }
        });
    if d.days.len() > 1 {
        for (i, (day, e)) in d.days.iter().enumerate() {
            widgets::named_value(
                ui,
                &format!("Measurements power: day {}", i + 1),
                &format!("{day}: {}", power::energy_and_cost(p, e, setting)),
                false,
            );
        }
    }
}
