//! What a pass of Now builds again (item 509, F9 of the performance hunt of 2026-12-20, P-F06 of the 0.2.4 audit): the
//! tiles and the power estimate are kept from one pass to the next and built again for a new second of data, at each
//! whole second of an age they may write, when a state of the clock changes (a value going stale) and when another
//! input changes; a pass that the pointer drives in between takes the kept ones. While AccessKit is off and nothing
//! has the keyboard focus, a card outside the view is only its place, as high as the card, so that the page keeps
//! its height. Over the gallery's synthetic desktop (a 16-core CPU, two GPUs, three disks, two adapters, with its
//! inventory), as `ui_pass_cost` measures it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(dead_code)]
#[path = "../examples/gallery/machine.rs"]
mod machine;

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{App, AppConfig};
use perfy::ui::format::{FormatProfile, NumberStyle};
use perfy::ui::model::Model;
use perfy::ui::pages::now::{KeptStrip, Strip, power_summary, tiles};
use perfy::ui::power::{Asked, Grid};
use perfy::ui::prefs::{PowerSetting, Prefs, PsuChoice};
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{ErrorKind, Event, SourceError};
use perfy::ui::tz::TimeZone;
use perfy_model::frame::GroupFrame;
use perfy_model::identity::SeriesId;
use perfy_model::time::{ManualClock, Timestamp};
use std::sync::Arc;

const SECOND: i64 = 1_000_000;

/// The gallery's model at the end of its live hour, and the frames of the hour's last minute, which [`Gallery::second`]
/// replays as the seconds after it.
struct Gallery {
    model: Model,
    cycle: Vec<GroupFrame>,
    /// Seconds replayed after the hour's end.
    played: i64,
}

/// The window over the gallery's live hour, on Now, its clock at the hour's end.
fn gallery_app() -> App {
    gallery_app_on(Arc::new(ManualClock::new(Timestamp::from_secs(
        machine::END_S,
    ))))
}

