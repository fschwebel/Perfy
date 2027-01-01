//! Behaviour tests of the Advice page through AccessKit (docs/design/ui.md §3.7, §6, DEC-210, DEC-203, DEC-207), in
//! dark and light themes, with the in-memory trace source answering the collector's documents (`common::docs`): the
//! one-line header, the ranked list of the items to act on across sections, a row expanding in place, the section
//! chips and their counts, a closed row's finding (the summary's first sentence) and the cause and episodes of an
//! open row (D-19), the empty list's recorded history (D-20), the collapsed groups (information, early signals, all
//! good, not enough data, details), not-applicable items left out, hostile data, and a golden of the page's text
//! (UIR-42).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy_wire::advice::{AdviceReply, ItemSeverity, ItemState, Line};

type H = egui_kittest::Harness<'static, perfy::ui::app::App>;

/// Item 623 (R-B-07): an item's nodes are named by its title and found by their AutomationId ("D1 state",
/// [`by_author_id`]); the page's other nodes by their names.
fn value_of(h: &H, name: &str) -> String {
    match by_author_id(h, name) {
        Some(n) => n.value().unwrap_or_else(|| panic!("{name} has no value")),
        None => common::value_of(h, name),
    }
}

/// [`value_of`]'s lookup: whether the node is shown.
fn has_value(h: &H, name: &str) -> bool {
    by_author_id(h, name).is_some() || common::has_value(h, name)
}

fn advice_harness(look: Look) -> H {
    reply_harness(docs::advice(), look)
}

fn reply_harness(reply: AdviceReply, look: Look) -> H {
    let source = trace_source()
        .with_advice(reply)
        .with_comparison(docs::comparison());
    let mut h = source_harness(source, look);
    open(&mut h, "Advice");
    h.run();
    h
}

/// The fixture's items to act on, in the list's order: the two free setup checks (unscored), then the free
/// telemetry items by score (X.commit 0.098, GAME.vram 0.031), then GAME.display (medium cost).
const RANKED: [&str; 5] = ["D1", "D8", "X.commit", "GAME.vram", "GAME.display"];

/// Item 623 (R-B-07, BC-3794): an item's nodes are named by its title, which the page shows, not by its rule id
/// ("D15 state"), which it never shows; the id stays as their AutomationId. Open rows included, in both themes.
#[test]
fn item_nodes_are_named_by_the_title_not_the_rule_id_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        click(&mut h, "BIOS update");
        for id in RANKED {
            let node = by_author_id(&h, &format!("{id} state")).expect("a marker");
            let name = node.accesskit_node().label().unwrap_or_default();
            assert!(
                name.ends_with(": state") && !name.contains(id),
                "{id}: {name}"
            );
        }
        let named_by_id: Vec<String> = h
            .query_all_by(|n| {
                n.label()
                    .is_some_and(|l| RANKED.iter().any(|id| l.starts_with(&format!("{id} "))))
            })
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        assert!(named_by_id.is_empty(), "{named_by_id:?}");
        assert!(has_value(&h, "D1 action 1"), "the open row's actions");
    }
}

/// Clicks the control labelled exactly `label` (a button, else any node: a chip is a radio button), scrolled into
/// view first; a row's title is also the text of a label inside it.
fn click(h: &mut H, label: &str) {
    let button = egui::accesskit::Role::Button;
    if by_author_id(h, label).is_some() {
        by_author_id(h, label).expect("shown").scroll_to_me();
        h.run();
        by_author_id(h, label).expect("shown").click();
    } else if h.query_by_role_and_label(button, label).is_some() {
        h.get_by_role_and_label(button, label).scroll_to_me();
        h.run();
        h.get_by_role_and_label(button, label).click();
    } else {
        h.get_by_label(label).scroll_to_me();
        h.run();
        h.get_by_label(label).click();
    }
    h.run();
}

/// Scrolls to the first node whose label contains `label`, then clicks it.
fn click_below(h: &mut H, label: &str) {
    h.get_by_label_contains(label).scroll_to_me();
    h.run();
    h.get_by_label_contains(label).click();
    h.run();
}

/// Opens "Changes, annotations and runs (n)", collapsed by default (LUI-46).
fn open_events(h: &mut H) {
    click_below(h, "Changes, annotations and runs (");
}

/// Opens "Details" (the window, the inventory, the inputs and each workload's evidence), collapsed by default.
fn open_details(h: &mut H) {
    click(h, "Details");
}

fn top(h: &H, name: &str) -> f32 {
    by_author_id(h, name).map_or_else(|| h.get_by_label(name).rect().top(), |n| n.rect().top())
}

/// The largest side of a painted marker shape, points (`row::MARKER` and its stroke).
const MARKER_SIDE: f32 = 14.0;

/// The colour of the state marker named `name`: the painted shape under the centre of its node.
fn marker_colour(h: &H, name: &str) -> egui::Color32 {
    let centre = by_author_id(h, name).expect("a marker").rect().center();
    // The marker's shape: at most its 12-point box (row frames and fills under it are larger).
    let small = |r: egui::Rect| {
        r.expand(1.0).contains(centre) && r.width() <= MARKER_SIDE && r.height() <= MARKER_SIDE
    };
    h.output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Path(p) if small(p.visual_bounding_rect()) => {
                match (&p.stroke.color, p.fill == egui::Color32::TRANSPARENT) {
                    (egui::epaint::ColorMode::Solid(c), true) => Some(*c),
                    (_, false) => Some(p.fill),
                    _ => None,
                }
            }
            egui::Shape::Circle(d) if small(d.visual_bounding_rect()) => {
                Some(if d.fill == egui::Color32::TRANSPARENT {
                    d.stroke.color
                } else {
                    d.fill
                })
            }
            egui::Shape::Rect(r) if small(r.visual_bounding_rect()) => Some(r.stroke.color),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no marker under {name}"))
}

/// The page with every group, every row of the fixture and the changes and details open, in a window tall enough
/// to show all of it.
fn expand_all(h: &mut H) {
    tall(h);
    for group in [
        "For information (",
        "Early signals (",
        "All good (",
        "Not enough data (",
    ] {
        if h.query_by_label_contains(group).is_some() {
            click_below(h, group);
        }
    }
    for title in [
        "BIOS update",
        "PATH folder permissions",
        "Commit limit nearly reached while RAM was free",
        "VRAM spill",
        "Frame rate is capped",
        "All-core CPU-bound builds",
    ] {
        if h.query_by_role_and_label(egui::accesskit::Role::Button, title)
            .is_some()
        {
            click(h, title);
        }
    }
    open_events(h);
    open_details(h);
}

/// DEC-210: the items to act on form one list across the setup checks, the workloads and the cross-workload items,
/// ranked by state, cost class and score; the header reads "5 to act on" with the answer's age; the early signal,
/// the passing check and the waiting check are not in the list. In both themes.
#[test]
fn the_list_ranks_the_items_to_act_on_across_sections_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = advice_harness(look);
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
        assert!(value_of(&h, "Advice as of").starts_with("computed "));
        for pair in RANKED.windows(2) {
            let (a, b) = (format!("{} state", pair[0]), format!("{} state", pair[1]));
            assert!(top(&h, &a) < top(&h, &b), "{a} above {b}");
        }
        for absent in ["BUILD.cpu state", "D3 state", "D2 stability watch state"] {
            assert!(!has_value(&h, absent), "{absent} is in the list");
        }
        assert_eq!(value_of(&h, "D1 state"), "Advised");
        // Rows are compact: no summary or step before a row is opened.
        assert!(!has_value(&h, "D1 summary"));
        assert!(!has_value(&h, "D1 action 1"));
    }
}

