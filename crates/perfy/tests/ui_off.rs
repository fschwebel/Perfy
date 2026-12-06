//! A source switched off (DEC-166, ui.md §3.8, BC-2750), through AccessKit in both themes and at narrow widths: the
//! broker's safety stop of PawnIO (`Unavailable{UnexpectedSideEffect}` with the broker's detail, every PawnIO
//! series holding SOURCE_ERROR samples) reads "Off" once per surface, calmly, with the one command that turns it
//! back on; a source turned off in the configuration is Off and weak; any status and detail draws.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::kittest::Queryable;
use perfy::ui::off;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::tone::Tone;
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::SourceName;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_replay::trace::Trace;
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot, SourceEntry, StatusReply};

/// The broker's detail of the live case (2026-11-02).
const DETAIL: &str = "UnexpectedSideEffect: 1 side effect(s): service P9RdrService_x changed type";

/// The reference desktop's facts (Ryzen 9 9950X3D, RX 9070, DDR5, MSI MS-7E49 board).
const THIS_MACHINE: [(&str, &str); 14] = [
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("cpu.vendor", "AuthenticAMD"),
    ("cpu.family", "0x1A"),
    ("cpu.model", "0x44"),
    ("gpu.0.device", "1002:7550"),
    ("gpu.0.name", "AMD Radeon RX 9070"),
    ("gpu.0.kind", "discrete"),
    ("memory.count", "2"),
    ("memory.0.type", "DDR5"),
    ("memory.1.type", "DDR5"),
    ("board.manufacturer", "Micro-Star International Co., Ltd."),
    ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ("disk.0.model", "WD_BLACK SN850X 4000GB"),
    ("net.0.alias", "Ethernet"),
];

fn inventory(trace: &Trace) -> InventorySnapshot {
    InventorySnapshot {
        taken_at: last_tick(trace),
        items: THIS_MACHINE
            .iter()
            .filter_map(|(k, v)| {
                Some(InventoryItem {
                    key: InventoryKey::new(k).ok()?,
                    value: (*v).to_owned(),
                })
            })
            .collect(),
    }
}

/// The vendor fixture with every sample of `source` failed (no value, SOURCE_ERROR), as the collector writes while
/// the broker keeps the source off.
fn failed_trace(source: &str) -> Trace {
    let mut trace = fixture_trace();
    let ids: Vec<_> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.source.as_str() == source)
        .map(|s| s.id)
        .collect();
    for f in &mut trace.frames {
        for (id, sample) in &mut f.samples {
            if ids.contains(id) {
                *sample = Sample {
                    value: None,
                    flags: SampleFlags::SOURCE_ERROR,
                };
            }
        }
    }
    trace
}

fn stop() -> SourceStatus {
    SourceStatus::Unavailable {
        reason: ReasonCode::UnexpectedSideEffect,
        detail: DETAIL.to_owned(),
    }
}

/// The statuses of the fixture's sources, all Ok, with `source` replaced by `status`.
fn status(trace: &Trace, source: &str, status: SourceStatus) -> StatusReply {
    let mut names: Vec<String> = Vec::new();
    for s in &trace.header.series {
        let n = s.desc.key.source.as_str().to_owned();
        if !names.contains(&n) {
            names.push(n);
        }
    }
    StatusReply {
        state: perfy_wire::ui::ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: names
            .into_iter()
            .map(|n| SourceEntry {
                status: if n == source {
                    status.clone()
                } else {
                    SourceStatus::Ok
                },
                source: SourceName::new(&n).expect("name"),
            })
            .collect(),
    }
}

/// PawnIO switched off by the broker.
fn off_source(st: SourceStatus) -> TraceSource {
    let trace = failed_trace("pawnio");
    let reply = status(&trace, "pawnio", st);
    let inv = inventory(&trace);
    TraceSource::new(trace)
        .with_status(reply)
        .with_inventory(inv)
}

/// Every value of the tree that holds `needle`.
fn values_with(
    h: &egui_kittest::Harness<'static, perfy::ui::app::App>,
    needle: &str,
) -> Vec<String> {
    h.query_all_by_label_contains("")
        .filter_map(|n| n.value())
        .filter(|v| v.contains(needle))
        .collect()
}

