//! Behaviour tests of declined advice items (251 ADVICE-DECLINE, DEC-208, docs/design/ui.md §3.7) through AccessKit,
//! in dark and light themes: "Decline" in an open row moves the item to "Declined" ("declined on <date>; comes back
//! ...") and out of the list, its count and the side-bar badge; "Undo" brings it back; the decline is kept in the
//! window's settings (`ui.toml`) and read again by the next window; a finding that changes (another device, a higher
//! severity, an early signal that becomes advice, D-18; another graphics card named by a device line, item 396) comes
//! back, and a decline stored before item 393 or before the device lines keeps working; a damaged or missing store is
//! ignored.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::prefs::{Prefs, PrefsStore, ViewState};
use perfy::ui::source::session::InlineFeed;
use perfy_wire::advice::{AdviceReply, ItemSeverity, Line};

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

/// The UTC date of the harness clock (the trace's end), as a decline stores it.
fn today() -> String {
    perfy_analyze::advice::date::Date::of(last_tick(&trace())).to_string()
}

/// A store at `path` holding the theme of `look`, so that the window keeps the theme of the run.
fn store(path: &std::path::Path, look: Look) -> PrefsStore {
    let store = PrefsStore::at(path);
    let prefs = Prefs {
        theme: look.theme,
        number_style: look.numbers,
    };
    if !path.exists() {
        store
            .save(&prefs, &ViewState::default())
            .expect("the store is written");
    }
    store
}

/// A window over `reply` with the store at `path`, on Advice.
fn window(reply: AdviceReply, path: &std::path::Path, look: Look) -> H {
    let source = trace_source()
        .with_advice(reply)
        .with_comparison(docs::comparison());
    window_on(source, path, look)
}

/// A window over `source` with the store at `path`, on Advice.
fn window_on(
    source: perfy::ui::source::trace::TraceSource,
    path: &std::path::Path,
    look: Look,
) -> H {
    let feed = Box::new(InlineFeed::new(source));
    let mut h = harness(app(feed, look, Some(store(path, look)), None));
    h.run();
    open(&mut h, "Advice");
    h.run();
    h
}

fn click(h: &mut H, label: &str) {
    click_role(h, egui::accesskit::Role::Button, label);
}

/// Opens the collapsing header named `label` (egui 0.37 gives it the role `DisclosureTriangle`, a button before).
fn open_section(h: &mut H, label: &str) {
    click_role(h, egui::accesskit::Role::DisclosureTriangle, label);
}

fn click_role(h: &mut H, role: egui::accesskit::Role, label: &str) {
    if by_author_id(h, label).is_some() {
        by_author_id(h, label).expect("shown").scroll_to_me();
        h.run();
        by_author_id(h, label).expect("shown").click();
        h.run();
        return;
    }
    h.get_by_role_and_label(role, label).scroll_to_me();
    h.run();
    h.get_by_role_and_label(role, label).click();
    h.run();
}

/// The side-bar entry's accessible name ("Advice, 5 items to act on").
fn entry(h: &H) -> String {
    h.query_all_by_role(egui::accesskit::Role::Button)
        .filter_map(|n| n.accesskit_node().label())
        .find(|l| l.starts_with("Advice") && !l.starts_with("Advice as"))
        .expect("the Advice entry")
}

/// The colour of the painted state marker named `name` (a filled diamond for an advised item).
fn marker_colour(h: &H, name: &str) -> egui::Color32 {
    let centre = by_author_id(h, name).expect("a marker").rect().center();
    h.output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Path(p)
                if p.visual_bounding_rect().expand(1.0).contains(centre)
                    && p.visual_bounding_rect().width() <= 14.0 =>
            {
                Some(p.fill)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no marker under {name}"))
}

/// Declines GAME.vram ("VRAM spill") from its open row.
fn decline_vram(h: &mut H) {
    click(h, "VRAM spill");
    click(h, "GAME.vram decline");
}

/// DEC-208: "Decline" moves the item out of the list, the count and the badge into "Declined", which names the
/// date; "Undo" there brings it back. In both themes.
#[test]
fn a_declined_item_leaves_the_list_and_the_badge_until_undone_in_both_themes() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("advice-decline");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = window(docs::advice(), &path, look);
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
        decline_vram(&mut h);
        assert_eq!(value_of(&h, "Advice count"), "4 to act on");
        assert_eq!(entry(&h), "Advice, 4 items to act on");
        assert!(!has_value(&h, "GAME.vram finding"), "out of the list");
        assert!(
            h.query_by_label("Gaming (1)").is_some(),
            "the chip counts it out"
        );
        open_section(&mut h, "Declined (1)");
        // D-18: the line says what brings the item back; advice whose evidence names no device comes back when undone.
        assert_eq!(
            value_of(&h, "GAME.vram declined"),
            format!(
                "VRAM spill: declined on {}; comes back only when you undo it",
                today()
            )
        );
        // BC-480: a declined item is not to act on: its marker is weak, not in the warning colour.
        assert_eq!(
            marker_colour(&h, "GAME.vram state"),
            visuals(&h).weak_text_color()
        );
        click(&mut h, "GAME.vram undo");
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
        assert_eq!(entry(&h), "Advice, 5 items to act on");
        assert!(h.query_by_label_contains("Declined (").is_none());
        assert!(has_value(&h, "GAME.vram finding"));
    }
}