/// [`gallery_app`] on `clock`. The source replays the 15 minutes the window keeps of each series
/// (`TraceSource::with_live_span`, item 510: the same rings, latest values and periods as the whole hour), all of it
/// in the window's first pass.
fn gallery_app_on(clock: Arc<ManualClock>) -> App {
    let source = TraceSource::new(machine::live_hour())
        .with_live_span()
        .with_inventory(machine::inventory());
    App::new(AppConfig {
        feed: Box::new(InlineFeed::new(source)),
        clock,
        zone: TimeZone::utc(),
        prefs_store: None,
        prefs: Prefs {
            theme: egui::ThemePreference::Dark,
            number_style: NumberStyle::Point,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    })
}

impl Gallery {
    fn new() -> Gallery {
        let trace = machine::live_hour();
        let end = machine::END_S * SECOND;
        let cycle: Vec<GroupFrame> = trace
            .frames
            .iter()
            .filter(|f| f.tick.micros() > end - 60 * SECOND)
            .cloned()
            .collect();
        let mut app = gallery_app();
        for _ in 0..8 {
            app.poll();
        }
        let model = app.model.clone();
        assert!(
            model.latest_tick.is_some() && model.inventory.is_some(),
            "the gallery's data arrived"
        );
        Gallery {
            model,
            cycle,
            played: 0,
        }
    }

    /// The latest tick, µs.
    fn latest(&self) -> i64 {
        self.model.latest_tick.expect("a tick").micros()
    }

    /// Applies the frames of one more second, as the collector sends them, with the clock at their tick.
    fn second(&mut self) {
        let end = machine::END_S * SECOND;
        let lo = end - 60 * SECOND + (self.played % 60) * SECOND;
        let shift = (self.played / 60 + 1) * 60 * SECOND;
        let frames: Vec<GroupFrame> = self
            .cycle
            .iter()
            .filter(|f| f.tick.micros() > lo && f.tick.micros() <= lo + SECOND)
            .map(|f| {
                let mut f = f.clone();
                f.tick = Timestamp::from_micros(f.tick.micros() + shift);
                f
            })
            .collect();
        assert!(!frames.is_empty(), "a second of data");
        for f in frames {
            self.model.apply(Event::Frame(f));
        }
        self.played += 1;
        let latest = self.latest();
        self.model.set_now(Timestamp::from_micros(latest));
    }
}

/// What a pass reads besides the model: the number format, the power settings and today's energy answer.
struct Inputs {
    profile: FormatProfile,
    setting: PowerSetting,
    today: Asked,
}

impl Inputs {
    fn new() -> Inputs {
        Inputs {
            profile: FormatProfile::with_style(NumberStyle::Point, TimeZone::utc()),
            setting: PowerSetting::default(),
            today: Asked::default(),
        }
    }

    /// The strip as `kept` gives it.
    fn kept(&self, kept: &KeptStrip, model: &Model) -> Arc<Strip> {
        kept.get(model, &self.profile, &self.setting, &self.today)
    }

    /// The strip built afresh.
    fn fresh(&self, model: &Model) -> Strip {
        Strip {
            tiles: tiles(model, &self.profile),
            power: power_summary(model, &self.profile, &self.setting, &self.today),
        }
    }
}

/// A pass that the pointer drives (240 a second here) shows the tiles built for the second of data: until the ages
/// written in whole seconds change, half a second after the gallery's whole-second ticks, every pass takes the kept
/// strip; the next second of data builds it again, with the new values and the power estimate of that second.
#[test]
fn a_pass_without_new_data_takes_the_kept_tiles_and_a_new_second_builds_them_again() {
    let mut g = Gallery::new();
    let inputs = Inputs::new();
    let kept = KeptStrip::default();
    g.second();
    let start = g.latest();
    let first = inputs.kept(&kept, &g.model);
    assert!(*first == inputs.fresh(&g.model));
    for pass in 1..120 {
        // 4.17 ms apart: 240 passes a second, under half a second.
        g.model
            .set_now(Timestamp::from_micros(start + pass * 4_166));
        let again = inputs.kept(&kept, &g.model);
        assert!(
            Arc::ptr_eq(&first, &again),
            "pass {pass} built the strip again"
        );
    }
    g.second();
    let next = inputs.kept(&kept, &g.model);
    assert!(
        !Arc::ptr_eq(&first, &next),
        "a new second of data builds the strip again"
    );
    assert!(*next == inputs.fresh(&g.model));
    assert_ne!(
        first.power.sparkline.last(),
        next.power.sparkline.last(),
        "the power estimate of the new second"
    );
    assert_ne!(first.tiles, next.tiles, "the values of the new second");
}

/// BC-2976: with no new data, the kept strip is the strip built afresh at every reading of the clock, 37 ms apart over
/// 12 s: while every value is current, as each one goes stale (2.5 of its periods without a sample) and as each age
/// it writes passes a whole second; and it is built again only for those changes, not at every pass.
#[test]
fn the_kept_tiles_equal_fresh_ones_at_every_reading_of_the_clock() {
    let mut g = Gallery::new();
    let inputs = Inputs::new();
    let kept = KeptStrip::default();
    g.second();
    let start = g.latest();
    let mut builds = 0;
    let mut previous: Option<Arc<Strip>> = None;
    let passes = 12 * SECOND / 37_000;
    for pass in 0..passes {
        g.model
            .set_now(Timestamp::from_micros(start + pass * 37_000));
        let strip = inputs.kept(&kept, &g.model);
        assert!(
            *strip == inputs.fresh(&g.model),
            "pass {pass} at +{} µs",
            pass * 37_000
        );
        if previous.as_ref().is_none_or(|p| !Arc::ptr_eq(p, &strip)) {
            builds += 1;
        }
        previous = Some(strip);
    }
    let stale = previous.expect("a strip");
    assert!(
        stale.tiles.iter().any(|(_, t)| t.value.contains("old")),
        "a value went stale: {:?}",
        stale
            .tiles
            .iter()
            .map(|(_, t)| &t.value)
            .collect::<Vec<_>>()
    );
    // The gallery's samples and its connection are on whole seconds: one change of the written ages a second, and a
    // few changes of state (the values going stale, the end of the connection's first seconds); 15 on 2026-12-20.
    assert!(builds <= 24, "{builds} builds for {passes} passes");
}

/// BC-2976: every input of the strip builds it again, to what a fresh build gives: the number format, the power
/// supply, today's energy answer, the records of the tiles' tops, the inventory, the status, the catalogue and the
/// loss of the connection.
#[test]
fn each_input_of_the_tiles_builds_them_again() {
    let mut g = Gallery::new();
    let mut inputs = Inputs::new();
    let kept = KeptStrip::default();
    g.second();
    let mut last = inputs.kept(&kept, &g.model);
    let mut check = |what: &str, model: &Model, inputs: &Inputs| {
        let strip = inputs.kept(&kept, model);
        assert!(
            !Arc::ptr_eq(&last, &strip),
            "{what}: the kept strip was shown"
        );
        assert!(*strip == inputs.fresh(model), "{what}");
        last = strip;
    };
    inputs.profile = FormatProfile::with_style(NumberStyle::Comma, TimeZone::utc());
    check("the number format", &g.model, &inputs);
    inputs.setting.psu = PsuChoice::Certified {
        certification: perfy_model::power::Certification::Plus80(perfy_model::power::Tier::Gold),
        rated_w: 850,
    };
    check("the power supply", &g.model, &inputs);
    let t = Timestamp::from_micros(g.latest());
    let key = (
        Grid::of(Timestamp::from_micros(g.latest() - 3600 * SECOND), t, 64),
        vec![SeriesId(1)],
    );
    inputs.today.sent(7, key.clone(), key.0);
    let refused = Err(SourceError {
        kind: ErrorKind::Unsupported,
        detail: "refused".to_owned(),
        os_code: None,
        attempts: 0,
        server_code: None,
    });
    assert!(inputs.today.accept(7, &refused));
    check("today's energy answer", &g.model, &inputs);
    let query = perfy::ui::pages::now::tops::query(&g.model).expect("a records query");
    let records = perfy_wire::records::Records {
        groups: query
            .groups
            .iter()
            .map(|_| perfy_wire::records::GroupRecord {
                since: None,
                record: Some(perfy_wire::records::MinuteRecord { at: t, mean: 1.0e9 }),
            })
            .collect(),
    };
    g.model.apply(Event::Records {
        query,
        result: Ok(records),
    });
    check("the records", &g.model, &inputs);
    let mut inventory = machine::inventory();
    inventory
        .items
        .retain(|i| !i.key.as_str().starts_with("memory."));
    g.model.apply(Event::Inventory(Some(inventory)));
    check("the inventory", &g.model, &inputs);
    let mut status = (*g.model.status).clone().expect("a status");
    status.no_agent_in_session = !status.no_agent_in_session;
    g.model.apply(Event::Status(status));
    check("the status", &g.model, &inputs);
    if let Some(s) = g.model.series.values_mut().next() {
        s.entity_label.push_str(" renamed");
    }
    check("the catalogue", &g.model, &inputs);
    g.model.apply(Event::Disconnected {
        error: SourceError {
            kind: ErrorKind::Unsupported,
            detail: "gone".to_owned(),
            os_code: None,
            attempts: 0,
            server_code: None,
        },
        retry_in: std::time::Duration::from_secs(5),
    });
    check("the loss of the connection", &g.model, &inputs);
}

/// The cards of the gallery's Now, in the page's order: the paired cards, the board's and the processes'.
const CARDS: [&str; 8] = [
    "CPU",
    "GPU",
    "Memory",
    "Frame timing",
    "Disks",
    "Network",
    perfy::ui::pages::now::BOARD_AND_COOLER,
    "Processes",
];

/// The window as egui runs it without a test harness, `size` points at 100 %, 60 passes a second: egui_kittest needs
/// AccessKit on, and the window has it off until an accessibility client asks for the tree.
struct Window {
    ctx: egui::Context,
    app: App,
    /// The app's clock.
    clock: Arc<ManualClock>,
    size: egui::Vec2,
    /// The input time of the next pass, seconds.
    time: f64,
}

impl Window {
    /// The window with the page scrolled at once to a target (no scroll animation).
    fn new(size: egui::Vec2) -> Window {
        let w = Window::animated(size);
        w.ctx
            .all_styles_mut(|s| s.scroll_animation = egui::style::ScrollAnimation::none());
        w
    }

    /// The window with egui's scroll animation, as Perfy keeps it.
    fn animated(size: egui::Vec2) -> Window {
        let clock = Arc::new(ManualClock::new(Timestamp::from_secs(machine::END_S)));
        let mut w = Window {
            ctx: egui::Context::default(),
            app: gallery_app_on(clock.clone()),
            clock,
            size,
            time: 0.0,
        };
        // The fonts and the look apply in the first pass (`App::draw`); the cards of Now settle over the first two.
        w.passes(6, Vec::new());
        w
    }

    /// Runs `n` passes, the first with `events`.
    fn passes(&mut self, n: usize, mut events: Vec<egui::Event>) {
        for _ in 0..n {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                events: std::mem::take(&mut events),
                time: Some(self.time),
                ..Default::default()
            };
            if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
                v.native_pixels_per_point = Some(1.0);
            }
            self.time += 1.0 / 60.0;
            let app = &mut self.app;
            self.ctx
                .run_ui(input, |ui| app.ui(ui))
                .drop_without_applying_deltas();
        }
    }

    fn content_height(&self) -> f32 {
        perfy::ui::app::page_content_size(&self.ctx)
            .expect("a page drawn")
            .y
    }

    /// The cards of the last pass.
    fn drawn(&self) -> perfy::ui::widgets::DrawnCards {
        perfy::ui::widgets::drawn_cards(&self.ctx)
    }

    fn placed(&self) -> Vec<String> {
        self.drawn()
            .placed()
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// Clicks at `at`: the press in one pass, the release in the next.
    fn click(&mut self, at: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.passes(1, vec![egui::Event::PointerMoved(at), button(true)]);
        self.passes(1, vec![button(false)]);
    }
}

