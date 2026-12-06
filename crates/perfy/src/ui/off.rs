//! Sources switched off (DEC-166, docs/design/ui.md §3.8, BC-2750): the words the window uses for a source in the
//! Off standing ([`crate::ui::tone::Standing::Off`]), once per surface. A safety stop (the broker switched PawnIO
//! or the Ryzen Master SDK off after a side effect) names what is lost, why, and the one command that turns it back
//! on (an administrator deletes the broker's mark; the broker reads it again every 60 s); a stop whose mark the
//! broker could not write (`StopNotRecorded`, DEC-173) has no command and says that the broker tries again and what
//! ends it; a source turned off in the configuration says so. The broker's detail is shown verbatim, sanitized; the
//! window never parses it.
//!
//! Every function answers for any source id, status and model (AGENTS.md §15): an unknown source is named by its
//! id and has no command.

use crate::ui::app::App;
use crate::ui::model::Model;
use crate::ui::source_names;
use crate::ui::tone::{self, Standing, Tone};
use crate::ui::widgets;
use eframe::egui;
use perfy_model::status::{ReasonCode, SourceStatus};
use std::collections::BTreeSet;

/// A broker source with a safety stop: what the user calls it and the registry value that holds the stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    id: &'static str,
    /// The thing switched off, in a sentence: "PawnIO", "the Ryzen Master SDK".
    short: &'static str,
    /// The title of Now's notice, plural: "Board sensors".
    title: &'static str,
    /// Whether the source's display name is plural ("Board sensors (PawnIO) are off").
    name_plural: bool,
    /// The value under `HKLM\SOFTWARE\Perfy` the broker writes when it switches the source off.
    value: &'static str,
}

/// The broker's sources (`perfy-broker` `supervisor::names`).
const KNOWN: [Known; 2] = [
    Known {
        id: "pawnio",
        short: "PawnIO",
        title: "Board sensors",
        name_plural: true,
        value: "PawnioDisabled",
    },
    Known {
        id: "rmsdk",
        short: "the Ryzen Master SDK",
        title: "Ryzen Master SDK readings",
        name_plural: false,
        value: "RmsdkDisabled",
    },
];

fn known(id: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|k| k.id == id)
}

/// The text of the button that copies the command.
pub const COPY_COMMAND: &str = "Copy the command";

/// The line under the command.
pub const RUN_AS_ADMIN: &str = "Run it in a terminal opened with Run as administrator.";

/// The line after a copy of the command.
pub const COPIED: &str = "Copied the command to the clipboard.";

/// Now's button that opens Components at what Perfy reads through the source (DEC-212).
pub const HOW_TO: &str = "How to turn it back on";

/// Now's button that opens the row of a stop the broker could not record (DEC-173, review of #120 I-1): there is
/// nothing to turn back on yet, so the label promises no remedy.
pub const DETAILS: &str = "Details";

/// The label of Now's button that opens the source's row: [`DETAILS`] for a stop not recorded, else [`HOW_TO`].
pub fn open_label(status: &SourceStatus) -> &'static str {
    if tone::stop_not_recorded(status) {
        DETAILS
    } else {
        HOW_TO
    }
}

/// Now's button that hides the notice for this source and reason.
pub const DISMISS: &str = "Dismiss";

/// The prefix of the dismissal keys of Now's off notices (`ui.toml` `[support] dismissed`, beside the Hardware
/// support keys, which start with a component's key).
pub const DISMISS_PREFIX: &str = "off.";

/// How long the line that says a source is back stays, in microseconds of the service's clock.
pub const BACK_FOR_US: i64 = 5 * 60 * 1_000_000;

/// `text` with its first letter upper case.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// "a, b and c".
fn and_list(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The thing switched off, in a sentence: "PawnIO", "the Ryzen Master SDK", else the display name.
pub fn short(id: &str) -> String {
    known(id).map_or_else(|| source_names::display_name(id), |k| k.short.to_owned())
}

/// The registry value of the source's safety stop; `None` for a source without one.
pub fn value_name(id: &str) -> Option<&'static str> {
    known(id).map(|k| k.value)
}

/// The command that removes the safety stop: `reg.exe delete "HKLM\SOFTWARE\Perfy" /v PawnioDisabled /f`.
pub fn command(id: &str) -> Option<String> {
    value_name(id).map(|v| format!("reg.exe delete \"HKLM\\SOFTWARE\\Perfy\" /v {v} /f"))
}

