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
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, Page};
use perfy::ui::guard::NOTICE;
use perfy::ui::pages;
use perfy::ui::source::pipe::{Endpoint, PipeSource};
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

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

/// The line of the panic of [`advice_panics_at_a_profile_path`], which it stores before it panics.
static PANIC_LINE: AtomicU32 = AtomicU32::new(0);

/// Draws every page but Advice, which panics with a message that holds a file in a user profile folder.
fn advice_panics_at_a_profile_path(ui: &mut egui::Ui, app: &mut App, page: Page) {
    if page == Page::Advice {
        PANIC_LINE.store(line!() + 1, Ordering::SeqCst);
        panic!(r"cannot read C:\Users\Someone\AppData\Local\Perfy\advice.toml");
    }
    pages::show_page(ui, app, page);
}

/// The notice of Advice after its drawer panicked, with the window's panic hook installed as `ui::run` installs it.
fn advice_notice_at_a_profile_path() -> String {
    perfy::ui::start::record_panics();
    let mut h = harness_with_drawer(advice_panics_at_a_profile_path);
    open(&mut h, "Advice");
    value_of(&h, NOTICE).replace('/', "\\")
}

/// Item 580 (BC-3597): the notice's technical detail names the place of the panic, the file from its crate's folder
/// and the line, with no folder of the build account before it.
#[test]
fn a_page_that_panics_names_its_place_from_its_crate_folder() {
    let notice = advice_notice_at_a_profile_path();
    let line = PANIC_LINE.load(Ordering::SeqCst);
    assert!(
        notice.ends_with(&format!(
            "advice.toml (at crates\\perfy\\tests\\ui_faults.rs:{line})"
        )),
        "{notice}"
    );
}

/// Item 580: a user profile folder in the panic's message is redacted in the notice, as the start-failure box
/// redacts it.
#[test]
fn a_page_that_panics_shows_a_profile_folder_redacted() {
    let notice = advice_notice_at_a_profile_path();
    assert!(
        notice.contains(
            r"Technical detail: cannot read %USERPROFILE%\AppData\Local\Perfy\advice.toml"
        ) && !notice.contains("Someone"),
        "{notice}"
    );
}

static PRESSED: AtomicBool = AtomicBool::new(false);

/// Draws every page; Settings panics in the frame of the first click made on it, and only then (as a button's handler
/// that meets a hostile value).
fn settings_panics_at_its_first_press(ui: &mut egui::Ui, app: &mut App, page: Page) {
    if page == Page::Settings
        && ui.input(|i| i.pointer.any_click())
        && !PRESSED.swap(true, Ordering::SeqCst)
    {
        panic!("a press on Settings broke");
    }
    pages::show_page(ui, app, page);
}

/// BC-3430: the presses of the campaign report a panic that one press raises, although the page draws again without
/// a panic afterwards, which forgets its fault. Before, the faults were read once after all the presses, and
/// "Try again now", pressed as any other button, drew the page again: the fault was gone and the case passed.
#[test]
fn a_panic_that_one_press_raises_is_reported() {
    let mut h = harness_with_drawer(settings_panics_at_its_first_press);
    let failed = failed_pages(&mut h, 1280.0, 12, &mut Pressed::new());
    assert!(
        failed
            .iter()
            .any(|f| f.starts_with("Settings") && f.contains("a press on Settings broke")),
        "{failed:?}"
    );
}

/// The button of a failure notice that draws the page again at once.
const TRY_AGAIN: &str = "Try again now";

/// The faults the guard holds, on every page and its parts (item 298: Measurements' lanes item has a boundary of its
/// own), as "<page> (<part>): <message>" lines. Every page, since a press can open another page.
fn faults_now(h: &Harness<'static, App>) -> BTreeSet<String> {
    Page::ALL
        .into_iter()
        .flat_map(|page| {
            h.state()
                .faults_on(page)
                .into_iter()
                .map(move |(part, fault)| format!("{} ({part:?}): {}", page.title(), fault.message))
        })
        .collect()
}

