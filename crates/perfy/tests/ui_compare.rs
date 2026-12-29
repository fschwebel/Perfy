//! Behaviour tests of the Compare page through AccessKit (docs/design/ui.md §3.5, ui-review-2026-10-06.md §4.3 and
//! UIR-32), in dark and light themes, with the in-memory trace source answering the collector's documents
//! (`common::docs`): the modes and their default (UIR-D18), the change anchors and run labels from the Advice reply,
//! the request binding of a result (UIR-05) and the result table.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};

fn compare_harness(look: Look) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let source = trace_source()
        .with_advice(docs::advice())
        .with_comparison(docs::comparison());
    let mut h = source_harness(source, look);
    open(&mut h, "Compare");
    h.run();
    h
}

/// H2-11: the Units row offers the workloads Perfy has seen (a user who games and compiles is not offered VR, Local AI,
/// Virtual machine or Media), always the current choice, and all of them while the advice is not known. In both
/// themes.
#[test]
fn the_units_row_offers_only_the_workloads_the_user_runs() {
    for look in [DARK, LIGHT] {
        let h = compare_harness(look);
        for offered in ["All sessions", "Gaming sessions", "Compiling sessions"] {
            assert!(h.query_by_label(offered).is_some(), "{offered}");
        }
        for hidden in [
            "VR sessions",
            "Local AI sessions",
            "Virtual machine sessions",
            "Media sessions",
            "General use sessions",
        ] {
            assert!(h.query_by_label(hidden).is_none(), "{hidden} is offered");
        }
        // Without an answer from the advice, every workload is offered.
        let mut h = source_harness(trace_source().with_comparison(docs::comparison()), look);
        open(&mut h, "Compare");
        h.run();
        assert!(h.query_by_label("Virtual machine sessions").is_some());
    }
}

/// Whether the option `label` is the selected one.
fn selected(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

fn compare(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    h.get_by_label("Compare the windows").click();
    h.run();
    h.run();
}

/// Without advice there is no change anchor: the page opens on two periods of 24 h. Item 623 (R-B-18): the line
/// under the button says to press it and what will show, in the words of the Sessions row; in both themes.
#[test]
fn compare_shows_two_windows_and_waits_for_a_request_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Compare");
        assert!(value_of(&h, "Window A").contains(" to "));
        assert!(value_of(&h, "Window B").contains(" to "));
        assert!(
            selected(&h, "Two periods"),
            "two periods by default without a change event"
        );
        assert_eq!(
            value_of(&h, "Comparability"),
            "Choose the windows and the sessions, then press Compare the windows; the statistics will show here."
        );
    }
}

/// PA-20: the introduction names the runs in words; before, "workload sessions or perfy run runs". Item 623 (R-B-18):
/// it says that perfy run is a command.
#[test]
fn the_introduction_names_labelled_runs_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Compare");
        assert!(h.query_by_label_contains("perfy run runs").is_none());
        assert!(
            h.query_by_label_contains(
                "workload sessions or labelled runs (made with the perfy run command)"
            )
            .is_some()
        );
    }
}

/// BC-132: without an advice reply the change mode says why there is no list, with the error's own cause.
#[test]
fn without_advice_the_change_mode_gives_the_cause() {
    let mut h = trace_harness(LIGHT);
    open(&mut h, "Compare");
    h.get_by_label("Before / after a change").click();
    h.run();
    let why = value_of(&h, "Change");
    assert!(
        why.starts_with("No list of changes: ") && why.contains("a recorded trace has no advice"),
        "{why}"
    );
}

/// LA-14: a change anchor names each fact once: the collector's placeholder for a fact the agent reads
/// ("BitLocker (read by the Perfy agent)") is left out when the same second changed a fact; the anchor read "Memory
/// configured speed, BitLocker (read by the Perfy agent)". In both themes.
#[test]
fn a_change_anchor_names_each_fact_once() {
    use perfy_wire::advice::{EventKind, EventLine};
    let mut reply = docs::advice();
    let at = reply.events[0].at;
    reply.events.push(EventLine {
        at,
        kind: EventKind::Change,
        text: perfy_wire::advice::Line(
            "not_available.bitlocker: shell property System.Volume.BitLockerProtection, read by the agent -> \
             (absent)"
                .to_owned(),
        ),
    });
    for look in [DARK, LIGHT] {
        let source = trace_source()
            .with_advice(reply.clone())
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        let texts: Vec<String> = h
            .query_all_by_label_contains("")
            .flat_map(|n| [n.accesskit_node().label(), n.value()])
            .flatten()
            .filter(|t| t.starts_with("Change: "))
            .collect();
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("Change: Memory configured speed 4800 -> 6000 MT/s")),
            "{texts:?}"
        );
        assert!(
            texts.iter().all(|t| !t.contains("read by the Perfy agent")),
            "{texts:?}"
        );
    }
}

