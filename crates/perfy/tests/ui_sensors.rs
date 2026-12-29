//! Behaviour tests of About and of the vendor runtimes on Components, with the vendor sources (M5.12), through AccessKit, in dark and light
//! themes: the agent card and its start offer (injected local facts: no test starts a program), the AMD runtime
//! trust lines (DEC-101), the PawnIO exposure line, and the statuses of the vendor sources.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::agent_session::AgentSession;
use perfy::ui::local::{AgentOffer, FixedLocal, LocalFacts, NvmlState, PawnioCheck, RuntimeState};
use perfy::ui::source::DataSource;
use perfy::ui::source::session::InlineFeed;
use perfy_model::identity::SourceName;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_win::exposure::Exposure;
use perfy_wire::ui::{ServiceState, SourceEntry, StatusReply};
use std::sync::atomic::Ordering;

fn facts(agent: AgentOffer) -> LocalFacts {
    LocalFacts {
        agent,
        runtimes: vec![
            (
                "amdadlx64.dll".to_owned(),
                RuntimeState::Audited("32.0.21030.2001".to_owned()),
            ),
            (
                "atiadlxx.dll".to_owned(),
                RuntimeState::Unaudited("32.0.31100.1000".to_owned()),
            ),
        ],
        nvml: NvmlState::Read("32.0.15.6094".to_owned()),
        pawnio: PawnioCheck::opened(Exposure::NotExposed),
        hw: Default::default(),
        set_aside: Default::default(),
    }
}

/// Clicks the first "Start Perfy agent" button (the Agent card's; the Sources table has one more).
fn click_first_start(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    // Below the fold of the 900-point window with DEC-174's sizes: scrolled to first, as a user does.
    h.query_all_by_label("Start Perfy agent")
        .next()
        .expect("a start button")
        .scroll_to_me();
    h.run();
    h.query_all_by_label("Start Perfy agent")
        .next()
        .expect("a start button")
        .click();
    h.run();
}

fn status(no_agent: bool) -> StatusReply {
    let entry = |source: &str, status| SourceEntry {
        source: SourceName::new(source).expect("name"),
        status,
    };
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: no_agent,
        sources: vec![
            entry("pdh-cpu", SourceStatus::Ok),
            entry(
                "adlx",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NoAgentInSession,
                    detail: String::new(),
                },
            ),
            entry(
                "pawnio",
                SourceStatus::Unavailable {
                    reason: ReasonCode::ExposedToNonAdmins,
                    detail: "the PawnIO device opens for a standard user".to_owned(),
                },
            ),
            entry(
                "rmsdk",
                SourceStatus::Unavailable {
                    reason: ReasonCode::BrokerNotRunning,
                    detail: "the hardware sensors service is not installed".to_owned(),
                },
            ),
        ],
    }
}

/// A harness on Components over `source` with `local`, every row open, in a tall window: the inventory (D15), and
/// since DEC-212 the vendor runtimes and drivers under the GPU and the board sensors.
fn components(
    source: impl DataSource + 'static,
    look: Look,
    local: FixedLocal,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = harness(app_with_local(
        Box::new(InlineFeed::new(source)),
        look,
        Box::new(local),
    ));
    h.run();
    open_components(&mut h);
    h
}

/// A harness on About over `source` with `local`.
fn sensors(
    source: impl DataSource + 'static,
    look: Look,
    local: FixedLocal,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = harness(app_with_local(
        Box::new(InlineFeed::new(source)),
        look,
        Box::new(local),
    ));
    h.run();
    open(&mut h, "About");
    h
}

#[test]
fn without_an_agent_the_page_offers_to_start_the_installed_one() {
    for look in [DARK, LIGHT] {
        let local = FixedLocal::new(facts(AgentOffer::Available));
        let starts = local.starts();
        let mut h = sensors(trace_source().with_status(status(true)), look, local);
        assert!(value_of(&h, "Agent").starts_with("No Perfy agent in this session"));
        click_first_start(&mut h);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert!(
            value_of(&h, "Agent start result")
                .starts_with("Started perfy-agent.exe --supervise --replace (process 4321) as you"),
        );
    }
}

/// Item 565 (BC-3513): the collector counts only the agent of the session shown on the computer's own screen. In
/// another session (Remote Desktop, a switched-out user) About, Agent and Sources say so, and offer no Start button
/// (an agent started there is not counted); the console session keeps today's words and buttons. In both themes.
#[test]
fn a_window_in_another_session_says_which_agent_counts_and_offers_no_start() {
    for look in [DARK, LIGHT] {
        let local = FixedLocal::new(facts(AgentOffer::Available)).in_session(AgentSession::Other);
        let starts = local.starts();
        let mut h = sensors(trace_source().with_status(status(true)), look, local);
        tall(&mut h);
        assert_eq!(
            value_of(&h, "Agent"),
            AgentSession::Other.no_agent_banner(),
            "the Agent card in another session"
        );
        assert_eq!(
            value_of(&h, "Agent start"),
            AgentSession::Other.start_refusal().expect("a refusal")
        );
        assert_eq!(
            value_of(&h, "adlx reason"),
            AgentSession::Other.no_agent_sentence()
        );
        assert!(h.query_by_label("Start Perfy agent").is_none());
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }
}

/// Item 565: the Agent card's line while an agent is listed names the session whose agent it is.
#[test]
fn a_window_in_another_session_says_whose_agent_serves() {
    let local = FixedLocal::new(facts(AgentOffer::Available)).in_session(AgentSession::Other);
    let h = sensors(trace_source().with_status(status(false)), DARK, local);
    assert_eq!(value_of(&h, "Agent"), AgentSession::Other.agent_serves());
}

/// Review of item 565: a missing perfy-agent.exe cannot start in any session, so its Repair advice stays first in
/// another session too, instead of the advice to start the agent at the computer's own screen.
#[test]
fn a_missing_agent_program_keeps_its_repair_advice_in_another_session() {
    let local = FixedLocal::new(facts(AgentOffer::NotInstalled)).in_session(AgentSession::Other);
    let h = sensors(trace_source().with_status(status(true)), DARK, local);
    assert_eq!(
        value_of(&h, "Agent start"),
        AgentOffer::NotInstalled.refusal().expect("a refusal")
    );
}

