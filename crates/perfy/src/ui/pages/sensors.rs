//! The parts of the former Sensors & coverage page (DEC-212) and the derivations shared with the hardware report:
//! About's cards of Perfy itself (`about_cards`: Perfy health, Perfy's own cost and the collector process, the agent
//! of this session with its Start button, the sources table with each source's status, reason, feeds and reads,
//! the configuration error flag and the storage efficiency), the inventory rows and groups Components shows
//! (`inventory_rows`, `inventory_groups`), and what Components' "What Perfy reads" draws of a source (`off_lines`,
//! `runtime_rows`, `disagreement_line`). `merged_sources`, `sources_summary`, `reason_line` and `collector_figures`
//! are shared with `perfy report --hardware`.

use crate::ui::agent_session::AgentSession;
use crate::ui::app::App;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::local::{AgentOffer, LocalFacts, NvmlState, PawnioCheck, RuntimeState};
use crate::ui::source_names;
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_win::exposure::Exposure;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, mpsc};

/// The status a source's word and dot show ([`status_word`], [`source_colour`]): the received one, except that each
/// of the agent's GPU sources shows its own state rather than the agent's merged status (`source_names::own_status`,
/// decided 2026-11-18; [`crate::ui::model::Model::source_status`] gives the same for Now).
pub fn shown_status<'a>(id: &str, s: &'a SourceStatus) -> std::borrow::Cow<'a, SourceStatus> {
    source_names::own_status(id, s).map_or(std::borrow::Cow::Borrowed(s), std::borrow::Cow::Owned)
}

/// The status word of a source, by its standing (DEC-166, [`crate::ui::tone::standing`]): "Ok", "Off" (switched
/// off by Perfy's safety check or in the configuration), "Degraded", "Retrying" (a passing state), "Failed" (a
/// fault) and "Unavailable" (not installed, not present or not in this session).
pub fn status_word(s: &SourceStatus) -> &'static str {
    use crate::ui::tone::Standing;
    match (s, crate::ui::tone::standing(s)) {
        (SourceStatus::Ok, _) => "Ok",
        (_, Standing::Off) => "Off",
        (SourceStatus::Degraded { .. }, _) => "Degraded",
        (_, Standing::Passing) => "Retrying",
        (_, Standing::Fault) => "Failed",
        (_, Standing::NotHere | Standing::Reads) => "Unavailable",
    }
}

/// The colour of a status dot (the status word is always written next to it), from the status and its reason
/// (BC-480, [`crate::ui::tone::action_tone`]): a source absent for an expected reason is weak, not red, another
/// tool holding the bus is a warning, as on Now, and a safety stop is to look at (its row says how to turn it back
/// on, DEC-166); weak while disconnected (DEC-119: the status is the last one received).
fn status_colour(ui: &egui::Ui, live: bool, s: &SourceStatus) -> egui::Color32 {
    if live {
        crate::ui::tone::action_tone(s).colour(ui)
    } else {
        crate::ui::tone::Tone::Weak.colour(ui)
    }
}

/// The key of the request to scroll to a source's row (set by Now's off notice).
fn row_scroll_id() -> egui::Id {
    egui::Id::unique("perfy-sensors-row-scroll")
}

/// Asks About to scroll to the row of `source` in its Sources table when it is next drawn.
pub fn request_row_scroll(ctx: &egui::Context, source: &str) {
    ctx.data_mut(|d| d.insert_temp(row_scroll_id(), source.to_owned()));
}

/// The key of the request to scroll to the Sources card (set by Now while no sample arrives).
fn sources_scroll_id() -> egui::Id {
    egui::Id::unique("perfy-sensors-sources-scroll")
}

/// Asks About to scroll to its Sources card when it is next drawn.
pub fn request_sources_scroll(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(sources_scroll_id(), true));
}

/// A label with an accessible name and its text as value.
fn named_label(ui: &mut egui::Ui, name: &str, text: RichText, value: &str) -> egui::Response {
    let r = ui.add(egui::Label::new(text).wrap());
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    r
}

/// The lines under the row of a source that Perfy's safety check switched off (DEC-166): what happened and that
/// the hardware is fine, the command that removes the mark with "Copy the command" and how to run it, then the
/// broker's detail verbatim in weak text. A source without a known mark has no command. A stop the broker could not
/// record (DEC-173) has no command either (the mark it deletes is not there): it says so, and what ends the stop.
///
/// The accessible names start with `prefix`: the source id in About's table (`pawnio command`), the component and the
/// source on Components (`BIOS and board: pawnio command`).
pub(crate) fn off_lines(ui: &mut egui::Ui, prefix: &str, id: &str, status: &SourceStatus) {
    use crate::ui::off;
    let unrecorded = crate::ui::tone::stop_not_recorded(status);
    let explanation = if unrecorded {
        off::not_recorded_explanation(id)
    } else {
        off::stop_explanation(id)
    };
    named_label(
        ui,
        &format!("{prefix} reason"),
        RichText::new(&explanation),
        &explanation,
    );
    if unrecorded {
        let end = off::not_recorded_end(id);
        named_label(ui, &format!("{prefix} end"), RichText::new(&end), &end);
    } else if let Some(command) = off::command(id) {
        named_label(
            ui,
            &format!("{prefix} command"),
            RichText::new(&command).monospace(),
            &command,
        );
        let copied_id = egui::Id::unique(("perfy-off-copied", prefix));
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(off::COPY_COMMAND)
                .on_hover_text("Copies the command to the clipboard")
                .clicked()
            {
                ui.ctx().copy_text(command.clone());
                ui.ctx().data_mut(|d| d.insert_temp(copied_id, true));
            }
            ui.label(off::RUN_AS_ADMIN);
        });
        if ui
            .ctx()
            .data(|d| d.get_temp::<bool>(copied_id))
            .unwrap_or(false)
        {
            ui.label(RichText::new(off::COPIED).weak());
        }
    }
    let detail = off::detail(status);
    if !detail.is_empty() {
        // Item 497 (W-02): the broker sends the changes only, "..." at the end when cut.
        let text = format!("{}: {detail}", crate::ui::off::WHAT_CHANGED);
        named_label(
            ui,
            &format!("{prefix} detail"),
            RichText::new(&text).weak(),
            &text,
        );
    }
}

/// The collector's own cost series that the "Collector process" card lists (`self.*`, formerly on Now's Other card,
/// UIR-11) and their labels. The working set is the health card's (`Diagnostics`), not repeated here from its
/// series (LUI-48, BC-322); the CPU time and the private bytes are the "Perfy's own cost" card's.
pub const COLLECTOR_COST: [(&str, &str); 2] =
    [("self.handles", "Handles"), ("self.threads", "Threads")];

/// The collector's overhead budget (DEC-81): a mean of at most this many milliseconds of CPU time per second.
pub const BUDGET_MS_PER_S: f64 = 15.0;

/// A rate above this many ms of CPU time per second (1000 logical processors) is not a measurement.
const IMPLAUSIBLE_MS_PER_S: f64 = 1e6;

/// The title of the card of Perfy's own cost.
pub const OWN_COST: &str = "Perfy's own cost";

/// The accessible name of a figure of the cost card: `Perfy cost: Collector: CPU now`.
pub fn cost_name(row: &str, column: &str) -> String {
    format!("Perfy cost: {row}: {column}")
}

/// The note under the cost card: the broker's and the agent's rows are not in it.
/// Item 623 (R-B-19): in the reader's words, without the store's "process rows".
pub const COST_NOTE: &str = "The cost of the hardware sensors service and of the agent is not shown: the service \
     stores CPU time and memory only for each second's busiest processes, so these two have no history to read.";

/// The collector's cost figures, from its stored `self.cpu.time` series and the window's 15-minute ring of it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CollectorCost {
    /// CPU time of the latest tick in ms per second of wall time.
    pub now: Option<f64>,
    /// Mean of the ring in ms/s.
    pub mean: Option<f64>,
    /// 95th percentile (nearest rank) of the ring in ms/s.
    pub p95: Option<f64>,
    /// Private bytes of the collector.
    pub memory: Option<f64>,
    /// Mean busy time of the relabel after a classifier upgrade over the ring in ms/s (`self.relabel.busy`, part
    /// of the CPU time; N3R-F09).
    pub relabel: Option<f64>,
}

/// The accessible name of the cost card's relabel line.
pub const RELABEL_NAME: &str = "Perfy cost: relabel";

/// The relabel line shows from this mean busy time (it rounds to 0.1 ms/s).
pub const RELABEL_SHOWN_MS_PER_S: f64 = 0.05;

/// The line of the cost card while the relabel after a classifier upgrade runs (N3R-F09), with its mean busy time
/// over `span` (`now::ring_span`: "15 min", or "since 08:05:12" in a window that holds less, LD-03).
pub fn relabel_text(p: &crate::ui::format::FormatProfile, ms: f64, span: &str) -> String {
    format!(
        "Of which up to {} for updating the stored seconds to the new workload rules after an upgrade (mean, \
         {span}): this runs in the background and stops once every stored second follows the current rules.",
        crate::ui::format::with_unit(&p.number(ms, 1), "ms/s")
    )
}

/// The relabel's whole-store progress as the collector publishes it (RELABEL-PROGRESS, DEC-170: `self.relabel.done`,
/// `self.relabel.pending`, `self.relabel.pause`, `self.relabel.time_left`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RelabelState {
    /// The collector publishes no progress (an older service, no relabel worker, or its thread ended): the card
    /// falls back to the busy time alone.
    Unknown,
    /// Nothing is left: no relabel line.
    Done,
    Left(RelabelProgress),
}

/// What is left of the relabel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RelabelProgress {
    /// The share of the stored data done, whole percent, at most 99 while something is left (`None`: not known).
    pub done_percent: Option<f64>,
    pub pause: perfy_model::relabel::RelabelPause,
    /// Running time left in seconds, pauses not counted (`None`: not known yet).
    pub time_left: Option<f64>,
}

/// The longest stored count or time the card reads (the catalogue's plausible range); beyond it is not a reading.
const RELABEL_MAX_S: f64 = 1e10;

/// The relabel's progress from the latest recent values of its series on `sys`; absurd values (NaN, infinities,
/// negatives, beyond 10^10 s, unknown pause codes) count as not known.
pub fn relabel_progress(model: &crate::ui::model::Model) -> RelabelState {
    use perfy_model::relabel::RelabelPause;
    let recent = |metric: &str| {
        model
            .series_of(metric)
            .find(|s| s.desc.key.entity.as_str() == "sys")
            .and_then(|s| model.recent_value(s.id))
    };
    let seconds = |v: f64| (v.is_finite() && (0.0..=RELABEL_MAX_S).contains(&v)).then_some(v);
    let Some(pending) = recent("self.relabel.pending").and_then(seconds) else {
        return RelabelState::Unknown;
    };
    if pending < 0.5 {
        return RelabelState::Done;
    }
    let done_percent = recent("self.relabel.done")
        .and_then(seconds)
        .map(|done| (done / (done + pending) * 100.0).floor().clamp(0.0, 99.0));
    RelabelState::Left(RelabelProgress {
        done_percent,
        pause: recent("self.relabel.pause")
            .and_then(RelabelPause::from_value)
            .unwrap_or(RelabelPause::None),
        time_left: recent("self.relabel.time_left")
            .and_then(seconds)
            .filter(|t| *t > 0.0),
    })
}

/// A rough running time left: "less than a minute", "about 40 min", "about 3 h 20 min" (to 5 min), "about 2 d 4 h"
/// (to the hour), every number and its unit joined by a no-break space (BC-225).
pub fn rough_time_left(seconds: f64) -> String {
    use crate::ui::format::with_unit;
    let s = seconds.max(0.0);
    if s < 60.0 {
        return "less than a minute".to_owned();
    }
    let minutes = (s / 60.0).ceil();
    if minutes < 60.0 {
        return format!("about {}", with_unit(&format!("{minutes:.0}"), "min"));
    }
    let five = (s / 300.0).round() * 5.0;
    if five < 24.0 * 60.0 {
        let (h, m) = ((five / 60.0).floor(), five % 60.0);
        return if m == 0.0 {
            format!("about {}", with_unit(&format!("{h:.0}"), "h"))
        } else {
            format!(
                "about {} {}",
                with_unit(&format!("{h:.0}"), "h"),
                with_unit(&format!("{m:02.0}"), "min")
            )
        };
    }
    let hours = (s / 3600.0).round();
    let (d, h) = ((hours / 24.0).floor(), hours % 24.0);
    if h == 0.0 {
        format!("about {}", with_unit(&format!("{d:.0}"), "d"))
    } else {
        format!(
            "about {} {}",
            with_unit(&format!("{d:.0}"), "d"),
            with_unit(&format!("{h:.0}"), "h")
        )
    }
}

/// The cost card's relabel line from its progress (DEC-170), with the mean busy time over `span` when it is at least
/// [`RELABEL_SHOWN_MS_PER_S`]. The time left is running time: pauses are not counted (N125-SR-05).
pub fn relabel_progress_text(
    p: &crate::ui::format::FormatProfile,
    r: &RelabelProgress,
    busy_ms: Option<f64>,
    span: &str,
) -> String {
    use perfy_model::relabel::RelabelPause;
    // Item 496 (W-12): "relabel" and "classifier" are internal words.
    let mut text = String::from("Updating the stored seconds to the new workload rules: ");
    text.push_str(&r.done_percent.map_or_else(
        || "in progress".to_owned(),
        |pct| {
            format!(
                "{} of the stored data done",
                crate::ui::format::with_unit(&p.number(pct, 0), "%")
            )
        },
    ));
    let pause = match r.pause {
        RelabelPause::None => None,
        RelabelPause::Game => Some("paused while a game runs"),
        RelabelPause::Vr => Some("paused while a VR app runs"),
        RelabelPause::Limited => {
            Some("paused while memory, commit or the store's disk is saturated")
        }
        RelabelPause::Battery => Some("paused while the PC runs on battery"),
        RelabelPause::DiskFull => Some("paused: the store's disk is full"),
        RelabelPause::Waiting => {
            Some("the rest is updated within 4\u{a0}h, once its block of data is closed")
        }
    };
    // Waiting for a seal, the pace says nothing about when the rest is done.
    if r.pause != RelabelPause::Waiting {
        text.push_str(", ");
        text.push_str(&r.time_left.map_or_else(
            || "time left not known yet".to_owned(),
            |t| {
                format!(
                    "{} left at the recent pace, not counting pauses",
                    rough_time_left(t)
                )
            },
        ));
    }
    if let Some(pause) = pause {
        text.push_str("; ");
        text.push_str(pause);
    }
    if let Some(ms) = busy_ms.filter(|ms| *ms >= RELABEL_SHOWN_MS_PER_S) {
        text.push_str(&format!(
            "; up to {} (mean, {span})",
            crate::ui::format::with_unit(&p.number(ms, 1), "ms/s")
        ));
    }
    text.push('.');
    text
}

/// ms of CPU time per second of wall time of a per-tick delta of `seconds` over a tick of `period_us`; `None` for
/// a value that is not a measurement (NaN, infinite, negative, no period, beyond [`IMPLAUSIBLE_MS_PER_S`]).
pub fn ms_per_s(seconds: f64, period_us: Option<i64>) -> Option<f64> {
    let period = period_us.filter(|p| *p > 0)? as f64;
    let rate = seconds * 1e9 / period;
    (seconds.is_finite() && seconds >= 0.0 && rate.is_finite() && rate <= IMPLAUSIBLE_MS_PER_S)
        .then_some(rate)
}

/// The mean and the 95th percentile (nearest rank) of `rates`; `None` without one.
pub fn mean_and_p95(mut rates: Vec<f64>) -> Option<(f64, f64)> {
    rates.retain(|r| r.is_finite());
    if rates.is_empty() {
        return None;
    }
    rates.sort_by(f64::total_cmp);
    let mean = rates.iter().sum::<f64>() / rates.len() as f64;
    let rank = ((rates.len() as f64 * 0.95).ceil() as usize).clamp(1, rates.len());
    rates.get(rank - 1).map(|p95| (mean, *p95))
}

/// The collector's cost figures; `None` when the catalogue has neither of its series.
pub fn collector_figures(model: &crate::ui::model::Model) -> Option<CollectorCost> {
    let cpu = model.series_of("self.cpu.time").next();
    let private = model.series_of("self.mem.private").next();
    if cpu.is_none() && private.is_none() {
        return None;
    }
    let mut figures = CollectorCost::default();
    if let Some(info) = cpu {
        let period = model.live.get(&info.id).and_then(|l| l.period_us);
        figures.now = model.last_value(info.id).and_then(|v| ms_per_s(v, period));
        let rates = model.live.get(&info.id).map_or_else(Vec::new, |l| {
            l.ring
                .iter()
                .filter_map(|(_, v)| ms_per_s(*v, period))
                .collect()
        });
        if let Some((mean, p95)) = mean_and_p95(rates) {
            figures.mean = Some(mean);
            figures.p95 = Some(p95);
        }
    }
    if let Some(info) = model.series_of("self.relabel.busy").next() {
        let period = model.live.get(&info.id).and_then(|l| l.period_us);
        let rates = model.live.get(&info.id).map_or_else(Vec::new, |l| {
            l.ring
                .iter()
                .filter_map(|(_, v)| ms_per_s(*v, period))
                .collect()
        });
        figures.relabel = mean_and_p95(rates).map(|(mean, _)| mean);
    }
    figures.memory = private
        .and_then(|info| model.last_value(info.id))
        .or_else(|| {
            model
                .diagnostics
                .as_ref()
                .map(|d| d.private_bytes)
                .filter(|b| *b > 0)
                .map(|b| b as f64)
        })
        .filter(|b| b.is_finite() && *b >= 0.0);
    Some(figures)
}