/// Item 509: with AccessKit on (here the test harness's, in the window an accessibility client's), every card of Now
/// is laid out, those outside the view included, so that a screen reader finds every value.
#[test]
fn with_accesskit_on_every_card_is_laid_out() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 900.0))
        .with_pixels_per_point(1.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), gallery_app());
    h.run_steps(8);
    let drawn = perfy::ui::widgets::drawn_cards(&h.ctx);
    assert!(drawn.placed().is_empty(), "{:?}", drawn.placed());
    for title in &CARDS[..6] {
        assert!(
            h.query_by_label(&perfy::ui::widgets::card_name(title))
                .is_some(),
            "{title}"
        );
    }
    let button = h.get_by_label(perfy::ui::pages::now::OPEN_TASK_MANAGER);
    let below = button.rect().top();
    assert!(
        below > 900.0,
        "the Processes card is below the view: {below}"
    );
}

/// Item 509: with AccessKit off, the cards outside the view are only their place and the page keeps the height it has
/// with every card laid out, so that the scroll bar and the scroll position do not move; the page's last card (the
/// processes', with Open Task Manager) is always laid out; a window tall enough for the whole page lays out every
/// card.
#[test]
fn with_accesskit_off_the_cards_outside_the_view_keep_their_place() {
    let mut w = Window::new(egui::vec2(1280.0, 900.0));
    w.ctx.enable_accesskit();
    w.passes(3, Vec::new());
    assert!(w.placed().is_empty(), "{:?}", w.placed());
    let laid_out = w.content_height();
    w.ctx.disable_accesskit();
    w.passes(3, Vec::new());
    let placed = w.placed();
    for title in ["Disks", "Network", CARDS[6]] {
        assert!(placed.iter().any(|p| p == title), "{title} in {placed:?}");
    }
    for title in ["CPU", "Processes"] {
        assert!(!placed.iter().any(|p| p == title), "{title} laid out");
    }
    assert_eq!(w.content_height(), laid_out);
    w.size = egui::vec2(1280.0, 6000.0);
    w.passes(3, Vec::new());
    assert!(w.placed().is_empty(), "{:?}", w.placed());
    assert_eq!(w.content_height(), laid_out);
}