/// N4-UI-01 (BC-04): a GPU renamed at an unchanged PCI id (a driver update) is one change anchor that names the
/// name change; since 85b it read "GPU AMD Radeon RX 9070 removed, GPU AMD Radeon RX 9070 Gaming added" (review
/// probe P1). In both themes.
#[test]
fn a_gpu_renamed_at_its_pci_id_is_one_change_anchor_in_both_themes() {
    use perfy_wire::advice::{EventKind, EventLine};
    let mut reply = docs::advice();
    // The only change, at the fixture's change time, where the page opens.
    reply.events = vec![EventLine {
        at: reply.events[0].at,
        kind: EventKind::Change,
        text: perfy_wire::advice::Line(
            "gpu.0.name: AMD Radeon RX 9070 -> AMD Radeon RX 9070 Gaming".to_owned(),
        ),
    }];
    for look in [DARK, LIGHT] {
        let source = trace_source()
            .with_advice(reply.clone())
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        let texts: Vec<String> = h
            .query_all_by_label_contains("")
            .flat_map(|n| [n.accesskit_node().label(), n.value()])
            .flatten()
            .filter(|t| t.starts_with("Change: GPU"))
            .collect();
        assert!(
            !texts.is_empty()
                && texts.iter().all(|t| {
                    t.starts_with(
                        "Change: GPU name AMD Radeon RX 9070 -> AMD Radeon RX 9070 Gaming, ",
                    )
                }),
            "{texts:?}"
        );
    }
}

/// UIR-D18: with a change event in the last 30 days, the page opens on it, and the windows meet there.
#[test]
fn compare_opens_before_and_after_the_latest_change() {
    for look in [DARK, LIGHT] {
        let h = compare_harness(look);
        assert!(selected(&h, "Before / after a change"));
        let p = profile(look);
        let change = perfy_model::time::Timestamp::from_secs(docs::AT - 2 * 86_400);
        let a = value_of(&h, "Window A");
        let b = value_of(&h, "Window B");
        assert!(a.ends_with(&p.date_time(change)), "{a}");
        assert!(b.starts_with(&p.date_time(change)), "{b}");
    }
}

/// UIR-32, UIF-40: the runs mode lists the labels of the window's runs with their counts and disables the units row.
#[test]
fn the_runs_mode_lists_the_labels_and_disables_the_units() {
    let mut h = compare_harness(DARK);
    h.get_by_label("Runs of a label").click();
    h.run();
    assert!(
        h.get_by_label("Gaming sessions")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        h.get_by_label("Compare the windows")
            .accesskit_node()
            .is_disabled(),
        "no label chosen yet"
    );
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Label:")
        .click();
    h.run();
    h.get_by_label("cargo build -r (1 run)").click();
    h.run();
    assert!(
        !h.get_by_label("Compare the windows")
            .accesskit_node()
            .is_disabled()
    );
}

/// Review of item 623 (R-B-18, BC-3838): the runs mode disables the Sessions row, so its line before a request asks
/// for the label instead of the sessions. In both themes.
#[test]
fn the_runs_mode_asks_for_the_label_before_a_request_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = compare_harness(look);
        h.get_by_label("Runs of a label").click();
        h.run();
        assert_eq!(
            value_of(&h, "Comparability"),
            perfy::ui::pages::compare::BEFORE_REQUEST_RUNS
        );
    }
}

/// Review of item 623 (R-B-18, BC-3838): the result counted "units" (and a "Unit length") under a row captioned
/// Sessions; it counts the runs of a label in the runs mode (and the sessions otherwise:
/// `compare_shows_the_result_table_and_the_not_comparable_frame_above_it`). In both themes.
#[test]
fn a_result_of_the_runs_mode_counts_runs_in_both_themes() {
    use perfy_wire::advice::Line;
    for look in [DARK, LIGHT] {
        let mut comparison = docs::comparison();
        let mut length = comparison.metrics[0].clone();
        length.name = Line("unit length".to_owned());
        comparison.metrics.push(length);
        let source = trace_source()
            .with_advice(docs::advice())
            .with_comparison(comparison);
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        h.get_by_label("Runs of a label").click();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Label:")
            .click();
        h.run();
        h.get_by_label("cargo build -r (1 run)").click();
        h.run();
        compare(&mut h);
        assert_eq!(
            (
                h.query_by_label("A, 4 runs (95 % CI)").is_some(),
                h.query_by_label("Run length").is_some(),
                h.query_by_label_contains("unit").is_none(),
            ),
            (true, true, true),
            "{}",
            value_of(&h, "Result for")
        );
    }
}

#[test]
fn an_invalid_run_label_disables_compare() {
    let mut h = compare_harness(DARK);
    h.get_by_label("Runs of a label").click();
    h.run();
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, "Or type a label:").click();
    h.run();
    h.get_by_role_and_label(role, "Or type a label:")
        .type_text("a;b");
    h.run();
    assert!(value_of(&h, "Compare input").starts_with("labels are"));
    assert!(
        h.get_by_label("Compare the windows")
            .accesskit_node()
            .is_disabled()
    );
}

/// H3-07 (BC-1055): "No perfy run in the last 30 days" is said only when the change list was not capped; with events
/// left out the page says a run may be missing and to type its label. In both themes.
#[test]
fn no_perfy_run_is_said_only_when_the_event_list_was_complete_in_both_themes() {
    use perfy_wire::advice::{EventKind, Line};
    let note = perfy_wire::advice::capped_events_note(300);
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.events.retain(|e| e.kind != EventKind::Run);
        let runs_hint = |advice: perfy_wire::advice::AdviceReply| {
            let source = trace_source()
                .with_advice(advice)
                .with_comparison(docs::comparison());
            let mut h = source_harness(source, look);
            open(&mut h, "Compare");
            h.run();
            h.get_by_label("Runs of a label").click();
            h.run();
            value_of(&h, "Runs hint")
        };
        // HW-REPORT-BUTTON: the command has the full path and PowerShell's `&` (Perfy is not on PATH).
        let hint = perfy::ui::pages::compare::run_hint();
        assert_eq!(
            hint,
            r#"Create runs in PowerShell with: & "C:\Program Files\Perfy\perfy.exe" run --label <label> -- <command>"#
        );
        assert_eq!(
            runs_hint(advice.clone()),
            format!("No perfy run in the last 30 days. {hint}")
        );
        advice.inputs.push(Line(note.clone()));
        assert_eq!(
            runs_hint(advice),
            format!(
                "No perfy run among the events listed. {} more events of the last 30 days are not listed, so a \
                 run may be missing here: type its label. {hint}",
                profile(look).number(300.0, 0)
            )
        );
    }
}