/// The explanation of a safety stop on the source's rows of About's Sources table and Components.
pub fn stop_explanation(id: &str) -> String {
    let short = short(id);
    format!(
        "Perfy switched {short} off: while its helper started, Windows reported a change it could not rule out as \
         caused by {short}. Nothing is wrong with the hardware. To use it again, an administrator removes the mark; \
         Perfy resumes within a minute."
    )
}

/// The explanation of a safety stop the broker could not record (DEC-173, `StopNotRecorded`), instead of
/// [`stop_explanation`] and the command: its mark is not written, so there is nothing to delete; the broker writes
/// it again at every recheck (60 s), and once it holds the status is the recorded stop and the command shows.
pub fn not_recorded_explanation(id: &str) -> String {
    let short = short(id);
    let then = if command(id).is_some() {
        ", and the command that turns it back on appears here once it is recorded"
    } else {
        ""
    };
    format!(
        "Perfy switched {short} off: while its helper started, Windows reported a change it could not rule out as \
         caused by {short}. Nothing is wrong with the hardware. The stop could not be recorded yet, so there is no \
         command to run: Perfy tries to record it again about every minute{then}."
    )
}

/// What ends a stop the broker could not record (DEC-173, ADM-SR-01): the broker holds it in memory and writes the
/// mark once more when it stops; if that write fails too, the stop ends with the broker process and the next one
/// starts the helper again.
pub fn not_recorded_end(id: &str) -> String {
    format!(
        "If Perfy still cannot record the stop when Perfy's hardware sensors service stops (for example when Windows \
         restarts), the stop ends and Perfy tries {} again when the service starts.",
        short(id)
    )
}

/// The broker's or collector's detail of `status`, display-safe and bounded; empty when there is none.
pub fn detail(status: &SourceStatus) -> String {
    match status {
        SourceStatus::Degraded { detail, .. } | SourceStatus::Unavailable { detail, .. } => {
            perfy_model::sanitize::text(detail, perfy_model::sanitize::MAX_DETAIL)
        }
        SourceStatus::Ok | SourceStatus::Disabled { .. } => String::new(),
    }
}

/// What is lost while `id` is off, as the subject of "are not read": for PawnIO from the series the catalogue holds
/// ("CCD, DIMM and board temperatures, voltages and fans"; "CPU and board temperatures, ..." on Intel); else what the
/// source feeds; "Its readings" for a source this window does not know.
pub fn lost(model: &Model, id: &str) -> String {
    if id == "pawnio" {
        let has = |f: &dyn Fn(&str) -> bool| {
            model
                .series
                .values()
                .any(|s| s.desc.key.source.as_str() == id && f(s.metric()))
        };
        let ccd = has(&|m| m == "cpu.temp.ccd");
        let cpu = has(&|m| m.starts_with("cpu.") && m != "cpu.tctl" && m != "cpu.temp.ccd");
        let dimm = has(&|m| m == "mem.dimm.temp");
        let board = has(&|m| m.starts_with("board."));
        let mut temps: Vec<&str> = Vec::new();
        if ccd {
            temps.push("CCD");
        } else if cpu {
            temps.push("CPU");
        }
        if dimm {
            temps.push("DIMM");
        }
        if board {
            temps.push("board");
        }
        if !temps.is_empty() {
            let tail = if board {
                " temperatures, voltages and fans"
            } else {
                " temperatures"
            };
            return capitalised(&format!("{}{tail}", and_list(&temps)));
        }
    }
    let feeds = source_names::lookup(id).feeds;
    if feeds.is_empty() {
        "Its readings".to_owned()
    } else {
        feeds.to_owned()
    }
}

/// Now's notice of a safety stop: "Board sensors are off: Perfy switched PawnIO off after a safety check. CCD, DIMM
/// and board temperatures, voltages and fans are not read."; for a stop the broker could not record (DEC-173) the
/// first sentence ends "... after a safety check and could not record the stop yet."
pub fn notice_text(model: &Model, id: &str, status: &SourceStatus) -> String {
    let short = short(id);
    let lost = lost(model, id);
    let unrecorded = if tone::stop_not_recorded(status) {
        " and could not record the stop yet"
    } else {
        ""
    };
    match known(id) {
        Some(k) => format!(
            "{} are off: Perfy switched {short} off after a safety check{unrecorded}. {lost} are not read.",
            k.title
        ),
        None => format!(
            "{} is off: Perfy switched it off after a safety check{unrecorded}. {lost} are not read.",
            source_names::display_name(id)
        ),
    }
}

