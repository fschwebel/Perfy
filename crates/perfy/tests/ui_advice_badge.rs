//! Behaviour tests of the side-bar count next to Advice (ADVICE-BADGE, docs/design/ui.md §3 and §12) through
//! AccessKit, in dark and light themes: the count of the items to act on (Alert, Advised or Early signal) shown on every page,
//! nothing at 0 or before a result, the warning colour and the accessible name when an item is an Alert, the count
//! following a new result, the reset at a reconnection, an absurd or empty result, and the label's fit at the
//! narrowest supported window (1024 x 768).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{DataSource, SourceError};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_wire::advice::{AdviceReply, ItemState};
use std::sync::{Arc, Mutex};

/// The fixture's items to act on: 5 Advised and 1 early signal, no Alert (the page's "To act on" count).
const ACTING: usize = 6;

/// The advice a [`Swappable`] source answers with.
type Shared = Arc<Mutex<Result<AdviceReply, SourceError>>>;

/// The trace source with a changing `Advice` answer, as the service after its next background evaluation.
struct Swappable {
    inner: TraceSource,
    advice: Shared,
    asked: Arc<std::sync::atomic::AtomicU32>,
}

impl DataSource for Swappable {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
        self.inner.connect()
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
        self.inner.status()
    }
    fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
        self.inner.diagnostics()
    }
    fn catalog(&mut self, epoch: u64) -> Result<perfy_wire::ui::CatalogReply, SourceError> {
        self.inner.catalog(epoch)
    }
    fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
        self.inner.inventory()
    }
    fn query_series(
        &mut self,
        q: &perfy_wire::ui::SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
        self.inner.query_series(q)
    }
    fn subscribe(&mut self, s: perfy_wire::ui::SeriesSelection) -> Result<u64, SourceError> {
        self.inner.subscribe(s)
    }
    fn next_push(
        &mut self,
        t: std::time::Duration,
    ) -> Result<Option<(u64, perfy_wire::ui::Push)>, SourceError> {
        self.inner.next_push(t)
    }
    fn top_processes(&mut self) -> Result<Option<perfy::ui::source::TopProcesses>, SourceError> {
        self.inner.top_processes()
    }
    fn advice(&mut self, _at: Option<Timestamp>) -> Result<AdviceReply, SourceError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.advice
            .lock()
            .map_err(|_| SourceError::new(perfy::ui::source::ErrorKind::Server, "poisoned"))?
            .clone()
    }
    fn compare(
        &mut self,
        r: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.inner.compare(r)
    }
}

struct Setup {
    h: egui_kittest::Harness<'static, App>,
    advice: Shared,
    asked: Arc<std::sync::atomic::AtomicU32>,
    clock: Arc<ManualClock>,
}

fn set(advice: &Shared, reply: Result<AdviceReply, SourceError>) {
    *advice.lock().expect("lock") = reply;
}