/// Item 554 (BC-3329): the rows the service's read refused (its note among the inputs, `refused_events_note`) leave
/// "no perfy run" unknown too: the page says that a run may be missing, alone or with the cap's note. In both themes.
#[test]
fn refused_event_rows_leave_no_perfy_run_unknown_in_both_themes() {
    use perfy_wire::advice::{EventKind, Line, refused_events_note};
    let cap = perfy_wire::advice::capped_events_note(300);
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.events.retain(|e| e.kind != EventKind::Run);
        let runs_hint = |advice: perfy_wire::advice::AdviceReply| {
            let source = trace_source()
                .with_advice(advice)
                .with_comparison(docs::comparison());
            let mut h = source_harness(source, look);
            open(&mut h, "Compare");
            h.run();
            h.get_by_label("Runs of a label").click();
            h.run();
            value_of(&h, "Runs hint")
        };
        let hint = perfy::ui::pages::compare::run_hint();
        let refused = |rows: u64| Line(refused_events_note(rows, Some("invalid data: mark bits")));
        let mut one = advice.clone();
        one.inputs.push(refused(1));
        assert_eq!(
            runs_hint(one),
            format!(
                "No perfy run among the events listed. 1 event row of the last 30 days could not be read, so a \
                 run may be missing here: type its label. {hint}"
            )
        );
        let mut both = advice.clone();
        both.inputs.push(refused(2));
        both.inputs.push(Line(cap.clone()));
        assert_eq!(
            runs_hint(both),
            format!(
                "No perfy run among the events listed. {} more events of the last 30 days are not listed and 2 \
                 event rows of the last 30 days could not be read, so a run may be missing here: type its label. \
                 {hint}",
                profile(look).number(300.0, 0)
            )
        );
        // A run in the list does not make the rows not read harmless: another one may be among them.
        let mut with_run = docs::advice();
        with_run.inputs.push(refused(3));
        assert!(
            runs_hint(with_run).starts_with(
                "3 event rows of the last 30 days could not be read, so a run may be missing here: type its label."
            )
        );
    }
}

/// Item 554 (BC-3329): with no event listed, the change mode does not say that none happened when event rows were not
/// read, and says so as before when all were. In both themes.
#[test]
fn an_empty_change_list_names_the_event_rows_that_could_not_be_read_in_both_themes() {
    use perfy_wire::advice::{Line, refused_events_note};
    for look in [DARK, LIGHT] {
        let change_text = |inputs: Vec<Line>| {
            let mut advice = docs::advice();
            advice.events.clear();
            advice.inputs = inputs;
            let source = trace_source()
                .with_advice(advice)
                .with_comparison(docs::comparison());
            let mut h = source_harness(source, look);
            open(&mut h, "Compare");
            h.run();
            h.get_by_label("Before / after a change").click();
            h.run();
            value_of(&h, "Change")
        };
        assert_eq!(
            change_text(Vec::new()),
            "No change, annotation or run in the last 30 days"
        );
        assert_eq!(
            change_text(vec![Line(refused_events_note(2, None))]),
            "No change, annotation or run listed in the last 30 days: 2 event rows could not be read"
        );
    }
}

/// H3-04 (BC-1090): a typed start the service would refuse (a year before 2000 or from 2200) is refused in words on
/// the page and disables Compare; a start inside the years is not refused for its year. In both themes.
#[test]
fn a_typed_start_outside_the_service_years_disables_compare_in_both_themes() {
    let role = egui::accesskit::Role::TextInput;
    for look in [DARK, LIGHT] {
        for (start, refused) in [
            ("1999-12-31 10:00", true),
            ("2300-01-01 00:00", true),
            ("2026-10-02 10:00", false),
        ] {
            let mut h = trace_harness_on_compare(look);
            h.get_by_role_and_label(role, "A starts:").click();
            h.run();
            h.get_by_role_and_label(role, "A starts:").type_text(start);
            h.run();
            let disabled = h
                .get_by_label("Compare the windows")
                .accesskit_node()
                .is_disabled();
            if refused {
                assert!(disabled, "{start}");
                assert_eq!(
                    value_of(&h, "Compare input"),
                    "A start: the year must be from 2000 to 2199",
                    "{start}"
                );
            } else {
                assert!(
                    !has_value(&h, "Compare input")
                        || !value_of(&h, "Compare input").contains("the year must be"),
                    "{start}"
                );
            }
        }
    }
}

/// Item 330 (BC-1090): a typed A start more than 20 years before B ends, which the service refuses, is refused in
/// words on the page and disables Compare. In both themes.
#[test]
fn an_a_start_more_than_20_years_before_b_ends_disables_compare_in_both_themes() {
    let role = egui::accesskit::Role::TextInput;
    for look in [DARK, LIGHT] {
        let mut h = trace_harness_on_compare(look);
        h.get_by_role_and_label(role, "A starts:").click();
        h.run();
        h.get_by_role_and_label(role, "A starts:")
            .type_text("2005-06-01 10:00");
        h.run();
        let disabled = h
            .get_by_label("Compare the windows")
            .accesskit_node()
            .is_disabled();
        assert!(disabled, "{look:?}");
        assert_eq!(
            value_of(&h, "Compare input"),
            "A must start at most 20 years before B ends: choose a later A start",
            "{look:?}"
        );
    }
}

