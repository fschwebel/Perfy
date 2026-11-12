//! Behaviour tests of the Advice page through AccessKit (docs/design/ui.md §3.7, §6, ui-review-2026-10-06.md UIR-33),
//! in dark and light themes, with the in-memory trace source answering the collector's documents (`common::docs`):
//! the state order, the "To act on" filter, the status chips, ranks instead of raw scores, the answer's age, and a
//! golden of the page's text (UIR-42).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};

fn advice_harness(look: Look) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let source = trace_source()
        .with_advice(docs::advice())
        .with_comparison(docs::comparison());
    let mut h = source_harness(source, look);
    open(&mut h, "Advice");
    h.run();
    h
}

/// The fixture's items: 8, of which 6 are Alert, Advised or Early signal.
const TO_ACT_ON: &str = "To act on (6)";
const ALL: &str = "All (8)";

fn show_all(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    h.get_by_label(ALL).click();
    h.run();
}

/// Opens "Changes, annotations and runs (n)", collapsed by default (LUI-46).
fn open_events(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    click_below(h, "Changes, annotations and runs (");
}

/// Scrolls to the first node whose label contains `label`, then clicks it.
fn click_below(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>, label: &str) {
    h.get_by_label_contains(label).scroll_to_me();
    h.run();
    h.get_by_label_contains(label).click();
    h.run();
}

#[test]
fn advice_shows_day0_cards_workload_sections_and_cross_items_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        show_all(&mut h);
        assert!(value_of(&h, "Advice as of").starts_with("Computed "));
        assert_eq!(value_of(&h, "Day-0 summary"), "4 checks, 2 to act on");
        assert_eq!(value_of(&h, "D1 state"), "Advised");
        assert_eq!(value_of(&h, "D1 details"), "Cost free, confidence medium");
        assert_eq!(
            value_of(&h, "D1 action 2"),
            "2. Update the BIOS from the board vendor's support page."
        );
        assert_eq!(value_of(&h, "D3 state"), "Ok");
        assert_eq!(value_of(&h, "D3 details"), "Cost free, confidence high");
        // H2-03: a card at its minimum has no checklist line.
        assert!(!has_value(&h, "Gaming minimum"));
        assert!(value_of(&h, "GAME.display ceiling").contains("1.82 ×"));
        assert!(value_of(&h, "GAME.display purchase").contains("≥ 120 Hz with VRR"));
        assert!(
            value_of(&h, "GAME.vram purchase").starts_with("Purchase: only if the limit remains")
        );
        assert_eq!(value_of(&h, "X.commit after"), "After: D4");
        open_events(&mut h);
        assert!(value_of(&h, "Event 1").contains("Run: cargo build -r: wall 93.5 s"));
    }
}

/// UIF-43: state and resource codes become names; a GPU's PCI id is left out of the shown text.
#[test]
fn shares_use_display_names() {
    let h = advice_harness(DARK);
    let p = profile(DARK);
    assert_eq!(
        value_of(&h, "Gaming states"),
        format!(
            "States: Limited {}\u{a0}%, Capped {}\u{a0}%",
            p.number(40.6, 1),
            p.number(40.0, 1)
        )
    );
    assert_eq!(
        value_of(&h, "Gaming limiters"),
        format!(
            "Limiters (dominant share): GPU {}\u{a0}%",
            p.number(30.0, 1)
        )
    );
    assert!(value_of(&h, "Compiling limiters").contains("CPU (all cores)"));
}

/// BC-225: Advice's own quantities (shares, hours, frame rates) join number and unit with a no-break space, in both
/// themes and number styles.
#[test]
fn advice_joins_number_and_unit_with_a_no_break_space_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = advice_harness(look);
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Gaming evidence"),
            "4 sessions, 16\u{a0}h\u{a0}00\u{a0}min on 4 days"
        );
        assert_eq!(
            value_of(&h, "Gaming frame rate"),
            format!(
                "Frame rate: median session p50 {}\u{a0}fps, lowest p1 {}\u{a0}fps",
                p.number(60.0, 1),
                p.number(41.0, 1)
            )
        );
        assert!(
            value_of(&h, "Gaming limiters").ends_with("\u{a0}%"),
            "{}",
            value_of(&h, "Gaming limiters")
        );
    }
}

#[test]
fn a_workload_below_its_minimum_shows_early_signals_without_a_purchase() {
    let mut h = advice_harness(DARK);
    show_all(&mut h);
    // H2-03, H2-04: one statement of the evidence (the early-advice line), no second checklist line in bold, and the
    // evidence line counts builds as the early-advice line does.
    assert!(!has_value(&h, "Compiling minimum"));
    assert!(value_of(&h, "Compiling early advice").contains("4 builds"));
    assert_eq!(
        value_of(&h, "Compiling evidence"),
        "4 builds, 1\u{a0}h\u{a0}00\u{a0}min on 2 days"
    );
    assert_eq!(value_of(&h, "BUILD.cpu state"), "Early signal");
    assert_eq!(
        value_of(&h, "BUILD.cpu details"),
        "Cost free, confidence low"
    );
    assert!(!has_value(&h, "BUILD.cpu purchase"));
}

/// Bug class BC-480 (Y-12, LA-08): an early signal has low evidence: its state is in the text colour, as Watching
/// (its hollow diamond tells it apart), though the page lists it under "To act on". Advised stays a warning. The Critical severity colours only an item to act on: an Ok item with it stays
/// green (it was red). In both themes.
#[test]
fn only_items_to_act_on_take_the_warning_and_error_colours() {
    use perfy::ui::tone::Tone;
    use perfy_wire::advice::{ItemSeverity, ItemState};
    let mut reply = docs::advice();
    let ok = reply
        .day0
        .iter_mut()
        .find(|i| i.state == ItemState::Ok)
        .expect("an Ok item");
    ok.severity = Some(ItemSeverity::Critical);
    for look in [DARK, LIGHT] {
        let source = trace_source()
            .with_advice(reply.clone())
            .with_comparison(docs::comparison());
        let mut h = source_harness(source, look);
        open(&mut h, "Advice");
        h.run();
        show_all(&mut h);
        tall(&mut h);
        let v = visuals(&h);
        assert_eq!(text_colour(&h, "BUILD.cpu state"), v.text_color());
        assert_eq!(text_colour(&h, "D1 state"), Tone::Attention.colour_in(&v));
        assert_eq!(text_colour(&h, "D3 state"), Tone::Good.colour_in(&v));
    }
}