/// The presses of a campaign: by the role of the widget pressed, and by its name when it has one.
#[derive(Debug, Default)]
struct Pressed {
    roles: BTreeMap<Role, u64>,
    names: BTreeMap<String, u64>,
}

impl Pressed {
    fn new() -> Self {
        Self::default()
    }

    fn count(&mut self, role: Role, name: Option<&str>) {
        *self.roles.entry(role).or_default() += 1;
        if let Some(name) = name {
            *self.names.entry(name.to_owned()).or_default() += 1;
        }
    }

    /// How many times a widget named `name` was pressed.
    fn named(&self, name: &str) -> u64 {
        self.names.get(name).copied().unwrap_or(0)
    }
}

/// The range bar's button that returns to now (key End), which Measurements and Bottlenecks share. Named like the
/// Now page, so that the campaign once took it for the side bar's entry (BC-3531).
const NOW: &str = "Now";

/// Presses the widgets of the current page that a user presses, once each, at most `budget` of them, each scrolled to
/// first as a user does: the collapsed sections open (hostile values inside them are drawn), the check boxes toggle,
/// the radio buttons and the lists change their choice, the buttons act. A widget is pressed whatever its role among
/// those a user reaches to click, toggle, pick from, drag or type into (`egui::accessibility::is_input`): the campaign
/// pressed the `Button` role alone (BC-3428), which left out the radio buttons and the check boxes, and since egui
/// 0.37 the collapsing headers (`DisclosureTriangle`). The next widget is the first in tree order of the role pressed
/// least often on the page, so that a small budget reaches each kind of widget the page has. The side bar's widgets
/// (the page entries, known by their place in the `perfy-nav` panel and not by their names: a page's own widget can
/// carry a page's name, as the range bar's "Now" does, BC-3531) and a failure notice's "Try again now" are left alone,
/// and nothing here reaches outside the window (the local facts are fixed, the feed is in memory, no preferences are
/// stored). Counts the presses in `pressed`. Returns the faults the guard holds after the scroll or the press that
/// raised them, the first ones met: the next draw of a page without a panic forgets its fault, so a fault that one
/// press raises is read before any other frame (BC-3430: read once after every press, it was gone, and "Try again
/// now" was pressed as any other button).
fn press_widgets(
    h: &mut Harness<'static, App>,
    budget: usize,
    pressed: &mut Pressed,
) -> BTreeSet<String> {
    let mut done = BTreeSet::new();
    let mut here: BTreeMap<Role, u64> = BTreeMap::new();
    for _ in 0..budget {
        // A widget is known by its role and name; a combo box has no name, only its value, and is known by its node.
        // `min_by_key` keeps the first of the widgets whose role is pressed least often on this page, then whose name
        // the campaign has pressed least often so far (a name no case pressed yet comes first, so that the widgets
        // that every page shares, like the range bar's "Now", are reached under a small budget): tree order after that.
        // The window's scale can change under a press (Settings), and the side bar's width with it.
        let edge = side_bar_edge(h);
        let next = h
            .query_all_by(|n| {
                egui::accessibility::is_input(n.role())
                    && n.bounding_box().is_none_or(|b| b.x1 > edge)
            })
            .map(|n| {
                let node = n.accesskit_node();
                (node.role(), node.label(), node.id())
            })
            .filter(|(role, name, id)| match name {
                Some(l) => l != TRY_AGAIN && !done.contains(&(*role, l.clone())),
                None => !done.contains(&(*role, format!("{id:?}"))),
            })
            .min_by_key(|(role, name, _)| {
                (
                    here.get(role).copied().unwrap_or(0),
                    name.as_deref().map_or(0, |l| pressed.named(l)),
                )
            });
        let Some((role, name, id)) = next else { break };
        done.insert((role, name.clone().unwrap_or_else(|| format!("{id:?}"))));
        *here.entry(role).or_default() += 1;
        // Acts on the widget as found in the current frame; false when it is gone.
        let act = |h: &Harness<'static, App>, action: fn(&egui_kittest::Node<'_>)| {
            match &name {
                Some(l) => h
                    .query_all_by_role_and_label(role, l)
                    .next()
                    .map(|n| action(&n)),
                None => h
                    .query_all_by(move |n| n.id() == id)
                    .next()
                    .map(|n| action(&n)),
            }
            .is_some()
        };
        if !act(h, |n| n.scroll_to_me()) {
            continue;
        }
        h.run();
        let scrolled = faults_now(h);
        if !scrolled.is_empty() {
            return scrolled;
        }
        if act(h, |n| n.click()) {
            pressed.count(role, name.as_deref());
        }
        h.run();
        let faults = faults_now(h);
        if !faults.is_empty() {
            return faults;
        }
    }
    BTreeSet::new()
}

