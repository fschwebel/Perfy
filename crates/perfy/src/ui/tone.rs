//! One tone for the state of a source, a card line or a value row (BC-480): yellow for what the user should look at
//! or can act on, weak for an expected or normal state (one plain line), red for a real failure. Now's absence
//! lines and state cells and the status dots of Sensors & coverage take their colour here, so that one state reads
//! the same on every page.
//!
//! While the service is not connected every live state is weak: the disconnected banner says why (DEC-119).

use crate::ui::model::{Model, SeriesInfo};
use crate::ui::widgets;
use eframe::egui::{Color32, Ui, Visuals};
use perfy_model::status::{ReasonCode, SourceStatus};

/// How a state is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The source works (the green dot of Sensors & coverage).
    Good,
    /// Expected or normal: weak text, no dot.
    Weak,
    /// Something to look at or act on: the warning colour.
    Attention,
    /// A real failure: the error colour.
    Failure,
}

impl Tone {
    /// The colour of the tone in the theme of `ui`.
    pub fn colour(self, ui: &Ui) -> Color32 {
        self.colour_in(ui.visuals())
    }

    /// The colour of the tone in the theme of `visuals`.
    pub fn colour_in(self, visuals: &Visuals) -> Color32 {
        match self {
            Tone::Good => widgets::ok_colour_in(visuals),
            Tone::Weak => visuals.weak_text_color(),
            Tone::Attention => widgets::warn_colour_in(visuals),
            Tone::Failure => widgets::error_colour_in(visuals),
        }
    }
}

/// The reasons for which a source is absent as expected: no agent in the session, no device, not configured, not
/// installed or not built. Nothing failed; the card says so in one plain line.
pub const EXPECTED_REASONS: [ReasonCode; 8] = [
    ReasonCode::NoAgentInSession,
    ReasonCode::NotPresent,
    ReasonCode::NotSupported,
    ReasonCode::NeedsUserSession,
    ReasonCode::NoUserLoggedOn,
    ReasonCode::VendorRuntimeMissing,
    ReasonCode::DisabledByConfig,
    ReasonCode::BuiltWithoutFeature,
];

/// Whether `reason` is an expected absence ([`EXPECTED_REASONS`]).
pub fn is_expected(reason: ReasonCode) -> bool {
    EXPECTED_REASONS.contains(&reason)
}

/// The tone of a reason: expected absences weak; another tool holding the bus, a temporary fault, which heal by
/// themselves, and a part of the collector that runs without its runtime or store (R28b-F02), to look at; every other reason (a stopped broker or driver, a hung or crashing source, a refused
/// runtime, an exposed device) a failure.
pub fn reason_tone(reason: ReasonCode) -> Tone {
    match reason {
        r if is_expected(r) => Tone::Weak,
        ReasonCode::Contended | ReasonCode::Transient | ReasonCode::PartRestarting => {
            Tone::Attention
        }
        _ => Tone::Failure,
    }
}

/// The tone of a source's status: Ok good, Disabled weak, Degraded to look at, Unavailable by its reason
/// ([`reason_tone`]).
pub fn status_tone(status: &SourceStatus) -> Tone {
    match status {
        SourceStatus::Ok => Tone::Good,
        SourceStatus::Disabled { .. } => Tone::Weak,
        SourceStatus::Degraded { .. } => Tone::Attention,
        SourceStatus::Unavailable { reason, .. } => reason_tone(*reason),
    }
}

/// The sources the agent provides in the console session (`nvml`: the NVIDIA GPUs, CP.1).
pub const AGENT_SOURCES: [&str; 5] = ["adlx", "adl", "nvml", "kraken", "agent"];

/// Whether `source` is absent for an expected reason: an agent source without an agent in the session, or a status
/// whose reason is in [`EXPECTED_REASONS`].
pub fn expected_absence(model: &Model, source: &str) -> bool {
    if AGENT_SOURCES.contains(&source)
        && model.status.as_ref().is_some_and(|s| s.no_agent_in_session)
    {
        return true;
    }
    model
        .source_status(source)
        .and_then(SourceStatus::reason)
        .is_some_and(is_expected)
}

/// The time after the connection during which a source without a reading is not a concern: its first sample may
/// not have arrived yet.
pub const FIRST_READING_US: i64 = 10_000_000;

