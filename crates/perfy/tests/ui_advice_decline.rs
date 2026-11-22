//! Behaviour tests of declined advice items (251 ADVICE-DECLINE, DEC-208, docs/design/ui.md §3.7) through AccessKit,
//! in dark and light themes: "Decline" in an open row moves the item to "Declined" ("declined on <date>") and out of
//! the list, its count and the side-bar badge; "Undo" brings it back; the decline is kept in the window's settings
//! (`ui.toml`) and read again by the next window; a finding that changes (another device, a higher severity) comes
//! back; a damaged or missing store is ignored.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::prefs::{Prefs, PrefsStore, ViewState};
use perfy::ui::source::session::InlineFeed;
use perfy_wire::advice::{AdviceReply, ItemSeverity, Line};

type H = egui_kittest::Harness<'static, perfy::ui::app::App>;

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
    let centre = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .rect()
        .center();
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
        assert_eq!(
            value_of(&h, "GAME.vram declined"),
            format!("VRAM spill: declined on {}", today())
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
        let mut h = window(reply, &path, look);
        assert_eq!(value_of(&h, "Advice count"), "1 to act on");
        decline_vram(&mut h);
        assert_eq!(value_of(&h, "Advice count"), "0 to act on");
        assert_eq!(
            value_of(&h, "Advice list"),
            "Nothing else to act on now; 1 declined item is under Declined"
        );
    }
}