#[test]
fn the_sources_row_reads_off_with_the_command_and_its_copy_button_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(stop()), look);
        open(&mut h, "About");
        tall(&mut h);
        assert_eq!(value_of(&h, "pawnio status"), "Off");
        assert_eq!(
            dot_before(&h, "pawnio status"),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        assert_eq!(
            value_of(&h, "pawnio reason"),
            off::stop_explanation("pawnio")
        );
        assert_eq!(
            value_of(&h, "pawnio command"),
            r#"reg.exe delete "HKLM\SOFTWARE\Perfy" /v PawnioDisabled /f"#
        );
        assert!(h.query_by_label(off::RUN_AS_ADMIN).is_some());
        assert_eq!(value_of(&h, "pawnio detail"), format!("Detail: {DETAIL}"));
        assert_eq!(
            text_colour(&h, "pawnio detail"),
            Tone::Weak.colour_in(&visuals(&h))
        );
        assert!(values_with(&h, "source error").is_empty());
        h.get_by_label(off::COPY_COMMAND).click();
        h.run();
        assert!(h.query_by_label(off::COPIED).is_some());
    }
}

/// The broker's detail while it cannot write the mark (`supervisor::unwritten_detail`, cut to 64 characters).
const UNWRITTEN_DETAIL: &str = "PawnioDisabled not written: UnexpectedSideEffect: 1 side effect(";

/// The same stop while the broker cannot write `PawnioDisabled` (OFF-EDGE, #120): the collector reports the broker's
/// `CODE_MARK_NOT_WRITTEN` as `StopNotRecorded` (DEC-173).
fn unrecorded() -> SourceStatus {
    SourceStatus::Unavailable {
        reason: ReasonCode::StopNotRecorded,
        detail: UNWRITTEN_DETAIL.to_owned(),
    }
}

/// DEC-173: a stop the broker could not record has no command and no copy button (the delete would find nothing);
/// the row says so, that Perfy tries again about every minute and what ends the stop, with the broker's detail.
#[test]
fn a_stop_not_recorded_shows_no_command_and_says_what_ends_it_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(unrecorded()), look);
        open(&mut h, "About");
        tall(&mut h);
        assert_eq!(value_of(&h, "pawnio status"), "Off");
        assert_eq!(
            dot_before(&h, "pawnio status"),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        assert_eq!(
            value_of(&h, "pawnio reason"),
            "Perfy switched PawnIO off: while its helper started, Windows reported a change it could not rule out \
             as caused by PawnIO. Nothing is wrong with the hardware. The stop could not be recorded yet, so there \
             is no command to run: Perfy tries to record it again about every minute, and the command that turns \
             it back on appears here once it is recorded."
        );
        assert_eq!(
            value_of(&h, "pawnio end"),
            "If Perfy still cannot record the stop when Perfy's hardware sensors service stops (for example when Windows \
             restarts), the stop ends and Perfy tries PawnIO again when the service starts."
        );
        assert!(!has_value(&h, "pawnio command"));
        assert!(h.query_by_label(off::COPY_COMMAND).is_none());
        assert!(h.query_by_label(off::RUN_AS_ADMIN).is_none());
        assert!(values_with(&h, "reg.exe").is_empty());
        assert_eq!(
            value_of(&h, "pawnio detail"),
            format!("Detail: {UNWRITTEN_DETAIL}")
        );
        assert!(values_with(&h, "source error").is_empty());
    }
}

/// DEC-173: Now's notice of a stop not recorded says so, and its button "Details" opens the source's row; the
/// Hardware support card reads Off as for the recorded stop, and nothing names the reason's variant.
#[test]
fn the_now_notice_of_a_stop_not_recorded_says_so_in_both_themes() {
    use perfy::ui::pages::support::state_name;
    use perfy::ui::support::Component;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(unrecorded()), look);
        tall(&mut h);
        let name = off::notice_name("pawnio");
        assert_eq!(
            value_of(&h, &name),
            "Board sensors are off: Perfy switched PawnIO off after a safety check and could not record the stop \
             yet. CCD, DIMM and board temperatures, voltages and fans are not read."
        );
        assert_eq!(
            dot_before(&h, &name),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        assert!(values_with(&h, "StopNotRecorded").is_empty());
        // Review of #120 I-1: nothing can turn it back on yet, so the button is "Details", not "How to ...".
        assert!(h.query_by_label(off::HOW_TO).is_none());
        h.get_by_label(off::DETAILS).click();
        h.run();
        // DEC-212: Components, at what Perfy reads through PawnIO.
        assert_eq!(h.state().page, perfy::ui::app::Page::Components);
        assert!(has_value(&h, "Board sensors: pawnio end"));
        assert_eq!(value_of(&h, &state_name(Component::Board)), "Off");
        assert!(values_with(&h, "StopNotRecorded").is_empty());
    }
}