/// Item 565: the console session keeps the words and the Start button of the Sources table.
#[test]
fn a_window_in_the_console_session_keeps_the_sentence_of_the_missing_agent() {
    for look in [DARK, LIGHT] {
        let mut h = sensors(
            trace_source().with_status(status(true)),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        tall(&mut h);
        assert_eq!(
            value_of(&h, "adlx reason"),
            "The Perfy agent is not running in this session."
        );
        assert!(h.query_all_by_label("Start Perfy agent").count() >= 2);
    }
}

#[test]
fn a_failed_start_says_why() {
    let mut local = FixedLocal::new(facts(AgentOffer::Available));
    local.start = Err("Access is denied. (os error 5)".to_owned());
    let mut h = sensors(trace_source().with_status(status(true)), DARK, local);
    click_first_start(&mut h);
    assert_eq!(
        value_of(&h, "Agent start result"),
        "The agent did not start: Access is denied. (os error 5)"
    );
}

/// Sensors writes why the agent cannot start with `AgentOffer::refusal`, the sentence the start path uses, in both
/// themes; it repeated the sentences before, which could drift apart.
#[test]
fn the_agent_start_refusal_is_the_offer_s_own_sentence_in_both_themes() {
    for look in [DARK, LIGHT] {
        for offer in [
            AgentOffer::NotInstalled,
            AgentOffer::Elevated,
            AgentOffer::BuiltinAdministrator,
            AgentOffer::Unknown("Access is denied. (os error 5)".to_owned()),
        ] {
            let expected = offer.refusal().expect("a refusal");
            let h = sensors(
                trace_source().with_status(status(true)),
                look,
                FixedLocal::new(facts(offer)),
            );
            assert_eq!(value_of(&h, "Agent start"), expected);
        }
    }
}

#[test]
fn the_agent_is_not_offered_when_missing_elevated_or_already_running() {
    for (offer, no_agent, expected) in [
        (
            AgentOffer::NotInstalled,
            true,
            Some(
                r"perfy-agent.exe is missing from C:\Program Files\Perfy; to restore it, repair Perfy",
            ),
        ),
        (
            AgentOffer::Elevated,
            true,
            Some("this window runs as administrator and the agent never runs elevated"),
        ),
        (AgentOffer::Available, false, None),
    ] {
        let local = FixedLocal::new(facts(offer));
        let starts = local.starts();
        let h = sensors(trace_source().with_status(status(no_agent)), LIGHT, local);
        assert!(h.query_by_label("Start Perfy agent").is_none());
        match expected {
            Some(text) => assert!(value_of(&h, "Agent start").starts_with(text)),
            None => assert!(value_of(&h, "Agent").starts_with("An agent serves this session")),
        }
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn the_amd_runtime_trust_and_pawnio_lines_show_the_local_checks() {
    for look in [DARK, LIGHT] {
        let h = components(
            trace_source().with_status(status(false)),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        assert_eq!(
            value_of(&h, "amdadlx64.dll trust"),
            "32.0.21030.2001, an audited build"
        );
        let adl = value_of(&h, "atiadlxx.dll trust");
        assert!(
            adl.starts_with(
                "32.0.31100.1000, a version Perfy accepts but has not checked file by file"
            ),
            "{adl}"
        );
        assert_eq!(
            value_of(&h, "PawnIO device"),
            "closed to this account (only administrators can open it)"
        );
    }
}

/// Bug class BC-480 (Y-09): an AMD runtime accepted by its signer and version window but not an audited build is
/// the normal state after a driver update (the agent loads it): plain text, as an audited one; it was in the
/// warning colour. A rejected config.toml is something to fix: a warning dot before its line; it was plain. In
/// both themes.
#[test]
fn an_accepted_runtime_is_plain_and_a_rejected_configuration_is_a_warning() {
    use perfy::ui::tone::Tone;
    let mut rejected = status(false);
    rejected.config_error = true;
    for look in [DARK, LIGHT] {
        let mut h = sensors(
            trace_source().with_status(rejected.clone()),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        tall(&mut h);
        let v = visuals(&h);
        // DEC-212: the runtimes are under the GPU on Components, the configuration on About.
        let runtimes = components(
            trace_source().with_status(rejected.clone()),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        assert_eq!(text_colour(&runtimes, "atiadlxx.dll trust"), v.text_color());
        assert_eq!(
            dot_before(&h, "Configuration"),
            Some(Tone::Attention.colour_in(&v))
        );
    }
}

#[test]
fn refused_missing_and_exposed_states_are_named() {
    let local = FixedLocal::new(LocalFacts {
        agent: AgentOffer::NotInstalled,
        runtimes: vec![
            ("amdadlx64.dll".to_owned(), RuntimeState::Missing),
            (
                "atiadlxx.dll".to_owned(),
                RuntimeState::Refused("version 31.0.1.1 is not allow-listed".to_owned()),
            ),
        ],
        nvml: NvmlState::Refused("version resource \u{202e}cut\u{7}".to_owned()),
        pawnio: PawnioCheck::opened(Exposure::Exposed),
        hw: Default::default(),
        set_aside: Default::default(),
    });
    let mut h = components(trace_source(), DARK, local);
    tall(&mut h);
    assert_eq!(
        value_of(&h, "amdadlx64.dll trust"),
        "not installed (no AMD display driver)"
    );
    assert_eq!(
        value_of(&h, "atiadlxx.dll trust"),
        "refused (version 31.0.1.1 is not allow-listed): Perfy does not use it, so its AMD graphics card readings stay off"
    );
    assert!(value_of(&h, "PawnIO device").starts_with("open to this non-administrator account"));
    // HR-5: a refused nvml.dll in the error colour, its reason escaped.
    let nvml = value_of(&h, "nvml.dll version");
    assert!(nvml.starts_with("not read (version resource "), "{nvml}");
    assert!(
        !nvml.contains('\u{202e}') && !nvml.contains('\u{7}'),
        "{nvml}"
    );
    assert_eq!(
        text_colour(&h, "nvml.dll version"),
        perfy::ui::widgets::error_colour_in(&visuals(&h))
    );
}

/// HR-5: the NVIDIA runtime line reads the version, or "not installed" without the driver, in the text colour, in
/// both themes.
#[test]
fn the_nvml_line_names_its_version_or_its_absence_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = components(
            trace_source(),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        tall(&mut h);
        assert_eq!(
            value_of(&h, "nvml.dll version"),
            "32.0.15.6094; the Perfy agent checks its publisher and version before it uses it"
        );
        assert_eq!(
            text_colour(&h, "nvml.dll version"),
            visuals(&h).text_color()
        );
        let h = components(trace_source(), look, FixedLocal::default());
        assert_eq!(
            value_of(&h, "nvml.dll version"),
            "not installed (no NVIDIA display driver)"
        );
    }
}

/// BC-2401: a window run as administrator (SYSTEM or an enabled Administrators group) does not open the PawnIO device,
/// which always admits it: the line says "not checked" in the text colour, where it read "open to this
/// non-administrator account" in the error colour. A window whose rights could not be read keeps the open's result
/// and says so. In both themes.
#[test]
fn a_privileged_window_s_pawnio_line_is_not_checked_in_both_themes() {
    use perfy::ui::pages::sensors::PAWNIO_NOT_CHECKED;
    let with = |pawnio: PawnioCheck| {
        FixedLocal::new(LocalFacts {
            pawnio,
            ..facts(AgentOffer::Elevated)
        })
    };
    for look in [DARK, LIGHT] {
        let mut h = components(trace_source(), look, with(PawnioCheck::Privileged));
        tall(&mut h);
        let line = value_of(&h, "PawnIO device");
        assert_eq!(line, PAWNIO_NOT_CHECKED);
        assert!(!line.contains("open to this"), "{line}");
        assert_eq!(text_colour(&h, "PawnIO device"), visuals(&h).text_color());

        let unclassified = PawnioCheck::Opened {
            exposure: Exposure::NotExposed,
            unclassified: Some("OpenProcessToken failed: Win32 error 5".to_owned()),
        };
        let h = components(trace_source(), look, with(unclassified));
        assert_eq!(
            value_of(&h, "PawnIO device"),
            "closed to this account (only administrators can open it) (this window's rights could not be \
             read: OpenProcessToken failed: Win32 error 5)"
        );
    }
}

#[test]
fn vendor_source_statuses_carry_their_reasons() {
    let h = sensors(
        trace_source().with_status(status(true)),
        LIGHT,
        FixedLocal::default(),
    );
    assert_eq!(value_of(&h, "adlx status"), "Unavailable");
    // Sentences, never the reason's Rust variant name (UIR-17).
    assert_eq!(
        value_of(&h, "adlx reason"),
        "The Perfy agent is not running in this session."
    );
    let pawnio = value_of(&h, "pawnio reason");
    assert!(
        pawnio.starts_with("PawnIO is open to non-administrators")
            && pawnio.ends_with("opens for a standard user")
            && !pawnio.contains("ExposedToNonAdmins"),
        "{pawnio}"
    );
    assert!(
        value_of(&h, "rmsdk reason").starts_with("Perfy's hardware sensors service is not running")
    );
    // Without System32 facts (the default fixed facts), Components says so under the GPU.
    let h = components(
        trace_source().with_status(status(true)),
        LIGHT,
        FixedLocal::default(),
    );
    assert_eq!(
        value_of(&h, "AMD runtimes"),
        "not checked (System32 not found)"
    );
}

/// Bug class BC-480 (Y-07): a source's status dot takes the tone of its reason, as Now: absent for an expected
/// reason (no device, no agent in the session) weak, another tool holding the bus a warning, a stopped broker a
/// failure, Ok green; every Unavailable source was red. In both themes.
#[test]
fn a_status_dot_takes_the_tone_of_its_reason() {
    use perfy::ui::tone::Tone;
    let entry = |source: &str, reason| SourceEntry {
        source: SourceName::new(source).expect("name"),
        status: SourceStatus::Unavailable {
            reason,
            detail: String::new(),
        },
    };
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: true,
        sources: vec![
            SourceEntry {
                source: SourceName::new("pdh-cpu").expect("name"),
                status: SourceStatus::Ok,
            },
            entry("kraken", ReasonCode::NotPresent),
            entry("adlx", ReasonCode::NoAgentInSession),
            entry("rmsdk", ReasonCode::Contended),
            entry("pawnio", ReasonCode::BrokerNotRunning),
        ],
    };
    for look in [DARK, LIGHT] {
        let mut h = sensors(
            trace_source().with_status(status.clone()),
            look,
            FixedLocal::default(),
        );
        tall(&mut h);
        let v = visuals(&h);
        for (source, tone) in [
            ("pdh-cpu", Tone::Good),
            ("kraken", Tone::Weak),
            ("adlx", Tone::Weak),
            ("rmsdk", Tone::Attention),
            ("pawnio", Tone::Failure),
        ] {
            assert_eq!(
                dot_before(&h, &format!("{source} status")),
                Some(tone.colour_in(&v)),
                "{source}"
            );
        }
    }
}

/// LA-01 (BC-461): a source the service lists as Ok without any series in the catalogue delivers nothing: its
/// dot is a warning and its reason line says so; it read as a working source. In both themes.
#[test]
fn an_ok_source_without_series_is_flagged() {
    use perfy::ui::pages::sensors::OK_WITHOUT_SERIES;
    use perfy::ui::tone::Tone;
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![
            SourceEntry {
                source: SourceName::new("pdh-cpu").expect("name"),
                status: SourceStatus::Ok,
            },
            SourceEntry {
                source: SourceName::new("kraken").expect("name"),
                status: SourceStatus::Ok,
            },
        ],
    };
    for look in [DARK, LIGHT] {
        let mut h = sensors(
            trace_source().with_status(status.clone()),
            look,
            FixedLocal::default(),
        );
        tall(&mut h);
        let v = visuals(&h);
        assert_eq!(value_of(&h, "kraken reason"), OK_WITHOUT_SERIES);
        assert_eq!(
            dot_before(&h, "kraken status"),
            Some(Tone::Attention.colour_in(&v))
        );
        assert!(!has_value(&h, "pdh-cpu reason"));
        assert_eq!(
            dot_before(&h, "pdh-cpu status"),
            Some(Tone::Good.colour_in(&v))
        );
    }
}

/// Item 621 (R-B-01, BC-3780): a source that stores events and no series (`EVENT_SOURCES`: the Windows System log) is
/// never judged by its series: listed as Ok, it gets no reason line and a good dot, while an Ok source without a series
/// next to it still gets the warning. In both themes.
#[test]
fn an_ok_event_source_is_not_flagged_for_having_no_series() {
    use perfy::ui::pages::sensors::OK_WITHOUT_SERIES;
    use perfy::ui::source_names::EVENT_SOURCES;
    use perfy::ui::tone::Tone;
    let entry = |id: &str| SourceEntry {
        source: SourceName::new(id).expect("name"),
        status: SourceStatus::Ok,
    };
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: EVENT_SOURCES
            .iter()
            .map(|s| entry(s.id))
            .chain([entry("kraken")])
            .collect(),
    };
    assert!(!EVENT_SOURCES.is_empty());
    for look in [DARK, LIGHT] {
        let mut h = sensors(
            trace_source().with_status(status.clone()),
            look,
            FixedLocal::default(),
        );
        tall(&mut h);
        let v = visuals(&h);
        for source in &EVENT_SOURCES {
            let id = source.id;
            assert_eq!(value_of(&h, &format!("{id} status")), "Ok", "{id}");
            assert!(!has_value(&h, &format!("{id} reason")), "{id}");
            assert_eq!(
                dot_before(&h, &format!("{id} status")),
                Some(Tone::Good.colour_in(&v)),
                "{id}"
            );
        }
        assert_eq!(value_of(&h, "kraken reason"), OK_WITHOUT_SERIES);
    }
}

/// LA-12: the sources table's count column says what it counts, the successful reads since the service started (one
/// per tick, also when a read delivers no value): it was headed "Samples" and read as values delivered. In both
/// themes.
#[test]
fn the_reads_column_says_what_it_counts() {
    use perfy::ui::pages::sensors::READS_HOVER;
    for look in [DARK, LIGHT] {
        let h = sensors(fixture_source(), look, FixedLocal::default());
        assert!(h.query_by_label("Reads").is_some());
        assert!(h.query_by_label("Samples").is_none());
        let node = h.get_by_label("pdh-cpu reads");
        assert_eq!(
            node.accesskit_node().description().unwrap_or_default(),
            READS_HOVER
        );
    }
}

/// LA-13: a hung source's reason is worded, without the collector's internal detail: "It did not answer within
/// 2 s; Perfy retries it."; it read "It stopped responding; Perfy retries it. Detail: sample() did not return within
/// 2000 ms". In both themes.
#[test]
fn a_hung_source_says_how_long_it_was_waited_for() {
    let status = StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: vec![SourceEntry {
            source: SourceName::new("emi").expect("name"),
            status: SourceStatus::Unavailable {
                reason: ReasonCode::Hung,
                detail: "sample() did not return within 2000 ms".to_owned(),
            },
        }],
    };
    for look in [DARK, LIGHT] {
        let h = sensors(
            trace_source().with_status(status.clone()),
            look,
            FixedLocal::default(),
        );
        assert_eq!(
            value_of(&h, "emi reason"),
            "It did not answer within 2\u{a0}s; Perfy retries it."
        );
    }
}

#[test]
fn the_fixture_sources_are_listed_with_their_metrics() {
    let h = sensors(fixture_source(), DARK, FixedLocal::default());
    for source in [
        "rmsdk",
        "pawnio",
        "adlx",
        "adl",
        "kraken",
        "agent",
        "presentmon",
    ] {
        let known = perfy::ui::source_names::lookup(source);
        assert_eq!(value_of(&h, &format!("{source} status")), "Ok");
        assert_eq!(value_of(&h, &format!("{source} source")), known.name);
        assert_eq!(value_of(&h, &format!("{source} feeds")), known.feeds);
        assert!(!has_value(&h, &format!("{source} reason")), "{source}");
    }
}

/// UIR-11: the collector's own cost (`self.*`, formerly on Now's Other card) is listed on About.
#[test]
fn the_collector_process_cost_is_listed() {
    let mut trace = trace();
    let last = trace.frames.last().expect("frames").clone();
    let id = perfy_model::identity::SeriesId(
        trace
            .header
            .series
            .iter()
            .map(|s| s.id.0)
            .max()
            .unwrap_or(0)
            + 1,
    );
    trace.header.series.push(perfy_replay::trace::TraceSeries {
        id,
        group: last.group,
        desc: perfy_model::metrics::desc(
            "self.threads",
            perfy_model::identity::EntityKey::parse("sys").expect("key"),
            "collector",
        )
        .expect("catalogued"),
    });
    let frame = trace.frames.last_mut().expect("frames");
    frame.samples.push((
        id,
        perfy_model::frame::Sample {
            value: Some(40.0),
            flags: perfy_model::frame::SampleFlags::NONE,
        },
    ));
    for look in [DARK, LIGHT] {
        let h = sensors(
            perfy::ui::source::trace::TraceSource::new(trace.clone()),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        assert!(
            value_of(&h, "Collector: Threads").starts_with("40"),
            "{}",
            value_of(&h, "Collector: Threads")
        );
    }
}

/// The statuses of a machine without an agent where every vendor source is unavailable with a long detail.
fn wide_status() -> StatusReply {
    let mut s = status(true);
    let long = "the vendor component reported a long explanation of what went wrong, which the collector \
                passes on as it is, with the folder it looked in and the version it found";
    for (source, reason) in [
        ("adl", ReasonCode::NoAgentInSession),
        ("kraken", ReasonCode::NoAgentInSession),
        ("agent", ReasonCode::NoAgentInSession),
        ("presentmon", ReasonCode::VendorRuntimeMissing),
        ("emi", ReasonCode::DriverNotRunning),
        // R28b-F02: the notice of a restarting part wraps beside its dot.
        ("host-runtime", ReasonCode::PartRestarting),
    ] {
        s.sources.push(SourceEntry {
            source: SourceName::new(source).expect("name"),
            status: SourceStatus::Unavailable {
                reason,
                detail: long.to_owned(),
            },
        });
    }
    s
}

/// UIF-13 (BC-137): with reasons, the Sources table ran past the right edge of the window and cut off Samples.
#[test]
fn the_sources_table_fits_the_window() {
    for look in [DARK, LIGHT] {
        let h = sensors(
            trace_source().with_status(wide_status()),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        let right = h.get_by_label("emi reads").rect().right();
        assert!(right <= SIZE[0], "Samples ends at {right}");
        let reason = h.get_by_label("emi reason").rect().right();
        assert!(reason <= SIZE[0], "the reason ends at {reason}");
        assert_eq!(
            value_of(&h, "Sources summary"),
            "1 of 10 sources Ok; 4 need the agent"
        );
    }
}

/// LB-11 (LA-22): each card of About (Sensors & coverage before DEC-212) ended at its own content (Storage at 639 px, Collector process
/// at 552 px, Perfy health at 1 478 px of a 1600 px window). Every card frame (`Card: <title>`) now spans the page:
/// one left and one right edge, at two window widths, in both themes.
#[test]
fn the_cards_of_sensors_and_coverage_share_one_right_edge() {
    for look in [DARK, LIGHT] {
        for width in [SIZE[0], 1000.0] {
            let mut h = sensors(
                trace_source().with_status(wide_status()),
                look,
                FixedLocal::new(facts(AgentOffer::Available)),
            );
            h.set_size(eframe::egui::vec2(width, 8000.0));
            h.run();
            let cards: Vec<(String, eframe::egui::Rect)> = h
                .query_all_by_label_contains("Card: ")
                .filter_map(|n| Some((n.accesskit_node().label()?, n.rect())))
                .collect();
            let titles: Vec<&str> = cards.iter().map(|(t, _)| t.as_str()).collect();
            for title in [
                "Card: Version and licence",
                "Card: Perfy health",
                "Card: Sources",
            ] {
                assert!(titles.contains(&title), "{width}: {title} in {titles:?}");
            }
            let (first, rect) = &cards[0];
            for (title, r) in &cards {
                assert!(
                    (r.left() - rect.left()).abs() < 0.5 && (r.right() - rect.right()).abs() < 0.5,
                    "{width}: {title} {r:?} against {first} {rect:?}"
                );
            }
            // The page's right edge: the window less its margin and the scroll bar.
            assert!(
                rect.right() > width - 48.0,
                "{width}: the cards reach the page's right edge: {rect:?}"
            );
        }
    }
}

/// About over the wide statuses, with the local checks, in a window `width` points wide.
fn narrow_sensors(width: f32, look: Look) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let app = app_with_local(
        Box::new(InlineFeed::new(trace_source().with_status(wide_status()))),
        look,
        Box::new(FixedLocal::new(facts(AgentOffer::Available))),
    );
    let mut h = egui_kittest::Harness::builder()
        .with_size(eframe::egui::vec2(width, SIZE[1]))
        .with_pixels_per_point(1.0)
        .with_os(eframe::egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut perfy::ui::app::App| app.ui(ui), app);
    h.run();
    open(&mut h, "About");
    h
}

/// The nodes under `node` whose right edge passes `right` (scroll bars left out), as "label right".
fn past_right(node: &egui_kittest::kittest::AccessKitNode<'_>, right: f64, out: &mut Vec<String>) {
    if node.role() != eframe::egui::accesskit::Role::ScrollBar
        && let Some(r) = node.bounding_box()
        && r.x1 > right + 1.0
    {
        out.push(format!(
            "{:?} {:?} ends at {:.0}",
            node.label(),
            node.value(),
            r.x1
        ));
    }
    for c in node.children() {
        past_right(&c, right, out);
    }
}

/// PA-16 (BC-406): at the narrowest window widths (640 points, the window's minimum, and 667) the Sources rows
/// and the local check lines wrap inside the window; before, the table kept a width of 560 points in a horizontal
/// scroll area whose bar is hidden, so the rows ran past the right edge, and the PawnIO line did not wrap.
#[test]
fn the_sources_table_wraps_at_the_narrowest_widths_in_both_themes() {
    for width in [640.0, 667.0] {
        for look in [DARK, LIGHT] {
            let h = narrow_sensors(width, look);
            let mut out = Vec::new();
            past_right(&h.root().accesskit_node(), f64::from(width), &mut out);
            assert!(out.is_empty(), "{width}: {out:#?}");
            let faults = layout::faults(&h);
            assert!(faults.is_empty(), "{width}: {faults:#?}");
        }
    }
}

/// A trace source whose status the test changes (the session reads it at each refresh).
struct Switchable {
    inner: perfy::ui::source::trace::TraceSource,
    status: std::sync::Arc<std::sync::Mutex<StatusReply>>,
}

impl DataSource for Switchable {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, perfy::ui::source::SourceError> {
        self.inner.connect()
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, perfy::ui::source::SourceError> {
        self.inner.status()?;
        Ok(self.status.lock().expect("status").clone())
    }
    fn diagnostics(
        &mut self,
    ) -> Result<perfy_wire::ui::DiagnosticsReply, perfy::ui::source::SourceError> {
        self.inner.diagnostics()
    }
    fn catalog(
        &mut self,
        epoch: u64,
    ) -> Result<perfy_wire::ui::CatalogReply, perfy::ui::source::SourceError> {
        self.inner.catalog(epoch)
    }
    fn inventory(
        &mut self,
    ) -> Result<Option<perfy_wire::ui::InventorySnapshot>, perfy::ui::source::SourceError> {
        self.inner.inventory()
    }
    fn query_series(
        &mut self,
        query: &perfy_wire::ui::SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesData, perfy::ui::source::SourceError> {
        self.inner.query_series(query)
    }
    fn subscribe(
        &mut self,
        selection: perfy_wire::ui::SeriesSelection,
    ) -> Result<u64, perfy::ui::source::SourceError> {
        self.inner.subscribe(selection)
    }
    fn next_push(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<(u64, perfy_wire::ui::Push)>, perfy::ui::source::SourceError> {
        self.inner.next_push(timeout)
    }
    fn top_processes(
        &mut self,
    ) -> Result<Option<perfy::ui::source::TopProcesses>, perfy::ui::source::SourceError> {
        self.inner.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<perfy_model::time::Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, perfy::ui::source::SourceError> {
        self.inner.advice(at)
    }
    fn compare(
        &mut self,
        request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, perfy::ui::source::SourceError> {
        self.inner.compare(request)
    }
}

/// UIF-26 (BC-133): the Start buttons stay disabled while a start is pending, and the note goes once the
/// collector lists the agent.
#[test]
fn a_pending_start_disables_the_buttons_until_the_agent_is_listed() {
    for look in [DARK, LIGHT] {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(status(true)));
        let source = Switchable {
            inner: trace_source(),
            status: shared.clone(),
        };
        let clock = std::sync::Arc::new(perfy_model::time::ManualClock::new(last_tick(&trace())));
        let local = FixedLocal::new(facts(AgentOffer::Available));
        let starts = local.starts();
        let app = perfy::ui::app::App::new(perfy::ui::app::AppConfig {
            feed: Box::new(InlineFeed::with_clock(source, clock.clone())),
            clock: clock.clone(),
            zone: zone(),
            prefs_store: None,
            prefs: perfy::ui::prefs::Prefs {
                theme: look.theme,
                number_style: look.numbers,
            },
            local: Box::new(local),
            endpoint: None,
            reconnector: None,
        });
        let mut h = harness(app);
        h.run();
        open(&mut h, "About");
        let buttons = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>| {
            h.query_all_by_label("Start Perfy agent")
                .map(|n| n.accesskit_node().is_disabled())
                .collect::<Vec<bool>>()
        };
        assert_eq!(buttons(&h), vec![false, false]);
        click_first_start(&mut h);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(buttons(&h), vec![true, true]);
        assert!(has_value(&h, "Agent start result"));
        // A status refresh that still lists no agent keeps them disabled.
        clock.advance_micros(5_000_000);
        h.run();
        assert_eq!(buttons(&h), vec![true, true]);
        // The agent is listed: the note goes (and the offer with it).
        *shared.lock().expect("status") = status(false);
        clock.advance_micros(5_000_000);
        h.run();
        assert!(!has_value(&h, "Agent start result"));
        assert!(value_of(&h, "Agent").starts_with("An agent serves"));
        assert_eq!(h.state().pending_agent_start(), None);
    }
}

/// A start whose agent never shows up does not disable the button for good.
#[test]
fn a_start_that_is_never_listed_expires() {
    let clock = std::sync::Arc::new(perfy_model::time::ManualClock::new(last_tick(&trace())));
    let app = perfy::ui::app::App::new(perfy::ui::app::AppConfig {
        feed: Box::new(InlineFeed::with_clock(
            trace_source().with_status(status(true)),
            clock.clone(),
        )),
        clock: clock.clone(),
        zone: zone(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: DARK.theme,
            number_style: DARK.numbers,
        },
        local: Box::new(FixedLocal::new(facts(AgentOffer::Available))),
        endpoint: None,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    open(&mut h, "About");
    click_first_start(&mut h);
    assert!(h.state().pending_agent_start().is_some());
    clock.advance_micros(31_000_000);
    h.run();
    assert_eq!(h.state().pending_agent_start(), None);
}

/// BC-137, same class: a long inventory value wraps inside the window.
#[test]
fn a_long_inventory_value_fits_the_window() {
    let value = "word ".repeat(50);
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&trace()),
        items: vec![perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new("bios.vendor").expect("key"),
            value: value.clone(),
        }],
    };
    let h = components(
        trace_source().with_inventory(inventory),
        DARK,
        FixedLocal::default(),
    );
    let right = h
        .get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, "BIOS vendor")
        .rect()
        .right();
    assert!(right <= SIZE[0], "the value ends at {right}");
}

/// BC-137, same class: the runtime trust lines of the local checks wrap inside the window.
#[test]
fn the_local_check_lines_fit_the_window() {
    let h = components(
        trace_source().with_status(status(true)),
        DARK,
        FixedLocal::new(facts(AgentOffer::Available)),
    );
    let right = h.get_by_label("atiadlxx.dll trust").rect().right();
    assert!(right <= SIZE[0], "the line ends at {right}");
}

/// UIR-41, UIF-66: the inventory is grouped by component with display labels; the rated and configured memory
/// speeds share one row; the raw keys are the hover text and the accessible description.
#[test]
fn the_inventory_is_grouped_with_rated_and_configured_speeds_on_one_row() {
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&trace()),
        items: vec![
            item("bios.version", "1.B0"),
            item("memory.0.configured_speed", "4800 MT/s"),
            item("memory.0.locator", "DIMMA2"),
            item("memory.0.speed", "6000 MT/s"),
            item("gpu.0.vram", "16 GiB"),
            item("power.plan", "Balanced"),
        ],
    };
    for look in [DARK, LIGHT] {
        let h = components(
            trace_source().with_inventory(inventory.clone()),
            look,
            FixedLocal::default(),
        );
        for group in ["BIOS and board", "Memory", "GPU", "OS"] {
            assert!(h.query_by_label(group).is_some(), "{group}");
        }
        assert_eq!(value_of(&h, "BIOS version"), "1.B0");
        assert_eq!(
            value_of(&h, "Memory module 1"),
            "DIMMA2, JEDEC 6000\u{a0}MT/s, configured 4800\u{a0}MT/s"
        );
        let node =
            h.get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, "Memory module 1");
        let description = node.accesskit_node().description().unwrap_or_default();
        assert!(
            description.contains("memory.0.speed = 6000 MT/s")
                && description.contains("memory.0.configured_speed = 4800 MT/s"),
            "{description}"
        );
    }
}

/// BC-402, BC-403 (PA-12, PA-13): the inventory values of this machine's snapshot in words. Before: "unknown",
/// "hdd", "nvme", "P0 CHANNEL A", "maker Unknown", "rated 4800 MT/s" (beside an advice saying "rated 6000 MT/s
/// (EXPO)"), "2021.8 MiB", "16188.5 MiB", "3840x2160 60.00 Hz", "ABC 1234", "?:\pagefile.sys", the whole service
/// SID and power plan GUID, and "1100 mV" free to wrap between number and unit. LB-13: the service SID only in the
/// hover text (it was cut to "S-1-5-80-32382773..."), the disks numbered by their first drive letter as Now and
/// History name them (they were listed E:, D:, C:), and the service's missing user profile said as a read that did
/// not happen ("no user profile").
#[test]
fn inventory_values_are_written_in_words_in_both_themes() {
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let sid = "S-1-5-80-3238277391-1891473654-1195688043-4149050645-2494734967";
    let guid = "381b4222-f694-41f0-9685-ff5bb260df2e";
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&trace()),
        items: vec![
            // LAP-06: a laptop's battery, chassis, lid and Modern Standby facts.
            item("battery.count", "1"),
            item("battery.0.chemistry", "LiP"),
            item("battery.0.design", "72.0 Wh"),
            item("battery.0.kind", "system"),
            item("battery.0.maker", "SMP"),
            item("battery.0.name", "DELL 7FMXV9A"),
            item("battery.0.units", "mWh"),
            item("sleep.modern_standby", "yes"),
            item("system.chassis", "all_in_one"),
            item("system.lid", "no"),
            item("disk.0.bus", "usb"),
            item("disk.0.class", "unknown"),
            item("disk.0.model", "SanDisk Ultra USB 3.0"),
            item("disk.0.volumes", "E:"),
            item("disk.1.class", "hdd"),
            item("disk.1.model", "WDC WD80EAZZ-00BKLB0"),
            item("disk.1.volumes", "D:"),
            item("disk.2.bus", "nvme"),
            item("disk.2.class", "nvme"),
            item("disk.2.model", "WD_BLACK SN850X 4000GB"),
            item("disk.2.volumes", "C:"),
            item("display.0.mode", "3840x2160 60.00 Hz"),
            item("display.0.monitor", "ABC 1234"),
            item("display.0.name", "LS32R75"),
            item("gpu.0.name", "AMD Radeon(TM) Graphics"),
            item("gpu.0.vram", "2021.8 MiB"),
            item("gpu.0.bar_max", "256 MiB"),
            item("gpu.1.name", "AMD Radeon RX 9070"),
            item("gpu.1.vram", "16188.5 MiB"),
            item("memory.0.bank", "P0 CHANNEL A"),
            item("memory.0.configured_speed", "4800 MT/s"),
            item("memory.0.configured_voltage", "1100 mV"),
            item("memory.0.locator", "DIMMA2"),
            item("memory.0.manufacturer", "Unknown"),
            item("memory.0.part_number", "F5-6000J3040G32GX2-FX5"),
            item("memory.0.size", "32 GiB"),
            item("memory.0.speed", "4800 MT/s"),
            item("memory.0.type", "DDR5"),
            item("memory.slot.0.bank", "P0 CHANNEL B"),
            item("memory.slot.0.locator", "DIMMB1"),
            item("memory.slot.0.populated", "no"),
            item("pagefile.config", "?:\\pagefile.sys"),
            item("pagefile.files", "C:\\pagefile.sys"),
            item("pagefile.mode", "automatic"),
            item(
                "path.001.acl",
                &format!("writable by service accounts only: {sid}"),
            ),
            item("power.plan", "Balanced"),
            item("power.plan_guid", guid),
            item("wsl.config", "no user profile"),
        ],
    };
    let nb = '\u{a0}';
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let h = components(
            trace_source().with_inventory(inventory.clone()),
            look,
            FixedLocal::default(),
        );
        for (row, shown) in [
            // LB-13: by drive letter.
            (
                "Disk 1",
                "WD_BLACK SN850X 4000GB, NVMe SSD, NVMe bus, volumes C:".to_owned(),
            ),
            ("Disk 2", "WDC WD80EAZZ-00BKLB0, HDD, volumes D:".to_owned()),
            (
                "Disk 3",
                "SanDisk Ultra USB 3.0, unknown medium, USB, volumes E:".to_owned(),
            ),
            (
                "Display 1",
                // LA-24: the monitor's id is in the hover text.
                format!("LS32R75, 3840{nb}\u{d7}{nb}2160, 60.00{nb}Hz"),
            ),
            (
                "GPU 1",
                format!(
                    "AMD Radeon(TM) Graphics, {}{nb}GiB, BAR 256{nb}MiB",
                    p.number(2.0, 1)
                ),
            ),
            (
                "GPU 2",
                format!("AMD Radeon RX 9070, {}{nb}GiB", p.number(15.8, 1)),
            ),
            (
                "Memory module 1",
                format!(
                    "DIMMA2, 32{nb}GiB, DDR5, F5-6000J3040G32GX2-FX5, JEDEC 4800{nb}MT/s, rated 6000{nb}MT/s \
                     (EXPO), configured 4800{nb}MT/s, {}{nb}V, channel A",
                    p.number(1.10, 2)
                ),
            ),
            (
                "Memory slot 1",
                "DIMMB1, populated no, channel B".to_owned(),
            ),
            // LC-19: one row for the page file, its setting and its files.
            (
                "Page file",
                "managed by Windows on all drives; in use: C:\\pagefile.sys".to_owned(),
            ),
            // LA-24: the plan's GUID is in the hover text of its name.
            ("Power plan", "Balanced".to_owned()),
            // LAP-06: capacities in mWh, the norm, are not said.
            (
                "Battery 1",
                format!("DELL 7FMXV9A, SMP, system battery, LiP, design 72.0{nb}Wh"),
            ),
            ("Batteries", "1".to_owned()),
            ("Chassis", "all-in-one".to_owned()),
            ("Lid", "no".to_owned()),
            ("Modern Standby", "yes".to_owned()),
            (
                "WSL configuration",
                "not read yet: Perfy's agent reads it once you are signed in".to_owned(),
            ),
        ] {
            assert_eq!(value_of(&h, row), shown, "{row}");
        }
        // LC-19: they were three rows for one setting.
        assert!(!has_value(&h, "Page file setting"));
        assert!(!has_value(&h, "Page files"));
        // LB-13: who can write, without the SID, which is in the hover text.
        assert_eq!(
            value_of(&h, "PATH entry 2"),
            "writable by service accounts only"
        );
        let node = h.get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, "PATH entry 2");
        let description = node.accesskit_node().description().unwrap_or_default();
        assert!(
            description.contains(&format!(
                "path.001.acl = writable by service accounts only: {sid}"
            )),
            "{description}"
        );
        // The received values stay in the hover text and the accessible description.
        assert!(!has_value(&h, "Power plan id"));
        let node = h.get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, "Power plan");
        let description = node.accesskit_node().description().unwrap_or_default();
        assert!(
            description.contains(&format!("power.plan_guid = {guid}")),
            "{description}"
        );
        let node = h.get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, "Display 1");
        let description = node.accesskit_node().description().unwrap_or_default();
        assert!(
            description.contains("display.0.monitor = ABC 1234"),
            "{description}"
        );
    }
}