/// DEC-210: the header is one line (count, age, the refresh button); the window, the inventory and the inputs are
/// in the collapsed details. In both themes.
#[test]
fn the_header_is_one_line_and_the_inventory_moves_to_details_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        let count = h.get_by_label("Advice count").rect();
        let age = h.get_by_label("Advice as of").rect();
        let refresh = h
            .get_by_role_and_label(
                egui::accesskit::Role::Button,
                perfy::ui::pages::advice::REFRESH,
            )
            .rect();
        for (name, r) in [("age", age), ("refresh", refresh)] {
            assert!(
                r.top() < count.bottom() && count.top() < r.bottom(),
                "{name} {r:?} is not on the line of the count {count:?}"
            );
        }
        for hidden in ["Advice window", "Inventory", "Gaming evidence"] {
            assert!(!has_value(&h, hidden), "{hidden} is shown");
        }
        assert!(h.query_by_label_contains("Inputs read").is_none());
        open_details(&mut h);
        assert_eq!(
            value_of(&h, "Advice window"),
            "Period read: 2026-09-04 to 2026-10-04"
        );
        assert!(has_value(&h, "Inventory"));
        assert!(has_value(&h, "Gaming evidence"));
    }
}

/// DEC-210: a row shows its finding and cost; a click opens it in place (its full summary, steps, purchase and
/// ceiling), several rows can be open, and a second click closes it. In both themes.
#[test]
fn a_row_expands_in_place_and_several_can_be_open_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        assert_eq!(
            value_of(&h, "D1 finding"),
            "Update the BIOS: the BIOS is older than 1.B60 dated 2026-09-03, the newest release for this board in the \
             facts file (recorded on 2026-10-03), and the processor runs microcode 0xB404027, older than 0xB404035, \
             the first revision with AMD's security fixes AMD-SB-7055 (RDSEED) and AMD-SB-7033 (EntrySign)."
        );
        assert_eq!(value_of(&h, "D1 cost"), "Setup \u{b7} Free");
        assert_eq!(
            value_of(&h, "GAME.display cost"),
            "Gaming \u{b7} Medium cost"
        );
        assert_eq!(
            value_of(&h, "GAME.vram finding"),
            "Graphics memory (VRAM) was under pressure in 6.2 % of 16 h of gaming over 4 days, and the game's data \
             spilled to system memory in 2.1 %: the GPU then waits for the slower system memory, which shows as \
             stutter."
        );
        click(&mut h, "BIOS update");
        assert_eq!(value_of(&h, "D1 details"), "Free, confidence medium");
        assert_eq!(
            value_of(&h, "D1 action 2"),
            "2. Read the release notes before flashing: BIOS updates are often one-way (many boards refuse to go back \
             to an older version), and a release can reset or remove settings."
        );
        assert!(
            top(&h, "D1 action 2") < top(&h, "D8 state"),
            "opened in place"
        );
        click(&mut h, "Frame rate is capped");
        // REL-F04 (BC-3149): the label is neutral; the text says what kind of figure it gives.
        let ceiling = value_of(&h, "GAME.display ceiling");
        assert!(
            ceiling.starts_with("Possible gain: ") && ceiling.contains("1.82 ×"),
            "{ceiling}"
        );
        assert!(
            value_of(&h, "GAME.display purchase").contains("120 Hz or more with variable refresh")
        );
        assert!(has_value(&h, "D1 action 1"), "the first row stays open");
        click(&mut h, "BIOS update");
        assert!(!has_value(&h, "D1 action 1"), "closed again");
        assert!(has_value(&h, "GAME.display summary"));
    }
}

/// D-19 (DEC-210 until item 393): a closed row's finding is the first sentence of its summary, also for an item with
/// a cause and episodes, which are lines of their own in the open row only and are not repeated among its other
/// evidence. In both themes.
#[test]
fn a_closed_row_says_what_was_found_and_the_open_row_its_cause_and_when_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        // T5-24: the episode's UTC time in the page's local time, as the page's other times.
        let at = perfy::cli::report::parse_utc("2026-10-02T21:12:00Z").expect("time");
        let local = profile(look).date_time(at);
        assert_eq!(
            value_of(&h, "X.commit finding"),
            "Windows' commit limit (RAM plus the page file) was nearly reached in 36 min of 3.0 h of use over 3 days \
             from 2026-10-02 to 2026-10-04 (by workload: local AI use 100 %); during that time the RAM itself did not \
             run short."
        );
        assert!(!has_value(&h, "X.commit cause"), "closed");
        assert!(!has_value(&h, "X.commit when"), "closed");
        click(&mut h, "Commit limit nearly reached while RAM was free");
        assert_eq!(
            value_of(&h, "X.commit cause"),
            "model-runner.exe 64 % of the commit charge, unattributed 9 %; Local AI 100 %"
        );
        assert_eq!(
            value_of(&h, "X.commit when"),
            format!("3 times on 3 days, 36 min in all; longest 14 min on {local}")
        );
        // Each once: the open row's second line is the summary, not the cause and when again.
        assert!(!has_value(&h, "X.commit finding"));
        assert!(
            value_of(&h, "X.commit summary").starts_with("Windows' commit limit"),
            "{}",
            value_of(&h, "X.commit summary")
        );
        click(
            &mut h,
            "Evidence of Commit limit nearly reached while RAM was free (2)",
        );
        let first = value_of(&h, "X.commit evidence 1");
        assert!(!first.contains("model-runner"), "{first}");
        assert!(!has_value(&h, "X.commit evidence 3"));
    }
}

/// DEC-210: chips above the list filter it by section, each with its count of items to act on; only sections with
/// such items have a chip; under a chip the rows name no section. In both themes.
#[test]
fn chips_filter_the_list_by_section_with_their_counts_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        for chip in ["All (5)", "Setup (2)", "Gaming (2)", "Across workloads (1)"] {
            assert!(h.query_by_label(chip).is_some(), "no chip {chip}");
        }
        for none in ["Compiling (", "Local AI (", "Rendering ("] {
            assert!(h.query_by_label_contains(none).is_none(), "{none} chip");
        }
        click(&mut h, "Gaming (2)");
        assert!(has_value(&h, "GAME.vram state"));
        assert!(has_value(&h, "GAME.display state"));
        assert!(!has_value(&h, "D1 state"));
        assert!(!has_value(&h, "X.commit state"));
        assert_eq!(value_of(&h, "GAME.vram cost"), "Free");
        assert_eq!(
            value_of(&h, "Advice count"),
            "5 to act on",
            "the count stays"
        );
        click(&mut h, "Across workloads (1)");
        assert!(has_value(&h, "X.commit state"));
        assert!(!has_value(&h, "GAME.vram state"));
        click(&mut h, "All (5)");
        for id in RANKED {
            assert!(has_value(&h, &format!("{id} state")), "{id}");
        }
    }
}

/// A list of one section has no chips: there is nothing to filter. In both themes.
#[test]
fn a_list_of_one_section_has_no_chips_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        reply.workloads[0].items.clear();
        reply.cross.clear();
        let h = reply_harness(reply, look);
        assert_eq!(value_of(&h, "Advice count"), "2 to act on");
        assert!(h.query_by_label_contains("All (").is_none());
        assert_eq!(value_of(&h, "D1 cost"), "Free");
    }
}