/// UIR-33: the filter shows the items to act on (Alert, Advised, Early signal) by default, with both counts; All
/// shows the rest.
#[test]
fn the_filter_shows_the_items_to_act_on_with_their_counts() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        assert!(h.query_by_label(TO_ACT_ON).is_some());
        assert!(has_value(&h, "D1 state"));
        assert!(!has_value(&h, "D3 state"), "an Ok check is hidden");
        assert!(
            has_value(&h, "BUILD.cpu state"),
            "an early signal is to act on"
        );
        assert!(!has_value(&h, "Compiling items"));
        show_all(&mut h);
        assert!(has_value(&h, "D3 state"));
        assert!(has_value(&h, "BUILD.cpu state"));
    }
}

/// A section whose items are all hidden by the filter says what is under All.
#[test]
fn a_section_with_nothing_to_act_on_says_so() {
    use perfy_wire::advice::ItemState;
    let mut reply = docs::advice();
    for item in reply.workloads.iter_mut().flat_map(|w| w.items.iter_mut()) {
        if item.state == ItemState::EarlySignal {
            item.state = ItemState::Watching;
        }
    }
    for look in [DARK, LIGHT] {
        let mut h = reply_harness(reply.clone(), look);
        assert_eq!(
            value_of(&h, "Compiling items"),
            "Nothing to act on; 1 item under All"
        );
        show_all(&mut h);
        assert!(!has_value(&h, "Compiling items"));
    }
}

/// UIR-33: within a section, Advised before Insufficient evidence before Ok, whatever the collector's order
/// (the fixture sends D1, D8, D3, D2).
#[test]
fn day0_items_are_ordered_by_state() {
    let mut h = advice_harness(LIGHT);
    show_all(&mut h);
    let top = |name: &str| h.get_by_label(name).rect().top();
    let order = [
        "D1 state",
        "D8 state",
        "D2 stability watch state",
        "D3 state",
    ];
    for pair in order.windows(2) {
        assert!(top(pair[0]) < top(pair[1]), "{} above {}", pair[0], pair[1]);
    }
}

/// UIR-D19, H2-05, LV-11: a score is shown as a rank, the item's place among the ranked items shown in its section,
/// so the ranks follow the list from 1 (the fixture lists GAME.vram, free to act on, above GAME.display, of medium
/// cost with a higher score: it read "Rank 2 of 2" above "Rank 1 of 2"); the reason for the order in words in the
/// hover text and the description (no score, no formula).
#[test]
fn scores_are_ranks_with_the_reason_in_words_in_the_description() {
    let h = advice_harness(DARK);
    assert_eq!(value_of(&h, "GAME.vram rank"), "Rank 1 of 2 in Gaming");
    assert_eq!(value_of(&h, "GAME.display rank"), "Rank 2 of 2 in Gaming");
    let top = |name: &str| h.get_by_label(name).rect().top();
    assert!(top("GAME.vram rank") < top("GAME.display rank"));
    let node = h.get_by_label("GAME.display rank");
    let description = node.accesskit_node().description().unwrap_or_default();
    assert_eq!(
        description,
        perfy::ui::pages::advice::rank_reason(2, "in Gaming")
    );
    for internal in ["Score", "score", "×", "/ (1 + cost)", "="] {
        assert!(!description.contains(internal), "{internal}: {description}");
    }
    assert!(!has_value(&h, "D1 rank"), "a day-0 check has no score");
}

/// H2-05, H2-06: the page names no rule id after a title, no classifier version in its header, no "Day-0" heading
/// and no "No rule fired"; the version is in the collapsed inputs. In both themes.
#[test]
fn the_page_shows_no_internal_codes_in_its_headings_and_empty_states() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.workloads[0].items.clear();
        advice.cross.clear();
        let mut h = reply_harness(advice, look);
        h.get_by_label_contains("All (").click();
        h.run();
        let texts: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .flat_map(|n| [n.value(), n.accesskit_node().label()])
            .flatten()
            .map(|t| t.to_string())
            .collect();
        for forbidden in [
            "No rule fired",
            "classifier version",
            "Day-0 checks",
            "\u{b7} D1",
            "\u{b7} GAME",
            "score =",
        ] {
            assert!(
                !texts.iter().any(|t| t.contains(forbidden)),
                "{forbidden} is shown"
            );
        }
        assert!(texts.iter().any(|t| t == "Setup checks"));
        assert_eq!(
            value_of(&h, "Gaming items"),
            "Nothing to improve found for gaming in the last 30 days"
        );
        assert_eq!(
            value_of(&h, "Cross-workload items"),
            "No issue shared across workloads in the last 30 days"
        );
        h.get_by_label_contains("Inputs read").click();
        h.run();
        assert_eq!(value_of(&h, "Classifier version"), "Classifier version 1");
    }
}

/// UIR-33, UIF-64, ADVICE-BG: the age of the service's result is measured on the wall clock (the harness clock stands
/// at the trace's end), under the heading.
#[test]
fn the_answer_shows_its_age_on_the_wall_clock() {
    for look in [DARK, LIGHT] {
        let now = last_tick(&trace());
        let at = now.checked_add_micros(-2 * 3_600_000_000).expect("time");
        let mut advice = docs::advice();
        advice.at = at;
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        let p = profile(look);
        let when = if p.date(at) == p.date(now) {
            p.time(at)
        } else {
            p.date_time(at)
        };
        assert_eq!(
            value_of(&h, "Advice as of"),
            format!("Computed 2\u{a0}h\u{a0}00\u{a0}min ago, at {when}")
        );
    }
}