/// DEC-208: a decline is written to the window's settings at once and holds in the next window; the file holds
/// it as one line under `[advice]`. In both themes.
#[test]
fn a_decline_persists_in_the_settings_in_both_themes() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("advice-decline-store");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = window(docs::advice(), &path, look);
        decline_vram(&mut h);
        drop(h);
        let text = std::fs::read_to_string(&path).expect("the settings file");
        assert!(text.contains("[advice]"), "{text}");
        assert!(text.contains(&format!("\"{} ", today())), "{text}");
        assert!(text.contains(" GAME.vram\""), "{text}");
        let h = window(docs::advice(), &path, look);
        assert_eq!(value_of(&h, "Advice count"), "4 to act on");
        assert_eq!(entry(&h), "Advice, 4 items to act on");
        assert!(h.query_by_label("Declined (1)").is_some());
    }
}

/// The fixture with BUILD.cpu ("All-core CPU-bound builds", an early signal in it) in `state`.
fn with_build_cpu(state: perfy_wire::advice::ItemState) -> AdviceReply {
    let mut reply = docs::advice();
    for item in reply.workloads.iter_mut().flat_map(|w| w.items.iter_mut()) {
        if item.id.as_str() == "BUILD.cpu" {
            item.state = state;
        }
    }
    reply
}

/// D-18: a workload item declined as an early signal stays declined while it is one (its line says what brings it
/// back) and comes back to the list once it is advice; declined as advice, it stays declined when it falls back to an
/// early signal. In both themes.
#[test]
fn an_early_signal_declined_comes_back_once_it_is_advice_in_both_themes() {
    use perfy_wire::advice::ItemState;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("advice-decline-early");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = window(with_build_cpu(ItemState::EarlySignal), &path, look);
        open_section(&mut h, "Early signals (1)");
        click(&mut h, "All-core CPU-bound builds");
        click(&mut h, "BUILD.cpu decline");
        assert!(h.query_by_label_contains("Early signals (").is_none());
        open_section(&mut h, "Declined (1)");
        assert_eq!(
            value_of(&h, "BUILD.cpu declined"),
            format!(
                "All-core CPU-bound builds: declined on {}; comes back by itself if it becomes advice",
                today()
            )
        );
        drop(h);
        let h = window(with_build_cpu(ItemState::EarlySignal), &path, look);
        assert!(
            h.query_by_label("Declined (1)").is_some(),
            "still an early signal"
        );
        drop(h);
        let mut h = window(with_build_cpu(ItemState::Advised), &path, look);
        assert_eq!(value_of(&h, "Advice count"), "6 to act on");
        assert!(has_value(&h, "BUILD.cpu finding"), "advice now");
        assert!(h.query_by_label_contains("Declined (").is_none());
        // Declined as advice: it stays declined as an early signal again.
        click(&mut h, "All-core CPU-bound builds");
        click(&mut h, "BUILD.cpu decline");
        drop(h);
        let h = window(with_build_cpu(ItemState::EarlySignal), &path, look);
        assert!(
            h.query_by_label("Declined (1)").is_some(),
            "declined as advice"
        );
        assert!(h.query_by_label_contains("Early signals (").is_none());
    }
}