/// DEC-203: an early signal is information: outside the list and its count, in its own collapsed group with the
/// dates of its data, its marker in the text colour. In both themes.
#[test]
fn early_signals_are_information_with_their_data_period_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
        assert!(!has_value(&h, "BUILD.cpu state"));
        click(&mut h, "Early signals (1)");
        assert_eq!(value_of(&h, "BUILD.cpu state"), "Early signal");
        assert_eq!(
            value_of(&h, "BUILD.cpu data period"),
            "Based on 1.0 h of compiling in 4 builds on 2 days, 2026-10-03 to 2026-10-04"
        );
        assert_eq!(
            marker_colour(&h, "BUILD.cpu state"),
            visuals(&h).text_color()
        );
        click(&mut h, "All-core CPU-bound builds");
        assert_eq!(value_of(&h, "BUILD.cpu details"), "Free, confidence low");
        assert!(!has_value(&h, "BUILD.cpu purchase"));
        assert_eq!(
            value_of(&h, "BUILD.cpu notes 1"),
            "Purchase advice waits until Perfy has enough data on this workload."
        );
    }
}

/// DEC-207: a passing check is one line under "All good", a check waiting for data without steps one line under
/// "Not enough data", and a not-applicable check is shown nowhere. In both themes.
#[test]
fn passing_checks_are_one_line_each_and_not_applicable_ones_are_hidden_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        let mut oem = reply.day0[1].clone();
        oem.id = Line("D10".to_owned());
        oem.title = Line("OEM update tool".to_owned());
        oem.state = ItemState::NotApplicable;
        reply.day0.push(oem);
        let mut h = reply_harness(reply, look);
        click(&mut h, "All good (1)");
        assert_eq!(
            value_of(&h, "D3 all good"),
            "Smart Access Memory (Resizable BAR): Resizable BAR is on: the BAR of the discrete GPU maps its whole VRAM."
        );
        assert_eq!(value_of(&h, "D3 state"), "Ok");
        click(&mut h, "Not enough data (1)");
        assert_eq!(
            value_of(&h, "D2 stability watch not enough data"),
            "Memory profile (EXPO), stability watch: The System log is not read yet."
        );
        expand_all(&mut h);
        assert!(!has_value(&h, "D10 state"));
        assert!(h.query_by_label_contains("OEM update tool").is_none());
        let shown: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::Label)
            .filter_map(|n| n.value())
            .collect();
        assert!(
            !shown.iter().any(|t| t.contains("OEM update tool")),
            "{shown:?}"
        );
    }
}

/// An Ok or waiting item with steps or notes, and a watched item, are "For information" rows that open in place.
/// In both themes.
#[test]
fn watched_items_and_items_with_steps_are_for_information_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        for item in &mut reply.day0 {
            match item.id.as_str() {
                "D3" => item.state = ItemState::Watching,
                "D2 stability watch" => {
                    item.notes = vec![Line("The watch starts with the System log.".to_owned())];
                }
                _ => {}
            }
        }
        let mut h = reply_harness(reply, look);
        assert!(h.query_by_label_contains("All good (").is_none());
        assert!(h.query_by_label_contains("Not enough data (").is_none());
        click(&mut h, "For information (2)");
        assert_eq!(value_of(&h, "D3 state"), "Watching");
        click(&mut h, "Memory profile (EXPO), stability watch");
        // UIR-33, UIF-65: an item waiting for evidence names what it lacks; T5-06: as the labelled list, not a
        // sentence built from it.
        assert_eq!(
            value_of(&h, "D2 stability watch missing"),
            "System-log source (WHEA-Logger, Kernel-Power, BugCheck)"
        );
        assert!(!has_value(&h, "D2 stability watch missing inputs 1"));
        // T5-10: the state of a waiting item is named as its group.
        assert_eq!(value_of(&h, "D2 stability watch state"), "Not enough data");
    }
}

/// T5-11: an Ok item shown for information (it found something and offers no step) has a marker named "For
/// information", not "Ok"; a passing check in All good keeps "Ok". In both themes.
#[test]
fn an_ok_item_shown_for_information_is_not_named_ok_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        for item in &mut reply.day0 {
            if item.id.as_str() == "D8" {
                item.state = ItemState::Ok;
                item.actions.clear();
                item.notes = vec![Line(
                    "Perfy found no step to offer for this finding, so it is shown as information, not as advice."
                        .to_owned(),
                )];
            }
        }
        let mut h = reply_harness(reply, look);
        click(&mut h, "For information (1)");
        assert_eq!(value_of(&h, "D8 state"), "For information");
        click(&mut h, "All good (1)");
        assert_eq!(value_of(&h, "D3 state"), "Ok");
    }
}

/// Bug class BC-480 (Y-12, LA-08): an early signal's marker is in the text colour, as Watching; Advised is a
/// warning; the Critical severity colours only an item to act on (an Ok item with it stays green). In both themes.
#[test]
fn only_items_to_act_on_take_the_warning_and_error_colours() {
    use perfy::ui::tone::Tone;
    let mut reply = docs::advice();
    let ok = reply
        .day0
        .iter_mut()
        .find(|i| i.state == ItemState::Ok)
        .expect("an Ok item");
    ok.severity = Some(ItemSeverity::Critical);
    for look in [DARK, LIGHT] {
        let mut h = reply_harness(reply.clone(), look);
        tall(&mut h);
        click(&mut h, "Early signals (1)");
        click(&mut h, "All good (1)");
        let v = visuals(&h);
        assert_eq!(marker_colour(&h, "BUILD.cpu state"), v.text_color());
        assert_eq!(marker_colour(&h, "D1 state"), Tone::Attention.colour_in(&v));
        assert_eq!(marker_colour(&h, "D3 state"), Tone::Good.colour_in(&v));
    }
}

/// LUI-44: the details line of an open row names the severity only when it is Critical. In both themes.
#[test]
fn the_details_line_names_only_a_critical_severity_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let d1 = advice
            .day0
            .iter_mut()
            .find(|i| i.id.as_str() == "D1")
            .expect("D1");
        d1.state = ItemState::Alert;
        let d8 = advice
            .day0
            .iter_mut()
            .find(|i| i.id.as_str() == "D8")
            .expect("D8");
        d8.state = ItemState::Alert;
        d8.severity = Some(ItemSeverity::Critical);
        let mut h = reply_harness(advice, look);
        assert_eq!(value_of(&h, "D1 state"), "Alert");
        click(&mut h, "BIOS update");
        click(&mut h, "PATH folder permissions");
        assert_eq!(value_of(&h, "D1 details"), "Free, confidence medium");
        assert!(
            value_of(&h, "D8 details").starts_with("Critical, "),
            "{}",
            value_of(&h, "D8 details")
        );
    }
}

/// An empty list says so for the answer's window. In both themes.
#[test]
fn nothing_to_act_on_is_said_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        for item in reply
            .day0
            .iter_mut()
            .chain(reply.workloads.iter_mut().flat_map(|w| w.items.iter_mut()))
            .chain(reply.cross.iter_mut())
        {
            if matches!(item.state, ItemState::Alert | ItemState::Advised) {
                item.state = ItemState::Ok;
            }
        }
        let h = reply_harness(reply, look);
        assert_eq!(value_of(&h, "Advice count"), "0 to act on");
        assert_eq!(value_of(&h, "Advice list"), "Nothing to act on now");
        // D-20: a service without the store's span (this trace) adds nothing.
        assert!(!has_value(&h, "Advice history"));
    }
}