/// DEC-173: once the broker wrote the mark (code 0, so the collector reports `UnexpectedSideEffect` again) the row
/// shows the command; the Ryzen Master SDK's stop not recorded has none.
#[test]
fn the_command_comes_with_the_recorded_stop_only() {
    let mut h = source_harness(off_source(unrecorded()), DARK);
    open(&mut h, "About");
    tall(&mut h);
    assert!(!has_value(&h, "pawnio command"));
    let trace = failed_trace("pawnio");
    let recorded = status(&trace, "pawnio", stop());
    h.state_mut()
        .model
        .apply(perfy::ui::source::Event::Status(recorded));
    h.run();
    assert_eq!(
        value_of(&h, "pawnio command"),
        r#"reg.exe delete "HKLM\SOFTWARE\Perfy" /v PawnioDisabled /f"#
    );
    assert!(!has_value(&h, "pawnio end"));
    let trace = failed_trace("rmsdk");
    let reply = status(&trace, "rmsdk", unrecorded());
    let inv = inventory(&trace);
    let mut h = source_harness(
        TraceSource::new(trace)
            .with_status(reply)
            .with_inventory(inv),
        LIGHT,
    );
    open(&mut h, "About");
    tall(&mut h);
    assert!(!has_value(&h, "rmsdk command"));
    assert!(value_of(&h, "rmsdk end").contains("Perfy tries the Ryzen Master SDK again"));
}

#[test]
fn the_now_page_has_one_off_notice_and_no_source_error_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(stop()), look);
        tall(&mut h);
        let name = off::notice_name("pawnio");
        assert_eq!(
            value_of(&h, &name),
            "Board sensors are off: Perfy switched PawnIO off after a safety check. CCD, DIMM and board \
             temperatures, voltages and fans are not read."
        );
        assert_eq!(
            dot_before(&h, &name),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        assert!(
            values_with(&h, "source error").is_empty(),
            "{:?}",
            values_with(&h, "source error")
        );
        // The Hardware support line does not fire for an off source.
        assert!(!has_value(&h, perfy::ui::pages::support::NOTICE));
        // No nested parentheses in the short lines.
        assert!(values_with(&h, "(PawnIO))").is_empty());
        // The Board card holds one weak line and no rows of PawnIO.
        let line = "Board temperatures, voltages and fans";
        assert_eq!(value_of(&h, line), off::short_state("pawnio"));
        assert_eq!(text_colour(&h, line), Tone::Weak.colour_in(&visuals(&h)));
        assert!(h.query_all_by_label_contains("CPU_FAN1").next().is_none());
        assert!(
            h.query_by_label(perfy::ui::pages::now::UNIDENTIFIED_INPUTS)
                .is_none()
        );
        // Only the notice is in the attention tone among the lines that name PawnIO.
        let named: Vec<String> = values_with(&h, "PawnIO")
            .into_iter()
            .filter(|v| !v.starts_with("not read while ") && !v.starts_with("Not read while "))
            .collect();
        assert_eq!(named.len(), 1, "{named:?}");
    }
}

/// DEC-212: "How to turn it back on" opens Components with the rows of the components read through PawnIO open
/// (the board sensors, and the CPU and the memory where it reads them), scrolled to the board's What Perfy reads,
/// whose PawnIO line has the command; its "Show in Sources" link opens About at PawnIO's row. In both themes.
#[test]
fn how_to_turn_it_back_on_opens_what_perfy_reads_and_links_to_the_sources_row() {
    use egui_kittest::kittest::NodeT;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(stop()), look);
        h.get_by_label(off::HOW_TO).click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Components);
        let in_view = |h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str| {
            let r = h
                .get_by_role_and_label(eframe::egui::accesskit::Role::Unknown, name)
                .rect();
            r.top() >= 0.0 && r.bottom() <= SIZE[1]
        };
        assert_eq!(value_of(&h, "Board sensors: pawnio status"), "Off");
        assert!(in_view(&h, "BIOS and board: What Perfy reads"), "{look:?}");
        assert_eq!(
            value_of(&h, "Board sensors: pawnio command"),
            r#"reg.exe delete "HKLM\SOFTWARE\Perfy" /v PawnioDisabled /f"#
        );
        for row in ["BIOS and board", "CPU"] {
            let open = h
                .get_by_label(&format!("Component: {row}"))
                .accesskit_node()
                .data()
                .is_expanded();
            assert_eq!(open, Some(true), "{row}");
        }
        h.get_by_label(&perfy::ui::pages::components::link_name(
            perfy::ui::support::Component::Board,
            "pawnio",
        ))
        .click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::About);
        assert!(in_view(&h, "pawnio status"), "{look:?}: the Sources row");
    }
}

