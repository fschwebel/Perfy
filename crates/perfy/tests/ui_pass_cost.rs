//! The cost of one pass of each page of the window (P-F06 and P-F21 of the 0.2.4 audit): the UI pass and the
//! tessellation of its shapes, headless, over the gallery's synthetic desktop (a 16-core CPU, two GPUs, three
//! disks, two adapters, its inventory, an advice and a comparison answer) with live rings of 15 minutes. Each round
//! times two passes: the first pass after one more second of live data, and the pass right after it, which has
//! nothing new to show (a pass for the pointer, a tooltip or a second repaint). Each page is timed twice: through the
//! test harness, which keeps AccessKit on and builds the accessibility tree of every widget at each pass, and as the
//! window draws it with no accessibility client, at the top of the page (`BENCH pass window <page>`: no harness,
//! AccessKit off; item 509). The gallery's service answers every Timeline request with an Unsupported error, so
//! Bottlenecks and Measurements' lanes item draw no runs there: two more tests time them over an answer of 4 096 runs
//! (P-F21, item 317), Bottlenecks also while the page moves and while the window is disconnected (item 312).
//!
//! It prints and asserts nothing about time. Slow tier, to be read from a release build:
//! `cargo nextest run --release -p perfy --test ui_pass_cost --profile slow --no-capture`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[allow(dead_code)]
#[path = "../examples/gallery/machine.rs"]
mod machine;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{App, AppConfig, DIMMED_OPACITY, Page};
use perfy::ui::format::{NumberStyle, with_unit};
use perfy::ui::pages::history::RangePreset;
use perfy::ui::prefs::Prefs;
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{ErrorKind, Event, SourceError};
use perfy_model::frame::GroupFrame;
use perfy_model::time::{ManualClock, Timestamp};
use perfy_wire::advice::{EventKind, EventLine, Line};
use perfy_wire::timeline::{
    EpisodeLine, LabelState, Name, TimelinePer, TimelineReply, TimelineRun,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The rounds timed per page.
const ROUNDS: usize = 60;

/// The length of the stretch of the trace that is replayed as the live data of the next seconds, in µs.
const CYCLE_US: i64 = 60_000_000;

/// The live data of the seconds after the trace's end: the frames of its last minute, replayed shifted by a minute
/// each time round, and the clock moved with them.
struct Replay {
    clock: Arc<ManualClock>,
    /// The frames of the trace's last minute, replayed after its end.
    cycle: Vec<GroupFrame>,
    /// The start of that minute, µs.
    cycle_start: i64,
    /// How far the replay is after the trace's end, in µs.
    played: i64,
}

impl Replay {
    /// Applies the frames of the next second to `model` and moves the clock, as one second of live data does.
    fn one_more_second(&mut self, model: &mut perfy::ui::model::Model) {
        let lo = self.cycle_start + self.played % CYCLE_US;
        let hi = lo + 1_000_000;
        let shift = (self.played / CYCLE_US + 1) * CYCLE_US;
        let frames: Vec<GroupFrame> = self
            .cycle
            .iter()
            .filter(|f| f.tick.micros() > lo && f.tick.micros() <= hi)
            .map(|f| {
                let mut f = f.clone();
                f.tick = Timestamp::from_micros(f.tick.micros() + shift);
                f
            })
            .collect();
        for f in frames {
            model.apply(Event::Frame(f));
        }
        self.played += 1_000_000;
        self.clock.advance_micros(1_000_000);
    }
}

/// The app over the gallery's desktop, whose service answers `timeline` to every Timeline request, and its replay.
fn gallery(timeline: Option<TimelineReply>) -> (App, Replay) {
    let trace = machine::live_hour();
    let end = Timestamp::from_secs(machine::END_S);
    let cycle_start = end.micros() - CYCLE_US;
    let cycle: Vec<GroupFrame> = trace
        .frames
        .iter()
        .filter(|f| f.tick.micros() > cycle_start)
        .cloned()
        .collect();
    let clock = Arc::new(ManualClock::new(end));
    let source = TraceSource::new(trace)
        .with_inventory(machine::inventory())
        .with_advice(docs::advice())
        .with_comparison(docs::comparison());
    let source = match timeline {
        Some(reply) => source.with_timeline(reply),
        None => source,
    };
    let app = App::new(AppConfig {
        feed: Box::new(InlineFeed::new(source)),
        clock: clock.clone(),
        zone: perfy::ui::tz::TimeZone::utc(),
        prefs_store: None,
        prefs: Prefs {
            theme: egui::ThemePreference::Dark,
            number_style: NumberStyle::Point,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let replay = Replay {
        clock,
        cycle,
        cycle_start,
        played: 0,
    };
    (app, replay)
}

/// How the passes are run.
enum Driver {
    /// Through the test harness, AccessKit on.
    Harness(Box<Harness<'static, App>>),
    /// As the window runs them with no accessibility client: no harness, AccessKit off, the same input each pass.
    Window {
        ctx: egui::Context,
        app: Box<App>,
        input: Box<egui::RawInput>,
    },
}

struct Bench {
    driver: Driver,
    replay: Replay,
    /// Whether each pass draws the window a point lower or higher than the pass before, as a page that scrolls moves
    /// its content (item 312, BC-3389).
    moving: bool,
    /// The passes run.
    passes: u64,
}

fn bench(size: egui::Vec2) -> Bench {
    bench_with(size, None)
}

/// [`bench`] whose service answers `timeline` to every Timeline request.
fn bench_with(size: egui::Vec2, timeline: Option<TimelineReply>) -> Bench {
    let (app, replay) = gallery(timeline);
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(1.0)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    for _ in 0..8 {
        h.run();
    }
    Bench {
        driver: Driver::Harness(Box::new(h)),
        replay,
        moving: false,
        passes: 0,
    }
}

/// The window's bench: [`bench`] without the harness, `size` points at 100 %.
fn window(size: egui::Vec2) -> Bench {
    window_with(size, None)
}

/// [`window`] whose service answers `timeline` to every Timeline request.
fn window_with(size: egui::Vec2, timeline: Option<TimelineReply>) -> Bench {
    let (app, replay) = gallery(timeline);
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Windows);
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        ..Default::default()
    };
    if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
        v.native_pixels_per_point = Some(1.0);
    }
    let mut b = Bench {
        driver: Driver::Window {
            ctx,
            app: Box::new(app),
            input: Box::new(input),
        },
        replay,
        moving: false,
        passes: 0,
    };
    for _ in 0..8 {
        b.pass();
    }
    b
}

impl Bench {
    fn app(&self) -> &App {
        match &self.driver {
            Driver::Harness(h) => h.state(),
            Driver::Window { app, .. } => app,
        }
    }

    fn app_mut(&mut self) -> &mut App {
        match &mut self.driver {
            Driver::Harness(h) => h.state_mut(),
            Driver::Window { app, .. } => app,
        }
    }

    /// The harness of a bench that runs through it.
    fn harness(&mut self) -> &mut Harness<'static, App> {
        match &mut self.driver {
            Driver::Harness(h) => h,
            Driver::Window { .. } => panic!("the window's bench has no harness"),
        }
    }

    /// The value of the node named `name` (no role, as [`value_of`] reads it): in the harness's tree, or, for the
    /// window's bench, in the tree of one more pass with AccessKit on for that pass alone.
    fn value(&mut self, name: &str) -> String {
        match &mut self.driver {
            Driver::Harness(h) => value_of(h, name),
            Driver::Window { ctx, app, input } => {
                ctx.enable_accesskit();
                let output = ctx.run_ui((**input).clone(), |ui| app.ui(ui));
                ctx.disable_accesskit();
                let tree = output
                    .platform_output
                    .accesskit_update
                    .expect("the pass's accessibility tree");
                tree.nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(name))
                    .and_then(|(_, node)| node.value())
                    .unwrap_or_else(|| panic!("{name} has no value"))
                    .to_owned()
            }
        }
    }

    /// Applies the frames of the next second to the model and moves the clock, as one second of live data does.
    fn one_more_second(&mut self) {
        let Bench { driver, replay, .. } = self;
        let app = match driver {
            Driver::Harness(h) => h.state_mut(),
            Driver::Window { app, .. } => &mut **app,
        };
        replay.one_more_second(&mut app.model);
    }

    /// Passes until the page settles, as the harness's `run` does.
    fn settle(&mut self) {
        match &mut self.driver {
            Driver::Harness(h) => {
                h.run();
            }
            Driver::Window { .. } => {
                for _ in 0..4 {
                    self.pass();
                }
            }
        }
    }

    /// Draws the window from `y` points down the screen, its size kept (the harness takes the screen rect out of its
    /// input at each step: it is given again).
    fn place_at(&mut self, y: f32) {
        let at = |size: egui::Vec2| Some(egui::Rect::from_min_size(egui::pos2(0.0, y), size));
        match &mut self.driver {
            Driver::Harness(h) => {
                let size = h.ctx.viewport_rect().size();
                h.input_mut().screen_rect = at(size);
            }
            Driver::Window { ctx, input, .. } => input.screen_rect = at(ctx.viewport_rect().size()),
        }
    }

    /// Starts or stops moving the window at each pass ([`Bench::moving`]); stopped, it stands at the top again.
    fn set_moving(&mut self, moving: bool) {
        self.moving = moving;
        self.place_at(0.0);
    }

    /// One pass and its tessellation: the time in ms and the number of shapes. A moving bench first moves the window
    /// a point from where the pass before drew it.
    fn pass(&mut self) -> (f64, usize) {
        self.passes += 1;
        if self.moving {
            self.place_at((self.passes % 2) as f32);
        }
        let start = Instant::now();
        match &mut self.driver {
            Driver::Harness(h) => {
                h.step();
                let output = h.output();
                let shapes = output.shapes.clone();
                let count = shapes.len();
                let _meshes = h.ctx.tessellate(shapes, output.pixels_per_point);
                (start.elapsed().as_secs_f64() * 1e3, count)
            }
            Driver::Window { ctx, app, input } => {
                let egui::FullOutput {
                    shapes,
                    pixels_per_point,
                    mut textures_delta,
                    ..
                } = ctx.run_ui((**input).clone(), |ui| app.ui(ui));
                let count = shapes.len();
                let _meshes = ctx.tessellate(shapes, pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1e3;
                textures_delta.clear();
                (elapsed, count)
            }
        }
    }
}

/// The median and the least of `values`: the least is what a pass costs while nothing else loads the PC.
fn median_and_least(mut values: Vec<f64>) -> (f64, f64) {
    values.sort_by(f64::total_cmp);
    (values[values.len() / 2], values[0])
}

#[test]
fn slow_bench_pass_cost_per_page() {
    let size = egui::vec2(SIZE[0], SIZE[1]);
    let mut b = bench(size);
    let model = &b.app().model;
    let series = model.series.len();
    let ring = model.live.values().map(|l| l.ring.len()).max().unwrap_or(0);
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "BENCH pass: {series} series, longest live ring {ring} samples, {} x {} points, {ROUNDS} rounds per page, \
         {build} build",
        size.x, size.y
    );
    assert!(ring > 800, "the live rings hold 15 minutes: {ring}");
    for page in Page::ALL {
        b.app_mut().page = page;
        time_page(&mut b, page.title());
    }
    let mut w = window(size);
    for page in Page::ALL {
        w.app_mut().page = page;
        time_page(&mut w, &format!("window {}", page.title()));
    }
}

