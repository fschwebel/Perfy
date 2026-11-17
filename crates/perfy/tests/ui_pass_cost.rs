//! The cost of one pass of each page of the window (P-F06 and P-F21 of the 0.2.4 audit): the UI pass and the
//! tessellation of its shapes, headless, over the gallery's synthetic desktop (a 16-core CPU, two GPUs, three
//! disks, two adapters, its inventory, an advice and a comparison answer) with live rings of 15 minutes. Each round
//! times two passes: the first pass after one more second of live data, and the pass right after it, which has
//! nothing new to show (a pass for the pointer, a tooltip or a second repaint).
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
use perfy::ui::app::{App, AppConfig, Page};
use perfy::ui::format::NumberStyle;
use perfy::ui::prefs::Prefs;
use perfy::ui::source::Event;
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy_model::frame::GroupFrame;
use perfy_model::time::{ManualClock, Timestamp};
use perfy_wire::advice::{EventKind, EventLine, Line};
use perfy_wire::timeline::{
    EpisodeLine, LabelState, Name, TimelinePer, TimelineReply, TimelineRun,
};
use std::sync::Arc;
use std::time::Instant;

/// The rounds timed per page.
const ROUNDS: usize = 60;

/// The length of the stretch of the trace that is replayed as the live data of the next seconds, in µs.
const CYCLE_US: i64 = 60_000_000;

struct Bench {
    h: Harness<'static, App>,
    clock: Arc<ManualClock>,
    /// The frames of the trace's last minute, replayed after its end.
    cycle: Vec<GroupFrame>,
    /// The start of that minute, µs.
    cycle_start: i64,
    /// How far the replay is after the trace's end, in µs.
    played: i64,
}

fn bench(size: egui::Vec2) -> Bench {
    bench_with(size, None)
}

/// [`bench`] whose service answers `timeline` to every Timeline request.
fn bench_with(size: egui::Vec2, timeline: Option<TimelineReply>) -> Bench {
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
        h,
        clock,
        cycle,
        cycle_start,
        played: 0,
    }
}

impl Bench {
    /// Applies the frames of the next second to the model and moves the clock, as one second of live data does.
    fn one_more_second(&mut self) {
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
            self.h.state_mut().model.apply(Event::Frame(f));
        }
        self.played += 1_000_000;
        self.clock.advance_micros(1_000_000);
    }

    /// One pass and its tessellation: the time in ms and the number of shapes.
    fn pass(&mut self) -> (f64, usize) {
        let start = Instant::now();
        self.h.step();
        let output = self.h.output();
        let shapes = output.shapes.clone();
        let count = shapes.len();
        let _meshes = self.h.ctx.tessellate(shapes, output.pixels_per_point);
        (start.elapsed().as_secs_f64() * 1e3, count)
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
    let model = &b.h.state().model;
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
        b.h.state_mut().page = page;
        time_page(&mut b, page.title());
    }
}

/// Times [`ROUNDS`] rounds of the page shown and prints them under `label`.
fn time_page(b: &mut Bench, label: &str) {
    b.h.run();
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
/// and in strips of 5 minutes with "Details" on.
#[test]
fn slow_bench_pass_cost_bottlenecks_4096_runs() {
    let mut b = bench_with(egui::vec2(SIZE[0], SIZE[1]), Some(large_timeline()));
    b.h.state_mut().page = Page::Timeline;
    time_page(&mut b, "Bottlenecks, 4096 runs, per second");
    b.h.get_by_label("Details: off").click();
    time_page(&mut b, "Bottlenecks, 4096 runs, per second, Details");
    b.h.get_by_label("5 min").click();
    time_page(&mut b, "Bottlenecks, 4096 runs, 5 min strips, Details");
    let period = value_of(&b.h, "Visible period");
    assert!(period.starts_with("Visible period (6"), "{period}");
}
