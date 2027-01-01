//! Width sweep (BC-305): every page, over the gallery's synthetic desktop (two GPUs, three disks, two adapters, the
//! board and cooler, the vendor-source fixture and the process top-N), at window widths from 640 (the window's
//! minimum) to 2 560 points,
//! read through AccessKit bounds only (no pixels). At each width, no two sibling nodes of the tree (cards in a row,
//! the columns of a card, the cells of a table) overlap by more than one point, and no node reaches past the window.
//! The rules are in `common::layout`. The default tier samples the widths around each layout breakpoint;
//! `slow_` sweeps every 10 points at 100 % and 150 % pixels per point, and over the UI fixture (the committed E2E
//! trace with the vendor-source fixture).
//!
//! Item 510: a test opens one window per data set, scale and look and opens its pages in it in turn, each as the side
//! bar does and at the first width and height of its sweep, where a window of its own opened before (a window per page,
//! or per page and width, took most of the tests' time).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

#[allow(dead_code)]
#[path = "../examples/gallery/machine.rs"]
mod machine;

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, AppConfig, Page};
use perfy::ui::prefs::Prefs;
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy_model::time::{ManualClock, Timestamp};
use std::sync::Arc;

/// Pages of the sweep: every page of the side bar, taken from `Page::ALL` so that a page added later is swept too
/// (BC-3428: the list written here by hand had no Sessions page).
const PAGES: [Page; Page::ALL.len()] = Page::ALL;

/// Window height of the sweep, in points.
const HEIGHT: f32 = 900.0;

/// Passes run once the window opened (the live data replayed) and once a page is opened (it asks for its data in its
/// first pass and draws the answers in later ones).
const SETTLE: usize = 20;

/// The look of the sweeps that name none: the dark theme and the default number style.
fn default_look() -> common::Look {
    common::Look {
        theme: egui::ThemePreference::Dark,
        numbers: Prefs::default().number_style,
    }
}

/// A window over `data` in `look` (agent available as in the default local facts) at `width` x [`HEIGHT`] points
/// and `ppp` pixels per point, on Now once the live data is replayed, as a user opens it. Over the machine, the
/// source replays the 15 minutes the window keeps of each series (`TraceSource::with_live_span`), which leave it the
/// rings, latest values and periods of the whole hour's replay
/// ([`the_windows_over_the_hour_hold_the_live_data_of_its_whole_replay`]). Both data sets answer the Sessions and
/// Timeline requests (`common::sessions`), so that Sessions & events and Bottlenecks are swept with their content,
/// not only with the line that says a recorded trace has none (item 526).
fn window(data: Data, width: f32, ppp: f32, look: common::Look) -> Harness<'static, App> {
    let (source, end, zone) = match data {
        Data::Machine => (
            TraceSource::new(machine::live_hour())
                .with_live_span()
                .with_inventory(machine::inventory())
                .with_advice(common::docs::advice())
                .with_comparison(common::docs::comparison()),
            Timestamp::from_secs(machine::END_S),
            perfy::ui::tz::TimeZone::utc(),
        ),
        Data::Fixture => (
            common::fixture_source(),
            common::last_tick(&common::trace()),
            common::zone(),
        ),
    };
    let source = source
        .with_sessions(common::sessions::reply())
        .with_timeline(common::sessions::timeline());
    let app = App::new(AppConfig {
        feed: Box::new(InlineFeed::new(source)),
        clock: Arc::new(ManualClock::new(end)),
        zone,
        prefs_store: None,
        prefs: Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(width, HEIGHT))
        .with_pixels_per_point(ppp)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    h.run_steps(SETTLE);
    h
}

/// Opens `page` in `h` at `width` x `height` points, as the side bar does, and lets it draw its data. On Sessions &
/// events it also opens the game session, as a user does, so that a session's detail is swept with the lists. The
/// pages that draw the sessions and timeline replies must show them: item 526 found Sessions & events and
/// Bottlenecks swept with no data, their content laid out at no width.
fn open_at(h: &mut Harness<'static, App>, page: Page, width: f32, height: f32) {
    h.set_size(egui::vec2(width, height));
    h.state_mut().page = page;
    h.run_steps(SETTLE);
    match page {
        Page::Sessions => {
            let game = |h: &Harness<'static, App>| {
                h.query_all_by_role(egui::accesskit::Role::DisclosureTriangle)
                    .filter_map(|n| n.accesskit_node().label())
                    .find(|l| l.starts_with("Gaming") && l.contains(" \u{b7} "))
                    .unwrap_or_else(|| panic!("no game session on {}", page.title()))
            };
            let heading = game(h);
            h.get_by_label(&heading).scroll_to_me();
            h.run_steps(3);
            h.get_by_label(&heading).click();
            h.run_steps(SETTLE);
            assert!(
                common::has_value(h, "Session 2 states"),
                "the game session is open"
            );
        }
        Page::Timeline => assert!(
            common::has_value(h, "Visible period"),
            "Bottlenecks draws its runs"
        ),
        _ => {}
    }
}