/// Times [`ROUNDS`] rounds of the page shown and prints them under `label`.
fn time_page(b: &mut Bench, label: &str) {
    b.settle();
    // Warm-up: galleys, textures and what the page keeps between passes.
    for _ in 0..10 {
        b.pass();
    }
    let (mut first, mut repeated) = (Vec::new(), Vec::new());
    let mut shapes = 0;
    for _ in 0..ROUNDS {
        b.one_more_second();
        let (ms, n) = b.pass();
        first.push(ms);
        shapes = n;
        repeated.push(b.pass().0);
    }
    let (first, first_least) = median_and_least(first);
    let (repeated, repeated_least) = median_and_least(repeated);
    println!(
        "BENCH pass {label}: first pass of a second {first:.2} ms (least {first_least:.2}), repeated pass \
         {repeated:.2} ms (least {repeated_least:.2}), {shapes} shapes"
    );
    assert!(shapes > 0, "{label} draws");
}

/// The resources the runs of [`large_timeline`] are limited by, the gallery desktop's devices.
const LIMITERS: [&str; 6] = [
    "GPU 1002:7550",
    "CPU_ALL",
    "VRAM 1002:7550",
    "CPU_1T",
    "MEM",
    "GPU 1002:13C0",
];

/// A Timeline answer as large as the service sends (`MAX_RUNS`, 4 096 runs) over the 6 hours before the trace's
/// end, the most it answers per second: runs of 3 to 7 seconds of every state, workload, limiter, resource on and
/// tag, a gap every 64 runs, an episode every 16 runs and an event every 32 runs.
fn large_timeline() -> TimelineReply {
    let end = machine::END_S;
    let from = end - 6 * 3600;
    let n = |x: &str| Name::cut(x).expect("name");
    let (mut runs, mut episodes, mut events) = (Vec::new(), Vec::new(), Vec::new());
    let mut at = from;
    for i in 0..perfy_wire::timeline::MAX_RUNS {
        let len = 3 + (i % 5) as i64;
        if i % 64 == 63 {
            at += 30;
        }
        let state = [
            LabelState::Limited,
            LabelState::Limited,
            LabelState::Unconstrained,
            LabelState::Idle,
            LabelState::Capped,
        ][i % 5];
        let limiter = (state == LabelState::Limited).then(|| n(LIMITERS[i % LIMITERS.len()]));
        let workload = (i % 7 != 6).then_some((i / 40 % 5 + 1) as u8);
        runs.push(TimelineRun {
            from: Timestamp::from_secs(at),
            to: Timestamp::from_secs(at + len),
            seconds: len as u32,
            state,
            limiter,
            also_on: vec![n(LIMITERS[(i + 2) % LIMITERS.len()])],
            workload,
            confidence: Some(0.5 + (i % 50) as f32 / 100.0),
            reason: (state != LabelState::Limited).then(|| n("DOMINANT_MAX")),
            tags: match i % 3 {
                0 => vec![n("thermal_limit")],
                1 => vec![n("stutter")],
                _ => Vec::new(),
            },
        });
        if i % 16 == 0 {
            episodes.push(EpisodeLine {
                start: Timestamp::from_secs(at),
                end: Timestamp::from_secs(at + 40),
                resource: n(LIMITERS[i % LIMITERS.len()]),
                sustained: true,
                confidence: 0.8,
                workload,
                tags: Vec::new(),
                top: Vec::new(),
            });
        }
        if i % 32 == 0 {
            events.push(EventLine {
                at: Timestamp::from_secs(at),
                kind: EventKind::Annotation,
                text: Line::cut("mark"),
            });
        }
        at += len;
    }
    TimelineReply {
        from: Timestamp::from_secs(from),
        to: Timestamp::from_secs(end),
        per: TimelinePer::Second,
        workload: None,
        runs,
        runs_left_out: 0,
        episodes,
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events,
        notes: Vec::new(),
    }
}

