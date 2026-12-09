//! One tone for the state of a source, a card line or a value row (BC-480): yellow for what the user should look at
//! or can act on, weak for an expected or normal state (one plain line), red for a real failure. Now's absence
//! lines and state cells and the status dots of About's Sources table and Components take their colour here, so that one state reads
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
    /// The source works (the green dot of About's Sources table).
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
pub const EXPECTED_REASONS: [ReasonCode; 7] = [
    ReasonCode::NoAgentInSession,
    ReasonCode::NotPresent,
    ReasonCode::NotSupported,
    ReasonCode::NeedsUserSession,
    ReasonCode::NoUserLoggedOn,
    ReasonCode::DisabledByConfig,
    ReasonCode::BuiltWithoutFeature,
];

/// Whether `reason` is an expected absence ([`EXPECTED_REASONS`]).
pub fn is_expected(reason: ReasonCode) -> bool {
    EXPECTED_REASONS.contains(&reason)
}

/// Where a source stands (DEC-166, ui.md §4): the one classification every page draws a source's state from, so
/// that a lasting stop reads "off" once instead of an error per row (BC-2750).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Ok: it reads.
    Reads,
    /// Switched off until someone acts: Perfy's safety check after a side effect (`UnexpectedSideEffect`, the
    /// broker's `Disabled`), or turned off in the configuration (`DisabledByConfig`, any `Disabled` status).
    Off,
    /// Not installed, not present, not built or not in this session: normal on this computer.
    NotHere,
    /// A passing state that heals by itself: another tool holds the bus, a failed read, a hung or panicked source
    /// being restarted, a part of the collector retried; also Degraded (it still reads in part).
    Passing,
    /// A real fault until it is fixed: a stopped broker or driver, a crash loop, a refused vendor component.
    Fault,
}

/// The standing of an Unavailable source for `reason`. Every reason is listed (no catch-all), so that a new
/// reason code must be classified here before the window builds.
pub fn reason_standing(reason: ReasonCode) -> Standing {
    use ReasonCode::*;
    match reason {
        UnexpectedSideEffect | StopNotRecorded | DisabledByConfig | RecordingStopped => {
            Standing::Off
        }
        NotPresent | NotSupported | NeedsUserSession | NoUserLoggedOn | NoAgentInSession
        | BuiltWithoutFeature => Standing::NotHere,
        Contended | Transient | Hung | Panicked | PartRestarting => Standing::Passing,
        // BC-3291: a Visual C++ runtime file missing from System32 (`perfy_win::vendor::Refusal::RuntimeMissing`)
        // is a fault to fix, not the vendor's software being absent, which is `NotPresent`.
        NeedsElevation
        | VendorRuntimeMissing
        | VersionNotAllowListed
        | SignatureInvalid
        | HashNotAllowListed
        | UnsafeDirectoryAcl
        | DriverNotRunning
        | BrokerNotRunning
        | OsBuildNotAllowed
        | CrashLoop
        | ExposedToNonAdmins => Standing::Fault,
    }
}

/// The standing of a source's status: Ok reads, Disabled is off, Degraded passing (it still reads in part),
/// Unavailable by its reason ([`reason_standing`]).
pub fn standing(status: &SourceStatus) -> Standing {
    match status {
        SourceStatus::Ok => Standing::Reads,
        SourceStatus::Disabled { .. } => Standing::Off,
        SourceStatus::Degraded { .. } => Standing::Passing,
        SourceStatus::Unavailable { reason, .. } => reason_standing(*reason),
    }
}

/// Whether `status` is Perfy's safety stop of a broker source (`UnexpectedSideEffect`): off until an
/// administrator removes the mark the broker wrote (`PawnioDisabled`, `RmsdkDisabled`); or the same stop whose mark
/// the broker could not write yet (`StopNotRecorded`, DEC-173, [`stop_not_recorded`]). The broker publishes this
/// reason only with its `Disabled` state, which the collector forwards as Unavailable (ui.md §4).
pub fn safety_stop(status: &SourceStatus) -> bool {
    standing(status) == Standing::Off
        && matches!(
            status.reason(),
            Some(ReasonCode::UnexpectedSideEffect | ReasonCode::StopNotRecorded)
        )
}

/// Whether `status` is a safety stop the broker holds in memory because it could not write its mark (OFF-EDGE,
/// #120, DEC-173): there is no mark to delete, so the window shows no command.
pub fn stop_not_recorded(status: &SourceStatus) -> bool {
    safety_stop(status) && status.reason() == Some(ReasonCode::StopNotRecorded)
}

/// The tone of a standing on the pages that only report it: an off source and an expected absence weak, a passing
/// state to look at, a fault a failure.
pub fn standing_tone(standing: Standing) -> Tone {
    match standing {
        Standing::Reads => Tone::Good,
        Standing::Off | Standing::NotHere => Tone::Weak,
        Standing::Passing => Tone::Attention,
        Standing::Fault => Tone::Failure,
    }
}

/// The tone of a source where the user can act on it (its row of About's Sources table and of Components, Now's off notice): a safety
/// stop is to look at (the row says how to turn it back on); every other state as [`status_tone`].
pub fn action_tone(status: &SourceStatus) -> Tone {
    if safety_stop(status) {
        Tone::Attention
    } else {
        status_tone(status)
    }
}