/// A rate in ms/s: one decimal, a dash for no value.
pub fn rate_text(p: &crate::ui::format::FormatProfile, ms: Option<f64>) -> String {
    ms.map_or_else(
        || "\u{2013}".to_owned(),
        |v| crate::ui::format::with_unit(&p.number(v, 1), "ms/s"),
    )
}

/// A share in percent: one decimal from 1 %, two below, a dash for no value.
pub fn share_text(p: &crate::ui::format::FormatProfile, percent: Option<f64>) -> String {
    percent.map_or_else(
        || "\u{2013}".to_owned(),
        |v| {
            let decimals = if v >= 1.0 { 1 } else { 2 };
            crate::ui::format::with_unit(&p.number(v, decimals), "%")
        },
    )
}

/// The share of one logical processor in percent of a rate in ms/s (1000 ms/s is the whole core).
pub fn core_share(ms: f64) -> f64 {
    ms / 10.0
}

/// The share of the whole CPU in percent: the share of one core over the `logical` processors.
pub fn cpu_share(ms: f64, logical: usize) -> f64 {
    core_share(ms) / logical.max(1) as f64
}

/// The "Perfy's own cost" card: the collector's CPU time now and over the last 15 minutes (the window's ring of
/// the stored `self.cpu.time` series), its shares of one core and of the whole CPU, its private bytes, and the
/// DEC-81 budget beside the mean. Nothing here is collected for it.
fn own_cost(ui: &mut egui::Ui, app: &App) {
    let Some(cost) = collector_figures(&app.model) else {
        return;
    };
    let p = &app.profile;
    let logical = crate::ui::pages::health::logical_processors(app);
    let columns = [
        ("CPU now", "999.9\u{a0}ms/s"),
        ("Mean, 15 min", "999.9\u{a0}ms/s"),
        ("p95, 15 min", "999.9\u{a0}ms/s"),
        // Item 458 (c): a share of one logical processor, not of a core.
        ("Of one logical processor", "99.9\u{a0}%"),
        ("Of the whole CPU", "99.9\u{a0}%"),
        // Item 623 (R-B-09): the private bytes, beside the working set of the Perfy health card.
        ("Private memory", "999.9\u{a0}MiB"),
    ];
    let widths: Vec<f32> = columns
        .iter()
        .map(|(head, widest)| widgets::live::texts_width(ui, [*head, *widest]))
        .collect();
    let memory = cost.memory.map_or_else(
        || "\u{2013}".to_owned(),
        |b| p.quantity(perfy_model::units::Unit::Byte, "self.mem.private", b),
    );
    let cells = [
        rate_text(p, cost.now),
        rate_text(p, cost.mean),
        rate_text(p, cost.p95),
        share_text(p, cost.now.map(core_share)),
        share_text(p, cost.now.map(|ms| cpu_share(ms, logical))),
        memory,
    ];
    // Over the budget only when the mean is: a spike does not turn the note.
    let over = cost.mean.is_some_and(|m| m > BUDGET_MS_PER_S);
    let budget = format!(
        "budget {}",
        crate::ui::format::with_unit(&p.number(BUDGET_MS_PER_S, 0), "ms/s")
    );
    let tone = if over {
        crate::ui::tone::Tone::Attention
    } else {
        crate::ui::tone::Tone::Weak
    };
    // LD-03: the shown heading names the span the window holds ("Mean, 10 min" in a window just opened); the
    // accessible names keep the column's name.
    let span = crate::ui::pages::now::ring_span_heading(&app.model);
    page_card(ui, OWN_COST, |ui| {
        // LV-05 (option B, BC-2851): the figures in one row of columns while it fits the card; below that
        // width one line per figure, the budget beside the mean, so that nothing runs past the page.
        let spacing = 14.0;
        let row = widgets::live::texts_width(ui, ["Collector"])
            + widths.iter().sum::<f32>()
            + widgets::live::texts_width(ui, [budget.as_str()])
            + spacing * (columns.len() + 1) as f32;
        if row <= ui.available_width() {
            egui::Grid::new("sensors-own-cost")
                .num_columns(columns.len() + 2)
                .spacing([spacing, 4.0])
                .show(ui, |ui| {
                    ui.label("");
                    for ((head, _), width) in columns.iter().zip(&widths) {
                        widgets::live::head(ui, &head.replace("15 min", &span), *width);
                    }
                    ui.end_row();
                    ui.label("Collector");
                    for (((head, _), width), text) in columns.iter().zip(&widths).zip(&cells) {
                        widgets::live::cell(ui, *width, |ui| {
                            widgets::named_value(ui, &cost_name("Collector", head), text, false)
                        });
                    }
                    widgets::named_value_coloured(
                        ui,
                        &cost_name("Collector", "budget"),
                        &budget,
                        tone.colour(ui),
                    );
                    ui.end_row();
                });
        } else {
            ui.label(RichText::new("Collector").strong());
            let value_width = widths.iter().copied().fold(0.0, f32::max);
            egui::Grid::new("sensors-own-cost-lines")
                .num_columns(3)
                .spacing([spacing, 4.0])
                .show(ui, |ui| {
                    for ((head, _), text) in columns.iter().zip(&cells) {
                        ui.label(head.replace("15 min", &span));
                        widgets::live::cell(ui, value_width, |ui| {
                            widgets::named_value(ui, &cost_name("Collector", head), text, false)
                        });
                        if head.starts_with("Mean") {
                            widgets::named_value_coloured(
                                ui,
                                &cost_name("Collector", "budget"),
                                &budget,
                                tone.colour(ui),
                            );
                        }
                        ui.end_row();
                    }
                });
        }
        // N3R-F09: what raises the cost after an upgrade that changes the classifier (DEC-153), and, from a service
        // that publishes it, how far the relabel is and why it pauses (DEC-170).
        let span = crate::ui::pages::now::ring_span(&app.model, p);
        match relabel_progress(&app.model) {
            RelabelState::Left(r) => {
                let text = relabel_progress_text(p, &r, cost.relabel, &span);
                widgets::named_value(ui, RELABEL_NAME, &text, false);
            }
            RelabelState::Done => {}
            RelabelState::Unknown => {
                if let Some(ms) = cost.relabel.filter(|ms| *ms >= RELABEL_SHOWN_MS_PER_S) {
                    widgets::named_value(ui, RELABEL_NAME, &relabel_text(p, ms, &span), false);
                }
            }
        }
        ui.label(RichText::new(COST_NOTE).weak());
    });
    ui.add_space(8.0);
}

/// The collector's own cost: the cost card, then the latest values of its other `self.*` series, when the
/// catalogue has them.
fn collector_cost(ui: &mut egui::Ui, app: &App) {
    own_cost(ui, app);
    let model = &app.model;
    let rows: Vec<_> = COLLECTOR_COST
        .iter()
        .flat_map(|(metric, label)| model.series_of(metric).map(move |s| (s, *label)))
        .collect();
    if rows.is_empty() {
        return;
    }
    page_card(ui, "Collector process", |ui| {
        egui::Grid::new("sensors-collector")
            .num_columns(2)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                // BC-3074: the values keep room for the age of one that is not current.
                let room = crate::ui::pages::now::table_age_room(
                    ui,
                    model,
                    &app.profile,
                    rows.iter().map(|(s, _)| *s),
                );
                for (info, label) in rows {
                    ui.label(label);
                    let value = model.last_value(info.id).map_or_else(
                        || "\u{2013}".to_owned(),
                        |v| app.profile.quantity(info.desc.unit, info.metric(), v),
                    );
                    // UIR-07, as on Now: a value that is not current has its age and is drawn weak.
                    let (value, weak) =
                        crate::ui::pages::now::aged(model, &app.profile, &[info.id], value);
                    // BC-600: a value that changes every second keeps its cell.
                    let width =
                        widgets::live::unit_width(ui, &app.profile, info.desc.unit, info.metric())
                            + room;
                    let name = format!("Collector: {label}");
                    widgets::live::cell(ui, width, |ui| {
                        if weak {
                            let colour = ui.visuals().weak_text_color();
                            widgets::named_value_coloured(ui, &name, &value, colour)
                        } else {
                            widgets::named_value(ui, &name, &value, false)
                        }
                    });
                    ui.end_row();
                }
            });
    });
    ui.add_space(8.0);
}

/// The trust line of an AMD runtime.
pub fn runtime_text(state: &RuntimeState) -> String {
    match state {
        RuntimeState::Audited(v) => format!("{v}, an audited build"),
        // Item 496 (W-12): no "signer and version window", "audited build" or bare "agent".
        RuntimeState::Unaudited(v) => format!(
            "{v}, a version Perfy accepts but has not checked file by file: Perfy uses it and notes it in its log"
        ),
        RuntimeState::Missing => "not installed (no AMD display driver)".to_owned(),
        RuntimeState::Refused(why) => format!(
            "refused ({}): Perfy does not use it, so its AMD graphics card readings stay off",
            perfy_model::sanitize::text(why, perfy_model::sanitize::MAX_DETAIL)
        ),
    }
}

/// The line of the NVIDIA runtime (HR-5): its version as read without loading it; whether the agent loads it is
/// the agent's own check.
pub fn nvml_text(state: &NvmlState) -> String {
    match state {
        NvmlState::Read(v) => {
            format!("{v}; the Perfy agent checks its publisher and version before it uses it")
        }
        NvmlState::Missing => "not installed (no NVIDIA display driver)".to_owned(),
        NvmlState::Refused(why) => format!(
            "not read ({}): the Perfy agent does not use it either",
            perfy_model::sanitize::text(why, perfy_model::sanitize::MAX_DETAIL)
        ),
    }
}

/// The text of a privileged window's PawnIO line (BC-2401): the device always opens for SYSTEM and administrators,
/// so it is not opened. "As a standard user" covers what a standard window cannot (UAC off, the built-in
/// Administrator, N3-SG5R-05).
pub const PAWNIO_NOT_CHECKED: &str = "not checked: PawnIO always lets administrators in, and this window runs as \
     administrator, so the check needs a window opened without administrator rights: open Perfy from the Start \
     menu, or sign in as a standard user";

/// The PawnIO exposure line.
pub fn pawnio_text(check: &PawnioCheck) -> String {
    let (exposure, unclassified) = match check {
        PawnioCheck::Privileged => return PAWNIO_NOT_CHECKED.to_owned(),
        PawnioCheck::Opened {
            exposure,
            unclassified,
        } => (*exposure, unclassified),
    };
    let text = match exposure {
        Exposure::NotExposed => {
            "closed to this account (only administrators can open it)".to_owned()
        }
        Exposure::Exposed => {
            "open to this non-administrator account: any program could use it; reinstall \
                              PawnIO without the option that exposes the device"
                .to_owned()
        }
        Exposure::Absent => "not installed (no PawnIO device)".to_owned(),
        Exposure::Unknown(code) => format!("check failed (Win32 error {code})"),
    };
    match unclassified {
        None => text,
        // As doctor (SG5-F08): the open was made, and the line says that the account was not classified.
        Some(e) => format!(
            "{text} (this window's rights could not be read: {})",
            perfy_model::sanitize::text(e, perfy_model::sanitize::MAX_DETAIL)
        ),
    }
}

/// The one sentence for a rejected `config.toml` (LUI-48, BC-322): a rejected reload keeps the previous
/// configuration, a start with a rejected file runs on the defaults (`perfy-collector` `host`); the status flag does
/// not say which, so the sentence names both.
pub const CONFIG_REJECTED: &str = "Perfy's service settings file, C:\\ProgramData\\Perfy\\config.toml, has an \
     error, so the service does not use it: it keeps the settings it had, or the defaults if it started with this \
     file. The service's log, in C:\\ProgramData\\Perfy\\logs, says what is wrong; an administrator can correct the \
     file in Notepad opened as administrator, then restart Windows";

/// The heading of the sources table's count column (LA-12).
pub const READS: &str = "Reads";

/// What the count column counts (LA-12): the collector's successful calls of the source, one per tick, whether or not
/// they brought a value; it was headed "Samples" and read as values delivered.
pub const READS_HOVER: &str = "Successful reads of the source since the service started, one per reading \
     interval; a read can bring no value (Now shows how old each value is)";

/// The text shown while the local checks run.
pub const CHECKING: &str = "Checking";

/// A local check running on a worker thread, kept in egui's memory between frames.
#[derive(Clone, Default)]
struct Check(Arc<Mutex<Option<mpsc::Receiver<LocalFacts>>>>);

fn check_id() -> egui::Id {
    egui::Id::unique("sensors-local-check")
}

/// Starts the local checks: on a worker thread when they take time (`Local::facts_job`), else here.
fn start_check(ctx: &egui::Context, app: &mut App) {
    let Some(job) = app.local.facts_job() else {
        app.local_facts = Some(app.local.facts());
        return;
    };
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("perfy-local-check".to_owned())
        .spawn(move || {
            let _ = tx.send(job());
            repaint.request_repaint();
        });
    match spawned {
        Ok(_) => {
            let check: Check =
                ctx.data_mut(|d| d.get_temp_mut_or_default::<Check>(check_id()).clone());
            *check
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rx);
        }
        // No thread: check here rather than not at all.
        Err(_) => app.local_facts = Some(app.local.facts()),
    }
}

/// Takes the result of a running check; returns whether one is still running.
fn poll_check(ctx: &egui::Context, app: &mut App) -> bool {
    let Some(check) = ctx.data(|d| d.get_temp::<Check>(check_id())) else {
        return false;
    };
    let mut slot = check
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(rx) = slot.as_ref() else {
        return false;
    };
    match rx.try_recv() {
        Ok(facts) => {
            app.local_facts = Some(facts);
            *slot = None;
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
        // The worker ended without an answer: the page offers "Check again".
        Err(mpsc::TryRecvError::Disconnected) => {
            *slot = None;
            false
        }
    }
}

/// The local checks (the agent offer, the vendor runtimes, the PawnIO device): started on a worker thread when the
/// window has none, polled while they run; returns whether they run now. About (the agent's Start button) and
/// Components (the runtimes) call it each frame they are shown.
pub(crate) fn local_checks(ctx: &egui::Context, app: &mut App) -> bool {
    let mut checking = poll_check(ctx, app);
    if app.local_facts.is_none() && !checking {
        start_check(ctx, app);
        checking = poll_check(ctx, app);
    }
    if checking {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    checking
}

/// Runs the local checks again ("Check again").
pub(crate) fn check_again(ctx: &egui::Context, app: &mut App) {
    start_check(ctx, app);
}

/// The cards of Perfy itself that About shows under its versions (DEC-212), in order: Perfy health, Perfy's own cost
/// and the collector process, the agent, the sources and the storage efficiency.
pub(crate) fn about_cards(ui: &mut egui::Ui, app: &mut App) {
    crate::ui::pages::health::show(ui, app);
    collector_cost(ui, app);
    let ctx = ui.ctx().clone();
    local_checks(&ctx, app);
    agent(ui, app);
    ui.add_space(8.0);
    sources(ui, app);
}

/// LB-11 (LA-22): a card of this page as wide as the page, so that the right edges of the cards line up (each ended
/// at its own content), its frame named `Card: <title>` for AccessKit (`widgets::card_name`) as Now's card rows.
pub fn page_card<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let shown = ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
        widgets::card(ui, title, add)
    });
    let name = widgets::card_name(title);
    shown
        .response
        .interact(egui::Sense::hover())
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name));
    shown.inner
}

/// The title of the card of lasting disagreements between two sources of one quantity.
pub const SOURCES_DIFFER: &str = "Sources that differ";

/// The accessible name of a disagreement row: `Source comparison: CPU package 0: Tctl`.
pub fn disagreement_name(name: &str) -> String {
    format!("Source comparison: {name}")
}

/// One quantity whose two sources have differed by more than its tolerance for the whole last 60 seconds (DEC-127),
/// with both values (60-second means) and both sources, under the component it belongs to on Components. Never a
/// warning on Now.
pub(crate) fn disagreement_line(
    ui: &mut egui::Ui,
    app: &App,
    d: &crate::ui::sources::Disagreement<'_>,
) {
    let side = |(info, mean): (&crate::ui::model::SeriesInfo, f64)| {
        format!(
            "{} {}",
            source_names::display_name(info.desc.key.source.as_str()),
            app.profile.quantity(info.desc.unit, info.metric(), mean)
        )
    };
    let text = format!(
        "{}, {} (means of the last 60\u{a0}s; they differ by more than {})",
        side(d.first),
        side(d.second),
        crate::ui::sources::tolerance_text(&app.profile, d.first.0, d.tolerance)
    );
    ui.horizontal_wrapped(|ui| {
        ui.label(d.name());
        widgets::named_value(ui, &disagreement_name(&d.name()), &text, false);
    });
}

/// The "Start Perfy agent" button: disabled while a start is pending (`App::can_start_agent`, UIR-17, UIF-26), so
/// that a second click cannot start a second supervisor; the start itself and its end are `App::start_agent`'s.
fn start_button(ui: &mut egui::Ui, app: &mut App) {
    if ui
        .add_enabled(app.can_start_agent(), egui::Button::new(START_AGENT))
        .on_hover_text(format!(
            "Starts {} {} as you, not elevated",
            crate::ui::local::AGENT_EXE,
            crate::ui::local::AGENT_START_ARGS.join(" ")
        ))
        .on_disabled_hover_text("Starting: waiting for the service to list the agent")
        .clicked()
    {
        app.start_agent();
    }
}

/// The text of the agent start buttons.
pub const START_AGENT: &str = "Start Perfy agent";