/// P-F21: the cost of a pass of Bottlenecks over an answer of 4 096 runs, as drawn per second, with "Details" on,
/// and in strips of 5 minutes with "Details" on. Per second, with and without "Details", also while the page moves
/// and while the window is disconnected ([`time_moving_and_dimmed`], item 312); per second also as the window draws
/// it with no accessibility client (the harness's driver clones every shape of a pass, a cost that follows their
/// number).
#[test]
fn slow_bench_pass_cost_bottlenecks_4096_runs() {
    let size = egui::vec2(SIZE[0], SIZE[1]);
    let mut b = bench_with(size, Some(large_timeline()));
    b.app_mut().page = Page::Timeline;
    time_page(&mut b, "Bottlenecks, 4096 runs, per second");
    time_moving_and_dimmed(&mut b, "Bottlenecks, 4096 runs, per second");
    b.harness().get_by_label("Details: off").click();
    time_page(&mut b, "Bottlenecks, 4096 runs, per second, Details");
    time_moving_and_dimmed(&mut b, "Bottlenecks, 4096 runs, per second, Details");
    b.harness().get_by_label("5 min").click();
    time_page(&mut b, "Bottlenecks, 4096 runs, 5 min strips, Details");
    let period = value_of(b.harness(), "Visible period");
    assert!(period.starts_with("Visible period (6"), "{period}");
    let mut w = window_with(size, Some(large_timeline()));
    w.app_mut().page = Page::Timeline;
    time_page(&mut w, "window Bottlenecks, 4096 runs, per second");
    time_moving_and_dimmed(&mut w, "window Bottlenecks, 4096 runs, per second");
    let period = w.value("Visible period");
    assert!(period.starts_with("Visible period (6"), "window: {period}");
}