/// Bug class BC-480 (Y-13): a result received over an earlier connection says so in plain text without a dot, as
/// History's note; it was in the warning colour. A result for the previous choices keeps its warning dot (Compare
/// again). In both themes.
#[test]
fn a_result_from_an_earlier_connection_is_a_plain_note() {
    use perfy::ui::pages::compare::{BEFORE_DISCONNECTION, PREVIOUS_CHOICES};
    use perfy::ui::tone::Tone;
    for look in [DARK, LIGHT] {
        let mut h = compare_harness(look);
        compare(&mut h);
        // A new connection since the request (a reconnect).
        let at = h.state().model.connected_at.expect("connected");
        h.state_mut().model.connected_at = at.checked_add_micros(1_000_000);
        h.run();
        assert_eq!(value_of(&h, "Result note"), BEFORE_DISCONNECTION);
        assert_eq!(dot_before(&h, "Result note"), None);
        assert_eq!(text_colour(&h, "Result note"), visuals(&h).text_color());
        let mut h = compare_harness(look);
        compare(&mut h);
        h.get_by_label("7 days").click();
        h.run();
        assert_eq!(value_of(&h, "Result note"), PREVIOUS_CHOICES);
        assert_eq!(
            dot_before(&h, "Result note"),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        // LA-06: the dot carries the warning, the explanation is plain.
        assert_eq!(text_colour(&h, "Result note"), visuals(&h).text_color());
    }
}

/// UIF-11 (BC-136): after a reply, changing a choice keeps the result's windows and adds a note.
#[test]
fn a_compare_result_keeps_the_windows_of_its_request() {
    for look in [DARK, LIGHT] {
        let mut h = compare_harness(look);
        let (a, b) = (value_of(&h, "Window A"), value_of(&h, "Window B"));
        compare(&mut h);
        assert!(has_value(&h, "Wall time change"));
        assert!(!has_value(&h, "Result note"));
        h.get_by_label("7 days").click();
        h.run();
        assert_eq!(value_of(&h, "Window A"), a);
        assert_eq!(value_of(&h, "Window B"), b);
        assert_eq!(
            value_of(&h, "Result note"),
            perfy::ui::pages::compare::PREVIOUS_CHOICES
        );
        // The result itself stays.
        assert!(has_value(&h, "Wall time change"));
    }
}

/// UIR-32, UIF-41, UIF-42: glossary names, the change with its share of A and U+2212, the unit count in the header,
/// the direction that is better, and the not-comparable warning with its remedy above the table.
#[test]
fn compare_shows_the_result_table_and_the_not_comparable_frame_above_it() {
    for look in [DARK, LIGHT] {
        let mut h = compare_harness(look);
        compare(&mut h);
        let p = profile(look);
        let n = |v: f64| p.number(v, 1).replace('-', "\u{2212}");
        // H2-09: seconds read as durations (301.5 s is "5 min 02 s"), the interval's bounds are joined by "to"
        // (a comma would read as the decimal comma), and the share has a no-break space before its unit.
        assert_eq!(
            value_of(&h, "Wall time change"),
            format!(
                "\u{2212}{} ({}\u{a0}%) [\u{2212}{} to \u{2212}{}]",
                p.duration(26.0),
                n(-8.6),
                p.duration(28.0),
                p.duration(25.0)
            )
        );
        assert_eq!(
            value_of(&h, "Wall time A"),
            format!(
                "{} [{} to {}]",
                p.duration(302.0),
                p.duration(301.0),
                p.duration(303.0)
            ),
            "n is in the header, not in the cell"
        );
        assert!(
            h.query_by_label("A, 4 sessions (95 % CI)").is_some(),
            "the header carries the session count"
        );
        assert_eq!(value_of(&h, "Wall time better is"), "Lower");
        let comparability = value_of(&h, "Comparability");
        assert!(
            comparability.starts_with("Classifier versions differ")
                && comparability.contains("Choose windows where they match"),
            "{comparability}"
        );
        assert!(
            h.get_by_label("Comparability").rect().bottom()
                < h.get_by_label("Wall time A").rect().top(),
            "the warning is above the table"
        );
        assert_eq!(
            value_of(&h, "Not checked 1"),
            "Not checked: coolant temperature (not measured)"
        );
        assert_eq!(
            value_of(&h, "Limiter shares A"),
            format!("CPU (all cores) {}\u{a0}%", p.number(98.7, 1))
        );
        assert!(value_of(&h, "Result for").starts_with("Result for perfy run label"));
    }
}

/// BC-220, UIR-09: F5 is the page's refresh: it compares the current choices, as "Compare the windows" does, and a
/// result made for earlier choices is replaced by one for the current choices.
#[test]
fn f5_compares_the_current_choices_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = compare_harness(look);
        assert!(!has_value(&h, "Wall time change"));
        h.key_press(egui::Key::F5);
        h.run();
        h.run();
        assert!(has_value(&h, "Wall time change"), "F5 sent the request");
        assert!(!has_value(&h, "Result note"));
        h.get_by_label("7 days").click();
        h.run();
        assert_eq!(
            value_of(&h, "Result note"),
            perfy::ui::pages::compare::PREVIOUS_CHOICES
        );
        h.key_press(egui::Key::F5);
        h.run();
        h.run();
        assert!(
            !has_value(&h, "Result note"),
            "the result is for the current choices"
        );
        assert!(has_value(&h, "Wall time change"));
    }
}