/// The fixture with nothing to act on: its alerts and advice passed.
fn nothing_to_act_on() -> AdviceReply {
    let mut reply = docs::advice();
    for item in reply
        .day0
        .iter_mut()
        .chain(reply.workloads.iter_mut().flat_map(|w| w.items.iter_mut()))
        .chain(reply.cross.iter_mut())
    {
        if matches!(item.state, ItemState::Alert | ItemState::Advised) {
            item.state = ItemState::Ok;
        }
    }
    reply
}

/// A store whose oldest data is `hours` before the fixture's evaluation, as the service tells it (protocol 8).
fn recorded_for(hours: i64) -> perfy_wire::settings::HistorySpan {
    let at = perfy_model::time::Timestamp::from_secs(docs::AT);
    let start = perfy_model::time::Timestamp::from_secs(docs::AT - hours * 3600);
    perfy_wire::settings::HistorySpan {
        now: at,
        raw: Some(start),
        minute: Some(start),
        history: Some(start),
    }
}

/// The Advice page over `reply`, with the service telling the store's span (`span`) and the history size (`choice`,
/// else the trace's default), a few frames after the page opened: the page asks for the span itself (D-20).
fn span_harness(
    reply: AdviceReply,
    span: perfy_wire::settings::HistorySpan,
    choice: Option<perfy_model::retention::Choice>,
    look: Look,
) -> H {
    let mut source = trace_source()
        .with_advice(reply)
        .with_comparison(docs::comparison())
        .with_history_span(span);
    if let Some(choice) = choice {
        source = source.with_settings(perfy_wire::settings::SettingsReply {
            choice,
            pending: None,
            recording: perfy_wire::settings::Recording::On,
            error: None,
            profile: perfy_wire::settings::MeasuredProfile::default(),
        });
    }
    let mut h = source_harness(source, look);
    open(&mut h, "Advice");
    for _ in 0..4 {
        h.run();
    }
    h
}

/// D-20: while the store holds less than the 30 days the workload rules read, an empty list adds how long Perfy has
/// recorded (whole days; under a day, "less than a day"), without Settings having been opened. In both themes.
#[test]
fn an_empty_list_says_how_long_perfy_has_recorded_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = span_harness(nothing_to_act_on(), recorded_for(3 * 24 + 5), None, look);
        assert_eq!(value_of(&h, "Advice list"), "Nothing to act on now");
        assert_eq!(
            value_of(&h, "Advice history"),
            "Perfy has recorded for 3 days so far; workload advice needs more days of use."
        );
        let h = span_harness(nothing_to_act_on(), recorded_for(5), None, look);
        assert_eq!(
            value_of(&h, "Advice history"),
            "Perfy has recorded for less than a day so far; workload advice needs a few days of use."
        );
        let h = span_harness(nothing_to_act_on(), recorded_for(30), None, look);
        assert_eq!(
            value_of(&h, "Advice history"),
            "Perfy has recorded for 1 day so far; workload advice needs more days of use."
        );
    }
}

/// D-20: no such line once the store holds the whole period, nor under a list with items to act on; a history size
/// that keeps fewer days than the period says so instead. In both themes.
#[test]
fn the_recorded_history_is_said_only_while_short_and_the_list_empty_in_both_themes() {
    use perfy_model::retention::Choice;
    for look in [DARK, LIGHT] {
        let h = span_harness(nothing_to_act_on(), recorded_for(30 * 24), None, look);
        assert_eq!(value_of(&h, "Advice list"), "Nothing to act on now");
        assert!(!has_value(&h, "Advice history"), "the whole period");
        let h = span_harness(docs::advice(), recorded_for(3 * 24), None, look);
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
        assert!(!has_value(&h, "Advice history"), "items to act on");
        let h = span_harness(
            nothing_to_act_on(),
            recorded_for(400 * 24),
            Some(Choice::OneWeek),
            look,
        );
        assert_eq!(
            value_of(&h, "Advice history"),
            "The history size in Settings keeps 1 week; workload advice looks at the last 30 days."
        );
    }
}

/// An advice reply that lists no event, over the fixture's 30 days.
fn without_events() -> AdviceReply {
    let mut advice = docs::advice();
    advice.events.clear();
    advice
}

/// Item 570 (BC-3528): the sentence under an empty list of changes starts where the store does while the store holds
/// less than the period. In both themes.
#[test]
fn an_empty_event_list_starts_at_the_stores_first_data_in_both_themes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let advice = without_events();
        let span = recorded_for(3 * 24);
        let start = span.raw.expect("a raw start");
        let h = span_harness(advice.clone(), span, None, look);
        assert_eq!(
            value_of(&h, "Events"),
            format!("None from {} to {}", p.date(start), p.date(advice.to))
        );
    }
}

/// Item 623 (R-B-24): a store whose first data fall on the period's last date, 2 h before its end, is one day, not a
/// range of one date to itself, with the time Perfy began, in the user's date and time formats and time zone; the same
/// under Details without workload data. In both themes.
#[test]
fn empty_lists_of_a_one_day_store_name_the_day_and_when_perfy_began_in_both_themes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let mut advice = without_events();
        advice.workloads.clear();
        let span = recorded_for(2);
        let mut h = span_harness(advice.clone(), span, None, look);
        // 10:00 UTC is 12:00 in the tests' zone, UTC+02:00.
        let noon = p.time_to_the_minute(span.raw.expect("a raw start"));
        assert!(
            noon.starts_with("12:00") && !noon.contains(":00:"),
            "{noon}"
        );
        let day = format!("on {} (Perfy has recorded since {noon})", p.date(advice.to));
        assert_eq!(value_of(&h, "Events"), format!("None {day}"));
        open_details(&mut h);
        assert_eq!(
            value_of(&h, "Workloads"),
            format!("No labelled workload data {day}")
        );
    }
}

/// Item 623 (R-B-24): a period of one day reads as one date wherever its dates show, without a time while the store's
/// start is not known or is older than the day. In both themes.
#[test]
fn a_one_day_period_reads_as_one_date_in_both_themes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let mut advice = without_events();
        advice.from = perfy_model::time::Timestamp::from_secs(docs::AT - 3600);
        let day = p.date(advice.to);
        let older = span_harness(advice.clone(), recorded_for(40 * 24), None, look);
        let mut unknown = reply_harness(advice, look);
        assert_eq!(value_of(&older, "Events"), format!("None on {day}"));
        assert_eq!(value_of(&unknown, "Events"), format!("None on {day}"));
        open_details(&mut unknown);
        assert_eq!(
            value_of(&unknown, "Advice window"),
            format!("Period read: {day}")
        );
    }
}

/// Item 623 (BC-3528, found by the class's widened search): Details' line for no workload data starts where a store
/// younger than the period does, as the event list's sentence does. In both themes.
#[test]
fn details_without_workload_data_start_at_the_stores_first_data_in_both_themes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let mut advice = docs::advice();
        advice.workloads.clear();
        let span = recorded_for(3 * 24);
        let start = span.raw.expect("a raw start");
        let mut h = span_harness(advice.clone(), span, None, look);
        open_details(&mut h);
        assert_eq!(
            value_of(&h, "Workloads"),
            format!(
                "No labelled workload data from {} to {}",
                p.date(start),
                p.date(advice.to)
            )
        );
    }
}