/// The agent of this session, and the offer to start it.
fn agent(ui: &mut egui::Ui, app: &mut App) {
    let no_agent = app.model.status.as_ref().map(|s| s.no_agent_in_session);
    let offer = app.local_facts.as_ref().map(|f| f.agent.clone());
    let session = app.model.agent_session;
    page_card(ui, "Agent", |ui| {
        match no_agent {
            None => {
                widgets::named_value(ui, "Agent", "Waiting for the service's status", false);
            }
            Some(false) => {
                widgets::named_value(ui, "Agent", session.agent_serves(), false);
            }
            Some(true) => {
                // DEC-134 (Y-05): neutral here; the warning is the banner of Now, where the Start button is.
                widgets::named_value(ui, "Agent", session.no_agent_banner(), false);
                // Why the agent cannot be started from this window: `AgentOffer::refusal`, the one wording. A missing
                // perfy-agent.exe comes first, as no session can start it until Perfy is repaired; then, item 565,
                // a session other than the console's, whose agent would not be counted.
                match (session.start_refusal(), offer) {
                    // Item 623: a console host's agent is the build's, started by hand; the installed one is not
                    // what it needs.
                    (Some(why), _) if session == AgentSession::ConsoleHost => {
                        widgets::named_value(ui, "Agent start", why, false);
                    }
                    (_, Some(missing @ AgentOffer::NotInstalled)) => {
                        if let Some(why) = missing.refusal() {
                            widgets::named_value(ui, "Agent start", &why, false);
                        }
                    }
                    (Some(why), _) => {
                        widgets::named_value(ui, "Agent start", why, false);
                    }
                    (None, Some(AgentOffer::Available)) => start_button(ui, app),
                    (None, Some(other)) => {
                        if let Some(why) = other.refusal() {
                            widgets::named_value(ui, "Agent start", &why, false);
                        }
                    }
                    (None, None) => {}
                }
            }
        }
        if let Some(note) = &app.agent_note {
            widgets::named_value(ui, "Agent start result", note, false);
        }
    });
}

/// The heading of the vendor runtimes and drivers under a component of Components.
pub const RUNTIMES_TITLE: &str = "Vendor runtimes and drivers";

/// What the vendor runtimes' lines are: the hover text of their heading.
pub const RUNTIMES_HOVER: &str = "Checked by this window as you, without loading anything; the agent also checks the AMD \
     runtimes' signer before it loads them";

/// Which of the local checks a component shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtimes {
    /// The GPU: AMD's runtimes and NVIDIA's nvml.dll.
    Gpu,
    /// The board sensors: the PawnIO device.
    PawnIo,
}

/// The rows of the local checks `which` (UIR-41): a label column of fixed width and a value that wraps (BC-406),
/// a refusal in the error colour, an exposed PawnIO device too, a check that failed in the warning colour.
pub(crate) fn runtime_rows(ui: &mut egui::Ui, facts: &LocalFacts, which: Runtimes) {
    let width = ui.available_width();
    let key_width = (width * 0.3).min(220.0);
    let gap = ui.spacing().item_spacing.x;
    let row = |ui: &mut egui::Ui, key: &str, name: &str, text: &str, colour: egui::Color32| {
        ui.horizontal_top(|ui| {
            cell(ui, key_width - gap, |ui| ui.label(key));
            cell(ui, (width - key_width - gap).max(0.0), |ui| {
                let r = ui.label(RichText::new(text).color(colour));
                r.widget_info(|| {
                    let mut w = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
                    w.current_text_value = Some(text.to_owned());
                    w
                });
            });
        });
    };
    match which {
        Runtimes::Gpu => {
            if facts.runtimes.is_empty() {
                let colour = ui.visuals().text_color();
                row(
                    ui,
                    "AMD runtimes",
                    "AMD runtimes",
                    "not checked (System32 not found)",
                    colour,
                );
            }
            for (name, state) in &facts.runtimes {
                // BC-480 (Y-09): an accepted runtime that is not an audited build is the normal state after a
                // driver update (the agent loads it and logs the difference): nothing to act on.
                let colour = match state {
                    RuntimeState::Audited(_)
                    | RuntimeState::Missing
                    | RuntimeState::Unaudited(_) => ui.visuals().text_color(),
                    RuntimeState::Refused(_) => widgets::error_colour(ui),
                };
                let key = format!("AMD runtime {name}");
                row(
                    ui,
                    &key,
                    &format!("{name} trust"),
                    &runtime_text(state),
                    colour,
                );
            }
            // HR-5: nvml.dll's version; a refusal is in the error colour, as an AMD runtime's.
            let colour = match &facts.nvml {
                NvmlState::Refused(_) => widgets::error_colour(ui),
                NvmlState::Missing | NvmlState::Read(_) => ui.visuals().text_color(),
            };
            row(
                ui,
                "NVIDIA runtime nvml.dll",
                "nvml.dll version",
                &nvml_text(&facts.nvml),
                colour,
            );
        }
        Runtimes::PawnIo => {
            // A privileged window's line (BC-2401) is no finding: it keeps the text colour.
            let colour = match &facts.pawnio {
                PawnioCheck::Opened {
                    exposure: Exposure::Exposed,
                    ..
                } => widgets::error_colour(ui),
                PawnioCheck::Opened {
                    exposure: Exposure::Unknown(_),
                    ..
                } => widgets::warn_colour(ui),
                _ => ui.visuals().text_color(),
            };
            row(
                ui,
                "PawnIO device",
                "PawnIO device",
                &pawnio_text(&facts.pawnio),
                colour,
            );
        }
    }
}

/// The sentence of the source `id` when it is not Ok: the reason's sentence for that source
/// (`source_names::source_reason_sentence`) and the collector's detail; `None` when Ok. For the agent's GPU sources,
/// whose detail is the agent's merged one, each part in words, the source's own first and the others headed by
/// their source's name (`source_names::gpu_reason_line`, item 309), also under a source whose own state is Ok
/// ([`shown_status`]); the GPU named by `gpu_words` from its position in ADLX's list
/// ([`crate::ui::model::Model::adlx_gpu_words`]). `s` is the status as received.
///
/// `session` words `NoAgentInSession` for a window that is not in the session whose agent the collector counts
/// (item 565).
pub fn reason_line(
    id: &str,
    s: &SourceStatus,
    gpu_words: &dyn Fn(u32) -> Option<String>,
    session: AgentSession,
) -> Option<String> {
    let reason = s.reason()?;
    let detail = match s {
        SourceStatus::Degraded { detail, .. } | SourceStatus::Unavailable { detail, .. } => {
            perfy_model::sanitize::text(detail, perfy_model::sanitize::MAX_DETAIL)
        }
        _ => String::new(),
    };
    if let Some(line) = source_names::gpu_reason_line(session, id, &detail, gpu_words) {
        return Some(line);
    }
    // Item 619: a broker source on a console host without --broker-pipe, or whose service could not query the
    // service manager; the service gives their reasons to other states too.
    if let Some(link) = source_names::broker_link(id, s) {
        return Some(link.sentence_with(&detail));
    }
    // LA-13: the runtime's detail for a hung source names an internal function; the wait is said in words.
    if reason == ReasonCode::Hung
        && let Some(wait) = hung_wait(&detail)
    {
        return Some(format!(
            "It did not answer within {wait}; Perfy retries it."
        ));
    }
    let sentence = source_names::source_reason_sentence_in(session, id, reason);
    // Item 623 (R-B-23): the console host's detail without a frame target says what the sentence says.
    if id == "presentmon" && reason == ReasonCode::DisabledByConfig {
        return Some(sentence);
    }
    Some(source_names::with_detail(&sentence, &detail))
}

/// The reason line of a source the service lists as Ok but that has no series in the catalogue (LA-01, BC-461):
/// it delivers nothing although its status says it works.
pub const OK_WITHOUT_SERIES: &str = "Listed as working, but Perfy has stored no reading from it.";

/// The wait of the collector's detail for a hung source ("sample() did not return within 2000 ms", perfy-collect
/// `runtime`), as "2 s" (or "1500 ms"); `None` for another detail.
fn hung_wait(detail: &str) -> Option<String> {
    let ms: u64 = detail
        .strip_prefix("sample() did not return within ")?
        .strip_suffix(" ms")?
        .parse()
        .ok()?;
    Some(if ms.is_multiple_of(1000) {
        crate::ui::format::with_unit(&(ms / 1000).to_string(), "s")
    } else {
        crate::ui::format::with_unit(&ms.to_string(), "ms")
    })
}

/// How bad a status is, for [`merged_sources`]: Ok, Disabled, Degraded, Unavailable.
fn severity(s: &SourceStatus) -> u8 {
    match s {
        SourceStatus::Ok => 0,
        SourceStatus::Disabled { .. } => 1,
        SourceStatus::Degraded { .. } => 2,
        SourceStatus::Unavailable { .. } => 3,
    }
}

/// The collector's source entries with one entry per source name, in the order received (BC-405): two providers
/// that write under one source name (the disk and the GPU counters both write `pdh`) each report a status, and
/// the table listed the source twice with the same name and description. The merged entry takes the worse
/// status.
pub fn merged_sources(entries: &[perfy_wire::ui::SourceEntry]) -> Vec<perfy_wire::ui::SourceEntry> {
    let mut out: Vec<perfy_wire::ui::SourceEntry> = Vec::new();
    for e in entries {
        match out.iter_mut().find(|o| o.source == e.source) {
            Some(o) if severity(&e.status) > severity(&o.status) => o.status = e.status.clone(),
            Some(_) => {}
            None => out.push(e.clone()),
        }
    }
    out
}

/// A notice about a part of the collector host that keeps failing (R28b-F02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartNotice {
    /// The part's source id (`host-store`).
    pub id: String,
    /// "Collector store: A part of the collector keeps failing; ... Measurements: the collector stores nothing ...".
    pub text: String,
}

/// The notices of the host parts (`source_names::HOST_PARTS`) whose status is Unavailable with
/// [`ReasonCode::PartRestarting`], in the order of the status; each part once, with its worst status.
pub fn part_notices(entries: &[perfy_wire::ui::SourceEntry]) -> Vec<PartNotice> {
    merged_sources(entries)
        .iter()
        .filter(|e| {
            source_names::HOST_PARTS
                .iter()
                .any(|p| p.id == e.source.as_str())
                && e.status.reason() == Some(ReasonCode::PartRestarting)
        })
        .map(|e| {
            let known = source_names::lookup(e.source.as_str());
            // The reason is `PartRestarting`: no agent is involved.
            let reason = reason_line(
                e.source.as_str(),
                &e.status,
                &|_| None,
                AgentSession::Console,
            )
            .unwrap_or_default();
            PartNotice {
                id: e.source.as_str().to_owned(),
                text: format!("{}: {reason} Lost meanwhile: {}.", known.name, known.feeds),
            }
        })
        .collect()
}

/// The collector's source entries as the window shows them: one entry per source name ([`merged_sources`]), and
/// each of the agent's GPU sources with its own state ([`shown_status`]). About's summary and Know your PC's
/// conditions and slots read these (item 338), so that they say what Now, About and Components show.
pub fn shown_sources(entries: &[perfy_wire::ui::SourceEntry]) -> Vec<perfy_wire::ui::SourceEntry> {
    merged_sources(entries)
        .into_iter()
        .map(|mut e| {
            e.status = shown_status(e.source.as_str(), &e.status).into_owned();
            e
        })
        .collect()
}

/// "13 of 15 sources Ok; 2 have no device on this computer; 1 is off; 3 need the agent", each source name counted
/// once. A source whose device this computer does not have ([`crate::ui::support::no_device`], DEC-167) is counted
/// apart, not in the "of 15"; a source that is switched off ([`crate::ui::tone::Standing::Off`], DEC-166) is named
/// by its own clause and stays in the total (item 622). Degraded and the other passing and fault states have no
/// clause: they stay in the total as not Ok, so the clauses explain every source only when none of those is listed.
/// Item 623 (R-B-22): a GPU library that no agent runs, of a vendor whose GPU the inventory does not list
/// ([`crate::ui::support::unused_gpu_library`]), has no device: it is counted there, not among the sources that need
/// the agent, which would find nothing for it to read. An Ok library keeps its Ok (item 338).
pub fn sources_summary(
    status: &perfy_wire::ui::StatusReply,
    inventory: Option<&perfy_wire::ui::InventorySnapshot>,
) -> String {
    let sources = shown_sources(&status.sources);
    let unused = |e: &perfy_wire::ui::SourceEntry| {
        !e.status.is_ok()
            && crate::ui::support::unused_gpu_library(e.source.as_str(), &e.status, inventory)
                .is_some()
    };
    let absent = sources
        .iter()
        .filter(|e| unused(e) || crate::ui::support::no_device(e.source.as_str(), &e.status))
        .count();
    let total = sources.len().saturating_sub(absent);
    let ok = sources
        .iter()
        .filter(|e| e.status.is_ok() && !unused(e))
        .count();
    let off = sources
        .iter()
        .filter(|e| crate::ui::tone::standing(&e.status) == crate::ui::tone::Standing::Off)
        .count();
    let agent = sources
        .iter()
        .filter(|e| e.status.reason() == Some(ReasonCode::NoAgentInSession) && !unused(e))
        .count();
    let mut text = format!("{ok} of {total} sources Ok");
    if absent > 0 {
        let verb = if absent == 1 { "has" } else { "have" };
        text.push_str(&format!("; {absent} {verb} no device on this computer"));
    }
    if off > 0 {
        let verb = if off == 1 { "is" } else { "are" };
        text.push_str(&format!("; {off} {verb} off"));
    }
    if agent > 0 {
        let verb = if agent == 1 { "needs" } else { "need" };
        text.push_str(&format!("; {agent} {verb} the agent"));
    }
    text
}

/// The status word of a GPU library that this computer has no GPU of (item 623, R-B-22): the word of a source
/// without its device ([`status_word`] of `NotPresent`).
pub const UNUSED_LIBRARY: &str = "Unavailable";

/// The reason line of a GPU library that this computer has no GPU of: "No NVIDIA GPU on this computer: this library
/// has nothing to read." (`why`: [`crate::ui::support::unused_gpu_library`]'s words).
pub fn unused_library_line(why: &str) -> String {
    let mut chars = why.chars();
    let first: String = chars
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    format!(
        "{first}{} on this computer: this library has nothing to read.",
        chars.as_str()
    )
}

/// The sources that have a series in the catalogue.
pub fn fed_sources(model: &crate::ui::model::Model) -> std::collections::BTreeSet<String> {
    model
        .series
        .values()
        .map(|info| info.desc.key.source.as_str().to_owned())
        .collect()
}

/// Whether source `id` is listed as Ok without any series in the catalogue (`fed`: the sources with one), so that it
/// delivers nothing (LA-01, BC-461). A GPU vendor's library without series is normal while another vendor's delivers
/// (an AMD GPU and no NVIDIA one): the agent lists both as Ok. An event source ([`source_names::EVENT_SOURCES`])
/// stores events and no series by design, so it is never silent for lack of one (item 621, BC-3780).
pub fn silent(id: &str, status: &SourceStatus, fed: &std::collections::BTreeSet<String>) -> bool {
    let vendor_gpu = ["adlx", "adl", "nvml"];
    status.is_ok()
        && !fed.contains(id)
        && !source_names::EVENT_SOURCES.iter().any(|s| s.id == id)
        && !(vendor_gpu.contains(&id)
            && vendor_gpu
                .iter()
                .any(|other| *other != id && fed.contains(*other)))
}

/// The colour of a source's status dot: the attention tone for an Ok source that delivers nothing, else
/// [`status_colour`].
pub fn source_colour(
    ui: &egui::Ui,
    live: bool,
    id: &str,
    status: &SourceStatus,
    fed: &std::collections::BTreeSet<String>,
) -> egui::Color32 {
    if live && silent(id, status, fed) {
        crate::ui::tone::Tone::Attention.colour(ui)
    } else {
        status_colour(ui, live, status)
    }
}

/// Column shares of the sources table: source, status, feeds, samples.
const COLUMNS: [f32; 4] = [0.30, 0.13, 0.42, 0.15];

/// Below this card width (points) the sources table puts each source's feeds on a line under its row.
const NARROW_SOURCES: f32 = 560.0;

/// Column shares of the narrow sources table: source, status, samples.
const NARROW_COLUMNS: [f32; 3] = [0.48, 0.30, 0.22];

/// One cell of `width` points whose text wraps.
fn cell<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            add(ui)
        },
    )
    .inner
}

/// The Sources card's line before the service has sent the status of its sources: no status yet, or one sent before
/// it published them (`source_names::status_pending`, item 647). The window asks again at its next status refresh.
pub const WAITING_FOR_STATUS: &str = "Waiting for the service's status";