/// The option rows of Compare (UIR-36): each is an AccessKit radio group named by its caption, whose options are
/// radio buttons with their checked state.
#[test]
fn compare_option_rows_are_radio_groups_in_both_themes() {
    use egui::accesskit::{Role, Toggled};
    for look in [DARK, LIGHT] {
        let h = trace_harness_on_compare(look);
        for (caption, options, checked) in [
            ("Compare:", 3, "Two periods"),
            ("Each side:", 5, "24 h"),
            ("Sessions:", 9, "All sessions"),
        ] {
            let group = h.get_by_role_and_label(Role::RadioGroup, caption);
            let buttons: Vec<_> = group.get_all_by_role(Role::RadioButton).collect();
            assert_eq!(buttons.len(), options, "{caption}");
            for b in &buttons {
                let on = b.accesskit_node().label().as_deref() == Some(checked);
                let expected = if on { Toggled::True } else { Toggled::False };
                assert_eq!(b.accesskit_node().toggled(), Some(expected), "{caption}");
            }
        }
    }
}

/// Compare without advice, after one frame.
fn trace_harness_on_compare(look: Look) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = trace_harness(look);
    open(&mut h, "Compare");
    h
}

/// The number of Tab presses from the last side-bar entry (About, drawn before the page) to the focus of
/// "Compare the windows", at most `limit`.
fn tabs_to_compare(
    h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>,
    limit: usize,
) -> usize {
    h.get_by_role_and_label(egui::accesskit::Role::Button, "About")
        .focus();
    h.run();
    for n in 1..=limit {
        h.key_press(egui::Key::Tab);
        h.run();
        if h.get_by_label("Compare the windows").is_focused() {
            return n;
        }
    }
    limit + 1
}

/// UIR-36: an option row is one Tab stop, so the Compare button is at most 6 Tab stops from the page heading (it
/// was 18 with one stop per option).
#[test]
fn the_compare_button_is_at_most_six_tab_stops_from_the_heading() {
    for look in [DARK, LIGHT] {
        // Before / after a change: mode, change, side, units, button.
        let mut h = compare_harness(look);
        assert_eq!(tabs_to_compare(&mut h, 20), 5);
        // Two periods: mode, side, A start, B start, units, button.
        let mut h = trace_harness_on_compare(look);
        assert_eq!(tabs_to_compare(&mut h, 20), 6);
    }
}

/// UIR-36: while an option row has the focus, Right and Left choose the next and previous option, wrapping, and the
/// windows follow.
#[test]
fn left_and_right_change_a_focused_option_row() {
    use egui::accesskit::Role;
    for look in [DARK, LIGHT] {
        let mut h = trace_harness_on_compare(look);
        h.get_by_role_and_label(Role::RadioGroup, "Each side:")
            .focus();
        h.run();
        let a = value_of(&h, "Window A");
        h.key_press(egui::Key::ArrowRight);
        h.run();
        assert!(selected(&h, "7 days"));
        assert_ne!(value_of(&h, "Window A"), a);
        for _ in 0..2 {
            h.key_press(egui::Key::ArrowLeft);
            h.run();
        }
        assert!(selected(&h, "1 h"));
        for _ in 0..2 {
            h.key_press(egui::Key::ArrowLeft);
            h.run();
        }
        assert!(selected(&h, "30 days"), "Left wraps to the last option");
        assert!(
            h.get_by_role_and_label(Role::RadioGroup, "Each side:")
                .is_focused(),
            "the arrows do not move the focus"
        );
    }
}

/// UIR-37: the Compare choices (mode, side, units, label and typed starts) are written when the window closes and
/// chosen again in the next session.
#[test]
fn the_compare_choices_persist_per_user() {
    use egui::accesskit::Role;
    use perfy::ui::prefs::PrefsStore;
    use perfy::ui::source::session::InlineFeed;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("compare-view");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = || {
            let feed = Box::new(InlineFeed::new(trace_source()));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            h
        };
        let mut h = new();
        open(&mut h, "Compare");
        h.get_by_label("Runs of a label").click();
        h.run();
        h.get_by_label("7 days").click();
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Or type a label:")
            .click();
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Or type a label:")
            .type_text("build");
        h.run();
        h.state_mut().save_view();
        let h2 = new();
        assert!(selected(&h2, "Runs of a label"));
        assert!(selected(&h2, "7 days"));
        assert_eq!(
            h2.get_by_role_and_label(Role::TextInput, "Or type a label:")
                .value()
                .as_deref(),
            Some("build")
        );
    }
}