/// LA-06: a warning line is a dot in the warning colour and its explanation in the text colour, as the absence
/// lines of Now: the old answer's "As of" line had both in the warning colour. In both themes.
#[test]
fn an_old_answer_has_a_warning_dot_and_plain_text() {
    use perfy::ui::tone::Tone;
    for look in [DARK, LIGHT] {
        let now = last_tick(&trace());
        let mut advice = docs::advice();
        advice.at = now.checked_add_micros(-2 * 3_600_000_000).expect("time");
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        let v = visuals(&h);
        assert_eq!(
            dot_before(&h, "Advice as of"),
            Some(Tone::Attention.colour_in(&v))
        );
        assert_eq!(text_colour(&h, "Advice as of"), v.text_color());
    }
}

/// UIF-46: a decimal comma in the window, a decimal point in the collector's texts: the page says so.
#[test]
fn a_note_explains_the_decimal_point_of_the_collector_texts() {
    let comma = advice_harness(DARK);
    assert_eq!(
        value_of(&comma, "Advice numbers"),
        perfy::ui::pages::advice::DECIMAL_POINT_NOTE
    );
    let point = advice_harness(LIGHT);
    assert!(!has_value(&point, "Advice numbers"));
}

/// UIR-33, UIF-65: an item waiting for evidence says what decides it.
#[test]
fn insufficient_evidence_says_what_comes_next() {
    let mut h = advice_harness(DARK);
    show_all(&mut h);
    assert_eq!(
        value_of(&h, "D2 stability watch next"),
        "Next: decided once Perfy reads System-log source (WHEA-Logger, Kernel-Power, BugCheck)"
    );
}

/// LC-08: "After" and the headers of the collapsible parts name an item by its title, never by its rule id; an id
/// that no item of the answer carries is shown as received. In both themes.
#[test]
fn after_and_the_collapsible_headers_name_items_by_title_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.cross[0].after = vec![
            perfy_wire::advice::Line("D3".to_owned()),
            perfy_wire::advice::Line("D99".to_owned()),
        ];
        let mut h = reply_harness(advice, look);
        show_all(&mut h);
        assert_eq!(
            value_of(&h, "X.commit after"),
            "After: Smart Access Memory (Resizable BAR), D99"
        );
        for id_header in [
            "Evidence of D8 (1)",
            "Notes of X.commit (1)",
            "Evidence of X.commit (2)",
        ] {
            assert!(
                h.query_by_label(id_header).is_none(),
                "{id_header} shows a rule id"
            );
        }
        assert!(
            h.query_by_label("Evidence of Commit pressure without physical pressure (2)")
                .is_some()
        );
    }
}

#[test]
fn strings_from_the_collector_are_escaped_and_evidence_opens_on_demand() {
    let mut h = advice_harness(DARK);
    assert!(!has_value(&h, "D8 evidence 1"), "collapsed by default");
    h.get_by_label("Evidence of Machine security hygiene (1)")
        .click();
    h.run();
    let shown = h
        .query_all_by_label_contains("evidence 1")
        .filter_map(|n| n.value())
        .find(|v| v.contains("Tools"))
        .expect("the D8 evidence line");
    assert!(!shown.contains('\u{202e}'), "{shown}");
    assert!(shown.contains("\\u{202e}"), "{shown}");
    // H2-07: the source is in words, not the inventory key.
    assert!(!shown.contains("path.001.dir"), "{shown}");
    assert!(!shown.starts_with("inventory "), "{shown}");
}

#[test]
fn without_advice_the_page_says_why() {
    let mut h = trace_harness(LIGHT);
    open(&mut h, "Advice");
    h.run();
    assert!(
        value_of(&h, "Advice status").contains("a recorded trace has no advice"),
        "{}",
        value_of(&h, "Advice status")
    );
}

/// UIR-42: the page's text with the fixture, every item shown, as "name: value" lines in reading order
/// (`PERFY_BLESS=1` rewrites tests/golden/advice-page.txt).
#[test]
fn the_advice_page_text_matches_its_golden() {
    let mut h = advice_harness(LIGHT);
    show_all(&mut h);
    open_events(&mut h);
    let lines: Vec<String> = h
        .query_all_by_role(egui::accesskit::Role::Unknown)
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            // The top bar is not the page (its connection line carries the build ids).
            if ["Connection", "Limiter", "Workload"].contains(&label.as_str()) {
                return None;
            }
            let value = n.value()?;
            Some(format!("{label}: {value}"))
        })
        .collect();
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/advice-page.txt");
    perfy_testkit::golden::assert_text(&path, &(lines.join("\n") + "\n"));
}

/// An inventory with one GPU and two disks, in the collector's keys and formats (`perfy_collect::inventory`).
fn device_inventory() -> perfy_wire::ui::InventorySnapshot {
    let items = [
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
        ("disk.count", "2"),
        ("disk.0.model", "WDC WD80EAZZ-00BKLB0"),
        ("disk.0.class", "hdd"),
        ("disk.1.model", "WD_BLACK SN850X 4000GB"),
        ("disk.1.class", "nvme"),
    ];
    perfy_wire::ui::InventorySnapshot {
        taken_at: perfy_model::time::Timestamp::from_secs(docs::AT - 3600),
        items: items
            .iter()
            .map(|(k, v)| perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    }
}

/// LUI-07, LUI-30: a limiter share names its GPU and disk from the inventory (the code stays in the hover text),
/// and a share that rounds to 0.0 % is left out; before, "GPU 30.0 %" named no GPU and "Disk Samsung SSD SN850X
/// 4TB 0.0 %" was listed.
#[test]
fn limiter_shares_name_their_device_and_leave_out_zero_shares_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let game = advice
            .workloads
            .iter_mut()
            .find(|w| w.workload == 2)
            .expect("the Game block");
        let share = |name: &str, share: f32| perfy_wire::advice::Share {
            name: perfy_wire::advice::Line(name.to_owned()),
            share,
        };
        game.limiters = vec![
            share("GPU 1002:7550", 0.3),
            share("DISK WDC WD80EAZZ-00BKLB0", 0.001),
            share("DISK WD_BLACK SN850X 4000GB", 0.0004),
        ];
        let source = trace_source()
            .with_advice(advice)
            .with_inventory(device_inventory());
        let mut h = source_harness(source, look);
        open(&mut h, "Advice");
        h.run();
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Gaming limiters"),
            format!(
                "Limiters (dominant share): GPU AMD Radeon RX 9070 {}\u{a0}%, Disk WDC WD80EAZZ-00BKLB0 (HDD) {}\u{a0}%",
                p.number(30.0, 1),
                p.number(0.1, 1)
            )
        );
    }
}