/// BC-404 (PA-14): before the first block is sealed the Storage card says so instead of "Stored samples 0" and
/// "Bytes per sample –", and both rows say which samples they count.
#[test]
fn the_storage_rows_count_sealed_samples_and_say_so_in_both_themes() {
    use perfy::ui::pages::sensors::{NONE_SEALED, SEALED_HOVER};
    for look in [DARK, LIGHT] {
        let mut h = sensors(trace_source(), look, FixedLocal::default());
        {
            let d = h
                .state_mut()
                .model
                .diagnostics
                .as_mut()
                .expect("diagnostics");
            d.stored_samples = 0;
            d.stored_sample_bytes = 0;
        }
        h.run();
        for name in ["Stored samples", "Bytes per sample"] {
            assert_eq!(value_of(&h, name), NONE_SEALED, "{name}");
            let node = h.get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, name);
            let description = node.accesskit_node().description().unwrap_or_default();
            assert_eq!(description, SEALED_HOVER, "{name}");
        }
        assert!(h.query_by_label("Samples in sealed blocks").is_some());
    }
}

/// BC-405 (PA-15): the disk and the GPU counters both write under `pdh` and each report a status; the Sources
/// table listed "GPU and disk counters · pdh" twice. One row per source name, with the worse status, and the
/// summary counts it once.
/// Item 647 review (BC-3900): right after the service starts, its status has the state Starting and no source. About's
/// Sources card read it as "0 of 0 sources Ok" above an empty table; it now waits for the service's status, as before
/// the first status, for that reply and for a running service's reply that lists no source. In both themes.
#[test]
fn a_status_sent_while_the_service_starts_waits_for_the_service_on_about_in_both_themes() {
    use perfy::ui::pages::sensors::WAITING_FOR_STATUS;
    for state in [ServiceState::Starting, ServiceState::Running] {
        let s = StatusReply {
            state,
            config_error: false,
            no_agent_in_session: false,
            sources: Vec::new(),
        };
        for look in [DARK, LIGHT] {
            let h = sensors(
                trace_source().with_status(s.clone()),
                look,
                FixedLocal::default(),
            );
            assert_eq!(
                (
                    h.query_by_label(WAITING_FOR_STATUS).is_some(),
                    h.query_by_label("Sources summary").is_some()
                ),
                (true, false),
                "{state:?}"
            );
        }
    }
}