/// Item 570: with no span (an older service, settings not yet answered) the sentence keeps the period's start, and so
/// does a store older than the period. In both themes.
#[test]
fn an_empty_event_list_keeps_the_periods_start_without_a_shorter_store_in_both_themes() {
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let advice = without_events();
        let whole = format!("None from {} to {}", p.date(advice.from), p.date(advice.to));
        let h = reply_harness(advice.clone(), look);
        assert_eq!(value_of(&h, "Events"), whole, "no span");
        let h = span_harness(advice.clone(), recorded_for(40 * 24), None, look);
        assert_eq!(
            value_of(&h, "Events"),
            whole,
            "a span older than the period"
        );
    }
}

/// UIF-43: state and resource codes become names; a GPU's PCI id is left out of the shown text.
#[test]
fn shares_use_display_names() {
    let mut h = advice_harness(DARK);
    open_details(&mut h);
    let p = profile(DARK);
    assert_eq!(
        value_of(&h, "Gaming states"),
        format!(
            "Time by state: Limited {}\u{a0}%, Capped {}\u{a0}%",
            p.number(40.6, 1),
            p.number(40.0, 1)
        )
    );
    assert_eq!(
        value_of(&h, "Gaming limiters"),
        format!("Time by limiting part: GPU {}\u{a0}%", p.number(30.0, 1))
    );
    assert!(value_of(&h, "Compiling limiters").contains("CPU (all cores)"));
}

/// BC-225: Advice's own quantities (shares, hours, frame rates) join number and unit with a no-break space, in both
/// themes and number styles.
#[test]
fn advice_joins_number_and_unit_with_a_no_break_space_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        open_details(&mut h);
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Gaming evidence"),
            "4 sessions, 16\u{a0}h\u{a0}00\u{a0}min on 4 days"
        );
        assert_eq!(
            value_of(&h, "Gaming frame rate"),
            format!(
                "Frame rate: typical session median {}\u{a0}fps; lowest 1\u{a0}% low of a session {}\u{a0}fps",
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

/// H2-03, H2-04: one statement of a workload's evidence below its minimum (the early-advice line), and the evidence
/// line counts builds as that line does.
#[test]
fn a_workload_below_its_minimum_states_its_evidence_once() {
    let mut h = advice_harness(DARK);
    open_details(&mut h);
    assert!(!has_value(&h, "Compiling minimum"));
    assert!(value_of(&h, "Compiling early advice").contains("4 builds"));
    assert_eq!(
        value_of(&h, "Compiling evidence"),
        "4 builds, 1\u{a0}h\u{a0}00\u{a0}min on 2 days"
    );
}

/// H2-05, H2-06: the page names no rule id after a title, no classifier version in its header and no "No rule
/// fired"; the version is in the collapsed inputs. In both themes.
#[test]
fn the_page_shows_no_internal_codes_in_its_headings_and_empty_states() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        expand_all(&mut h);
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
            "Rank ",
        ] {
            assert!(
                !texts.iter().any(|t| t.contains(forbidden)),
                "{forbidden} is shown"
            );
        }
        click_below(&mut h, "Inputs read");
        assert_eq!(value_of(&h, "Classifier version"), "Classifier version 1");
    }
}

/// UIR-33, UIF-64, ADVICE-BG: the age of the service's result is measured on the wall clock (the harness clock stands
/// at the trace's end), in the header.
#[test]
fn the_answer_shows_its_age_on_the_wall_clock() {
    for look in [DARK, LIGHT] {
        let now = last_tick(&trace());
        let at = now.checked_add_micros(-2 * 3_600_000_000).expect("time");
        let mut advice = docs::advice();
        advice.at = at;
        let h = reply_harness(advice, look);
        let p = profile(look);
        let when = if p.date(at) == p.date(now) {
            p.time(at)
        } else {
            p.date_time(at)
        };
        assert_eq!(
            value_of(&h, "Advice as of"),
            format!("computed 2\u{a0}h\u{a0}00\u{a0}min ago, at {when}")
        );
    }
}

/// LA-06: a warning line is a dot in the warning colour and its explanation in the text colour. In both themes.
#[test]
fn an_old_answer_has_a_warning_dot_and_plain_text() {
    use perfy::ui::tone::Tone;
    for look in [DARK, LIGHT] {
        let now = last_tick(&trace());
        let mut advice = docs::advice();
        advice.at = now.checked_add_micros(-2 * 3_600_000_000).expect("time");
        let h = reply_harness(advice, look);
        let v = visuals(&h);
        assert_eq!(
            dot_before(&h, "Advice count"),
            Some(Tone::Attention.colour_in(&v))
        );
        assert_eq!(text_colour(&h, "Advice as of"), v.text_color());
    }
}

/// DEC-215: while a window asks for it, the service evaluates the advice again 60 minutes after its last evaluation
/// at the latest, and the window asks every 2 minutes, so an answer a few minutes more than an hour old is current:
/// the warning dot comes after 75 minutes (`OLD_AFTER_US`). After 1 h, a current answer was marked old until the
/// next result reached the window. In both themes.
#[test]
fn an_answer_is_old_after_75_minutes_not_after_an_hour() {
    use perfy::ui::pages::advice::OLD_AFTER_US;
    use perfy::ui::tone::Tone;
    assert_eq!(OLD_AFTER_US, 75 * 60 * 1_000_000);
    for look in [DARK, LIGHT] {
        let now = last_tick(&trace());
        let has_dot = |minutes: i64| {
            let mut advice = docs::advice();
            advice.at = now.checked_add_micros(-minutes * 60_000_000).expect("time");
            let h = reply_harness(advice, look);
            let warning = Tone::Attention.colour_in(&visuals(&h));
            dot_before(&h, "Advice count") == Some(warning)
        };
        assert!(
            !has_dot(70),
            "70 min old: the service's hour and the window's request"
        );
        assert!(has_dot(80), "80 min old");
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

/// LC-08: "After" and the headers of the collapsible lists name an item by its title, never by its rule id; an id
/// that no item of the answer carries is shown as received. In both themes.
#[test]
fn after_and_the_collapsible_headers_name_items_by_title_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.cross[0].after = vec![Line("D3".to_owned()), Line("D99".to_owned())];
        let mut h = reply_harness(advice, look);
        click(&mut h, "Commit limit nearly reached while RAM was free");
        assert_eq!(
            value_of(&h, "X.commit after"),
            "Smart Access Memory (Resizable BAR), D99"
        );
        assert!(h.query_by_label_contains("of X.commit").is_none());
        assert!(
            h.query_by_label("Evidence of Commit limit nearly reached while RAM was free (2)")
                .is_some()
        );
        assert_eq!(
            value_of(&h, "X.commit notes 1"),
            "No RAM purchase: more RAM would also raise the commit limit, but a larger page file raises it for free \
             while the RAM is not full."
        );
        // D3 is on the page (All good): a link; D99 is not: plain text.
        assert!(
            h.query_by_role_and_label(
                egui::accesskit::Role::Link,
                "Smart Access Memory (Resizable BAR)"
            )
            .is_some()
        );
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Link, "D99")
                .is_none()
        );
    }
}