/// The tone of a reason ([`reason_standing`], [`standing_tone`]): expected absences and an off source weak; another
/// tool holding the bus, a temporary fault, a hung or panicked source being restarted and a part of the collector
/// that runs without its runtime or store (R28b-F02), to look at; every other reason (a stopped broker or driver, a
/// crash loop, a refused runtime, an exposed device) a failure.
pub fn reason_tone(reason: ReasonCode) -> Tone {
    standing_tone(reason_standing(reason))
}

/// The tone of a source's status ([`standing`], [`standing_tone`]): Ok good, Disabled weak, Degraded to look at,
/// Unavailable by its reason.
pub fn status_tone(status: &SourceStatus) -> Tone {
    standing_tone(standing(status))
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
    fn expected_reasons_are_weak_passing_states_attention_and_the_rest_fails() {
        for r in EXPECTED_REASONS {
            assert_eq!(reason_tone(r), Tone::Weak, "{r:?}");
        }
        // DEC-166: a hung or panicked source is restarted with backoff, as the Hardware support card says.
        for r in [
            ReasonCode::Contended,
            ReasonCode::Transient,
            ReasonCode::PartRestarting,
            ReasonCode::Hung,
            ReasonCode::Panicked,
        ] {
            assert_eq!(reason_tone(r), Tone::Attention, "{r:?}");
        }
        for r in [
            ReasonCode::BrokerNotRunning,
            ReasonCode::DriverNotRunning,
            ReasonCode::CrashLoop,
            ReasonCode::SignatureInvalid,
            ReasonCode::ExposedToNonAdmins,
            ReasonCode::VendorRuntimeMissing,
        ] {
            assert_eq!(reason_tone(r), Tone::Failure, "{r:?}");
        }
    }

    /// DEC-166 (BC-2750): every reason code has one standing, pinned by a golden table so that a change of class
    /// is a reviewed diff; the match in [`reason_standing`] has no catch-all, so a new code must be classified.
    #[test]
    fn every_reason_code_has_one_standing() {
        let mut table = String::new();
        for r in ReasonCode::all() {
            let st = reason_standing(*r);
            table.push_str(&format!(
                "{:>2} {r:?}: {st:?}, {:?}\n",
                r.code(),
                reason_tone(*r)
            ));
        }
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/standing.txt");
        perfy_testkit::golden::assert_text(&path, &table);
    }

    /// DEC-166: the window reads an Unavailable `UnexpectedSideEffect` as Off because the broker publishes that
    /// reason only with its `Disabled` state (the collector forwards every non-running broker state as
    /// Unavailable). This pins that inference to the broker's source: every publish of the reason in the
    /// supervisor names `State::Disabled` just before it, and the wire documents the pair. A broker change that
    /// used the reason for a passing state fails here, so the window's wording would be revisited. Item 499: the
    /// switch in `config.toml` (`DisabledByConfig`) is published the same way.
    #[test]
    fn the_broker_publishes_its_safety_stop_only_as_disabled() {
        let supervisor = include_str!("../../../perfy-broker/src/broker/supervisor.rs");
        let lines: Vec<&str> = supervisor.lines().collect();
        // The safety stop is published as `Some(reason)`; the switch's status as a (state, reason, detail) tuple.
        for (published, at_least) in [
            ("Some(ReasonCode::UnexpectedSideEffect)", 2),
            ("ReasonCode::DisabledByConfig,", 2),
        ] {
            let reason = published;
            let mut publishes = 0;
            for (i, line) in lines.iter().enumerate() {
                if !line.contains(published) {
                    continue;
                }
                publishes += 1;
                let before = lines.get(i.saturating_sub(2)..i).unwrap_or_default();
                assert!(
                    before.iter().any(|l| l.trim() == "State::Disabled,"),
                    "supervisor.rs line {}: {reason} published without State::Disabled",
                    i + 1
                );
            }
            assert!(
                publishes >= at_least,
                "{reason}: {publishes} publishes found"
            );
        }
        let wire = include_str!("../../../perfy-wire/src/broker.rs");
        assert!(wire.contains(
            "/// The source is switched off until an administrator re-enables it: a safety stop (`UnexpectedSideEffect`) or\n    /// the source's switch in `config.toml` (`DisabledByConfig`, item 499)."
        ));
    }

    /// DEC-166: the broker's safety stop reads Off whether it arrives as Unavailable (the collector's fold of the
    /// broker's `Disabled`) or as Disabled, weak where it is reported and to look at where the user can act; a
    /// configuration switch-off is Off and weak on both.
    #[test]
    fn a_safety_stop_is_off_and_to_look_at_where_the_user_can_act() {
        let stop = SourceStatus::Unavailable {
            reason: ReasonCode::UnexpectedSideEffect,
            detail: "1 side effect(s): service X changed type".to_owned(),
        };
        assert_eq!(standing(&stop), Standing::Off);
        assert!(safety_stop(&stop));
        assert_eq!(status_tone(&stop), Tone::Weak);
        assert_eq!(action_tone(&stop), Tone::Attention);
        let disabled = SourceStatus::Disabled {
            reason: ReasonCode::UnexpectedSideEffect,
        };
        assert!(safety_stop(&disabled));
        let config = SourceStatus::Disabled {
            reason: ReasonCode::DisabledByConfig,
        };
        assert_eq!(standing(&config), Standing::Off);
        assert!(!safety_stop(&config));
        assert_eq!(action_tone(&config), Tone::Weak);
        let degraded = SourceStatus::Degraded {
            reason: ReasonCode::UnexpectedSideEffect,
            detail: String::new(),
        };
        assert_eq!(standing(&degraded), Standing::Passing);
        assert!(!safety_stop(&degraded));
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