fn sources(ui: &mut egui::Ui, app: &mut App) {
    // Item 647 review (BC-3900): a status sent before the service published its sources' statuses lists no source,
    // which says nothing about them; it read "0 of 0 sources Ok" above an empty table.
    let Some(status) = (*app.model.status).clone().filter(|s| {
        !crate::ui::source_names::status_pending(s.state, s.sources.len(), app.model.agent_session)
    }) else {
        ui.label(WAITING_FOR_STATUS);
        return;
    };
    // BC-480 (Y-09): a rejected file is something to fix.
    if status.config_error {
        widgets::with_dot(ui, Some(widgets::warn_colour(ui)), |ui| {
            widgets::named_value(ui, "Configuration", CONFIG_REJECTED, false);
        });
    }
    // R28b-F02: a part of the collector host that keeps failing runs without it; what is lost is said first.
    for notice in part_notices(&status.sources) {
        // The text wraps beside the dot, not under it.
        ui.horizontal_top(|ui| {
            widgets::dot(ui, crate::ui::tone::Tone::Attention.colour(ui));
            ui.vertical(|ui| {
                widgets::named_value(ui, &format!("{} notice", notice.id), &notice.text, false);
            });
        });
    }
    // Metrics fed by each source, from the catalogue (the hover text of its "Feeds" cell).
    let mut metrics: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for info in app.model.series.values() {
        let list = metrics
            .entry(info.desc.key.source.as_str().to_owned())
            .or_default();
        let metric = info.metric().to_owned();
        if !list.contains(&metric) {
            list.push(metric);
        }
    }
    // BC-405: the samples of every provider that writes under the source name.
    let mut samples: BTreeMap<String, u64> = BTreeMap::new();
    for p in app
        .model
        .diagnostics
        .iter()
        .flat_map(|d| d.providers.iter())
    {
        let n = samples.entry(p.source.as_str().to_owned()).or_default();
        *n = n.saturating_add(p.samples);
    }
    let offer_start = status.no_agent_in_session
        && app.model.agent_session.counts_agent_started_here()
        && app
            .local_facts
            .as_ref()
            .is_some_and(|f| f.agent == AgentOffer::Available);
    let inventory = app
        .model
        .inventory
        .as_ref()
        .and_then(Option::as_ref)
        .cloned();
    let inventory = inventory.as_ref();
    let card_top = ui.cursor().top();
    page_card(ui, "Sources", |ui| {
        widgets::named_value(
            ui,
            "Sources summary",
            &sources_summary(&status, inventory),
            false,
        );
        // DEC-166: a source back from a safety stop says so once.
        crate::ui::off::back_lines(ui, &app.model);
        ui.add_space(4.0);
        // BC-406: the columns fit the card at every window width: below `NARROW_SOURCES` the feeds take a line of
        // their own under the row. Before, the table kept 560 points in a horizontal scroll area whose bar is
        // hidden, and its rows ran past the right edge.
        let width = ui.available_width();
        let gap = ui.spacing().item_spacing.x;
        let narrow = width < NARROW_SOURCES;
        let shares: &[f32] = if narrow { &NARROW_COLUMNS } else { &COLUMNS };
        let w: Vec<f32> = shares.iter().map(|c| c * width - gap).collect();
        let col = |i: usize| w.get(i).copied().unwrap_or(0.0);
        let headers: &[&str] = if narrow {
            &["Source", "Status", READS]
        } else {
            &["Source", "Status", "Feeds", READS]
        };
        ui.horizontal_top(|ui| {
            for (h, w) in headers.iter().zip(&w) {
                cell(ui, *w, |ui| {
                    let r = ui.label(RichText::new(*h).strong());
                    if *h == READS {
                        r.on_hover_text(READS_HOVER);
                    }
                });
            }
        });
        ui.separator();
        let profile = app.profile.clone();
        let feeds_value = |ui: &mut egui::Ui, id: &str, known: &source_names::SourceName| {
            let list = metrics
                .get(id)
                .map_or_else(|| "no readings stored yet".to_owned(), |m| m.join(", "));
            let feeds = if known.feeds.is_empty() {
                list.clone()
            } else {
                known.feeds.to_owned()
            };
            widgets::named_value(ui, &format!("{id} feeds"), &feeds, false).on_hover_text(list);
        };
        let samples_value = |ui: &mut egui::Ui, id: &str| {
            let n = samples
                .get(id)
                .map_or_else(|| "\u{2013}".to_owned(), |n| profile.number(*n as f64, 0));
            // LA-12: the count of successful reads (one per tick), not of values delivered.
            let r = widgets::named_value(ui, &format!("{id} reads"), &n, false);
            ui.ctx()
                .accesskit_node_builder(r.id, |node| node.set_description(READS_HOVER.to_owned()));
            r.on_hover_text(READS_HOVER);
        };
        let mut start_offered = false;
        let live = app.model.live_values_shown();
        let fed = fed_sources(&app.model);
        let silent = |id: &str, status: &SourceStatus| silent(id, status, &fed);
        // DEC-166: Now's off notice asks for the row of its source.
        let scroll_to = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<String>(row_scroll_id()));
        for entry in &merged_sources(&status.sources) {
            let id = entry.source.as_str();
            let shown = shown_status(id, &entry.status);
            // Item 623 (R-B-22): a GPU library that is not Ok (no agent to run it) and has no GPU of its vendor has no
            // device: it is worded as a source without its device. An Ok one keeps its state and the merged parts
            // of the agent's GPU status (item 338).
            let unused = (!shown.is_ok())
                .then(|| crate::ui::support::unused_gpu_library(id, &shown, inventory))
                .flatten();
            let known = source_names::lookup(id);
            let row_top = ui.cursor().top();
            ui.horizontal_top(|ui| {
                cell(ui, col(0), |ui| {
                    let name = source_names::display_name(id);
                    let ident = format!("\u{b7} {id}");
                    // BC-305, BC-561: the name and the identifier share a line while both fit it; else the
                    // identifier is on a line of its own. Wrapped on one line, a wrapped name's second line was
                    // covered by the identifier (seen when the page gained a scroll bar).
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let width = |text: &str| {
                        ui.painter()
                            .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
                            .size()
                            .x
                    };
                    let fits = width(&name) + width(&ident) + 2.0 * ui.spacing().item_spacing.x
                        <= ui.available_width();
                    let layout = if fits {
                        egui::Layout::left_to_right(egui::Align::Min)
                    } else {
                        egui::Layout::top_down(egui::Align::Min)
                    };
                    ui.with_layout(layout, |ui| {
                        widgets::named_value(ui, &format!("{id} source"), &name, false);
                        ui.add(egui::Label::new(RichText::new(ident).weak()).extend());
                    });
                });
                cell(ui, col(1), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        // An Ok source without any series delivers nothing: something to look at.
                        let (colour, word) = match unused {
                            Some(_) => (crate::ui::tone::Tone::Weak.colour(ui), UNUSED_LIBRARY),
                            None => (
                                source_colour(ui, live, id, &shown, &fed),
                                status_word(&shown),
                            ),
                        };
                        widgets::dot(ui, colour);
                        widgets::named_value(ui, &format!("{id} status"), word, false);
                    });
                });
                if narrow {
                    cell(ui, col(2), |ui| samples_value(ui, id));
                } else {
                    cell(ui, col(2), |ui| feeds_value(ui, id, &known));
                    cell(ui, col(3), |ui| samples_value(ui, id));
                }
            });
            if narrow {
                ui.horizontal_top(|ui| {
                    ui.add_space(16.0);
                    cell(ui, width - 16.0 - gap, |ui| feeds_value(ui, id, &known));
                });
            }
            let reason = match unused {
                Some(why) => Some(unused_library_line(why)),
                None => reason_line(
                    id,
                    &entry.status,
                    &|n| app.model.adlx_gpu_words(n),
                    app.model.agent_session,
                )
                .or_else(|| silent(id, &shown).then(|| OK_WITHOUT_SERIES.to_owned())),
            };
            if crate::ui::tone::safety_stop(&shown) {
                ui.horizontal_top(|ui| {
                    ui.add_space(16.0);
                    ui.vertical(|ui| off_lines(ui, id, id, &shown));
                });
            } else if let Some(reason) = reason {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(16.0);
                    let r = ui.label(RichText::new(&reason).weak());
                    let name = format!("{id} reason");
                    r.widget_info(|| {
                        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
                        info.current_text_value = Some(reason.clone());
                        info
                    });
                    // One inline offer, on the first source that needs the agent.
                    if offer_start
                        && !start_offered
                        && unused.is_none()
                        && entry.status.reason() == Some(ReasonCode::NoAgentInSession)
                    {
                        start_offered = true;
                        start_button(ui, app);
                    }
                });
            }
            ui.add_space(2.0);
            if scroll_to.as_deref() == Some(id) {
                let rect = egui::Rect::from_x_y_ranges(
                    ui.max_rect().x_range(),
                    row_top..=ui.cursor().top(),
                );
                ui.scroll_to_rect(rect, Some(egui::Align::TOP));
            }
        }
    });
    if ui
        .ctx()
        .data_mut(|d| d.remove_temp::<bool>(sources_scroll_id()))
        .unwrap_or(false)
    {
        let rect =
            egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), card_top..=ui.cursor().top());
        ui.scroll_to_rect(rect, Some(egui::Align::TOP));
    }
    let model = &app.model;
    let profile = &app.profile;
    ui.add_space(8.0);
    if let Some(d) = &model.diagnostics {
        page_card(ui, "Storage", |ui| {
            egui::Grid::new("sensors-storage")
                .num_columns(2)
                .spacing([14.0, 4.0])
                .show(ui, |ui| {
                    // BC-404: the collector counts the samples of sealed blocks only; the open blocks' are
                    // not in the figures, which stay at zero for up to 4 hours after a start.
                    let sample = widgets::live::texts_width(
                        ui,
                        [
                            profile.number(99_999_999_999.0, 0),
                            profile.number(99.99, 2),
                            NONE_SEALED.to_owned(),
                        ],
                    );
                    let described = |ui: &mut egui::Ui, label: &str, name: &str, value: &str| {
                        ui.label(label).on_hover_text(SEALED_HOVER);
                        let r = widgets::live::cell(ui, sample, |ui| {
                            widgets::named_value(ui, name, value, false)
                        });
                        ui.ctx().accesskit_node_builder(r.id, |n| {
                            n.set_description(SEALED_HOVER.to_owned())
                        });
                        r.on_hover_text(SEALED_HOVER);
                        ui.end_row();
                    };
                    let stored = if d.stored_samples > 0 {
                        profile.number(d.stored_samples as f64, 0)
                    } else {
                        NONE_SEALED.to_owned()
                    };
                    described(ui, "Samples in sealed blocks", "Stored samples", &stored);
                    let per = if d.stored_samples == 0 {
                        NONE_SEALED.to_owned()
                    } else if d.stored_sample_bytes > 0 {
                        profile.number(d.stored_sample_bytes as f64 / d.stored_samples as f64, 2)
                    } else {
                        "\u{2013}".to_owned()
                    };
                    described(ui, "Bytes per sealed sample", "Bytes per sample", &per);
                    // One size on every page: the database with its write-ahead log, as the health card and
                    // Settings write it (LUI-48, BC-322). The uptime is the health card's.
                    ui.label("Database");
                    let db = if d.db_bytes > 0 {
                        profile.storage_size(d.db_bytes.saturating_add(d.wal_bytes))
                    } else {
                        "\u{2013}".to_owned()
                    };
                    widgets::live::cell(ui, sample, |ui| {
                        widgets::named_value(ui, "Database size", &db, false)
                            .on_hover_text("Including the write-ahead log")
                    });
                    ui.end_row();
                });
        });
        ui.add_space(8.0);
    }
}

/// The rows of one inventory group (UIR-41): the label in a column of fixed width and the value in the rest, so that a
/// long value wraps instead of widening the page (BC-137). The raw keys and values are the hover text and the
/// accessible description, an identifier's value in words (`glossary::identifier_value`, DEC-218). Shown by the
/// Components page, which took the inventory over from this one (D15).
pub fn inventory_rows(ui: &mut egui::Ui, rows: &[InventoryRow]) {
    let width = ui.available_width();
    let key_width = (width * 0.3).min(260.0);
    let gap = ui.spacing().item_spacing.x;
    for row in rows {
        ui.horizontal_top(|ui| {
            cell(ui, key_width - gap, |ui| ui.label(&row.label));
            cell(ui, width - key_width - gap, |ui| {
                let raw = row.raw.join(
                    "
",
                );
                let r = widgets::named_value(ui, &row.label, &row.text, false);
                ui.ctx()
                    .accesskit_node_builder(r.id, |n| n.set_description(raw.clone()));
                r.on_hover_text(raw);
            });
        });
    }
}

/// Inventory groups by component (UIR-41) and the key families each holds; other keys go to "Other".
pub const GROUPS: [(&str, &[&str]); 8] = [
    (
        "BIOS and board",
        &["bios", "system", "board", "oemtool", "smbios"],
    ),
    ("CPU", &["cpu", "x3d", "microcode"]),
    ("Memory", &["memory", "pagefile"]),
    ("GPU", &["gpu"]),
    ("Display", &["display"]),
    ("Storage", &["disk"]),
    ("Network", &["net"]),
    (
        "OS",
        &[
            "os",
            "power",
            "sleep",
            "vbs",
            "hvci",
            "wsl",
            "path",
            "game_mode",
            "game_bar",
            "bitlocker",
            "not_available",
        ],
    ),
];

/// Display labels of single keys.
const KEY_LABELS: &[(&str, &str)] = &[
    ("bios.version", "BIOS version"),
    ("bios.date", "BIOS date"),
    ("bios.vendor", "BIOS vendor"),
    ("system.manufacturer", "System maker"),
    ("system.product", "System model"),
    ("system.sku", "System SKU"),
    ("system.chassis", "Chassis"),
    ("system.lid", "Lid"),
    ("oemtool.dell.dcu", "Dell Command | Update"),
    ("oemtool.hp.hpsa", "HP Support Assistant"),
    ("oemtool.lenovo.su", "Lenovo System Update"),
    ("oemtool.lenovo.vantage", "Lenovo Vantage Service"),
    ("board.manufacturer", "Board maker"),
    ("board.product", "Board"),
    ("cpu.name", "CPU"),
    ("cpu.microcode", "Microcode"),
    ("cpu.vendor", "CPU vendor"),
    ("cpu.family", "CPU family"),
    ("cpu.model", "CPU model"),
    ("cpu.stepping", "CPU stepping"),
    ("cpu.hybrid", "Hybrid cores"),
    ("memory.count", "Modules"),
    ("memory.slots", "Slots"),
    ("pagefile.mode", "Page file"),
    ("pagefile.config", "Page file setting"),
    ("pagefile.files", "Page files"),
    ("gpu.count", "GPUs"),
    ("display.count", "Displays"),
    ("disk.count", "Disks"),
    ("net.count", "Network adapters"),
    ("battery.count", "Batteries"),
    ("battery.source", "Battery information from"),
    ("sleep.modern_standby", "Modern Standby"),
    ("os.build", "Windows build"),
    ("os.edition", "Windows edition"),
    ("os.version", "Windows version"),
    ("power.plan", "Power plan"),
    ("power.plan_guid", "Power plan id"),
    ("vbs.state", "Virtualization-based security"),
    ("hvci.state", "Memory integrity (HVCI)"),
    ("wsl.config", "WSL configuration"),
    ("path.entries", "PATH entries"),
    (
        "path.writable",
        "PATH folders writable by non-administrators",
    ),
    (
        "path.service_writable",
        "PATH folders writable by a service account only",
    ),
    ("path.missing", "PATH folders that do not exist"),
    ("x3d.service", "X3D service (amd3dvcacheSvc)"),
    ("x3d.service_start", "X3D service start type"),
    ("x3d.driver", "X3D driver (amd3dvcache)"),
    ("x3d.driver_state", "X3D driver state"),
    ("game_mode", "Game Mode"),
    ("game_bar", "Xbox Game Bar"),
    (
        "not_available.game_mode",
        "Game Mode (read by the Perfy agent)",
    ),
    (
        "not_available.bitlocker",
        "BitLocker (read by the Perfy agent)",
    ),
    ("oemtool.service_error", "OEM tools service error"),
];

/// Display names of key families, for keys without a label of their own (`gpu.error` -> "GPU error").
const FAMILY_NAMES: [(&str, &str); 25] = [
    ("bios", "BIOS"),
    ("system", "System"),
    ("board", "Board"),
    ("oemtool", "OEM tools"),
    ("smbios", "SMBIOS"),
    ("cpu", "CPU"),
    ("x3d", "X3D"),
    ("microcode", "Microcode"),
    ("memory", "Memory"),
    ("pagefile", "Page file"),
    ("gpu", "GPU"),
    ("display", "Display"),
    ("disk", "Disk"),
    ("net", "Network"),
    ("battery", "Battery"),
    ("sleep", "Sleep"),
    ("os", "Windows"),
    ("power", "Power plan"),
    ("vbs", "Virtualization-based security"),
    ("hvci", "Memory integrity (HVCI)"),
    ("wsl", "WSL"),
    ("path", "PATH"),
    ("game_mode", "Game Mode"),
    ("game_bar", "Xbox Game Bar"),
    ("not_available", "Not read"),
];

/// The label of an instance row and how its fields are written, in order: (field, text before the value). Fields
/// not listed follow with their own name.
struct Family {
    prefix: &'static str,
    label: &'static str,
    fields: &'static [(&'static str, &'static str)],
}

const FAMILIES: [Family; 9] = [
    Family {
        prefix: "cpu",
        label: "CPU",
        fields: &[("name", ""), ("cores", "cores "), ("threads", "threads ")],
    },
    Family {
        prefix: "memory.slot",
        label: "Memory slot",
        fields: &[("locator", ""), ("populated", "populated "), ("bank", "")],
    },
    Family {
        prefix: "memory",
        label: "Memory module",
        fields: &[
            ("locator", ""),
            ("size", ""),
            ("capacity", ""),
            ("type", ""),
            ("part_number", ""),
            ("speed", "JEDEC "),
            ("configured_speed", "configured "),
            ("configured_voltage", ""),
            ("bank", ""),
            ("manufacturer", "maker "),
        ],
    },
    Family {
        prefix: "gpu",
        label: "GPU",
        fields: &[
            ("name", ""),
            ("kind", ""),
            ("vram", ""),
            ("resizable_bar", "Resizable BAR "),
            ("bar_max", "BAR "),
            ("hags", "hardware scheduling "),
            ("driver", "driver "),
        ],
    },
    Family {
        prefix: "display",
        label: "Display",
        fields: &[
            ("name", ""),
            // Item 223: how it is connected (`built-in` for a laptop's panel), from the agent's report.
            ("connection", ""),
            ("mode", ""),
            ("refresh_rates", "rates "),
            ("vertical_range", "range "),
            ("vrr", "VRR "),
            ("edid", "EDID "),
        ],
    },
    Family {
        prefix: "disk",
        label: "Disk",
        fields: &[("model", ""), ("class", ""), ("bus", "")],
    },
    Family {
        prefix: "net",
        label: "Network adapter",
        fields: &[("alias", "")],
    },
    Family {
        prefix: "battery",
        label: "Battery",
        fields: &[
            ("name", ""),
            ("maker", ""),
            ("kind", ""),
            ("chemistry", ""),
            ("design", "design "),
            ("units", ""),
            ("refused", "information refused: "),
        ],
    },
    Family {
        prefix: "path",
        label: "PATH entry",
        fields: &[
            ("dir", ""),
            ("acl", ""),
            ("parent", "parent "),
            ("parent_acl", "parent "),
        ],
    },
];