/// Times the page shown under `label` followed by ", moving", each pass drawing the window a point lower or higher
/// than the pass before, as a page that scrolls moves its content (BC-3389), then by ", disconnected", the page
/// dimmed with its answer kept (DEC-119, BC-3390); and leaves the window as it was, settled (a click finds its
/// widgets where the last pass drew them).
fn time_moving_and_dimmed(b: &mut Bench, label: &str) {
    b.set_moving(true);
    time_page(b, &format!("{label}, moving"));
    b.set_moving(false);
    let (connection, since) = (b.app().model.connection.clone(), b.app().model.connected_at);
    b.app_mut().model.apply(Event::Disconnected {
        error: SourceError::new(ErrorKind::Closed, "The pipe closed"),
        retry_in: Duration::from_secs(3_600),
    });
    time_page(b, &format!("{label}, disconnected"));
    assert_eq!(b.app().page_opacity(), DIMMED_OPACITY, "{label}: dimmed");
    let model = &mut b.app_mut().model;
    model.connection = connection;
    model.connected_at = since;
    b.settle();
}

/// Item 317: the cost of a pass of Measurements whose lanes item (the Overview's first item) draws an answer of
/// 4 096 runs, through the test harness and as the window draws it with no accessibility client. The page shows the
/// 6 hours the answer covers: at its default range, 15 minutes, the lanes would draw about 165 of its runs.
#[test]
fn slow_bench_pass_cost_measurements_4096_runs() {
    let size = egui::vec2(SIZE[0], SIZE[1]);
    for window in [false, true] {
        let (mut b, label) = if window {
            let b = window_with(size, Some(large_timeline()));
            (b, "window Measurements 6 h, 4096 runs")
        } else {
            let b = bench_with(size, Some(large_timeline()));
            (b, "Measurements 6 h, 4096 runs")
        };
        b.app_mut().set_history_range(RangePreset::Hour6);
        b.app_mut().page = Page::History;
        time_page(&mut b, label);
        // The lanes cover the answer's hours: their legend counts the seconds of activity of the range shown.
        let shares = b.value(&perfy::ui::pages::history::lanes_node("shares"));
        let hours = format!("Limited by, over {}", with_unit("4", "h"));
        assert!(shares.starts_with(&hours), "{label}: {shares}");
    }
}
