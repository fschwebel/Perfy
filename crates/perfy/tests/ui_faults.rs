//! Failure containment of the window (AGENTS.md section 15, docs/dev/testing.md section 18, BC-760): a page that
//! panics is replaced by a notice while the other pages, the side bar and the top line keep working; and every page
//! draws with no connection, no data, any subset of the series, metrics, sources, units, state and tag codes it has
//! never heard of, and absurd values (NaN, infinities, negatives, huge numbers). The hostile data comes from the
//! seeded generator of `common::hostile`; a page that panics is caught by the guard, so these tests read the guard's
//! record (`App::page_fault`) instead of waiting for a crash.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, Page};
use perfy::ui::guard::NOTICE;
use perfy::ui::pages;
use perfy::ui::source::pipe::{Endpoint, PipeSource};
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use std::sync::atomic::{AtomicBool, Ordering};

/// The pages the window builds, in side-bar order: taken from `Page::ALL`, so that a page added later is drawn too
/// (BC-3428).
const PAGES: [Page; Page::ALL.len()] = Page::ALL;

/// Draws every page but Advice, which panics.
fn advice_panics(ui: &mut egui::Ui, app: &mut App, page: Page) {
    if page == Page::Advice {
        panic!("the Advice page broke at this value: {}", f64::NAN);
    }
    pages::show_page(ui, app, page);
}

fn harness_with_drawer(drawer: perfy::ui::app::PageDrawer) -> Harness<'static, App> {
    let mut app = app(Box::new(InlineFeed::new(trace_source())), DARK, None, None);
    app.set_page_drawer(drawer);
    let mut h = harness(app);
    h.run();
    h
}

/// Runs frames, a sixtieth of a second each, for `seconds`.
fn pass(h: &mut Harness<'static, App>, seconds: f32) {
    for _ in 0..(seconds * 60.0).ceil() as usize {
        h.step();
    }
}

fn failures_of(h: &Harness<'static, App>, page: Page) -> Option<u32> {
    h.state().page_fault(page).map(|f| f.failures)
}

#[test]
fn a_page_that_panics_shows_a_notice_while_the_other_pages_keep_working() {
    let mut h = harness_with_drawer(advice_panics);
    open(&mut h, "Advice");
    assert!(has_value(&h, NOTICE), "a notice replaces the page");
    let notice = value_of(&h, NOTICE);
    assert!(
        notice.contains("Advice could not be drawn")
            && notice.contains("The other pages keep working")
            // Item 498: the panic's message is labelled as data for a bug report.
            && notice.contains("Technical detail: the Advice page broke"),
        "{notice}"
    );
    assert_eq!(failures_of(&h, Page::Advice), Some(1));
    // The side bar and the top line are intact, and every other page draws its content: each page of the side bar but
    // Advice, from `Page::ALL` (BC-3428: the list written here by hand had no Sessions & events, Components or Know
    // your PC).
    for page in Page::ALL.into_iter().filter(|p| *p != Page::Advice) {
        open(&mut h, page.title());
        assert_eq!(h.state().page, page);
        assert!(!has_value(&h, NOTICE), "{}", page.title());
        assert!(h.state().faults_on(page).is_empty(), "{}", page.title());
    }
    open(&mut h, "Now");
    let expected = expected_now(h.state(), &trace());
    let (name, shown) = expected.first().expect("a Now value");
    assert_eq!(&value_of(&h, name), shown);
}

#[test]
fn a_failed_page_is_drawn_again_after_its_back_off_and_the_back_off_doubles() {
    let mut h = harness_with_drawer(advice_panics);
    open(&mut h, "Advice");
    assert_eq!(failures_of(&h, Page::Advice), Some(1));
    pass(&mut h, 0.5);
    assert_eq!(
        failures_of(&h, Page::Advice),
        Some(1),
        "not drawn again within the first second"
    );
    pass(&mut h, 1.0);
    assert_eq!(failures_of(&h, Page::Advice), Some(2));
    pass(&mut h, 0.8);
    assert_eq!(
        failures_of(&h, Page::Advice),
        Some(2),
        "the second back-off is 2 s, not 1"
    );
    pass(&mut h, 1.0);
    assert_eq!(failures_of(&h, Page::Advice), Some(3));
}

#[test]
fn try_again_now_draws_the_page_at_once() {
    let mut h = harness_with_drawer(advice_panics);
    open(&mut h, "Advice");
    h.get_by_label("Try again now").click();
    h.run();
    assert_eq!(failures_of(&h, Page::Advice), Some(2));
    assert!(has_value(&h, NOTICE));
}