/// Item 509: with AccessKit off, once a widget has the keyboard focus every card is laid out, so that Tab still reaches
/// the buttons of the cards outside the view (Open Task Manager).
#[test]
fn with_the_keyboard_focus_every_card_is_laid_out() {
    let mut w = Window::new(egui::vec2(1280.0, 900.0));
    w.passes(2, Vec::new());
    assert!(!w.placed().is_empty());
    let tab = egui::Event::Key {
        key: egui::Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    w.passes(3, vec![tab]);
    assert!(
        w.ctx.memory(|m| m.focused().is_some()),
        "a widget took the focus"
    );
    assert!(w.placed().is_empty(), "{:?}", w.placed());
}

/// Item 509, BC-3342: with nothing focused, Shift+Tab gives the focus to the widget that it reaches with every card laid
/// out (the last of the page, Open Task Manager), and the focus stays on it when the cards are laid out again:
/// the widgets keep their ids whether the cards before them are placed or not.
#[test]
fn shift_tab_from_no_focus_reaches_the_pages_last_button_as_without_placing() {
    let shift_tab = egui::Event::Key {
        key: egui::Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::SHIFT,
    };
    let focus = |accesskit: bool| {
        let mut w = Window::new(egui::vec2(1280.0, 900.0));
        if accesskit {
            w.ctx.enable_accesskit();
        }
        w.passes(3, Vec::new());
        assert_eq!(w.placed().is_empty(), accesskit, "{:?}", w.placed());
        w.passes(1, vec![shift_tab.clone()]);
        let first = w.ctx.memory(|m| m.focused());
        w.passes(3, Vec::new());
        (first, w.ctx.memory(|m| m.focused()))
    };
    let (placing, placing_later) = focus(false);
    let (laid_out, _) = focus(true);
    assert!(laid_out.is_some(), "Shift+Tab focuses a widget");
    assert_eq!(placing, laid_out, "the same widget with cards placed");
    assert_eq!(placing_later, placing, "the focus stays on it");
}

/// Item 509: a tile's click scrolls to its card's place as laid out in that pass, even when a card above it changed
/// height while it was placed (here the game's capture stops: the Frame timing card loses its rows, which its place
/// follows only within `CARDS_LAID_OUT_EVERY_US`): egui computes the scroll's target once, and the cards it passes are
/// laid out at their new heights during the animation.
#[test]
fn a_tile_click_scrolls_to_its_card_after_a_card_above_changed_while_placed() {
    let mut w = Window::animated(egui::vec2(1280.0, 900.0));
    w.passes(3, Vec::new());
    let before = w.drawn();
    for title in ["GPU", "Memory", "Frame timing", "Disks", "Network"] {
        assert!(before.placed().contains(&title), "{title}");
    }
    let frames: Vec<SeriesId> = w
        .app
        .model
        .series
        .values()
        .filter(|s| s.domain == perfy::ui::model::Domain::Frames)
        .map(|s| s.id)
        .collect();
    w.app.model.live.retain(|id, _| !frames.contains(id));
    w.passes(1, Vec::new());
    assert!(
        w.placed().iter().any(|p| p == "Frame timing"),
        "still placed"
    );
    let tile = perfy::ui::widgets::tile::drawn_state(&w.ctx, "Network")
        .expect("the Network tile")
        .area;
    w.click(tile.center());
    // Two seconds of the scroll animation.
    w.passes(120, Vec::new());
    let after = w.drawn();
    let frame_timing =
        |d: &perfy::ui::widgets::DrawnCards| d.rect("Frame timing").map_or(0.0, |r| r.height());
    let shrunk = frame_timing(&before) - frame_timing(&after);
    assert!(
        shrunk > 100.0,
        "the Frame timing card lost its rows: {shrunk}"
    );
    let network = after.rect("Network").expect("the Network card");
    assert!(
        (network.top() - after.view.top()).abs() < 12.0,
        "the Network card's top at {}, the view's at {}",
        network.top(),
        after.view.top()
    );
}

/// Items 509 and 536: every card is laid out again, in two passes in a row, after what shapes the cards changed (here
/// the catalogue, the status, the inventory and the first data, all of it in the window's first pass): the heights of
/// the second pass, whose egui grids are sized from the first, are the places kept, so that the page's height and its
/// scroll bar are those of every card laid out (BC-3516: 3,747 points against 3,751 while the places of the first
/// pass stayed, the board's card 4 points short).
#[test]
fn the_places_of_the_cards_follow_the_data() {
    let mut w = Window::new(egui::vec2(1280.0, 900.0));
    w.passes(3, Vec::new());
    assert!(!w.placed().is_empty());
    let placed = w.content_height();
    w.ctx.enable_accesskit();
    w.passes(3, Vec::new());
    assert_eq!(w.content_height(), placed);
}

/// Item 509: a card whose contents change with the data alone (the capture stopped: the Frame timing card loses its
/// rows) keeps its old place until every card is laid out again, at most `CARDS_LAID_OUT_EVERY_US` later on the
/// window's clock.
#[test]
fn a_place_follows_the_data_within_five_seconds() {
    let mut w = Window::new(egui::vec2(1280.0, 900.0));
    w.passes(3, Vec::new());
    let height = |w: &Window| w.drawn().rect("Frame timing").map_or(0.0, |r| r.height());
    let before = height(&w);
    let frames: Vec<SeriesId> = w
        .app
        .model
        .series
        .values()
        .filter(|s| s.domain == perfy::ui::model::Domain::Frames)
        .map(|s| s.id)
        .collect();
    w.app.model.live.retain(|id, _| !frames.contains(id));
    w.passes(2, Vec::new());
    assert_eq!(height(&w), before, "placed at its old height");
    w.clock
        .advance_micros(perfy::ui::pages::now::CARDS_LAID_OUT_EVERY_US);
    w.passes(2, Vec::new());
    assert!(
        height(&w) < before - 100.0,
        "{} then {}",
        before,
        height(&w)
    );
}