/// BC-3531: the campaign presses the range bar's "Now" on both pages that share it, and leaves the side bar's entries
/// alone, in the full side bar and in the rail of a narrow window. Before, every widget named like a page title was
/// skipped, which took "Now" for the Now page's entry.
#[test]
fn the_campaign_presses_the_range_bars_now_and_not_the_side_bars_entries() {
    for (page, width) in [
        (Page::History, 1280.0),
        (Page::Timeline, 1280.0),
        (Page::History, 700.0),
        (Page::Timeline, 700.0),
    ] {
        let mut h = source_harness(TraceSource::new(fixture_trace()), DARK);
        h.set_size(egui::vec2(width, 900.0));
        h.state_mut().page = page;
        h.run();
        pass(&mut h, 0.2);
        let mut pressed = Pressed::new();
        let faults = press_widgets(&mut h, 60, &mut pressed);
        assert!(faults.is_empty(), "{page:?} at {width}: {faults:?}");
        assert!(
            pressed.named(NOW) > 0,
            "{page:?} at {width}: Now never pressed ({pressed:?})"
        );
        // The Now page's entry is named like the range bar's button: it is the one name the sweep leaves out.
        for title in Page::ALL
            .map(|p| p.title())
            .into_iter()
            .filter(|t| *t != NOW)
        {
            assert_eq!(
                pressed.named(title),
                0,
                "{page:?} at {width}: pressed the side bar's {title}"
            );
        }
    }
}

/// BC-3531: `common::open` finds the side bar's entry by its place, so "Now" opens the Now page while Measurements
/// shows its own "Now" button. It panicked with "two or more nodes".
#[test]
fn open_finds_the_side_bars_entry_while_a_page_has_a_widget_of_the_same_name() {
    for width in [1280.0, 700.0] {
        let mut h = source_harness(TraceSource::new(fixture_trace()), DARK);
        h.set_size(egui::vec2(width, 900.0));
        h.run();
        open(&mut h, "Measurements");
        pass(&mut h, 0.2);
        assert_eq!(h.state().page, Page::History, "{width}");
        assert!(
            h.query_all_by_role_and_label(Role::Button, NOW).count() >= 2,
            "{width}: the page shows its own Now button next to the side bar's"
        );
        open(&mut h, "Now");
        assert_eq!(h.state().page, Page::Now, "{width}");
    }
}

/// Every page of `h`, in a window `width` points wide, drawn and then pressed (at most `presses` presses, counted in
/// `pressed`); the faults the guard caught, with their messages: those of a page's draw, else those of its presses.
fn failed_pages(
    h: &mut Harness<'static, App>,
    width: f32,
    presses: usize,
    pressed: &mut Pressed,
) -> Vec<String> {
    let mut failed = BTreeSet::new();
    for page in PAGES {
        h.set_size(egui::vec2(width, 900.0));
        h.state_mut().page = page;
        // A page asks for its data in its first frame and draws the answer in a later one.
        h.run();
        pass(h, 0.2);
        h.run();
        let drawn = faults_now(h);
        failed.extend(if drawn.is_empty() {
            press_widgets(h, presses, pressed)
        } else {
            drawn
        });
    }
    failed.into_iter().collect()
}