/// An app on Now over a source answering `reply`, at `size` points.
fn setup(reply: Result<AdviceReply, SourceError>, look: Look, size: [f32; 2]) -> Setup {
    let advice: Shared = Arc::new(Mutex::new(reply));
    let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let source = Swappable {
        inner: trace_source().with_comparison(docs::comparison()),
        advice: Arc::clone(&advice),
        asked: Arc::clone(&asked),
    };
    let clock = Arc::new(ManualClock::new(last_tick(&trace())));
    let app = App::new(perfy::ui::app::AppConfig {
        feed: Box::new(perfy::ui::source::session::InlineFeed::new(source)),
        clock: Arc::clone(&clock) as Arc<dyn perfy_model::time::Clock>,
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
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::Vec2::from(size))
        .with_pixels_per_point(1.0)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    h.run();
    h.run();
    Setup {
        h,
        advice,
        asked,
        clock,
    }
}

fn normal(reply: AdviceReply, look: Look) -> Setup {
    setup(Ok(reply), look, SIZE)
}

/// The fixture advice with its first day-0 item an Alert.
fn with_alert() -> AdviceReply {
    let mut reply = docs::advice();
    reply.day0[0].state = ItemState::Alert;
    reply
}

/// The fixture advice with no item to act on.
fn nothing_to_act_on() -> AdviceReply {
    let mut reply = docs::advice();
    for item in reply
        .day0
        .iter_mut()
        .chain(reply.workloads.iter_mut().flat_map(|w| w.items.iter_mut()))
        .chain(reply.cross.iter_mut())
    {
        if matches!(
            item.state,
            ItemState::Alert | ItemState::Advised | ItemState::EarlySignal
        ) {
            item.state = ItemState::Watching;
        }
    }
    reply
}

/// The accessible names of the side-bar entries that start with "Advice".
fn advice_entries(h: &egui_kittest::Harness<'static, App>) -> Vec<String> {
    use egui_kittest::kittest::NodeT;
    h.query_all_by_role(egui::accesskit::Role::Button)
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| l.starts_with("Advice"))
        .collect()
}

/// The one Advice entry's name; the page's "Refresh advice" button is not an entry.
fn entry(h: &egui_kittest::Harness<'static, App>) -> String {
    let all: Vec<String> = advice_entries(h)
        .into_iter()
        .filter(|l| !l.starts_with("Advice as"))
        .filter(|l| l != "Refresh advice")
        .collect();
    assert_eq!(all.len(), 1, "{all:?}");
    all.into_iter().next().expect("one entry")
}

/// The colour a text run of the window is drawn in: the text whose content is `text`.
fn run_colour(h: &egui_kittest::Harness<'static, App>, text: &str) -> egui::Color32 {
    find_run(h, text).unwrap_or_else(|| panic!("no text run {text:?}"))
}

fn find_run(h: &egui_kittest::Harness<'static, App>, text: &str) -> Option<egui::Color32> {
    h.output().shapes.iter().find_map(|c| match &c.shape {
        egui::Shape::Text(t) if t.galley.text().trim() == text => {
            Some(t.override_text_color.unwrap_or_else(|| {
                let colour = t
                    .galley
                    .job
                    .sections
                    .first()
                    .map_or(egui::Color32::PLACEHOLDER, |s| s.format.color);
                if colour == egui::Color32::PLACEHOLDER {
                    t.fallback_color
                } else {
                    colour
                }
            }))
        }
        _ => None,
    })
}

#[test]
fn the_count_of_items_to_act_on_is_next_to_advice_on_every_page() {
    for look in [DARK, LIGHT] {
        let mut s = normal(docs::advice(), look);
        assert_eq!(entry(&s.h), "Advice, 6 items to act on");
        assert_eq!(s.h.state().page, perfy::ui::app::Page::Now);
        assert_eq!(run_colour(&s.h, &format!("({ACTING})")), {
            // Without an alert the count is drawn like the label.
            run_colour(&s.h, "Advice")
        });
        for page in ["Measurements", "Settings"] {
            open(&mut s.h, page);
            assert_eq!(entry(&s.h), "Advice, 6 items to act on", "on {page}");
        }
        open(&mut s.h, "Advice");
        assert_eq!(entry(&s.h), "Advice, 6 items to act on");
        assert_eq!(value_of(&s.h, "Day-0 summary"), "4 checks, 2 to act on");
    }
}

#[test]
fn one_item_is_named_in_the_singular() {
    let mut reply = nothing_to_act_on();
    reply.day0[0].state = ItemState::Advised;
    let s = normal(reply, DARK);
    assert_eq!(entry(&s.h), "Advice, 1 item to act on");
}

#[test]
fn an_alert_colours_the_count_and_is_named() {
    for look in [DARK, LIGHT] {
        let s = normal(with_alert(), look);
        assert_eq!(entry(&s.h), "Advice, 6 items to act on, 1 alert");
        let warn = perfy::ui::widgets::warn_colour_in(&visuals(&s.h));
        assert_eq!(run_colour(&s.h, "(6)"), warn);
        assert_ne!(
            run_colour(&s.h, "Advice"),
            warn,
            "only the count is coloured"
        );
    }
}