/// An "After" id of a setup check that is not in the answer is named by the check's title ("D4" is "Commit
/// pressure"), as plain text. In both themes.
#[test]
fn after_names_a_check_outside_the_answer_by_its_title_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        click(&mut h, "Commit limit nearly reached while RAM was free");
        assert_eq!(value_of(&h, "X.commit after"), "Commit pressure");
        // The value sits on the line of its label.
        let text_top = |text: &str| {
            h.query_all_by_role(egui::accesskit::Role::Label)
                .find(|n| n.value().as_deref() == Some(text))
                .unwrap_or_else(|| panic!("no label {text:?}"))
                .rect()
                .top()
        };
        let (label, value) = (text_top("Do first"), text_top("Commit pressure"));
        assert!((label - value).abs() <= 1.0, "{label} / {value}");
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Link, "Commit pressure")
                .is_none()
        );
    }
}

/// An "After" link opens the item it names: its row opens, the chips show it again and its group opens. In both
/// themes.
#[test]
fn an_after_link_opens_the_item_it_names_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.cross[0].after = vec![Line("D1".to_owned()), Line("BUILD.cpu".to_owned())];
        let mut h = reply_harness(advice, look);
        click(&mut h, "Across workloads (1)");
        click(&mut h, "Commit limit nearly reached while RAM was free");
        assert!(!has_value(&h, "D1 state"), "filtered out by the chip");
        h.get_by_role_and_label(egui::accesskit::Role::Link, "BIOS update")
            .click();
        h.run();
        h.run();
        assert!(has_value(&h, "D1 action 1"), "D1 is open");
        assert!(h.query_by_label("All (5)").is_some());
        // An early signal: its group opens with its row.
        h.get_by_role_and_label(egui::accesskit::Role::Link, "All-core CPU-bound builds")
            .click();
        h.run();
        h.run();
        assert!(has_value(&h, "BUILD.cpu action 1"), "BUILD.cpu is open");
    }
}

#[test]
fn strings_from_the_collector_are_escaped_and_evidence_opens_on_demand() {
    let mut h = advice_harness(DARK);
    click(&mut h, "PATH folder permissions");
    assert!(!has_value(&h, "D8 evidence 1"), "collapsed by default");
    click(&mut h, "Evidence of PATH folder permissions (1)");
    let shown = value_of(&h, "D8 evidence 1");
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

/// UIR-42: the page's text with the fixture, every group, row, the changes and the details open, as "name: value"
/// lines in reading order (`PERFY_BLESS=1` rewrites tests/golden/advice-page.txt).
#[test]
fn the_advice_page_text_matches_its_golden() {
    let mut h = advice_harness(LIGHT);
    expand_all(&mut h);
    let lines: Vec<String> = h
        .query_all_by_role(egui::accesskit::Role::Unknown)
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            // The top bar is not the page (its connection line carries the build ids).
            if [
                "Connection",
                perfy::ui::app::NOW_LIMITER_LINE,
                perfy::ui::app::LIMITER_LINE,
            ]
            .contains(&label.as_str())
            {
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

/// Failure isolation (AGENTS.md section 15): hostile answers (absurd numbers, texts of any length and content, any
/// state, causes and episodes of any text, workloads the window does not know) render with every group open and
/// keep the count; in both themes.
#[test]
fn hostile_answers_render_with_every_group_open_in_both_themes() {
    perfy_testkit::check("advice page hostile", 6, |rng, case| {
        let reply = hostile::advice(rng, docs::advice());
        let expected = perfy::ui::pages::advice::acting(&reply, &Default::default()).len();
        let look = if case % 2 == 0 { DARK } else { LIGHT };
        let mut h = reply_harness(reply, look);
        expand_all(&mut h);
        assert_eq!(
            value_of(&h, "Advice count"),
            format!("{expected} to act on")
        );
        Ok(())
    });
}

/// Failure isolation: a list of 404 items, 400 of them with empty ids, titles and summaries, absurd scores and no
/// cost, renders at the narrowest window with no overlap and nothing past it; in both themes.
#[test]
fn a_huge_list_of_empty_items_fits_the_narrowest_window_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        let template = reply.day0[0].clone();
        reply.cross = (0..400)
            .map(|n| {
                let mut item = template.clone();
                item.id = Line(String::new());
                item.title = Line(String::new());
                item.summary = Line(String::new());
                item.cost = None;
                item.score = [Some(f32::NAN), Some(f32::INFINITY), Some(-1.0e30), None][n % 4];
                item.state = if n % 2 == 0 {
                    ItemState::Alert
                } else {
                    ItemState::Advised
                };
                item
            })
            .collect();
        let mut h = reply_harness(reply, look);
        h.set_size(egui::vec2(640.0, 900.0));
        h.run_steps(4);
        assert_eq!(value_of(&h, "Advice count"), "404 to act on");
        let faults = layout::faults(&h);
        assert!(faults.is_empty(), "{faults:#?}");
    }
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

/// LUI-07: a limiter share names its GPU and disk from the inventory (the code stays in the hover text). Item 623
/// (A-08): a share of zero is left out, one that rounds to zero reads "under 0.1 %".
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
            name: Line(name.to_owned()),
            share,
        };
        game.limiters = vec![
            share("GPU 1002:7550", 0.3),
            share("DISK WDC WD80EAZZ-00BKLB0", 0.001),
            share("CPU_1T", 0.0004),
            share("DISK WD_BLACK SN850X 4000GB", 0.0),
        ];
        let source = trace_source()
            .with_advice(advice)
            .with_inventory(device_inventory());
        let mut h = source_harness(source, look);
        open(&mut h, "Advice");
        h.run();
        open_details(&mut h);
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Gaming limiters"),
            format!(
                "Time by limiting part: GPU AMD Radeon RX 9070 {}\u{a0}%, Disk WDC WD80EAZZ-00BKLB0 (HDD) {tenth}\u{a0}%, \
                 CPU (single thread) under\u{a0}{tenth}\u{a0}%",
                p.number(30.0, 1),
                tenth = p.number(0.1, 1)
            )
        );
    }
}