/// D-18: a decline stored before the phase was part of the level (level 0 for a workload item) keeps working: it
/// reads as declined at the advice phase, so the item stays declined both as an early signal and as advice. In both
/// themes.
#[test]
fn a_decline_stored_before_the_phase_keeps_working_in_both_themes() {
    use perfy_wire::advice::ItemState;
    let early = with_build_cpu(ItemState::EarlySignal);
    let item = early
        .workloads
        .iter()
        .flat_map(|w| w.items.iter())
        .find(|i| i.id.as_str() == "BUILD.cpu")
        .expect("BUILD.cpu");
    let fingerprint = perfy::ui::pages::advice::decline::fingerprint(item);
    for look in [DARK, LIGHT] {
        for state in [ItemState::EarlySignal, ItemState::Advised] {
            let dir = TempDir::new("advice-decline-former");
            let path = dir.0.join("Perfy").join("ui.toml");
            std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
            std::fs::write(
                &path,
                format!("[advice]\ndeclined = [\"2026-11-15 {fingerprint:016x} 0 BUILD.cpu\"]\n"),
            )
            .expect("a settings file of the former form");
            let h = window(with_build_cpu(state), &path, look);
            assert_eq!(value_of(&h, "Advice count"), "5 to act on", "{state:?}");
            assert!(h.query_by_label("Declined (1)").is_some(), "{state:?}");
        }
    }
}

/// DEC-208: a finding that becomes another one comes back to the list: another device, or a higher severity; a
/// lower severity and changing readings do not. In both themes.
#[test]
fn a_changed_finding_comes_back_in_both_themes() {
    let with_device = |model: &str| {
        let mut reply = docs::advice();
        let vram = reply.workloads[0]
            .items
            .iter_mut()
            .find(|i| i.id.as_str() == "GAME.vram")
            .expect("GAME.vram");
        vram.evidence.push(perfy_wire::advice::EvidenceLine {
            source: Line("inventory gpu.0.name".to_owned()),
            value: Line(model.to_owned()),
        });
        reply
    };
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("advice-decline-change");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = window(with_device("GPU A"), &path, look);
        decline_vram(&mut h);
        drop(h);
        // Changing readings: still declined.
        let mut readings = with_device("GPU A");
        readings.workloads[0].items[0].evidence[0].value =
            Line("graphics memory full 9.0 % of gaming time".to_owned());
        let h = window(readings, &path, look);
        assert_eq!(value_of(&h, "Advice count"), "4 to act on");
        drop(h);
        // Another GPU: back.
        let h = window(with_device("GPU B"), &path, look);
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
        assert!(has_value(&h, "GAME.vram finding"));
        drop(h);
        // A higher severity: back.
        let mut higher = with_device("GPU A");
        higher.workloads[0].items[0].severity = Some(ItemSeverity::Critical);
        let h = window(higher, &path, look);
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
    }
}

/// The fixture with GAME.vram naming its graphics card in a device line, as the service sends it from item 396.
fn with_card(card: &str) -> AdviceReply {
    let mut reply = docs::advice();
    let vram = reply.workloads[0]
        .items
        .iter_mut()
        .find(|i| i.id.as_str() == "GAME.vram")
        .expect("GAME.vram");
    vram.evidence.insert(
        0,
        perfy_wire::advice::EvidenceLine {
            source: Line(perfy::ui::pages::advice::decline::DEVICE_SOURCE.to_owned()),
            value: Line(card.to_owned()),
        },
    );
    reply
}

/// D-18 (item 396): a workload item declined while it names its graphics card says under Declined that another device
/// brings it back, stays declined in the next window while it names the same card, and comes back once it names
/// another card. In both themes.
#[test]
fn a_workload_item_declined_for_one_card_comes_back_on_another_in_both_themes() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("advice-decline-card");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = window(with_card("GPU 1002:7550"), &path, look);
        decline_vram(&mut h);
        open_section(&mut h, "Declined (1)");
        assert_eq!(
            value_of(&h, "GAME.vram declined"),
            format!(
                "VRAM spill: declined on {}; comes back by itself if it concerns another device",
                today()
            )
        );
        drop(h);
        let h = window(with_card("GPU 1002:7550"), &path, look);
        assert_eq!(value_of(&h, "Advice count"), "4 to act on", "the same card");
        drop(h);
        let h = window(with_card("GPU 10DE:2684"), &path, look);
        assert_eq!(value_of(&h, "Advice count"), "5 to act on", "another card");
        assert!(has_value(&h, "GAME.vram finding"));
        assert!(h.query_by_label_contains("Declined (").is_none());
    }
}