#[test]
fn several_alerts_are_named_in_the_plural() {
    let mut reply = with_alert();
    reply.day0[1].state = ItemState::Alert;
    let s = normal(reply, DARK);
    assert_eq!(entry(&s.h), "Advice, 6 items to act on, 2 alerts");
}

#[test]
fn nothing_is_shown_at_zero() {
    for look in [DARK, LIGHT] {
        let s = normal(nothing_to_act_on(), look);
        assert_eq!(entry(&s.h), "Advice");
        assert!(find_run(&s.h, "(0)").is_none());
    }
}

#[test]
fn nothing_is_shown_before_a_result_and_for_an_error_or_an_empty_result() {
    let preparing = SourceError::from(perfy_ipc::client::ClientError::Server(
        perfy_wire::ui::ErrorReply {
            req_id: Some(1),
            code: perfy_wire::ui::ErrorCode::Unavailable,
            detail: perfy_wire::ui::ADVICE_PREPARING.to_owned(),
        },
    ));
    let failed = SourceError::new(perfy::ui::source::ErrorKind::Server, "no advice");
    for reply in [Err(preparing), Err(failed)] {
        let s = setup(reply, DARK, SIZE);
        assert_eq!(entry(&s.h), "Advice");
    }
    let empty = AdviceReply {
        day0: Vec::new(),
        workloads: Vec::new(),
        cross: Vec::new(),
        events: Vec::new(),
        ..docs::advice()
    };
    let mut s = normal(empty, DARK);
    assert_eq!(entry(&s.h), "Advice");
    open(&mut s.h, "Advice");
    assert_eq!(entry(&s.h), "Advice");
}

#[test]
fn the_count_follows_each_new_result() {
    use perfy::ui::pages::advice::BACKGROUND_PERIOD_US;
    use std::sync::atomic::Ordering;
    let mut s = normal(docs::advice(), DARK);
    assert_eq!(entry(&s.h), "Advice, 6 items to act on");
    let first = s.asked.load(Ordering::SeqCst);
    // The service computes a new result: the window asks again after the background period, not before.
    set(&s.advice, Ok(with_alert()));
    s.clock.advance_micros(BACKGROUND_PERIOD_US / 2);
    s.h.run();
    assert_eq!(s.asked.load(Ordering::SeqCst), first, "asked too early");
    assert_eq!(entry(&s.h), "Advice, 6 items to act on");
    s.clock.advance_micros(BACKGROUND_PERIOD_US / 2);
    s.h.run();
    s.h.run();
    assert_eq!(s.asked.load(Ordering::SeqCst), first + 1);
    assert_eq!(entry(&s.h), "Advice, 6 items to act on, 1 alert");
    // Everything done: the count goes away.
    set(&s.advice, Ok(nothing_to_act_on()));
    s.clock.advance_micros(BACKGROUND_PERIOD_US);
    s.h.run();
    s.h.run();
    assert_eq!(entry(&s.h), "Advice");
}

#[test]
fn a_count_from_an_earlier_connection_is_not_shown() {
    let mut s = normal(docs::advice(), DARK);
    assert_eq!(entry(&s.h), "Advice, 6 items to act on");
    // A new connection (a reconnect): the answer of the earlier one is not shown, even before the next one arrives.
    let at = s.h.state().model.connected_at.expect("connected");
    s.h.state_mut().model.connected_at = at.checked_add_micros(1_000_000);
    assert_eq!(perfy::ui::pages::advice::badge(s.h.state()), None);
    s.h.step();
    assert_eq!(entry(&s.h), "Advice", "the stale count is gone at once");
    // The window asks again over the new connection and shows the count of that answer.
    s.h.run();
    s.h.run();
    assert_eq!(entry(&s.h), "Advice, 6 items to act on");
}