#[test]
fn a_source_name_reported_by_two_providers_is_one_row_in_both_themes() {
    let mut s = status(false);
    for st in [
        SourceStatus::Ok,
        SourceStatus::Degraded {
            reason: ReasonCode::NotPresent,
            detail: "no GPU engine counters".to_owned(),
        },
    ] {
        s.sources.push(SourceEntry {
            source: SourceName::new("pdh").expect("name"),
            status: st,
        });
    }
    for look in [DARK, LIGHT] {
        let h = sensors(
            trace_source().with_status(s.clone()),
            look,
            FixedLocal::default(),
        );
        assert_eq!(h.query_all_by_label("pdh source").count(), 1);
        assert_eq!(value_of(&h, "pdh status"), "Degraded");
        assert_eq!(
            value_of(&h, "Sources summary"),
            "1 of 5 sources Ok; 1 needs the agent"
        );
    }
}

/// The status of a desktop: no battery, no Wi-Fi adapter and no SATA drive (each `NotPresent`), next to a drive
/// source that fails, a non-device source that reports `NotPresent` (PawnIO not installed) and [`status`]'s four.
fn desktop_status() -> StatusReply {
    let mut s = status(true);
    let unavailable = |reason| SourceStatus::Unavailable {
        reason,
        detail: String::new(),
    };
    for (source, st) in [
        ("battery", unavailable(ReasonCode::NotPresent)),
        ("wlan", unavailable(ReasonCode::NotPresent)),
        ("ata", unavailable(ReasonCode::NotPresent)),
        (
            "nvme",
            SourceStatus::Degraded {
                reason: ReasonCode::NotPresent,
                detail: "one drive of two answers".to_owned(),
            },
        ),
        ("presentmon", unavailable(ReasonCode::NotPresent)),
    ] {
        s.sources.push(SourceEntry {
            source: SourceName::new(source).expect("name"),
            status: st,
        });
    }
    s
}