/// The accessible name of Now's notice of `id`: "pawnio off notice".
pub fn notice_name(id: &str) -> String {
    format!("{id} off notice")
}

/// The line on Now and About's Sources card after a source came back: "PawnIO is back: Perfy reads it again."
pub fn back_text(id: &str) -> String {
    format!("{} is back: Perfy reads it again.", capitalised(&short(id)))
}

/// The accessible name of the line of `id` that came back: "pawnio back".
pub fn back_name(id: &str) -> String {
    format!("{id} back")
}

/// The short state of a card line or a component line, after "<what>: ": "not read while PawnIO is off", "not read
/// while the Ryzen Master SDK is off".
pub fn short_state(id: &str) -> String {
    format!("not read while {} is off", short(id))
}

/// [`short_state`] as a sentence of its own, for a line without a "<what>: " before it: "Not read while PawnIO is
/// off."
pub fn short_sentence(id: &str) -> String {
    format!("{}.", capitalised(&short_state(id)))
}

/// Measurements' line about an off source whose series are charted: "Board sensors (PawnIO) are off: their series
/// have no data since Perfy switched PawnIO off."; for a source turned off in the configuration, "... while it is
/// turned off in the configuration."
pub fn history_text(id: &str, status: &SourceStatus) -> String {
    let name = source_names::display_name(id);
    let plural = known(id).is_some_and(|k| k.name_plural);
    let (is, its, it) = if plural {
        ("are", "their", "they are")
    } else {
        ("is", "its", "it is")
    };
    if tone::safety_stop(status) {
        format!(
            "{name} {is} off: {its} series have no data since Perfy switched {} off.",
            short(id)
        )
    } else {
        format!(
            "{name} {is} off: {its} series have no data while {it} turned off in the configuration."
        )
    }
}

/// The key that stores a dismissal of Now's notice of `id` for `reason`: `off.pawnio.13`. A new reason shows the
/// notice again.
pub fn dismiss_key(id: &str, reason: ReasonCode) -> String {
    format!("{DISMISS_PREFIX}{id}.{}", reason.code())
}

/// The sources in the Off standing, each once with its status as About shows it (`sensors::shown_sources`: a GPU
/// vendor switched off by its own part of the agent's merged GPU status, item 339), in the order of the status; none
/// before the first status.
pub fn off_sources(model: &Model) -> Vec<(String, SourceStatus)> {
    let Some(status) = &*model.status else {
        return Vec::new();
    };
    crate::ui::pages::sensors::shown_sources(&status.sources)
        .into_iter()
        .filter(|e| tone::standing(&e.status) == Standing::Off)
        .map(|e| (e.source.as_str().to_owned(), e.status))
        .collect()
}

/// The safety stops among [`off_sources`].
pub fn safety_stops(model: &Model) -> Vec<(String, SourceStatus)> {
    off_sources(model)
        .into_iter()
        .filter(|(_, st)| tone::safety_stop(st))
        .collect()
}

/// Whether `id` is in the Off standing now.
pub fn is_off(model: &Model, id: &str) -> bool {
    model
        .source_status(id)
        .is_some_and(|st| tone::standing(st) == Standing::Off)
}

/// A weak label with an accessible name and its text as value.
fn weak_line(ui: &mut egui::Ui, name: &str, text: &str) {
    let r = ui.add(egui::Label::new(egui::RichText::new(text).weak()).wrap());
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(text.to_owned());
        info
    });
}