/// Review of item 623: "Time by state" and "Time by limiting part" agree: Limited is the sum of its limiters. Rounded
/// each on its own, 62.46 % read 62.4 % as a state and 62.5 % as a limiter. In both themes.
#[test]
fn limited_is_the_sum_of_its_limiters_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        let game = advice
            .workloads
            .iter_mut()
            .find(|w| w.workload == 2)
            .expect("the Game block");
        let share = |name: &str, share: f32| perfy_wire::advice::Share {
            name: Line(name.to_owned()),
            share,
        };
        game.states = vec![
            share("LIMITED", 0.6246),
            share("CAPPED", 0.1877),
            share("UNCONSTRAINED", 0.1877),
        ];
        game.limiters = vec![share("CPU_ALL", 0.6246)];
        let mut h = reply_harness(advice, look);
        open_details(&mut h);
        let p = profile(look);
        let [limited, capped, not] = [62.5, 18.8, 18.7].map(|v| p.number(v, 1));
        assert_eq!(
            [
                value_of(&h, "Gaming states"),
                value_of(&h, "Gaming limiters")
            ],
            [
                format!(
                    "Time by state: Limited {limited}\u{a0}%, Capped {capped}\u{a0}%, Not limited {not}\u{a0}%"
                ),
                format!("Time by limiting part: CPU (all cores) {limited}\u{a0}%"),
            ]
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
            text: Line("game_mode: on -> (absent)".to_owned()),
        }];
        let mut h = reply_harness(advice, look);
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
/// "0 sessions".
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
        let mut h = reply_harness(advice, look);
        open_details(&mut h);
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
        let mut h = reply_harness(advice, look);
        open_details(&mut h);
        assert!(!has_value(&h, "Gaming minimum"));
        assert_eq!(
            value_of(&h, "Gaming early advice"),
            "Early signals only: 42\u{a0}min\u{a0}00\u{a0}s of gaming so far; full advice needs at least \
             2\u{a0}h\u{a0}18\u{a0}min more."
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
        text: Line(text.to_owned()),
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

/// LUI-46, LUI-09, 85b (BC-04): the change list is collapsed by default with its row count, newest first, a device's
/// changes of one second on one row and an added device named as such, with a filter per kind.
#[test]
fn the_change_list_is_grouped_newest_first_collapsed_and_filtered_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.events = event_burst();
        let mut h = reply_harness(advice, look);
        assert!(!has_value(&h, "Event 1"), "collapsed by default");
        click_below(&mut h, "Changes, annotations and runs (4)");
        assert!(
            value_of(&h, "Event 1").ends_with("Change: Storage: Disks 1 -> 2"),
            "{}",
            value_of(&h, "Event 1")
        );
        // T5-28: a run says how long it took, not "wall".
        assert!(
            value_of(&h, "Event 2")
                .ends_with("Run: cargo build -r: took 93.5 s, CPU time 2400.0 s, exit code 0"),
            "{}",
            value_of(&h, "Event 2")
        );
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
            rows[1].ends_with("Change: Disk SanDisk Ultra USB 3.0 added: class unknown"),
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
/// folded under their own count. In both themes.
#[test]
fn a_setting_change_is_not_buried_among_minor_changes_in_both_themes() {
    use perfy_wire::advice::{EventKind, EventLine};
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
        let mut h = reply_harness(advice, look);
        click_below(&mut h, "Changes, annotations and runs (51)");
        assert!(
            value_of(&h, "Event 1").contains("Memory module 1: JEDEC speed 4800"),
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
/// the change list shows one row of that GPU's fields. In both themes.
#[test]
fn a_gpu_driver_install_is_one_change_row_in_both_themes() {
    use perfy_wire::advice::{EventKind, EventLine};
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
        let mut h = reply_harness(advice, look);
        click_below(&mut h, "Changes, annotations and runs (");
        let row = value_of(&h, "Event 1");
        assert!(
            row.ends_with(
                "Change: GPU 1: name Microsoft Basic Display Adapter -> AMD Radeon RX 9070; kind \
                 integrated -> discrete; VRAM 0 B -> 15 GiB"
            ),
            "{row}"
        );
        assert!(!has_value(&h, "Event 2"), "{}", value_of(&h, "Event 2"));
    }
}

/// N5 uif: the hand-written telemetry items of the fixture are worded as the engine words them (plain language: no
/// classifier state or resource code, no ON/OFF, no formula, no design-document reference).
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
    // The note as the collector writes it (item 577, BC-3526).
    let note = perfy_wire::advice::capped_events_note(1234);
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.inputs.push(Line(note.clone()));
        let rows = advice.events.len();
        let mut h = reply_harness(advice, look);
        let n = profile(look).number(1234.0, 0);
        click_below(
            &mut h,
            &format!("Changes, annotations and runs ({rows} listed, {n} more not listed)"),
        );
        assert_eq!(
            value_of(&h, "Events left out"),
            format!(
                "{n} more are not listed: setting and device changes come first, then the newest runs, annotations \
                 and other changes"
            )
        );
        let mut h = advice_harness(look);
        open_events(&mut h);
        assert!(h.query_by_label_contains("more not listed").is_none());
        assert!(!has_value(&h, "Events left out"));
    }
}

/// Item 554 (BC-3329): the event rows the service's read refused (its note among the inputs, `refused_events_note`)
/// are named beside the list, in its title and under it, and an empty list does not say "None". In both themes.
#[test]
fn event_rows_the_service_could_not_read_are_named_beside_the_list_in_both_themes() {
    use perfy_wire::advice::refused_events_note;
    let note = Line(refused_events_note(2, Some("invalid data: mark bits")));
    for look in [DARK, LIGHT] {
        let mut advice = docs::advice();
        advice.inputs.push(note.clone());
        let rows = advice.events.len();
        let mut h = reply_harness(advice.clone(), look);
        click_below(
            &mut h,
            &format!("Changes, annotations and runs ({rows} listed, 2 not read)"),
        );
        assert_eq!(
            value_of(&h, "Events not read"),
            "2 event rows could not be read, so they are not listed: open Details, then Inputs read, to see why"
        );
        // Without a note the list reads as before.
        let mut h = advice_harness(look);
        open_events(&mut h);
        assert!(!has_value(&h, "Events not read"));
        // With no event listed, the page does not say that none happened.
        advice.events.clear();
        advice.inputs = vec![Line(refused_events_note(1, None))];
        let h = reply_harness(advice, look);
        let p = profile(look);
        let (from, to) = (docs::advice().from, docs::advice().to);
        assert_eq!(
            value_of(&h, "Events"),
            format!("None listed from {} to {}", p.date(from), p.date(to))
        );
        assert_eq!(
            value_of(&h, "Events not read"),
            "1 event row could not be read, so it is not listed: open Details, then Inputs read, to see why"
        );
    }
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
            let mut h = reply_harness(reply, look);
            open_details(&mut h);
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

/// DEC-138: a workload below its evidence minimum says once in Details how much it rests on and what is missing; a
/// workload at its minimum has no such line. In both themes.
#[test]
fn a_short_workload_states_its_evidence_and_a_met_one_does_not() {
    let details = |reply: AdviceReply, look: Look| {
        let mut h = reply_harness(reply, look);
        open_details(&mut h);
        h
    };
    for look in [DARK, LIGHT] {
        let h = details(docs::advice(), look);
        assert_eq!(
            value_of(&h, "Compiling early advice"),
            "Early signals only: 1\u{a0}h\u{a0}00\u{a0}min and 4 builds of compiling so far; \
             full advice needs at least 1\u{a0}h\u{a0}00\u{a0}min more or 6 more builds."
        );
        assert!(
            !has_value(&h, "Gaming early advice"),
            "Gaming met its minimum"
        );
        let mut reply = docs::advice();
        let game = reply
            .workloads
            .iter_mut()
            .find(|w| w.workload == 2)
            .expect("gaming");
        game.sessions = 2;
        game.seconds = 4200;
        game.minimum_met = false;
        let h = details(reply, look);
        assert_eq!(
            value_of(&h, "Gaming early advice"),
            "Early signals only: 1\u{a0}h\u{a0}10\u{a0}min and 2 sessions of gaming so far; \
             full advice needs at least 1\u{a0}h\u{a0}50\u{a0}min more and 1 more session."
        );
        let mut reply = docs::advice();
        for w in &mut reply.workloads {
            w.minimum_met = true;
        }
        let h = details(reply, look);
        assert!(!has_value(&h, "Gaming early advice"));
        assert!(!has_value(&h, "Compiling early advice"));
    }
}

/// DEC-138: a workload without data has no chip, no details block and no mention on the page. In both themes.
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
        let mut h = reply_harness(reply, look);
        open_details(&mut h);
        assert!(
            has_value(&h, "Compiling evidence"),
            "the seen workloads stay"
        );
        for name in ["Local AI", "VR"] {
            assert!(h.query_by_label(name).is_none(), "{name} is mentioned");
            assert!(h.query_by_label_contains(&format!("{name} (")).is_none());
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

/// DEC-143: a workload seen for seconds and without an advice item has no details block and no mention; with an item
/// it is shown whatever its time; a long one without an item stays. In both themes.
#[test]
fn a_tiny_workload_without_an_item_appears_nowhere_but_one_with_an_item_or_time_stays() {
    for look in [DARK, LIGHT] {
        let mut reply = docs::advice();
        reply.workloads.push(block(5, 20, false)); // Virtual machine, 20 s, no item
        reply.workloads.push(block(6, 9 * 60, true)); // Media, 9 min, with an item
        reply.workloads.push(block(7, 2 * 3600, false)); // Other, 2 h, no item
        let mut h = reply_harness(reply, look);
        open_details(&mut h);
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
        assert!(has_value(&h, "Compiling evidence"), "the others stay");
    }
}

/// DEC-143: no workload evidence line shows a mean confidence; item confidences are untouched. In both themes.
#[test]
fn no_evidence_line_shows_a_mean_confidence() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        open_details(&mut h);
        for name in ["Gaming evidence", "Compiling evidence"] {
            let text = value_of(&h, name);
            assert!(!text.contains("confidence"), "{name}: {text}");
        }
        assert!(h.query_by_label_contains("mean confidence").is_none());
        click(&mut h, "BIOS update");
        assert_eq!(
            value_of(&h, "D1 details"),
            "Free, confidence medium",
            "item confidence stays"
        );
    }
}