/// LC-15: the count of the new connection's answer shows while the window still waits for current data (the replay
/// of the live ring); the count of an earlier connection never does.
#[test]
fn the_count_of_the_current_connection_stays_while_the_replay_is_awaited() {
    let mut s = normal(docs::advice(), DARK);
    assert_eq!(entry(&s.h), "Advice, 6 items to act on");
    // A new connection, whose live ring is still the previous minutes' (the newest frame is an hour behind it).
    let latest = s.h.state().model.latest_tick.expect("a frame");
    s.h.state_mut().model.connected_at = latest.checked_add_micros(3_600_000_000);
    assert!(s.h.state().model.waiting_for_data());
    assert_eq!(perfy::ui::pages::advice::badge(s.h.state()), None);
    // The new connection's answer arrives: its count shows although the window still waits for data.
    s.h.run();
    s.h.run();
    assert!(s.h.state().model.waiting_for_data(), "still waiting");
    assert_eq!(entry(&s.h), "Advice, 6 items to act on");
}

#[test]
fn an_absurd_result_renders_in_both_themes() {
    perfy_testkit::check("advice badge hostile", 10, |rng, _case| {
        let reply = hostile::advice(rng, docs::advice());
        for look in [DARK, LIGHT] {
            let mut s = normal(reply.clone(), look);
            let name = entry(&s.h);
            assert!(name.starts_with("Advice"), "{name:?}");
            open(&mut s.h, "Settings");
            assert!(entry(&s.h).starts_with("Advice"));
        }
        Ok(())
    });
}

/// The widest count: more than 99 items to act on reads "(99+)".
fn many(alerts: bool) -> AdviceReply {
    let mut reply = nothing_to_act_on();
    let template = docs::advice().day0[0].clone();
    reply.cross = (0..150)
        .map(|_| {
            let mut item = template.clone();
            item.state = if alerts {
                ItemState::Alert
            } else {
                ItemState::Advised
            };
            item
        })
        .collect();
    reply
}

/// At the narrowest supported window (1024 x 768) the widest label, "Advice (99+)" with an alert, fits the side bar
/// like the widest page name: no wider than "Sessions & events", inside the bar, and no other entry moves.
#[test]
fn the_label_fits_the_side_bar_at_1024_by_768() {
    use egui_kittest::kittest::NodeT;
    for look in [DARK, LIGHT] {
        let plain = setup(Ok(nothing_to_act_on()), look, [1024.0, 768.0]);
        let rect_of = |h: &egui_kittest::Harness<'static, App>, label: &str| {
            h.get_by_role_and_label(egui::accesskit::Role::Button, label)
                .accesskit_node()
                .raw_bounds()
                .expect("bounds")
        };
        let widest = rect_of(&plain.h, "Sessions & events");
        let settings = rect_of(&plain.h, "Settings");
        let bare = rect_of(&plain.h, "Advice");
        for reply in [docs::advice(), with_alert(), many(false), many(true)] {
            let s = setup(Ok(reply), look, [1024.0, 768.0]);
            let name = entry(&s.h);
            let counted = rect_of(&s.h, &name);
            assert!(
                counted.x1 <= widest.x1 + 1.0,
                "{name}: {counted:?} / {widest:?}"
            );
            assert!(counted.x1 < 1024.0 / 2.0, "{name} reaches into the page");
            assert!(counted.x0 >= 0.0);
            // The entries below keep their place; the entry keeps its row.
            assert_eq!(rect_of(&s.h, "Settings"), settings, "{name}");
            assert_eq!((counted.y0, counted.y1), (bare.y0, bare.y1), "{name}");
        }
        let s = setup(Ok(many(true)), look, [1024.0, 768.0]);
        assert_eq!(entry(&s.h), "Advice, 150 items to act on, 150 alerts");
        assert!(find_run(&s.h, "(99+)").is_some());
    }
}