/// LUI-29 (BC-262): a change event of a key without a dot is named in words, with an arrow and "not recorded" for
/// the collector's "(absent)"; before, it read "game_mode: on -> (absent)".
#[test]
fn change_events_name_undotted_keys_and_absent_values_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.events = vec![perfy_wire::advice::EventLine {
            at: perfy_model::time::Timestamp::from_secs(docs::AT - 3600),
            kind: perfy_wire::advice::EventKind::Change,
            text: perfy_wire::advice::Line("game_mode: on -> (absent)".to_owned()),
        }];
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        open_events(&mut h);
        // A Game Mode change is minor (H2-15): it sits in the fold below the other events.
        click_below(&mut h, "Minor changes (1)");
        let event = value_of(&h, "Minor event 1");
        assert!(
            event.ends_with("Change: OS: Game Mode on -> not recorded"),
            "{event}"
        );
    }
}

/// LUI-11 (BC-321): a short workload time is a duration, not "0.0 h", and Other, which forms no sessions, shows no
/// "0 sessions"; before, the page read "AI 0 sessions, 0.0 h" and "Other 0 sessions, 22.6 h".
#[test]
fn workload_times_are_durations_and_other_has_no_session_count_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let mut ai = advice.workloads[0].clone();
        ai.workload = 4;
        ai.sessions = 0;
        ai.seconds = 47;
        ai.days = 2;
        ai.confidence = None;
        let mut other = ai.clone();
        other.workload = 7;
        other.seconds = 81_360;
        other.days = 5;
        other.minimum = None;
        other.items = Vec::new();
        advice.workloads.push(ai);
        advice.workloads.push(other);
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        assert_eq!(
            value_of(&h, "Local AI evidence"),
            "0 sessions, 47\u{a0}s on 2 days"
        );
        assert_eq!(
            value_of(&h, "General use evidence"),
            "22\u{a0}h\u{a0}36\u{a0}min on 5 days"
        );
    }
}

/// LUI-43, DEC-138, H2-03: below the minimum, the one early-advice line says which condition is missing (here only
/// the hours, the 6 sessions being enough) and there is no second checklist line under it.
#[test]
fn the_early_advice_line_names_the_missing_condition_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let game = advice
            .workloads
            .iter_mut()
            .find(|w| w.workload == 2)
            .expect("the Game block");
        game.sessions = 6;
        game.seconds = 2520;
        game.minimum_met = false;
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        assert!(!has_value(&h, "Gaming minimum"));
        assert_eq!(
            value_of(&h, "Gaming early advice"),
            "Early advice: based on 42\u{a0}min\u{a0}00\u{a0}s of gaming; firmer after about 2\u{a0}h\u{a0}18\u{a0}min more."
        );
    }
}

/// LUI-44: the details line names the severity only when it is Critical; an Alert card no longer reads "Alert" above
/// "Warning" (the severity stays in the hover text and in `perfy report`).
#[test]
fn the_details_line_names_only_a_critical_severity_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let d1 = advice
            .day0
            .iter_mut()
            .find(|i| i.id.as_str() == "D1")
            .expect("D1");
        d1.state = perfy_wire::advice::ItemState::Alert;
        let mut d8 = advice
            .day0
            .iter()
            .find(|i| i.id.as_str() == "D8")
            .expect("D8")
            .clone();
        d8.state = perfy_wire::advice::ItemState::Alert;
        d8.severity = Some(perfy_wire::advice::ItemSeverity::Critical);
        advice.day0.retain(|i| i.id.as_str() != "D8");
        advice.day0.push(d8);
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        assert_eq!(value_of(&h, "D1 state"), "Alert");
        assert_eq!(value_of(&h, "D1 details"), "Cost free, confidence medium");
        assert!(
            value_of(&h, "D8 details").starts_with("Critical, "),
            "{}",
            value_of(&h, "D8 details")
        );
    }
}

/// The change list of the USB-stick insertion of 2026-10-06 and an agent restart (UIA-C-04, UIA-C-03), as the
/// collector writes it, with a run.
fn event_burst() -> Vec<perfy_wire::advice::EventLine> {
    let t = |s: i64| perfy_model::time::Timestamp::from_secs(docs::AT - s);
    let e = |at, kind, text: &str| perfy_wire::advice::EventLine {
        at,
        kind,
        text: perfy_wire::advice::Line(text.to_owned()),
    };
    use perfy_wire::advice::EventKind::{Change, Run};
    vec![
        e(
            t(7200),
            Run,
            "cargo build -r: wall 93.5 s, CPU 2400.0 s, exit code 0",
        ),
        e(t(3600), Change, "disk.0.class: hdd -> unknown"),
        e(
            t(3600),
            Change,
            "disk.0.model: WDC WD80EAZZ-00BKLB0 -> SanDisk Ultra USB 3.0",
        ),
        e(t(3600), Change, "disk.1.class: (absent) -> hdd"),
        e(
            t(3600),
            Change,
            "disk.1.model: (absent) -> WDC WD80EAZZ-00BKLB0",
        ),
        e(t(3600), Change, "disk.count: 1 -> 2"),
        e(t(60), Change, "game_mode: on -> (absent)"),
        e(t(60), Change, "bitlocker.c: on -> (absent)"),
    ]
}