/// DEC-167 (#122): the summary counted a desktop's battery, Wi-Fi and SATA sources as not Ok. They are counted
/// apart; a degraded drive source and a non-device `NotPresent` stay in the count. Both themes, wide and narrow:
/// the summary wraps inside the window.
#[test]
fn sources_without_their_device_are_counted_apart_in_both_themes() {
    for look in [DARK, LIGHT] {
        for width in [SIZE[0], perfy::ui::MIN_WINDOW_SIZE[0]] {
            let mut h = sensors(
                trace_source().with_status(desktop_status()),
                look,
                FixedLocal::new(facts(AgentOffer::Available)),
            );
            h.set_size(eframe::egui::vec2(width, 8000.0));
            h.run();
            assert_eq!(
                value_of(&h, "Sources summary"),
                "1 of 6 sources Ok; 3 have no device on this computer; 1 needs the agent",
                "{width}"
            );
            let right = h
                .get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, "Sources summary")
                .rect()
                .right();
            assert!(right <= width, "{width}: the summary ends at {right}");
        }
    }
}

/// DEC-167: one source without its device reads "has"; without any, the summary is as before.
#[test]
fn one_source_without_its_device_is_counted_in_the_singular() {
    let mut s = status(false);
    s.sources.push(SourceEntry {
        source: SourceName::new("battery").expect("name"),
        status: SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: String::new(),
        },
    });
    let h = sensors(trace_source().with_status(s), DARK, FixedLocal::default());
    assert_eq!(
        value_of(&h, "Sources summary"),
        "1 of 4 sources Ok; 1 has no device on this computer; 1 needs the agent"
    );
    let h = sensors(
        trace_source().with_status(status(false)),
        LIGHT,
        FixedLocal::default(),
    );
    assert_eq!(
        value_of(&h, "Sources summary"),
        "1 of 4 sources Ok; 1 needs the agent"
    );
}