/// LUI-07: the limiter shares name their GPU from the inventory. LE-18: a limiter without a second on one side is left
/// out of that side's list ("GPU ... 0.0 %, CPU (single thread) 25.2 %"). Item 623 (A-08): one that rounds to zero reads
/// "under 0.1 %".
#[test]
fn limiter_shares_name_their_gpu_and_leave_out_zero_shares_in_both_themes() {
    for look in [DARK, LIGHT] {
        let pair = |name: &str, a: f32, b: f32| perfy_wire::advice::LimiterPair {
            name: perfy_wire::advice::Line(name.to_owned()),
            a,
            b,
        };
        let mut comparison = docs::comparison();
        comparison.limiters = vec![
            pair("GPU 1002:7550", 0.4, 0.5),
            pair("CPU_1T", 0.0, 0.25),
            pair("DISK WDC WD80EAZZ-00BKLB0", 0.0002, 0.0),
        ];
        let inventory = perfy_wire::ui::InventorySnapshot {
            taken_at: perfy_model::time::Timestamp::from_secs(docs::AT - 3600),
            items: [
                ("gpu.0.device", "1002:7550"),
                ("gpu.0.name", "AMD Radeon RX 9070"),
            ]
            .iter()
            .map(|(k, v)| perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
        };
        let source = trace_source()
            .with_advice(docs::advice())
            .with_comparison(comparison)
            .with_inventory(inventory);
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        compare(&mut h);
        let p = profile(look);
        let a = value_of(&h, "Limiter shares A");
        assert!(
            a.starts_with(&format!(
                "GPU AMD Radeon RX 9070 {}\u{a0}%, Disk WDC WD80EAZZ-00BKLB0",
                p.number(40.0, 1)
            )) && a.ends_with(&format!(" under\u{a0}{}\u{a0}%", p.number(0.1, 1))),
            "{a}"
        );
        let b = value_of(&h, "Limiter shares B");
        assert!(
            b.starts_with(&format!(
                "GPU AMD Radeon RX 9070 {}\u{a0}%, ",
                p.number(50.0, 1)
            )) && b.ends_with(&format!("{}\u{a0}%", p.number(25.0, 1))),
            "{b}"
        );
    }
}

/// LUI-10: an agent restart (Game Mode and BitLocker going to "not recorded" in one second) after a memory change
/// is not the default anchor; before, Compare opened before and after the restart.
#[test]
fn an_agent_restart_is_not_the_default_change_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let restart = perfy_model::time::Timestamp::from_secs(docs::AT - 2 * 86_400 + 3600);
        for text in ["game_mode: on -> (absent)", "bitlocker.c: on -> (absent)"] {
            advice.events.push(perfy_wire::advice::EventLine {
                at: restart,
                kind: perfy_wire::advice::EventKind::Change,
                text: perfy_wire::advice::Line(text.to_owned()),
            });
        }
        let source = trace_source()
            .with_advice(advice)
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        let p = profile(look);
        let change = perfy_model::time::Timestamp::from_secs(docs::AT - 2 * 86_400);
        let a = value_of(&h, "Window A");
        assert!(a.ends_with(&p.date_time(change)), "{a}");
    }
}

/// The audit's second (LC-05): the X3D service stopped in the same second as an adapter was added and two adapters
/// changed their list position (aliases and GUID keys), `at` seconds after the epoch of `docs`.
fn adapter_churn(at: i64, with_x3d: bool) -> Vec<perfy_wire::advice::EventLine> {
    let mut texts = vec![
        "net.2.alias: Wi-Fi -> Wi-Fi 4",
        "net.2.entity: net/{00000000-0000-0000-0000-000000000002} -> net/{00000000-0000-0000-0000-000000000003}",
        "net.3.alias: Ethernet -> Wi-Fi",
        "net.3.entity: net/{00000000-0000-0000-0000-000000000003} -> net/{00000000-0000-0000-0000-000000000002}",
        "net.4.alias: (absent) -> Ethernet",
        "net.4.entity: (absent) -> net/{00000000-0000-0000-0000-000000000004}",
        "net.count: 4 -> 5",
    ];
    if with_x3d {
        texts.push("x3d.service: running -> stopped");
    }
    texts
        .into_iter()
        .map(|text| perfy_wire::advice::EventLine {
            at: perfy_model::time::Timestamp::from_secs(at),
            kind: perfy_wire::advice::EventKind::Change,
            text: perfy_wire::advice::Line(text.to_owned()),
        })
        .collect()
}

/// The texts of the page that start with "Change: " (the chosen anchor and the list).
fn change_texts(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> Vec<String> {
    h.query_all_by_label_contains("")
        .flat_map(|n| [n.accesskit_node().label(), n.value()])
        .flatten()
        .filter(|t| t.starts_with("Change: "))
        .collect()
}

/// LC-05: a second where the X3D service stopped while network adapters were renumbered is named by the X3D change
/// first, with the device count, and the renames counted as minor changes; no `net/{GUID}` key is shown. It read
/// "Network alias Wi-Fi -> Wi-Fi 4, Network entity net/{90d4b67a...} -> net/{6ac814cb...}, ...", cut at the box's
/// edge. It is the default anchor: the X3D service can change how games run. In both themes.
#[test]
fn a_change_names_what_can_affect_performance_first_and_no_ids_in_both_themes() {
    // Two hours after the memory change of `docs::advice`, within the window that ends at the trace's end.
    let at = docs::AT - 2 * 86_400 + 7200;
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.events.extend(adapter_churn(at, true));
        let source = trace_source()
            .with_advice(advice)
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        let p = profile(look);
        let a = value_of(&h, "Window A");
        assert!(
            a.ends_with(&p.date_time(perfy_model::time::Timestamp::from_secs(at))),
            "{a}"
        );
        let texts = change_texts(&h);
        assert!(
            texts.iter().any(|t| t.starts_with(
                "Change: X3D service (amd3dvcacheSvc) running -> stopped, Network adapters 4 -> 5 and 3 minor \
                 changes, "
            )),
            "{texts:?}"
        );
        assert!(texts.iter().all(|t| !t.contains("net/{")), "{texts:?}");
    }
}