/// LUI-46, LUI-09: the change list is collapsed by default with its row count, newest first, a device's changes of
/// one second on one row and an added device named as such, with a filter per kind; before, it listed one row per
/// key, oldest first, always open. 85b (BC-04): the stick inserted before the hard disk shifted the disk's index; the
/// stick is named by its model, and the hard disk, which only moved, has no row (it read "Disk 1: model
/// WDC WD80EAZZ-00BKLB0 -> SanDisk Ultra USB 3.0; class hdd -> unknown" and "Disk 2 added").
#[test]
fn the_change_list_is_grouped_newest_first_collapsed_and_filtered_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.events = event_burst();
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        assert!(!has_value(&h, "Event 1"), "collapsed by default");
        click_below(&mut h, "Changes, annotations and runs (4)");
        // H2-15: the setting changes and runs first, newest first; the minor changes (Game Mode, BitLocker and the
        // disks' list positions) folded after them.
        assert!(
            value_of(&h, "Event 1").ends_with("Change: Storage: Disks 1 -> 2"),
            "{}",
            value_of(&h, "Event 1")
        );
        assert!(value_of(&h, "Event 2").contains("Run: cargo build -r"));
        assert!(!has_value(&h, "Event 3"));
        click_below(&mut h, "Minor changes (2)");
        let rows: Vec<String> = (1..=2)
            .map(|n| value_of(&h, &format!("Minor event {n}")))
            .collect();
        assert!(
            rows[0].ends_with(
                "Change: OS: Game Mode on -> not recorded; BitLocker C: on -> not recorded"
            ),
            "{}",
            rows[0]
        );
        assert!(
            rows[1].ends_with("Change: Disk SanDisk Ultra USB 3.0 added: unknown"),
            "{}",
            rows[1]
        );
        assert!(!has_value(&h, "Minor event 3"));
        click_below(&mut h, "Changes (3)");
        assert!(value_of(&h, "Event 1").contains("Run: cargo build -r"));
        assert!(!has_value(&h, "Event 2"));
    }
}

/// H2-15: one memory-speed change older than fifty Game Mode changes is the first event, and the minor changes are
/// folded under their own count; before, it sat last in a list of fifty-one rows. In both themes.
#[test]
fn a_setting_change_is_not_buried_among_minor_changes_in_both_themes() {
    use perfy_wire::advice::{EventKind, EventLine, Line};
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let t = |s: i64| perfy_model::time::Timestamp::from_secs(docs::AT - s);
        let mut events = vec![EventLine {
            at: t(100_000),
            kind: EventKind::Change,
            text: Line("memory.0.speed: 4800 MT/s -> 6000 MT/s".to_owned()),
        }];
        events.extend((0..50).map(|n| EventLine {
            at: t(60 + 120 * n),
            kind: EventKind::Change,
            text: Line("game_mode: on -> (absent)".to_owned()),
        }));
        events.sort_by_key(|e| e.at);
        advice.events = events;
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        click_below(&mut h, "Changes, annotations and runs (51)");
        assert!(
            value_of(&h, "Event 1").contains("Memory module 1: speed 4800"),
            "{}",
            value_of(&h, "Event 1")
        );
        assert!(!has_value(&h, "Event 2"));
        assert!(!has_value(&h, "Minor event 1"), "folded by default");
        click_below(&mut h, "Minor changes (50)");
        assert!(value_of(&h, "Minor event 50").contains("Game Mode"));
    }
}

/// N4-UI-01 (BC-04): the vendor driver installed over Microsoft Basic Display Adapter renames the GPU at its PCI id;
/// the change list shows one row of that GPU's fields, where it read "GPU Microsoft Basic Display Adapter removed:
/// integrated, 0 B" and "GPU AMD Radeon RX 9070 added: discrete, 15 GiB" (review probe P1). In both themes.
#[test]
fn a_gpu_driver_install_is_one_change_row_in_both_themes() {
    use perfy_wire::advice::{EventKind, EventLine, Line};
    let at = perfy_model::time::Timestamp::from_secs(docs::AT - 3600);
    let line = |text: &str| EventLine {
        at,
        kind: EventKind::Change,
        text: Line(text.to_owned()),
    };
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.events = vec![
            line("gpu.0.kind: integrated -> discrete"),
            line("gpu.0.name: Microsoft Basic Display Adapter -> AMD Radeon RX 9070"),
            line("gpu.0.vram: 0 B -> 15 GiB"),
        ];
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        click_below(&mut h, "Changes, annotations and runs (");
        let row = value_of(&h, "Event 1");
        assert!(
            row.ends_with(
                "Change: GPU 1: name Microsoft Basic Display Adapter -> AMD Radeon RX 9070; kind \
                 integrated -> discrete; vram 0 B -> 15 GiB"
            ),
            "{row}"
        );
        assert!(!has_value(&h, "Event 2"), "{}", value_of(&h, "Event 2"));
    }
}

/// N5 uif: the hand-written telemetry items of the fixture are worded as the engine words them (plain language: no
/// classifier state or resource code, no ON/OFF, no formula, no design-document reference), so the page tests and the
/// goldens show what a user reads.
#[test]
fn the_fixture_telemetry_items_are_in_plain_language() {
    let advice = docs::advice();
    let items = advice
        .workloads
        .iter()
        .flat_map(|w| w.items.iter())
        .chain(advice.cross.iter());
    let forbidden = [
        "CAPPED",
        "LIMITED",
        "UNCONSTRAINED",
        "CPU_ALL",
        "GAME ",
        "BUILD ",
        " ON ",
        " ON.",
        "(H = ",
        "1 / (1",
        "advisor.md",
        "§",
        "seconds (",
    ];
    for item in items {
        let mut texts: Vec<&str> = vec![item.summary.as_str()];
        texts.extend(item.actions.iter().map(|l| l.as_str()));
        texts.extend(item.notes.iter().map(|l| l.as_str()));
        texts.extend(item.purchase.iter().map(|l| l.as_str()));
        texts.extend(item.ceiling.iter().map(|l| l.as_str()));
        texts.extend(item.evidence.iter().map(|e| e.value.as_str()));
        for text in texts {
            for word in forbidden {
                assert!(
                    !text.contains(word),
                    "{}: {word:?} in {text:?}",
                    item.id.as_str()
                );
            }
        }
    }
}