#[test]
fn a_dismissed_off_notice_stays_hidden_until_the_reason_changes() {
    let dir = TempDir::new("off-dismiss");
    let path = dir.0.join("ui.toml");
    let run = |source: TraceSource| {
        let mut h = harness(app(
            Box::new(perfy::ui::source::session::InlineFeed::new(source)),
            DARK,
            Some(perfy::ui::prefs::PrefsStore::at(&path)),
            None,
        ));
        h.run();
        h
    };
    let name = off::notice_name("pawnio");
    let mut h = run(off_source(stop()));
    assert!(has_value(&h, &name));
    h.get_by_label(off::DISMISS).click();
    h.run();
    assert!(!has_value(&h, &name));
    drop(h);
    let h = run(off_source(stop()));
    assert!(!has_value(&h, &name));
    drop(h);
    // Another cause of a safety stop (a value the broker could not read gives the same reason) stays hidden; the
    // reason is the key: a source off for a new reason would show again. A source that is Ok again forgets it.
    let trace = fixture_trace();
    let reply = status(&trace, "pawnio", SourceStatus::Ok);
    let inv = inventory(&trace);
    let h = run(TraceSource::new(trace)
        .with_status(reply)
        .with_inventory(inv));
    assert!(!has_value(&h, &name));
    drop(h);
    let h = run(off_source(stop()));
    assert!(has_value(&h, &name));
}

#[test]
fn a_returning_source_says_it_is_back_once() {
    let mut h = source_harness(off_source(stop()), DARK);
    let trace = fixture_trace();
    let ok = status(&trace, "pawnio", SourceStatus::Ok);
    h.state_mut()
        .model
        .apply(perfy::ui::source::Event::Status(ok));
    h.run();
    assert_eq!(
        value_of(&h, &off::back_name("pawnio")),
        off::back_text("pawnio")
    );
    assert_eq!(
        text_colour(&h, &off::back_name("pawnio")),
        Tone::Weak.colour_in(&visuals(&h))
    );
    assert!(!has_value(&h, &off::notice_name("pawnio")));
    assert_eq!(h.query_all_by_label(&off::back_name("pawnio")).count(), 1);
}

#[test]
fn the_hardware_support_card_reads_off_not_partial_in_both_themes() {
    use perfy::ui::pages::components::SUMMARY;
    use perfy::ui::pages::support::{line_name, state_name};
    use perfy::ui::support::Component;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(stop()), look);
        open_components(&mut h);
        assert_eq!(value_of(&h, &state_name(Component::Board)), "Off");
        assert_eq!(value_of(&h, &state_name(Component::Cpu)), "Supported");
        assert_eq!(value_of(&h, &state_name(Component::Memory)), "Supported");
        let summary = value_of(&h, SUMMARY);
        assert!(!summary.contains("partial"), "{summary}");
        assert!(summary.contains("off: BIOS and board"), "{summary}");
        assert!(value_of(&h, &line_name(Component::Board, 0)).contains("safety check"));
        assert_eq!(
            values_with(&h, "CCD temperatures: not read while PawnIO is off.").len(),
            1
        );
        // The off line under the row, weak: an Off component draws no attention (DEC-212).
        let reason = perfy::ui::pages::components::limitation_name("BIOS and board");
        assert!(value_of(&h, &reason).contains("safety check"));
        assert_eq!(text_colour(&h, &reason), Tone::Weak.colour_in(&visuals(&h)));
    }
}

#[test]
fn measurements_say_once_that_the_source_is_off() {
    let mut h = source_harness(off_source(stop()), DARK);
    open(&mut h, "Measurements");
    let lines = values_with(&h, "are off: their series have no data");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        text_colour(&h, &off::history_name("pawnio")),
        Tone::Weak.colour_in(&visuals(&h))
    );
}

#[test]
fn components_show_one_off_line_instead_of_dashes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(stop()), look);
        open_components(&mut h);
        for card in ["BIOS and board", "Cooling", "Memory"] {
            let name = format!("{card}: pawnio off");
            assert_eq!(value_of(&h, &name), off::short_sentence("pawnio"), "{card}");
            assert_eq!(text_colour(&h, &name), Tone::Weak.colour_in(&visuals(&h)));
        }
        assert!(values_with(&h, "source error").is_empty());
        assert!(values_with(&h, "(PawnIO))").is_empty());
    }
}