/// LC-05: adapters renumbered and one added (a VPN or a virtual adapter), without any change that can affect
/// performance, are no default anchor: Compare opens on the memory change before them. In both themes.
#[test]
fn a_device_count_alone_is_not_the_default_change_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice
            .events
            .extend(adapter_churn(docs::AT - 2 * 86_400 + 7200, false));
        let source = trace_source()
            .with_advice(advice)
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        let p = profile(look);
        let change = perfy_model::time::Timestamp::from_secs(docs::AT - 2 * 86_400);
        let a = value_of(&h, "Window A");
        assert!(a.ends_with(&p.date_time(change)), "{a}");
    }
}

/// A comparison of 13 gaming sessions on each side as the live audit of 0.1.361 saw it (LD-01): six metrics with
/// intervals and seven limiters, the GPU named from the inventory.
fn long_comparison() -> perfy_wire::advice::CompareReply {
    use perfy_wire::advice::{EstimateLine, LimiterPair, Line, MetricLine};
    let est = |mean: f64, lo: f64, hi: f64| EstimateLine {
        n: 13,
        mean,
        lo: Some(lo),
        hi: Some(hi),
    };
    let metric = |name: &str, unit: &str, a: f64, b: f64| MetricLine {
        name: Line(name.to_owned()),
        unit: Line(unit.to_owned()),
        higher_better: None,
        a: Some(est(a, a * 0.97, a * 1.03)),
        b: Some(est(b, b * 0.97, b * 1.03)),
        diff: Some(est(b - a, (b - a) * 1.4, (b - a) * 0.6)),
    };
    let pair = |name: &str, a: f32, b: f32| LimiterPair {
        name: Line(name.to_owned()),
        a,
        b,
    };
    let mut comparison = docs::comparison();
    comparison.a.units = 13;
    comparison.b.units = 13;
    comparison.metrics = vec![
        metric("frame rate p50", "fps", 141.2, 138.4),
        metric("frame rate p1", "fps", 88.1, 90.3),
        metric("CPU temperature (Tctl)", "\u{b0}C", 81.4, 79.9),
        metric("GPU temperature", "\u{b0}C", 62.0, 61.5),
        metric("CPU package power", "W", 96.3, 94.0),
        metric("unit length", "s", 3_912.0, 4_406.0),
    ];
    comparison.limiters = vec![
        pair("GPU 1002:7550", 0.18, 0.21),
        pair("CPU_1T", 0.112, 0.094),
        pair("CPU_ALL", 0.051, 0.048),
        pair("DISK WDC WD80EAZZ-00BKLB0", 0.0004, 0.0006),
        pair("DISK WD_BLACK SN850X 4000GB", 0.0005, 0.0004),
        pair("COMMIT", 0.001, 0.002),
        pair("MEM", 0.001, 0.001),
    ];
    comparison
}

/// The Compare page in `look` with [`long_comparison`] as the result, at `px` pixels and `ppp` pixels per point.
fn long_result(
    look: Look,
    px: [f32; 2],
    ppp: f32,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let inventory = perfy_wire::ui::InventorySnapshot {
        taken_at: perfy_model::time::Timestamp::from_secs(docs::AT - 3600),
        items: [
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
        ]
        .iter()
        .map(|(k, v)| perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
            value: (*v).to_owned(),
        })
        .collect(),
    };
    let source = trace_source()
        .with_advice(docs::advice())
        .with_comparison(long_comparison())
        .with_inventory(inventory);
    let mut h = source_harness(source, look);
    h.set_pixels_per_point(ppp);
    h.set_size(egui::vec2(px[0] / ppp, px[1] / ppp));
    h.run();
    open(&mut h, "Compare");
    h.run();
    compare(&mut h);
    // Grids size from the previous pass: settle before reading.
    h.run_steps(3);
    h
}

/// The cells of the Statistics table: the headings, the row names and every named value of a row, with their
/// rectangles.
fn table_cells(
    h: &egui_kittest::Harness<'static, perfy::ui::app::App>,
) -> Vec<(String, egui::Rect)> {
    let mut names = vec![
        "Metric".to_owned(),
        "A, 13 sessions (95 % CI)".to_owned(),
        "B, 13 sessions (95 % CI)".to_owned(),
        "Change (95 % CI)".to_owned(),
        "Better is".to_owned(),
        "Limiter shares".to_owned(),
        "Limiter shares A".to_owned(),
        "Limiter shares B".to_owned(),
    ];
    for metric in [
        "Frame rate, median",
        "Frame rate, 1 % low",
        "CPU temperature (Tctl)",
        "GPU temperature",
        "CPU package power",
        "Session length",
    ] {
        names.push(metric.to_owned());
        for column in ["A", "B", "change", "better is"] {
            names.push(format!("{metric} {column}"));
        }
    }
    names
        .into_iter()
        .map(|n| {
            let rect = h.get_by_label(&n).rect();
            (n, rect)
        })
        .collect()
}