static HEALED: AtomicBool = AtomicBool::new(false);

fn advice_panics_until_healed(ui: &mut egui::Ui, app: &mut App, page: Page) {
    if page == Page::Advice && !HEALED.load(Ordering::SeqCst) {
        panic!("not yet");
    }
    pages::show_page(ui, app, page);
}

#[test]
fn a_page_that_draws_again_replaces_its_notice() {
    let mut h = harness_with_drawer(advice_panics_until_healed);
    open(&mut h, "Advice");
    assert!(has_value(&h, NOTICE));
    HEALED.store(true, Ordering::SeqCst);
    h.get_by_label("Try again now").click();
    h.run();
    assert!(!has_value(&h, NOTICE));
    assert!(h.state().page_fault(Page::Advice).is_none());
}

/// Presses the buttons of the current page once each, in tree order, at most `budget` of them, each scrolled to
/// first as a user does: the collapsed headers open (hostile values inside them are drawn), the toggles and
/// choices change. The side bar's page entries are left alone, and nothing here reaches outside the window (the
/// local facts are fixed, the feed is in memory, no preferences are stored). AccessKit does not say which buttons
/// are headers, so all are pressed.
fn press_buttons(h: &mut Harness<'static, App>, budget: usize) {
    let titles: Vec<&str> = Page::ALL.iter().map(|p| p.title()).collect();
    let mut done = std::collections::BTreeSet::new();
    for _ in 0..budget {
        let next = h
            .query_all_by_role(egui::accesskit::Role::Button)
            .filter_map(|n| n.accesskit_node().label())
            .find(|l| !titles.contains(&l.as_str()) && !done.contains(l));
        let Some(label) = next else { return };
        done.insert(label.clone());
        let Some(node) = h
            .query_all_by_role_and_label(egui::accesskit::Role::Button, &label)
            .next()
        else {
            continue;
        };
        node.scroll_to_me();
        h.run();
        if let Some(node) = h
            .query_all_by_role_and_label(egui::accesskit::Role::Button, &label)
            .next()
        {
            node.click();
        }
        h.run();
    }
}

/// Every page of `h`, in a window `width` points wide, after `buttons` presses of its buttons; the pages whose draw
/// panicked, with the message.
fn failed_pages(h: &mut Harness<'static, App>, width: f32, buttons: usize) -> Vec<String> {
    let mut failed = Vec::new();
    for page in PAGES {
        h.set_size(egui::vec2(width, 900.0));
        h.state_mut().page = page;
        // A page asks for its data in its first frame and draws the answer in a later one.
        h.run();
        pass(h, 0.2);
        h.run();
        press_buttons(h, buttons);
        // Item 298: the faults of its parts too (Measurements' lanes item has a boundary of its own).
        for (part, fault) in h.state().faults_on(page) {
            failed.push(format!("{} ({part:?}): {}", page.title(), fault.message));
        }
    }
    failed
}

fn hostile_case(rng: &mut perfy_testkit::Rng, case: u64, buttons: usize) -> Result<(), String> {
    // LAP-06: on a laptop the battery and power-mode series join the others, as hostile as they are.
    let base = if rng.chance(0.4) {
        perfy::ui::fixture::laptop_overlay(fixture_trace()).expect("the laptop overlay")
    } else {
        fixture_trace()
    };
    let at = last_tick(&base);
    let mut trace = hostile::trace(rng, base);
    if rng.chance(0.1) {
        trace.frames.clear();
        trace.processes.clear();
    }
    let mut source = TraceSource::new(trace).with_status(hostile::status(rng));
    // LAP-06: an inventory with battery facts whose values and count are not what a collector writes.
    if rng.chance(0.6) {
        source = source.with_inventory(hostile::inventory(rng, at));
    }
    if rng.chance(0.7) {
        source = source
            .with_timeline(hostile::timeline(rng))
            .with_sessions(hostile::sessions(rng))
            .with_health(hostile::health(rng));
    }
    if rng.chance(0.5) {
        source = source
            .with_advice(hostile::advice(rng, docs::advice()))
            .with_comparison(hostile::comparison(rng, docs::comparison()));
    }
    // #87, #88: the history and recording settings, with the banner of a stop on every page.
    if rng.chance(0.6) {
        source = source.with_settings(hostile::settings(rng));
    }
    let look = if rng.chance(0.5) { DARK } else { LIGHT };
    let width = [640.0, 1280.0, 2560.0][rng.below(3) as usize];
    let mut h = source_harness(source, look);
    // DEC-144: the estimated power reads the hostile CPU and graphics card series on Now, History and Sessions.
    if rng.chance(0.7) {
        use perfy::ui::prefs::{PowerSetting, PsuChoice};
        use perfy_model::power::Certification;
        h.state_mut().set_power_setting(PowerSetting {
            psu: PsuChoice::Certified {
                certification: Certification::ALL
                    [rng.below(Certification::ALL.len() as u64) as usize],
                rated_w: 1000,
            },
            price_per_kwh: Some(hostile::value(rng)).filter(|v| v.is_finite() && *v >= 0.0),
            price_unit: hostile::text(rng),
        });
    }
    // DEC-214: Measurements' estimated wall power chart reads the same series, with an assumed supply or a set one.
    if rng.chance(0.6) {
        h.state_mut().open_power_chart();
    }
    let failed = failed_pages(&mut h, width, buttons);
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("case {case} at {width} points: {failed:?}"))
    }
}