/// Now's notices, under the Hardware support line while connected (DEC-166): one per safety stop the user did not
/// dismiss for its reason, with the attention dot, "How to turn it back on" (Components with the rows of the
/// components read through the source open at What Perfy reads, DEC-212) and Dismiss (kept in `ui.toml` beside the Hardware support keys); then the weak line of a source that came
/// back. A dismissal is forgotten once its source is no longer off for that reason, so a later stop shows again.
pub fn now_notices(ui: &mut egui::Ui, app: &mut App) {
    if !app.model.is_connected() {
        return;
    }
    let stops = safety_stops(&app.model);
    if app.model.status.is_some() {
        let current: BTreeSet<String> = stops
            .iter()
            .filter_map(|(id, st)| st.reason().map(|r| dismiss_key(id, r)))
            .collect();
        let before = app.view.support_dismissed.len();
        app.view
            .support_dismissed
            .retain(|k| !k.starts_with(DISMISS_PREFIX) || current.contains(k));
        if app.view.support_dismissed.len() != before {
            app.save_prefs();
        }
    }
    for (id, st) in &stops {
        let Some(reason) = st.reason() else {
            continue;
        };
        let key = dismiss_key(id, reason);
        if app.view.support_dismissed.contains(&key) {
            continue;
        }
        let text = notice_text(&app.model, id, st);
        let open_label = open_label(st);
        ui.add_space(4.0);
        // The text wraps beside the dot, and the buttons stand under it (BC-305), as the Hardware support line.
        ui.horizontal_top(|ui| {
            widgets::dot(ui, Tone::Attention.colour(ui));
            ui.vertical(|ui| {
                widgets::named_value(ui, &notice_name(id), &text, false);
                ui.horizontal(|ui| {
                    if ui
                        .button(open_label)
                        .on_hover_text("Opens Components at what Perfy reads through this source")
                        .clicked()
                    {
                        let ctx = ui.ctx().clone();
                        crate::ui::pages::components::reveal_source(&ctx, app, id);
                    }
                    if ui
                        .button(DISMISS)
                        .on_hover_text(
                            "Hides this notice until the source is off for another reason",
                        )
                        .clicked()
                    {
                        app.view.support_dismissed.insert(key.clone());
                        app.save_prefs();
                    }
                });
            });
        });
    }
    back_lines(ui, &app.model);
}

/// The weak line of each source that came back from a safety stop in the last minutes ([`BACK_FOR_US`]).
pub fn back_lines(ui: &mut egui::Ui, model: &Model) {
    for id in model.recently_back() {
        ui.add_space(4.0);
        weak_line(ui, &back_name(id), &back_text(id));
    }
}

/// The accessible name of Measurements' line about off source `id`: "pawnio off in Measurements".
pub fn history_name(id: &str) -> String {
    format!("{id} off in Measurements")
}