#[test]
fn a_configuration_switch_off_reads_off_and_weak_on_its_row() {
    let config = SourceStatus::Disabled {
        reason: ReasonCode::DisabledByConfig,
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(config.clone()), look);
        open(&mut h, "About");
        tall(&mut h);
        assert_eq!(value_of(&h, "pawnio status"), "Off");
        assert_eq!(
            dot_before(&h, "pawnio status"),
            Some(Tone::Weak.colour_in(&visuals(&h)))
        );
        assert!(!has_value(&h, "pawnio command"));
    }
}

#[test]
fn a_passing_source_keeps_its_rows() {
    let trace = fixture_trace();
    let reply = status(
        &trace,
        "pawnio",
        SourceStatus::Degraded {
            reason: ReasonCode::Contended,
            detail: String::new(),
        },
    );
    let inv = inventory(&trace);
    let mut h = source_harness(
        TraceSource::new(trace)
            .with_status(reply)
            .with_inventory(inv),
        DARK,
    );
    tall(&mut h);
    assert!(!has_value(&h, &off::notice_name("pawnio")));
    assert!(h.query_all_by_label_contains("CPU_FAN1").next().is_some());
}

#[test]
fn any_off_status_draws_on_every_page_at_any_width() {
    let mut statuses: Vec<(&str, SourceStatus)> = Vec::new();
    for r in ReasonCode::all() {
        statuses.push((
            "pawnio",
            SourceStatus::Unavailable {
                reason: *r,
                detail: "\u{202e}\u{0}x".repeat(400),
            },
        ));
    }
    for r in [
        ReasonCode::DisabledByConfig,
        ReasonCode::UnexpectedSideEffect,
        ReasonCode::Hung,
    ] {
        statuses.push(("pawnio", SourceStatus::Disabled { reason: r }));
    }
    statuses.push(("rmsdk", stop()));
    statuses.push(("future-source", stop()));
    for (i, (source, st)) in statuses.into_iter().enumerate() {
        let look = if i % 2 == 0 { DARK } else { LIGHT };
        let trace = failed_trace(source);
        let reply = status(&trace, source, st);
        let inv = inventory(&trace);
        let mut h = source_harness(
            TraceSource::new(trace)
                .with_status(reply)
                .with_inventory(inv),
            look,
        );
        // Every page, Now first (the window opens on it), narrow or wide in turn (each page both ways over the
        // statuses); R477-F8: none falls back to its failure notice.
        for (n, page) in perfy::ui::app::Page::ALL.into_iter().enumerate() {
            let width = if (i + n) % 2 == 0 { 360.0 } else { SIZE[0] };
            let failed = draw_page(&mut h, page, width);
            assert!(failed.is_empty(), "{source} {i}: {failed:?}");
        }
    }
}

#[test]
fn the_ryzen_master_sdk_stop_names_its_own_value() {
    let trace = failed_trace("rmsdk");
    let reply = status(&trace, "rmsdk", stop());
    let inv = inventory(&trace);
    let mut h = source_harness(
        TraceSource::new(trace)
            .with_status(reply)
            .with_inventory(inv),
        DARK,
    );
    open(&mut h, "About");
    tall(&mut h);
    assert_eq!(
        value_of(&h, "rmsdk command"),
        r#"reg.exe delete "HKLM\SOFTWARE\Perfy" /v RmsdkDisabled /f"#
    );
}

#[test]
fn a_configuration_switch_off_has_no_now_notice_and_no_source_error() {
    let config = SourceStatus::Disabled {
        reason: ReasonCode::DisabledByConfig,
    };
    for look in [DARK, LIGHT] {
        let mut h = source_harness(off_source(config.clone()), look);
        tall(&mut h);
        assert!(!has_value(&h, &off::notice_name("pawnio")));
        assert!(values_with(&h, "source error").is_empty());
    }
}

#[test]
fn the_ryzen_master_sdk_notice_names_it() {
    let trace = failed_trace("rmsdk");
    let reply = status(&trace, "rmsdk", stop());
    let inv = inventory(&trace);
    let h = source_harness(
        TraceSource::new(trace)
            .with_status(reply)
            .with_inventory(inv),
        DARK,
    );
    assert!(value_of(&h, &off::notice_name("rmsdk")).starts_with(
        "Ryzen Master SDK readings are off: Perfy switched the Ryzen Master SDK off after a safety check."
    ));
}