/// Item 623 (R-B-22, BC-3792): on a PC whose only GPU is AMD's, NVIDIA's library has nothing to read, so without an
/// agent it is counted and worded as a source without its device, not as one that needs the agent; the Start button
/// stays on the AMD library's row. Both themes.
#[test]
fn a_gpu_library_of_another_vendor_has_no_device_without_the_agent_in_both_themes() {
    let mut s = status(true);
    s.sources.push(SourceEntry {
        source: SourceName::new("nvml").expect("name"),
        status: SourceStatus::Unavailable {
            reason: ReasonCode::NoAgentInSession,
            detail: String::new(),
        },
    });
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: perfy_model::time::Timestamp::from_secs(1),
        items: vec![perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new("gpu.0.device").expect("key"),
            value: "1002:7550".to_owned(),
        }],
    };
    for look in [DARK, LIGHT] {
        let h = sensors(
            trace_source()
                .with_status(s.clone())
                .with_inventory(inventory.clone()),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        assert_eq!(
            value_of(&h, "Sources summary"),
            "1 of 4 sources Ok; 1 has no device on this computer; 1 needs the agent"
        );
        assert_eq!(value_of(&h, "nvml status"), "Unavailable");
        assert_eq!(
            value_of(&h, "nvml reason"),
            "No NVIDIA GPU on this computer: this library has nothing to read."
        );
        assert_eq!(
            value_of(&h, "adlx reason"),
            "The Perfy agent is not running in this session."
        );
    }
}

/// Item 622 (BC-3783, BC-3784): a desktop without an ACPI thermal zone is counted with the sources without their
/// device, and a source that is switched off is named by its own clause; the two faults of [`status`] (PawnIO
/// exposed, the hardware sensors service not running) stay in the total as not Ok without a clause (DEC-167). The
/// live summary read "14 of 21 sources Ok; 1 has no device; 5 need the agent" over 22 rows, leaving the thermal
/// zones and an off source unexplained. Both themes.
#[test]
fn a_missing_thermal_zone_and_an_off_source_are_named_in_the_summary() {
    let mut s = status(true);
    for (source, st) in [
        (
            "pdh-tz",
            SourceStatus::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: String::new(),
            },
        ),
        (
            "wlan",
            SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            },
        ),
    ] {
        s.sources.push(SourceEntry {
            source: SourceName::new(source).expect("name"),
            status: st,
        });
    }
    for look in [DARK, LIGHT] {
        let h = sensors(
            trace_source().with_status(s.clone()),
            look,
            FixedLocal::default(),
        );
        assert_eq!(
            value_of(&h, "Sources summary"),
            "1 of 5 sources Ok; 1 has no device on this computer; 1 is off; 1 needs the agent",
        );
    }
}

/// Item 622: two sources that are off read "are off", whether Disabled or Unavailable with a reason that reads Off
/// (`DisabledByConfig`, the source's switch in `config.toml`, item 499). With [`desktop_status`]'s sources without
/// their device, this is the longest form of the summary: it wraps inside the window at the minimum width. Both
/// themes.
#[test]
fn two_off_sources_are_counted_in_the_plural_and_the_summary_wraps() {
    let mut s = desktop_status();
    for (source, st) in [
        (
            "kraken",
            SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            },
        ),
        (
            "pdh-tz",
            SourceStatus::Unavailable {
                reason: ReasonCode::DisabledByConfig,
                detail: String::new(),
            },
        ),
    ] {
        s.sources.push(SourceEntry {
            source: SourceName::new(source).expect("name"),
            status: st,
        });
    }
    for look in [DARK, LIGHT] {
        for width in [SIZE[0], perfy::ui::MIN_WINDOW_SIZE[0]] {
            let mut h = sensors(
                trace_source().with_status(s.clone()),
                look,
                FixedLocal::new(facts(AgentOffer::Available)),
            );
            h.set_size(eframe::egui::vec2(width, 8000.0));
            h.run();
            assert_eq!(
                value_of(&h, "Sources summary"),
                "1 of 8 sources Ok; 3 have no device on this computer; 2 are off; 1 needs the agent",
                "{width}"
            );
            let right = h
                .get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, "Sources summary")
                .rect()
                .right();
            assert!(right <= width, "{width}: the summary ends at {right}");
        }
    }
}

/// PA-23 (BC-321, BC-322): the health card in a user's words: the collector's CPU share with the precision a
/// small share needs (before: "0.0 %"), the database's free space in bytes (before: "Free pages 0 of 302") and no
/// second database size.
#[test]
fn the_health_card_speaks_a_user_s_words_in_both_themes() {
    use perfy::ui::pages::health::{counter_lines, cpu_share};
    use perfy_wire::health::{AnalyticsCounters, HealthReply, PageCounts};
    for look in [DARK, LIGHT] {
        let p = profile(look);
        assert_eq!(cpu_share(&p, 0.04), format!("{}\u{a0}%", p.number(0.04, 2)));
        assert_eq!(
            cpu_share(&p, 0.004),
            format!("below {}\u{a0}%", p.number(0.01, 2))
        );
        assert_eq!(cpu_share(&p, 1.25), format!("{}\u{a0}%", p.number(1.25, 1)));
        let reply = HealthReply {
            pages: Some(PageCounts {
                page_size: 4096,
                page_count: 302,
                freelist_count: 0,
            }),
            analytics: Some(AnalyticsCounters {
                queued: 0,
                dropped: 0,
                written: 0,
                errors: 0,
                foreground_refused: 0,
                targets_refused: 0,
            }),
            frame_timing: None,
            disk_full: false,
            store_error: false,
        };
        let lines = counter_lines(&reply, &p);
        let text = |name: &str| {
            lines
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, t)| t.clone())
                .unwrap_or_default()
        };
        assert_eq!(
            text("Health pages"),
            format!(
                "Free space inside the database {} ({}\u{a0}%), reused before the file grows",
                p.storage_size(0),
                p.number(0.0, 1)
            )
        );
        let analytics = text("Health analytics");
        assert!(
            !analytics.contains("targets") && analytics.starts_with("Workload analysis: "),
            "{analytics}"
        );
    }
}

/// UIR-41, UIF-67: the System32 checks run on a worker thread; the page shows "Checking" and keeps drawing meanwhile.
#[test]
fn the_local_checks_run_on_a_worker_and_show_checking() {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    for look in [DARK, LIGHT] {
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().expect("gate");
        let mut h = components(
            trace_source().with_status(status(true)),
            look,
            FixedLocal::gated(facts(AgentOffer::Available), Arc::clone(&gate)),
        );
        assert_eq!(
            value_of(
                &h,
                &perfy::ui::pages::components::checking_name(perfy::ui::support::Component::Gpu)
            ),
            perfy::ui::pages::sensors::CHECKING
        );
        assert!(h.query_by_label("amdadlx64.dll trust").is_none());
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while has_value(
            &h,
            &perfy::ui::pages::components::checking_name(perfy::ui::support::Component::Gpu),
        ) && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
            h.run();
        }
        assert!(
            !has_value(
                &h,
                &perfy::ui::pages::components::checking_name(perfy::ui::support::Component::Gpu)
            ),
            "the check ended"
        );
        assert!(h.query_by_label("amdadlx64.dll trust").is_some());
    }
}