/// Early signals are items to act on, as on the page; Watching, Ok, Not applicable and Insufficient evidence do not.
#[test]
fn only_the_states_to_act_on_and_early_signals_are_counted() {
    for (state, counted) in [
        (ItemState::Alert, true),
        (ItemState::Advised, true),
        (ItemState::EarlySignal, true),
        (ItemState::Watching, false),
        (ItemState::Ok, false),
        (ItemState::NotApplicable, false),
        (ItemState::InsufficientEvidence, false),
    ] {
        let mut reply = nothing_to_act_on();
        reply.day0[0].state = state;
        let s = normal(reply, DARK);
        let expected = if counted {
            if state == ItemState::Alert {
                "Advice, 1 item to act on, 1 alert"
            } else {
                "Advice, 1 item to act on"
            }
        } else {
            "Advice"
        };
        assert_eq!(entry(&s.h), expected, "{state:?}");
    }
}

/// The page's "To act on (n)" and the side-bar count are the same number: on the fixtures and on seeded random
/// states and sizes.
fn assert_page_and_badge_agree(reply: AdviceReply, look: Look, what: &str) {
    let mut s = normal(reply.clone(), look);
    let expected = reply
        .day0
        .iter()
        .chain(reply.workloads.iter().flat_map(|w| w.items.iter()))
        .chain(reply.cross.iter())
        .filter(|i| {
            matches!(
                i.state,
                ItemState::Alert | ItemState::Advised | ItemState::EarlySignal
            )
        })
        .count();
    let badge = perfy::ui::pages::advice::badge(s.h.state()).map_or(0, |b| b.acting);
    assert_eq!(badge, expected, "{what}: badge");
    open(&mut s.h, "Advice");
    let filter = format!("To act on ({expected})");
    assert!(
        s.h.query_by_label(&filter).is_some(),
        "{what}: the page's filter reads {filter:?}"
    );
    let name = entry(&s.h);
    if expected == 0 {
        assert_eq!(name, "Advice", "{what}");
    } else {
        assert!(
            name.contains(&format!(", {expected} item")),
            "{what}: {name}"
        );
    }
}

#[test]
fn the_page_filter_and_the_badge_count_the_same_items_on_the_fixtures() {
    for look in [DARK, LIGHT] {
        assert_page_and_badge_agree(docs::advice(), look, "fixture");
        assert_page_and_badge_agree(with_alert(), look, "with an alert");
        assert_page_and_badge_agree(nothing_to_act_on(), look, "nothing to act on");
        assert_page_and_badge_agree(many(false), look, "many advised");
        assert_page_and_badge_agree(many(true), look, "many alerts");
    }
}

#[test]
fn the_page_filter_and_the_badge_count_the_same_items_on_random_results() {
    const STATES: [ItemState; 7] = [
        ItemState::Alert,
        ItemState::Advised,
        ItemState::Watching,
        ItemState::Ok,
        ItemState::NotApplicable,
        ItemState::InsufficientEvidence,
        ItemState::EarlySignal,
    ];
    perfy_testkit::check("advice filter and badge agree", 30, |rng, case| {
        let mut reply = docs::advice();
        for item in reply
            .day0
            .iter_mut()
            .chain(reply.workloads.iter_mut().flat_map(|w| w.items.iter_mut()))
            .chain(reply.cross.iter_mut())
        {
            item.state = STATES[rng.below(STATES.len() as u64) as usize];
        }
        let template = docs::advice().day0[0].clone();
        reply.cross.extend((0..rng.below(8)).map(|_| {
            let mut item = template.clone();
            item.state = STATES[rng.below(STATES.len() as u64) as usize];
            item
        }));
        let look = if case % 2 == 0 { DARK } else { LIGHT };
        assert_page_and_badge_agree(reply, look, &format!("random case {case}"));
        Ok(())
    });
}