/// D-18 (item 396): a decline stored before the device lines (the fingerprint of the item without them) cannot tell
/// the card: it holds whichever card the item names now, and its line says that only Undo brings the item back. In
/// both themes.
#[test]
fn a_decline_stored_before_the_device_lines_holds_whatever_the_card_in_both_themes() {
    let before = docs::advice();
    let item = before.workloads[0]
        .items
        .iter()
        .find(|i| i.id.as_str() == "GAME.vram")
        .expect("GAME.vram");
    let fingerprint = perfy::ui::pages::advice::decline::fingerprint(item);
    for look in [DARK, LIGHT] {
        for card in ["GPU 1002:7550", "GPU 10DE:2684"] {
            let dir = TempDir::new("advice-decline-before-card");
            let path = dir.0.join("Perfy").join("ui.toml");
            std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
            std::fs::write(
                &path,
                format!("[advice]\ndeclined = [\"2026-11-15 {fingerprint:016x} 0 GAME.vram\"]\n"),
            )
            .expect("a settings file written before the device lines");
            let mut h = window(with_card(card), &path, look);
            assert_eq!(value_of(&h, "Advice count"), "4 to act on", "{card}");
            open_section(&mut h, "Declined (1)");
            assert_eq!(
                value_of(&h, "GAME.vram declined"),
                "VRAM spill: declined on 2026-11-15; comes back only when you undo it",
                "{card}"
            );
        }
    }
}

/// A damaged store (lines that do not parse, a value of another type, a file that is no TOML) and a missing one are
/// ignored: every item shows. In both themes.
#[test]
fn a_damaged_or_missing_store_is_ignored_in_both_themes() {
    for look in [DARK, LIGHT] {
        for text in [
            "[advice]\ndeclined = [\"junk\", \"2026-11-15 zz 1 GAME.vram\", \"\"]\n",
            "[advice]\ndeclined = 3\n",
            "[advice\ndeclined = [",
        ] {
            let dir = TempDir::new("advice-decline-damaged");
            let path = dir.0.join("Perfy").join("ui.toml");
            std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
            std::fs::write(&path, text).expect("the damaged file");
            let h = window(docs::advice(), &path, look);
            assert_eq!(value_of(&h, "Advice count"), "5 to act on", "{text}");
            assert!(h.query_by_label_contains("Declined (").is_none());
        }
        let dir = TempDir::new("advice-decline-missing");
        let path = dir.0.join("absent").join("ui.toml");
        let source = trace_source().with_advice(docs::advice());
        let mut h = harness(app(
            Box::new(InlineFeed::new(source)),
            look,
            Some(PrefsStore::at(&path)),
            None,
        ));
        h.run();
        open(&mut h, "Advice");
        h.run();
        assert_eq!(value_of(&h, "Advice count"), "5 to act on");
    }
}

/// T5-02: when every item to act on is declined, the empty list does not say that nothing was found: it says where
/// the declined items are. In both themes.
#[test]
fn an_empty_list_says_where_the_declined_items_are_in_both_themes() {
    use perfy_wire::advice::ItemState;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("advice-decline-empty");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut reply = docs::advice();
        let items = reply
            .day0
            .iter_mut()
            .chain(reply.workloads.iter_mut().flat_map(|w| w.items.iter_mut()))
            .chain(reply.cross.iter_mut());
        for item in items {
            if item.id.as_str() != "GAME.vram"
                && matches!(item.state, ItemState::Alert | ItemState::Advised)
            {
                item.state = ItemState::Ok;
            }
        }
        // D-20: a store that holds 2 days, which the empty list adds under its declined-items line.
        let at = perfy_model::time::Timestamp::from_secs(docs::AT);
        let start = perfy_model::time::Timestamp::from_secs(docs::AT - 2 * 86_400 - 600);
        let span = perfy_wire::settings::HistorySpan {
            now: at,
            raw: Some(start),
            minute: Some(start),
            history: Some(start),
        };
        let source = trace_source()
            .with_advice(reply)
            .with_comparison(docs::comparison())
            .with_history_span(span);
        let mut h = window_on(source, &path, look);
        assert_eq!(value_of(&h, "Advice count"), "1 to act on");
        decline_vram(&mut h);
        h.run();
        h.run();
        assert_eq!(value_of(&h, "Advice count"), "0 to act on");
        assert_eq!(
            value_of(&h, "Advice list"),
            "Nothing else to act on now; 1 declined item is under Declined"
        );
        assert_eq!(
            value_of(&h, "Advice history"),
            "Perfy has recorded for 2 days so far; workload advice needs more days of use."
        );
    }
}