/// LUI-29 (BC-262): the keys the agent and the X3D, BitLocker and network readers write are named in words and
/// grouped, adapters numbered from 1, GUIDs kept out of the shown text and plan item ids left out; before, the rows read
/// "Game mode", "Bitlocker c", "X3d service", "Net 0 alias" under "Other" and "... read by the agent (M4a)". The
/// adapter is the trace's, which its catalogue numbers 1 (BC-3041: an adapter the catalogue does not hold comes
/// after the catalogue's).
#[test]
fn agent_x3d_bitlocker_and_network_keys_are_named_and_grouped_in_both_themes() {
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&trace()),
        items: vec![
            item("game_mode", "on"),
            item("bitlocker.c", "on"),
            item("x3d.service", "stopped"),
            item("x3d.service_start", "automatic"),
            item("net.count", "1"),
            item("net.0.entity", "net/{00000000-0000-0000-0000-000000000001}"),
            item("net.0.alias", "Wi-Fi"),
            item(
                "not_available.bitlocker",
                "shell property System.Volume.BitLockerProtection, read by the agent (M4a)",
            ),
        ],
    };
    for look in [DARK, LIGHT] {
        let h = components(
            trace_source().with_inventory(inventory.clone()),
            look,
            FixedLocal::default(),
        );
        assert_eq!(value_of(&h, "Game Mode"), "on");
        assert_eq!(value_of(&h, "BitLocker C:"), "on");
        assert_eq!(value_of(&h, "X3D service (amd3dvcacheSvc)"), "stopped");
        assert_eq!(value_of(&h, "X3D service start type"), "automatic");
        assert_eq!(value_of(&h, "Network adapters"), "1");
        assert_eq!(value_of(&h, "Network adapter 1"), "Wi-Fi");
        // BC-401: the collector's note on where the agent reads it stays in the hover text; before, it was the
        // shown value.
        assert_eq!(
            value_of(&h, "BitLocker (read by the Perfy agent)"),
            perfy::ui::pages::sensors::NOT_READ_NO_AGENT
        );
        let node = h.get_by_role_and_label(
            eframe::egui::accesskit::Role::Unknown,
            "BitLocker (read by the Perfy agent)",
        );
        let description = node.accesskit_node().description().unwrap_or_default();
        assert_eq!(
            description,
            "not_available.bitlocker = shell property System.Volume.BitLockerProtection, read by the agent"
        );
        assert!(h.query_by_label("Network").is_some(), "the Network group");
        assert!(h.query_by_label("Other").is_none(), "no key falls to Other");
    }
}

/// LUI-48 (BC-322): the page states each fact once and the same way: one database size with its write-ahead log,
/// one uptime (the health card's), one working set (the health card's), and one sentence for a rejected
/// config.toml; before, the Storage card showed the database without its log and a second uptime, the Collector
/// process card a second working set, and the health card said "the defaults are in use" under a Sources line
/// saying "its previous configuration".
#[test]
fn each_collector_fact_is_stated_once_in_both_themes() {
    let mut status = status(false);
    status.config_error = true;
    for look in [DARK, LIGHT] {
        let source = trace_source().with_status(status.clone());
        let mut h = sensors(source, look, FixedLocal::new(facts(AgentOffer::Available)));
        // A trace has no database: the figures a service sends, as the gallery sets them.
        let (db, wal) = (3 * 1024 * 1024 * 1024, 512 * 1024 * 1024);
        {
            let d = h
                .state_mut()
                .model
                .diagnostics
                .as_mut()
                .expect("diagnostics");
            d.db_bytes = db;
            d.wal_bytes = wal;
        }
        h.run();
        let p = profile(look);
        let size = p.storage_size(db + wal);
        assert_eq!(value_of(&h, "Database size"), size);
        // PA-23: the size is stated once, in the Storage card.
        assert!(!value_of(&h, "Health collector").contains("database"));
        assert!(!has_value(&h, "Collector uptime"));
        assert!(!has_value(&h, "Collector: Working set"));
        assert_eq!(
            value_of(&h, "Configuration"),
            perfy::ui::pages::sensors::CONFIG_REJECTED
        );
        let window = value_of(&h, "Service settings file");
        assert!(!window.contains("defaults"), "{window}");
    }
}

/// 487 (R475-F3): a data tree that setup set aside (its permissions were not exactly Perfy's at an upgrade) is named
/// on About's Perfy health card, so its history is not lost from view without a word; without one there is no such
/// line.
#[test]
fn a_data_tree_set_aside_by_setup_is_named_in_both_themes() {
    let aside = r"C:\ProgramData\Perfy.quarantine-20261206T120000Z-0123456789abcdef".to_owned();
    for look in [DARK, LIGHT] {
        let with = FixedLocal::new(LocalFacts {
            set_aside: perfy::ui::local::SetAside {
                paths: vec![aside.clone()],
                more: 2,
            },
            ..facts(AgentOffer::Available)
        });
        let mut h = sensors(trace_source(), look, with);
        h.run();
        let line = value_of(&h, "Health data set aside");
        assert!(line.contains(&format!("{aside} and 2 more.")), "{line}");
        assert!(line.contains("delete them in File Explorer"), "{line}");
        let mut h = sensors(
            trace_source(),
            look,
            FixedLocal::new(facts(AgentOffer::Available)),
        );
        h.run();
        assert!(!has_value(&h, "Health data set aside"));
    }
}

/// GPU-ORDER: the inventory's GPU rows, one `gpu.N.*` group of name and kind per GPU in `gpus` (index order).
fn gpu_inventory(gpus: &[(&str, Option<&str>)]) -> perfy_wire::ui::InventorySnapshot {
    let item = |k: String, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(&k).expect("key"),
        value: v.to_owned(),
    };
    let mut items = Vec::new();
    for (i, (name, kind)) in gpus.iter().enumerate() {
        items.push(item(format!("gpu.{i}.name"), name));
        items.push(item(format!("gpu.{i}.vram"), "16 GiB"));
        if let Some(kind) = kind {
            items.push(item(format!("gpu.{i}.kind"), kind));
        }
    }
    perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&trace()),
        items,
    }
}

/// GPU-ORDER: with an integrated and a discrete GPU, the Sensors inventory lists the discrete GPU first, whatever the
/// order the collector numbered them in, in both themes.
#[test]
fn the_sensors_inventory_lists_the_discrete_gpu_first() {
    let inventory = gpu_inventory(&[
        ("AMD Radeon(TM) Graphics", Some("integrated")),
        ("AMD Radeon RX 9070", Some("discrete")),
    ]);
    for look in [DARK, LIGHT] {
        let h = components(
            trace_source().with_inventory(inventory.clone()),
            look,
            FixedLocal::default(),
        );
        assert!(
            value_of(&h, "GPU 1").starts_with("AMD Radeon RX 9070"),
            "{}",
            value_of(&h, "GPU 1")
        );
        assert!(
            value_of(&h, "GPU 2").starts_with("AMD Radeon(TM) Graphics"),
            "{}",
            value_of(&h, "GPU 2")
        );
    }
}

/// GPU-ORDER: a single GPU, and GPUs of one kind, keep the collector's order.
#[test]
fn the_sensors_inventory_keeps_the_order_of_one_kind_and_of_a_single_gpu() {
    let same_kind = gpu_inventory(&[
        ("Alpha Radeon", Some("integrated")),
        ("Beta Radeon", Some("integrated")),
    ]);
    let h = components(
        trace_source().with_inventory(same_kind),
        LIGHT,
        FixedLocal::default(),
    );
    assert!(value_of(&h, "GPU 1").starts_with("Alpha Radeon"));
    assert!(value_of(&h, "GPU 2").starts_with("Beta Radeon"));

    let single = gpu_inventory(&[("Only Radeon", Some("integrated"))]);
    let h = components(
        trace_source().with_inventory(single),
        LIGHT,
        FixedLocal::default(),
    );
    assert!(value_of(&h, "GPU 1").starts_with("Only Radeon"));
}

/// GPU-ORDER: a GPU without a kind, or with one the collector does not know, counts as not discrete: it is listed
/// after the discrete GPU and does not stop the other GPUs from being listed.
#[test]
fn a_gpu_of_unknown_kind_does_not_hide_the_others() {
    let inventory = gpu_inventory(&[
        ("Unknown Radeon", None),
        ("Discrete Radeon", Some("discrete")),
        ("Odd Radeon", Some("external")),
        ("Integrated Radeon", Some("integrated")),
    ]);
    let h = components(
        trace_source().with_inventory(inventory),
        DARK,
        FixedLocal::default(),
    );
    assert!(value_of(&h, "GPU 1").starts_with("Discrete Radeon"));
    // The others keep the collector's order: a missing or unknown kind is not discrete, like the integrated GPU.
    assert!(value_of(&h, "GPU 2").starts_with("Unknown Radeon"));
    assert!(value_of(&h, "GPU 3").starts_with("Odd Radeon"));
    assert!(value_of(&h, "GPU 4").starts_with("Integrated Radeon"));
}