/// The hover text and accessible description of the Storage card's sample rows (BC-404): the collector counts
/// only the samples of sealed blocks.
pub const SEALED_HOVER: &str = "Samples are written to the database as they come and compressed when their \
     block is sealed: every 4 hours (UTC) for sources sampled at least every 1.4 s, every day for slower ones. \
     The samples of the blocks still open are not counted yet.";

/// The value of the Storage card's sample rows before the first block is sealed.
pub const NONE_SEALED: &str = "none sealed yet";

/// The value shown for a `not_available.*` placeholder: the collector writes a note on where the agent reads the
/// fact ("per-user setting, read by the agent"), kept in the hover text (BC-401).
pub const NOT_READ_NO_AGENT: &str = "Not read: the Perfy agent is not running";

/// Fields kept out of the shown text (in the hover text only): raw ids and byte counts another field states, and
/// the monitor's EDID id (LA-24: the display's name says which monitor it is). An adapter's `entity` is an identifier,
/// which the hover text writes in words (DEC-218).
const HIDDEN_FIELDS: [&str; 4] = ["device", "dedicated_bytes", "entity", "monitor"];

/// Item 449 (review 447, decision A): the words of an inventory instance's field in a change line, one table for
/// every family ("refresh rates 60.00, 59.95 Hz; range 30-75 Hz; variable refresh not advertised"); a field not
/// listed reads as its key's words. Before, a device's added or removed line listed its values without names.
const FIELD_NAMES: [(&str, &str); 22] = [
    ("refresh_rates", "refresh rates"),
    ("vertical_range", "range"),
    ("vrr", "variable refresh"),
    ("edid", "EDID"),
    ("vram", "VRAM"),
    ("resizable_bar", "Resizable BAR"),
    ("bar_max", "largest BAR"),
    ("hags", "hardware scheduling"),
    ("dedicated_bytes", "dedicated memory"),
    ("locator", "slot"),
    ("part_number", "part number"),
    ("speed", "JEDEC speed"),
    ("configured_speed", "configured speed"),
    ("configured_voltage", "configured voltage"),
    ("manufacturer", "maker"),
    ("design", "design capacity"),
    ("refused", "information refused"),
    ("dir", "folder"),
    ("acl", "access"),
    ("parent", "parent folder"),
    ("parent_acl", "parent access"),
    ("entity", "identifier"),
];

/// The words of an inventory instance's `field` ([`FIELD_NAMES`]): "variable refresh" for `vrr`, "configured
/// speed" for `configured_speed`.
pub fn field_name(field: &str) -> String {
    FIELD_NAMES.iter().find(|(f, _)| *f == field).map_or_else(
        || field.replace(['.', '_'], " "),
        |(_, name)| (*name).to_owned(),
    )
}

/// Single keys shown in the hover text of another key's row (LA-24): the power plan's GUID under its name.
const HOVER_ONLY_KEYS: [(&str, &str); 1] = [("power.plan_guid", "power.plan")];

/// Single keys whose values join another key's row (LC-19): the page file's setting and its files go with its mode,
/// one row "Page file" ([`pagefile_text`]); they were three rows for one setting.
const JOINED_KEYS: [(&str, &str); 2] = [
    ("pagefile.config", "pagefile.mode"),
    ("pagefile.files", "pagefile.mode"),
];

/// The page file's setting written as Windows applies it (`?:\pagefile.sys`): every drive, size managed by Windows.
const PAGEFILE_AUTOMATIC: &str = "managed by Windows on all drives";

/// One `PagingFiles` entry in words: `?:\pagefile.sys` is [`PAGEFILE_AUTOMATIC`], `C:\pagefile.sys 0 0` the path
/// alone (its size managed by Windows), `C:\pagefile.sys 4096 8192` the path with its initial and maximum size in MB.
fn pagefile_entry(profile: &FormatProfile, entry: &str) -> String {
    if entry.starts_with("?:") {
        return PAGEFILE_AUTOMATIC.to_owned();
    }
    let mut words = entry.split_whitespace();
    let path = words.next().unwrap_or(entry);
    let sizes: Vec<f64> = words
        .filter_map(|w| w.parse::<u64>().ok())
        .map(|v| v as f64)
        .collect();
    match sizes.as_slice() {
        [initial, maximum] if *initial > 0.0 || *maximum > 0.0 => format!(
            "{path} {} to {}",
            profile.number(*initial, 0),
            crate::ui::format::with_unit(&profile.number(*maximum, 0), "MB")
        ),
        _ => path.to_owned(),
    }
}

/// The words of a `pagefile.mode` value, as the page file's row and the lessons (item 458 (j)) give them; another
/// value as it is.
pub fn pagefile_mode_words(mode: &str) -> &str {
    match mode.trim() {
        "automatic" => PAGEFILE_AUTOMATIC,
        "system managed" => "size managed by Windows",
        "custom" => "custom size",
        _ => mode,
    }
}

/// The page file in one row (LC-19): how its size is set (`pagefile.mode` with the entries of `pagefile.config`),
/// then the files in use (`pagefile.files`): "managed by Windows on all drives; in use: C:\pagefile.sys", "custom
/// size: D:\pagefile.sys 4 096 to 8 192 MB; in use: D:\pagefile.sys". `fields` are the row's (field, shown value,
/// key, received value).
fn pagefile_text(profile: &FormatProfile, fields: &[(String, String, String, String)]) -> String {
    let value = |key: &str| {
        fields
            .iter()
            .find(|(_, _, k, _)| k == key)
            .map(|(_, v, _, _)| v.trim())
            .filter(|v| !v.is_empty())
    };
    let entries = |config: &str| {
        config
            .split(';')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(|e| pagefile_entry(profile, e))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let config = value("pagefile.config");
    let with_entries = |words: &str| match config {
        Some(c) => format!("{words}: {}", entries(c)),
        None => words.to_owned(),
    };
    let mut parts: Vec<String> = Vec::new();
    match value("pagefile.mode") {
        Some("automatic") => parts.push(PAGEFILE_AUTOMATIC.to_owned()),
        Some(m @ ("system managed" | "custom")) => parts.push(with_entries(pagefile_mode_words(m))),
        Some("none") => parts.push("none".to_owned()),
        Some(other) => parts.push(with_entries(other)),
        None => parts.extend(config.map(entries)),
    }
    if let Some(files) = value("pagefile.files") {
        parts.push(format!("in use: {}", files.replace("; ", ", ")));
    }
    units_kept(&parts.join("; "))
}

/// One shown inventory row: its label, its text and the raw `key = value` lines behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryRow {
    pub label: String,
    pub text: String,
    pub raw: Vec<String>,
}

/// The text shown for the inventory value `value` of `key` (field `field` of an instance, "" for a single key;
/// BC-402): the collector's tokens in words ("hdd" -> "HDD", "P0 CHANNEL A" -> "channel A"; the page file's setting
/// in [`pagefile_text`]), sizes of 1 GiB or more in GiB with one decimal, resolutions with a multiplication sign,
/// a PATH folder's service SID left to the hover text and the service's missing user profile said as a read that
/// did not happen (LB-13), and each number kept with its unit by a no-break space. `None` leaves the field out (a module maker the firmware does not know). The received value
/// stays in the row's hover text.
fn shown_value(profile: &FormatProfile, key: &str, field: &str, value: &str) -> Option<String> {
    let text = match (key.split('.').next().unwrap_or(key), field) {
        ("disk", "class") => match value {
            "hdd" => "HDD".to_owned(),
            "ssd" => "SSD".to_owned(),
            "nvme" => "NVMe SSD".to_owned(),
            "unknown" => "unknown medium".to_owned(),
            other => other.to_owned(),
        },
        // PG-03: the drive's bus (`perfy_win::storage::bus_name`) in words.
        ("disk", "bus") => match value {
            "nvme" => "NVMe bus",
            "sata" => "SATA bus",
            "ata" => "ATA bus",
            "raid" => "RAID controller",
            "scsi" => "SCSI bus",
            "sas" => "SAS bus",
            "usb" => "USB",
            "spaces" => "Storage Spaces",
            "sd" => "SD card",
            "mmc" => "MMC card",
            "virtual" => "virtual disk",
            "file-backed" => "file-backed virtual disk",
            "other" => "other bus",
            other => other,
        }
        .to_owned(),
        // LAP-06: a system battery or a UPS; capacities in mWh are the norm, so only relative units are said.
        ("battery", "kind") => match value {
            "system" => "system battery".to_owned(),
            "ups" => "UPS".to_owned(),
            // Item 225: the driver refused the battery's information (`.refused` says how).
            "unreported" => "kind not reported by the driver".to_owned(),
            other => other.to_owned(),
        },
        ("battery", "units") => match value {
            "mWh" => return None,
            "relative" => "relative capacity units".to_owned(),
            other => other.to_owned(),
        },
        // Item 225: which path gave the battery's readings.
        _ if key == "battery.source" => match value {
            "driver" => "the battery driver and the power manager".to_owned(),
            "power manager" => {
                "the power manager only: charge, energy and rate, no capacities".to_owned()
            }
            other => other.to_owned(),
        },
        // Item 456 (review 447, D-02): the common forms the inventory stores as their DSP0134 codes read in words
        // ("type 0x07" for a tower); the stored value is unchanged, so an upgrade writes no chassis change.
        _ if key == "system.chassis" => match value {
            "all_in_one" => "all-in-one".to_owned(),
            "mini_pc" => "mini PC".to_owned(),
            "type 0x04" => "low-profile desktop".to_owned(),
            "type 0x06" => "mini-tower desktop".to_owned(),
            "type 0x07" => "tower desktop".to_owned(),
            "type 0x08" => "portable".to_owned(),
            "type 0x0B" => "hand-held".to_owned(),
            "type 0x0E" => "sub-notebook".to_owned(),
            other => other.to_owned(),
        },
        ("memory", "manufacturer") if value.is_empty() || value.eq_ignore_ascii_case("unknown") => {
            return None;
        }
        ("memory", "bank") => match value.to_ascii_uppercase().find("CHANNEL ") {
            Some(at) => format!("channel {}", &value[at + "CHANNEL ".len()..]),
            None => value.to_owned(),
        },
        ("display", "mode") => resolution(value),
        _ if crate::ui::cpu_view::group_key(key)
            .is_some_and(|(_, _, field)| matches!(field, "l3_bytes" | "l2_bytes")) =>
        {
            l3_size(profile, value)
        }
        _ if crate::ui::cpu_view::group_key(key).is_some_and(|(_, _, field)| field == "kind") => {
            match value {
                "ccd" => "CCD".to_owned(),
                "cores" => "all cores".to_owned(),
                "p_cores" => "P-cores".to_owned(),
                "e_cluster" => "E-core cluster".to_owned(),
                other => other.to_owned(),
            }
        }
        _ if HOVER_ONLY_KEYS.iter().any(|(k, _)| *k == key) => return None,
        // LB-13: who can write the folder; the service SID stays in the hover text.
        ("path", _) => match value.find("S-1-5-80-") {
            Some(at) => value[..at].trim_end_matches([':', ' ']).to_owned(),
            None => value.to_owned(),
        },
        // LB-13: the service has no user profile, so it read no `.wslconfig` (N3L-F07); item 222: the agent reads it
        // for the signed-in user, and Perfy keeps its SHA-256 to notice changes.
        ("wsl", "") if value == "no user profile" => {
            "not read yet: Perfy's agent reads it once you are signed in".to_owned()
        }
        ("wsl", "") if value == "absent" => "no .wslconfig file (WSL's defaults)".to_owned(),
        ("wsl", "") if value.starts_with("sha256:") => {
            ".wslconfig present (Perfy keeps its fingerprint to notice changes)".to_owned()
        }
        // Item 395: the agent reads the package for the signed-in user.
        ("game_bar", "") if value == "present" => "installed".to_owned(),
        ("game_bar", "") if value == "absent" => "not installed".to_owned(),
        ("game_bar", "") if value == "unknown" => {
            "not known: Perfy's agent could not read it".to_owned()
        }
        _ => value.to_owned(),
    };
    Some(units_kept(&in_volts(profile, &in_gib(profile, &text))))
}

/// "100663296" -> "96 MiB": an L3 size in bytes, in MiB from 1 MiB (KiB below), the fraction in the profile's
/// number style (BC-1035); other text unchanged.
fn l3_size(profile: &FormatProfile, value: &str) -> String {
    match value.trim().parse::<u64>() {
        Ok(bytes) if bytes >= 1 << 20 && bytes % (1 << 20) == 0 => format!("{} MiB", bytes >> 20),
        Ok(bytes) if bytes >= 1 << 20 => with_unit(
            &profile.number(bytes as f64 / (1u64 << 20) as f64, 1),
            "MiB",
        ),
        Ok(bytes) => format!("{} KiB", bytes >> 10),
        Err(_) => value.to_owned(),
    }
}

/// The label of a CPU fact of the inventory that depends on the CPU: "L3 cache, CCD 0 (V-Cache)" for
/// `cpu.pkg0.ccd0.l3_bytes` when CCD 0 is the V-Cache CCD (by `facts`, else the relative rule `vcache`; package 0
/// only); "L3 cache, package 1 CCD 0" on a second package; the other facts of a core group (L2 size as "L2 cache
/// per core" or, for an E-core cluster, "per cluster", kind, cores, logical processors, efficiency class) name the
/// group the same way, with "P-cores" and "E-cores 1" on a hybrid part and no group name when there is one ("L3
/// cache"); "Hyper-Threading" for `cpu.smt` on an Intel CPU. On a machine with several processors (DEC-190) each
/// fact names its processor: "Cores, processor 2", "L3 cache, processor 2 CCD 0".
fn cpu_fact_label(
    key: &str,
    facts: &crate::ui::cpu_view::CpuFacts,
    vcache: Option<u16>,
) -> Option<String> {
    use crate::ui::cpu_view::{GroupKind, Vendor};
    if key == "cpu.smt" {
        return Some(if facts.vendor() == Vendor::Intel {
            "Hyper-Threading".to_owned()
        } else {
            "SMT".to_owned()
        });
    }
    let (package, ccd, field) = crate::ui::cpu_view::group_key(key)?;
    let what = match field {
        "l3_bytes" => "L3 cache",
        // LV-06 (BC-2852): `.l2_bytes` is the L2 of the group's first core, or an E-core cluster's shared L2
        // (sensors.md §3.2), not the group's total as the L3 beside it is: the label says which.
        "l2_bytes" if facts.kind(package, ccd) == GroupKind::ECluster => "L2 cache per cluster",
        "l2_bytes" => "L2 cache per core",
        "kind" => "Core group kind",
        "cores" => "Cores",
        "lps" => "Logical processors",
        "efficiency_class" => "Efficiency class",
        _ => return None,
    };
    let group = facts.group_label(package, ccd, vcache);
    if facts.several_packages() {
        let processor = crate::ui::cpu_view::processor_label(package).to_lowercase();
        return Some(match facts.kind(package, ccd) {
            GroupKind::Cores => format!("{what}, {processor}"),
            _ => format!(
                "{what}, {processor} {}",
                facts.group_name(package, ccd, vcache, true)
            ),
        });
    }
    Some(match (package, facts.kind(package, ccd)) {
        (0, GroupKind::Cores) if facts.is_vcache(0, ccd, vcache) => format!("{what} (V-Cache)"),
        (0, GroupKind::Cores) => what.to_owned(),
        (0, _) => format!("{what}, {group}"),
        (_, _) => format!("{what}, package {package} {group}"),
    })
}

/// "1100 mV" -> "1.10 V" (LA-24): a voltage of 1 V or more in volts with two decimals, as Now writes voltages, in the
/// profile's number style (BC-1035).
fn in_volts(profile: &FormatProfile, text: &str) -> String {
    match text.strip_suffix(" mV").and_then(|n| n.parse::<f64>().ok()) {
        Some(mv) if mv >= 1000.0 => with_unit(&profile.number(mv / 1000.0, 2), "V"),
        _ => text.to_owned(),
    }
}

/// "3840x2160 60.00 Hz" -> "3840 × 2160, 60.00 Hz" (no-break spaces around the sign).
fn resolution(value: &str) -> String {
    let (first, rest) = value.split_once(' ').unwrap_or((value, ""));
    match first.split_once('x') {
        Some((w, h))
            if !w.is_empty()
                && !h.is_empty()
                && w.bytes().all(|b| b.is_ascii_digit())
                && h.bytes().all(|b| b.is_ascii_digit()) =>
        {
            let size = format!("{w}\u{a0}\u{d7}\u{a0}{h}");
            if rest.is_empty() {
                size
            } else {
                format!("{size}, {rest}")
            }
        }
        _ => value.to_owned(),
    }
}

/// "16188.5 MiB" -> "15.8 GiB": a size in MiB of 1 GiB or more in GiB with one decimal, as Now writes memory, in the
/// profile's number style (BC-1035).
fn in_gib(profile: &FormatProfile, text: &str) -> String {
    match text
        .strip_suffix(" MiB")
        .and_then(|n| n.parse::<f64>().ok())
    {
        Some(mib) if mib >= 1024.0 => with_unit(&profile.number(mib / 1024.0, 1), "GiB"),
        _ => text.to_owned(),
    }
}