/// Measurements' lines (DEC-166): one weak line per off source with a series among `charted`, whatever the number
/// of its series; the legend keeps its "no data" per series.
pub fn history_lines(
    ui: &mut egui::Ui,
    model: &Model,
    charted: &[perfy_model::identity::SeriesId],
) {
    for (id, status) in off_sources(model) {
        let shown = charted.iter().any(|s| {
            model
                .series
                .get(s)
                .is_some_and(|info| info.desc.key.source.as_str() == id)
        });
        if shown {
            weak_line(ui, &history_name(&id), &history_text(&id, &status));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_names_the_value_of_each_broker_source() {
        assert_eq!(
            command("pawnio").as_deref(),
            Some(r#"reg.exe delete "HKLM\SOFTWARE\Perfy" /v PawnioDisabled /f"#)
        );
        assert_eq!(
            command("rmsdk").as_deref(),
            Some(r#"reg.exe delete "HKLM\SOFTWARE\Perfy" /v RmsdkDisabled /f"#)
        );
        assert_eq!(command("adlx"), None);
        assert_eq!(command(""), None);
    }

    #[test]
    fn the_explanation_names_the_source_and_says_nothing_is_wrong() {
        assert_eq!(
            stop_explanation("pawnio"),
            "Perfy switched PawnIO off: while its helper started, Windows reported a change it could not rule out \
             as caused by PawnIO. Nothing is wrong with the hardware. To use it again, an administrator removes the \
             mark; Perfy resumes within a minute."
        );
        assert!(stop_explanation("rmsdk").starts_with("Perfy switched the Ryzen Master SDK off: "));
        assert!(stop_explanation("future").starts_with("Perfy switched future off: "));
    }

    /// DEC-173 (OFF-EDGE, #120): a stop the broker could not record says so, that Perfy tries again about every
    /// minute (the broker's recheck, 60 s) and what ends it (ADM-SR-01), and promises the command only for a source
    /// with a known mark.
    #[test]
    fn a_stop_not_recorded_says_why_there_is_no_command_and_what_ends_it() {
        assert_eq!(
            not_recorded_explanation("pawnio"),
            "Perfy switched PawnIO off: while its helper started, Windows reported a change it could not rule out \
             as caused by PawnIO. Nothing is wrong with the hardware. The stop could not be recorded yet, so there \
             is no command to run: Perfy tries to record it again about every minute, and the command that turns \
             it back on appears here once it is recorded."
        );
        assert_eq!(
            not_recorded_end("rmsdk"),
            "If Perfy still cannot record the stop when Perfy's hardware sensors service stops (for example when Windows \
             restarts), the stop ends and Perfy tries the Ryzen Master SDK again when the service starts."
        );
        assert!(
            !not_recorded_explanation("future").contains("command that turns"),
            "{}",
            not_recorded_explanation("future")
        );
        let supervisor = include_str!("../../../perfy-broker/src/broker/supervisor.rs");
        assert!(supervisor.contains("recheck: Duration::from_secs(60)"));
    }

    #[test]
    fn the_lines_of_any_source_are_sentences() {
        let stop = SourceStatus::Unavailable {
            reason: ReasonCode::UnexpectedSideEffect,
            detail: String::new(),
        };
        let config = SourceStatus::Disabled {
            reason: ReasonCode::DisabledByConfig,
        };
        let unrecorded = SourceStatus::Unavailable {
            reason: ReasonCode::StopNotRecorded,
            detail: String::new(),
        };
        let model = Model::default();
        for id in ["pawnio", "rmsdk", "adlx", "future", "", "\u{202e}x"] {
            for text in [
                stop_explanation(id),
                not_recorded_explanation(id),
                not_recorded_end(id),
                notice_text(&model, id, &stop),
                notice_text(&model, id, &unrecorded),
                back_text(id),
                history_text(id, &stop),
                history_text(id, &unrecorded),
                history_text(id, &config),
            ] {
                assert!(text.ends_with('.'), "{text}");
                assert!(!text.contains("UnexpectedSideEffect"), "{text}");
                assert!(!text.contains("StopNotRecorded"), "{text}");
            }
        }
        assert_eq!(
            back_text("rmsdk"),
            "The Ryzen Master SDK is back: Perfy reads it again."
        );
        assert_eq!(
            history_text("pawnio", &stop),
            "Board sensors (PawnIO) are off: their series have no data since Perfy switched PawnIO off."
        );
    }

    /// The short lines name the source by its short name, without nested parentheses.
    #[test]
    fn the_short_lines_name_what_is_off() {
        assert_eq!(short_state("pawnio"), "not read while PawnIO is off");
        assert_eq!(
            short_state("rmsdk"),
            "not read while the Ryzen Master SDK is off"
        );
        assert_eq!(short_sentence("pawnio"), "Not read while PawnIO is off.");
        assert_eq!(
            short_sentence("rmsdk"),
            "Not read while the Ryzen Master SDK is off."
        );
    }

    #[test]
    fn a_dismissal_key_is_a_storable_key() {
        assert_eq!(
            dismiss_key("pawnio", ReasonCode::UnexpectedSideEffect),
            "off.pawnio.13"
        );
    }

    /// Item 339: the agent's merged GPU status, Degraded with the part of the AMD vendor switched off beside a running
    /// NVIDIA one, is given to `adlx`, `adl` and `nvml`; Measurements' off lines name the AMD sources off, each by its
    /// own state, and leave NVML, which runs, out. They read the merged status, which is not off.
    #[test]
    fn a_gpu_vendor_switched_off_is_an_off_source_by_its_own_state() {
        use perfy_model::identity::SourceName;
        use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
        let merged = SourceStatus::Degraded {
            reason: ReasonCode::DisabledByConfig,
            detail: "adlx: DisabledByConfig: ".to_owned(),
        };
        let mut model = Model::default();
        model.apply(crate::ui::source::Event::Status(StatusReply {
            state: ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: ["pdh", "adlx", "adl", "nvml"]
                .into_iter()
                .map(|id| SourceEntry {
                    source: SourceName::new(id).expect("name"),
                    status: if id == "pdh" {
                        SourceStatus::Ok
                    } else {
                        merged.clone()
                    },
                })
                .collect(),
        }));
        let off: Vec<String> = off_sources(&model).into_iter().map(|(id, _)| id).collect();
        assert_eq!(off, ["adlx", "adl"]);
        assert!(is_off(&model, "adlx") && !is_off(&model, "nvml"));
        let (_, status) = off_sources(&model)
            .into_iter()
            .next()
            .expect("an off source");
        assert_eq!(
            history_text("adlx", &status),
            "AMD GPU (ADLX) is off: its series have no data while it is turned off in the configuration."
        );
    }
}