/// LD-01 (BC-305): the Statistics table fits the window at 1 024 x 768 pixels at 100 % and at 1 600 x 1 000 pixels
/// at 150 % (1 067 x 667 points, the live audit's window), and at the window's minimum width: every heading and
/// cell ends inside the window, columns A and B stand side by side, and nothing on the page overlaps or reaches past
/// the window. Before, the "Limiter shares A" text set the width of column A and column B started past the window's
/// right edge at 1 600 pixels. In both themes.
#[test]
fn the_result_table_fits_the_window_at_1024_and_1600_px_in_both_themes() {
    for look in [DARK, LIGHT] {
        for (px, ppp) in [
            ([1024.0, 768.0], 1.0),
            ([1600.0, 1000.0], 1.5),
            ([640.0, 768.0], 1.0),
        ] {
            let h = long_result(look, px, ppp);
            let window = h.ctx.viewport_rect();
            let outside: Vec<String> = table_cells(&h)
                .into_iter()
                .filter(|(_, r)| r.left() < window.left() || r.right() > window.right() + 0.5)
                .map(|(n, r)| format!("{n}: {r:?}"))
                .collect();
            assert!(
                outside.is_empty(),
                "{px:?} at {ppp}: cells outside {window:?}:\n{}",
                outside.join("\n")
            );
            let faults = common::layout::faults(&h);
            assert!(faults.is_empty(), "{px:?} at {ppp}: {}", faults.join("\n"));
            let a = h.get_by_label("A, 13 sessions (95 % CI)").rect();
            let b = h.get_by_label("B, 13 sessions (95 % CI)").rect();
            assert!(a.right() < b.left(), "{px:?} at {ppp}: A {a:?}, B {b:?}");
        }
    }
}

/// The number of entries of the change list: opens it, counts the texts that start with "Change: " (the entries and
/// the box's own value), and closes it again.
fn listed_changes(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) -> usize {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Change:")
        .click();
    h.run();
    let n = change_texts(h).len();
    h.key_press(egui::Key::Escape);
    h.run();
    n
}

/// DEC-134 P2 A (#20): an agent restart, minor churn only, is left out of the change list until "Show minor changes"
/// is ticked; without minor churn the box is not offered. In both themes.
#[test]
fn minor_changes_join_the_change_list_on_request_in_both_themes() {
    use perfy::ui::pages::compare::SHOW_MINOR;
    for look in [DARK, LIGHT] {
        let mut plain = compare_harness(look);
        assert!(plain.query_by_label(SHOW_MINOR).is_none(), "no minor churn");
        let without = listed_changes(&mut plain);

        let mut advice = docs::advice();
        let restart = perfy_model::time::Timestamp::from_secs(docs::AT - 2 * 86_400 + 3600);
        for text in ["game_mode: on -> (absent)", "bitlocker.c: on -> (absent)"] {
            advice.events.push(perfy_wire::advice::EventLine {
                at: restart,
                kind: perfy_wire::advice::EventKind::Change,
                text: perfy_wire::advice::Line(text.to_owned()),
            });
        }
        let source = trace_source()
            .with_advice(advice)
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        assert_eq!(listed_changes(&mut h), without, "the restart is not listed");
        h.get_by_label(SHOW_MINOR).click();
        h.run();
        assert_eq!(listed_changes(&mut h), without + 1, "the restart is listed");
    }
}

/// BC-3132 (item 397): an annotation anchor reads "Note: ..." as on the Advice page, not "Annotation: note: ...".
/// In both themes.
#[test]
fn an_annotation_anchor_reads_as_a_note_in_both_themes() {
    use perfy_wire::advice::{EventKind, EventLine};
    let mut reply = docs::advice();
    let at = reply
        .events
        .iter()
        .map(|e| e.at)
        .max()
        .expect("an event of the document");
    let at = perfy_model::time::Timestamp::from_micros(at.micros() + 3_600_000_000);
    reply.events.push(EventLine {
        at,
        kind: EventKind::Annotation,
        text: perfy_wire::advice::Line("note: new cooler".to_owned()),
    });
    for look in [DARK, LIGHT] {
        let source = trace_source()
            .with_advice(reply.clone())
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Compare");
        h.run();
        // The list of changes, opened: the annotation is one of its entries.
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Change:")
            .click();
        h.run();
        let texts: Vec<String> = h
            .query_all_by_label_contains("")
            .flat_map(|n| [n.accesskit_node().label(), n.value()])
            .flatten()
            .filter(|t| t.contains("new cooler"))
            .collect();
        assert!(
            texts.iter().any(|t| t.starts_with("Note: new cooler")),
            "{texts:?}"
        );
        assert!(texts.iter().all(|t| !t.contains("Annotation")), "{texts:?}");
    }
}

/// Item 527 (BC-3431): a comparison asked while the service is away waits in the session's queue and goes on the next
/// connection: its result is shown without "From before the disconnection", and asked once. Before, the request was
/// recorded on no connection and its result taken for one of an earlier connection. Two periods, as without advice,
/// so that the choices stay those of the request. In both themes.
#[test]
fn a_comparison_asked_while_the_service_is_away_has_no_disconnection_note_in_both_themes() {
    use std::sync::atomic::Ordering::SeqCst;
    for look in [DARK, LIGHT] {
        let away =
            away::Away::gone_from_the_start(trace_source().with_comparison(docs::comparison()));
        let (gone, asked) = (
            std::sync::Arc::clone(&away.gone),
            std::sync::Arc::clone(&away.compare),
        );
        let mut h = source_harness(away, look);
        open(&mut h, "Compare");
        compare(&mut h);
        assert_eq!(asked.load(SeqCst), 0, "kept by the session");
        gone.store(false, SeqCst);
        h.get_by_label("Reconnect now").click();
        h.run_steps(6);
        assert_eq!(asked.load(SeqCst), 1, "{look:?}: asked once");
        // 527-tests-2: the result is shown; no note alone also holds when no result was taken.
        assert_eq!(value_of(&h, "Wall time better is"), "Lower", "{look:?}");
        assert!(
            !has_value(&h, "Result note"),
            "{}",
            value_of(&h, "Result note")
        );
    }
}