/// H3-07 (BC-1055): when the service's cap left events out (its note is among the inputs), the title does not read
/// as a total and the list says how many are not listed; without a note it reads as before. In both themes.
#[test]
fn a_capped_change_list_says_how_many_events_it_leaves_out_in_both_themes() {
    use perfy_wire::advice::Line;
    // The note as the collector writes it (`advice_wire::capped_events_note`).
    let note = "1234 more change(s), note(s) and run mark(s) of the range are not listed (at most 256 are: setting \
                and device changes first, then the newest runs, notes and other changes)";
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.inputs.push(Line(note.to_owned()));
        let rows = advice.events.len();
        let mut h = source_harness(trace_source().with_advice(advice), look);
        open(&mut h, "Advice");
        h.run();
        let n = profile(look).number(1234.0, 0);
        click_below(
            &mut h,
            &format!("Changes, annotations and runs ({rows} listed, {n} more not listed)"),
        );
        assert_eq!(
            value_of(&h, "Events left out"),
            format!(
                "{n} more are not listed: setting and device changes come first, then the newest runs, notes and \
                 other changes"
            )
        );
        // No note: the title is the count, and there is no such line.
        let mut h = advice_harness(look);
        open_events(&mut h);
        assert!(h.query_by_label_contains("more not listed").is_none());
        assert!(!has_value(&h, "Events left out"));
    }
}

fn reply_harness(
    reply: perfy_wire::advice::AdviceReply,
    look: Look,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let source = trace_source()
        .with_advice(reply)
        .with_comparison(docs::comparison());
    let mut h = source_harness(source, look);
    open(&mut h, "Advice");
    h.run();
    h
}

/// DEC-138: the page has no top coverage block, banner or progress rows, whatever the workloads' evidence. In both
/// themes.
#[test]
fn advice_has_no_completeness_block_or_partial_banner() {
    let mut all_met = docs::advice();
    for w in &mut all_met.workloads {
        w.minimum_met = true;
    }
    for look in [DARK, LIGHT] {
        for reply in [docs::advice(), all_met.clone()] {
            let h = reply_harness(reply, look);
            assert!(!has_value(&h, "Advice completeness"));
            for gone in [
                "Advice is still partial",
                "How much Perfy has seen",
                "Full advice available for every workload Perfy has seen",
                "until then you see early signals and free fixes",
                "Partial: early signals only",
            ] {
                assert!(
                    h.query_by_label_contains(gone).is_none(),
                    "{gone} is still shown"
                );
            }
            for row in ["Gaming", "Compiling", "Local AI", "VR"] {
                assert!(!has_value(&h, &format!("{row} progress")));
                assert!(!has_value(&h, &format!("{row} badge")));
            }
        }
    }
}

/// DEC-138: a workload card below its evidence minimum says once how much it rests on and what is missing; a
/// workload at its minimum has no such line. In both themes.
#[test]
fn a_short_workload_card_states_its_evidence_and_a_met_one_does_not() {
    for look in [DARK, LIGHT] {
        // Compiling: 1 h 00 min and 4 of the 10 builds, either 2 h or 10 builds being enough.
        let h = reply_harness(docs::advice(), look);
        assert_eq!(
            value_of(&h, "Compiling early advice"),
            "Early advice: based on 1\u{a0}h\u{a0}00\u{a0}min and 4 builds of compiling; \
             firmer after about 1\u{a0}h\u{a0}00\u{a0}min more or 6 more builds."
        );
        assert!(
            !has_value(&h, "Gaming early advice"),
            "Gaming met its minimum"
        );
        // 1 h 10 min of 3 h, 2 of 3 sessions: both conditions are needed.
        let mut reply = docs::advice();
        let game = reply
            .workloads
            .iter_mut()
            .find(|w| w.workload == 2)
            .expect("gaming");
        game.sessions = 2;
        game.seconds = 4200;
        game.minimum_met = false;
        let h = reply_harness(reply, look);
        assert_eq!(
            value_of(&h, "Gaming early advice"),
            "Early advice: based on 1\u{a0}h\u{a0}10\u{a0}min and 2 sessions of gaming; \
             firmer after about 1\u{a0}h\u{a0}50\u{a0}min more and 1 more session."
        );
        // Sessions are the only missing part.
        let mut reply = docs::advice();
        let game = reply
            .workloads
            .iter_mut()
            .find(|w| w.workload == 2)
            .expect("gaming");
        game.sessions = 2;
        game.minimum_met = false;
        let h = reply_harness(reply, look);
        assert_eq!(
            value_of(&h, "Gaming early advice"),
            "Early advice: based on 2 sessions of gaming; firmer after about 1 more session."
        );
        // Once every workload is at its minimum, no card has the line.
        let mut reply = docs::advice();
        for w in &mut reply.workloads {
            w.minimum_met = true;
        }
        let h = reply_harness(reply, look);
        assert!(!has_value(&h, "Gaming early advice"));
        assert!(!has_value(&h, "Compiling early advice"));
    }
}

/// DEC-138: a workload without data has no card and is mentioned nowhere on the page. In both themes.
#[test]
fn a_workload_without_data_appears_nowhere() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        let mut local_ai = reply.workloads[1].clone();
        local_ai.workload = 4;
        local_ai.sessions = 0;
        local_ai.seconds = 0;
        local_ai.days = 0;
        local_ai.confidence = None;
        local_ai.limiters.clear();
        local_ai.items.clear();
        local_ai.minimum_met = false;
        reply.workloads.push(local_ai);
        let h = reply_harness(reply, look);
        assert!(
            has_value(&h, "Compiling evidence"),
            "the seen workloads stay"
        );
        for name in ["Local AI", "VR"] {
            assert!(h.query_by_label(name).is_none(), "{name} is mentioned");
            for suffix in ["evidence", "minimum", "early advice", "progress", "badge"] {
                assert!(!has_value(&h, &format!("{name} {suffix}")));
            }
        }
    }
}

/// A workload block of `workload` with `seconds` of labelled time, taking the advice item of the fixture's Compiling
/// block when `with_item`.
fn block(workload: u8, seconds: u64, with_item: bool) -> perfy_wire::advice::WorkloadBlock {
    let mut w = docs::advice().workloads[1].clone();
    w.workload = workload;
    w.sessions = if seconds < 60 { 0 } else { 1 };
    w.seconds = seconds;
    w.days = 1;
    w.minimum = None;
    w.minimum_met = false;
    w.states.clear();
    w.limiters.clear();
    if !with_item {
        w.items.clear();
    }
    w
}