/// `text` with the space between a number and its unit made a no-break space, so that "1100 mV" never wraps
/// between the two.
pub(crate) fn units_kept(text: &str) -> String {
    // LAP-06: a battery's design capacity in Wh.
    const UNITS: [&str; 12] = [
        "mV", "V", "MT/s", "MHz", "Hz", "KiB", "MiB", "GiB", "TiB", "GB", "TB", "Wh",
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(' ') {
        let (before, after) = (&rest[..at], &rest[at + 1..]);
        out.push_str(before);
        let unit = after.split([' ', ',', ')']).next().unwrap_or("");
        let numeric = before.chars().last().is_some_and(|c| c.is_ascii_digit());
        out.push(if numeric && UNITS.contains(&unit) {
            crate::ui::format::UNIT_SPACE
        } else {
            ' '
        });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The rating the module's part number states, when it is an overclocking profile: "rated 6000 MT/s (EXPO)"
/// (BC-403). The firmware's speed field is the module's JEDEC speed; without this the row contradicted the advice
/// that reads the same part number.
fn profile_rating(part_number: &str) -> Option<String> {
    use perfy_analyze::advice::part::{Profile, decode};
    let part = decode(part_number)?;
    let profile = match part.profile {
        Profile::Jedec => return None,
        // BC-2881: EXPO does not exist for DDR4; DOCP is a board maker's name for XMP.
        Profile::Unknown if part.ddr == Some(4) => "XMP",
        Profile::Unknown => "EXPO or XMP",
        p => p.name(),
    };
    (part.rated_mts > 0).then(|| {
        format!(
            "rated {}{}MT/s ({profile})",
            part.rated_mts,
            crate::ui::format::UNIT_SPACE
        )
    })
}

/// The group of a key.
fn group_of(key: &str) -> &'static str {
    let family = key.split('.').next().unwrap_or(key);
    GROUPS
        .iter()
        .find(|(_, families)| families.contains(&family))
        .map_or("Other", |(name, _)| name)
}

/// The instance family, index and field of a key (`memory.0.speed` → memory, 0, speed), if it has one.
fn instance(key: &str) -> Option<(&'static Family, u32, &str)> {
    FAMILIES.iter().find_map(|f| {
        let rest = key.strip_prefix(f.prefix)?.strip_prefix('.')?;
        let (n, field) = rest.split_once('.')?;
        Some((f, n.parse().ok()?, field))
    })
}

/// The family prefix, the family's label, the index and the field of an instance key (`gpu.1.device` → "gpu",
/// "GPU", 1, "device"), for the change rows that name devices by identity (85b); `None` for another key.
pub(crate) fn key_instance(key: &str) -> Option<(&'static str, &'static str, u32, &str)> {
    instance(key).map(|(f, n, field)| (f.prefix, f.label, n, field))
}

/// "Slots" for `memory.slots`, "BitLocker C:" for `bitlocker.c`; else the family's name and the key's other words
/// ("GPU error" for `gpu.error`), or the key's words with a capital first letter.
fn key_label(key: &str) -> String {
    if let Some((_, label)) = KEY_LABELS.iter().find(|(k, _)| *k == key) {
        return (*label).to_owned();
    }
    let (family, rest) = key.split_once('.').unwrap_or((key, ""));
    if family == "bitlocker" && rest.len() == 1 {
        return format!("BitLocker {}:", rest.to_ascii_uppercase());
    }
    if let Some((_, name)) = FAMILY_NAMES.iter().find(|(f, _)| *f == family) {
        return if rest.is_empty() {
            (*name).to_owned()
        } else {
            format!("{name} {}", rest.replace(['.', '_'], " "))
        };
    }
    let words = key.replace(['.', '_'], " ");
    let mut c = words.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The name of instance `n` (from 0) of family `f` in a change event: "Disk 2", "Memory module 1"; a network adapter
/// by its inventory slot, "Network adapter in inventory slot 2" (BC-3041, review m2): a change event names the
/// adapter at that index of the snapshot then, which is not the adapter every other page numbers by the catalogue
/// ("Network adapter 2"; a slot holds another adapter when the interface at that index changed).
fn change_subject(f: &Family, n: u32) -> String {
    let number = n.saturating_add(1);
    if f.prefix == "net" {
        format!("{} in inventory slot {number}", f.label)
    } else {
        format!("{} {number}", f.label)
    }
}

/// The subject of a change event's key, the field it changes and the field's rank in its row (LUI-09): an instance
/// key names its instance ("Disk 2", "model", 0; [`change_subject`]), another key its component group and its own
/// name ("OS", "Game Mode", 0). `true` for an instance.
pub fn key_subject(key: &str) -> (String, String, usize, bool) {
    match instance(key) {
        Some((f, n, field)) => (
            change_subject(f, n),
            field_name(field),
            f.fields
                .iter()
                .position(|(name, _)| *name == field)
                .unwrap_or(f.fields.len()),
            true,
        ),
        None => (group_of(key).to_owned(), key_label(key), 0, false),
    }
}

/// What a change of an inventory key is called when the devices of a kind are named together (CMP-NAMES), and the
/// singular noun of its device: "Memory configured speed" and "module" for `memory.0.configured_speed`, "Game
/// Mode" and `None` for `game_mode`.
pub fn key_fact_name(key: &str) -> (String, Option<String>) {
    let Some((f, _, field)) = instance(key) else {
        return (key_label(key), None);
    };
    let first = f.prefix.split('.').next().unwrap_or(f.prefix);
    let family = FAMILY_NAMES
        .iter()
        .find(|(p, _)| *p == first)
        .map_or(f.label, |(_, name)| name);
    let noun = f.label.rsplit(' ').next().unwrap_or(f.label);
    let noun = if noun.chars().any(char::is_lowercase) {
        noun.to_lowercase()
    } else {
        noun.to_owned()
    };
    (format!("{family} {}", field_name(field)), Some(noun))
}

/// The name of an inventory key in words: "Memory module 1 configured speed" for `memory.0.configured_speed` (an
/// instance is numbered from 1, as its row; an adapter by its inventory slot, [`change_subject`]), "BIOS version" for
/// `bios.version`.
pub fn inventory_key_name(key: &str) -> String {
    match instance(key) {
        Some((f, n, field)) => format!("{} {}", change_subject(f, n), field_name(field)),
        None => key_label(key),
    }
}

/// GPU-ORDER: the display position of each GPU instance (`gpu.N.*`, by N): discrete GPUs first, then the others, each
/// in the collector's order. A GPU without a kind, or with one the collector does not name, is not discrete.
fn gpu_positions(items: &[(String, String)]) -> std::collections::BTreeMap<u32, u32> {
    let mut gpus: Vec<(bool, u32)> = Vec::new();
    for (key, _) in items {
        let Some((family, n, _)) = instance(key) else {
            continue;
        };
        if family.prefix != "gpu" || gpus.iter().any(|(_, g)| *g == n) {
            continue;
        }
        let kind = format!("gpu.{n}.kind");
        let discrete = items.iter().any(|(k, v)| *k == kind && v == "discrete");
        gpus.push((discrete, n));
    }
    gpus.sort_by_key(|(discrete, n)| (!discrete, *n));
    gpus.iter()
        .enumerate()
        .map(|(position, (_, n))| (*n, u32::try_from(position).unwrap_or(u32::MAX)))
        .collect()
}

/// LB-13: the display position of each disk instance (`disk.N.*`, by N): by the first drive letter of its volumes
/// (`disk.N.volumes`, "C: E:"), as Now and History name the drives; the disks without a letter after them; ties in
/// the collector's order.
fn disk_positions(items: &[(String, String)]) -> std::collections::BTreeMap<u32, u32> {
    let mut disks: Vec<(Option<char>, u32)> = Vec::new();
    for (key, _) in items {
        let Some((family, n, _)) = instance(key) else {
            continue;
        };
        if family.prefix != "disk" || disks.iter().any(|(_, d)| *d == n) {
            continue;
        }
        let volumes = format!("disk.{n}.volumes");
        let letter = items
            .iter()
            .find(|(k, _)| *k == volumes)
            .and_then(|(_, v)| v.chars().find(char::is_ascii_alphabetic))
            .map(|c| c.to_ascii_uppercase());
        disks.push((letter, n));
    }
    disks.sort_by_key(|(letter, n)| (letter.is_none(), *letter, *n));
    disks
        .iter()
        .enumerate()
        .map(|(position, (_, n))| (*n, u32::try_from(position).unwrap_or(u32::MAX)))
        .collect()
}

/// The words of a core group's kind fact on a CPU that is not Intel's (BC-2752, cpu-support.md §5.4 and §7.1): the
/// collector's `p_cores` and `e_cluster` only say "the highest efficiency class" and "a cluster of a lower class",
/// so an AMD part with compact cores reads "faster cores" and "slower cores", never "P-cores" or "E-core cluster";
/// `None` for any other key or value (Intel keeps its words in `shown_value`).
fn kind_words(key: &str, value: &str, facts: &crate::ui::cpu_view::CpuFacts) -> Option<String> {
    let kind = crate::ui::cpu_view::group_key(key).is_some_and(|(_, _, field)| field == "kind");
    if !kind || facts.vendor() == crate::ui::cpu_view::Vendor::Intel {
        return None;
    }
    match value {
        "p_cores" => Some("faster cores".to_owned()),
        "e_cluster" => Some("slower cores".to_owned()),
        _ => None,
    }
}

/// The group of the battery facts (`battery.*`) on a computer with a battery ([`has_battery`], DEC-168); without
/// one they stay in "Other".
pub const BATTERY_GROUP: &str = "Battery";

/// Whether the inventory says this computer has a battery: `battery.count` is a whole number above 0, or
/// `battery.source` is written (the power manager reports a battery, item 225: the battery driver may give
/// nothing). Absent, 0 or unparsable without a source is no battery (the collector leaves the count out when it
/// could not read every battery, LAP-05).
pub fn has_battery(items: &[(String, String)]) -> bool {
    let counted = items
        .iter()
        .find(|(k, _)| k == "battery.count")
        .and_then(|(_, v)| v.trim().parse::<u64>().ok())
        .is_some_and(|n| n > 0);
    counted
        || items
            .iter()
            .any(|(k, v)| k == "battery.source" && !v.trim().is_empty())
}

/// The inventory as groups of rows (UIR-41): instance keys (`memory.0.*`) become one row per instance with the
/// rated and configured speeds side by side; single keys keep a row each. Values are escaped. Without a catalogue:
/// [`inventory_groups_with`] numbers the adapters by the catalogue's order.
pub fn inventory_groups(
    profile: &FormatProfile,
    items: &[(String, String)],
) -> Vec<(&'static str, Vec<InventoryRow>)> {
    inventory_groups_with(profile, items, &[])
}

/// The network adapters' display positions (`net.N.*`, by N), BC-3041: an adapter of the catalogue at its place among
/// the catalogue's adapters (`adapters`, `Model::adapter_order`), the number Measurements, the lanes and the live
/// values give it, so that "Network adapter 2" is one adapter on every page (the inventory's own order, by GUID, gave
/// that number to another adapter beside its live values); the others after them, in the inventory's order. Without
/// a catalogue, the inventory's order. A catalogue place goes to the first slot that claims it, in the inventory's
/// order: two slots with one entity value (in any case) are two rows, the second after the catalogue's adapters
/// (review m4: they had one place, so their rows merged into one).
fn net_positions(
    items: &[(String, String)],
    adapters: &[String],
) -> std::collections::BTreeMap<u32, u32> {
    let mut slots: Vec<u32> = Vec::new();
    for (key, _) in items {
        if let Some((family, n, _)) = instance(key)
            && family.prefix == "net"
            && !slots.contains(&n)
        {
            slots.push(n);
        }
    }
    slots.sort_unstable();
    let mut claimed: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut nets: Vec<(u32, Option<usize>)> = Vec::new();
    for n in slots {
        let entity = format!("net.{n}.entity");
        let place = items
            .iter()
            .find(|(k, _)| *k == entity)
            .and_then(|(_, v)| {
                adapters
                    .iter()
                    .position(|a| a.eq_ignore_ascii_case(v.trim()))
            })
            .filter(|p| claimed.insert(*p));
        nets.push((n, place));
    }
    nets.sort_by_key(|(n, place)| (place.is_none(), *place, *n));
    let mut after = u32::try_from(adapters.len()).unwrap_or(u32::MAX);
    nets.iter()
        .map(|(n, place)| {
            let at = match place {
                Some(p) => u32::try_from(*p).unwrap_or(u32::MAX),
                None => {
                    let at = after;
                    after = after.saturating_add(1);
                    at
                }
            };
            (*n, at)
        })
        .collect()
}

/// [`inventory_groups`] with the catalogue's adapters (`Model::adapter_order`), which number the adapters' rows as
/// every other page numbers them ([`net_positions`], BC-3041).
pub fn inventory_groups_with(
    profile: &FormatProfile,
    items: &[(String, String)],
    adapters: &[String],
) -> Vec<(&'static str, Vec<InventoryRow>)> {
    use std::collections::BTreeMap;
    let order: Vec<&'static str> = GROUPS
        .iter()
        .map(|g| g.0)
        .chain([BATTERY_GROUP, "Other"])
        .collect();
    let battery = has_battery(items);
    let gpu_at = gpu_positions(items);
    let disk_at = disk_positions(items);
    let net_at = net_positions(items, adapters);
    let vcache =
        crate::ui::cpu_view::vcache_ccd(items.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let cpu_facts = crate::ui::cpu_view::CpuFacts::from_items(
        items.iter().map(|(k, v)| (k.as_str(), v.as_str())),
    )
    .with_fact_packages();
    // Field name ("" for a single key), shown value, key and received value, per row.
    type Fields = Vec<(String, String, String, String)>;
    let mut rows: BTreeMap<(usize, String, u32), (String, Fields)> = BTreeMap::new();
    // LE-11: the last-known names of devices the snapshot no longer lists (`gone.*`) are not facts of it.
    for (key, value) in items.iter().filter(|(k, _)| !k.starts_with("gone.")) {
        let received =
            crate::ui::glossary::inventory_value(&perfy_model::sanitize::text(value, 256));
        let value = if key.starts_with("not_available.") {
            NOT_READ_NO_AGENT.to_owned()
        } else {
            kind_words(key, &received, &cpu_facts).unwrap_or_else(|| received.clone())
        };
        // DEC-168: the battery facts have a group of their own only on a computer with a battery.
        let name = match group_of(key) {
            "Other" if battery && key.split('.').next() == Some("battery") => BATTERY_GROUP,
            g => g,
        };
        let group = order
            .iter()
            .position(|g| *g == name)
            .unwrap_or(order.len().saturating_sub(1));
        let (row, label, field) = match instance(key) {
            Some((f, n, field)) => {
                // GPU-ORDER, LB-13: a GPU's and a disk's number is its display position; BC-3041: an adapter's its
                // place in the catalogue.
                let n = match f.prefix {
                    "gpu" => gpu_at.get(&n).copied().unwrap_or(n),
                    "disk" => disk_at.get(&n).copied().unwrap_or(n),
                    "net" => net_at.get(&n).copied().unwrap_or(n),
                    _ => n,
                };
                (
                    (group, f.prefix.to_owned(), n),
                    format!("{} {}", f.label, n.saturating_add(1)),
                    field.to_owned(),
                )
            }
            // LA-24: a key shown only in another key's hover text joins that key's row; LC-19: the page file's
            // keys share one row.
            None => match HOVER_ONLY_KEYS
                .iter()
                .chain(JOINED_KEYS.iter())
                .find(|(k, _)| k == key)
            {
                Some((_, host)) => (
                    (group, (*host).to_owned(), 0),
                    key_label(host),
                    String::new(),
                ),
                None => (
                    (group, key.clone(), 0),
                    cpu_fact_label(key, &cpu_facts, vcache).unwrap_or_else(|| key_label(key)),
                    String::new(),
                ),
            },
        };
        rows.entry(row)
            .or_insert_with(|| (label, Vec::new()))
            .1
            .push((field, value, key.clone(), received));
    }
    let mut out: Vec<(&'static str, Vec<InventoryRow>)> = Vec::new();
    for ((group, prefix, _), (label, fields)) in rows {
        // DEC-218: every key stays, an identifier's value in words ("net.0.entity = (interface identifier)").
        let raw = fields
            .iter()
            .map(|(_, _, k, v)| {
                let v = crate::ui::glossary::identifier_value(k).unwrap_or(v);
                format!("{k} = {v}")
            })
            .collect();
        let text = match FAMILIES.iter().find(|f| f.prefix == prefix) {
            None if prefix == "pagefile.mode" => pagefile_text(profile, &fields),
            None => fields
                .iter()
                .filter_map(|(field, v, k, _)| shown_value(profile, k, field, v))
                .collect::<Vec<_>>()
                .join(", "),
            Some(f) => {
                let mut parts: Vec<String> = Vec::new();
                for (name, before) in f.fields {
                    if let Some((field, v, k, _)) = fields.iter().find(|(k, _, _, _)| k == name)
                        && let Some(v) = shown_value(profile, k, field, v)
                    {
                        parts.push(format!("{before}{v}"));
                    }
                    // The overclocking profile's rating follows the JEDEC speed (BC-403).
                    if *name == "speed"
                        && let Some((_, part, _, _)) =
                            fields.iter().find(|(k, _, _, _)| k == "part_number")
                        && let Some(rating) = profile_rating(part)
                    {
                        parts.push(rating);
                    }
                }
                for (field, v, k, _) in &fields {
                    let listed = f.fields.iter().any(|(n, _)| n == field);
                    if !listed
                        && !HIDDEN_FIELDS.contains(&field.as_str())
                        && let Some(v) = shown_value(profile, k, field, v)
                    {
                        parts.push(format!("{} {v}", field.replace('_', " ")));
                    }
                }
                parts.join(", ")
            }
        };
        let Some(&name) = order.get(group) else {
            continue;
        };
        let row = InventoryRow { label, text, raw };
        match out.last_mut() {
            Some((g, list)) if *g == name => list.push(row),
            _ => out.push((name, vec![row])),
        }
    }
    // DEC-190: the machine's cores and logical processors over every processor, before the processors' own rows.
    if cpu_facts.several_packages()
        && let Some((_, list)) = out.iter_mut().find(|(g, _)| *g == "CPU")
    {
        let at = list
            .iter()
            .position(|r| r.raw.iter().any(|l| l.starts_with("cpu.pkg")))
            .unwrap_or(list.len());
        for (i, row) in cpu_totals(items).into_iter().enumerate() {
            list.insert(at + i, row);
        }
    }
    out
}

/// The machine's cores and logical processors on several processors (DEC-190): the sums of every group's
/// `cpu.pkgP.ccdC.cores` and `.lps`, rows "Cores" and "Logical processors" whose hover lists the summed facts. No
/// row for a count with a value that is not a whole number, or a sum that overflows.
fn cpu_totals(items: &[(String, String)]) -> Vec<InventoryRow> {
    [("cores", "Cores"), ("lps", "Logical processors")]
        .into_iter()
        .filter_map(|(field, label)| {
            let facts: Vec<(&str, u64)> = items
                .iter()
                .filter(|(k, _)| {
                    crate::ui::cpu_view::group_key(k).is_some_and(|(_, _, f)| f == field)
                })
                .map(|(k, v)| Some((k.as_str(), v.trim().parse::<u64>().ok()?)))
                .collect::<Option<Vec<_>>>()?;
            let total = facts
                .iter()
                .try_fold(0u64, |sum, (_, n)| sum.checked_add(*n))?;
            (!facts.is_empty()).then(|| InventoryRow {
                label: label.to_owned(),
                text: total.to_string(),
                raw: facts.iter().map(|(k, n)| format!("{k} = {n}")).collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 623 (A-11, R-B-23): a console host without a frame target is worded once, with the step, on About and
    /// Components (the reason line) and on Now (the phrase); the host's detail, which says the same, is not repeated
    /// as a technical detail.
    #[test]
    fn frame_timing_without_a_target_is_one_sentence_with_its_step() {
        let status = SourceStatus::Unavailable {
            reason: ReasonCode::DisabledByConfig,
            detail: "the console host captures frames only with --frame-target <pid>".to_owned(),
        };
        let line = reason_line("presentmon", &status, &|_| None, AgentSession::Console);
        assert_eq!(line.as_deref(), Some(source_names::FRAME_TARGET_SENTENCE));
        let phrase = crate::ui::pages::now::reason_phrase(
            AgentSession::Console,
            "presentmon",
            Some(ReasonCode::DisabledByConfig),
        );
        assert_eq!(phrase, source_names::FRAME_TARGET_PHRASE);
        assert!(phrase.contains("restart it with that option"), "{phrase}");
    }

    /// Item 619 (BC-3787): About's Sources table words a broker source of a console host without `--broker-pipe`
    /// with the console host's sentence alone (its detail repeats it, as for PresentMon, R-B-23), and a failed query of the service manager with its own and Windows' error; before, the
    /// first read as turned off in `config.toml` and the second as a stopped service to start in Services.
    #[test]
    fn the_sources_table_words_a_broker_not_connected_or_not_queried() {
        use perfy_model::source_names::{BROKER_NOT_CONNECTED, BROKER_NOT_QUERIED};
        let queried = format!("{BROKER_NOT_QUERIED}: Win32 error 1722");
        let line = |reason, detail: &str| {
            reason_line(
                "pawnio",
                &SourceStatus::Unavailable {
                    reason,
                    detail: detail.to_owned(),
                },
                &|_| None,
                AgentSession::Console,
            )
        };
        assert_eq!(
            (
                line(ReasonCode::DisabledByConfig, BROKER_NOT_CONNECTED),
                line(ReasonCode::BrokerNotRunning, &queried),
            ),
            (
                Some(source_names::CONSOLE_WITHOUT_BROKER.to_owned()),
                Some(source_names::with_detail(
                    source_names::BROKER_NOT_QUERIED,
                    &queried
                )),
            )
        );
    }

    /// BC-2881 (#130): a DDR4 kit whose part number does not say the profile kind is rated with XMP, which DDR4 has;
    /// EXPO exists only for DDR5. A DDR5 kit of unknown kind keeps "EXPO or XMP".
    #[test]
    fn a_ddr4_rating_of_unknown_kind_names_xmp() {
        let space = crate::ui::format::UNIT_SPACE;
        assert_eq!(
            profile_rating("F4-3600C16D-32GTZNC"),
            Some(format!("rated 3600{space}MT/s (XMP)"))
        );
        assert_eq!(
            profile_rating("F5-6000J2836G16GX2-XY9Q"),
            Some(format!("rated 6000{space}MT/s (EXPO or XMP)"))
        );
    }

    /// Bug class of `model::tests::labels_name_catalogue_metrics`: a metric name no provider writes is never shown.
    #[test]
    fn collector_cost_metrics_are_catalogue_rows() {
        for (metric, _) in COLLECTOR_COST {
            assert!(
                perfy_model::metrics::rows(metric).next().is_some(),
                "{metric}"
            );
        }
    }

    /// A tick of 1 s with 0.0136 s of CPU time is 13.6 ms/s; a tick of 0.5 s doubles the rate.
    #[test]
    fn a_tick_delta_becomes_milliseconds_per_second() {
        let close = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9);
        assert!(close(ms_per_s(0.0136, Some(1_000_000)), 13.6));
        assert!(close(ms_per_s(0.0136, Some(500_000)), 27.2));
        assert!(close(ms_per_s(0.0, Some(1_000_000)), 0.0));
    }

    /// Not measurements: NaN, infinities, negative deltas, no period, and more than 1000 logical processors could use.
    #[test]
    fn absurd_deltas_are_not_rates() {
        for v in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -0.001,
            1e300,
            1e9,
        ] {
            assert_eq!(ms_per_s(v, Some(1_000_000)), None, "{v}");
        }
        assert_eq!(ms_per_s(0.01, None), None);
        assert_eq!(ms_per_s(0.01, Some(0)), None);
        assert_eq!(ms_per_s(0.01, Some(-5)), None);
    }

    /// The 95th percentile is the nearest rank: the 19th of 20 sorted values, the only one of one.
    #[test]
    fn the_p95_is_the_nearest_rank() {
        let (mean, p95) = mean_and_p95((1..=20).map(f64::from).collect()).expect("values");
        assert!((mean - 10.5).abs() < 1e-9);
        assert_eq!(p95, 19.0);
        assert_eq!(mean_and_p95(vec![7.0]), Some((7.0, 7.0)));
        assert_eq!(mean_and_p95(vec![]), None);
        assert_eq!(mean_and_p95(vec![f64::NAN]), None);
    }

    /// 13.6 ms/s is 1.36 % of one core and 0.0425 % of 32 logical processors; no processor count counts as one.
    #[test]
    fn shares_follow_from_the_rate() {
        assert!((core_share(13.6) - 1.36).abs() < 1e-9);
        assert!((cpu_share(13.6, 32) - 0.0425).abs() < 1e-9);
        assert_eq!(cpu_share(13.6, 0), core_share(13.6));
    }

    fn items(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    /// X3D-PLACEMENT: the L3 facts read "L3 cache, CCD 0 (V-Cache)" and "96 MiB" in the CPU group, with the V-Cache
    /// CCD taken from the sizes; the raw bytes stay in the hover text.
    #[test]
    fn the_l3_facts_are_shown_in_mib_with_the_v_cache_ccd_marked() {
        let groups = inventory_groups(
            &FormatProfile::en_us(),
            &items(&[
                ("cpu.pkg0.ccd0.l3_bytes", "33554432"),
                ("cpu.pkg0.ccd1.l3_bytes", "100663296"),
            ]),
        );
        let (group, rows) = groups.first().expect("a group");
        assert_eq!(*group, "CPU");
        let shown: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.label.as_str(), r.text.as_str()))
            .collect();
        let sp = crate::ui::format::UNIT_SPACE;
        assert_eq!(
            shown,
            [
                ("L3 cache, CCD 0", format!("32{sp}MiB").as_str()),
                ("L3 cache, CCD 1 (V-Cache)", format!("96{sp}MiB").as_str())
            ]
        );
        assert_eq!(rows[1].raw, ["cpu.pkg0.ccd1.l3_bytes = 100663296"]);
        let p = FormatProfile::en_us();
        assert_eq!(l3_size(&p, "1536"), "1 KiB");
        assert_eq!(l3_size(&p, "1572864"), format!("1.5{sp}MiB"));
        assert_eq!(l3_size(&p, "n/a"), "n/a");
        assert_eq!(
            cpu_fact_label(
                "cpu.pkg1.ccd0.l3_bytes",
                &crate::ui::cpu_view::CpuFacts::default(),
                Some(0)
            )
            .as_deref(),
            Some("L3 cache, package 1 CCD 0")
        );
    }

    /// Bug class BC-2852 (LV-06): a core group's L2 size is one core's, or an E-core cluster's shared L2, so its
    /// label says so ("L2 cache, CCD 0 (V-Cache): 1 MiB" read as the CCD's L2 beside its 96 MiB L3, while the CCD has
    /// 8 MiB of L2); the L3 beside it is the group's and keeps its label.
    #[test]
    fn the_l2_size_of_a_core_group_is_labelled_per_core_or_per_cluster() {
        let amd = crate::ui::cpu_view::CpuFacts::from_items([
            ("cpu.vendor", "AuthenticAMD"),
            ("cpu.pkg0.ccd0.kind", "ccd"),
            ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
            ("cpu.pkg0.ccd1.kind", "ccd"),
            ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
        ]);
        let label = |facts, key| cpu_fact_label(key, facts, None);
        assert_eq!(
            label(&amd, "cpu.pkg0.ccd0.l2_bytes").as_deref(),
            Some("L2 cache per core, CCD 0 (V-Cache)")
        );
        assert_eq!(
            label(&amd, "cpu.pkg0.ccd0.l3_bytes").as_deref(),
            Some("L3 cache, CCD 0 (V-Cache)")
        );
        let hybrid = crate::ui::cpu_view::CpuFacts::from_items([
            ("cpu.vendor", "GenuineIntel"),
            ("cpu.hybrid", "yes"),
            ("cpu.pkg0.ccd0.kind", "p_cores"),
            ("cpu.pkg0.ccd1.kind", "e_cluster"),
        ]);
        let p = label(&hybrid, "cpu.pkg0.ccd0.l2_bytes").unwrap_or_default();
        let e = label(&hybrid, "cpu.pkg0.ccd1.l2_bytes").unwrap_or_default();
        assert!(p.starts_with("L2 cache per core, "), "{p}");
        assert!(e.starts_with("L2 cache per cluster, "), "{e}");
    }

    /// BC-1035: the sizes and voltages the inventory rows rewrite follow the profile's number style (a decimal
    /// comma for this user, a point for en-US), never a hard-coded point.
    #[test]
    fn rewritten_inventory_values_follow_the_number_style() {
        let sp = crate::ui::format::UNIT_SPACE;
        let comma = FormatProfile::user_custom();
        let point = FormatProfile::en_us();
        for (profile, size, volts, l3) in [
            (&comma, "15,8", "1,10", "1,5"),
            (&point, "15.8", "1.10", "1.5"),
        ] {
            assert_eq!(
                shown_value(profile, "gpu.0.vram", "", "16188.5 MiB").as_deref(),
                Some(format!("{size}{sp}GiB").as_str())
            );
            assert_eq!(
                shown_value(profile, "cpu.vsoc", "", "1100 mV").as_deref(),
                Some(format!("{volts}{sp}V").as_str())
            );
            assert_eq!(
                shown_value(profile, "cpu.pkg0.ccd0.l3_bytes", "", "1572864").as_deref(),
                Some(format!("{l3}{sp}MiB").as_str())
            );
        }
        // Values that are not numbers, or not large enough, are left as they came; an infinite one never panics.
        assert_eq!(
            shown_value(&comma, "gpu.0.vram", "", "512 MiB").as_deref(),
            Some(format!("512{sp}MiB").as_str())
        );
        assert_eq!(
            shown_value(&comma, "gpu.0.vram", "", "n/a MiB").as_deref(),
            Some("n/a MiB")
        );
        assert!(shown_value(&comma, "gpu.0.vram", "", "inf MiB").is_some());
    }

    /// The keys the collector and the agent write (`perfy_collect::inventory`,
    /// `perfy_collector::agent_hub::merge_facts`), with instance 0 of the indexed ones; kept by hand.
    const WRITTEN_KEYS: &[&str] = &[
        "bios.vendor",
        "bios.version",
        "bios.date",
        "system.manufacturer",
        "system.product",
        "system.sku",
        "board.manufacturer",
        "board.product",
        "smbios.error",
        "oemtool.dell.dcu",
        "oemtool.error",
        "oemtool.service_error",
        "cpu.name",
        "cpu.microcode",
        "cpu.vendor",
        "cpu.model",
        "cpu.hybrid",
        "microcode.error",
        "x3d.service",
        "x3d.service_start",
        "x3d.driver",
        "x3d.driver_state",
        "x3d.error",
        "memory.slots",
        "memory.count",
        "memory.slot.0.locator",
        "memory.0.configured_speed",
        "memory.0.locator",
        "memory.0.bank",
        "memory.0.type",
        "memory.0.size",
        "memory.0.speed",
        "memory.0.configured_voltage",
        "memory.0.part_number",
        "pagefile.mode",
        "pagefile.config",
        "pagefile.files",
        "pagefile.error",
        "display.count",
        "display.0.monitor",
        "display.0.vertical_range",
        "display.0.mode",
        "display.0.refresh_rates",
        "display.0.vrr",
        "display.error",
        "gpu.count",
        "gpu.0.resizable_bar",
        "gpu.0.device",
        "gpu.0.vram",
        "gpu.0.bar_max",
        "gpu.0.kind",
        "gpu.0.name",
        "gpu.error",
        "disk.count",
        "disk.0.model",
        "disk.0.class",
        "disk.0.bus",
        "disk.0.volumes",
        "disk.0.system",
        "net.count",
        "net.0.alias",
        "net.0.entity",
        "net.error",
        "power.plan",
        "power.plan_guid",
        "power.error",
        "vbs.state",
        "hvci.state",
        "vbs.error",
        "wsl.config",
        "path.entries",
        "path.writable",
        "path.service_writable",
        "path.missing",
        "path.000.dir",
        "path.000.acl",
        "path.000.parent",
        "path.000.parent_acl",
        "path.error",
        "game_mode",
        "game_bar",
        "bitlocker.c",
        "not_available.game_mode",
        "not_available.bitlocker",
    ];

    /// LUI-29 (BC-262, class of `model::tests::labels_name_catalogue_metrics`): every key the collector and the
    /// agent write ([`WRITTEN_KEYS`]) is named in words (no underscore, a capital first letter, instances numbered
    /// from 1) and belongs to a group other than "Other".
    #[test]
    fn every_inventory_key_the_collector_writes_is_named_and_grouped() {
        for &key in WRITTEN_KEYS {
            let name = inventory_key_name(key);
            assert!(
                name.chars().next().is_some_and(char::is_uppercase) && !name.contains('_'),
                "{key}: {name}"
            );
            assert!(
                !name.contains(" 0 "),
                "{key}: instances count from 1: {name}"
            );
            assert_ne!(group_of(key), "Other", "{key}");
        }
        // BC-3041 (review m2): an adapter of a change is its inventory slot, not the catalogue's adapter 1.
        assert_eq!(
            inventory_key_name("net.0.alias"),
            "Network adapter in inventory slot 1 alias"
        );
        assert_eq!(inventory_key_name("bitlocker.d"), "BitLocker D:");
        assert_eq!(inventory_key_name("gpu.error"), "GPU error");
    }

    /// Item 402 (TC-A5, the class of REL-F25): every inventory key the Advice reads (the literals of its `get`, `need`
    /// and `note` calls and of its `..._key = format!(..)` bindings, outside its tests) is one of [`WRITTEN_KEYS`]: a
    /// rule branch that waits for a key nothing writes is reached only by tests that feed the key by hand. A `{..}`
    /// placeholder matches any instance.
    #[test]
    fn every_inventory_key_the_advice_reads_is_written() {
        // REL-F25 (W6-F05): read, and written by nothing yet; an entry leaves with its fix.
        const NOT_WRITTEN: [&str; 2] = ["power.mode", "disk.{i}.nand"];
        let written = |key: &str| {
            let read: Vec<&str> = key.split('.').collect();
            WRITTEN_KEYS.iter().any(|w| {
                let w: Vec<&str> = w.split('.').collect();
                w.len() == read.len()
                    && read
                        .iter()
                        .zip(&w)
                        .all(|(r, w)| r == w || r.starts_with('{'))
            })
        };
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../perfy-analyze/src/advice");
        let mut read = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(dir)
            .expect("the Advice sources")
            .flatten()
        {
            let file = entry.file_name().to_string_lossy().into_owned();
            if !file.ends_with(".rs") || file.ends_with("_tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(entry.path()).expect("an Advice source");
            let code = text.split("#[cfg(test)]").next().unwrap_or_default();
            for marker in ["get(", "need(", "note(", "key = format!("] {
                for (at, _) in code.match_indices(marker) {
                    let rest = code.get(at + marker.len()..).unwrap_or_default();
                    let rest = rest.strip_prefix("&format!(").unwrap_or(rest);
                    let Some(key) = rest.strip_prefix('"').and_then(|r| r.split('"').next()) else {
                        continue;
                    };
                    let shaped = key.contains(['.', '_'])
                        && key.chars().all(|c| {
                            c.is_ascii_lowercase() || c.is_ascii_digit() || "._{}".contains(c)
                        });
                    if shaped {
                        read.insert(key.to_owned());
                    }
                }
            }
        }
        let unwritten: Vec<&String> = read
            .iter()
            .filter(|k| !written(k) && !NOT_WRITTEN.contains(&k.as_str()))
            .collect();
        assert_eq!(
            unwritten,
            Vec::<&String>::new(),
            "read by the Advice, written by nothing"
        );
        for key in NOT_WRITTEN {
            assert!(read.contains(key) && !written(key), "{key}: stale entry");
        }
    }

    #[test]
    fn the_oem_update_tools_are_named_and_shown_with_the_bios() {
        assert_eq!(
            inventory_key_name("oemtool.dell.dcu"),
            "Dell Command | Update"
        );
        assert_eq!(
            inventory_key_name("oemtool.lenovo.vantage"),
            "Lenovo Vantage Service"
        );
        assert_eq!(group_of("oemtool.hp.hpsa"), "BIOS and board");
    }

    /// BC-2752: the kind fact of a core group reads "P-cores" on Intel and "faster cores" on an AMD part with compact
    /// cores in two efficiency classes; the group is named neutrally there.
    #[test]
    fn the_core_group_kind_is_worded_by_the_vendor() {
        let kinds = |vendor: &str| {
            let groups = inventory_groups(
                &FormatProfile::en_us(),
                &items(&[
                    ("cpu.vendor", vendor),
                    ("cpu.pkg0.ccd0.kind", "p_cores"),
                    ("cpu.pkg0.ccd1.kind", "e_cluster"),
                ]),
            );
            let mut rows: Vec<(String, String)> = groups
                .iter()
                .flat_map(|(_, rows)| rows)
                .filter(|r| r.label.starts_with("Core group kind"))
                .map(|r| (r.label.clone(), r.text.clone()))
                .collect();
            rows.sort();
            rows
        };
        let amd = kinds("AuthenticAMD");
        assert_eq!(
            amd,
            [
                (
                    "Core group kind, Core group 0".to_owned(),
                    "faster cores".to_owned()
                ),
                (
                    "Core group kind, Core group 1".to_owned(),
                    "slower cores".to_owned()
                ),
            ]
        );
        let intel = kinds("GenuineIntel");
        assert_eq!(
            intel,
            [
                (
                    "Core group kind, E-cores 1".to_owned(),
                    "E-core cluster".to_owned()
                ),
                ("Core group kind, P-cores".to_owned(), "P-cores".to_owned()),
            ]
        );
    }

    /// LE-11: the last-known names the service appends (`gone.*`) are no inventory rows.
    #[test]
    fn last_known_names_are_no_inventory_rows() {
        let groups = inventory_groups(
            &FormatProfile::en_us(),
            &items(&[
                ("bios.vendor", "Vendor"),
                ("gone.gpu.0.device", "1002:13C0"),
                ("gone.gpu.0.name", "AMD Radeon 780M Graphics"),
            ]),
        );
        let rows: Vec<&InventoryRow> = groups.iter().flat_map(|(_, rows)| rows).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
    }

    /// LC-19: the page file's mode, setting and files are one row "Page file", in words, whatever its mode; the keys
    /// stay in the row's hover text.
    #[test]
    fn the_page_file_is_one_row() {
        let row = |list: &[(&str, &str)]| {
            let groups = inventory_groups(&FormatProfile::en_us(), &items(list));
            let rows: Vec<&InventoryRow> = groups.iter().flat_map(|(_, rows)| rows).collect();
            assert_eq!(rows.len(), 1, "{rows:?}");
            (
                rows[0].label.clone(),
                rows[0].text.clone(),
                rows[0].raw.len(),
            )
        };
        let nb = '\u{a0}';
        assert_eq!(
            row(&[
                ("pagefile.mode", "custom"),
                ("pagefile.config", "D:\\pagefile.sys 4096 8192"),
                ("pagefile.files", "D:\\pagefile.sys"),
            ]),
            (
                "Page file".to_owned(),
                format!(
                    "custom size: D:\\pagefile.sys 4,096 to 8,192{nb}MB; in use: D:\\pagefile.sys"
                ),
                3
            )
        );
        assert_eq!(
            row(&[
                ("pagefile.mode", "system managed"),
                (
                    "pagefile.config",
                    "C:\\pagefile.sys 0 0; E:\\pagefile.sys 0 0"
                ),
            ])
            .1,
            "size managed by Windows: C:\\pagefile.sys, E:\\pagefile.sys"
        );
        assert_eq!(row(&[("pagefile.mode", "none")]).1, "none");
        assert_eq!(
            row(&[("pagefile.config", "?:\\pagefile.sys")]),
            (
                "Page file".to_owned(),
                "managed by Windows on all drives".to_owned(),
                1
            )
        );
    }

    /// LB-13: the disks are numbered and listed by their first drive letter (the collector lists them E:, D:, C:);
    /// a disk without a letter comes after them, and the received keys stay in the hover text.
    #[test]
    fn disks_are_numbered_by_their_first_drive_letter() {
        let groups = inventory_groups(
            &FormatProfile::en_us(),
            &items(&[
                ("disk.0.model", "Stick"),
                ("disk.0.volumes", "E:"),
                ("disk.1.model", "Raw"),
                ("disk.2.model", "Archive"),
                ("disk.2.volumes", "D: F:"),
                ("disk.3.model", "System"),
                ("disk.3.volumes", "c:"),
            ]),
        );
        let disks: Vec<(String, String)> = groups
            .iter()
            .flat_map(|(_, rows)| rows)
            .filter(|r| r.label.starts_with("Disk "))
            .map(|r| (r.label.clone(), r.text.clone()))
            .collect();
        let row = |label: &str, text: &str| (label.to_owned(), text.to_owned());
        assert_eq!(
            disks,
            [
                row("Disk 1", "System, volumes c:"),
                row("Disk 2", "Archive, volumes D: F:"),
                row("Disk 3", "Stick, volumes E:"),
                row("Disk 4", "Raw"),
            ]
        );
        let first = groups
            .iter()
            .flat_map(|(_, rows)| rows)
            .find(|r| r.label == "Disk 1")
            .expect("disk 1");
        assert!(first.raw.contains(&"disk.3.model = System".to_owned()));
    }

    /// The labels of the rows of `group` in `groups`.
    fn labels_in<'g>(groups: &'g [(&'static str, Vec<InventoryRow>)], group: &str) -> Vec<&'g str> {
        groups
            .iter()
            .filter(|(g, _)| *g == group)
            .flat_map(|(_, rows)| rows.iter().map(|r| r.label.as_str()))
            .collect()
    }

    /// DEC-168 (#123): with a battery the battery facts are a Battery group, between Network and Other; the
    /// chassis, the lid and Modern Standby stay with the board and the OS.
    #[test]
    fn the_battery_facts_are_a_group_of_their_own_on_a_computer_with_a_battery() {
        let groups = inventory_groups(
            &FormatProfile::en_us(),
            &items(&[
                ("battery.count", "1"),
                ("battery.0.name", "Laptop battery"),
                ("battery.0.design", "72.0 Wh"),
                ("battery.error", "one interface not read"),
                ("net.count", "1"),
                ("system.chassis", "notebook"),
                ("sleep.modern_standby", "yes"),
                ("future.key", "x"),
            ]),
        );
        let names: Vec<&str> = groups.iter().map(|(g, _)| *g).collect();
        assert_eq!(
            names,
            ["BIOS and board", "Network", "OS", "Battery", "Other"]
        );
        assert_eq!(
            labels_in(&groups, "Battery"),
            ["Battery 1", "Batteries", "Battery error"]
        );
        assert_eq!(labels_in(&groups, "Other"), ["Future key"]);
    }

    /// DEC-168: without a battery count above 0 (absent, 0, negative, not a number, markup, beyond u64) the battery
    /// facts stay in Other, none is lost and no Battery group exists.
    #[test]
    fn without_a_battery_the_battery_facts_stay_in_other() {
        for count in [
            None,
            Some("0"),
            Some("-1"),
            Some("NaN"),
            Some("1.5"),
            Some("<b>2</b>"),
            Some("99999999999999999999999"),
            Some(""),
        ] {
            let mut list = vec![
                ("battery.0.name", "Laptop battery"),
                ("battery.error", "timed out"),
            ];
            if let Some(c) = count {
                list.push(("battery.count", c));
            }
            let all = items(&list);
            assert!(!has_battery(&all), "{count:?}");
            let groups = inventory_groups(&FormatProfile::en_us(), &all);
            assert!(groups.iter().all(|(g, _)| *g != BATTERY_GROUP), "{count:?}");
            let other = labels_in(&groups, "Other");
            assert_eq!(other.len(), list.len(), "{count:?}: {other:?}");
        }
        assert!(has_battery(&items(&[("battery.count", " 2 ")])));
    }

    /// Item 225: a battery the power manager reports while the battery driver gives nothing (no count) still makes
    /// a Battery group, which says where the readings come from; a refused battery's row says so.
    #[test]
    fn a_battery_known_only_to_the_power_manager_still_has_its_group() {
        let list = items(&[
            ("battery.source", "power manager"),
            ("battery.error", "CreateFileW failed: win32 0x00000005"),
            ("battery.0.name", "Fixture 3-cell"),
            ("battery.0.kind", "unreported"),
            (
                "battery.0.refused",
                "DeviceIoControl failed: win32 0x00000001",
            ),
        ]);
        assert!(has_battery(&list));
        assert!(!has_battery(&items(&[("battery.source", "  ")])));
        let groups = inventory_groups(&FormatProfile::en_us(), &list);
        let battery: Vec<String> = groups
            .iter()
            .filter(|(g, _)| *g == BATTERY_GROUP)
            .flat_map(|(_, rows)| rows.iter().map(|r| format!("{}: {}", r.label, r.text)))
            .collect();
        assert_eq!(
            battery,
            [
                "Battery 1: Fixture 3-cell, kind not reported by the driver, information refused: \
                 DeviceIoControl failed: win32 0x00000001",
                "Battery error: CreateFileW failed: win32 0x00000005",
                "Battery information from: the power manager only: charge, energy and rate, no capacities",
            ]
        );
    }

    /// Item 456 (review 447, D-02): the chassis codes the inventory stores read in words; another code is shown as
    /// it is.
    #[test]
    fn the_common_chassis_codes_are_shown_in_words() {
        let shown = |value: &str| {
            shown_value(&FormatProfile::en_us(), "system.chassis", "", value).unwrap_or_default()
        };
        assert_eq!(
            [
                "type 0x04",
                "type 0x06",
                "type 0x07",
                "type 0x08",
                "type 0x0B",
                "type 0x0E",
                "type 0x11",
                "desktop",
            ]
            .map(shown),
            [
                "low-profile desktop",
                "mini-tower desktop",
                "tower desktop",
                "portable",
                "hand-held",
                "sub-notebook",
                "type 0x11",
                "desktop",
            ]
        );
    }

    /// Item 222: the agent's `.wslconfig` states read in words; the fingerprint itself is never shown.
    #[test]
    fn the_wsl_configuration_is_shown_in_words() {
        let shown = |value: &str| shown_value(&FormatProfile::en_us(), "wsl.config", "", value);
        assert_eq!(
            [shown("absent"), shown("sha256:00ff"), shown("not checked")],
            [
                Some("no .wslconfig file (WSL's defaults)".to_owned()),
                Some(
                    ".wslconfig present (Perfy keeps its fingerprint to notice changes)".to_owned()
                ),
                Some("not checked".to_owned()),
            ]
        );
    }

    /// Item 395: the agent's Xbox Game Bar state reads in words; another value is shown as it is.
    #[test]
    fn the_xbox_game_bar_is_shown_in_words() {
        let shown = |value: &str| shown_value(&FormatProfile::en_us(), "game_bar", "", value);
        assert_eq!(
            [
                shown("present"),
                shown("absent"),
                shown("unknown"),
                shown("other")
            ],
            [
                Some("installed".to_owned()),
                Some("not installed".to_owned()),
                Some("not known: Perfy's agent could not read it".to_owned()),
                Some("other".to_owned()),
            ]
        );
    }

    /// UIR-41, UIF-66: rated and configured memory speeds on one row, rows grouped by component in a fixed order.
    #[test]
    fn the_inventory_is_grouped_and_pairs_rated_and_configured_speeds() {
        let groups = inventory_groups(
            &FormatProfile::en_us(),
            &items(&[
                ("wsl.config", "absent"),
                ("memory.0.speed", "6000 MT/s"),
                ("memory.0.configured_speed", "4800 MT/s"),
                ("memory.0.size", "32 GiB"),
                ("memory.0.locator", "DIMMA2"),
                ("memory.count", "2"),
                ("bios.version", "1.B0"),
                ("gpu.0.device", "1002:7550"),
                ("gpu.0.vram", "16 GiB"),
                ("future.key", "x"),
            ]),
        );
        let names: Vec<&str> = groups.iter().map(|(g, _)| *g).collect();
        assert_eq!(names, ["BIOS and board", "Memory", "GPU", "OS", "Other"]);
        let memory = &groups[1].1;
        let module = memory
            .iter()
            .find(|r| r.label == "Memory module 1")
            .expect("module row");
        assert_eq!(
            module.text,
            "DIMMA2, 32\u{a0}GiB, JEDEC 6000\u{a0}MT/s, configured 4800\u{a0}MT/s"
        );
        assert!(
            module
                .raw
                .contains(&"memory.0.speed = 6000 MT/s".to_owned())
        );
        assert!(memory.iter().any(|r| r.label == "Modules" && r.text == "2"));
        let gpu = &groups[2].1[0];
        assert_eq!(
            (gpu.label.as_str(), gpu.text.as_str()),
            ("GPU 1", "16\u{a0}GiB")
        );
        assert!(
            gpu.raw.contains(&"gpu.0.device = 1002:7550".to_owned()),
            "the PCI id stays in the hover text"
        );
        assert_eq!(groups[0].1[0].label, "BIOS version");
        assert_eq!(groups[4].1[0].label, "Future key");
    }

    #[test]
    fn values_are_escaped() {
        let groups = inventory_groups(
            &FormatProfile::en_us(),
            &items(&[("bios.vendor", "A\u{202e}B")]),
        );
        assert_eq!(groups[0].1[0].text, "A\\u{202e}B");
    }

    /// The Network group's rows as (label, text, first raw line).
    fn adapter_rows(adapters: &[String], list: &[(&str, &str)]) -> Vec<(String, String, String)> {
        inventory_groups_with(&FormatProfile::en_us(), &items(list), adapters)
            .into_iter()
            .find(|(g, _)| *g == "Network")
            .map(|(_, rows)| {
                rows.into_iter()
                    .filter(|r| r.label.starts_with("Network adapter "))
                    .map(|r| (r.label, r.text, r.raw.first().cloned().unwrap_or_default()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// BC-3041 (review m4): two inventory slots with one entity value, in any case, are two rows: the first slot takes
    /// the adapter's catalogue place, the second comes after the catalogue's adapters; they shared one place, so their
    /// rows merged into one row with both slots' facts.
    #[test]
    fn two_slots_of_one_adapter_keep_two_rows() {
        let wifi = "net/{65616a6e-0000-0000-0000-000000000000}";
        let list = [
            ("net.0.entity", wifi),
            ("net.0.alias", "Wi-Fi"),
            ("net.1.entity", "NET/{65616A6E-0000-0000-0000-000000000000}"),
            ("net.1.alias", "Wi-Fi again"),
        ];
        let rows = adapter_rows(&[wifi.to_owned()], &list);
        let shown: Vec<(&str, &str)> = rows
            .iter()
            .map(|(l, t, _)| (l.as_str(), t.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Network adapter 1", "Wi-Fi"),
                ("Network adapter 2", "Wi-Fi again")
            ]
        );
    }

    /// DEC-218 (BC-3040): an adapter's row keeps its keys in the hover text and writes its identifier in words, never
    /// a digit of its GUID ("net.0.entity = net/{65616a6e…}" before). BC-3041: the rows are numbered by the
    /// adapters' places among the catalogue's adapters, as their live values and every other page number them; the
    /// inventory's order (by GUID) gave the Wi-Fi adapter the number its live values gave the other adapter. Adapters
    /// the catalogue does not hold come after, in the inventory's order; without a catalogue, the inventory's order.
    #[test]
    fn adapter_rows_follow_the_catalogue_and_show_no_identifier() {
        let wifi = "net/{65616a6e-0000-0000-0000-000000000000}";
        let unnamed = "net/{9b8c7d6e-0000-0000-0000-000000000000}";
        let spare = "net/{c0ffee00-0000-0000-0000-000000000000}";
        let list = [
            ("net.count", "3"),
            ("net.0.entity", wifi),
            ("net.0.alias", "Wi-Fi"),
            ("net.1.entity", unnamed),
            ("net.2.entity", spare),
            ("net.2.alias", "VPN"),
        ];
        let catalogue = [unnamed, "net/{dead0000-0000-0000-0000-000000000000}", wifi]
            .map(str::to_owned)
            .to_vec();
        let rows = adapter_rows(&catalogue, &list);
        let shown: Vec<(&str, &str, &str)> = rows
            .iter()
            .map(|(l, t, r)| (l.as_str(), t.as_str(), r.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "Network adapter 1",
                    "",
                    "net.1.entity = (interface identifier)"
                ),
                (
                    "Network adapter 3",
                    "Wi-Fi",
                    "net.0.entity = (interface identifier)"
                ),
                (
                    "Network adapter 4",
                    "VPN",
                    "net.2.entity = (interface identifier)"
                ),
            ]
        );
        let bare = adapter_rows(&[], &list);
        let labels: Vec<(&str, &str)> = bare
            .iter()
            .map(|(l, t, _)| (l.as_str(), t.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("Network adapter 1", "Wi-Fi"),
                ("Network adapter 2", ""),
                ("Network adapter 3", "VPN")
            ]
        );
        for (_, _, raw) in rows.iter().chain(&bare) {
            for digits in ["65616a6e", "9b8c7d6e", "c0ffee00", "net/"] {
                assert!(!raw.contains(digits), "{raw}");
            }
        }
    }
}