/// The window's model after every frame a subscription to `source` pushes.
fn fed(mut source: TraceSource) -> perfy::ui::model::Model {
    use perfy::ui::source::{DataSource, Event};
    use perfy_wire::ui::{Push, SeriesSelection};
    source.connect().expect("connects");
    source.subscribe(SeriesSelection::All).expect("subscribes");
    let mut model = perfy::ui::model::Model::default();
    while let Some((_, Push::Frame(f))) =
        source.next_push(std::time::Duration::ZERO).expect("a push")
    {
        model.apply(Event::Frame(f));
    }
    model
}

/// Item 510: the windows over the gallery's hour, here and in `ui_learn`, take the live span's replay; it leaves the
/// window the latest tick and, of every series, the ring, latest value and period of the whole hour's replay, which
/// the gallery's scenes (the README images) take. A series added to the hour with fewer than 10 samples in its last
/// 15 minutes fails it: the window would hold fewer of its intervals, whose median is its period.
#[test]
fn the_windows_over_the_hour_hold_the_live_data_of_its_whole_replay() {
    let span = fed(TraceSource::new(machine::live_hour()).with_live_span());
    let whole = fed(TraceSource::new(machine::live_hour()));
    let brief = |l: Option<&perfy::ui::model::Live>| {
        l.map_or("none".to_owned(), |l| {
            format!(
                "{} ring samples from {:?}, last {:?}, period {:?}",
                l.ring.len(),
                l.ring.front().map(|(t, _)| *t),
                l.last.map(|(t, _, _)| t.micros()),
                l.period_us
            )
        })
    };
    let mut differ: Vec<String> = whole
        .live
        .keys()
        .chain(span.live.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|id| format!("{:?}", span.live.get(id)) != format!("{:?}", whole.live.get(id)))
        .map(|id| {
            format!(
                "{id:?}: {} (whole replay: {})",
                brief(span.live.get(id)),
                brief(whole.live.get(id))
            )
        })
        .collect();
    if span.latest_tick != whole.latest_tick {
        differ.push(format!(
            "latest tick {:?} (whole replay: {:?})",
            span.latest_tick, whole.latest_tick
        ));
    }
    assert_eq!(differ, Vec::<String>::new());
}

/// The data of a sweep.
#[derive(Debug, Clone, Copy)]
enum Data {
    /// The gallery's synthetic desktop (two GPUs, three disks, two adapters, the board and cooler).
    Machine,
    /// The committed E2E trace with the vendor-source fixture overlaid (`common::fixture_source`).
    Fixture,
}

/// Sweeps `widths` on every page at `ppp` over `data`; returns "(page, width): fault" lines.
fn sweep(data: Data, widths: &[f32], ppp: f32) -> Vec<String> {
    let mut found = Vec::new();
    let mut h = window(data, widths[0], ppp, default_look());
    for page in PAGES {
        open_at(&mut h, page, widths[0], HEIGHT);
        for &w in widths {
            h.set_size(egui::vec2(w, HEIGHT));
            // Grids and columns size from the previous pass: settle before reading.
            h.run_steps(3);
            for f in common::layout::faults(&h) {
                found.push(format!("({}, {w}, {ppp}): {f}", page.title()));
            }
        }
    }
    found
}