/// DEC-143: a workload seen for seconds and without an advice item has no card and no mention; with an item it is
/// shown whatever its time; a long one without an item stays. In both themes.
#[test]
fn a_tiny_workload_without_an_item_appears_nowhere_but_one_with_an_item_or_time_stays() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        reply.workloads.push(block(5, 20, false)); // Virtual machine, 20 s, no item
        reply.workloads.push(block(6, 9 * 60, true)); // Media, 9 min, with an item
        reply.workloads.push(block(7, 2 * 3600, false)); // Other, 2 h, no item
        let h = reply_harness(reply, look);
        assert!(
            h.query_by_label("Virtual machine").is_none(),
            "the 20 s block is mentioned"
        );
        for suffix in ["evidence", "minimum", "early advice"] {
            assert!(!has_value(&h, &format!("Virtual machine {suffix}")));
        }
        assert_eq!(
            value_of(&h, "Media evidence"),
            "1 session, 9\u{a0}min\u{a0}00\u{a0}s on 1 day"
        );
        assert_eq!(
            value_of(&h, "General use evidence"),
            "2\u{a0}h\u{a0}00\u{a0}min on 1 day"
        );
        assert!(has_value(&h, "Compiling evidence"), "the other cards stay");
    }
}

/// DEC-143: the evidence line of every card has no mean confidence, whatever the block's confidence; item
/// confidences are untouched. In both themes.
#[test]
fn no_evidence_line_shows_a_mean_confidence() {
    for look in [DARK, LIGHT] {
        let h = reply_harness(docs::advice(), look);
        for name in ["Gaming evidence", "Compiling evidence"] {
            let text = value_of(&h, name);
            assert!(!text.contains("confidence"), "{name}: {text}");
        }
        assert!(h.query_by_label_contains("mean confidence").is_none());
        assert_eq!(
            value_of(&h, "D1 details"),
            "Cost free, confidence medium",
            "item confidence stays"
        );
    }
}

/// DEC-138, failure isolation: absurd values (NaN, negative or infinite confidence, the largest counts) render a
/// card without a panic and the page keeps its other content. In both themes.
#[test]
fn absurd_evidence_values_render_without_a_panic() {
    for look in [DARK, LIGHT] {
        for confidence in [f32::NAN, -1.0, f32::INFINITY, 1.0e30] {
            let mut reply = docs::advice();
            for w in &mut reply.workloads {
                w.sessions = u32::MAX;
                w.seconds = u64::MAX;
                w.days = u32::MAX;
                w.confidence = Some(confidence);
                w.minimum_met = false;
            }
            let h = reply_harness(reply, look);
            assert!(has_value(&h, "Compiling early advice"));
            assert!(has_value(&h, "Day-0 summary"));
        }
        let mut reply = docs::advice();
        for w in &mut reply.workloads {
            w.sessions = 0;
            w.seconds = 1;
            w.minimum_met = false;
            w.minimum = Some(perfy_wire::advice::Line("\u{202e}≥ 5 runs".to_owned()));
        }
        let h = reply_harness(reply, look);
        assert!(has_value(&h, "Gaming early advice"));
    }
}

/// ADV-H: a telemetry item states the data it rests on, and "Show in Measurements" opens History on the telemetry
/// window behind it; the day-0 cards have no such link. In both themes.
#[test]
fn a_telemetry_item_states_its_data_period_and_opens_its_window_in_history() {
    use perfy::ui::pages::advice::to_act_on;
    for look in [DARK, LIGHT] {
        let reply = docs::advice();
        let linked = reply
            .workloads
            .iter()
            .flat_map(|w| w.items.iter())
            .chain(reply.cross.iter())
            .filter(|i| to_act_on(i))
            .count();
        assert!(linked > 0);
        let mut h = reply_harness(reply, look);
        assert_eq!(
            value_of(&h, "GAME.display data period"),
            "Based on 16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04"
        );
        assert_eq!(
            h.get_all_by_label("Show in Measurements").count(),
            linked,
            "one link per shown telemetry item and none on a day-0 card"
        );
        let link = h
            .get_all_by_label("Show in Measurements")
            .next()
            .expect("a link");
        link.scroll_to_me();
        h.run();
        h.get_all_by_label("Show in Measurements")
            .next()
            .expect("a link")
            .click();
        h.run();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::History);
        // History now shows the reply's 30-day window, not a preset ending now.
        let range = value_of(&h, "Measurements range");
        assert!(
            range.starts_with("2026-09-04") && range.contains("to 2026-10-04"),
            "{range}"
        );
    }
}