/// NVML-UI (CP.1, R26-F03): the agent's merged GPU status is Degraded when the NVIDIA source is refused while the AMD
/// one runs, and the collector gives it to every GPU source. Item 309 (decided 2026-11-18): each shows its own state;
/// About lists the NVIDIA source as refused (Failed, in the failure tone) with its reason and the agent's detail
/// without the reason's code name, and the AMD source Ok with the NVIDIA part headed by its name. An AMD-only
/// machine's NVIDIA source (Ok, no series) is not flagged as a silent source. In both themes.
#[test]
fn a_refused_nvidia_source_shows_its_own_state_and_an_amd_only_machine_is_not_flagged() {
    use perfy::ui::pages::sensors::OK_WITHOUT_SERIES;
    use perfy::ui::tone::Tone;
    for look in [DARK, LIGHT] {
        // The fixture machine has ADLX series; the agent reports NVML refused next to ADLX Ok: Degraded, given to
        // each of its GPU sources.
        let mut source = fixture_source();
        source.connect().expect("connects");
        let mut status = source.status().expect("a status");
        status
            .sources
            .retain(|e| !["adlx", "adl", "nvml"].contains(&e.source.as_str()));
        for id in ["adlx", "adl", "nvml"] {
            status.sources.push(SourceEntry {
                source: SourceName::new(id).expect("name"),
                status: SourceStatus::Degraded {
                    reason: ReasonCode::SignatureInvalid,
                    detail: "nvml: SignatureInvalid: signer".to_owned(),
                },
            });
        }
        let mut h = sensors(source.with_status(status), look, FixedLocal::default());
        tall(&mut h);
        assert_eq!(value_of(&h, "nvml status"), "Failed");
        // Item 309 (BC-390): the agent's detail without the reason's code name.
        let refused = perfy::ui::source_names::with_detail(
            &perfy::ui::source_names::source_reason_sentence("nvml", ReasonCode::SignatureInvalid),
            "signer",
        );
        assert!(
            refused.starts_with("The NVIDIA graphics driver is not signed"),
            "{refused}"
        );
        assert_eq!(value_of(&h, "nvml reason"), refused);
        assert_eq!(value_of(&h, "adlx status"), "Ok");
        assert_eq!(
            value_of(&h, "adlx reason"),
            format!("NVIDIA GPU (NVML): {refused}")
        );
        assert_eq!(
            value_of(&h, "nvml source"),
            perfy::ui::source_names::lookup("nvml").name
        );
        let v = visuals(&h);
        assert_eq!(
            dot_before(&h, "nvml status"),
            Some(Tone::Failure.colour_in(&v))
        );
        assert_eq!(
            dot_before(&h, "adlx status"),
            Some(Tone::Good.colour_in(&v))
        );
        // The same machine with NVML listed as Ok and no NVIDIA series: ADLX delivers, nothing is silent.
        let mut source = fixture_source();
        source.connect().expect("connects");
        let mut status = source.status().expect("a status");
        status.sources.retain(|e| e.source.as_str() != "nvml");
        status.sources.push(SourceEntry {
            source: SourceName::new("nvml").expect("name"),
            status: SourceStatus::Ok,
        });
        let mut h = sensors(source.with_status(status), look, FixedLocal::default());
        tall(&mut h);
        assert_eq!(value_of(&h, "nvml status"), "Ok");
        assert!(!has_value(&h, "nvml reason"), "{OK_WITHOUT_SERIES}");
    }
}

/// BC-600: the Storage card keeps its shape while its counters grow digits (samples, bytes per sample, database
/// size), in both themes.
#[test]
fn the_storage_card_keeps_its_shape_when_its_counters_gain_digits() {
    for look in [DARK, LIGHT] {
        let shapes: Vec<Vec<common::shape::Shape>> = [
            (9_999_u64, 9_999_000_u64, 999_000_000_u64),
            (123_456_789, 1_234_567_890, 12_345_678_901),
        ]
        .into_iter()
        .map(|(samples, sample_bytes, db_bytes)| {
            let mut h = sensors(trace_source(), look, FixedLocal::default());
            {
                let d = h
                    .state_mut()
                    .model
                    .diagnostics
                    .as_mut()
                    .expect("diagnostics");
                d.stored_samples = samples;
                d.stored_sample_bytes = sample_bytes;
                d.db_bytes = db_bytes;
            }
            h.run();
            common::shape::snapshot(&h)
        })
        .collect();
        assert!(shapes[0].len() > 20, "{} nodes", shapes[0].len());
        assert_eq!(
            common::shape::differences(&shapes[0], &shapes[1]),
            Vec::<String>::new()
        );
    }
}

/// DEC-134 (P3b, Y-05): a session without an agent is a warning in one place, the banner of Now where the Start
/// button is; the Agent card of About states it in neutral, in both themes.
#[test]
fn the_no_agent_state_is_yellow_on_now_and_neutral_on_sensors() {
    for look in [DARK, LIGHT] {
        let local = FixedLocal::new(facts(AgentOffer::Available));
        let mut h = sensors(trace_source().with_status(status(true)), look, local);
        assert!(value_of(&h, "Agent").starts_with("No Perfy agent in this session"));
        assert_eq!(dot_before(&h, "Agent"), None, "the Agent card has no dot");
        open(&mut h, "Now");
        let v = visuals(&h);
        assert!(value_of(&h, "No agent").starts_with("No Perfy agent in this session"));
        assert_eq!(
            dot_before(&h, "No agent"),
            Some(perfy::ui::widgets::warn_colour_in(&v)),
            "the banner of Now keeps its warning dot"
        );
    }
}

/// R28b-F02 (window part): a part of the collector host that keeps failing (reason 24) is a notice in the warning
/// tone, named as Sensors names the part and saying what is lost meanwhile; a part that works has none, and the
/// part's own row in the Sources table has the warning dot as well. In both themes.
#[test]
fn a_restarting_collector_part_is_a_warning_notice() {
    use perfy::ui::tone::Tone;
    let entry = |source: &str, status| SourceEntry {
        source: SourceName::new(source).expect("name"),
        status,
    };
    let restarting = SourceStatus::Unavailable {
        reason: ReasonCode::PartRestarting,
        detail: "the store keeps failing".to_owned(),
    };
    let mut broken = status(false);
    broken.sources.push(entry("host-store", restarting));
    broken.sources.push(entry("host-runtime", SourceStatus::Ok));
    for look in [DARK, LIGHT] {
        let mut h = sensors(
            trace_source().with_status(broken.clone()),
            look,
            FixedLocal::default(),
        );
        tall(&mut h);
        let v = visuals(&h);
        let notice = value_of(&h, "host-store notice");
        assert!(
            notice.starts_with(
                "Collector store: It keeps failing, so Perfy's service runs without it"
            ) && notice.contains("Measurements: while this part is down, Perfy saves no reading"),
            "{notice}"
        );
        assert_eq!(
            dot_before(&h, "host-store notice"),
            Some(Tone::Attention.colour_in(&v))
        );
        assert_eq!(
            dot_before(&h, "host-store status"),
            Some(Tone::Attention.colour_in(&v))
        );
        assert!(
            h.query_all_by_label("host-runtime notice").next().is_none(),
            "a working part has no notice"
        );
    }
}

/// The fixture's status with the agent's merged detail, a missing agent in each vendor's part, on its GPU sources
/// (item 579), on a computer with one discrete AMD GPU.
fn merged_without_agent() -> impl DataSource + 'static {
    let mut source = fixture_source();
    source.connect().expect("connects");
    let mut status = source.status().expect("a status");
    status
        .sources
        .retain(|e| !["adlx", "adl", "nvml"].contains(&e.source.as_str()));
    for id in ["adlx", "adl", "nvml"] {
        status.sources.push(SourceEntry {
            source: SourceName::new(id).expect("name"),
            status: SourceStatus::Unavailable {
                reason: ReasonCode::NoAgentInSession,
                detail: "adlx: NoAgentInSession; nvml: NoAgentInSession".to_owned(),
            },
        });
    }
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: vec![
            item("gpu.0.device", "1002:7550"),
            item("gpu.0.name", "AMD Radeon RX 9070"),
            item("gpu.0.kind", "discrete"),
        ],
    };
    source.with_status(status).with_inventory(inventory)
}

/// Item 648 (BC-3896): only the collector derives `NoAgentInSession`, so a part of the agent's merged GPU status with
/// that reason reads as a failed read (`Transient`) in About's Sources rows and under Components' GPU, in both
/// sessions, and never says that no agent runs (it replaces item 579's wording of such a part for the window's
/// session). In both themes.
#[test]
fn an_agents_merged_gpu_part_without_an_agent_reads_as_a_failed_read_in_both_sessions() {
    for look in [DARK, LIGHT] {
        for session in [AgentSession::Console, AgentSession::Other] {
            let failed = |id| {
                perfy::ui::source_names::source_reason_sentence_in(
                    session,
                    id,
                    ReasonCode::Transient,
                )
            };
            let expected = format!("{} NVIDIA GPU (NVML): {}", failed("adlx"), failed("nvml"));
            let local = || FixedLocal::new(facts(AgentOffer::Available)).in_session(session);
            let about = sensors(merged_without_agent(), look, local());
            let comps = components(merged_without_agent(), look, local());
            assert_eq!(value_of(&about, "adlx reason"), expected, "{session:?}");
            // NVIDIA's own part is a failed read too, not a missing agent: item 623's line for a library without a
            // device (R-B-22) follows a missing agent or device only, so the row says the failed read.
            assert_eq!(
                value_of(&about, "nvml reason"),
                format!("{} AMD GPU (ADLX): {}", failed("nvml"), failed("adlx")),
                "{session:?}"
            );
            assert_eq!(
                value_of(&comps, "GPU: adlx reason"),
                expected,
                "{session:?}"
            );
        }
    }
}