/// DEC-138, failure isolation: absurd workload values (NaN, negative or infinite confidence, the largest counts)
/// render without a panic and the page keeps its other content. In both themes.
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
            let mut h = reply_harness(reply, look);
            open_details(&mut h);
            assert!(has_value(&h, "Compiling early advice"));
            assert!(has_value(&h, "Advice count"));
        }
        let mut reply = docs::advice();
        for w in &mut reply.workloads {
            w.sessions = 0;
            w.seconds = 1;
            w.minimum_met = false;
            w.minimum = Some(Line("\u{202e}≥ 5 runs".to_owned()));
        }
        let mut h = reply_harness(reply, look);
        open_details(&mut h);
        assert!(has_value(&h, "Gaming early advice"));
    }
}

/// ADV-H: an open telemetry row states the data it rests on, and "Show in Measurements" opens History on the
/// telemetry window behind it; an open setup check has no such link. In both themes.
#[test]
fn a_telemetry_item_states_its_data_period_and_opens_its_window_in_history() {
    for look in [DARK, LIGHT] {
        let mut h = advice_harness(look);
        click(&mut h, "BIOS update");
        assert!(h.query_by_label("Show in Measurements").is_none());
        click(&mut h, "Frame rate is capped");
        assert_eq!(
            value_of(&h, "GAME.display data period"),
            "Based on 16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04"
        );
        assert_eq!(
            h.get_all_by_label("Show in Measurements").count(),
            1,
            "one link per open telemetry row and none on a setup check"
        );
        click(&mut h, "Show in Measurements");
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
/// error or a busy service, asks again after 3 s on the UI clock, and then shows the result with its age in the
/// header. In both themes.
#[test]
fn the_page_says_the_advice_is_being_prepared_then_shows_it_with_its_age() {
    use perfy::ui::pages::advice::{PREPARING, PREPARING_NOTE, PREPARING_RETRY_US};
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
        // DEC-215: the line under it says when the service computes the advice, without the former 10 minutes.
        assert!(h.query_by_label(PREPARING_NOTE).is_some(), "the note");
        assert!(PREPARING_NOTE.contains("when a Perfy window asks for it"));
        assert!(!PREPARING_NOTE.contains("10 minutes") && !PREPARING_NOTE.contains("  "));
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
        assert!(age.starts_with("computed 3\u{a0}min"), "{age}");
    }
}

/// LD-05: while the service relabels the stored seconds (its labels line says so among the inputs), a line under the
/// header says how far it is and that the advice may change, above the list; once the relabel ends, the notice is
/// gone. In both themes.
#[test]
fn a_running_relabel_is_said_at_the_top_of_advice_in_both_themes() {
    use perfy::ui::pages::advice::RELABEL_NOTICE;
    // The line as the collector writes it (BC-1091; item 577, BC-3526).
    let running = perfy_wire::advice::relabel_share_line(70.0, 30, 6, true);
    let finished = perfy_wire::advice::relabel_share_line(100.0, 30, 6, false);
    for look in [DARK, LIGHT] {
        let with_line = |line: &str| {
            let mut advice = docs::advice();
            advice.inputs.push(Line(line.to_owned()));
            reply_harness(advice, look)
        };
        let h = with_line(&running);
        assert_eq!(
            value_of(&h, RELABEL_NOTICE),
            "Perfy is updating older data to the current rules: 70\u{a0}% done; advice may change when it ends"
        );
        assert!(
            h.get_by_label(RELABEL_NOTICE).rect().bottom() < top(&h, "D1 state"),
            "above the list"
        );
        assert!(!has_value(&with_line(&finished), RELABEL_NOTICE));
        assert!(!has_value(&advice_harness(look), RELABEL_NOTICE));
    }
}

/// LE-15, LE-16: the inputs list counts every input, the capped ones included ("Inputs read (17)" over 16 lines, the
/// last "... and 2 more"), and writes the service's UTC times in the page's local time to the second; the inventory
/// line names the snapshot Components shows and when the advice read the facts a user fixes again. In both themes.
#[test]
fn the_inputs_count_every_input_and_read_their_times_locally_in_both_themes() {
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
        open_details(&mut h);
        assert_eq!(
            value_of(&h, "Inventory"),
            format!(
                "Inventory of {}; power plan, V-Cache service, page file and PATH read again at {}",
                p.date_time(snapshot),
                p.date_time(perfy_model::time::Timestamp::from_secs(docs::AT))
            )
        );
        click_below(&mut h, "Inputs read (17)");
        assert_eq!(
            value_of(&h, "Input 1"),
            format!("inventory snapshot of {} (412 items)", p.date_time(stamp))
        );
    }
}

/// Item 527 (BC-3431): the advice asked while the service is away waits in the session's queue and goes on the next
/// connection: once answered it is shown, without the note of an answer cleared after a reconnection, and asked once.
/// Before, the request was recorded on no connection and its answer taken for one of an earlier connection: cleared
/// with that note, and asked a second time. In both themes.
#[test]
fn advice_asked_while_the_service_is_away_is_shown_once_connected_in_both_themes() {
    use std::sync::atomic::Ordering::SeqCst;
    for look in [DARK, LIGHT] {
        let away = away::Away::gone_from_the_start(trace_source().with_advice(docs::advice()));
        let (gone, asked) = (
            std::sync::Arc::clone(&away.gone),
            std::sync::Arc::clone(&away.advice),
        );
        let mut h = source_harness(away, look);
        open(&mut h, "Advice");
        assert_eq!(asked.load(SeqCst), 0, "kept by the session");
        gone.store(false, SeqCst);
        h.get_by_label("Reconnect now").click();
        h.run_steps(6);
        assert_eq!(asked.load(SeqCst), 1, "{look:?}: asked once");
        assert!(
            !has_value(&h, "Advice note"),
            "{}",
            value_of(&h, "Advice note")
        );
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
    }
}