/// The trace source whose `Advice` is "being prepared" (ADVICE-BG) until `ready` is set, as the service before its
/// first background result.
struct Preparing {
    inner: perfy::ui::source::trace::TraceSource,
    ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    asked: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl perfy::ui::source::DataSource for Preparing {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, perfy::ui::source::SourceError> {
        self.inner.connect()
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, perfy::ui::source::SourceError> {
        self.inner.status()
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
        q: &perfy_wire::ui::SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesData, perfy::ui::source::SourceError> {
        self.inner.query_series(q)
    }
    fn subscribe(
        &mut self,
        s: perfy_wire::ui::SeriesSelection,
    ) -> Result<u64, perfy::ui::source::SourceError> {
        self.inner.subscribe(s)
    }
    fn next_push(
        &mut self,
        t: std::time::Duration,
    ) -> Result<Option<(u64, perfy_wire::ui::Push)>, perfy::ui::source::SourceError> {
        self.inner.next_push(t)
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
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.ready.load(std::sync::atomic::Ordering::SeqCst) {
            return self.inner.advice(at);
        }
        // As the pipe client turns the service's refusal into a source error.
        Err(
            perfy_ipc::client::ClientError::Server(perfy_wire::ui::ErrorReply {
                req_id: Some(1),
                code: perfy_wire::ui::ErrorCode::Unavailable,
                detail: perfy_wire::ui::ADVICE_PREPARING.to_owned(),
            })
            .into(),
        )
    }
    fn compare(
        &mut self,
        r: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, perfy::ui::source::SourceError> {
        self.inner.compare(r)
    }
}

/// ADVICE-BG: before the service's first background result the page says "Advice is being prepared", not an
/// error or a busy service, asks again after 3 s on the UI clock, and then shows the result with its age under the
/// heading. In both themes.
#[test]
fn the_page_says_the_advice_is_being_prepared_then_shows_it_with_its_age() {
    use perfy::ui::pages::advice::{PREPARING, PREPARING_RETRY_US};
    use std::sync::atomic::Ordering;
    for look in [DARK, LIGHT] {
        let now = last_tick(&trace());
        let mut advice = docs::advice();
        advice.at = now.checked_add_micros(-180_000_000).expect("time");
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let source = Preparing {
            inner: trace_source().with_advice(advice),
            ready: std::sync::Arc::clone(&ready),
            asked: std::sync::Arc::clone(&asked),
        };
        let clock = std::sync::Arc::new(perfy_model::time::ManualClock::new(now));
        let app = perfy::ui::app::App::new(perfy::ui::app::AppConfig {
            feed: Box::new(perfy::ui::source::session::InlineFeed::new(source)),
            clock: std::sync::Arc::clone(&clock) as std::sync::Arc<dyn perfy_model::time::Clock>,
            zone: zone(),
            prefs_store: None,
            prefs: perfy::ui::prefs::Prefs {
                theme: look.theme,
                number_style: look.numbers,
            },
            local: Box::new(perfy::ui::local::FixedLocal::default()),
            endpoint: None,
            reconnector: None,
        });
        let mut h = harness(app);
        h.run();
        open(&mut h, "Advice");
        h.run();
        assert_eq!(value_of(&h, "Advice status"), PREPARING);
        assert!(h.query_by_label("Disconnected banner").is_none());
        assert!(!has_value(&h, "Advice as of"));
        let first = asked.load(Ordering::SeqCst);
        h.run();
        assert_eq!(
            asked.load(Ordering::SeqCst),
            first,
            "asked again before 3 s"
        );
        ready.store(true, Ordering::SeqCst);
        clock.advance_micros(PREPARING_RETRY_US);
        h.run();
        h.run();
        assert!(asked.load(Ordering::SeqCst) > first, "not asked again");
        assert!(!has_value(&h, "Advice status"));
        let age = value_of(&h, "Advice as of");
        assert!(age.starts_with("Computed 3\u{a0}min"), "{age}");
    }
}

/// LD-05: while the service relabels the stored seconds (its labels line says so among the inputs), a line under the
/// answer's age says how far it is and that the advice may change, above the items and outside the collapsed
/// "Inputs read"; once the relabel ends (the line says no more that it runs), the notice is gone. Before, the
/// progress was only inside "Inputs read". In both themes.
#[test]
fn a_running_relabel_is_said_at_the_top_of_advice_in_both_themes() {
    use perfy::ui::pages::advice::RELABEL_NOTICE;
    // A copy of the words `perfy-collector` `relabel_tests` pins (BC-1091).
    let running = "labels: 70 % of the labelled seconds of the last 30 days follow the current rules (version 6); \
                   Perfy relabels the others from the stored measurements, newest first";
    let finished = "labels: 100 % of the labelled seconds of the last 30 days follow the current rules (version 6)";
    for look in [DARK, LIGHT] {
        let with_line = |line: &str| {
            let mut advice = docs::advice();
            advice
                .inputs
                .push(perfy_wire::advice::Line(line.to_owned()));
            let source = trace_source()
                .with_advice(advice)
                .with_comparison(docs::comparison());
            let mut h = source_harness(source, look);
            open(&mut h, "Advice");
            h.run();
            h
        };
        let h = with_line(running);
        assert_eq!(
            value_of(&h, RELABEL_NOTICE),
            "Perfy is updating older data to the current rules: 70\u{a0}% done; advice may change when it ends"
        );
        assert!(
            h.get_by_label(RELABEL_NOTICE).rect().bottom()
                < h.get_by_label_contains("Inputs read (").rect().top(),
            "above the inputs"
        );
        assert!(!has_value(&with_line(finished), RELABEL_NOTICE));
        assert!(!has_value(&advice_harness(look), RELABEL_NOTICE));
    }
}

/// LE-15, LE-16: the inputs list counts every input, the capped ones included ("Inputs read (16)" over 15 lines and
/// "... and 2 more"), and writes the service's UTC times in the page's local time to the second
/// ("2026-10-31T21:48:47.562131Z"); the inventory line names the snapshot Components shows and when the advice read
/// the facts a user fixes again, where it gave the second time only. In both themes.
#[test]
fn the_inputs_count_every_input_and_read_their_times_locally_in_both_themes() {
    use perfy_wire::advice::Line;
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let mut advice = docs::advice();
        let snapshot = perfy_model::time::Timestamp::from_secs(docs::AT - 3600);
        advice.inventory_at = Some(perfy_model::time::Timestamp::from_secs(docs::AT));
        let stamp = perfy::cli::report::parse_utc("2026-10-31T21:48:47Z").expect("time");
        advice.inputs = std::iter::once(Line(
            "inventory snapshot of 2026-10-31T21:48:47.562131Z (412 items)".to_owned(),
        ))
        .chain((2..=15).map(|i| Line(format!("input {i}"))))
        .chain(std::iter::once(Line("... and 2 more".to_owned())))
        .collect();
        let inventory = perfy_wire::ui::InventorySnapshot {
            taken_at: snapshot,
            items: Vec::new(),
        };
        let mut h = source_harness(
            trace_source().with_advice(advice).with_inventory(inventory),
            look,
        );
        open(&mut h, "Advice");
        h.run();
        assert_eq!(
            value_of(&h, "Inventory"),
            format!(
                "Inventory of {}; power plan, V-Cache service, page file and PATH read again at {}",
                p.date_time(snapshot),
                p.date_time(perfy_model::time::Timestamp::from_secs(docs::AT))
            )
        );
        click_below(&mut h, "Inputs read (17)");
        let first = value_of(&h, "Input 1");
        assert_eq!(
            first,
            format!("inventory snapshot of {} (412 items)", p.date_time(stamp))
        );
    }
}