#[test]
fn every_page_draws_hostile_data() {
    perfy_testkit::check("window-hostile-data", 8, |rng, case| {
        hostile_case(rng, case, 6)
    });
}

#[test]
fn slow_every_page_draws_hostile_data_campaign() {
    perfy_testkit::check("window-hostile-data-campaign", 100, |rng, case| {
        hostile_case(rng, case, 40)
    });
}

/// Item 526 (BC-3428): the settings generator draws every choice without a pending change, and with one each choice
/// that has a longer choice to keep (Keep summaries too); the longest has none. It panicked with "below(0)" on a
/// pending change of the longest choice, Keep everything, and never drew one for Keep summaries, so the campaign
/// above stopped at its first case that drew such a change (case 27 of 100 on the generator of 2026-12-09) and did not
/// complete from item 206 (2026-11-10) to item 526.
#[test]
fn hostile_settings_draw_every_choice_with_and_without_a_pending_change() {
    use perfy_model::retention::Choice;
    let mut drawn = std::collections::BTreeSet::new();
    perfy_testkit::check("hostile-settings-choices", 200, |rng, _| {
        let reply = hostile::settings(rng);
        drawn.insert((reply.choice.code(), reply.pending.is_some()));
        Ok(())
    });
    // BC-3412: one replayed case draws one reply.
    if perfy_testkit::prop::whole_campaigns() {
        let expected: std::collections::BTreeSet<(u8, bool)> = Choice::all()
            .iter()
            .flat_map(|c| {
                let has_longer = Choice::all().iter().any(|l| l.code() > c.code());
                [(c.code(), false), (c.code(), has_longer)]
            })
            .collect();
        assert_eq!(drawn, expected);
    }
}

/// Item 526 (BC-3428): each settings reply of the hostile generator reaches the window as drawn. The trace source
/// encodes and decodes every answer, so a reply the wire refuses (a pending change that does not shorten) would reach
/// the pages as an error instead of the hostile settings the campaign means to draw.
#[test]
fn every_hostile_settings_reply_reaches_the_window_as_drawn() {
    use perfy::ui::source::trace_settings::ServedSettings;
    let ack = perfy_wire::ui::HelloAck {
        proto_version: perfy_wire::ui::PROTO_VERSION,
        build_id: perfy_ipc::client::build_id(),
    };
    perfy_testkit::check("hostile-settings-on-the-wire", 200, |rng, _| {
        let drawn = hostile::settings(rng);
        let served = ServedSettings::served(drawn.clone()).answer(
            &ack,
            perfy_wire::ui::Request::Settings,
            perfy_model::time::Timestamp::from_micros(0),
        );
        match served {
            Ok(reply) if reply == drawn => Ok(()),
            other => Err(format!("{drawn:?} reached the window as {other:?}")),
        }
    });
}

#[test]
fn every_page_draws_with_no_data_at_all() {
    let mut trace = fixture_trace();
    trace.header.series.clear();
    trace.frames.clear();
    trace.processes.clear();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace.clone()), look);
        assert_eq!(failed_pages(&mut h, 1280.0, 12), Vec::<String>::new());
    }
}

#[test]
fn every_page_draws_with_no_connection() {
    let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
    for look in [DARK, LIGHT] {
        let mut h = source_harness(PipeSource::new(endpoint.clone()), look);
        assert_eq!(value_of(&h, "Connection"), "Service not running");
        assert_eq!(failed_pages(&mut h, 1280.0, 12), Vec::<String>::new());
    }
}