fn assert_none(found: &[String]) {
    assert!(
        found.is_empty(),
        "{} faults:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// Window widths around the layout breakpoints (the page is the window less the side bar, about 200 points): Now's
/// two columns (page 700) and three (page 1 500), the tiles' one row (page 900), History's table beside its chart
/// (page 1 500); and where cards overlapped before BC-305 (920-1 270 and 1 720-2 040 points).
const SAMPLES: [f32; 14] = [
    900.0, 910.0, 920.0, 1000.0, 1100.0, 1110.0, 1270.0, 1280.0, 1550.0, 1710.0, 1720.0, 1800.0,
    2040.0, 2560.0,
];

fn every_ten() -> Vec<f32> {
    (0..=166).map(|i| 900.0 + 10.0 * i as f32).collect()
}

/// BC-305: around every breakpoint, no card, column or value overlaps its neighbour or runs past the window. Before
/// the fix the Now CPU card ran into the GPU card from 920 to 1 270 points and the GPU card into the Memory card
/// from 1 720 to 2 040 points.
#[test]
fn nothing_overlaps_around_the_layout_breakpoints() {
    assert_none(&sweep(Data::Machine, &SAMPLES, 1.0));
}

#[test]
fn nothing_overlaps_around_the_layout_breakpoints_at_150_percent() {
    assert_none(&sweep(Data::Machine, &[900.0, 1100.0, 1720.0], 1.5));
}

#[test]
fn slow_nothing_overlaps_at_any_width() {
    assert_none(&sweep(Data::Machine, &every_ten(), 1.0));
}

#[test]
fn slow_nothing_overlaps_at_any_width_at_150_percent() {
    assert_none(&sweep(Data::Machine, &every_ten(), 1.5));
}

#[test]
fn slow_nothing_overlaps_at_any_width_with_the_ui_fixture() {
    assert_none(&sweep(Data::Fixture, &every_ten(), 1.0));
}

/// Window widths below the general sweep at which Now fits (LUI-03, BC-305): from 700 points, where the page is
/// about 490 points wide (the audit's window was about 860 points at 150 %).
const NARROW: [f32; 6] = [700.0, 760.0, 800.0, 860.0, 880.0, 890.0];

/// Sweeps `widths` on Now only.
fn sweep_now(data: Data, widths: &[f32], ppp: f32) -> Vec<String> {
    let mut found = Vec::new();
    let mut h = window(data, widths[0], ppp, default_look());
    open_at(&mut h, Page::Now, widths[0], HEIGHT);
    for &w in widths {
        h.set_size(egui::vec2(w, HEIGHT));
        h.run_steps(3);
        for f in common::layout::faults(&h) {
            found.push(format!("(Now, {data:?}, {w}, {ppp}): {f}"));
        }
    }
    found
}

/// LUI-03 (BC-305): below 900 points, Now's cards stay inside the window: the GPU and storage tables drop their
/// 15-minute columns and headroom bars, and the CPU card takes its compact form, when they do not fit. Before the
/// fix the GPU block ran 10 to 170 points past the window from 700 to 890 points and widened every later card.
#[test]
fn now_fits_narrow_windows() {
    let mut found = sweep_now(Data::Machine, &NARROW, 1.0);
    found.extend(sweep_now(Data::Fixture, &NARROW, 1.0));
    found.extend(sweep_now(Data::Machine, &[760.0, 860.0], 1.5));
    assert_none(&found);
}

/// The nodes of the page that reach under the page's vertical scroll bar (BC-327), as "name: right edge"
/// lines; `None` when the page does not scroll.
fn under_the_scroll_bar(h: &Harness<'static, App>) -> Option<Vec<String>> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let bar = h
        .query_all_by_role(Role::ScrollBar)
        .map(|n| n.rect())
        .filter(|r| r.height() > r.width())
        .max_by(|a, b| a.right().total_cmp(&b.right()))?;
    let found = h
        .root()
        .query_all(egui_kittest::kittest::by())
        .filter(|n| n.accesskit_node().role() != Role::ScrollBar)
        .filter(|n| n.accesskit_node().bounding_box().is_some())
        .filter_map(|n| {
            let r = n.rect();
            let beside = r.is_positive()
                && r.left() < bar.left()
                && r.top() < bar.bottom()
                && r.bottom() > bar.top();
            (beside && r.right() > bar.left() + 0.5).then(|| {
                let name = n.accesskit_node().label().unwrap_or_default();
                format!(
                    "{:?} {name}: {} > {}",
                    n.accesskit_node().role(),
                    r.right(),
                    bar.left()
                )
            })
        })
        .collect();
    Some(found)
}

/// Bug class BC-327 (LUI-38 for every page): the content of every page ends where the page's floating scroll bar
/// starts, also on the pages that did not keep clear of it themselves (only Timeline and History did; Now's tiles
/// ran 10 points under it), in a window in which each page scrolls.
#[test]
fn every_page_ends_left_of_the_page_scroll_bar() {
    let mut found = Vec::new();
    let mut scrolled = Vec::new();
    let mut h = window(Data::Machine, 1000.0, 1.0, default_look());
    for page in PAGES {
        open_at(&mut h, page, 1000.0, HEIGHT);
        h.set_size(egui::vec2(1000.0, 500.0));
        h.run_steps(3);
        if let Some(faults) = under_the_scroll_bar(&h) {
            scrolled.push(page.title());
            found.extend(faults.into_iter().map(|f| format!("{}: {f}", page.title())));
        }
    }
    assert!(scrolled.len() >= 5, "pages that scroll: {scrolled:?}");
    assert_none(&found);
}

/// Window widths at the window's minimum (640 points, a page of about 410 points) and below the narrow sweep.
const NARROWEST: [f32; 2] = [640.0, 680.0];

/// Sweeps `widths` on `pages` in `look` over both data sets at 100 %.
fn sweep_narrowest(pages: &[Page], widths: &[f32], look: common::Look) -> Vec<String> {
    let mut found = Vec::new();
    for data in [Data::Machine, Data::Fixture] {
        let mut h = window(data, widths[0], 1.0, look);
        for &page in pages {
            open_at(&mut h, page, widths[0], HEIGHT);
            for &w in widths {
                h.set_size(egui::vec2(w, HEIGHT));
                h.run_steps(3);
                let under = under_the_scroll_bar(&h).unwrap_or_default();
                for f in common::layout::faults(&h).into_iter().chain(under) {
                    found.push(format!(
                        "({}, {data:?}, {w}, {:?}): {f}",
                        page.title(),
                        look.theme
                    ));
                }
            }
        }
    }
    found
}

/// BC-305 at the window's minimum width: every page fits from 640 points, over both data sets, and
/// ends left of the page's scroll bar. Before the fix 533 faults: History's legend tables under their charts ran up
/// to 120 points past the window and widened every chart, Advice's intro row did not wrap, Compare's change list
/// kept 420 points, and Now's GPU block (an empty 40-point state column) and CPU package block (headroom bars) ran
/// 10 to 30 points past it.
#[test]
fn every_page_fits_the_narrowest_window_in_the_dark_theme() {
    assert_none(&sweep_narrowest(&PAGES, &NARROWEST, common::DARK));
}

/// The same in the light theme (and the decimal point).
#[test]
fn every_page_fits_the_narrowest_window_in_the_light_theme() {
    assert_none(&sweep_narrowest(&PAGES, &NARROWEST, common::LIGHT));
}

/// Bug class BC-2851 (LV-05): the page drawn whole (a window tall enough that nothing is below the fold, where a
/// label has only its box) fits the narrowest window on every page, over both data sets, in both themes; the live
/// tables of Components kept their Min and Max columns past the page and Perfy's own cost card was wider than it.
/// #147: one test per theme and data set (the four together took 57 s alone and passed nextest's 120 s limit under
/// a full gate's load).
fn every_page_drawn_whole(look: common::Look, data: Data) {
    let mut found = Vec::new();
    let mut h = window(data, NARROWEST[0], 1.0, look);
    for page in PAGES {
        open_at(&mut h, page, NARROWEST[0], HEIGHT);
        h.set_size(egui::vec2(NARROWEST[0], 12_000.0));
        h.run_steps(3);
        for f in common::layout::faults(&h) {
            found.push(format!(
                "({}, {data:?}, {:?}): {f}",
                page.title(),
                look.theme
            ));
        }
    }
    assert_none(&found);
}

#[test]
fn every_page_drawn_whole_fits_the_narrowest_window_dark_machine() {
    every_page_drawn_whole(common::DARK, Data::Machine);
}

#[test]
fn every_page_drawn_whole_fits_the_narrowest_window_dark_fixture() {
    every_page_drawn_whole(common::DARK, Data::Fixture);
}

#[test]
fn every_page_drawn_whole_fits_the_narrowest_window_light_machine() {
    every_page_drawn_whole(common::LIGHT, Data::Machine);
}

#[test]
fn every_page_drawn_whole_fits_the_narrowest_window_light_fixture() {
    every_page_drawn_whole(common::LIGHT, Data::Fixture);
}

/// Every 10 points from 640 to 900 points, in both themes.
#[test]
fn slow_every_page_fits_narrow_windows_at_any_width() {
    let widths: Vec<f32> = (0..=26).map(|i| 640.0 + 10.0 * i as f32).collect();
    let mut found = sweep_narrowest(&PAGES, &widths, common::DARK);
    found.extend(sweep_narrowest(&PAGES, &widths, common::LIGHT));
    assert_none(&found);
}

/// DEC-155: About's licence, opened as a user does (scrolled to its button, then clicked), fits the narrowest window
/// in both themes: its paragraphs wrap within the page and end left of the page's scroll bar. It is opened at the
/// narrowest width and stays open as the window widens; at each width the page is scrolled to its button again, as
/// when it was opened.
#[test]
fn the_opened_licence_fits_the_narrowest_window() {
    let mut found = Vec::new();
    for look in [common::DARK, common::LIGHT] {
        let mut h = window(Data::Machine, NARROWEST[0], 1.0, look);
        open_at(&mut h, Page::About, NARROWEST[0], HEIGHT);
        h.get_by_label("Licence").scroll_to_me();
        h.run_steps(3);
        h.get_by_label("Licence").click();
        h.run_steps(3);
        for &w in &NARROWEST {
            h.set_size(egui::vec2(w, HEIGHT));
            h.get_by_label("Hide licence").scroll_to_me();
            h.run_steps(3);
            assert!(
                h.query_by_role_and_label(egui::accesskit::Role::Unknown, "Licence paragraph 1")
                    .is_some(),
                "the licence is open at {w}"
            );
            let under = under_the_scroll_bar(&h).unwrap_or_default();
            for f in common::layout::faults(&h).into_iter().chain(under) {
                found.push(format!("({w}, {:?}): {f}", look.theme));
            }
        }
    }
    assert_none(&found);
}

/// Item 713: the third-party notices, opened as a user does, fit the narrowest window in both themes: their rows are
/// wrapped again at each width and end left of the page's scroll bar.
#[test]
fn the_opened_third_party_notices_fit_the_narrowest_window() {
    let mut found = Vec::new();
    for look in [common::DARK, common::LIGHT] {
        let mut h = window(Data::Machine, NARROWEST[0], 1.0, look);
        open_at(&mut h, Page::About, NARROWEST[0], HEIGHT);
        h.get_by_label("Third-party notices").scroll_to_me();
        h.run_steps(3);
        h.get_by_label("Third-party notices").click();
        h.run_steps(3);
        for &w in &NARROWEST {
            h.set_size(egui::vec2(w, HEIGHT));
            h.get_by_label("Hide third-party notices").scroll_to_me();
            h.run_steps(3);
            assert!(
                h.query_all_by_label_contains("Third-party notices line ")
                    .count()
                    > 3,
                "the notices are open at {w}"
            );
            let under = under_the_scroll_bar(&h).unwrap_or_default();
            for f in common::layout::faults(&h).into_iter().chain(under) {
                found.push(format!("({w}, {:?}): {f}", look.theme));
            }
        }
    }
    assert_none(&found);
}

/// How many of Now's cards share the CPU card's row (BC-305's column count, read from the `Card: <title>` nodes).
fn cards_beside_cpu(h: &Harness<'static, App>) -> usize {
    let cpu = h.get_by_label("Card: CPU").rect();
    h.query_all_by_label_contains("Card: ")
        .filter(|n| (n.rect().top() - cpu.top()).abs() < 1.0)
        .count()
}

/// The body text size of every style of `ctx`, in points.
fn set_body_size(ctx: &egui::Context, size: f32) {
    ctx.all_styles_mut(|s| {
        if let Some(f) = s.text_styles.get_mut(&egui::TextStyle::Body) {
            f.size = size;
        }
    });
}

/// The labels of every node of `h`, sorted: the form the page is drawn in (a table's narrow form has no 15-minute
/// columns, the CPU card's compact form other rows).
fn form(h: &Harness<'static, App>) -> Vec<String> {
    use egui_kittest::kittest::NodeT;
    let mut labels: Vec<String> = h
        .root()
        .query_all(egui_kittest::kittest::by())
        .filter_map(|n| n.accesskit_node().label())
        .collect();
    labels.sort();
    labels
}

/// The longest wait for the page's first form once its parts fit again, in seconds of the window's time: the 600
/// passes (60 a second) the tests ran before. A part measured too wide is measured again
/// `widgets::REMEASURE_AFTER_S` later (BC-2900).
const BACK_WITHIN_S: f64 = 10.0;

/// Steps `h` until `done` holds or `limit_s` seconds of the window's time have passed (60 steps a second); returns
/// whether `done` held.
fn step_until(
    h: &mut Harness<'static, App>,
    limit_s: f64,
    done: impl Fn(&Harness<'static, App>) -> bool,
) -> bool {
    let end = h.ctx.input(|i| i.time) + limit_s;
    loop {
        if done(h) {
            return true;
        }
        if h.ctx.input(|i| i.time) >= end {
            return false;
        }
        h.step();
    }
}

/// NOW-COLUMNS (BC-2912, replacing BC-2900's test): the cards' columns follow the page width alone. Cards made
/// wider for a moment with a larger body text, at the same window width, keep their columns (each card takes its
/// narrow form or is clipped at its column's edge), and the page is whole again once the text has its size back.
/// Before, a card measured too wide gave the page fewer columns, and the record depended on the way the window
/// reached its width. Perfy's own text size is a zoom, which narrows the page in points instead.
#[test]
fn now_keeps_its_columns_while_a_card_is_wider_for_a_moment() {
    let mut h = window(Data::Machine, 2560.0, 1.0, default_look());
    open_at(&mut h, Page::Now, 2560.0, HEIGHT);
    h.run_steps(5);
    let before = cards_beside_cpu(&h);
    assert!(before >= 2, "{before} cards in the CPU row at first");
    let first = form(&h);
    let body = h.ctx.style_of(egui::Theme::Dark).text_styles[&egui::TextStyle::Body].size;
    set_body_size(&h.ctx, body * 2.0);
    h.run_steps(5);
    assert_eq!(cards_beside_cpu(&h), before, "with the larger text");
    set_body_size(&h.ctx, body);
    // Until the parts drawn in their narrow form are measured again and the page has its first form back (at most
    // the 10 s waited before); grids and columns then size from the previous pass.
    let back = step_until(&mut h, BACK_WITHIN_S, |h| form(h) == first);
    h.run_steps(3);
    assert_eq!(
        cards_beside_cpu(&h),
        before,
        "with the text's size back (first form back: {back})"
    );
    assert_eq!(common::layout::faults(&h), Vec::<String>::new());
}

/// How many 15-minute range cells Now shows: the GPU and storage tables drop them in their narrow form
/// (`widgets::WideForm`).
fn range_cells(h: &Harness<'static, App>) -> usize {
    h.query_all_by_label_contains("(15 min)").count()
}

/// BC-2900: a table in its narrow form for a moment (a larger text at the same window width) takes its wide form
/// back once it fits again. Before the fix the narrow form stayed until the window was made wider.
#[test]
fn now_tables_take_their_wide_form_back_when_they_fit_again() {
    let mut h = window(Data::Machine, 900.0, 1.0, default_look());
    open_at(&mut h, Page::Now, 900.0, HEIGHT);
    h.run_steps(5);
    let before = range_cells(&h);
    assert!(before > 0, "no 15-minute cell at first");
    let first = form(&h);
    let body = h.ctx.style_of(egui::Theme::Dark).text_styles[&egui::TextStyle::Body].size;
    set_body_size(&h.ctx, body * 2.0);
    h.run_steps(5);
    let narrow = range_cells(&h);
    assert!(
        narrow < before,
        "{narrow} cells with the larger text, {before} at first"
    );
    set_body_size(&h.ctx, body);
    // Until the tables are measured again and the page has its first form back (at most the 10 s waited before);
    // grids and columns then size from the previous pass.
    let back = step_until(&mut h, BACK_WITHIN_S, |h| form(h) == first);
    h.run_steps(3);
    assert_eq!(
        range_cells(&h),
        before,
        "{narrow} cells with the larger text (first form back: {back})"
    );
    assert_eq!(common::layout::faults(&h), Vec::<String>::new());
}

/// DEC-212: Components with every row open (Details, Live values, What Perfy reads) fits the narrowest window in
/// both themes: no sibling overlap, nothing past the window or under the page's scroll bar. The rows are opened at
/// the narrowest width and stay open as the window widens.
#[test]
fn components_with_every_row_open_fits_the_narrowest_window() {
    let mut found = Vec::new();
    for look in [common::DARK, common::LIGHT] {
        let mut h = window(Data::Machine, NARROWEST[0], 1.0, look);
        open_at(&mut h, Page::Components, NARROWEST[0], HEIGHT);
        h.set_size(egui::vec2(NARROWEST[0], 8000.0));
        h.run_steps(3);
        common::open_component_rows(&mut h);
        for &w in &NARROWEST {
            h.set_size(egui::vec2(w, 8000.0));
            h.run_steps(3);
            assert!(!common::component_rows(&h).is_empty(), "rows at {w}");
            let under = under_the_scroll_bar(&h).unwrap_or_default();
            for f in common::layout::faults(&h).into_iter().chain(under) {
                found.push(format!("({w}, {:?}): {f}", look.theme));
            }
        }
    }
    assert_none(&found);
}