/// Whether the connection is younger than [`FIRST_READING_US`] (or its start is not known): "no sample yet" is then
/// a normal state.
pub fn starting(model: &Model) -> bool {
    match (model.connected_at, model.now()) {
        (Some(at), Some(now)) => now.micros_since(at) < FIRST_READING_US,
        _ => true,
    }
}

/// The tone of the line of a card's expected source that delivers nothing recent: weak while disconnected, for an
/// expected absence, before the status arrives, for a source this service does not list (not part of its build),
/// for the frame capture of an Ok PresentMon (no game in the foreground) and for an Ok source in the first seconds
/// of the connection ([`starting`]) without a reading yet; to look at for an Ok source without a recent reading;
/// else by the source's status.
pub fn absence_tone(model: &Model, source: &str) -> Tone {
    if !model.live_values_shown() || model.waiting_for_data() || expected_absence(model, source) {
        return Tone::Weak;
    }
    match model.source_status(source) {
        None => Tone::Weak,
        Some(SourceStatus::Ok) if source == "presentmon" => Tone::Weak,
        Some(SourceStatus::Ok) if starting(model) && !delivered(model, source) => Tone::Weak,
        Some(SourceStatus::Ok) => Tone::Attention,
        Some(st) => status_tone(st),
    }
}

/// Whether some series of `source` had a valid value since the connection.
fn delivered(model: &Model, source: &str) -> bool {
    model
        .series
        .values()
        .filter(|s| s.desc.key.source.as_str() == source)
        .any(|s| model.last_valid_tick(s.id).is_some())
}

/// The tone of the state of a value row that needs one (not fresh, or its source not Ok): weak while
/// disconnected and for a series without a sample yet whose first sample is not late ([`starting`], and for a slow
/// series its own period, [`Model::first_sample_late`], LD-02); by the source's status when it is not Ok; to look
/// at otherwise (an Ok source whose value is stale, missing or failed).
pub fn row_tone(model: &Model, info: &SeriesInfo) -> Tone {
    if !model.live_values_shown() {
        return Tone::Weak;
    }
    match model.source_status(info.desc.key.source.as_str()) {
        Some(st) if !st.is_ok() => status_tone(st),
        // DEC-125: an implausible reading is tagged, not alarming.
        _ if model.freshness(info.id) == Some(crate::ui::model::Freshness::Implausible) => {
            Tone::Weak
        }
        _ if model.freshness(info.id).is_none() && !model.first_sample_late(info) => Tone::Weak,
        _ => Tone::Attention,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_reasons_are_weak_contention_is_attention_and_the_rest_fails() {
        for r in EXPECTED_REASONS {
            assert_eq!(reason_tone(r), Tone::Weak, "{r:?}");
        }
        assert_eq!(reason_tone(ReasonCode::Contended), Tone::Attention);
        assert_eq!(reason_tone(ReasonCode::Transient), Tone::Attention);
        assert_eq!(reason_tone(ReasonCode::PartRestarting), Tone::Attention);
        for r in [
            ReasonCode::BrokerNotRunning,
            ReasonCode::DriverNotRunning,
            ReasonCode::Hung,
            ReasonCode::Panicked,
            ReasonCode::CrashLoop,
            ReasonCode::SignatureInvalid,
            ReasonCode::ExposedToNonAdmins,
        ] {
            assert_eq!(reason_tone(r), Tone::Failure, "{r:?}");
        }
    }

    #[test]
    fn a_status_takes_the_tone_of_its_kind_and_reason() {
        let detail = String::new;
        assert_eq!(status_tone(&SourceStatus::Ok), Tone::Good);
        assert_eq!(
            status_tone(&SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig
            }),
            Tone::Weak
        );
        assert_eq!(
            status_tone(&SourceStatus::Degraded {
                reason: ReasonCode::Transient,
                detail: detail()
            }),
            Tone::Attention
        );
        assert_eq!(
            status_tone(&SourceStatus::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: detail()
            }),
            Tone::Weak
        );
        assert_eq!(
            status_tone(&SourceStatus::Unavailable {
                reason: ReasonCode::BrokerNotRunning,
                detail: detail()
            }),
            Tone::Failure
        );
    }
}