fn hostile_case(
    rng: &mut perfy_testkit::Rng,
    case: u64,
    presses: usize,
    pressed: &mut Pressed,
) -> Result<(), String> {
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
        let mut timeline = hostile::timeline(rng);
        // Item 593: spans inside the reply's range too, and more than the window keeps over a range of three days
        // (the reply's own range is a point once its times are clamped), so that the window's own drops reach the
        // count left out.
        let mut spans = hostile::not_read(rng, Some((timeline.from, timeline.to)));
        if rng.chance(0.3) {
            timeline.from = perfy_model::time::Timestamp::from_secs(1_700_000_000);
            timeline.to = perfy_model::time::Timestamp::from_secs(1_700_000_000 + 3 * 86_400);
            spans = hostile::dense_not_read(rng, (timeline.from, timeline.to));
        }
        source = source
            .with_timeline(timeline)
            .with_not_read(spans)
            .with_sessions(hostile::sessions(rng))
            .with_health(hostile::health(rng));
    }
    if rng.chance(0.5) {
        source = source
            .with_advice(hostile::advice(rng, docs::advice()))
            .with_comparison(hostile::comparison(rng, docs::comparison()));
    }
    // Item 593 (BC-1056, BC-3644): a count of not-read spans left out, with spans and without, with a timeline
    // answer and without one. The campaign checks that every page draws; the wording of a count at the top of a `u32`
    // (the window's drops added, saturating) is checked by `ui_history_lanes`
    // `a_count_near_the_top_of_a_u32_adds_the_windows_drops_and_stops_at_the_top` and `ui_timeline`
    // `an_absurd_count_of_not_read_spans_left_out_is_worded_in_both_themes`.
    if rng.chance(0.5) {
        source = source.with_not_read_left_out(hostile::not_read_left_out(rng));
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
    let failed = failed_pages(&mut h, width, presses, pressed);
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("case {case} at {width} points: {failed:?}"))
    }
}

/// The roles of the widgets that open, toggle or change what a page draws, which the campaign must press: a role
/// that its presses leave out takes those widgets out of it, as egui 0.37's `DisclosureTriangle` did for the
/// collapsing headers (BC-3428).
const PRESSED_ROLES: [Role; 4] = [
    Role::Button,
    Role::DisclosureTriangle,
    Role::RadioButton,
    Role::CheckBox,
];

/// Every page draws hostile data, pressed by a user; the campaign presses widgets of each role of [`PRESSED_ROLES`].
#[test]
fn every_page_draws_hostile_data() {
    let mut pressed = Pressed::new();
    perfy_testkit::check("window-hostile-data", 8, |rng, case| {
        hostile_case(rng, case, 6, &mut pressed)
    });
    // BC-3412: one replayed case need not press every kind of widget.
    if perfy_testkit::prop::whole_campaigns() {
        let missing: Vec<Role> = PRESSED_ROLES
            .into_iter()
            .filter(|role| !pressed.roles.contains_key(role))
            .collect();
        assert!(
            missing.is_empty(),
            "never pressed: {missing:?} ({pressed:?})"
        );
        // BC-3531: the range bar's "Now" (Measurements and Bottlenecks) was left alone, taken for a side-bar entry.
        assert!(pressed.named(NOW) > 0, "Now never pressed ({pressed:?})");
    }
}

#[test]
fn slow_every_page_draws_hostile_data_campaign() {
    let mut pressed = Pressed::new();
    perfy_testkit::check("window-hostile-data-campaign", 100, |rng, case| {
        hostile_case(rng, case, 40, &mut pressed)
    });
    // BC-3412, BC-3531: one replayed case need not reach the range bar's "Now".
    if perfy_testkit::prop::whole_campaigns() {
        assert!(pressed.named(NOW) > 0, "Now never pressed ({pressed:?})");
    }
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
        assert_eq!(
            failed_pages(&mut h, 1280.0, 12, &mut Pressed::new()),
            Vec::<String>::new()
        );
    }
}

#[test]
fn every_page_draws_with_no_connection() {
    let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
    for look in [DARK, LIGHT] {
        let mut h = source_harness(PipeSource::new(endpoint.clone()), look);
        assert_eq!(value_of(&h, "Connection"), "Service not running");
        assert_eq!(
            failed_pages(&mut h, 1280.0, 12, &mut Pressed::new()),
            Vec::<String>::new()
        );
    }
}
